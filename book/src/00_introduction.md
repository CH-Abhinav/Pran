# Introduction: Why Pran Exists

Most systems programming asks you to pick a camp on line one:

1. **Managed languages (Go, Java, JS, Python):** Effortless control flow, HTTP servers, CLI parsing, and configuration—paid for with tracing GC pauses, bloated RSS, and unpredictable tail latency under heavy allocation churn.
2. **Manual / borrow-checked languages (C, C++, Zig, Rust):** Predictable bare-metal throughput and tiny memory footprints—paid for with lifetime annotations, manual memory errors, or slow compile cycles when you just want to wire up orchestration code.

**Pran v0.2.0 refuses the trade-off.** It splits every program cleanly into two statically enforced tiers that live inside **one binary and one zero-FFI address space**:

- **The Control Plane (`fun`):** Full access to a 2-generation copying GC, OS I/O, networking, JSON/config setup, and live Cranelift hot-rule compilation.
- **The Data Plane (`pfun`):** Compile-time-verified zero-GC functions using $O(1)$ bump arenas (`Bucket[T]`), 64-byte-aligned slabs (`Slab[T]`), first-class Structure-of-Arrays (`soa struct`), generational object pools (`Pool`), and disjoint mutable slice aliasing (`noalias`).

Calling a `pfun` from a `fun` incurs **zero runtime detach/reattach fences**. LLVM inlines pure leaves straight into callers.

## Three Pillars of Pran v0.2.0

| Pillar | What You Get |
| :--- | :--- |
| **Two-Tier Soundness, Zero Lifetimes** | No `'a` lifetime annotations and no borrow-checker fights. `Bucket[T]` non-escape (`E0103`), Rule 4 disjoint `mut` aliasing (`E0104`), `@checkfree` bounds proofs (`E0108`), and cross-thread linear ownership (`E0111`) are verified statically by `pran check`. |
| **One Typed, Verifiable IR (`PIR`)** | Every `.pran` program lowers once into strongly typed **Pran IR (`PRAN_PIR_V1`)** with an FNV-1a integrity hash and an independent IR-level `pfun` proof verifier. Both **LLVM AOT** (native, `--bundle=nogc`, WASM, NVPTX, AMDGPU, `--lib`) and **Cranelift JIT** (`--bundle=jit`, `--bundle=jit-nogc`) consume the exact same verified IR. |
| **Built-In Adaptive Computation Laws** | Pran ships **Algorithm 1**, **GC Shadow Tax**, the **Computational Light Cone** (with Event-Horizon Freeze $t_{\text{stop}}$), and the $s$-independent **Lindy Curve** directly inside its live Cranelift JIT runtime—achieving `0` evictions and `49×–222×` faster execution than naive eager JIT on skewed multi-tenant workloads. |

## A First Taste of Pran

Here is a complete, runnable zero-GC program showcasing `struct`, `impl`, default constructor arguments, real `f32`/`f64`, and the embedded `core.*` standard library:

```pran
use core.vec
use core.map
use core.str

struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    new(x: f32, y: f32 = 0.0) -> Vec2 {
        Vec2 { x: x, y: y }
    }

    pfun length_sq(in self) -> f32 {
        self.x * self.x + self.y * self.y
    }
}

pfun(io) main() {
    let v = Vec2(3.0, 4.0)
    let nums = VecI64()
    nums.push(10)
    nums.push(32)
    let total = nums.get(0) + nums.get(1)
    let lsq = v.length_sq()
    println("len_sq={lsq} total={total}")
    nums.free()
}
```

Expected output:

```text
len_sq=25.000000 total=42
```

Notice there are no header files, no Cargo manifest, no GC pauses, and no `'a` lifetimes. Compile it to a standalone ~32 KB native binary with `--bundle=nogc`, emit a portable checksum-verified `.pir` artifact with `--emit=pir`, or execute it instantaneously via the prebuilt zero-GCC Cranelift JIT (`--bundle=jit-nogc`).

## How This Book Is Organized

- **Chapters 1–4** cover installation, zero-Cargo tooling, variables, types, structs, enums, generics, and `Option`/`Result` error handling.
- **Chapters 5–9** explain Pran's core innovations: `fun` vs `pfun`, `Bucket`/`Slab`/`SoA`/`Pool`, the complete `E0101`–`E0112` error index, `PIR` / `.pir` verification, and the adaptive JIT mathematical laws.
- **Chapters 10–13** document all **22 embedded standard library modules** (`11 core.*` + `11 std.*`), C & pure-leaf JVM bytecode lifting, WebAssembly, GPU PTX/AMDGPU emission, and `@replay` crash snapshots.
- **Chapter 14** presents the reproducible 10-language Intel Xeon Platinum 8481C benchmark dossier (with full methodology footnotes), Torture20 parity verification, honest v0.2.0 limits, and the v0.3 roadmap.

> **For AI coding agents:** Point your agent at [`https://ch-abhinav.github.io/Pran/llms-full.txt`](https://ch-abhinav.github.io/Pran/llms-full.txt) and pair code generation with `pran check <file> --json` for deterministic static verification.
