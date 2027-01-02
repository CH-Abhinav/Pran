# Pran v0.2.0 — AI Coding Agent Skill Guide

Pran is a two-tier systems programming language pairing GC-managed control-plane code (`fun`) with statically verified zero-GC data-plane code (`pfun`), lowered once through strongly typed **Pran IR (`PIR` / `PRAN_PIR_V1`)** to both LLVM AOT and Cranelift JIT.

> **Complete single-file AI context:** Fetch [`https://ch-abhinav.github.io/Pran/llms-full.txt`](https://ch-abhinav.github.io/Pran/llms-full.txt) (auto-generated from The Pran Book + exact `stdlib/**/*.pran` signatures).

## 1. Zero-Cargo Install & Agent Verification Loop

- **Linux / macOS:** `curl -fsSL https://ch-abhinav.github.io/Pran/install.sh | sh`
- **Windows PowerShell:** `irm https://ch-abhinav.github.io/Pran/install.ps1 | iex`
- **Windows GUI Setup:** `pran-v0.2.0-x86_64-windows-setup.exe` (GitHub Releases)

No Cargo, Rust, or GCC needed for `check`, `fmt`, `lsp`, `serve`, `--emit=pir`, `pran run app.pir`, or `--bundle=jit` / `--bundle=jit-nogc`.

```bash
pran new my_app
pran check file.pran --json                    # Structured diagnostics: code/severity/line/col/why/fix
pran run file.pran --bundle=jit-nogc           # Zero-GCC Cranelift JIT (zero GC)
pran run file.pran --bundle=jit                # Zero-GCC Cranelift JIT (with Adaptive Laws + GC)
pran build file.pran --emit=pir -o app.pir     # Portable PRAN_PIR_V1 + FNV-1a checksum
pran run app.pir                               # Verifies checksum + pfun IR proof, then JIT-runs
pran build file.pran --bundle=nogc --release -o app   # Minimal LLVM AOT binary (~32 KB)
pran test                                      # Negative soundness suite (tests/negative/)
pran fmt file.pran --check                     # Canonical formatter check
```

## 2. Idiomatic Pran v0.2.0 Template (Do Not Use Raw `alloc_bytes` When Stdlib Fits)

```pran
use core.vec
use core.map
use core.str
use core.rand
use core.math

struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    new(x: f32, y: f32 = 0.0) -> Point {
        Point { x: x, y: y }
    }
    pfun length_sq(in self) -> f32 {
        self.x * self.x + self.y * self.y
    }
}

pfun(io) main() {
    let p = Point(3.0, 4.0)
    let v = VecI64()
    v.push(10)
    v.push(32)
    let vf = VecF64()
    vf.push(1.5)
    vf.push(2.25)
    let m = FlatMap()
    m.insert(7, 42)
    let sb = StrBuf()
    sb.push_str("Pran v0.")
    sb.push_i64(2)
    var rng = Rng(42)
    let r = rng.range(1, 100)
    let lsq = p.length_sq()
    let fsum = vf.get(0) + vf.get(1)
    let s = sb.as_str()
    println("{s} lsq={lsq} sum={v.get(0) + v.get(1)} fsum={fsum} m={m.get(7)} r={r}")
    v.free()
    vf.free()
    m.free()
    sb.free()
}
```

## 3. Hard Syntax Rules (Do NOT Hallucinate)

- **Not in v0.2.0:** `async`/`await`, traits/interfaces, closures/lambdas, macros, `pran add` package registry, Rust lifetimes `'a`.
- **Bindings:** `let` (immutable), `var` (mutable). Semicolons optional.
- **Generics:** Square brackets `[T]` (`Slice[T]`, `Slab[T]`, `Bucket[T]`, `Option[T]`, `Result[T, E]`).
- **String escaping:** Normal `"..."` interpolates `{expr}`; escape literal `{` as `{{` (e.g. `"{{\"id\": 77}}"`). Use `r"..."` for raw strings.
- **Errors:** `T?` (`Some`/`None`), `T ! E` (`Ok`/`Err`), exhaustive `match`, postfix `?`, LIFO `defer`.
- **Tiers:** `fun` (GC+IO), `pfun(io)` (zero GC, IO allowed), `pfun` (zero GC, zero IO), `pfun(budget: N.kb)`.
- **Attributes:** `@checkfree`, `@fastmath`, `@replay`, `@gpu`, `@inline`, `@wasm`, `@export_c`.

## 4. Embedded 22-Module Standard Library

- **`core.*` (11 pure `pfun`):** `core.vec` (`VecI64`, `VecF64`), `core.map` (`FlatMap`), `core.str` (`StrBuf`), `core.rand` (`Rng` — `mut self`), `core.ring` (`RingBuf`), `core.pool` (`Pool`), `core.math` (`abs_i64`..`lerp_i64`, `pow_f64`/`exp_f64`/`log_f64`/`floor_f64`/`ceil_f64`), `core.hash`, `core.bytes`, `core.sort`, `core.json`.
- **`std.*` (11 OS/concurrency):** `std.fs` (`pfun(io)`), `std.path`, `std.io` (`pfun(io)`), `std.env` (`pfun(io)`), `std.time`, `std.net` (`pfun(io)`), `std.thread`, `std.sync` (`Mutex`, atomics), `std.channel` (`Channel`), `std.process` (`pfun(io)`), `std.log` (`pfun(io)`).
- Compiler intrinsics: `std.gc.*` (only in `fun`; rejected with `E0101` in `pfun`).

## 5. Diagnostic Codes (`E0101`–`E0112`)

| Code | Rule | Fix |
| :--- | :--- | :--- |
| `E0101` | GC call / GC `fun` / missing `guarantee(no_gc)` in `pfun` | Move GC work to `fun` or add `guarantee(no_gc)` |
| `E0102` | Non-POD type in `Bucket[T]`/`Slab[T]` | Use POD scalars or flat POD structs |
| `E0103` | `Bucket[T]` reference escaping defining `pfun` | Return scalar/POD copy or write to caller `Slab[T]` |
| `E0104` | Rule 4 disjoint `mut` aliasing violation (`f(mut x, x)`) | Pass distinct buffers or drop `mut` |
| `E0105` | Static `Bucket[T](N)` exceeds `pfun(budget: ...)` | Shrink `N` or raise `budget` |
| `E0106` | I/O call (or missing `guarantee(no_io)`) in plain `pfun` | Change to `pfun(io)` or lift I/O to `fun` |
| `E0107` | `--bundle=nogc` with GC `fun main()` | Declare `pfun(io) main()` |
| `E0108` | Unproved index inside `@checkfree pfun` | Loop `for i in 0..arr.len` or guard `if a.len == b.len` |
| `E0109` | Illegal `@gpu` op (recursion, I/O, `Bucket`, `fun`) | Keep `@gpu` pure non-recursive scalar/buffer math |
| `E0110` | Non-leaf JVM bytecode (`0xBB new`, throws, virtual calls) | Lift only pure static numeric leaf methods |
| `E0111` | Use-after-move after `pran_thread_spawn_owned` | Remove parent-scope use after transfer |
| `E0112` | `pub(read)` mutation, non-exhaustive `match`/arity, or `?` mismatch | Fix visibility, cover all variants, or return `Option`/`Result` |

## 6. Adaptive JIT Runtime Laws (`--bundle=jit` / `--bundle=jit-nogc`)

```pran,ignore
let h = pran_adaptive_new(policy_id, cache_cap, param_a_milli, param_b_milli)
// 0=PureAOT, 1=PureEager, 2=FixedGlobalT, 3=Algorithm1, 4=LightConeODE, 5=LindyCurve
let _ = pran_adaptive_register_rule(h, rule_id, r"pfun r(x: i64) -> i64 { x * 3 + 7 }", work_units)
let out = pran_adaptive_exec(h, rule_id, arg0, now_us, horizon_b_milli)
let compiles = pran_adaptive_stats(h, 0) // 0=compiles, 1=evictions, 2=jit_hits, 3=aot_hits, 4=post_freeze, 5=est_skew_milli
pran_adaptive_destroy(h)
```

Workflow: **write `.pran` → `pran check <file> --json` → apply `fix` → `pran run <file> --bundle=jit-nogc`**.
