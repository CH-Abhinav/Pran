mod ast;
mod codegen_cranelift;
mod codegen_llvm;
mod jvm_lift;
mod lexer;
mod mono;
mod parser;
mod sema;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

use codegen_llvm::{CodegenOpts, LlvmCodegen, TargetKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bundle {
    Aot,
    NoGc,
    Jit,
    JitNoGc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmitKind {
    None,
    Llvm,
    Ast,
}

struct Cli {
    cmd: String,
    input: String,
    bundle: Bundle,
    target: TargetKind,
    dev: bool,
    fast_math: bool,
    is_lib: bool,
    emit: EmitKind,
    output: Option<String>,
    extra_links: Vec<String>,
    prog_args: Vec<String>,
}

fn parse_cli() -> Result<Cli, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        return Err(
            "usage: pranc <build|run|check> <file.pran> [--bundle=aot|nogc|jit|jit-nogc] [--no-gc] [--dev|--release] [--fast-math] [--emit=llvm|ast] [--target=wasm|gpu|amdgpu] [--lib] [-o <path>] [--link <file.c>] [-- <args>]"
                .to_string(),
        );
    }
    let cmd = args[0].clone();
    let input = args[1].clone();
    let mut bundle = Bundle::Aot;
    let mut target = TargetKind::Native;
    let mut dev = false;
    let mut fast_math = false;
    let mut is_lib = false;
    let mut emit = EmitKind::None;
    let mut output = None;
    let mut extra_links = Vec::new();
    let mut prog_args = Vec::new();

    let mut i = 2usize;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--" => {
                prog_args.extend_from_slice(&args[i + 1..]);
                break;
            }
            "--bundle=aot" => bundle = Bundle::Aot,
            "--bundle=nogc" | "--no-gc" => bundle = Bundle::NoGc,
            "--bundle=jit" => bundle = Bundle::Jit,
            "--bundle=jit-nogc" => bundle = Bundle::JitNoGc,
            "--dev" => dev = true,
            "--release" => dev = false,
            "--fast-math" | "--fastmath" => fast_math = true,
            "--lib" => is_lib = true,
            "--emit=llvm" => emit = EmitKind::Llvm,
            "--emit=ast" => emit = EmitKind::Ast,
            "--target=wasm" | "--target=wasm32" => {
                target = TargetKind::Wasm;
                bundle = Bundle::NoGc;
            }
            "--target=gpu" | "--target=ptx" | "--target=nvptx" => {
                target = TargetKind::Nvptx;
                bundle = Bundle::NoGc;
            }
            "--target=amdgpu" | "--target=amdgcn" => {
                target = TargetKind::Amdgpu;
                bundle = Bundle::NoGc;
            }
            "-o" => {
                i += 1;
                output = Some(
                    args.get(i)
                        .ok_or("-o requires an output path")?
                        .clone(),
                );
            }
            "--link" | "-c" => {
                i += 1;
                extra_links.push(
                    args.get(i)
                        .ok_or("--link requires a C source/object path")?
                        .clone(),
                );
            }
            other => {
                if let Some(o) = other.strip_prefix("-o") {
                    output = Some(o.to_string());
                } else {
                    return Err(format!("unknown flag '{}'", other));
                }
            }
        }
        i += 1;
    }

    Ok(Cli {
        cmd,
        input,
        bundle,
        target,
        dev,
        fast_math,
        is_lib,
        emit,
        output,
        extra_links,
        prog_args,
    })
}

fn find_runtime_c() -> PathBuf {
    let candidates = [
        PathBuf::from("runtime/pran_rt.c"),
        env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("../../runtime/pran_rt.c")))
            .unwrap_or_else(|| PathBuf::from("runtime/pran_rt.c")),
    ];
    for c in candidates {
        if c.exists() {
            return c;
        }
    }
    PathBuf::from("runtime/pran_rt.c")
}

fn ensure_cached_runtime_obj(runtime_c: &Path, no_gc: bool, dev: bool) -> Result<PathBuf, String> {
    let cache_dir = PathBuf::from("/tmp/pran_rt_cache");
    let _ = fs::create_dir_all(&cache_dir);
    let obj_name = format!(
        "pran_rt_{}_{}.o",
        if no_gc { "nogc" } else { "gc" },
        if dev { "dev" } else { "rel" }
    );
    let obj_path = cache_dir.join(obj_name);
    let need_build = match (fs::metadata(&obj_path), fs::metadata(runtime_c)) {
        (Ok(om), Ok(cm)) => match (om.modified(), cm.modified()) {
            (Ok(ot), Ok(ct)) => ct > ot,
            _ => true,
        },
        _ => true,
    };
    if need_build {
        let mut cmd = Command::new("gcc");
        cmd.args(["-std=c11", "-fPIC", "-c"]);
        cmd.arg(if dev { "-O0" } else { "-O3" });
        if no_gc {
            cmd.arg("-DPRAN_NO_GC");
        }
        cmd.arg(runtime_c).arg("-o").arg(&obj_path);
        let out = cmd
            .output()
            .map_err(|e| format!("failed to run gcc to build runtime cache: {}", e))?;
        if !out.status.success() {
            return Err(format!(
                "runtime compilation failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    Ok(obj_path)
}

fn run_tool(bin: &str, args: &[&str]) -> Result<(), String> {
    let out = Command::new(bin)
        .args(args)
        .output()
        .map_err(|e| format!("failed to execute '{}': {}", bin, e))?;
    if !out.status.success() {
        return Err(format!(
            "'{}' failed:\n{}",
            bin,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("pranc error: {}", e);
        process::exit(1);
    }
}

fn real_main() -> Result<(), String> {
    let cli = parse_cli()?;
    let src = fs::read_to_string(&cli.input)
        .map_err(|e| format!("failed to read '{}': {}", cli.input, e))?;

    let ast_prog = parser::Parser::parse_str(&src)?;
    if cli.emit == EmitKind::Ast {
        let txt = format!("{:#?}", ast_prog);
        if let Some(ref o) = cli.output {
            fs::write(o, &txt).map_err(|e| e.to_string())?;
        } else {
            println!("{}", txt);
        }
        return Ok(());
    }

    let mono_prog = mono::monomorphize(ast_prog)?;
    let no_gc = matches!(cli.bundle, Bundle::NoGc | Bundle::JitNoGc);
    let source_dir = Path::new(&cli.input)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());

    let lifted_jvm = sema::check_program(
        &mono_prog,
        &sema::SemaOptions {
            no_gc,
            target_gpu: matches!(cli.target, TargetKind::Nvptx | TargetKind::Amdgpu),
            source_dir,
        },
    )?;

    if cli.cmd == "check" {
        return Ok(());
    }

    let runtime_c = find_runtime_c();

    // Cranelift JIT path
    if matches!(cli.bundle, Bundle::Jit | Bundle::JitNoGc) && cli.emit == EmitKind::None {
        let code = codegen_cranelift::run_jit(&mono_prog, &runtime_c, no_gc, cli.dev)?;
        if code != 0 {
            process::exit(code);
        }
        return Ok(());
    }

    // LLVM IR backend path
    let cg = LlvmCodegen::new(CodegenOpts {
        target: cli.target,
        no_gc,
        dev: cli.dev,
        fast_math: cli.fast_math,
        is_lib: cli.is_lib,
    });
    let (ir, hdr) = cg.emit_program(&mono_prog, &lifted_jvm)?;

    if cli.emit == EmitKind::Llvm {
        if let Some(ref o) = cli.output {
            fs::write(o, &ir).map_err(|e| e.to_string())?;
        } else {
            print!("{}", ir);
        }
        return Ok(());
    }

    let stem = Path::new(&cli.input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("pran_out");
    let ll_path = format!("/tmp/pran_{}.ll", stem);
    let bc_path = format!("/tmp/pran_{}.bc", stem);
    let obj_path = format!("/tmp/pran_{}.o", stem);
    fs::write(&ll_path, &ir).map_err(|e| e.to_string())?;

    let default_out = match cli.target {
        TargetKind::Wasm => format!("/tmp/{}.wasm", stem),
        TargetKind::Nvptx => format!("/tmp/{}.ptx", stem),
        TargetKind::Amdgpu => format!("/tmp/{}.s", stem),
        TargetKind::Native => {
            if cli.is_lib {
                format!("/tmp/lib{}.so", stem)
            } else {
                format!("/tmp/{}", stem)
            }
        }
    };
    let out_path = cli.output.clone().unwrap_or(default_out);

    match cli.target {
        TargetKind::Nvptx => {
            if cli.dev {
                run_tool(
                    "llc",
                    &["-march=nvptx64", "-mcpu=sm_80", "-O0", &ll_path, "-o", &out_path],
                )?;
            } else {
                run_tool("opt", &["-passes=default<O3>", &ll_path, "-o", &bc_path])?;
                run_tool(
                    "llc",
                    &["-march=nvptx64", "-mcpu=sm_80", "-O3", &bc_path, "-o", &out_path],
                )?;
            }
        }
        TargetKind::Amdgpu => {
            if cli.dev {
                run_tool(
                    "llc",
                    &["-march=amdgcn", "-mcpu=gfx1100", "-O0", &ll_path, "-o", &out_path],
                )?;
            } else {
                run_tool("opt", &["-passes=default<O3>", &ll_path, "-o", &bc_path])?;
                run_tool(
                    "llc",
                    &["-march=amdgcn", "-mcpu=gfx1100", "-O3", &bc_path, "-o", &out_path],
                )?;
            }
        }
        TargetKind::Wasm => {
            run_tool("opt", &["-passes=default<O3>", &ll_path, "-o", &bc_path])?;
            run_tool(
                "llc",
                &[
                    "-march=wasm32",
                    "-mattr=+simd128",
                    "-filetype=obj",
                    &bc_path,
                    "-o",
                    &obj_path,
                ],
            )?;
            run_tool(
                "wasm-ld",
                &["--no-entry", "--export-all", "--allow-undefined", &obj_path, "-o", &out_path],
            )?;
        }
        TargetKind::Native => {
            if cli.dev {
                // Fast --dev pipeline: skip opt, feed .ll straight to llc -O0
                run_tool(
                    "llc",
                    &[
                        "-filetype=obj",
                        "-relocation-model=pic",
                        "-O0",
                        &ll_path,
                        "-o",
                        &obj_path,
                    ],
                )?;
            } else {
                // Release pipeline: opt outputs binary bitcode (.bc) directly into llc -O3 -mcpu=native
                run_tool("opt", &["-passes=default<O3>", &ll_path, "-o", &bc_path])?;
                run_tool(
                    "llc",
                    &[
                        "-filetype=obj",
                        "-relocation-model=pic",
                        "-O3",
                        "-mcpu=native",
                        &bc_path,
                        "-o",
                        &obj_path,
                    ],
                )?;
            }

            let rt_obj = ensure_cached_runtime_obj(&runtime_c, no_gc, cli.dev)?;
            let mut gcc = Command::new("gcc");
            if cli.is_lib {
                gcc.arg("-shared");
            }
            gcc.arg(&obj_path).arg(&rt_obj);
            for link in &cli.extra_links {
                gcc.arg(link);
            }
            gcc.arg("-o").arg(&out_path).args(["-lm", "-lpthread"]);
            let res = gcc
                .output()
                .map_err(|e| format!("failed to run gcc linker: {}", e))?;
            if !res.status.success() {
                return Err(format!(
                    "linking failed:\n{}",
                    String::from_utf8_lossy(&res.stderr)
                ));
            }
            if cli.is_lib {
                let hdr_path = Path::new(&out_path).with_extension("h");
                fs::write(&hdr_path, &hdr).map_err(|e| e.to_string())?;
            }
        }
    }

    if cli.cmd == "run" && cli.target == TargetKind::Native && !cli.is_lib {
        let status = Command::new(&out_path)
            .args(&cli.prog_args)
            .status()
            .map_err(|e| format!("failed to execute '{}': {}", out_path, e))?;
        if let Some(code) = status.code() {
            if code != 0 {
                process::exit(code);
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::TopItem;

    fn sema_check(src: &str, no_gc: bool) -> Result<(), String> {
        let ast = parser::Parser::parse_str(src)?;
        let mono = mono::monomorphize(ast)?;
        sema::check_program(
            &mono,
            &sema::SemaOptions {
                no_gc,
                target_gpu: false,
                source_dir: ".".to_string(),
            },
        )
        .map(|_| ())
    }

    fn emit_ir(src: &str, target: TargetKind, dev: bool) -> String {
        let ast = parser::Parser::parse_str(src).unwrap();
        let mono = mono::monomorphize(ast).unwrap();
        let cg = LlvmCodegen::new(CodegenOpts {
            target,
            no_gc: false,
            dev,
            fast_math: false,
            is_lib: false,
        });
        cg.emit_program(&mono, &[]).unwrap().0
    }

    #[test]
    fn test_lexer_raw_and_interp_strings() {
        let mut lex = lexer::Lexer::new(r#"let a = r"pfun f() { 1 }"; let b = "x={val}""#);
        let toks = lex.tokenize().unwrap();
        assert!(toks.iter().any(|t| matches!(t.kind, lexer::TokenKind::Str(ref s) if s == "pfun f() { 1 }")));
        assert!(toks.iter().any(|t| matches!(t.kind, lexer::TokenKind::InterpStr(_))));
    }

    #[test]
    fn test_mono_const_for_unrolls() {
        let src = "fun main() { var acc: i64 = 0\n const for i in 0..4 { acc += i } }";
        let mono = mono::monomorphize(parser::Parser::parse_str(src).unwrap()).unwrap();
        let TopItem::Fn(f) = &mono.items[0] else {
            panic!("expected fn");
        };
        assert_eq!(f.body.stmts.len(), 1);
        match f.body.tail.as_deref() {
            Some(ast::Expr::Block(b)) => assert_eq!(b.stmts.len(), 4),
            other => panic!("expected unrolled Block tail, got {:?}", other),
        }
    }

    #[test]
    fn test_sema_rejects_alias_escape_gpu_uaf() {
        let alias = "pfun f(mut a: Slice[i64], in b: Slice[i64]) {} fun main() { var x = Slab[i64](8); f(mut x, x) }";
        assert!(sema_check(alias, false).unwrap_err().contains("aliasing"));

        let escape = "pfun f(n: i64) -> Bucket[i64] { var b = Bucket[i64](n); return b }";
        assert!(sema_check(escape, false).unwrap_err().contains("bucket escape"));

        let gpu = "@gpu pfun k(n: i64) { var b = Bucket[i64](n) }";
        assert!(sema_check(gpu, false).unwrap_err().contains("@gpu"));

        let uaf = "pfun w(p: ptr) -> i64 { 0 } fun main() { let h = pran_chan_new(8); let _t = pran_thread_spawn_owned(fn_ptr(w), h); let _r = pran_chan_recv(h) }";
        assert!(sema_check(uaf, false).unwrap_err().contains("cross-thread ownership violation"));
    }

    #[test]
    fn test_sema_checkfree_len_equiv() {
        let bad = "@checkfree pfun f(mut a: Slice[i64], in b: Slice[i64]) { for i in 0..a.len { a[i] = b[i] } }";
        assert!(sema_check(bad, false).unwrap_err().contains("checkfree"));

        let good = "@checkfree pfun f(mut a: Slice[i64], in b: Slice[i64]) { if a.len == b.len { for i in 0..a.len { a[i] = b[i] } } }";
        assert!(sema_check(good, false).is_ok());
    }

    #[test]
    fn test_deep_jit_promise_gate() {
        let bad_cases = [
            "pfun r(x: i64) -> i64 { while x > 0 { let _p = std.gc.alloc(8) } 0 }",
            "pfun r(x: i64) -> i64 { for i in 0..x { println(i) } 0 }",
            "pfun r(x: i64) -> i64 { let _y = 1 + std.gc.cycles() }",
            "pfun r(x: i64) -> i64 { match x { 0 => std.gc.cycles(), _ => 0 } }",
        ];
        for src in bad_cases {
            let p = parser::Parser::parse_str(src).unwrap();
            let TopItem::Fn(f) = &p.items[0] else { panic!() };
            assert!(
                codegen_cranelift::fn_contains_forbidden_rule_call(&f.body),
                "gate failed to catch: {}",
                src
            );
        }
        let good = parser::Parser::parse_str("pfun r(x: i64) -> i64 { for i in 0..x { let _v = i * 3 + 1 } x }").unwrap();
        let TopItem::Fn(fg) = &good.items[0] else { panic!() };
        assert!(!codegen_cranelift::fn_contains_forbidden_rule_call(&fg.body));
    }

    #[test]
    fn test_llvm_emits_gc_roots_bounds_noalias_and_amdgpu_dispatch() {
        let gc_ir = emit_ir(
            "fun main() { let p = std.gc.alloc(64); std.gc.collect() }",
            TargetKind::Native,
            false,
        );
        assert!(gc_ir.contains("call void @pran_gc_push_root("));
        assert!(gc_ir.contains("call void @pran_gc_pop_roots(i64 1)"));
        assert!(!gc_ir.contains("pran_pfun_detach"));

        let checked_ir = emit_ir(
            "pfun f(in a: Slice[i64], i: i64) -> i64 { a[i] }",
            TargetKind::Native,
            false,
        );
        assert!(checked_ir.contains("call void @pran_bounds_panic("));

        let checkfree_ir = emit_ir(
            "@checkfree pfun f(in a: Slice[i64]) -> i64 { var s: i64 = 0\n for i in 0..a.len { s += a[i] } s }",
            TargetKind::Native,
            false,
        );
        assert!(!checkfree_ir.contains("call void @pran_bounds_panic("));

        let alias_dev_ir = emit_ir(
            r#"extern "C" { guarantee(no_gc, no_io, no_alias) fun ext(mut a: Slice[f32], in b: Slice[f32]) }
               fun main() { var x = Slab[f32](8); var y = Slab[f32](8); ext(mut x, y) }"#,
            TargetKind::Native,
            true,
        );
        assert!(alias_dev_ir.contains("call void @pran_dev_check_no_alias("));

        let amd_ir = emit_ir(
            "@gpu pfun k() { let _b = gpu_bdim_x() }",
            TargetKind::Amdgpu,
            false,
        );
        assert!(amd_ir.contains("@llvm.amdgcn.dispatch.ptr()"));
    }

    #[test]
    fn test_real_pgo_jit_no_hardcoded_formula() {
        use std::ffi::CString;
        extern "C" fn custom_fn0(x: i64) -> i64 { x * x + 1 }
        extern "C" fn custom_fn1(x: i64) -> i64 { x * 5 - 3 }
        extern "C" fn custom_fn2(x: i64) -> i64 { x + 100 }

        let s0 = CString::new("pfun c0(x: i64) -> i64 { x * x + 1 }").unwrap();
        let s1 = CString::new("pfun c1(x: i64) -> i64 { x * 5 - 3 }").unwrap();
        assert_eq!(codegen_cranelift::pran_jit_pgo_register_op(0, s0.as_ptr()), 1);
        assert_eq!(codegen_cranelift::pran_jit_pgo_register_op(1, s1.as_ptr()), 1);

        let types: Vec<i64> = (0..1000i64)
            .map(|i| match i % 10 {
                0..=5 => 0,
                6..=8 => 1,
                _ => 2,
            })
            .collect();
        let vt: [i64; 3] = [
            custom_fn0 as *const () as i64,
            custom_fn1 as *const () as i64,
            custom_fn2 as *const () as i64,
        ];
        let mut hot_out: [i64; 2] = [-1, -1];
        let fp = codegen_cranelift::pran_jit_pgo_profile_and_compile(
            types.as_ptr() as i64,
            types.len() as i64,
            vt.as_ptr() as i64,
            3,
            hot_out.as_mut_ptr() as i64,
        );
        assert_ne!(fp, 0);
        assert_eq!(hot_out, [0, 1]);

        let loop_fn: extern "C" fn(i64, i64, i64) -> i64 = unsafe { std::mem::transmute(fp) };
        let got = loop_fn(types.as_ptr() as i64, types.len() as i64, vt.as_ptr() as i64);
        let expected: i64 = types
            .iter()
            .enumerate()
            .map(|(i, &tid)| match tid {
                0 => custom_fn0(i as i64),
                1 => custom_fn1(i as i64),
                _ => custom_fn2(i as i64),
            })
            .sum();
        assert_eq!(got, expected);
    }
}
