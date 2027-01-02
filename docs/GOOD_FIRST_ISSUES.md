# Good First Issues (Pran v0.3 Roadmap)

The following items from v0.1 are **complete in v0.2.0** (unified `PIR`, 22-module embedded `stdlib/`, `pran fmt`, `pran lsp`, prebuilt zero-GCC runtime libs, and The Pran Book). Below are 12 well-scoped **v0.3** tasks for new contributors:

1. **Inline generational `Pool` checks directly in LLVM IR** — Replace C runtime call overhead in `compiler/src/backend/llvm_pir.rs` with inline slot-lookup + generation comparison to narrow the gap between safe `Pool` (`172.04 ms`) and raw unsafe free-lists while preserving deterministic UAF/DF trapping.
2. **Generic `Vec[T]` in `PIR`** — Extend `compiler/src/frontend/mono.rs` and `stdlib/core/vec.pran` so users can write `Vec[Point]` or `Vec[i32]` alongside `VecI64` and `VecF64`.
3. **Native Windows LLVM/Clang AOT driver** — Auto-detect `clang`/`lld-link` and `.exe` output paths in `compiler/src/lib.rs` so `--bundle=aot` and `--bundle=nogc` work natively on Windows without WSL2.
4. **Hover type info in `pran lsp`** — Implement `textDocument/hover` in `compiler/src/tooling/lsp.rs` returning inferred types and `pfun` signatures.
5. **Go-to-definition in `pran lsp`** — Track top-level `FnDecl`/`StructDecl`/`EnumDecl` spans and serve `textDocument/definition`.
6. **Emit DWARF debug info (`-g` flag)** — Add `-g` / `--debug` in `compiler/src/lib.rs` emitting `!DICompileUnit` and `!DILocation` metadata in `compiler/src/backend/llvm_pir.rs`.
7. **Unified GPU host launcher API** — Add a minimal CUDA/HIP buffer upload + kernel dispatch helper complementing existing `--target=gpu` (`.ptx`) and `--target=amdgpu` (`.s`) kernel emission.
8. **Directory walk for `pran fmt --check <dir>`** — Recursively format or check all `*.pran` files when a directory path is passed to `pran fmt`.
9. **Expand `Torture20` to floats, structs, enums & multithreaded stress** — Add `T21`–`T30` cases in `tests/torture20/` verifying AOT-vs-JIT parity across `f32`/`f64`, `mut self`, `match`, `?`, and multi-thread `Channel` pipelines.
10. **Emit `pfun` purity audit comments in LLVM IR** — Annotate emitted `.ll` functions in `llvm_pir.rs` with `; pfun(budget: ...)` and `; @checkfree verified`.
11. **Add `pran check --watch`** — Poll or watch modified `.pran` files and re-run `pran check` on save.
12. **Extend `pjson` for escaped strings and floating-point prices** — Keep zero-GC `--bundle=nogc` execution in `examples/systems/pjson.pran` while adding optional decimal parsing.
