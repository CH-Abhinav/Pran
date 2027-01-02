# Pran v0.1 (`stage0`) — Coding Agent Skill Guide

Pran is a two-tier systems programming language pairing GC-managed control-plane code (`fun`) with statically verified zero-GC data-plane code (`pfun`) inside one binary and zero-FFI address space.

## 1. CLI Quick Reference

Both `pran` and `pranc` invoke the unified compiler binary:

```bash
pran new my_app                                # Scaffold pran.toml + src/main.pran
pran check file.pran                           # Colored Rust-grade caret diagnostics
pran check file.pran --json                    # Structured JSON diagnostics for agents/LSPs
pran test                                      # Run built-in negative soundness tests (tests/negative/err_*.pran)
pran run examples/basics/point_demo.pran       # Native LLVM AOT run
pran run examples/adaptive_jit/adaptive_laws_jit.pran --bundle=jit
pran build examples/basics/nogc_cli.pran --bundle=nogc --release -o /tmp/nogc_cli
```

## 2. Core Syntax Cheatsheet

```pran
struct Vec2 {
    pub x: f64
    pub(read) y: f64   // mutable only inside `impl Vec2`
}

impl Vec2 {
    fun new(x: f64, y: f64 = 0.0) -> Vec2 {
        Vec2 { x: x, y: y }
    }
}

@checkfree
pfun scale_add(mut dst: Slice[f64], in src: Slice[f64], k: f64) {
    if dst.len == src.len {
        for i in 0..dst.len {
            dst[i] = dst[i] + src[i] * k
        }
    }
}

pfun(budget: 4.kb) scratch_sum(n: i64) -> i64 {
    var tmp = Bucket[i64](256)   // 2048 B <= 4096 B budget
    tmp[0] = n
    tmp[0]
}

pfun(io) main() {
    println("Pran zero-GC main!")
}
```

### Language Rules to Remember
- **Bindings:** `let` (immutable), `var` (mutable). Semicolons are optional (Go-style implicit insertion).
- **Generics:** Square brackets `[T]` — `Slab[f64]`, `Bucket[i64]`, `Slice[T]`, `Option[T]`, `Result[T, E]`.
- **Two Tiers:**
  - `fun`: Full GC (`std.gc.*`), OS I/O (`println`, `std.fs.*`), HTTP telemetry, live JIT rules.
  - `pfun`: Zero GC, zero implicit I/O. Calling `pfun` from `fun` has 0 ns fence overhead.
  - `pfun(io)`: Zero GC, OS I/O permitted (required for `main()` under `--bundle=nogc`).
  - `pfun(budget: N.kb|mb|b)`: Enforces compile-time static `Bucket[T](CONST_LEN)` byte cap.
- **Attributes:** `@checkfree`, `@fastmath`, `@replay`, `@gpu`, `@inline`, `@wasm`, `@export_c`.
- **Error Handling:** `T?` (`Option[T]`), `T ! E` (`Result[T, E]`), postfix `?`, exhaustive `match`.
- **Compile-Time Loops:** `const for i in 0..N { ... }` unrolls during monomorphization.

## 3. Diagnostic Codes (`pran check --json`)

JSON output is an array of objects:
`[{"code":"E0104","severity":"error","message":"...","file":"...","line":1,"col":1,"snippet":"...","why":"...","fix":"..."}]`

| Code | Rule | Typical Fix |
| :--- | :--- | :--- |
| `E0101` | GC heap/alloc or calling GC `fun` inside `pfun` | Move GC work to `fun` or add `guarantee(no_gc)` on verified C externs |
| `E0102` | Non-POD type (`String`, `Vec`, `Map`, `Box`) in `Bucket[T]`/`Slab[T]` | Store only POD scalars or POD structs |
| `E0103` | `Bucket[T]` pointer/slice escaping defining `pfun` | Return a scalar/POD copy or write into caller-owned `Slab[T]` |
| `E0104` | Rule 4 disjoint `mut` aliasing violation (`f(mut x, x)`) | Pass two distinct buffers or remove `mut` |
| `E0105` | Static `Bucket[T](N)` exceeds `pfun(budget: ...)` | Shrink `N` or raise `budget` |
| `E0106` | OS I/O (`println`, `std.fs.*`) inside plain `pfun` | Mark `pfun(io)` or lift I/O to `fun` |
| `E0107` | `--bundle=nogc` with GC `fun main()` | Change to `pfun(io) main()` |
| `E0108` | Unproved index inside `@checkfree pfun` | Loop `for i in 0..arr.len` or guard `if a.len == b.len` |
| `E0109` | Illegal `@gpu` op (recursion, I/O, `Bucket`, GC `fun`) | Keep `@gpu` body pure non-recursive scalar/buffer math |
| `E0110` | Non-leaf JVM bytecode (`0xBB new`, throws, virtual calls) | Lift only pure static numeric JVM methods |
| `E0111` | Post-spawn use of linearly moved thread handle | Remove parent-scope use after `pran_thread_spawn_owned` |
| `E0112` | `pub(read)` mutation, match arity/exhaustiveness, or `?` mismatch | Fix visibility, cover all variants, or return `Option`/`Result` |

## 4. Adaptive Tiering Laws (`--bundle=jit` / `--bundle=jit-nogc`)

Call Pran's mathematical runtime laws directly from `.pran`:

```pran
let h = pran_adaptive_new(policy_id, cache_cap, param_a_milli, param_b_milli)
// policy_id: 0=PureAOT, 1=PureEager, 2=FixedGlobalT,
//            3=Algorithm1 (Paper 1 v8.3 + ShadowTax + LFU),
//            4=LightConeODE (Paper A Thm L1, Event-Horizon Freeze),
//            5=LindyCurve (Paper B Thm D3, s-independent)
pran_adaptive_register_rule(h, rule_id, r"pfun r(x: i64) -> i64 { x * 3 + 7 }", work_units)
let out = pran_adaptive_exec(h, rule_id, arg0, now_us, horizon_b_milli)
let compiles = pran_adaptive_stats(h, 0)     // 0=compiles, 1=evictions, 2=jit_hits, 3=aot_hits, 4=post_freeze_compiles, 5=est_skew_milli
pran_adaptive_destroy(h)
```

Workflow tip for agents: **write `.pran` -> run `pran check <file> --json` -> apply `fix` if non-empty -> run `pran test` or `pran run`**.
