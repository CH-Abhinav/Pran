# Pran (`v0.2.0-dev`)

Pran is a small, fast two-tier systems language that combines ergonomic GC-managed control-plane code (`fun`, 2-generation GC) with compile-time-verified zero-GC data-plane code (`pfun`, `Bucket[T]`/`Slab[T]` + LLVM `noalias`) inside one binary and zero-FFI address space. Its JIT tiering engine implements the *Universal AOT–JIT Hybrid Partition Law* and *Laws of Causal Specialization* (`compiler/src/runtime_laws/adaptive.rs`) to avoid cold-tail compilation thrash automatically.

## Quick Start (Zero Cargo, Zero GCC for JIT)

Install the prebuilt bundle (`bin/pran` + precompiled `lib/libpran_rt_*`):

```bash
# Linux / macOS
curl -fsSL https://ch-abhinav.github.io/Pran/install.sh | bash
```

```powershell
# Windows (PowerShell)
irm https://ch-abhinav.github.io/Pran/install.ps1 | iex
```

Or build from source (`cargo build --release`) and try the CLI (`pran` and `pranc` are aliases):

```bash
pran new my_app                                                    # Scaffold pran.toml + src/main.pran
pran check tests/negative/err_alias.pran --json                    # Structured diagnostics for editors/AI agents
pran test                                                          # Run built-in negative soundness tests (E0101–E0112)
pran run examples/adaptive_jit/adaptive_laws_jit.pran --bundle=jit # Live Cranelift JIT adaptive-law benchmark
pran build examples/systems/pjson.pran --bundle=nogc --release -o /tmp/pjson
pran fmt examples/systems/pjson.pran --check                       # Canonical idempotent formatter
pran serve web --port=8000                                         # Built-in server for the 984 B WASM particle demo
```

> Release archives ship precompiled static (`.a`/`.lib`) and shared (`.so`/`.dll`/`.dylib`) runtime libraries alongside `pran` in `lib/`, so `pran run --bundle=jit`, `pran check`, `pran fmt`, `pran lsp`, and `pran serve` run with zero Cargo and zero GCC installed. See [benchmarks/RESULTS_XEON_10LANG.md](benchmarks/RESULTS_XEON_10LANG.md) for the full 10-language Xeon dossier and 20-case torture-suite report.

## Verified Numbers (`WSL2`, `repro_benchmarks.sh`)

| Benchmark / Artifact | Measured Result | Notes |
| :--- | :--- | :--- |
| **`web/particles.wasm`** | **`984 bytes`** | Standalone `@wasm` 50,000-particle physics kernel ([live demo](web/index.html)) |
| **`pjson` (`--bundle=nogc`)** | **`32.4 KB` binary, `0` GC symbols** | `500,000` JSONL rows (`21.18 MB`), exact parity `matched=250000 notional=4075500000` |
| `pjson` scan / e2e | `29 ms` (`730.3 MB/s`) / `60.4 ms` (`350.5 MB/s`), `23.5 MB` RSS | `25.6×` faster than Python 3 `json` (`1548.8 ms`, `64.8 MB` RSS); `38.6×` faster than streaming `jq` (`2334.5 ms`) |
| **Adaptive Laws (`K=32, cap=6, M=20,000`)** | `PureEager`: `3105` compiles, `3099` evictions, `382.1 ms` | Unconditional eager thrashing baseline |
| | `FixedGlobalT`: `2753` compiles, `2747` evictions, `256.1 ms` | Global count threshold baseline |
| | `Algorithm1`: **`6` compiles, `0` evictions, `7.6 ms`** | `50.4×` faster than `PureEager` (`6.9 ms` in `verify_all.sh`) |
| | `LightConeODE`: **`6` compiles, `0` evictions, `post_freeze=0`, `5.7 ms`** | Strict Event-Horizon Freeze (Theorem L1) |
| | `LindyCurve`: **`6` compiles, `0` evictions, `5.7 ms`** | `s`-independent arrival-age curve (Theorem D3) |
| **Full Suite (`scripts/verify_all.sh`)** | **`PASS=40 FAIL=0`**, `17/17` Rust tests, `0` warnings | Includes WASM, `--lib`, NVPTX64 PTX, AMDGPU GCN, JVM pure-leaf lift, 11 `err_*.pran` checks |

*Fairness note on `pjson`:* `pjson` is a zero-copy, schema-specialized integer byte scanner for `{"side","price","qty"}` JSONL lines. Streaming `jq` (`jq -n 'reduce inputs ...'`) and Python's `json` module are general-purpose RFC 8259 parsers supporting arbitrary Unicode escapes and dynamic objects.

## Reproduce Everything in ~60 Seconds

```bash
bash scripts/repro_benchmarks.sh
```

## What Works in v0.1 vs. What's Still Alpha

| Area | Works in v0.1 | Still Alpha / Roadmap |
| :--- | :--- | :--- |
| **Two-tier soundness** | `fun` / `pfun` / `pfun(io)` / `pfun(budget: ...)`, `E0101`–`E0112`, `@checkfree`, Rule 4 `mut` aliasing, Bucket escape, linear thread moves | Deeper inter-procedural effect inference & full lifetime elision |
| **Backends** | Linux/WSL2 LLVM AOT (`--bundle=aot|nogc`), WASM, `--lib`, NVPTX64 PTX, AMDGPU GCN, Cranelift `0.116` JIT on Linux & Windows | Native Windows LLVM/Clang AOT driver (currently requires WSL2 for AOT linking) |
| **Adaptive JIT** | `Algorithm1`, `ShadowTaxModel`, `LightConeODE`, `LindyCurve` via C-ABI intrinsics | Automatic runtime selection wired directly to general user `fun` calls |
| **Stdlib & Self-Hosting** | Minimal C11 runtime (`Slabs`, `Buckets`, 2-Gen GC, `DequePool`, `Channel`, file/JSON helpers) | Larger stdlib (`collections`, async networking) and `stage1` self-hosting |
| **Tooling** | `pran fmt`, `pran lsp` (live diagnostics), `pran check --json`, `pran serve`, VS Code extension (`editors/vscode/`) | LSP hover types, go-to-definition, and DWARF `-g` debug info |

## Links & Docs

- **Live interactive demo:** [GitHub Pages](https://ch-abhinav.github.io/Pran/) / [web/index.html](web/index.html) (50,000-particle `984 B` WASM kernel, AOT–JIT law visualizer, `pfun` diagnostic inspector)
- **AI coding agent guide:** [SKILL.md](SKILL.md)
- **Language spec summary:** [docs/PRAN_V01_SPEC.md](docs/PRAN_V01_SPEC.md)
- **Contribute:** [CONTRIBUTING.md](CONTRIBUTING.md) & [docs/GOOD_FIRST_ISSUES.md](docs/GOOD_FIRST_ISSUES.md)
- **VS Code extension:** [editors/vscode/](editors/vscode/)
