# Contributing to Pran

Thanks for checking out Pran! The entire compiler + runtime + adaptive engine is deliberately small, readable, and dependency-light so you can understand the whole pipeline in 15 minutes.

## Architecture Map

```text
  .pran source
       │
       ▼
  src/lexer.rs             Tokens, raw/interp strings, size literals, Go-style auto `;`
       │
       ▼
  src/parser.rs            Recursive-descent LL(1) parser → src/ast.rs
       │
       ▼
  src/mono.rs              Monomorphizer + `const for` compile-time unrolling
       │
       ▼
  src/sema.rs              Static soundness verifier (E0101–E0112), @checkfree, @gpu, linear moves
       │                   └─ src/jvm_lift.rs (pure-leaf JVM .class/.jar verifier & lifter)
       │
       ├──► src/codegen_llvm.rs       LLVM IR AOT (--bundle=aot|nogc, wasm, nvptx, amdgpu, --lib)
       │         └─ links embedded runtime/pran_rt.c (Slabs, Buckets, 2-Gen GC, DequePool, Channel)
       │
       └──► src/codegen_cranelift.rs  Cranelift 0.116 JIT (--bundle=jit|jit-nogc)
                 └─ src/adaptive.rs   Paper 1 & 2 laws (Algorithm1, ShadowTax, LightConeODE, Lindy)

  Developer UX:
    src/diag.rs   Colored caret diagnostics + `--json` output
    src/fmt.rs    Canonical idempotent formatter (`pran fmt`)
    src/lsp.rs    Zero-dep stdio JSON-RPC LSP (`pran lsp`)
    src/lib.rs    Unified CLI (`pran` & `pranc`), `pran serve`, embedded runtime cache
```

## Local Setup & Tests

- **Windows (unit tests, JIT, `fmt`, `lsp`, `serve`):**
  ```powershell
  cargo test --release
  .\target\release\pran.exe test
  ```
- **Linux / WSL2 (full LLVM/WASM/GPU/AMDGPU/JVM matrix):**
  ```bash
  sudo apt-get install -y llvm lld gcc default-jdk-headless binutils jq
  bash scripts/repro_benchmarks.sh
  ```

## Contribution Checklist
1. Keep changes minimal, well-scoped, and free of compiler warnings (`cargo test --release` must compile cleanly).
2. Add a unit test in the relevant module (`src/adaptive.rs`, `src/fmt.rs`, `src/lsp.rs`, `src/lib.rs`) or a negative fixture in `tests/err_*.pran`.
3. If you touch `runtime/pran_rt.c`, verify both GC mode and `-DPRAN_NO_GC` compile with `-std=c11 -O3 -Wall -Wextra`.
4. See [docs/GOOD_FIRST_ISSUES.md](docs/GOOD_FIRST_ISSUES.md) for beginner-friendly starter tasks.
