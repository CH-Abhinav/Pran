# 7. Soundness & Error Index (`E0101`–`E0112`)

Every compile-time safety contract in Pran maps to a stable diagnostic code from **`E0101` through `E0112`**. Run `pran check <file>` for colored Rust-style caret diagnostics, or `pran check <file> --json` for machine-readable output:

```json
[
  {
    "code": "E0104",
    "severity": "error",
    "message": "Rule 4 aliasing error in 'bad' at 8:5: variable 'xs' passed multiple times to pfun 'add_inplace' with overlapping mut access",
    "file": "tests/negative/err_alias.pran",
    "line": 8,
    "col": 5,
    "snippet": "...",
    "why": "Rule 4 enforces disjoint mutability so pfun slices can lower to LLVM noalias safely.",
    "fix": "..."
  }
]
```

## Complete Error Code Summary

| Code | Rule Enforced | Quick Fix |
| :--- | :--- | :--- |
| **`E0101`** | GC call, GC `fun`, or `extern` missing `guarantee(no_gc)` inside `pfun` | Move GC work to `fun`, or mark a verified C extern `guarantee(no_gc)` |
| **`E0102`** | Non-POD type stored in `Bucket[T]` or `Slab[T]` | Store only POD scalars or POD structs |
| **`E0103`** | `Bucket[T]` or bucket-backed reference escaping its defining `pfun` | Return scalar/POD values or write output into a caller-owned `Slab[T]` |
| **`E0104`** | Rule 4 disjoint `mut` slice aliasing violation in `pfun` call | Pass distinct buffers or drop `mut` |
| **`E0105`** | Static `Bucket[T](N)` overrun beyond `pfun(budget: ...)` | Shrink `N` or raise the declared `budget:` |
| **`E0106`** | OS I/O call (or `extern` missing `guarantee(no_io)`) inside plain `pfun` | Mark `pfun(io)` or lift I/O to `fun` |
| **`E0107`** | `--bundle=nogc` build declares GC `fun main()` | Change entry point to `pfun main()` or `pfun(io) main()` |
| **`E0108`** | Unproved array/slice index inside `@checkfree pfun` | Loop `for i in 0..arr.len` or guard `if a.len == b.len` |
| **`E0109`** | Illegal `@gpu` operation (`fun`, `pfun(io)`, `Bucket[T]`, I/O, recursion) | Keep `@gpu` body pure, non-recursive scalar/buffer math |
| **`E0110`** | Non-leaf JVM bytecode lifted via `extern "JVM"` (e.g., `0xBB new`) | Lift only pure static numeric JVM methods |
| **`E0111`** | Use-after-move of handle passed to `pran_thread_spawn_owned` | Remove parent-scope references after ownership transfer |
| **`E0112`** | `pub(read)` mutation outside `impl`, non-exhaustive `match`/arity, or `?` mismatch | Fix visibility, cover all variants, or return `Option`/`Result` |

---

## Detailed Diagnostics & Fixes

### `E0101` — GC Call or Unverified `extern` Inside `pfun`

**Triggered when:** A `pfun` calls a GC `fun`, invokes `std.gc.*`, or calls an `extern "C"` function lacking `guarantee(no_gc)`.

```pran,compile_fail:E0101
fun gc_helper() -> i64 {
    let _ = std.gc.collect()
    1
}

pfun hot(x: i64) -> i64 {
    x + gc_helper()
}

pfun(io) main() {
    let _ = hot(5)
}
```

**Why:** Calling the GC inside a verified data-plane kernel would invalidate zero-GC latency guarantees and omit root registration.

**Fix:** Compute pure work inside `pfun` and invoke `gc_helper()` from `fun`.

### `E0102` — Non-POD Type in `Bucket[T]` or `Slab[T]`

**Triggered when:** `Bucket[T]` or `Slab[T]` is parameterized by a managed/non-POD type such as `String`, `Vec`, `Map`, or `Box`.

**Why:** `Bucket[T]` rolls back in $O(1)$ without running destructors or notifying the GC.

**Fix:** Store only scalars (`i32`, `i64`, `f32`, `f64`, `bool`) or flat POD structs.

### `E0103` — Bucket Escape Violation

**Triggered when:** A `pfun` returns a `Bucket[T]` or stores a bucket-backed reference into an external parameter.

```pran,compile_fail:E0103
pfun leaky() -> Bucket[f64] {
    var b = Bucket[f64](16)
    b
}

pfun(io) main() {
    let _ = leaky()
}
```

**Real `pran check` hint:** `Copy scalar/POD values out via return/leftover[T], or allocate long-lived output in a Slab[T].`

### `E0104` — Rule 4 Disjoint `mut` Aliasing Violation

**Triggered when:** The same variable is passed twice to a `pfun` where at least one parameter is `mut`.

```pran,compile_fail:E0104
@checkfree
pfun add_inplace(mut dst: Slice[f64], in src: Slice[f64]) {
    if dst.len == src.len {
        for i in 0..dst.len {
            dst[i] = dst[i] + src[i]
        }
    }
}

fun main() {
    var xs = Slab[f64](16)
    add_inplace(mut xs, xs)
}
```

**Real `pran check` hint:** `Rule 4 enforces disjoint mutability so pfun slices can lower to LLVM noalias safely.`

### `E0105` — Static `pfun(budget: ...)` Overrun

**Triggered when:** Static `Bucket[T](CONST_LEN)` allocations in a `pfun(budget: ...)` exceed the declared byte cap.

```pran,compile_fail:E0105
pfun(budget: 4.kb) too_big() -> f64 {
    var scratch = Bucket[f64](1024)   // 8192 bytes > 4096 bytes
    scratch[0]
}

pfun(io) main() {
    let _ = too_big()
}
```

**Real `pran check` output:** `Bucket allocation requires 8192 bytes, exceeding declared budget of 4096 bytes`.

### `E0106` — I/O Call Inside Plain `pfun`

**Triggered when:** Plain `pfun` calls `println`, `print`, `std.fs.*`, `std.net.*`, `std.env.*`, `std.process.*`, `std.log.*`, `pran_fs_*`, `pran_net_*`, `pran_env_*`, `pran_process_*`, `pran_eprint_*`, `pran_stdin_*`, `pran_stdout_*`, or an `extern "C"` missing `guarantee(no_io)`.

```pran,compile_fail:E0106
pfun pure_math(x: i64) -> i64 {
    println("nope {x}")
    x
}

pfun(io) main() {
    let _ = pure_math(3)
}
```

**Fix:** Declare `pfun(io)` or move I/O to the caller.

### `E0107` — `fun main()` Under `--bundle=nogc`

**Triggered when:** Compiling with `--bundle=nogc` while `main()` is declared as `fun` instead of `pfun` or `pfun(io)`.

**Fix:** Change `fun main()` to `pfun(io) main()`.

### `E0108` — Unproved Index Under `@checkfree`

**Triggered when:** An index inside `@checkfree pfun` cannot be statically proven `< arr.len`.

```pran,compile_fail:E0108
@checkfree
pfun unsafe_read(in xs: Slice[f64], idx: i64) -> f64 {
    xs[idx]
}

pfun(io) main() {
    var xs = Slab[f64](8)
    let _ = unsafe_read(xs, 12)
}
```

**Real `pran check` hint:** `@checkfree removes runtime bounds checks and requires a static proof that every index is in-bounds.`

**Fix:** Iterate `for i in 0..xs.len` or guard `if idx >= 0 && idx < xs.len`.

### `E0109` — Illegal `@gpu` Kernel Operation

**Triggered when:** A `@gpu` function is declared `fun` or `pfun(io)`, uses dynamic `Bucket[T]`, calls non-GPU functions, or calls itself recursively.

**Fix:** Keep `@gpu` functions pure, non-recursive scalar and buffer math (`gpu_tid_x()`, `gpu_bid_x()`, `gpu_bdim_x()`).

### `E0110` — JVM Pure-Leaf Lift Violation

**Triggered when:** A method inside an `extern "JVM" "path.jar"` block contains forbidden bytecode such as `0xBB new` (heap allocation), virtual/interface dispatch, monitors, or throws.

**Real `pran check` output:** `illegal opcode 0xBB new (heap allocation forbidden)`.

**Fix:** Lift only pure static numeric JVM leaf methods. See [Chapter 12](12_interop_c_and_jvm.md).

### `E0111` — Cross-Thread Linear Ownership Violation

**Triggered when:** A handle passed to `pran_thread_spawn_owned(worker_fn, handle)` is accessed again in the parent scope.

```pran,compile_fail:E0111
pfun worker(ch: ptr) -> i64 {
    pran_chan_recv(ch)
}

pfun(io) main() {
    let ch = pran_chan_new(16)
    let tid = pran_thread_spawn_owned(worker, ch)
    let _ = pran_chan_send(ch, 99)
    let _ = pran_thread_join(tid)
}
```

**Fix:** Send initial data *before* `pran_thread_spawn_owned`, or avoid touching `ch` in the parent after transfer.

### `E0112` — Visibility, Exhaustive `match`, or `?` Mismatch

Covers three closely related structural rules:

1. Mutating a `pub(read)` field outside its struct's `impl` block.
2. Non-exhaustive `match` on an `enum`, `Option`, or `Result`, or wrong variant tuple arity.
3. Using postfix `?` inside a function that does not return `Option[T]` or `Result[T, E]`.
