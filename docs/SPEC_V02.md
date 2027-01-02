# Pran Language Specification (v0.2.0)

This specification defines the implemented, verified behavior of **Pran v0.2.0** (`stage0` Rust compiler + C11 runtime + embedded 22-module standard library). Features not listed here—such as `async`/`await`, traits, closures/lambdas, macros, package registry (`pran add`), or `'a` lifetimes—are **not** in v0.2.0.

## 1. Two-Tier Execution Model

- **`fun`**: Managed control-plane function with access to the 2-generation GC (`std.gc.*`), OS I/O, networking, and live Cranelift hot-rule compilation.
- **`pfun`**: Compile-time-verified zero-GC, zero-I/O data-plane function. Calling `pfun` from `fun` incurs zero runtime detach/reattach fences.
- **`pfun(io)`**: Zero-GC function permitted to execute OS I/O (`println`, `std.fs.*`, `std.net.*`, `std.env.*`, `std.process.*`, `std.log.*`, and `extern` with `guarantee(no_gc)`). Required for `main()` under `--bundle=nogc` (`E0107`).
- **`pfun(budget: N.b|kb|mb)`**: Enforces a compile-time cap across all static `Bucket[T](CONST_LEN)` allocations in the function body (`E0105`).

## 2. Types, Aggregates, and Errors

- **Scalars:** `i32`, `i64`, `u32`, `f32`, `f64`, `bool`, `str`, `ptr`, `void`.
- **Aggregates:** flat `struct` (with private default, `pub`, and `pub(read)` field visibility), `soa struct` (contiguous column-major layout in `Slab[T]`), `impl` blocks with `new(... = default)` constructors and `in self` / `mut self` receivers, tagged `enum` with exhaustive `match`, square-bracket generics `[T]` (monomorphized), and compile-time unrolled `const for i in 0..N`.
- **Error Handling:** `Option[T]` (`T?`: `Some`/`None`), `Result[T, E]` (`T ! E`: `Ok`/`Err`), exhaustive `match`, postfix `?` (`E0112`), and LIFO `defer`. No `null` and no exceptions.
- **Control Flow & Logic:** Expression `if`/`else`, `while`, `loop`, `for i in lo..hi`, nested `break`/`continue`, block-scoped variable shadowing, and true short-circuit `&&`/`||`.
- **Strings:** Normal `"..."` interpolates `{expr}` (escape literal `{` as `{{`); raw `r"..."` disables interpolation.

## 3. Pran IR (`PIR` / `PRAN_PIR_V1`)

Every program lowers once from monomorphized, sema-checked AST into a strongly typed, slot-and-SSA 3-address IR (`compiler/src/pir/`):

- **Types (`PirType`):** `Void`, `I1`, `I32`, `I64`, `F32`, `F64`, `Ptr`, `Struct(String)`, `Enum(String)`, `Slice(Box<PirType>)`, `SoaSlab(String)`, `Opt(Box<PirType>)`, `Res(Box<PirType>)`.
- **Function Proof Metadata (`PirFnMeta`):** `is_pfun`, `allow_io`, `is_checkfree`, `is_fastmath`, `is_replay`, `is_gpu`, `is_wasm`, `is_export_c`, `is_inline`, `is_pub`, `budget_bytes`, `uses_bucket`.
- **Codec (`PRAN_PIR_V1`):** Deterministic text serialization with a 64-bit FNV-1a integrity checksum.
- **Verifier (`pir::verify::verify_module`):** Enforces block termination, valid target IDs, defined `ValueId`/`SlotId` references, zero GC calls in `pfun` (`E0101`), and zero OS I/O calls in plain `pfun` (`E0106`) before Cranelift JIT or LLVM code generation.

## 4. Attributes

- `@checkfree`: Every array/slice index must be statically proven in-bounds (`E0108`).
- `@fastmath`: Enables LLVM fast-math / FMA contraction.
- `@replay`: Redirects `core.debug.assert` failures to `pran_replay_assert`, writing `/tmp/pran_<fn>.replay` (`PRAN_REPLAY_V1`) and exiting with status `2`.
- `@gpu`: Pure, non-recursive scalar/buffer kernel subset targeting `nvptx64-nvidia-cuda` and `amdgcn-amd-amdhsa` (`E0109`). Kernel module emission only in v0.2.0.
- `@wasm` / `@export_c`: Exports freestanding WebAssembly or C-ABI shared library (`--lib`) symbols.
- `@inline`: Requests inlining of hot helpers.

## 5. Static Soundness Error Codes (`E0101`–`E0112`)

| Code | Condition |
| :--- | :--- |
| `E0101` | GC call, GC `fun`, or `extern` lacking `guarantee(no_gc)` inside `pfun` |
| `E0102` | Non-POD element type stored in `Bucket[T]` or `Slab[T]` |
| `E0103` | `Bucket[T]` or bucket-backed reference escaping its defining `pfun` |
| `E0104` | Rule 4 disjoint `mut` aliasing violation in a `pfun` call |
| `E0105` | Static `Bucket[T](N)` byte count exceeds `pfun(budget: ...)` |
| `E0106` | OS I/O call (or `extern` lacking `guarantee(no_io)`) inside plain `pfun` |
| `E0107` | `--bundle=nogc` program declares GC `fun main()` |
| `E0108` | Unproved array/slice index inside `@checkfree pfun` |
| `E0109` | Illegal `@gpu` operation (`fun`, `pfun(io)`, `Bucket[T]`, I/O, recursion) |
| `E0110` | Non-leaf JVM bytecode (`0xBB new`, virtual dispatch, monitors, throws) |
| `E0111` | Parent-scope use-after-move after `pran_thread_spawn_owned` |
| `E0112` | `pub(read)` mutation outside `impl`, non-exhaustive `match`/arity, or `?` return mismatch |

## 6. Execution Bundles & Cross-Targets

- `--bundle=aot` (default): LLVM AOT native binary + 2-Gen GC.
- `--bundle=nogc` (`--no-gc`): LLVM AOT native binary, zero GC symbols linked.
- `--bundle=jit`: Cranelift 0.116 JIT + prebuilt `pran_rt_gc.{so,dll,dylib}` + Adaptive Laws.
- `--bundle=jit-nogc`: Cranelift 0.116 JIT + prebuilt `pran_rt_nogc.{so,dll,dylib}`, zero GC.
- `--target=wasm`: `wasm32-unknown-unknown` freestanding `.wasm`.
- `--target=gpu`: `nvptx64-nvidia-cuda` `.ptx` kernel module.
- `--target=amdgpu`: `amdgcn-amd-amdhsa` `.s` kernel module.
- `--lib`: C-ABI shared library + generated `<stdint.h>` header.

## 7. Embedded Standard Library (22 Modules)

- **`core.*` (11 pure `pfun` modules):** `math`, `hash`, `rand`, `bytes`, `str`, `vec`, `map`, `ring`, `pool`, `sort`, `json`.
- **`std.*` (11 OS/concurrency modules):** `env`, `time`, `io`, `fs`, `path`, `net`, `thread`, `sync`, `channel`, `process`, `log`.
- Built-in GC intrinsics (`std.gc.*`) are restricted to `fun` and rejected in `pfun` (`E0101`).
