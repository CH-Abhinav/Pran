# 9. Adaptive JIT & Mathematical Laws

Most JIT runtimes rely on hand-tuned magic thresholds ("compile after 10,000 calls, evict LRU when full"). Under **multi-tenant Zipfian skew** and tight code-cache budgets, naive eager JITs suffer **Retrograde Collapse**—spending more CPU compiling and thrashing cold rules than they ever save by executing hot code.

Pran v0.2.0 embeds four peer-reviewed mathematical control laws directly inside its Cranelift JIT runtime (`compiler/src/runtime_laws/adaptive.rs`).

## The Five Ideas in Plain English

### 1. Theorem 1.0 — The Proportion Law $S(\phi)$ & Retrograde Collapse

Given a Zipf($s$) rule catalog, steady-state compiled speedup $S_0$, normalized compile cost $\rho$, and cache-pressure penalty $k_{\text{cat}}$, the net end-to-end speedup $S(\phi)$ as a function of the fraction of rules compiled ($\phi$) rises steeply to a unique optimum $\phi^*$—and then **crashes below `1.0x` (Retrograde Collapse)** if you keep compiling cold rules eagerly.

You can explore this curve interactively in the **Adaptive Laws Lab** on the [Pran homepage](../index.html#laws), powered by `web/site.pran` compiled to WebAssembly.

### 2. Algorithm 1 (`policy_id = 3`) — Cost-Normalized Tiering + Admission-Gated LFU

`Algorithm1Controller` avoids magic constants by combining three mechanisms:

- **1/16-subsampled Space-Saving sketch** (`SKETCH_CAPACITY = 512`, `SUBSAMPLE_STRIDE = 16`, refreshed every 256 observations) to estimate Zipf skew $s$ live at near-zero overhead.
- **Cost-normalized per-rule threshold:**
  $$T_k = \max\!\left(\left\lfloor \frac{\lambda_{\text{asy}}^* \cdot \theta_k}{s} \right\rfloor,\ \left\lfloor \frac{1}{s} \right\rfloor,\ R_{C_{\max}+1}\right)$$
  where $\theta_k$ is rule $k$'s compile-to-exec cost ratio and $\lambda_{\text{asy}}^*$ solves $g_s(\lambda / R_u) = g_s(\lambda \cdot R_u)$.
- **Admission-Gated LFU:** When the code cache is full, a new candidate only evicts the coldest resident rule if `candidate_hits > victim_hits`. Result: **0 thrashing evictions** once the hot set settles!

### 3. Coupling 1 — GC Shadow Tax ($\Omega_{\text{eff}}$)

Compiling JIT code inside a GC-managed process consumes heap headroom and increases GC frequency, while reducing managed bytecode allocation saves GC work. `ShadowTaxModel` computes the effective compile cost:

$$\Omega_{\text{eff}} = \Omega_{\text{comp}} + \frac{W_{\text{GC}}}{H_{\text{free}}} \cdot \Delta m - \frac{k_{\text{GC}} \cdot L_{\text{live}}}{H_{\text{free}}} \cdot \Delta a_{\text{saved}}, \qquad H_{\text{free}} = \max(M - L_{\text{live}} - M_{\text{jit}}, 1)$$

### 4. Theorem L1 (`policy_id = 4`) — Computational Light Cone & Event-Horizon Freeze

When execution must finish within a bounded horizon uncertainty $B$ (normalized to break-even), `LightConeController` computes the exact critical boundary $B_{\text{crit}}(s)$ (solving $(\alpha - 1)(B - 1)(B^{\alpha} - 1) = \alpha B (B^{\alpha - 1} - 1)$ with $\alpha = 1/s$; at $s = 0.5$, **$B_{\text{crit}} = 1 + \sqrt{2} \approx 2.4142$**):

- **Regime I ($B \le B_{\text{crit}}$):** One-shot tiering (`t_stop = 0`).
- **Regime II ($B > B_{\text{crit}}$):** Continuous optimal ODE schedule that hits an **Event-Horizon Freeze at $t_{\text{stop}} < B$** (e.g., at $s = 0.5, B = 10$, $t_{\text{stop}} \approx 6.024$). In the dead zone $(t_{\text{stop}}, B]$, any remaining compilation cannot pay back its cost before the horizon closes—so Pran enforces **strictly `0` post-freeze compilations**!

### 5. Theorem D3 (`policy_id = 5`) — Universal $s$-Independent Lindy Curve

When skew $s$ is unknown or shifting rapidly, `LindyController` uses an $s$-independent survival threshold curve based on rule age:

$$T_{\text{lindy}}(\text{age}) = \frac{\gamma \cdot \theta \cdot \text{age}}{t_0 + \text{age}}, \qquad t_{\min} = \frac{t_0}{\gamma \sqrt{\theta}}$$

Paired with an exponential freeze cap ($\lambda \ge A / \theta$), it naturally waits for rules that survive long enough to justify native compilation without needing to estimate $s$.

## Using Adaptive Tiering Directly From Pran

All five controllers are exposed natively under `--bundle=jit` and `--bundle=jit-nogc`:

| `policy_id` | Controller | `param_a_milli` / `param_b_milli` |
| :---: | :--- | :--- |
| `0` | `PureAOT` | Unused (always AOT/fallback) |
| `1` | `PureEager` | Unused (compile everything immediately — baseline showing thrashing) |
| `2` | `FixedGlobalT` | `param_a_milli` = fixed compile hit threshold |
| `3` | `Algorithm1` | `param_a_milli` = `R_u` ratio (e.g. `2500`), `param_b_milli` = cost/skew scale |
| `4` | `LightConeODE` | `param_a_milli` = skew $s \times 1000$, `param_b_milli` = horizon $B \times 1000$ |
| `5` | `LindyCurve` | `param_a_milli` = $\gamma \times 1000$, `param_b_milli` = $t_0 \times 1000$ |

```pran
pfun(io) main() {
    let h = pran_adaptive_new(3, 6, 2500, 40000)
    let _r0 = pran_adaptive_register_rule(h, 0, r"pfun r0(x: i64) -> i64 { x * 3 + 7 }", 16)
    let _r1 = pran_adaptive_register_rule(h, 1, r"pfun r1(x: i64) -> i64 { x * 5 - 3 }", 14)

    var sum: i64 = 0
    for step in 0..1000 {
        let rid = if (step % 4) == 0 { 1 } else { 0 }
        sum += pran_adaptive_exec(h, rid, step, step, 0)
    }
    let compiles = pran_adaptive_stats(h, 0)
    let evictions = pran_adaptive_stats(h, 1)
    let post_freeze = pran_adaptive_stats(h, 4)
    println("sum={sum} compiles={compiles} evictions={evictions} post_freeze={post_freeze}")
    pran_adaptive_destroy(h)
}
```

### Stat Indices (`pran_adaptive_stats(h, stat_id)`)

`0` = `compiles` · `1` = `evictions` · `2` = `jit_hits` · `3` = `aot_hits` · `4` = `post_freeze_compiles` · `5` = `est_skew_milli`.

> **Promise Gate safety:** Every dynamically registered rule string is parsed, type-checked, and `pfun`-verified (and rejected if it calls GC `fun`s—tested by `T10` in Torture20) before Cranelift compiles it.

## Measured Impact (`examples/adaptive_jit/adaptive_laws_jit.pran`)

On the 32-rule Zipfian catalog with cache capacity `6` and `20,000` calls, all five policies produce the bit-for-bit identical checksum **`4298474800`**:

| Policy | Compiles | Evictions | Post-Freeze Compiles | Wall Time | Speedup vs `PureEager` |
| :--- | :---: | :---: | :---: | :---: | :---: |
| `PureEager` | `3,105+` | `3,099` | — | `284.8 ms` | `1.0×` |
| **`Algorithm1`** | **`6`** | **`0`** | `0` | **`1.28 ms`** | **`222×`** |
| **`LightConeODE`** | **`6`** | **`0`** | **`0`** | **`1.49 ms`** | **`191×`** |
| **`LindyCurve`** | **`6`** | **`0`** | `0` | **`2.31 ms`** | **`123×`** |

And on the 5M-op Intel Xeon Platinum 8481C **live 256B GC Storm** benchmark (Pillar 4): `LightConeODE` finishes steady-state in **`39.18 ms`** (`43.6 ms` wall, `5.75 MiB` RSS; `38.27 ms` under `jit-nogc` → GC storm adds only `0.91 ms`)—**17.9× faster than LuaJIT** and **15.9× faster than Node V8**!
