# 13. WASM, GPU & Replay Debugging

Because `PIR` carries explicit numeric types, purity proofs, and target attributes, the LLVM backend (`compiler/src/backend/llvm_pir.rs`) can emit standalone **WebAssembly**, **NVIDIA CUDA PTX**, and **AMD AMDGPU GCN** kernels from the exact same `pfun` subset—plus deterministic **`@replay` crash snapshots** for native debugging.

## Target Compatibility Matrix

| Target Flag | LLVM Triple | Typical Output | Runtime Linked? |
| :--- | :--- | :--- | :---: |
| *(default)* | Host native | Executable / `.so` / `.dll` | `aot` or `nogc` |
| `--target=wasm` | `wasm32-unknown-unknown` | `.wasm` module | None (freestanding `nogc`) |
| `--target=gpu` | `nvptx64-nvidia-cuda` | `.ptx` kernel module | None (freestanding `nogc`) |
| `--target=amdgpu` | `amdgcn-amd-amdhsa` | `.s` GCN kernel module | None (freestanding `nogc`) |

---

## WebAssembly (`--target=wasm`)

Functions marked `@wasm` and `@export_c pub pfun` compile to **freestanding zero-import WebAssembly** with zero runtime or libc overhead.

Here is a real particle physics kernel from `examples/targets/wasm_particles.pran`—which compiles to **`984 bytes` (`0.96 KB`)**:

```pran
@wasm
@export_c
pub pfun step_particles(
    px: ptr,
    py: ptr,
    vx: ptr,
    vy: ptr,
    n: i32,
    dt: f32,
    attractor_x: f32,
    attractor_y: f32,
    width: f32,
    height: f32
) -> f32 {
    var checksum: f32 = 0.0
    var i: i32 = 0
    while i < n {
        let x = mem_load_f32(px, i)
        let y = mem_load_f32(py, i)
        var uvx = mem_load_f32(vx, i)
        var uvy = mem_load_f32(vy, i)

        let dx = attractor_x - x
        let dy = attractor_y - y
        let dist2 = dx * dx + dy * dy + 2500.0
        let inv = 8000.0 / dist2
        uvx = (uvx + dx * inv * dt) * 0.996
        uvy = (uvy + dy * inv * dt) * 0.996

        var nx = x + uvx * dt
        var ny = y + uvy * dt
        if nx < 0.0 { nx = 0.0; uvx = 0.0 - uvx * 0.85 }
        if nx > width { nx = width; uvx = 0.0 - uvx * 0.85 }
        if ny < 0.0 { ny = 0.0; uvy = 0.0 - uvy * 0.85 }
        if ny > height { ny = height; uvy = 0.0 - uvy * 0.85 }

        mem_store_f32(px, i, nx)
        mem_store_f32(py, i, ny)
        mem_store_f32(vx, i, uvx)
        mem_store_f32(vy, i, uvy)
        checksum = checksum + nx + ny
        i += 1
    }
    checksum
}
```

Compile and serve locally with zero Python or Node:

```bash
pran build examples/targets/wasm_particles.pran --target=wasm -o web/particles.wasm
pran serve web --port=8000
```

> **Freestanding WASM rule:** Because `wasm-ld --no-entry` links **no libc/libm**, pure `@wasm` kernels should avoid `core.math`'s C-backed `pow_f64` / `log_f64` / `exp_f64`. Instead, write pure-Pran math helpers (exactly how `web/site.pran` powers the live homepage with zero JS imports and instantiates with `{}`).

---

## GPU Kernels (`--target=gpu` and `--target=amdgpu`)

Mark pure, non-recursive scalar/buffer kernels with `@gpu`. Built-in thread/block intrinsics lower directly to target LLVM intrinsics (`llvm.nvvm.read.ptx.sreg.*` on NVPTX and `llvm.amdgcn.workitem.id.x` / `workgroup.id.x` / `dispatch.ptr` on AMDGPU):

```pran
@gpu
pfun saxpy_kernel(a: f32, in x: ptr, mut y: ptr, n: i32) {
    let tid = gpu_tid_x()
    let bid = gpu_bid_x()
    let bdim = gpu_bdim_x()
    let idx = bid * bdim + tid
    if idx < n {
        let xi = mem_load_f32(x, idx)
        let yi = mem_load_f32(y, idx)
        mem_store_f32(y, idx, fma_f32(a, xi, yi))
    }
}
```

Build both targets from the same source:

```bash
pran build examples/targets/gpu_saxpy.pran --target=gpu -o gpu_saxpy.ptx
pran build examples/targets/gpu_saxpy.pran --target=amdgpu -o gpu_saxpy.s
```

Any illegal `@gpu` construct (`fun`, `pfun(io)`, dynamic `Bucket[T]`, OS I/O, or recursion) is rejected at compile time with **`E0109`**.

> **Honest v0.2.0 status:** `--target=gpu` and `--target=amdgpu` emit verified PTX / AMDGPU **kernel modules** only. A unified host-side GPU launcher API (CUDA / HIP buffer upload + dispatch) is **Planned for v0.3**.

---

## `@fastmath`

Applying `@fastmath` to a function (or passing `--fast-math` on the CLI) permits LLVM floating-point reassociation and FMA contraction—useful for physics and DSP loops when strict IEEE rounding order is not required.

---

## Deterministic Crash Replay (`@replay`)

Annotating a function with `@replay` redirects `core.debug.assert` failures to `pran_replay_assert` in `runtime/pran_rt.c`:

- Captures the failing assertion context into a binary snapshot file (`/tmp/pran_<fn>.replay`) with magic header **`PRAN_REPLAY_V1`**.
- Exits deterministically with status code **`2`**.

This makes intermittent assertion failures in data-plane kernels reproducible offline instead of vanishing under a debugger.
