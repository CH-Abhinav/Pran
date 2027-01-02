# Adaptive Computation Laws in Pran v0.2.0

Implementation: [`compiler/src/runtime_laws/adaptive.rs`](../compiler/src/runtime_laws/adaptive.rs) · Live visualizer: [Pran Homepage (`#laws`)](https://ch-abhinav.github.io/Pran/#laws) (computed by pure-Pran `web/site.pran` -> `site.wasm`).

## 1. Theorem 1.0 — The Proportion Law $S(\phi)$ & Retrograde Collapse

For a Zipf($s$) multi-tenant rule catalog with steady-state compiled speedup $S_0$, normalized compile cost $\rho$, and cache-pressure penalty $k_{\text{cat}}$, net speedup $S(\phi)$ peaks at a unique compiled fraction $\phi^*$ and degrades below `1.0×` (**Retrograde Collapse**) when cold rules are compiled eagerly.

## 2. Algorithm 1 (`policy_id = 3`) — `Algorithm1Controller`

- **Sketch:** 1/16-subsampled 512-slot Space-Saving sketch (`SKETCH_CAPACITY = 512`, `SUBSAMPLE_STRIDE = 16`), refreshed every 256 observations to estimate Zipf skew $s$ online.
- **Cost-Normalized Threshold:**
  $$T_k = \max\!\left(\left\lfloor \frac{\lambda_{\text{asy}}^* \cdot \theta_k}{s} \right\rfloor,\ \left\lfloor \frac{1}{s} \right\rfloor,\ R_{C_{\max}+1}\right)$$
  where $\lambda_{\text{asy}}^*$ solves $g_s(\lambda / R_u) = g_s(\lambda \cdot R_u)$.
- **Admission-Gated LFU:** Candidate rule replaces the coldest cached slot only when `candidate_hits > victim_hits`, preventing eviction thrashing.

## 3. Coupling 1 — GC Shadow Tax (`ShadowTaxModel`)

Models the feedback loop between JIT code-cache memory, heap headroom, and GC cycles:

$$H_{\text{free}} = \max(M - L_{\text{live}} - M_{\text{jit}}, 1)$$
$$\Omega_{\text{eff}} = \Omega_{\text{comp}} + \frac{W_{\text{GC}}}{H_{\text{free}}} \cdot \Delta m - \frac{k_{\text{GC}} \cdot L_{\text{live}}}{H_{\text{free}}} \cdot \Delta a_{\text{saved}}$$

## 4. Theorem L1 (`policy_id = 4`) — Computational Light Cone (`LightConeController`)

Solves the critical horizon boundary $B_{\text{crit}}(s)$ from $(\alpha - 1)(B - 1)(B^{\alpha} - 1) = \alpha B (B^{\alpha - 1} - 1)$ with $\alpha = 1/s$:

- At $s = 0.5$ ($\alpha = 2$): **$B_{\text{crit}} = 1 + \sqrt{2} \approx 2.41421356$**.
- **Regime I ($B \le B_{\text{crit}}$):** One-shot tiering (`t_stop = 0`, $\eta^*(0.5, B) = 4B/(B+1)^2$).
- **Regime II ($B > B_{\text{crit}}$):** Continuous optimal ODE with **Event-Horizon Freeze** $t_{\text{stop}} = B / (1 + 1/y_1) < B$ (e.g., $t_{\text{stop}} \approx 6.024$ at $s = 0.5, B = 10$). Strictly **zero** compilations occur in $(t_{\text{stop}}, B]$.

## 5. Theorem D3 (`policy_id = 5`) — Universal $s$-Independent Lindy Curve (`LindyController`)

Avoids skew estimation entirely by gating promotion on rule survival age:

$$T_{\text{lindy}}(\text{age}) = \frac{\gamma \cdot \theta \cdot \text{age}}{t_0 + \text{age}}, \qquad t_{\min} = \frac{t_0}{\gamma \sqrt{\theta}}$$

Paired with the exponential freeze cap $\lambda \ge A / \theta$.

## 6. Empirical Validation

### `examples/adaptive_jit/adaptive_laws_jit.pran` (`K=32, cap=6, M=20,000`, checksum `4298474800`)

| Policy | Compiles | Evictions | Post-Freeze | Wall Time |
| :--- | :---: | :---: | :---: | :---: |
| `PureEager` (`1`) | thrashing | `3,099` | — | `284.8 ms` |
| `Algorithm1` (`3`) | `6` | `0` | `0` | `1.28 ms` |
| `LightConeODE` (`4`) | `6` | `0` | `0` | `1.49 ms` |
| `LindyCurve` (`5`) | `6` | `0` | `0` | `2.31 ms` |

### Pillar 4 — 5M-Op Xeon Live 256B GC Storm (`chk=124804036181`)

- `LightConeODE`: **`39.18 ms`** steady-state (`43.6 ms` wall, `5.75 MiB` RSS, `155` GC cycles); `38.27 ms` under `jit-nogc` → live GC storm adds only **`0.91 ms`**.
- `LindyCurve`: **`41.91 ms`** (`46.6 ms` wall, `p99 56.5 µs`).
- `Algorithm1`: **`50.66 ms`** (`55.4 ms` wall, `p99.9 312.3 µs`).
- Baselines: Java 25 ZGC `33.60 ms` (`228.3 ms` wall, `75.0 MiB`), Java 25 G1 `46.86 ms` (`198.8 ms` wall, `60.5 MiB`), Node V8 `621.60 ms`, LuaJIT `701.93 ms`.
