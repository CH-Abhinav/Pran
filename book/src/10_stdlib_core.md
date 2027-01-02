# 10. Standard Library: `core.*`

All **11 `core.*` modules** are written in **100% pure zero-GC Pran (`pfun`)** and embedded directly inside the `pran` binary via `include_str!`. Import them with `use core.<name>` anywhere—including `--bundle=nogc`, `--bundle=jit-nogc`, and standalone `.pir` files—with zero external paths or GC allocations.

## Module Overview

| Module | Key Struct / Purpose |
| :--- | :--- |
| `core.vec` | `VecI64`, `VecF64` (real `f64`), plus raw `vec_i64_*`, `vec_u8_*`, `vec_f64_*` |
| `core.map` | `FlatMap` (`i64 -> i64` open-addressing map, 70% auto-rehash, tombstones) |
| `core.str` | `StrBuf` growable UTF-8 builder + zero-copy `str_*` scanners |
| `core.rand` | `Rng` (`SplitMix64` PRNG with `mut self`) + `rng_*` flat helpers |
| `core.ring` | `RingBuf` power-of-two fixed-capacity circular queue |
| `core.pool` | `Pool` wrapping generational `PranDequePool` (UAF & double-free trap) |
| `core.math` | Pure integer helpers (`gcd_i64`, `isqrt_i64`, `clamp_i64`, ...) + `f64` libm wrappers |
| `core.hash` | `mix64`, `fnv1a_i64`, `fnv1a_bytes`, `fnv1a_str` |
| `core.bytes` | `bytes_copy`, `bytes_zero`, `bytes_eq`, `bytes_find_byte`, LE `u32`/`i64` load/store |
| `core.sort` | `sort_i64`, `is_sorted_i64`, `binary_search_i64`, `reverse_i64` |
| `core.json` | Zero-copy `json_skip_ws`, `json_find_key_value`, `json_scan_i64` |

---

## `core.vec` — Dynamic Vectors

**Structs & methods:**

- `VecI64(cap: i64 = 8)`: `push(val: i64)`, `pop() -> i64`, `get(idx: i64) -> i64`, `set(idx: i64, val: i64)`, `len() -> i64`, `cap() -> i64`, `clear()`, `free()`.
- `VecF64(cap: i64 = 8)`: `push(val: f64)`, `get(idx: i64) -> f64`, `set(idx: i64, val: f64)`, `len() -> i64`, `cap() -> i64`, `clear()`, `free()`.

**Flat helpers:** `vec_i64_{new,grow,push,pop,get,set,len,cap,data,clear,free}`, `vec_u8_{new,push,get,len,cap,data,clear,free}`, `vec_f64_{new,push,get,set,len,cap,clear,free}`.

## `core.map` — `FlatMap` (`i64 -> i64`)

- `FlatMap(cap: i64 = 16)`: `insert(key, val)`, `get(key) -> i64`, `get_or(key, fallback) -> i64`, `contains(key) -> i64`, `remove(key) -> i64`, `len() -> i64`, `free()`.
- Flat helpers: `map_hash`, `map_new`, `map_rehash`, `map_insert`, `map_find_slot`, `map_get`, `map_get_or`, `map_contains`, `map_remove`, `map_len`, `map_free`.

## `core.str` — `StrBuf` & String Scanners

- `StrBuf(cap: i64 = 64)`: `push_str(s: ptr)`, `push_u8(b: i64)`, `push_i64(val: i64)`, `len() -> i64`, `as_str() -> ptr`, `clear()`, `free()`.
- Flat helpers: `strbuf_{new,reserve,push_u8,push_bytes,push_str,push_i64,len,ptr,clear,free}`, `str_len(s)`, `str_eq(a, b)`, `str_starts_with(s, prefix)`, `str_find_byte(s, start, len, target)`, `str_parse_i64(s, start, len)`.

## `core.rand` — Deterministic `SplitMix64`

- `Rng(seed: i64 = 1337)`: `next(mut self) -> i64`, `range(mut self, lo: i64, hi: i64) -> i64` (note: bind with `var rng = Rng(42)` because `next` and `range` take `mut self`).
- Flat helpers: `rng_new(seed)`, `rng_next(r)`, `rng_range(r, bound)`, `rng_free(r)`.

## `core.ring` — Circular Queue

- `RingBuf(cap: i64 = 16)`: `push(val: i64) -> i64` (`1` ok / `0` full), `pop() -> i64`, `len() -> i64`, `free()`.
- Flat helpers: `ring_new`, `ring_push`, `ring_pop`, `ring_len`, `ring_free`.

## `core.pool` — Generational Safe Pool

- `Pool(capacity: i64 = 64, slot_bytes: i64 = 32)`: `alloc() -> i64`, `free(h: i64) -> i64`, `get(h: i64, off: i64 = 0) -> i64`, `set(h: i64, off: i64, val: i64) -> i64`, `live() -> i64`, `destroy()`.
- Flat helpers: `pool_new`, `pool_alloc`, `pool_free`, `pool_get`, `pool_set`, `pool_live`, `pool_destroy`.

## `core.math` — Integer & Float Math

- **Integer (pure arithmetic, safe on freestanding WASM):** `abs_i64`, `min_i64`, `max_i64`, `clamp_i64`, `sign_i64`, `pow_i64`, `isqrt_i64`, `gcd_i64`, `lcm_i64`, `next_pow2_i64`, `lerp_i64(a, b, t, denom)`.
- **Float (`f64`, backed by C11 libm runtime shims):** `pow_f64(a, b)`, `exp_f64(x)`, `log_f64(x)`, `floor_f64(x)`, `ceil_f64(x)`.

## `core.hash`, `core.bytes`, `core.sort`, `core.json`

- **`core.hash`:** `mix64(x)`, `fnv1a_i64(key)`, `fnv1a_bytes(buf, len)`, `fnv1a_str(s)`.
- **`core.bytes`:** `bytes_copy(dst, src, n)`, `bytes_zero(dst, n)`, `bytes_eq(a, b, n)`, `bytes_find_byte(buf, start, len, target)`, `bytes_load_u32_le(buf, off)`, `bytes_store_u32_le(buf, off, val)`, `bytes_load_i64_le(buf, off)`, `bytes_store_i64_le(buf, off, val)`.
- **`core.sort`:** `sort_i64(arr, len)`, `is_sorted_i64(arr, len)`, `binary_search_i64(arr, len, target)`, `reverse_i64(arr, len)`.
- **`core.json`:** `json_skip_ws(buf, start, len)`, `json_find_key_value(buf, len, key)`, `json_scan_i64(buf, len, key, fallback)`.

## Putting `core.*` Together

```pran
use core.vec
use core.map
use core.str
use core.rand
use core.math
use core.json

pfun(io) main() {
    let v = VecF64()
    v.push(1.5)
    v.push(2.25)
    let fsum = v.get(0) + v.get(1)
    v.free()

    let m = FlatMap()
    m.insert(7, 42)
    let mv = m.get_or(7, -1)
    m.free()

    let sb = StrBuf()
    sb.push_str("Pran v0.")
    sb.push_i64(2)
    let label = sb.as_str()
    println("label={label} fsum={fsum} mv={mv}")
    sb.free()

    var rng = Rng(42)
    let r = rng.range(1, 100)
    let raw = "{{\"score\": 95}}"
    let score = json_scan_i64(raw, str_len(raw), "score", 0)
    let p = pow_f64(2.0, 5.0)
    println("r={r} score={score} pow={p}")
}
```
