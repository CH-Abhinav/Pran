# 5. `fun` and `pfun`: Zero-Lifetime Design

The single idea that defines Pran is its **two-tier function model**: instead of forcing every function in your program through a borrow checker with `'a` lifetimes—or forcing every hot loop to tolerate a tracing garbage collector—Pran separates control plane from data plane directly in the function signature.

## The Three Function Modes

| Signature | GC Allowed? | OS I/O Allowed? | Primary Role |
| :--- | :---: | :---: | :--- |
| `fun` | Yes (2-Gen GC) | Yes | Control plane: CLI orchestration, HTTP setup, managed objects, adaptive JIT hosting |
| `pfun(io)` | **No** | Yes | Zero-GC entry points (`main()` under `--bundle=nogc`), networking, filesystem, logging |
| `pfun` | **No** | **No** | Pure verified data plane: physics, graph kernels, parsers, `@gpu`, `@wasm`, adaptive JIT hot rules |

Optional budget modifier:

- `pfun(budget: N.b | N.kb | N.mb)` enforces a **compile-time static byte cap** across all `Bucket[T](CONST_LEN)` allocations in the function body (`E0105` on overrun).

## Why Calling `pfun` From `fun` Costs 0 ns

In many managed languages, crossing from GC code into native/unsafe code requires a JNI transition, pin/unpin fence, or safepoint poll.

In Pran, `fun` and `pfun` share **one ABI, one stack, and one address space** inside the same LLVM / Cranelift module:

- Pure `pfun` functions never touch GC roots or GC allocators.
- Calling `pfun` from `fun` is an ordinary direct function call—and under LLVM `--release`, small `pfun` leaves inline directly into their callers.
- No detach/reattach barriers exist anywhere in the runtime.

## Why Pran Needs Zero `'a` Lifetimes

Borrow checkers track per-reference lifetimes because arbitrary heap pointers can outlive arbitrary stack frames. Inside `pfun`, Pran replaces general lifetime graphs with **four simple, local, decidable rules**:

1. **No GC pointers enter or get allocated in `pfun`** (`E0101`).
2. **Every `Bucket[T]` belongs to its defining `pfun`** and cannot escape via `return` or be stored into caller parameters (`E0103`).
3. **Rule 4 Disjoint `mut` Aliasing:** No variable may be passed twice to a `pfun` when at least one parameter is `mut` (`E0104`), allowing LLVM to emit `noalias` safely.
4. **Long-lived data uses caller-owned `Slab[T]`, flat `Vec*`/`FlatMap`/`StrBuf`, or generational `Pool`** (`uaf`/`df` trapped deterministically).

```pran
@checkfree
pfun axpy(mut dst: Slice[f64], in src: Slice[f64], a: f64) {
    if dst.len == src.len {
        for i in 0..dst.len {
            dst[i] = dst[i] + src[i] * a
        }
    }
}

pfun(budget: 4.kb) scratch_total(n: i64) -> i64 {
    var tmp = Bucket[i64](256)   // 256 * 8 = 2048 B <= 4096 B
    tmp[0] = n
    tmp[0]
}

pfun(io) main() {
    let total = scratch_total(42)
    println("total={total}")
}
```

## Try Breaking It

### Calling OS I/O Inside Plain `pfun` (`E0106`)

```pran,compile_fail:E0106
pfun compute(x: i64) -> i64 {
    println("debug {x}")
    x + 1
}

pfun(io) main() {
    let _ = compute(1)
}
```

Because `println` is an I/O call, plain `pfun compute` fails with **`E0106: I/O call 'println' requires pfun(io)`**. Move logging to `fun` / `pfun(io)`, or change the signature to `pfun(io) compute(...)`.

### GC `fun main()` Under `--bundle=nogc` (`E0107`)

When building with `--bundle=nogc` (zero GC symbols linked in), `main()` must be declared `pfun` or `pfun(io)` rather than `fun`. Otherwise `pran check --bundle=nogc` rejects it with **`E0107`**.

## Double-Checked Purity

Unlike systems that check purity only on the AST, Pran enforces `pfun` rules **twice**:

1. **Frontend Sema (`compiler/src/frontend/sema.rs`):** Rich caret diagnostics (`E0101`–`E0112`) with `why` and `fix` hints.
2. **PIR Verifier (`compiler/src/pir/verify.rs`):** Independent verification directly on Pran IR—even for precompiled `.pir` files handed to `pran run app.pir` without source code!
