# Pran Compiler Architecture (v0.2.0)

Pran's `stage0` compiler is a lean Rust workspace (`compiler/`) paired with a minimal C11 runtime (`runtime/`) and 22 embedded `.pran` standard library modules (`stdlib/`).

## End-to-End Pipeline

```text
  .pran source (+ embedded stdlib/ & local multi-file imports)
       │
       ▼
  compiler/src/frontend/
  ├── lexer.rs     Go-style optional semicolons, string interpolation ({{), raw r"..."
  ├── ast.rs       Typed AST nodes, attributes, pfun modifiers, extern guarantees
  ├── parser.rs    LL(1)-fast parser with [T] generics
  ├── modules.rs   include_str! stdlib registry (22 modules) + local use + cycle detection
  ├── mono.rs      Monomorphization + const for unrolling
  ├── sema.rs      Type checking + E0101–E0112 static soundness checks
  └── diag.rs      Colored caret diagnostics & --json output
       │
       ▼
  compiler/src/pir/
  ├── ir.rs        PirModule, PirType, PirFnMeta, typed slot + SSA 3-address PirInst
  ├── lower.rs     Single AST -> PIR lowering (shadowing, &&/||, match, ?, defer, mut self)
  ├── verify.rs    Independent IR verifier (CFG, ValueId/SlotId, pfun no_gc/no_io proofs)
  └── codec.rs     PRAN_PIR_V1 text codec with 64-bit FNV-1a integrity hash
       │
       ├──────────────────────────────────────┐
       ▼                                      ▼
  compiler/src/backend/llvm_pir.rs      compiler/src/backend/cranelift_pir.rs
  (Shared PirType & sret ABI)           (Shared PirType & sret ABI)
  ├── Native AOT (--bundle=aot / nogc)  ├── Cranelift 0.116 JIT (--bundle=jit / jit-nogc)
  ├── Shared C-ABI lib (--lib + .h)     ├── Direct .pir execution (pran run app.pir)
  ├── WASM32 (--target=wasm)            ├── Live hot-rule Promise Gate
  ├── NVPTX64 (--target=gpu)            └── Prebuilt runtime .so/.dll/.dylib (0 GCC!)
  └── AMDGPU (--target=amdgpu)
```

## Supporting Subsystems

| Path | Responsibility |
| :--- | :--- |
| `compiler/src/backend/jvm_lift.rs` | `.jar`/`.class` pure-leaf bytecode verifier (`E0110`) and lifter (0 JVM/JNI symbols) |
| `compiler/src/backend/llvm.rs` | Target flags, `CodegenOpts`, and shared LLVM helpers |
| `compiler/src/backend/cranelift.rs` | `AdaptiveRuntime` host glue, hot-path `fn_ptr` table, `CACHED_ADAPTIVE_ISA`, prebuilt library binding |
| `compiler/src/runtime_laws/adaptive.rs` | `Algorithm1Controller`, `ShadowTaxModel`, `LightConeController`, `LindyController` |
| `compiler/src/tooling/fmt.rs` | Canonical formatter (`pran fmt [--check]`) |
| `compiler/src/tooling/lsp.rs` | Zero-dependency LSP server (`pran lsp`) |
| `compiler/src/tooling/serve.rs` | Zero-Python static HTTP + `application/wasm` dev server (`pran serve`) |
| `compiler/src/lib.rs` | Unified CLI driver (`pran` & `pranc`) + prebuilt runtime library resolver |
| `runtime/pran_rt.h` & `runtime/pran_rt.c` | Minimal C11 runtime: 2-Gen GC, Bucket, Slab, `PranDequePool`, `PranChannel`, TCP/epoll/Winsock2, Mutex, Atomics, Replay, `--dev` lie detector |
| `runtime/build_rt.{sh,ps1}` | Precompiles static (`.a`/`.lib`) and shared (`.so`/`.dll`/`.dylib`) runtime libs (0 warnings; 0 MinGW DLL deps on Windows) |
| `stdlib/core/` & `stdlib/std/` | 22 real `.pran` modules embedded via `include_str!` |

## Runtime Library Lookup Order

When executing `--bundle=jit` or `--bundle=jit-nogc`, `compiler/src/lib.rs` resolves prebuilt runtime libraries in order:

1. `<exe_dir>/../lib/` (standard release archive & installer layout)
2. `<exe_dir>/lib/` and `<exe_dir>/`
3. `dist/lib/` (local contributor builds)
4. Fallback: compile embedded `runtime/pran_rt.c` into user cache via `gcc`.

## Key ABI Design Decision: Typed Slots + Hidden `sret`

`PIR` intentionally avoids brittle hand-rolled SSA $\phi$-nodes by pairing SSA temporaries (`ValueId(u32)`) with typed local slots (`SlotLoad`, `SlotStore`, `SlotAddr`). Both LLVM (`alloca` + `mem2reg`) and Cranelift (`FunctionBuilder::declare_var` / `StackSlot`) promote slots into optimal registers automatically, and both backends pass/return multi-field structs and enums identically via hidden `sret` pointers.
