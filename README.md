# Pran `v0.2.0`

**GC ergonomics on the control plane (`fun`). Verified bare-metal buckets on the data plane (`pfun`).**

Pran is a two-tier systems programming language with **zero `'a` lifetimes**, **one strongly typed verifiable IR (`PIR` / `PRAN_PIR_V1`)** feeding both **LLVM AOT** and **Cranelift JIT**, an embedded **22-module standard library**, and **mathematically proved adaptive tiering laws** built straight into its runtime.

[Website](https://ch-abhinav.github.io/Pran/) · [The Pran Book](https://ch-abhinav.github.io/Pran/book/index.html) · [Releases](https://github.com/CH-Abhinav/Pran/releases) · [AI Context (`llms-full.txt`)](https://ch-abhinav.github.io/Pran/llms-full.txt) · [Xeon Benchmark Dossier](benchmarks/RESULTS_XEON_10LANG.md)

---

## Install in 10 Seconds

Standalone native binaries with precompiled C11 runtime libraries in `lib/`. **No Rust/Cargo required, and no GCC required** for `pran run --bundle=jit` / `--bundle=jit-nogc`, `pran check`, `pran fmt`, `pran lsp`, `pran serve`, `--emit=pir`, or `pran run app.pir`.

**Linux / macOS:**

```bash
curl -fsSL https://ch-abhinav.github.io/Pran/install.sh | sh
```

**Windows PowerShell:**

```powershell
irm https://ch-abhinav.github.io/Pran/install.ps1 | iex
```

**Windows GUI Installer:** Download `pran-v0.2.0-x86_64-windows-setup.exe` from [GitHub Releases](https://github.com/CH-Abhinav/Pran/releases) (Inno Setup, per-user PATH setup, zero MinGW DLL dependencies).

**Quick Start:**

```bash
pran new hello
cd hello
pran run src/main.pran --bundle=jit-nogc
```

---

## Pran in 25 Lines

```pran
use core.vec

soa struct Particle {
    pub x: f32,
    pub vx: f32,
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

pfun(budget: 4.kb) scratch(n: i64) -> i64 {
    var tmp = Bucket[i64](64)
    tmp[0] = n
    tmp[0]
}

fun main() {
    var world = Slab[Particle](64)
    world.x[0] = 1.0f32
    world.vx[0] = 2.0f32
    let v = VecI64()
    v.push(scratch(42))
    let total = advance(mut world.x, world.vx, 0.5f32)
    println("total={total} v0={v.get(0)}")
    v.free()
}
```

---

## Why Pran?

- **Two Tiers, Zero `'a` Lifetimes:** Managed `fun` (2-gen GC) and verified zero-GC `pfun` share one binary and one address space with **0 ns detach/reattach fences**. `E0101`–`E0112` catch GC leaks, bucket escapes, Rule 4 `mut` aliasing, budget overruns, unproved `@checkfree` indices, non-leaf JVM bytecode, and cross-thread use-after-move at compile time.
- **One Typed, Proof-Carrying IR (`PIR`):** Lowered once from AST into `PRAN_PIR_V1` with a 64-bit FNV-1a checksum and an independent IR-level `pfun` proof verifier (`pran build app.pran --emit=pir -o app.pir && pran run app.pir`). Feeds both LLVM AOT and Cranelift JIT with one shared ABI.
- **Built-In Adaptive Computation Laws:** **Algorithm 1**, **GC Shadow Tax**, the **Computational Light Cone** (Event-Horizon Freeze `t_stop`), and the $s$-independent **Lindy Curve** live directly inside Pran's Cranelift JIT—achieving `6` compiles & `0` evictions (`1.28–2.31 ms`) vs `PureEager` (`284.8 ms`, `3,099` evictions) on the 32-rule Zipfian catalog.
- **Multi-Target & Pure-Leaf Interop:** Freestanding WebAssembly (`984 B` micro-kernel), NVIDIA PTX (`--target=gpu`), AMD AMDGPU (`--target=amdgpu`), C-ABI shared libs (`--lib` + `.h`), and pure-leaf JVM `.jar` bytecode lifting (`0` JVM / `0` JNI symbols).

---

## 10-Language Intel Xeon Platinum 8481C Benchmarks

2-core Xeon Platinum 8481C (AVX-512, Linux), exact checksum parity across every numeric benchmark, read-after-write consistency & `0` errors across every HTTP/1.1 KV trial. Full dossier: [`benchmarks/RESULTS_XEON_10LANG.md`](benchmarks/RESULTS_XEON_10LANG.md).

| Workload | Pran Result | Closest Competitors |
| :--- | :--- | :--- |
| **10M-Particle SoA Physics** (`152.6 MiB`) | **`16.51 ms`** (`nogc+fm`, `32.8 KB` bin, `81.6 ms` comp) | Java 25 `14.73 ms`, C++20 `14.74 ms`, Rust `14.95 ms`, C `17.76 ms`, Zig `24.58 ms`, Go `28.53 ms`, LuaJIT `46.73 ms`, V8 `57.03 ms`, NumPy `206.28 ms` |
| **500k-Node / 2M-Edge Dijkstra** (`chk=36546180`)¹ | **`17.04 ms` — #1 overall** (`nogc`, `32.7 KB` bin, `70.2 ms` comp) | Rust `20.60 ms`, Zig `23.60 ms`, C `26.88 ms`, C++20 `26.99 ms`, Go `29.34 ms`, V8 `34.62 ms`, Java 25 `36.37 ms`, LuaJIT `59.81 ms`, Python `367.92 ms` |
| **500k-Live + 5M Object Churn** (`chk=125000250000`)² | **`172.04 ms`** (`Pool`, `p99.9 72.0 µs`, `39.5 MiB`, UAF/DF trap) | Zig unsafe pool `39.27 ms`, C `malloc` `226.0 ms`, Zig `malloc` `245.5 ms`, Java 28 G1 `266.9 ms` (`p99.9 11.9 ms`), Go `336.1 ms`, Rust `Box` `550.0 ms`, V8 `979.8 ms`, LuaJIT `2,717.5 ms` |
| **5M-Op Adaptive JIT + 256B GC Storm** | **AOT `12.64 ms`** · **LightCone `39.18 ms`** (`43.6 ms` wall, `5.75 MiB`) | Go `27.82 ms`, Java 25 ZGC `33.60 ms` (`228.3 ms` wall, `75.0 MiB`), Java 25 G1 `46.86 ms`, V8 `621.6 ms`, LuaJIT `701.9 ms` |
| **32-Client HTTP/1.1 KV Server** (3-trial med, `0` err)³ | **JIT `222,074 req/s`** · **AOT `217,174 req/s`** (`1.09 MiB`, `41.5 KB` bin) | Zig `253,734 req/s` (`9.00 MiB`), Rust `std` `216,070 req/s` (`1.24 MiB`, `4.46 MB` bin), Go `net/http` `128,988 req/s`, Java 28 VThreads `36,395 req/s` |
| **Torture20 Parity & Leak Suite** | **`19/20` AOT+JIT + `T10` JIT** (`5.25 MiB` flat RSS) | Across 500k alloc/free, 200k Pool churn, and 2,000 `PureEager` JIT evictions |
| **WASM Micro-Kernel / `pjson`**⁴ | **`984 B` `.wasm`** · **`32.4 KB` `pjson`** (`730–847 MB/s`) | `38.6×` streaming `jq`, `25.6×` Python 3 on 500k JSONL rows (`0` GC symbols) |

1. *Dijkstra RSS:* Pran's `64.88 MiB` RSS vs `35.6 MiB` in Rust/Zig/C reflects using `i64` CSR arrays in the Pran fixture rather than `i32`/`u32`.
2. *Pool vs heap/GC:* Pran's built-in `Pool` is a safe generational arena compared against standard heap allocation (`Box`/C `malloc`/Zig `malloc`), tracing GCs, and Zig's unsafe manual free-list; a Rust `slotmap`/arena crate sits in the same safe-pool tier.
3. *HTTP stack scope:* Zig, Pran, and Rust `std` run minimal raw-TCP HTTP/1.1 handlers (apples-to-apples), while Go `net/http` and Java VThreads include full stdlib HTTP routing/parsing stacks.
4. *`pjson` scope:* `examples/systems/pjson.pran` is a schema-specialized zero-copy byte scanner, not a general-purpose DOM JSON parser.

---

## Standard Library (22 Embedded `.pran` Modules)

Bundled directly inside `pran` via `include_str!`—no package download or external paths needed:

- **`core.*` (11 pure zero-GC `pfun` modules):** `core.vec` (`VecI64`, `VecF64`), `core.map` (`FlatMap`), `core.str` (`StrBuf`), `core.rand` (`Rng`), `core.ring` (`RingBuf`), `core.pool` (`Pool`), `core.math`, `core.hash`, `core.bytes`, `core.sort`, `core.json`.
- **`std.*` (11 OS & concurrency modules):** `std.fs`, `std.path`, `std.io`, `std.env`, `std.time`, `std.net`, `std.thread`, `std.sync` (`Mutex`, atomics), `std.channel` (`Channel`), `std.process`, `std.log`.
- Built-in GC intrinsics: `std.gc.*` (allowed in `fun` only; rejected with `E0101` in `pfun`).

---

## Multi-Target & Interop Cheat Sheet

```bash
pran build app.pran --bundle=nogc --release -o app       # Minimal ~32 KB native binary (0 GC)
pran build app.pran --emit=pir -o app.pir                # Portable PRAN_PIR_V1 + FNV-1a hash
pran run app.pir                                         # Verify proof & execute via Cranelift JIT
pran build app.pran --lib -o libpran_demo.so             # C-ABI shared library + generated .h
pran build examples/targets/wasm_particles.pran --target=wasm -o particles.wasm
pran build examples/targets/gpu_saxpy.pran --target=gpu -o saxpy.ptx
pran build examples/targets/gpu_saxpy.pran --target=amdgpu -o saxpy.s
pran serve web --port=8000                               # Zero-Python HTTP + WASM dev server
```

Pure-leaf JVM lifting: declare `extern "JVM" "FastMath.jar" { pfun FastMath.gcd(a: i32, b: i32) -> i32 }` — verified with `E0110`, compiled natively with **0 JVM and 0 JNI symbols**.

---

## AI Coding Agents

Give any AI coding agent (Claude, Cursor, Codex, Gemini) exact v0.2.0 ground truth:

- Concise index: [`web/llms.txt`](https://ch-abhinav.github.io/Pran/llms.txt) · Full single-file context: [`web/llms-full.txt`](https://ch-abhinav.github.io/Pran/llms-full.txt) · Repo guide: [`SKILL.md`](SKILL.md)
- Tight verification loop: write `.pran` → `pran check file.pran --json` → apply `fix` → `pran run file.pran --bundle=jit-nogc`

---

## Honest `v0.2.0` Status & `v0.3` Roadmap

| Area | Status in `v0.2.0` | Planned for `v0.3` |
| :--- | :--- | :--- |
| Two-tier `fun`/`pfun`, `E0101`–`E0112`, `PIR` / `.pir` | Shipped & verified (`Torture20` + 25 unit tests) | Expand differential fuzzing to floats, structs & threads |
| Language surface | No `async`/`await`, traits, closures, macros, `pran add`, or `'a` lifetimes | Evaluate traits & generic `Vec[T]` in `PIR` |
| Safe `Pool` performance | C runtime calls (`172.04 ms` on 5M churn) | Inline generational checks directly in LLVM IR |
| Windows toolchain | Zero-GCC JIT/PIR/check/fmt/lsp/serve; AOT via WSL2/Linux LLVM | Auto-detect native Windows `clang`/`lld-link` |
| GPU targets (`gpu`/`amdgpu`) | Verified `.ptx` / `.s` kernel module emission | Unified host launcher & buffer dispatch API |
| Debugging & LSP | `@replay` snapshots + live diagnostics in `pran lsp` | DWARF `-g`, LSP hover & go-to-definition |

---

## Building from Source (Contributors)

Requires Rust (`cargo`), C11 compiler (`gcc`), and LLVM (`opt`/`llc`) for AOT/WASM/GPU tests:

```bash
git clone https://github.com/CH-Abhinav/Pran.git
cd Pran
cargo test --release
cargo build --release --bins
bash runtime/build_rt.sh dist/lib      # or: .\runtime\build_rt.ps1 on Windows
python3 scripts/verify_book_snippets.py
python3 scripts/build_docs.py
```

```text
Pran/
├── compiler/        # Rust stage0: frontend/, pir/, backend/, runtime_laws/, tooling/
├── runtime/         # Minimal C11 runtime (pran_rt.h, pran_rt.c, build_rt.{sh,ps1})
├── stdlib/          # 22 embedded .pran modules (11 core.* + 11 std.*)
├── book/            # 15-chapter Pran Book (book.toml + src/00..14.md)
├── docs/            # SPEC_V02.md, COMPILER_ARCHITECTURE.md, ADAPTIVE_LAWS.md
├── web/             # Studio website + site.pran -> site.wasm + install.{sh,ps1} + llms*.txt
├── examples/        # basics/, systems/, adaptive_jit/, targets/
├── benchmarks/      # Reproducible harness + RESULTS_XEON_10LANG.md
├── tests/           # negative/ (E0101–E0112), torture20/, multi_file/, runtime/
├── scripts/         # build_docs.py, verify_book_snippets.py, verify_all.sh, run_torture20.sh
├── editors/vscode/  # Syntax highlighting + auto-launched pran lsp
└── installers/      # Windows Inno Setup (pran.iss)
```

License: [MIT](LICENSE) · Author: [CH-Abhinav](https://github.com/CH-Abhinav)
