# 14. Benchmarks, Limits & Roadmap

All benchmark numbers below come from **`benchmarks/RESULTS_XEON_10LANG.md`** and were collected on reproducible Linux hardware with exact checksum parity and zero errors across all 10 languages.

## Test Environment

- **Hardware:** 2-core **Intel Xeon Platinum 8481C** (AVX-512, x86-64 Linux)
- **Toolchains:** Pran (`--bundle=nogc` AOT / `--bundle=jit-nogc` & `--bundle=jit` Cranelift JIT), GCC `12.2.0` (`-O3 -march=native`), G++ `12.2.0` (`-std=c++20 -O3 -march=native`), Rust `1.100.1` (`-C opt-level=3 -C target-cpu=native`), Zig `0.17.1` (`-O ReleaseFast -mcpu=native`), Go `1.27.4`, OpenJDK `25 LTS` (G1 & ZGC), OpenJDK `28 EA`, Node.js `v18.20.4` (V8), LuaJIT `2.1.0-beta3`, Python `3.11.2` (CPython + NumPy).
- **Correctness gate:** Exact numeric checksum parity across every workload; read-after-write `SET→GET` verification and `0` errors on every HTTP/1.1 KV server trial.

---

## Pillar 1 — 10M-Particle SoA Physics (`152.6 MiB`)

| Runtime | Mean Pass | Peak RSS | Compile | Binary |
| :--- | :---: | :---: | :---: | :---: |
| Java 25 LTS (warmed) | `14.73 ms` | `197.9 MiB` | `648.8 ms` | `1.4 KB` |
| C++20 (`g++ -O3`) | `14.74 ms` | `152.8 MiB` | `1,011.2 ms` | `16.2 KB` |
| Rust `1.100.1` | `14.95 ms` | `152.9 MiB` | `399.9 ms` | `4,400.2 KB` |
| **Pran (`nogc+fm`)** | **`16.51 ms`** | **`152.6 MiB`** | **`81.6 ms`** | **`32.8 KB`** |
| C (`gcc -O3`) | `17.76 ms` | `152.6 MiB` | `87.0 ms` | `15.7 KB` |
| Zig `0.17.1` (`ReleaseFast`) | `24.58 ms` | `152.9 MiB` | `156.7 ms` | `137.1 KB` |
| Go `1.27.4` | `28.53 ms` | `155.1 MiB` | `281.8 ms` | `2,320.3 KB` |
| LuaJIT `2.1` | `46.73 ms` | `153.3 MiB` | JIT | — |
| Node.js V8 | `57.03 ms` | `169.3 MiB` | JIT | `1.5 KB` |
| Python 3 (NumPy) | `206.28 ms` | `354.9 MiB` | — | `1.0 KB` |

## Pillar 2 — 500k-Node / 2M-Edge Dijkstra (`chk=36546180`)

| Runtime | Mean Run | Peak RSS | Compile | Binary |
| :--- | :---: | :---: | :---: | :---: |
| **Pran (`nogc`) — #1 Overall** | **`17.04 ms`** | `64.88 MiB`¹ | **`70.2 ms`** | **`32.7 KB`** |
| Rust `1.100.1` | `20.60 ms` | `35.66 MiB` | `273.3 ms` | `4,399.4 KB` |
| Zig `0.17.1` | `23.60 ms` | `35.62 MiB` | `173.3 ms` | `138.1 KB` |
| C (`gcc -O3`) | `26.88 ms` | `35.38 MiB` | `75.4 ms` | `15.8 KB` |
| C++20 (`g++ -O3`) | `26.99 ms` | `35.38 MiB` | `89.1 ms` | `15.8 KB` |
| Go `1.27.4` | `29.34 ms` | `37.71 MiB` | `235.8 ms` | `2,320.7 KB` |
| Node.js V8 | `34.62 ms` | `36.12 MiB` | JIT | `2.5 KB` |
| Java 28 EA | `35.80 ms` | `111.07 MiB` | `570.5 ms` | `2.0 KB` |
| Java 25 LTS | `36.37 ms` | `107.89 MiB` | `600.2 ms` | `2.0 KB` |
| LuaJIT `2.1` | `59.81 ms` | `42.80 MiB` | JIT | — |
| Python 3 (`heapq`) | `367.92 ms` | `106.75 MiB` | — | `0.9 KB` |

¹ **Honest footnote (Dijkstra RSS):** Pran's `64.88 MiB` RSS vs `35.6 MiB` in Rust/Zig/C reflects using `i64` CSR arrays in the Pran fixture rather than `i32`/`u32`.

## Pillar 3 — 500k Live 64B Objects + 5M Churn (`chk=125000250000`)

| Runtime | Total Time | p99.9 Batch | Peak RSS | Safety Model |
| :--- | :---: | :---: | :---: | :--- |
| Zig `0.17.1` (Unsafe Pool) | `39.27 ms` | `21.7 µs` | `34.75 MiB` | Manual free-list (unsafe) |
| **Pran (`Pool`)**² | **`172.04 ms`** | **`72.0 µs`** | **`39.50 MiB`** | **Generational (`uaf:-1, df:-1`)** |
| C (`malloc`/`free`) | `226.00 ms` | `93.4 µs` | `42.00 MiB` | Manual unsafe |
| Zig `0.17.1` (`malloc`/`free`) | `245.46 ms` | `70.4 µs` | `42.25 MiB` | Manual unsafe |
| Java 28 EA (G1GC) | `266.92 ms` | `11,949 µs` | `294.4 MiB` | Tracing GC |
| Java 25 LTS (G1GC) | `317.85 ms` | `14,009 µs` | `323.2 MiB` | Tracing GC |
| Go `1.27.4` (GC) | `336.14 ms` | `4,466 µs` | `84.3 MiB` | Concurrent GC |
| Rust `1.100.1` (`Box<Obj>`) | `550.03 ms` | `203.5 µs` | `42.4 MiB` | Ownership (`malloc`/`free`) |
| Node.js V8 | `979.78 ms` | `20,101 µs` | `264.4 MiB` | Tracing GC |
| LuaJIT `2.1` | `2,717.48 ms` | `44,023 µs` | `235.3 MiB` | Tracing GC |
| Python 3 | `4,782.05 ms` | `1,391 µs` | `83.4 MiB` | Refcount + cycle GC |

² **Honest footnote (Pool vs heap/GC):** Pran's built-in `Pool` is a safe generational arena compared here against standard heap allocation (`Box`/C `malloc`/Zig `malloc`), tracing GCs, and Zig's unsafe manual free-list. A Rust `slotmap`/arena crate sits in the same safe-pool tier.

## Pillar 4 — 5M-Op 3-Phase Adaptive JIT + Live 256B GC Storm (`chk=124804036181`)

| Runtime | Steady-State | Total Wall | p99 / p99.9 | GC Cycles | Peak RSS |
| :--- | :---: | :---: | :---: | :---: | :---: |
| Pran AOT (`nogc`, upper bound) | `12.64 ms` | `13.6 ms` | `20.5 / 37.5 µs` | `0` | `5.75 MiB` |
| Go `1.27.4` (Storm) | `27.82 ms` | `35.8 ms` | `113.8 / 329.9 µs` | `28` | `8.56 MiB` |
| Java 25 ZGC (`-Xmx32m`) | `33.60 ms` | `228.3 ms` | `239.5 / 312.3 µs` | `69` | `75.03 MiB` |
| **Pran JIT `LightConeODE`** | **`39.18 ms`** | **`43.6 ms`** | **`72.3 / 394.0 µs`** | `155` | **`5.75 MiB`** |
| **Pran JIT `LindyCurve`** | **`41.91 ms`** | **`46.6 ms`** | **`56.5 / 640.7 µs`** | `166` | **`5.75 MiB`** |
| Java 25 G1 (`-Xmx32m`) | `46.86 ms` | `198.8 ms` | `832.5 / 2,276 µs` | `25` | `60.51 MiB` |
| **Pran JIT `Algorithm1`** | **`50.66 ms`** | **`55.4 ms`** | **`85.0 / 312.3 µs`** | `195` | **`5.75 MiB`** |
| Node.js V8 (Storm) | `621.60 ms` | `909.0 ms` | `2,066 / 4,147 µs` | — | `55.21 MiB` |
| LuaJIT `2.1` (Storm) | `701.93 ms` | `1,075.4 ms` | `1,598 / 2,466 µs` | — | `4.88 MiB` |

Under `--bundle=jit-nogc`, `LightConeODE` executes in `38.27 ms` vs `39.18 ms` with the live GC storm active—proving the GC storm adds only **`0.91 ms`**.

## Real-World — 32-Client Concurrent HTTP/1.1 KV Server (3-Trial Median, `0` Errors)

| Server | Architecture | Throughput | p99 | Peak RSS | Binary |
| :--- | :--- | :---: | :---: | :---: | :---: |
| Zig `0.17.1` | Blocking 32T | `253,734 req/s` | `219.6 µs` | `9.00 MiB` | `138.4 KB` |
| **Pran JIT (`jit-nogc`)** | Blocking 32T | **`222,074 req/s`** *(peak 239.4k)* | `276.2 µs` | `4.53 MiB` | JIT |
| **Pran AOT (`nogc`)**³ | Blocking 32T | **`217,174 req/s`** *(peak 232.5k)* | **`243.3 µs`** | **`1.09 MiB`** | **`41.5 KB`** |
| Rust `1.100.1` (`std`) | Blocking 32T | `216,070 req/s` | `287.4 µs` | `1.24 MiB` | `4,455.0 KB` |
| Go `1.27.4` (`net/http`)³ | Goroutines | `128,988 req/s` | `7,201 µs` | `12.15 MiB` | `8,510.0 KB` |
| Java 28 EA (`VThreads`)³ | Virtual Threads | `36,395 req/s` | `2,655 µs` | `106.8 MiB` | `1.9 KB` |
| Java 25 LTS (`VThreads`)³ | Virtual Threads | `25,121 req/s` | `4,661 µs` | `172.9 MiB` | `1.9 KB` |

³ **Honest footnote (HTTP stack scope):** Zig, Pran, and Rust `std` run minimal raw-TCP HTTP/1.1 handlers (apples-to-apples), while Go `net/http` and Java VThreads include full standard-library HTTP routing and parsing stacks.

## Additional Verified Benchmarks & Torture20

- **Torture20 (`scripts/run_torture20.sh`):** `19/20` full AOT+JIT parity + `T10` JIT-only (`100%` applicable pass). Flat **`5.25 MiB` RSS** across `500k` `alloc_bytes`/`free_bytes`, `200k` `Pool` churn, and `2,000` `PureEager` JIT evictions.
- **Adaptive Laws Demo (`examples/adaptive_jit/adaptive_laws_jit.pran`):** `Algorithm1` (`1.28 ms`), `LightConeODE` (`1.49 ms`, `post_freeze=0`), and `LindyCurve` (`2.31 ms`) all achieve **`6` compiles & `0` evictions** vs `PureEager` (`284.8 ms`, `3,099` evictions), checksum `4298474800`.
- **WASM Micro-Kernel (`examples/targets/wasm_particles.pran`):** **`984 bytes` (`0.96 KB`)**.
- **`pjson` (`--bundle=nogc`):** `32.4 KB` binary, `0` GC symbols, `730–847 MB/s` scan (`38.6×` streaming `jq`, `25.6×` Python 3 on 500k JSONL rows)⁴.

⁴ **Honest footnote (`pjson`):** `pjson` is a schema-specialized zero-copy byte scanner (`examples/systems/pjson.pran`), not a general-purpose dynamic DOM JSON parser.

---

## Honest v0.2.0 Limits & v0.3 Roadmap

Pran v0.2.0 prioritizes architectural soundness, verified parity, and zero-Cargo distribution. Here is what is intentionally **not** in v0.2.0 yet:

| Area | Current Status (v0.2.0) | Planned for v0.3 |
| :--- | :--- | :--- |
| Language features | No `async`/`await`, no traits/interfaces, no closures/lambdas, no macros, no `'a` lifetimes | Evaluate traits & generic `Vec[T]` in `PIR` *(Planned for v0.3)* |
| Package registry | Embedded `stdlib/` + local multi-file `use` imports (no `pran add`) | Project manifest & package tooling *(Planned for v0.3)* |
| `Pool` performance | Generational safety via C runtime calls (`172.04 ms`) | Inline generational checks directly in LLVM IR *(Planned for v0.3)* |
| Windows AOT driver | Native JIT/PIR/check/fmt/lsp/serve work zero-GCC; AOT uses WSL2/Linux LLVM | Auto-detect Windows `clang`/`lld-link` *(Planned for v0.3)* |
| GPU targets | PTX & AMDGPU kernel module emission (`.ptx` / `.s`) | Unified host launcher & buffer API *(Planned for v0.3)* |
| Debugging & LSP | `@replay` snapshots + live `E01xx` diagnostics in `pran lsp` | DWARF `-g` debug info, LSP hover & go-to-def *(Planned for v0.3)* |
| Benchmarks | Reproducible `scripts/repro_benchmarks.sh` + Xeon dossier | Expand Torture20 to floats, structs & multithreaded stress *(Planned for v0.3)* |
