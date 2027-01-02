# 6. Memory, Arenas & Containers

Instead of a single heap allocator trying to serve every workload, Pran gives you **five purpose-built memory primitives**, each matched to a distinct lifetime and access pattern:

| Primitive | Allocation Cost | Lifetime | Safety Guarantee |
| :--- | :--- | :--- | :--- |
| **2-Gen Copying GC** (`fun` only) | Fast bump in nursery | Automatic | Tracing GC (absent in `--bundle=nogc`) |
| **`Bucket[T]`** | $O(1)$ pointer bump | Current `pfun` frame | Non-escape (`E0103`), POD-only (`E0102`), optional `budget:` (`E0105`) |
| **`Slab[T]`** | 64-byte-aligned block | Caller-owned | POD-only (`E0102`), SIMD-friendly alignment |
| **`soa struct`** | Column-major `Slab` | Caller-owned | Contiguous column arrays for cache & AVX-512 auto-vectorization |
| **`Pool` (`PranDequePool`)** | $O(1)$ FIFO free-ring | Explicit handle `free()` | 32-bit generational handle traps **UAF & double-free** (`-1`) |
| **`Channel` (`PranChannel`)** | Lock-free SPSC ring | Explicit `destroy()` | Cache-line-padded, cross-thread linear move (`E0111`) |

## `Bucket[T]`: $O(1)$ Non-Escaping Scratch Arena

Inside a `pfun`, `Bucket[T](N)` bump-allocates contiguous POD elements from the thread-local bucket arena and rolls back automatically when the `pfun` returns:

- Zero `malloc` / `free` contention.
- Zero GC pressure.
- Compile-time POD check (`E0102`): non-POD types like `String`, `Vec`, `Map`, or `Box` cannot live in a `Bucket[T]` or `Slab[T]`.
- Compile-time non-escape check (`E0103`): bucket-backed pointers or slices cannot be returned or stored into caller parameters.
- Optional `--dev` poison mode marks rolled-back bucket memory so accidental misuse surfaces immediately.

## `Slab[T]` and First-Class `soa struct`

In an Array-of-Structs (AoS) layout, reading just the `x` coordinate of 10 million particles drags `y`, `vx`, and `vy` through your L1 cache—wasting 75% of memory bandwidth.

Prefixing a struct with `soa` instructs Pran to store each field in its own **64-byte-aligned contiguous column slice**:

```pran
soa struct Particle {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
}

@checkfree
pfun advance(mut px: Slice[f32], in vx: Slice[f32], dt: f32) -> f64 {
    var acc: f64 = 0.0
    if px.len == vx.len {
        for i in 0..px.len {
            let next = px[i] + vx[i] * dt
            px[i] = next
            acc = acc + (next as f64)
        }
    }
    acc
}

pfun(io) main() {
    var world = Slab[Particle](256)
    for i in 0..256 {
        world.x[i] = (i as f32) * 0.5f32
        world.vx[i] = 2.0f32
    }
    let total = advance(mut world.x, world.vx, 0.25f32)
    println("total={total}")
}
```

On the 10M-particle Intel Xeon Platinum 8481C benchmark (`152.6 MiB`), this layout lets Pran (`nogc+fm`) execute a pass in **`16.51 ms`**—beating `gcc -O3` (`17.76 ms`), Zig (`24.58 ms`), Go (`28.53 ms`), LuaJIT (`46.73 ms`), and V8 (`57.03 ms`).

## Generational `Pool` (`PranDequePool`)

When you need **millions of long-lived objects with random alloc/free churn**—game entities, network sessions, order-book nodes—neither a frame-scoped `Bucket[T]` nor a tracing GC is ideal.

Pran's built-in `Pool` (`use core.pool`) pairs a contiguous 64-byte-aligned slot arena with a FIFO free-index ring deque and a **32-bit generation counter per slot**:

- Every `pool.alloc()` returns a packed 64-bit generational handle (`slot_index` + `generation`).
- `pool.free(h)` validates the generation, increments it, and pushes the slot onto the FIFO free ring.
- Any subsequent **use-after-free** (`pool.get(stale_h)` / `pool.set(stale_h, ...)`) or **double-free** (`pool.free(stale_h)`) fails deterministically and returns `-1` instead of silently corrupting memory!

```pran
use core.pool

pfun(io) main() {
    let p = Pool(16, 32)
    let h = p.alloc()
    let _ = p.set(h, 0, 1234)
    let live_val = p.get(h, 0)
    let freed_ok = p.free(h)
    let uaf_val = p.get(h, 0)     // stale generation -> -1
    let df_val = p.free(h)        // double free -> -1
    println("live={live_val} freed={freed_ok} uaf={uaf_val} df={df_val}")
    p.destroy()
}
```

Output:

```text
live=1234 freed=0 uaf=-1 df=-1
```

On the 500k-live / 5M-churn Xeon benchmark, `Pool` finishes in **`172.04 ms`** (`p99.9 72.0 µs`, `39.5 MiB` RSS)—faster than C `malloc` (`226.0 ms`), Zig `malloc` (`245.5 ms`), and Rust `Box<Obj>` (`550.0 ms`), with `166×–611×` lower `p99.9` latency than Java G1, Node V8, and LuaJIT!

> **Benchmark honesty note:** A manual unsafe free-list in Zig is faster (`39.27 ms`) with no UAF/DF trapping, and a Rust `slotmap`/arena crate sits in the same safe-pool category. Inlining generational checks directly into LLVM IR is a top v0.3 priority.

## Cache-Line-Padded `Channel` (`PranChannel`)

For producer/consumer pipelines across OS threads, `std.channel` wraps Pran's lock-free cache-line-padded SPSC ring buffer (`Channel(cap)` with `send`, `recv`, `destroy`). When a handle is moved into a spawned thread via `pran_thread_spawn_owned(worker, handle)`, the compiler enforces **linear move semantics (`E0111`)** so the parent thread cannot touch the handle again.

## Flat Heap Primitives (`core.*`)

For idiomatic everyday collections in zero-GC code, use the embedded `core.*` structs instead of raw `alloc_bytes` / `mem_load_i64`:

- `VecI64` & real IEEE-754 `VecF64` (`core.vec`)
- `FlatMap` (`core.map` — open addressing, 70% auto-rehash, tombstones)
- `StrBuf` (`core.str` — growable UTF-8 builder)
- `RingBuf` (`core.ring` — power-of-two circular queue)
- `Pool` (`core.pool` — generational safe arena)

All of these are 100% `pfun` and work identically under `--bundle=nogc` and `--bundle=jit-nogc`. See [Chapter 10](10_stdlib_core.md) for the full API reference.
