# 1. Getting Started & Tooling

Pran v0.2.0 ships as **standalone native binaries** (`pran` and `pranc`) paired with **precompiled C11 runtime libraries** in `lib/`. End users do **not** need Rust, Cargo, or GCC to run `pran check`, `pran fmt`, `pran lsp`, `pran serve`, `--emit=pir`, `pran run app.pir`, or Cranelift JIT execution (`--bundle=jit` / `--bundle=jit-nogc`).

## System Requirements & Platform Matrix

| Platform | Prebuilt Archive | JIT / `check` / `fmt` / `lsp` / `serve` / `.pir` | LLVM AOT (`--bundle=aot` / `nogc`) |
| :--- | :--- | :--- | :--- |
| **Linux (x86_64)** | `pran-v0.2.0-x86_64-linux.tar.gz` | Standalone (0 Cargo, 0 GCC) | Requires `opt`, `llc`, system linker |
| **Windows (x86_64)** | `pran-v0.2.0-x86_64-windows.zip` & `pran-v0.2.0-x86_64-windows-setup.exe` | Standalone (0 Cargo, 0 GCC, 0 MinGW DLLs) | Via WSL2 / Linux LLVM *(native Windows AOT planned for v0.3)* |
| **macOS (arm64)** | `pran-v0.2.0-arm64-macos.tar.gz` | Standalone (0 Cargo, 0 GCC) | Requires Homebrew LLVM (`opt`, `llc`) |

## Installing Pran (Zero-Cargo)

### Linux / macOS

```bash
curl -fsSL https://ch-abhinav.github.io/Pran/install.sh | sh
```

The installer downloads the matching release archive from GitHub Releases (`CH-Abhinav/Pran`), verifies its `SHA256SUMS.txt` digest, unpacks `bin/` and `lib/` into `~/.pran/`, and adds `~/.pran/bin` to your shell profile idempotently.

### Windows (PowerShell)

```powershell
irm https://ch-abhinav.github.io/Pran/install.ps1 | iex
```

Extracts `bin\pran.exe`, `bin\pranc.exe`, and `lib\pran_rt_*.dll` / `.lib` (compiled with **zero MinGW runtime DLL dependencies**—only system `KERNEL32.dll`, `WS2_32.dll`, and UCRT) into `%LOCALAPPDATA%\Pran\` and updates your User `PATH`.

### Windows GUI Installer

Download `pran-v0.2.0-x86_64-windows-setup.exe` from the [GitHub Releases page](https://github.com/CH-Abhinav/Pran/releases). Built with Inno Setup, it installs per-user without admin elevation, adds `pran` to `PATH`, optionally associates `.pran` files, and cleanly removes the `PATH` entry on uninstall.

Verify your installation:

```bash
pran --version
# pran 0.2.0
```

> **Note on LLVM AOT (`--bundle=aot` / `--bundle=nogc`):** Prebuilt runtime libraries eliminate GCC compilation completely. Native AOT compilation invokes `opt`, `llc`, and a system linker (on Linux/macOS or WSL2). Without local LLVM tools installed, `pran run --bundle=jit` and `--emit=pir` work completely out of the box.

## Your First Project

Scaffold a new project with `pran new`:

```bash
pran new hello_pran
cd hello_pran
pran run src/main.pran --bundle=jit-nogc
```

`pran new` generates a clean project layout with a starter `pran.toml` and `src/main.pran`.

## Complete CLI Reference

Both `pran` and `pranc` invoke the unified compiler driver:

| Command | Purpose |
| :--- | :--- |
| `pran new <name>` | Scaffold a new project directory |
| `pran check <file.pran\|file.pir>` | Run type checking, `pfun` soundness, and PIR proof verification |
| `pran check <file> --json` | Emit machine-readable JSON diagnostics for editors and AI agents |
| `pran run <file.pran\|file.pir>` | Execute via selected bundle (default `--bundle=aot`; pass `--bundle=jit` or `--bundle=jit-nogc` for zero-GCC Cranelift JIT) |
| `pran build <file.pran>` | Build native executable, shared library (`--lib`), `.pir`, `.ll`, `.wasm`, `.ptx`, or AMDGPU `.s` |
| `pran test` | Run the built-in negative soundness suite (`tests/negative/err_*.pran`) |
| `pran fmt <file.pran> [--check]` | Format source canonically, or verify formatting in CI with `--check` |
| `pran lsp` | Launch the zero-dependency Language Server Protocol server over stdio |
| `pran serve [dir] [--port=8000]` | Zero-Python static HTTP server with `application/wasm` MIME support |
| `pran --version` / `pran --help` | Print version or CLI usage |

### Common Build & Run Flags

| Flag | Effect |
| :--- | :--- |
| `--bundle=aot\|nogc\|jit\|jit-nogc` | Select execution & runtime tier (`--no-gc` is an alias for `--bundle=nogc`) |
| `--dev` / `--release` | Enable runtime lie-detector & poison checks (`--dev`) or release optimization (`--release`, default) |
| `--fast-math` / `--fastmath` | Allow LLVM fast-math / FMA contraction |
| `--emit=pir\|ir\|llvm\|ast` | Emit portable `PRAN_PIR_V1` text (`pir`/`ir`), LLVM IR (`llvm`), or AST dump (`ast`) |
| `--target=wasm\|gpu\|amdgpu` | Cross-compile to `wasm32-unknown-unknown`, `nvptx64-nvidia-cuda`, or `amdgcn-amd-amdhsa` (implies `nogc`) |
| `--lib` | Emit a C-ABI shared library (`.so`/`.dll`) plus a generated `.h` header |
| `-o <path>` | Write output artifact to `<path>` |
| `--link <file.c>` | Link an additional C source or object file (also `-c <file.c>`) |
| `-- <args>` | Forward runtime arguments to the executed Pran program |

## Developer Tooling

### Formatter (`pran fmt`)

```bash
pran fmt src/main.pran           # format in place
pran fmt src/main.pran --check   # exit non-zero if unformatted (CI check)
```

### Language Server (`pran lsp`) & VS Code Extension

`pran lsp` speaks JSON-RPC over stdio with zero external dependencies, providing live `E0101`–`E0112` diagnostics as you type. The bundled extension lives in `editors/vscode/` and automatically launches `pran lsp`.

### Built-In Dev Server (`pran serve`)

Test WebAssembly builds and static sites with proper `Content-Type: application/wasm` headers without Python or Node:

```bash
pran serve web --port=8000
```

## Under the Hood: Prebuilt Runtime Resolution

When running `--bundle=jit` or `--bundle=jit-nogc`, `pran` searches for precompiled shared runtime libraries before ever touching a C compiler:

1. `<exe_dir>/../lib/` (standard installed layout: `bin/pran` + `lib/libpran_rt_*.so` or `pran_rt_*.dll`)
2. `<exe_dir>/lib/` and `<exe_dir>/` (flat archive layout)
3. `dist/lib/` (local contributor builds via `runtime/build_rt.sh` or `runtime/build_rt.ps1`)

Only if none of those exist does it fall back to compiling the embedded `runtime/pran_rt.c` into the local user cache.
