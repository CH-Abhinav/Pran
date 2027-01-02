#![allow(dead_code)]
pub mod backend;
pub mod frontend;
pub mod pir;
pub mod runtime_laws;
pub mod tooling;

pub use backend::{cranelift as codegen_cranelift, cranelift_pir, jvm_lift, llvm as codegen_llvm, llvm_pir};
pub use frontend::{ast, diag, lexer, modules, mono, parser, sema};
pub use runtime_laws::adaptive;
pub use tooling::{fmt, lsp, serve};

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

use codegen_llvm::{CodegenOpts, TargetKind};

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
    Pir,
}

struct Cli {
    cmd: String,
    input: String,
    bundle: Bundle,
    target: TargetKind,
    dev: bool,
    fast_math: bool,
    is_lib: bool,
    json: bool,
    emit: EmitKind,
    output: Option<String>,
    extra_links: Vec<String>,
    prog_args: Vec<String>,
}

fn parse_cli() -> Result<Cli, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        return Err(
            "usage: pran <new|test|build|run|check> [args...] [--json] [--bundle=aot|nogc|jit|jit-nogc] [--no-gc] [--dev|--release] [--fast-math] [--emit=pir|llvm|ast] [--target=wasm|gpu|amdgpu] [--lib] [-o <path>] [--link <file.c>] [-- <args>]"
                .to_string(),
        );
    }
    let cmd = args[0].clone();
    if cmd == "--version" || cmd == "-V" || cmd == "version" {
        println!("pran {}", env!("CARGO_PKG_VERSION"));
        process::exit(0);
    }
    if cmd == "--help" || cmd == "-h" || cmd == "help" {
        println!(
            "pran {} — two-tier systems programming language\n\nusage: pran <new|test|build|run|check|fmt|lsp|serve> [args...]\n\noptions:\n  --bundle=aot|nogc|jit|jit-nogc   select runtime/execution tier\n  --dev | --release                debug checks or release optimization\n  --target=wasm|gpu|amdgpu         cross-compile target\n  --lib                            build shared C-ABI library + header\n  --emit=pir|llvm|ast              inspect compiler IR or AST\n  --json                           machine-readable diagnostics\n  -o <path>                        output artifact path\n  --link <file.c>                  link extra C source/object\n  -V, --version                    print version",
            env!("CARGO_PKG_VERSION")
        );
        process::exit(0);
    }
    if cmd == "test" || cmd == "lsp" || (cmd == "serve" && args.len() < 2) {
        let input = if cmd == "serve" {
            "web".to_string()
        } else {
            String::new()
        };
        return Ok(Cli {
            cmd,
            input,
            bundle: Bundle::Aot,
            target: TargetKind::Native,
            dev: false,
            fast_math: false,
            is_lib: false,
            json: args.iter().any(|a| a == "--json"),
            emit: EmitKind::None,
            output: None,
            extra_links: Vec::new(),
            prog_args: Vec::new(),
        });
    }
    if args.len() < 2 {
        return Err(
            "usage: pran <new|test|build|run|check> <path|name> [--json] [--bundle=aot|nogc|jit|jit-nogc] [--no-gc] [--dev|--release] [--fast-math] [--emit=pir|llvm|ast] [--target=wasm|gpu|amdgpu] [--lib] [-o <path>] [--link <file.c>] [-- <args>]"
                .to_string(),
        );
    }
    let input = args[1].clone();
    let mut bundle = Bundle::Aot;
    let mut target = TargetKind::Native;
    let mut dev = false;
    let mut fast_math = false;
    let mut is_lib = false;
    let mut json = false;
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
            "--json" => json = true,
            "--check" => prog_args.push("--check".to_string()),
            "--emit=llvm" => emit = EmitKind::Llvm,
            "--emit=ast" => emit = EmitKind::Ast,
            "--emit=pir" | "--emit=ir" => emit = EmitKind::Pir,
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
                } else if other.starts_with("--port=") {
                    prog_args.push(other.to_string());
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
        json,
        emit,
        output,
        extra_links,
        prog_args,
    })
}

const EMBEDDED_RUNTIME_C: &str = include_str!("../../runtime/pran_rt.c");
const EMBEDDED_RUNTIME_H: &str = include_str!("../../runtime/pran_rt.h");

fn runtime_lib_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Installed layout: <prefix>/bin/pran + <prefix>/lib/libpran_rt_*
            dirs.push(exe_dir.join("..").join("lib"));
            // Flat / side-by-side layout: <dir>/pran + <dir>/lib/libpran_rt_*
            dirs.push(exe_dir.join("lib"));
            dirs.push(exe_dir.to_path_buf());
        }
    }
    // Local repo development fallback (after running runtime/build_rt.*)
    dirs.push(PathBuf::from("dist").join("lib"));
    dirs
}

/// Look up a precompiled shared runtime library shipped alongside `pran`
/// (`libpran_rt_*.so` on Linux, `pran_rt_*.dll` on Windows, `libpran_rt_*.dylib` on macOS).
pub fn find_prebuilt_runtime_shared(no_gc: bool) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let names: &[&str] = if no_gc {
        &["pran_rt_nogc.dll"]
    } else {
        &["pran_rt_gc.dll"]
    };
    #[cfg(target_os = "macos")]
    let names: &[&str] = if no_gc {
        &["libpran_rt_nogc.dylib"]
    } else {
        &["libpran_rt_gc.dylib"]
    };
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let names: &[&str] = if no_gc {
        &["libpran_rt_nogc.so"]
    } else {
        &["libpran_rt_gc.so"]
    };

    for dir in runtime_lib_search_dirs() {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Look up a precompiled static runtime library shipped alongside `pran`
/// (`libpran_rt_*.a` on Unix, `pran_rt_*.lib` or `libpran_rt_*.a` on Windows).
pub fn find_prebuilt_runtime_static(no_gc: bool) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let names: &[&str] = if no_gc {
        &["pran_rt_nogc.lib", "libpran_rt_nogc.a"]
    } else {
        &["pran_rt_gc.lib", "libpran_rt_gc.a"]
    };
    #[cfg(not(target_os = "windows"))]
    let names: &[&str] = if no_gc {
        &["libpran_rt_nogc.a"]
    } else {
        &["libpran_rt_gc.a"]
    };

    for dir in runtime_lib_search_dirs() {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn pran_rt_cache_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            return PathBuf::from(local).join("pran").join("cache").join("rt");
        }
        env::temp_dir().join("pran").join("cache").join("rt")
    }
    #[cfg(not(windows))]
    {
        if let Ok(home) = env::var("HOME") {
            return PathBuf::from(home).join(".cache").join("pran").join("rt");
        }
        PathBuf::from("/tmp/pran_rt_cache")
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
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
    // Self-contained single-binary fallback: materialize embedded pran_rt.c + pran_rt.h once into global cache
    let dir = pran_rt_cache_dir();
    let _ = fs::create_dir_all(&dir);
    let hdr_path = dir.join("pran_rt.h");
    if !hdr_path.exists() {
        let _ = fs::write(&hdr_path, EMBEDDED_RUNTIME_H);
    }
    let hash = fnv1a_64(EMBEDDED_RUNTIME_C.as_bytes());
    let cached_c = dir.join(format!("pran_rt_{:016x}.c", hash));
    if !cached_c.exists() {
        let _ = fs::write(&cached_c, EMBEDDED_RUNTIME_C);
    }
    cached_c
}

fn ensure_cached_runtime_obj(runtime_c: &Path, no_gc: bool, dev: bool) -> Result<PathBuf, String> {
    let cache_dir = pran_rt_cache_dir();
    let _ = fs::create_dir_all(&cache_dir);
    let src_hash = fs::read(runtime_c)
        .map(|b| fnv1a_64(&b))
        .unwrap_or_else(|_| fnv1a_64(EMBEDDED_RUNTIME_C.as_bytes()));
    let obj_name = format!(
        "pran_rt_{:016x}_{}_{}.o",
        src_hash,
        if no_gc { "nogc" } else { "gc" },
        if dev { "dev" } else { "rel" }
    );
    let obj_path = cache_dir.join(obj_name);
    let need_build = !obj_path.exists();
    if need_build {
        let mut cmd = Command::new("gcc");
        cmd.args(["-std=c11", "-c"]);
        #[cfg(not(windows))]
        cmd.arg("-fPIC");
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

pub fn cli_main() {
    if let Err(e) = real_main() {
        eprintln!("pranc error: {}", e);
        process::exit(1);
    }
}

fn cmd_new(name: &str) -> Result<(), String> {
    let root = Path::new(name);
    let src_dir = root.join("src");
    fs::create_dir_all(&src_dir)
        .map_err(|e| format!("failed to create project directory '{}': {}", name, e))?;
    let toml = format!(
        "[package]\nname = \"{}\"\nversion = \"0.2.0\"\nedition = \"2021\"\n\n[build]\nbundle = \"aot\"\n",
        root.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("pran_app")
    );
    let main_pran = "// Entry point for Pran v0.2.0 project\n\nuse core.vec\n\npfun add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\npfun(io) main() {\n    let v = VecI64()\n    v.push(20)\n    v.push(22)\n    let total = add(v.get(0), v.get(1))\n    println(\"Hello from Pran v0.2.0! total = {total}\")\n    v.free()\n}\n";
    fs::write(root.join("pran.toml"), toml)
        .map_err(|e| format!("failed to write pran.toml: {}", e))?;
    fs::write(src_dir.join("main.pran"), main_pran)
        .map_err(|e| format!("failed to write src/main.pran: {}", e))?;
    println!("Created Pran project '{}' (pran.toml, src/main.pran)", name);
    Ok(())
}

fn check_source_to_diag(
    file: &str,
    src: &str,
    no_gc: bool,
    target_gpu: bool,
    source_dir: &str,
) -> Result<Vec<jvm_lift::LiftedJvmMethod>, diag::Diagnostic> {
    let ast_prog =
        parser::Parser::parse_str(src).map_err(|e| diag::from_error_message(&e, file, src))?;
    let ast_prog = modules::resolve_program(ast_prog, source_dir)
        .map_err(|e| diag::from_error_message(&e, file, src))?;
    let mono_prog =
        mono::monomorphize(ast_prog).map_err(|e| diag::from_error_message(&e, file, src))?;
    sema::check_program(
        &mono_prog,
        &sema::SemaOptions {
            no_gc,
            target_gpu,
            source_dir: source_dir.to_string(),
        },
    )
    .map_err(|e| diag::from_error_message(&e, file, src))
}

fn cmd_test(json_out: bool) -> Result<(), String> {
    let cases: &[(&str, &str)] = &[
        ("tests/negative/err_alias.pran", "E0104"),
        ("tests/negative/err_budget.pran", "E0105"),
        ("tests/negative/err_checkfree.pran", "E0108"),
        ("tests/negative/err_escape.pran", "E0103"),
        ("tests/negative/err_gpu_illegal.pran", "E0109"),
        ("tests/negative/err_jvm_nonleaf.pran", "E0110"),
        ("tests/negative/err_match_arity.pran", "E0112"),
        ("tests/negative/err_match_nonexhaustive.pran", "E0112"),
        ("tests/negative/err_pub_read.pran", "E0112"),
        ("tests/negative/err_thread_uaf.pran", "E0111"),
        ("tests/negative/err_try_exit.pran", "E0112"),
    ];
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut diags = Vec::new();
    for &(path, expected_code) in cases {
        if !Path::new(path).exists() {
            continue;
        }
        if path == "tests/negative/err_jvm_nonleaf.pran"
            && !Path::new("examples/targets/FastMath.jar").exists()
        {
            continue;
        }
        let src = fs::read_to_string(path).map_err(|e| format!("failed to read '{}': {}", path, e))?;
        let source_dir = Path::new(path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string());
        match check_source_to_diag(path, &src, false, true, &source_dir) {
            Ok(_) => {
                failed += 1;
                if !json_out {
                    eprintln!("FAIL: {} unexpectedly passed (expected {})", path, expected_code);
                }
            }
            Err(d) => {
                if d.code == expected_code {
                    passed += 1;
                    if !json_out {
                        println!("PASS [{}] {}", d.code, path);
                    }
                } else {
                    failed += 1;
                    if !json_out {
                        eprintln!(
                            "FAIL: {} returned {} (expected {}): {}",
                            path, d.code, expected_code, d.message
                        );
                    }
                }
                diags.push(d);
            }
        }
    }
    if json_out {
        println!("{}", diag::diagnostics_to_json(&diags));
    } else {
        println!("pran test: {} passed, {} failed", passed, failed);
    }
    if failed > 0 {
        return Err(format!("{} test(s) failed", failed));
    }
    Ok(())
}

fn real_main() -> Result<(), String> {
    let cli = parse_cli()?;
    if cli.cmd == "new" {
        return cmd_new(&cli.input);
    }
    if cli.cmd == "test" {
        return cmd_test(cli.json);
    }
    if cli.cmd == "lsp" {
        return lsp::run_stdio_server();
    }
    if cli.cmd == "serve" {
        let port: u16 = cli
            .prog_args
            .iter()
            .find_map(|a| a.strip_prefix("--port="))
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(8000);
        return serve::cmd_serve(&cli.input, port);
    }
    if cli.cmd == "fmt" {
        let src = fs::read_to_string(&cli.input)
            .map_err(|e| format!("failed to read '{}': {}", cli.input, e))?;
        let formatted = fmt::format_source(&src);
        let check_only = cli.prog_args.iter().any(|a| a == "--check");
        if check_only {
            if src.replace("\r\n", "\n") != formatted {
                return Err(format!("'{}' is not canonically formatted (run 'pran fmt {}')", cli.input, cli.input));
            }
            return Ok(());
        }
        fs::write(&cli.input, formatted)
            .map_err(|e| format!("failed to write '{}': {}", cli.input, e))?;
        return Ok(());
    }
    let src = fs::read_to_string(&cli.input)
        .map_err(|e| format!("failed to read '{}': {}", cli.input, e))?;

    let no_gc = matches!(cli.bundle, Bundle::NoGc | Bundle::JitNoGc);
    let target_gpu = matches!(cli.target, TargetKind::Nvptx | TargetKind::Amdgpu);
    let source_dir = Path::new(&cli.input)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());

    // Direct portable `.pir` execution / verification path (zero source file needed!)
    if cli.input.ends_with(".pir") {
        let pir_mod = pir::codec::decode_pir(&src)?;
        pir::verify_module(&pir_mod)?;
        if cli.cmd == "check" {
            if cli.json {
                println!("[]");
            } else {
                println!("PASS [PIR] {} verified ({} functions)", cli.input, pir_mod.functions.len());
            }
            return Ok(());
        }
        let runtime_c = find_runtime_c();
        if cli.emit == EmitKind::Llvm {
            let (ir, _) = llvm_pir::emit_llvm_from_pir(
                &pir_mod,
                &[],
                &CodegenOpts {
                    target: cli.target,
                    no_gc,
                    dev: cli.dev,
                    fast_math: cli.fast_math,
                    is_lib: cli.is_lib,
                },
            )?;
            if let Some(ref o) = cli.output {
                fs::write(o, &ir).map_err(|e| e.to_string())?;
            } else {
                print!("{}", ir);
            }
            return Ok(());
        }
        let code = cranelift_pir::run_jit_pir(&pir_mod, &runtime_c, no_gc, cli.dev)?;
        if code != 0 {
            process::exit(code);
        }
        return Ok(());
    }

    if cli.cmd == "check" {
        match check_source_to_diag(&cli.input, &src, no_gc, target_gpu, &source_dir) {
            Ok(_) => {
                if cli.json {
                    println!("[]");
                }
                return Ok(());
            }
            Err(d) => {
                if cli.json {
                    println!("{}", diag::diagnostics_to_json(&[d]));
                } else {
                    eprint!("{}", d.render(true));
                }
                process::exit(1);
            }
        }
    }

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

    let ast_prog = modules::resolve_program(ast_prog, &source_dir)?;
    let mono_prog = mono::monomorphize(ast_prog)?;
    let lifted_jvm = sema::check_program(
        &mono_prog,
        &sema::SemaOptions {
            no_gc,
            target_gpu,
            source_dir,
        },
    )?;

    let runtime_c = find_runtime_c();

    // Unified Pran IR (PIR) middle-end: lower once + verify proofs before ANY backend runs!
    let pir_mod = pir::lower_program(&mono_prog, cli.dev)?;
    pir::verify_module(&pir_mod)?;

    if cli.emit == EmitKind::Pir {
        let encoded = pir::codec::encode_pir(&pir_mod);
        if let Some(ref o) = cli.output {
            fs::write(o, &encoded).map_err(|e| e.to_string())?;
        } else {
            print!("{}", encoded);
        }
        return Ok(());
    }

    // Typed Cranelift JIT path (consumes verified PIR directly!)
    if matches!(cli.bundle, Bundle::Jit | Bundle::JitNoGc) && cli.emit == EmitKind::None {
        let code = cranelift_pir::run_jit_pir(&pir_mod, &runtime_c, no_gc, cli.dev)?;
        if code != 0 {
            process::exit(code);
        }
        return Ok(());
    }

    // LLVM IR backend path (consumes verified PIR directly!)
    let (ir, hdr) = llvm_pir::emit_llvm_from_pir(
        &pir_mod,
        &lifted_jvm,
        &CodegenOpts {
            target: cli.target,
            no_gc,
            dev: cli.dev,
            fast_math: cli.fast_math,
            is_lib: cli.is_lib,
        },
    )?;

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

            let rt_lib = match find_prebuilt_runtime_static(no_gc) {
                Some(prebuilt) => prebuilt,
                None => ensure_cached_runtime_obj(&runtime_c, no_gc, cli.dev)?,
            };
            let mut gcc = Command::new("gcc");
            if cli.is_lib {
                gcc.arg("-shared");
            }
            gcc.arg(&obj_path).arg(&rt_lib);
            for link in &cli.extra_links {
                gcc.arg(link);
            }
            gcc.arg("-o").arg(&out_path);
            #[cfg(windows)]
            gcc.args(["-lm", "-lpthread", "-lws2_32"]);
            #[cfg(not(windows))]
            gcc.args(["-lm", "-lpthread"]);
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
    use crate::codegen_llvm::LlvmCodegen;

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

    #[test]
    fn test_check_json_all_err_files() {
        let cases: &[(&str, &str)] = &[
            ("tests/negative/err_alias.pran", "E0104"),
            ("tests/negative/err_budget.pran", "E0105"),
            ("tests/negative/err_checkfree.pran", "E0108"),
            ("tests/negative/err_escape.pran", "E0103"),
            ("tests/negative/err_gpu_illegal.pran", "E0109"),
            ("tests/negative/err_jvm_nonleaf.pran", "E0110"),
            ("tests/negative/err_match_arity.pran", "E0112"),
            ("tests/negative/err_match_nonexhaustive.pran", "E0112"),
            ("tests/negative/err_pub_read.pran", "E0112"),
            ("tests/negative/err_thread_uaf.pran", "E0111"),
            ("tests/negative/err_try_exit.pran", "E0112"),
        ];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for &(rel_path, expected_code) in cases {
            if rel_path == "tests/negative/err_jvm_nonleaf.pran"
                && !root.join("examples/targets/FastMath.jar").exists()
            {
                continue;
            }
            let full_path = root.join(rel_path);
            let src = fs::read_to_string(&full_path).unwrap();
            let dir = full_path.parent().unwrap().to_string_lossy().to_string();
            let err = check_source_to_diag(rel_path, &src, false, true, &dir)
                .expect_err(&format!("expected {} for {}", expected_code, rel_path));
            assert_eq!(err.code, expected_code, "wrong code for {}: {}", rel_path, err.message);
            assert!(!err.why.is_empty(), "empty why for {}", rel_path);
            assert!(!err.fix.is_empty(), "empty fix for {}", rel_path);
            let json = diag::diagnostics_to_json(&[err]);
            assert!(json.starts_with('[') && json.ends_with(']'));
            assert!(json.contains(&format!("\"code\":\"{}\"", expected_code)));
            assert!(json.contains("\"severity\":\"error\""));
            assert!(json.contains("\"why\":\""));
            assert!(json.contains("\"fix\":\""));
        }
    }

    #[test]
    fn test_adaptive_runtime_live_cranelift_e2e() {
        let rules = [
            (0i64, "pfun r0(x: i64) -> i64 { x * 3 + 7 }", 12i64),
            (1, "pfun r1(x: i64) -> i64 { x * 5 - 3 }", 10),
            (2, "pfun r2(x: i64) -> i64 { x * 7 + 11 }", 8),
            (3, "pfun r3(x: i64) -> i64 { x * 11 - 5 }", 6),
            (4, "pfun r4(x: i64) -> i64 { x * 13 + 19 }", 4),
            (5, "pfun r5(x: i64) -> i64 { x * 17 + 1 }", 2),
        ];
        let policies = [
            ("PureEager", 1i64, 3usize, 0i64, 0i64, 0i64),
            ("FixedGlobalT", 2, 3, 25, 0, 0),
            ("Algorithm1", 3, 3, 2500, 40000, 0),
            ("LightConeODE", 4, 3, 500, 10000, 10000),
            ("LindyCurve", 5, 3, 16000, 2500, 1000),
        ];

        let mut ref_checksum: Option<i64> = None;
        for (name, pid, cap, pa, pb, hb) in policies {
            let mut rt = codegen_cranelift::AdaptiveRuntime::new(pid, cap, pa, pb);
            // Promise Gate must reject GC fun
            assert!(!rt.register_rule(99, "fun bad(x: i64) -> i64 { let _p = std.gc.alloc(8) x }", 1));
            for &(rid, src, wu) in &rules {
                assert!(rt.register_rule(rid, src, wu), "failed to register rule {} for {}", rid, name);
            }
            let mut sum = 0i64;
            for step in 0..1200i64 {
                let b = step % 20;
                let rid = if b < 8 {
                    0
                } else if b < 13 {
                    1
                } else if b < 16 {
                    2
                } else if b < 18 {
                    3
                } else if b == 18 {
                    4
                } else {
                    5
                };
                let now_us = (step * 10_000) / 1200;
                sum += rt.exec(rid, step, now_us, hb);
            }
            if let Some(expected) = ref_checksum {
                assert_eq!(sum, expected, "checksum mismatch for policy {}", name);
            } else {
                ref_checksum = Some(sum);
            }
            assert!(rt.compiles > 0, "expected compiles > 0 for {}", name);
            assert!(rt.jit_hits > 0, "expected jit_hits > 0 for {}", name);
            if name == "LightConeODE" {
                assert_eq!(rt.post_freeze_compiles, 0, "LightConeODE must have 0 post-freeze compiles");
            }
            println!(
                "  {:<13} checksum={} compiles={} evictions={} jit_hits={} aot_hits={} post_freeze={} skew_milli={}",
                name,
                sum,
                rt.compiles,
                rt.evictions,
                rt.jit_hits,
                rt.aot_hits,
                rt.post_freeze_compiles,
                rt.stat(5)
            );
        }
    }
}
