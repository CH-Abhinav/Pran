# Contributing to Pran

Thanks for checking out Pran! The entire compiler + runtime + adaptive engine is deliberately small, readable, and dependency-light so you can understand the whole pipeline in 15 minutes.

## Architecture Map

```text
  .pran source
       │
       ▼
  compiler/src/frontend/lexer.rs   Tokens, raw/interp strings, size literals, Go-style auto `;`
       │
       ▼
  compiler/src/frontend/parser.rs  Recursive-descent LL(1) parser → ast.rs
       │
       ▼
  compiler/src/frontend/mono.rs    Monomorphizer + `const for` compile-time unrolling
       │
       ▼
  compiler/src/frontend/sema.rs    Static soundness verifier (E0101–E0112), @checkfree, @gpu, linear moves
       │                            └─ compiler/src/backend/jvm_lift.rs (pure-leaf JVM .class/.jar verifier & lifter)
       ▼
  compiler/src/pir/                Unified strongly typed Pran IR (PRAN_PIR_V1)
  ├── ir.rs                        PirModule, PirType, PirFnMeta, typed slot + SSA PirInst
  ├── lower.rs                     Single AST -> PIR lowering
  ├── verify.rs                    Independent IR-level pfun proof verifier
  └── codec.rs                     PRAN_PIR_V1 text codec + FNV-1a integrity checksum
       │
       ├──► compiler/src/backend/llvm_pir.rs      LLVM IR AOT (--bundle=aot|nogc, wasm, nvptx, amdgpu, --lib)
       │         └─ links prebuilt libpran_rt_*.{a,lib} (fallback: embedded runtime/pran_rt.c + pran_rt.h)
       │
       └──► compiler/src/backend/cranelift_pir.rs Cranelift 0.116 JIT (--bundle=jit|jit-nogc, .pir)
                 ├─ loads prebuilt {libpran_rt_*.so,pran_rt_*.dll,libpran_rt_*.dylib} (zero gcc!)
                 └─ compiler/src/runtime_laws/adaptive.rs  (Algorithm1, ShadowTax, LightConeODE, Lindy)

  Developer UX:
    compiler/src/frontend/diag.rs  Colored caret diagnostics + `--json` output
    compiler/src/tooling/fmt.rs    Canonical idempotent formatter (`pran fmt`)
    compiler/src/tooling/lsp.rs    Zero-dep stdio JSON-RPC LSP (`pran lsp`)
    compiler/src/tooling/serve.rs  Built-in static HTTP/WASM dev server (`pran serve`)
    compiler/src/lib.rs            Unified CLI (`pran` & `pranc`) + runtime resolver
```

## Local Setup & Tests

- **Windows (unit tests, prebuilt DLL JIT, `fmt`, `lsp`, `serve`):**
  ```powershell
  powershell -ExecutionPolicy Bypass -File runtime\build_rt.ps1
  cargo test --release
  .\target\release\pran.exe test
  ```
- **Linux / WSL2 (full LLVM/WASM/GPU/AMDGPU/JVM + Torture20 matrix):**
  ```bash
  sudo apt-get install -y llvm lld gcc default-jdk-headless binutils jq
  bash runtime/build_rt.sh dist/lib
  bash scripts/verify_all.sh
  bash scripts/run_torture20.sh
  ```

## Contribution Checklist
1. Keep changes minimal, well-scoped, and free of compiler warnings (`cargo test --release` must compile cleanly).
2. Add a unit test in the relevant module (`compiler/src/runtime_laws/adaptive.rs`, `compiler/src/tooling/fmt.rs`, `compiler/src/tooling/lsp.rs`, `compiler/src/lib.rs`), a negative fixture in `tests/negative/err_*.pran`, or a parity case in `tests/torture20/`.
3. If you touch `runtime/pran_rt.c` or `runtime/pran_rt.h`, verify both GC mode and `-DPRAN_NO_GC` compile with zero warnings via `runtime/build_rt.sh` (Linux/macOS) and `runtime/build_rt.ps1` (Windows).
4. See [docs/GOOD_FIRST_ISSUES.md](docs/GOOD_FIRST_ISSUES.md) for beginner-friendly starter tasks.
