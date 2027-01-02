# 8. Pran IR (`PIR`) & Execution Bundles

In v0.2.0, Pran compiles every program through **one strongly typed, independently verifiable middle-end: Pran IR (`PIR`)**.

```text
.pran ──► Lex / Parse ──► Modules ─► Mono ─► Sema
                                              │
                                              ▼
                       ┌──────────────────────────────────┐
                       │   Pran IR (PIR) + Verifier       │◄──► app.pir (PRAN_PIR_V1)
                       │  (Typed Slots + pfun Proof Check)│
                       └────────┬────────────────┬────────┘
                                ▼                ▼
                        LLVM IR Backend    Cranelift JIT Backend
                     (AOT, nogc, WASM,    (JIT, jit-nogc,
                       PTX, AMDGPU, lib)   Adaptive Laws)
```

## Why One Typed IR Matters

Before v0.2.0, LLVM and Cranelift lowered the AST independently—causing drift on `f32`/`f64`, flat structs, `impl` methods, short-circuit `&&`/`||`, and nested loops. With `compiler/src/pir/`:

- **Every language feature is lowered once** in `pir/lower.rs`: lexical shadowing, short-circuit `&&`/`||`, `if`/`else` expressions, `while`/`loop`/`for`, `break`/`continue`, `match`, `?`, LIFO `defer`, default constructor args, `mut self` receivers, `Slab`/`Bucket`/`soa struct`, `Option`/`Result`, and `extern`/`@gpu`/`@wasm`/`@replay` metadata.
- **Typed local slots instead of fragile manual $\phi$-nodes:** `PIR` uses SSA temporaries (`ValueId(u32)`) paired with typed local slots (`SlotLoad`, `SlotStore`, `SlotAddr`). Both LLVM (`alloca` + `mem2reg`) and Cranelift (`FunctionBuilder::declare_var` / `StackSlot`) lower typed slots straight to optimal machine registers!
- **Shared aggregate ABI:** Both backends pass/return multi-field structs and enums identically via hidden `sret` pointers and `StackSlot` / `alloca` storage.

### `PirType` System

`Void`, `I1`, `I32`, `I64`, `F32`, `F64`, `Ptr`, `Struct(String)`, `Enum(String)`, `Slice(Box<PirType>)`, `SoaSlab(String)`, `Opt(Box<PirType>)`, `Res(Box<PirType>)`.

### Proof Metadata (`PirFnMeta`)

Every `PirFunc` carries its verified contracts right in the IR header: `is_pfun`, `allow_io`, `is_checkfree`, `is_fastmath`, `is_replay`, `is_gpu`, `is_wasm`, `is_export_c`, `is_inline`, `is_pub`, `budget_bytes`, and `uses_bucket`.

## Portable, Proof-Carrying `.pir` Files (`PRAN_PIR_V1`)

You can emit a standalone, checksum-verified `.pir` file from any `.pran` program and run it later **with zero source files present**:

```bash
pran build examples/basics/ergonomic_demo.pran --emit=pir -o ergonomic.pir
pran check ergonomic.pir
pran run ergonomic.pir
```

Every `PRAN_PIR_V1` file contains a **64-bit FNV-1a integrity hash** (`compiler/src/pir/codec.rs`). When `pran check` or `pran run` loads a `.pir` file, it:

1. Verifies the `PRAN_PIR_V1` magic header and recomputes the FNV-1a checksum—rejecting corrupted or modified files.
2. Runs **`pir::verify::verify_module(&pir)`** independently on the IR:
   - Every basic block ends with a valid terminator targeting valid block IDs.
   - Every referenced `ValueId` and `SlotId` is defined in the function.
   - Any function marked `is_pfun == true` contains **zero** calls to `pran_gc_*` or GC `fun`s (`E0101`).
   - Any plain `pfun` (`allow_io == false`) contains **zero** OS I/O calls (`pran_fs_*`, `pran_net_*`, `pran_print_*`, `pran_env_*`, `pran_process_*`, `E0106`).
3. Only after verification passes does Cranelift JIT compile a single instruction!

> **Tamper resistance:** Even if an attacker manually edits a `.pir` file and recomputes the FNV-1a hash to sneak a `pran_gc_alloc` call into a `pfun`, `pir/verify.rs` rejects the file before execution.

## The Four Execution Bundles

| Bundle Flag | Backend | GC Linked? | Typical Use |
| :--- | :--- | :---: | :--- |
| `--bundle=aot` (default) | LLVM IR → native binary | Yes (2-Gen GC) | Full apps combining `fun` control plane + `pfun` data plane |
| `--bundle=nogc` (`--no-gc`) | LLVM IR → native binary | **No** | Minimal ~32 KB binaries, embedded/CLI/KV servers (`E0107` enforces `pfun` `main`) |
| `--bundle=jit` | Cranelift 0.116 JIT | Yes | Instant execution, zero-GCC on Windows/Linux/macOS, Adaptive JIT laws |
| `--bundle=jit-nogc` | Cranelift 0.116 JIT | **No** | Zero-GC, zero-GCC instant execution with prebuilt `pran_rt_nogc.{dll,so,dylib}` |

### Inspection Flags

- `--emit=pir` (or `--emit=ir`): Print/write verified `PRAN_PIR_V1` IR.
- `--emit=llvm`: Print/write LLVM IR emitted by `compiler/src/backend/llvm_pir.rs`.
- `--emit=ast`: Print the parsed AST after module resolution.
