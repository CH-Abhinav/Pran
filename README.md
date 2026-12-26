# Pran (`pran-lang`)

Pran is a two-tier systems programming language combining ergonomic GC-managed control-plane code (`fun`) with deterministic, zero-GC data-plane code (`pfun`) inside a single binary, type system, and zero-FFI address space.

## Key Features

- **0 ns `pfun` Compile-Time Memory Filter:** Pure `pfun` leaves inline directly into `fun` with zero detach/reattach fences. Bump-arena `mark`/`reset` is emitted only when a `pfun` allocates into `Bucket[T]` or calls `checkpoint()`/`rollback()`.
- **GC-Owned Opaque Buckets & `--bundle=nogc`:** Thread-local 64-byte-aligned bump arenas registered as untraced opaque regions (`PRAN_GC_FLAG_BUCKET`) in Hybrid GC mode, or compiled bare-metal with `-DPRAN_NO_GC`.
- **Deque-Backed Generational Pool (`PranDequePool`):** FIFO-reused contiguous slot arena with 32-bit per-slot generation counters (`(gen << 32) | idx`) catching use-after-free and double-free deterministically.
- **Cross-Thread Linear Ownership Safety:** Compile-time linear move tracking on `pran_thread_spawn_owned(worker_fn, handle)` paired with cache-line-padded SPSC `PranChannel`.
- **Dual Backends:**
  - Direct **LLVM IR AOT** (`--bundle=aot`, `--bundle=nogc`, `--target=wasm`, `--target=gpu` NVPTX64 `sm_80`, `--target=amdgpu` `gfx1100`, `--lib` `.so` + C `.h`).
  - **Cranelift 0.116 Small JIT** (`--bundle=jit`, `--bundle=jit-nogc`) with in-process live `pfun` hot-rule compilation (`pran_jit_compile_rule`) and Runtime-PGO megamorphic speculative devirtualization (`pran_jit_pgo_compile_mega`).
- **Pure-Leaf JVM Bytecode Lifting:** Direct `.class`/`.jar` bytecode verification and LLVM IR lifting into `--bundle=nogc` with zero JVM/JNI/GC symbols.

## Quick Start (Linux / WSL2)

```bash
cargo build --release
./target/release/pranc run examples/point_demo.pran
./target/release/pranc build examples/nogc_cli.pran --bundle=nogc --release -o /tmp/nogc_cli
./target/release/pranc run examples/pran_exchange.pran --bundle=jit
bash scripts/verify_all.sh
```

## Layout

- `src/` — Rust compiler (`pranc`): lexer, AST, parser, monomorphizer, semantic verifier, JVM bytecode lifter, LLVM IR backend, Cranelift 0.116 JIT backend.
- `runtime/pran_rt.c` — C11 runtime (Bucket, 2-Gen GC, DequePool, Channel, Ring, SIMD reductions, Replay, HTTP/1.1 telemetry server).
- `examples/` — Pran-only feature and architecture demos.
- `benchmarks/` — Pran-only compute benchmarks (`world_sim`, `matmul_512`, `dijkstra_200k`).
- `tests/` — Compile-time negative tests (`err_*.pran`) and `@replay` runtime crash test.
- `docs/PRAN_V01_SPEC.md` — Language specification summary.
