# 12. C & JVM Interop

Systems languages rarely live in isolation. Pran provides two zero-overhead foreign interop paths—both verified at compile time rather than hidden behind slow runtime bridges:

1. **C ABI FFI (`extern "C"` / `extern "header.h"` + `--lib`)** with contract guarantees and the `--dev` lie detector.
2. **Pure-Leaf JVM Bytecode Lifting (`extern "JVM" "path.jar"`)**, which compiles verified static JVM `.class` methods directly into native Pran IR / LLVM IR with **0 JVM and 0 JNI symbols**!

---

## Calling C From Pran (`extern`)

When calling C from a `pfun`, Pran refuses to take purity on blind faith. Every external function must declare a `guarantee(...)` clause:

| Guarantee Flag | Meaning | Required In |
| :--- | :--- | :--- |
| `no_gc` | Never triggers or allocates through Pran's GC | `pfun` and `pfun(io)` (`E0101` if missing) |
| `no_io` | Performs no filesystem, network, or stdio I/O | plain `pfun` (`E0106` if missing) |
| `readonly` | Does not mutate bytes behind input slice parameters | Enables `--dev` lie-detector hashing |
| `no_alias` | Parameters do not alias in memory | Enables `--dev` lie-detector overlap check |

```pran,ignore
extern "sim_aux.h" {
    guarantee(no_gc, no_io, readonly, no_alias)
    fun wind_bias(@readonly in vx: Slice[f32]) -> f32
}
```

Link the C implementation with `--link`:

```bash
pran run app.pran --link sim_aux.c --bundle=nogc
```

### The `--dev` Lie Detector

A `guarantee(...)` contract is great—until a C library silently violates it. Compiling or running with `--dev` activates runtime contract verification inside `runtime/pran_rt.c`:

- **`@readonly` parameters:** `pran_dev_check_readonly` hashes the buffer before and after the C call (`pran_dev_hash_bytes`) and traps if any byte changed.
- **`no_alias` parameters:** `pran_dev_check_no_alias` checks byte-range overlap between mutable and input slices and traps on aliasing.

In `--release` (default), lie-detector checks compile away completely for zero runtime overhead.

---

## Exporting Native C-ABI Libraries (`--lib`)

Mark pure `pfun` functions with `@export_c pub pfun` to expose them to C, C++, Python `ctypes`, Go cgo, or Rust FFI:

```pran
@export_c
pub pfun pran_add_mul(a: f32, b: f32, c: f32) -> f32 {
    a * b + c
}

@export_c
pub pfun pran_sum_sq(n: i64) -> i64 {
    var acc: i64 = 0
    for i in 0..n {
        acc += i * i
    }
    acc
}
```

Build the shared library and auto-generated C header:

```bash
pran build examples/targets/wasm_and_lib.pran --lib -o libpran_demo.so
```

This emits both the native shared library (`libpran_demo.so` / `.dll`) and a matching C header (`#ifndef PRAN_LIB_H` ... `extern "C"` declarations) using exact `<stdint.h>` types.

---

## Pure-Leaf JVM Bytecode Lifting (`extern "JVM"`)

Unlike JNI or Panama wrappers—which boot a full JVM and cross a managed/native boundary—Pran's bytecode lifter (`compiler/src/backend/jvm_lift.rs`) parses `.jar` / `.class` bytecode directly at compile time, verifies that each method is a **pure numeric leaf**, and lifts it straight into native code:

```pran,ignore
extern "JVM" "FastMath.jar" {
    pfun FastMath.gcd(a: i32, b: i32) -> i32
    pfun FastMath.fib(n: i32) -> i32
    pfun FastMath.fma3(a: f32, b: f32, c: f32) -> f32
}

pfun(io) main() -> i32 {
    let g = FastMath.gcd(48, 18)
    let f = FastMath.fib(20)
    let m = FastMath.fma3(2.5f32, 4.0f32, 1.5f32)
    println("jvm_lift gcd={g} fib={f} fma3={m}")
    0
}
```

Expected output (matching `examples/targets/jvm_lift_demo.pran`):

```text
jvm_lift gcd=6 fib=6765 fma3=11.500000
```

Resulting `--bundle=nogc` binary: **zero JVM runtime**, **zero `libjvm.so` dependency**, **zero JNI symbols**!

### The Pure-Leaf Verifier (`E0110`)

The lifter rejects any JVM method containing non-leaf bytecode at compile time with **`E0110`**:

- Heap allocation (`0xBB new`, array allocation)
- Virtual / interface dispatch
- Monitors (`monitorenter` / `monitorexit`)
- Exception throws (`athrow`)

> **Example diagnostic (`tests/negative/err_jvm_nonleaf.pran`):** `illegal opcode 0xBB new (heap allocation forbidden)`.

Keep lifted Java/Kotlin helpers pure static numeric functions operating on `i32`, `i64`, `f32`, or `f64`.
