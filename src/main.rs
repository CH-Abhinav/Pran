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
