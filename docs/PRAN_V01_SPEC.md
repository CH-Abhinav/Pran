# Pran Language Specification Summary (v0.1)

## Two-Tier Execution Model

- **`fun`**: Normal managed control-plane function with access to the 2-generation GC (`std.gc.*`), OS I/O (`std.fs.*`, `println`), HTTP telemetry, and live Cranelift hot-rule compilation.
- **`pfun`**: Compile-time-verified zero-GC data-plane function. Calling `pfun` from `fun` incurs **zero** runtime detach/reattach fences; LLVM inlines pure leaves directly.
- **`pfun(io)`**: Zero-GC function permitted to perform I/O (`println`, `print`, `std.fs.*`, `extern "C"` with `guarantee(no_gc)`).

## Attributes & Modifiers

- `@checkfree`: Every array/slice index expression must be statically proven in-bounds.
- `@fastmath`: Enables LLVM fast-math / FMA contraction for the function.
- `@replay`: Redirects `core.debug.assert` failures to `pran_replay_assert`, writing `/tmp/pran_<fn>.replay` with header `PRAN_REPLAY_V1` and exiting with code `2`.
- `@gpu`: Restricts body to GPU-legal pure scalar/buffer math (rejects `fun`, `pfun(io)`, dynamic `Bucket[T]`, recursion). Lowers to NVPTX64 (`sm_80`) and AMDGPU (`gfx1100`).

## Static Soundness Rules (`src/sema.rs`)

1. Plain `pfun` cannot call GC `fun`, allocate via `std.gc.*`, or perform I/O.
2. `extern "C"` called from `pfun` requires `guarantee(no_gc, no_io)` (or `guarantee(no_gc)` in `pfun(io)`).
3. `--bundle=nogc` requires `main()` to be `pfun` or `pfun(io)`.
4. **Rule 4 (Disjoint `mut` Aliasing):** Passing the same variable twice to a `pfun` where at least one parameter is `mut` is a compile error.
5. **Bucket Non-Escape:** Returning a `Bucket[T]` or storing a bucket-backed reference so it escapes its defining `pfun` is a compile error.
6. **Field Visibility:** `pub(read)` fields may only be mutated inside `impl` blocks for their struct.
7. **Exhaustive `match`:** Enum `match` statements must cover all variants with exact tuple arity.
8. **`?` Compatibility:** Postfix `?` requires an `Option[T]` (`T?`) or `Result[T, E]` (`T ! E`) return type.
9. **JVM Pure-Leaf Gate:** `extern "JVM"` lifting rejects bytecodes allocating objects (`0xBB new`), virtual/interface dispatch, monitors, or throws.
10. **Cross-Thread Linear Move:** Passing a handle to `pran_thread_spawn_owned(worker_fn, handle)` consumes `handle`; any later use in the parent scope is a compile error.

## Memory Containers & Primitives

- `Slice[T]`, `Slab[T]`, `Bucket[T]` (bump arena with `checkpoint()`, `rollback(cp)`, `used_bytes()`).
- `PranDequePool` (contiguous 64-byte-aligned slot arena + FIFO free-index ring deque + 32-bit generation counter).
- `PranChannel` (cache-line-padded lock-free SPSC ring).
- `T?` (`Option[T]`), `T ! E` (`Result[T, E]`).
- `const for i in 0..N` (unrolled at compile time during monomorphization).
