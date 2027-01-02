//! Pran Adaptive Runtime Law Engine (zero extra dependencies).
//!
//! Implements the four mathematical tiering controllers from:
//! - Paper 1 (`AOT_JIT_Universal_Hybrid_Partition_Law_v8.3`):
//!   - [`Algorithm1Controller`]: Theorems 1.0, 2.4, 3.1, 3.3, Algorithm 1
//!   - [`ShadowTaxModel`]: Coupling 1 (Memory-GC-JIT Feedback Law)
//! - Paper 2 (`Laws_of_Causal_Specialization_v2`):
//!   - [`LightConeController`]: Paper A Theorem L1 (Finite-Foresight Light Cone & Event-Horizon Freeze)
//!   - [`LindyController`]: Paper B Theorems D1–D3 (s-independent Universal Lindy Curve & Freezing Transition)

use std::collections::HashMap;

pub const SKETCH_CAPACITY: usize = 512;
pub const SUBSAMPLE_STRIDE: u64 = 16; // 1/16 subsampling

// ---------------------------------------------------------------------------
// Paper 1 v8.3 Theorem 2.4: g_s(beta) & minimax safety shift lambda_asy*(s, R_u)
// ---------------------------------------------------------------------------

/// Leading-order misspecified regret factor `g_s(beta)` (Paper 1 v8.3 Theorem 2.4).
pub fn g_s(s: f64, beta: f64) -> f64 {
    assert!(s > 0.0 && beta > 0.0, "g_s requires s > 0 and beta > 0");
    if (s - 1.0).abs() < 1e-9 {
        1.0 / beta + beta.ln()
    } else if (s - 2.0).abs() < 1e-9 {
        2.0_f64.sqrt() * (beta.sqrt() + 1.0 / beta.sqrt()) - 2.0
    } else {
        (s.powf(1.0 / s) * beta.powf(-1.0 / s) * (beta + s - 1.0) - s) / (s - 1.0)
    }
}

/// Exact numerical solver for Theorem 2.4's asymptotic minimax threshold multiplier
/// `lambda_asy*(s, R_u)` solving `g_s(lambda / R_u) = g_s(lambda * R_u)`.
///
/// Properties:
/// - `0 < s < 2`: `lambda_asy* > 1` (hedge toward AOT / higher threshold)
/// - `s == 2`:    `lambda_asy* == 1` (exact symmetry)
/// - `s > 2`:     `lambda_asy* < 1` (hedge toward JIT / lower threshold)
pub fn lambda_asy_star(s: f64, r_u: f64) -> f64 {
    if r_u <= 1.0 + 1e-12 {
        return 1.0;
    }
    if (s - 2.0).abs() < 1e-12 {
        return 1.0;
    }
    let f = |lam: f64| g_s(s, lam / r_u) - g_s(s, lam * r_u);
    let (mut lo, mut hi) = if s < 2.0 {
        (1.0, r_u)
    } else {
        (1.0 / r_u, 1.0)
    };
    let mut f_lo = f(lo);
    if f_lo.abs() < 1e-14 {
        return lo;
    }
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        let f_mid = f(mid);
        if f_mid.abs() < 1e-14 || (hi - lo) < 1e-13 * mid.max(1.0) {
            return mid;
        }
        if (f_lo > 0.0 && f_mid > 0.0) || (f_lo < 0.0 && f_mid < 0.0) {
            lo = mid;
            f_lo = f_mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

// ---------------------------------------------------------------------------
// 1/16-subsampled 512-slot Space-Saving Sketch
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct SketchSlot {
    rule_id: i64,
    count: u64,
    error: u64,
}

#[derive(Debug, Clone)]
pub struct SpaceSavingSketch {
    cap: usize,
    stride: u64,
    total_seen: u64,
    slots: Vec<SketchSlot>,
    index: HashMap<i64, usize>,
}

impl SpaceSavingSketch {
    pub fn new(cap: usize, stride: u64) -> Self {
        Self {
            cap: cap.max(1),
            stride: stride.max(1),
            total_seen: 0,
            slots: Vec::with_capacity(cap.max(1)),
            index: HashMap::new(),
        }
    }

    pub fn observe(&mut self, rule_id: i64) {
        self.total_seen += 1;
        // Deterministic 1/stride subsampling
        if (self.total_seen - 1) % self.stride != 0 {
            return;
        }
        let inc = self.stride;
        if let Some(&pos) = self.index.get(&rule_id) {
            self.slots[pos].count += inc;
            return;
        }
        if self.slots.len() < self.cap {
            let pos = self.slots.len();
            self.slots.push(SketchSlot {
                rule_id,
                count: inc,
                error: 0,
            });
            self.index.insert(rule_id, pos);
            return;
        }
        // Replace minimum-count slot (Space-Saving eviction)
        let mut min_pos = 0usize;
        let mut min_cnt = self.slots[0].count;
        for (i, slot) in self.slots.iter().enumerate().skip(1) {
            if slot.count < min_cnt {
                min_cnt = slot.count;
                min_pos = i;
            }
        }
        let old_id = self.slots[min_pos].rule_id;
        self.index.remove(&old_id);
        self.slots[min_pos] = SketchSlot {
            rule_id,
            count: min_cnt + inc,
            error: min_cnt,
        };
        self.index.insert(rule_id, min_pos);
    }

    /// Returns descending sorted estimated counts.
    pub fn sorted_counts(&self) -> Vec<u64> {
        let mut v: Vec<u64> = self.slots.iter().map(|s| s.count).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v
    }

    /// Estimated frequency rank cutoff `R_{C_max + 1}`.
    pub fn rank_cutoff(&self, cache_cap: usize) -> u64 {
        let counts = self.sorted_counts();
        counts.get(cache_cap).copied().unwrap_or(0)
    }

    /// Online Zipf skew estimate `s_hat` via log-log OLS on `(rank, count)`.
    /// Returns `1.0` until at least 4 distinct sampled rules exist.
    pub fn estimate_skew(&self) -> f64 {
        let counts = self.sorted_counts();
        let n = counts.len().min(64);
        if n < 4 {
            return 1.0;
        }
        let mut sum_x = 0.0;
        let mut sum_y = 0.0;
        let mut sum_xx = 0.0;
        let mut sum_xy = 0.0;
        let mut m = 0.0;
        for (idx, &c) in counts.iter().take(n).enumerate() {
            if c == 0 {
                continue;
            }
            let x = ((idx + 1) as f64).ln();
            let y = (c as f64).ln();
            sum_x += x;
            sum_y += y;
            sum_xx += x * x;
            sum_xy += x * y;
            m += 1.0;
        }
        if m < 4.0 {
            return 1.0;
        }
        let denom = m * sum_xx - sum_x * sum_x;
        if denom.abs() < 1e-12 {
            return 1.0;
        }
        let slope = (m * sum_xy - sum_x * sum_y) / denom;
        (-slope).clamp(0.25, 3.5)
    }

    #[allow(dead_code)]
    pub fn total_seen(&self) -> u64 {
        self.total_seen
    }

    #[allow(dead_code)]
    pub fn estimate_count(&self, rule_id: i64) -> u64 {
        self.index
            .get(&rule_id)
            .map(|&p| self.slots[p].count)
            .unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// Bounded LFU Code Cache Tracker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct LfuCacheEntry {
    pub count: u64,
    pub last_tick: u64,
}

#[derive(Debug, Clone)]
pub struct LfuCache {
    cap: usize,
    tick: u64,
    entries: HashMap<i64, LfuCacheEntry>,
    pub evictions: u64,
}

impl LfuCache {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            tick: 0,
            entries: HashMap::new(),
            evictions: 0,
        }
    }

    pub fn contains(&self, rule_id: i64) -> bool {
        self.entries.contains_key(&rule_id)
    }

    pub fn touch(&mut self, rule_id: i64, count: u64) {
        self.tick += 1;
        if let Some(e) = self.entries.get_mut(&rule_id) {
            e.count = count;
            e.last_tick = self.tick;
        }
    }

    /// Returns `(victim_id, victim_hits)` for the current LFU entry in cache.
    pub fn min_entry(&self) -> Option<(i64, u64)> {
        self.entries
            .iter()
            .min_by_key(|(_, e)| (e.count, e.last_tick))
            .map(|(&id, e)| (id, e.count))
    }

    /// Strict Admission-Gated LFU check: returns `true` iff cache has free space
    /// OR `candidate_hits > victim_hits`.
    pub fn can_admit(&self, candidate_hits: u64) -> bool {
        if self.cap == 0 {
            return false;
        }
        if self.entries.len() < self.cap {
            return true;
        }
        match self.min_entry() {
            Some((_, victim_hits)) => candidate_hits > victim_hits,
            None => true,
        }
    }

    /// Inserts `rule_id` into cache, evicting the LFU entry if full.
    /// Returns `Some(evicted_rule_id)` when an eviction occurred.
    pub fn insert(&mut self, rule_id: i64, count: u64) -> Option<i64> {
        if self.cap == 0 {
            return None;
        }
        self.tick += 1;
        if let Some(e) = self.entries.get_mut(&rule_id) {
            e.count = count;
            e.last_tick = self.tick;
            return None;
        }
        let mut evicted = None;
        if self.entries.len() >= self.cap {
            if let Some((&victim_id, _)) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| (e.count, e.last_tick))
            {
                self.entries.remove(&victim_id);
                self.evictions += 1;
                evicted = Some(victim_id);
            }
        }
        self.entries.insert(
            rule_id,
            LfuCacheEntry {
                count,
                last_tick: self.tick,
            },
        );
        evicted
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn cap(&self) -> usize {
        self.cap
    }
}

// ---------------------------------------------------------------------------
// Algorithm 1 Controller (Paper 1 v8.3 — Thms 1.0, 2.4, 3.1, 3.3, Alg 1)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct RuleCostEstimate {
    pub omega_hat: f64, // estimated compile cost (e.g. microseconds or units)
    pub q_hat: f64,     // estimated per-call speedup gain (AOT - JIT)
    pub count: u64,
}

#[derive(Debug, Clone)]
pub struct Algorithm1Controller {
    pub sketch: SpaceSavingSketch,
    pub cache: LfuCache,
    pub r_u: f64,
    pub default_omega: f64,
    pub default_q: f64,
    pub rules: HashMap<i64, RuleCostEstimate>,
    s_hat: f64,
    cached_lambda_star: f64,
    cached_r_cutoff: u64,
    update_counter: u64,
}

impl Algorithm1Controller {
    pub fn new(cache_cap: usize, r_u: f64, default_omega: f64, default_q: f64) -> Self {
        let ru = r_u.max(1.0);
        let init_s = 1.0;
        Self {
            sketch: SpaceSavingSketch::new(SKETCH_CAPACITY, SUBSAMPLE_STRIDE),
            cache: LfuCache::new(cache_cap),
            r_u: ru,
            default_omega: default_omega.max(0.0),
            default_q: default_q.max(1e-6),
            rules: HashMap::new(),
            s_hat: init_s,
            cached_lambda_star: lambda_asy_star(init_s, ru),
            cached_r_cutoff: 0,
            update_counter: 0,
        }
    }

    /// Computes Theorem 3.1 Cold-Tail Stability Floor + Theorem 2.4 minimax shift
    /// + Theorem 3.3 cost-normalized threshold using a precomputed `lambda_star`.
    #[inline]
    pub fn compute_threshold_cached(s_hat: f64, lam: f64, theta_k: f64, r_cutoff: u64) -> u64 {
        let s = s_hat.max(1e-6);
        let core = (lam * theta_k / s).floor().max(0.0) as u64;
        let stability_floor = (1.0 / s).floor().max(0.0) as u64;
        core.max(stability_floor).max(r_cutoff)
    }

    /// Computes Theorem 3.1 Cold-Tail Stability Floor + Theorem 2.4 minimax shift
    /// + Theorem 3.3 cost-normalized threshold:
    /// `T_k = max(floor(lambda_asy*(s, R_u) * theta_k / s), floor(1 / s), R_{C_max + 1})`.
    pub fn compute_threshold(s_hat: f64, r_u: f64, theta_k: f64, r_cutoff: u64) -> u64 {
        let s = s_hat.max(1e-6);
        let lam = lambda_asy_star(s, r_u);
        Self::compute_threshold_cached(s, lam, theta_k, r_cutoff)
    }

    pub fn estimated_skew(&self) -> f64 {
        self.s_hat
    }

    pub fn set_skew_override(&mut self, s: f64) {
        self.s_hat = s.max(0.05);
        self.cached_lambda_star = lambda_asy_star(self.s_hat, self.r_u);
    }

    pub fn theta_for(&self, rule_id: i64) -> f64 {
        if let Some(r) = self.rules.get(&rule_id) {
            r.omega_hat / r.q_hat.max(1e-6)
        } else {
            self.default_omega / self.default_q.max(1e-6)
        }
    }

    pub fn threshold_for(&self, rule_id: i64) -> u64 {
        let theta_k = self.theta_for(rule_id);
        let r_cutoff = self.sketch.rank_cutoff(self.cache.cap());
        Self::compute_threshold_cached(self.s_hat, self.cached_lambda_star, theta_k, r_cutoff)
    }

    /// Feeds measured live compile cost and per-call speedup back into rule estimator.
    pub fn record_compile_timing(&mut self, rule_id: i64, omega_meas: f64, q_meas: Option<f64>) {
        let entry = self.rules.entry(rule_id).or_insert(RuleCostEstimate {
            omega_hat: self.default_omega,
            q_hat: self.default_q,
            count: 0,
        });
        entry.omega_hat = 0.7 * entry.omega_hat + 0.3 * omega_meas.max(0.0);
        if let Some(q) = q_meas {
            if q > 0.0 {
                entry.q_hat = 0.7 * entry.q_hat + 0.3 * q;
            }
        }
    }

    /// Observes an invocation of `rule_id`, returning `true` iff it should be JIT-compiled now.
    pub fn observe_and_decide(&mut self, rule_id: i64, effective_omega_override: Option<f64>) -> bool {
        self.sketch.observe(rule_id);
        self.update_counter += 1;
        // Refresh cached (s_hat, lambda_asy*, rank_cutoff) only every 256 observations
        if self.update_counter % 256 == 0 {
            self.s_hat = self.sketch.estimate_skew();
            self.cached_lambda_star = lambda_asy_star(self.s_hat, self.r_u);
            self.cached_r_cutoff = self.sketch.rank_cutoff(self.cache.cap());
        }
        let default_omega = self.default_omega;
        let default_q = self.default_q;
        let entry = self.rules.entry(rule_id).or_insert(RuleCostEstimate {
            omega_hat: default_omega,
            q_hat: default_q,
            count: 0,
        });
        entry.count += 1;
        let count = entry.count;
        let q_hat = entry.q_hat.max(1e-6);
        let omega_hat = effective_omega_override.unwrap_or(entry.omega_hat);

        if self.cache.contains(rule_id) {
            self.cache.touch(rule_id, count);
            return false;
        }
        // Strict Admission-Gated LFU: refuse compile/eviction unless candidate beats victim
        let victim_floor = if self.cache.len() >= self.cache.cap() {
            match self.cache.min_entry() {
                Some((_, v_hits)) => {
                    if count <= v_hits {
                        return false;
                    }
                    v_hits
                }
                None => 0,
            }
        } else {
            0
        };
        let theta_k = omega_hat / q_hat;
        let r_cutoff = self.cached_r_cutoff.max(victim_floor);
        let thresh =
            Self::compute_threshold_cached(self.s_hat, self.cached_lambda_star, theta_k, r_cutoff);
        count >= thresh
    }

    pub fn mark_compiled(&mut self, rule_id: i64) -> Option<i64> {
        let count = self.rules.get(&rule_id).map(|r| r.count).unwrap_or(1);
        self.cache.insert(rule_id, count)
    }
}

// ---------------------------------------------------------------------------
// Coupling 1: ShadowTaxModel (Memory-GC-JIT Feedback Law)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct ShadowTaxModel {
    pub m_budget: f64,
    pub l_live: f64,
    pub m_jit: f64,
    pub w_gc: f64,
    pub k_gc: f64,
    pub gc_cycles: u64,
}

impl ShadowTaxModel {
    pub fn new(m_budget: f64, w_gc: f64, k_gc: f64) -> Self {
        Self {
            m_budget: m_budget.max(1.0),
            l_live: 0.0,
            m_jit: 0.0,
            w_gc,
            k_gc,
            gc_cycles: 0,
        }
    }

    pub fn update_gc_stats(&mut self, live_bytes: f64, jit_bytes: f64, gc_cycles: u64) {
        self.l_live = live_bytes.max(0.0);
        self.m_jit = jit_bytes.max(0.0);
        self.gc_cycles = gc_cycles;
    }

    pub fn h_free(&self) -> f64 {
        (self.m_budget - self.l_live - self.m_jit).max(1.0)
    }

    /// Computes:
    /// `Omega_eff = Omega_comp + (W_GC / H_free) * delta_m - (k_GC * L_live / H_free) * delta_a_saved`.
    pub fn omega_eff(&self, omega_comp: f64, delta_m: f64, delta_a_saved: f64) -> f64 {
        let h_free = self.h_free();
        omega_comp + (self.w_gc / h_free) * delta_m - (self.k_gc * self.l_live / h_free) * delta_a_saved
    }
}

// ---------------------------------------------------------------------------
// Paper A Theorem L1: LightConeController (Finite-Foresight & Event-Horizon Freeze)
// ---------------------------------------------------------------------------

/// Exact critical foresight horizon `B_crit(s)` (unique root on `(1, inf)` of
/// `(alpha - 1)(B - 1)(B^alpha - 1) = alpha * B * (B^(alpha - 1) - 1)`).
pub fn b_crit(s: f64) -> f64 {
    assert!(s > 0.0 && s < 1.0, "b_crit requires 0 < s < 1");
    let alpha = 1.0 / s;
    let f = |b: f64| {
        (alpha - 1.0) * (b - 1.0) * (b.powf(alpha) - 1.0) - alpha * b * (b.powf(alpha - 1.0) - 1.0)
    };
    let mut lo = 1.0 + 1e-6;
    let mut hi = 4.0;
    let mut f_lo = f(lo);
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        let f_mid = f(mid);
        if f_mid.abs() < 1e-14 || (hi - lo) < 1e-13 {
            return mid;
        }
        if (f_lo > 0.0 && f_mid > 0.0) || (f_lo < 0.0 && f_mid < 0.0) {
            lo = mid;
            f_lo = f_mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// Regime I closed-form one-shot cutoff `r_c*(s, B)` for `1 <= B <= B_crit(s)`.
pub fn regime1_rc_star(s: f64, b: f64) -> f64 {
    if b <= 1.0 + 1e-12 {
        return 1.0;
    }
    let alpha = 1.0 / s;
    (1.0 - s) * (1.0 - b.powf(-alpha)) / (1.0 - b.powf(1.0 - alpha))
}

/// Regime I closed-form minimax efficiency `eta*(s, B)` for `1 <= B <= B_crit(s)`.
pub fn regime1_eta_star(s: f64, b: f64) -> f64 {
    if b <= 1.0 + 1e-12 {
        return 1.0;
    }
    if (s - 0.5).abs() < 1e-12 {
        return 4.0 * b / (b + 1.0).powi(2);
    }
    let alpha = 1.0 / s;
    let pre = alpha.powf(alpha) / (alpha - 1.0).powf(alpha - 1.0);
    let num = b.powf(alpha - 1.0) * (b - 1.0) * (b.powf(alpha - 1.0) - 1.0).powf(alpha - 1.0);
    let den = (b.powf(alpha) - 1.0).powf(alpha);
    pre * num / den
}

fn solve_y0(alpha: f64, eta: f64) -> f64 {
    if (alpha - 2.0).abs() < 1e-12 {
        return (1.0 - (1.0 - eta).sqrt()) / eta;
    }
    // f(y) = alpha * y^(1-alpha) - (alpha-1) * y^(-alpha) - eta = 0
    // Strictly increasing on (0, 1); approaches -inf as y->0+, 1 - eta > 0 at y=1.
    let f = |y: f64| alpha * y.powf(1.0 - alpha) - (alpha - 1.0) * y.powf(-alpha) - eta;
    let mut lo = (alpha - 1.0) / alpha; // at y = (alpha-1)/alpha, first two terms cancel => f = -eta < 0
    let mut hi = 1.0;
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        let fm = f(mid);
        if fm.abs() < 1e-14 || (hi - lo) < 1e-13 {
            return mid;
        }
        if fm < 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

fn solve_y1(alpha: f64, eta: f64) -> f64 {
    if (alpha - 2.0).abs() < 1e-12 {
        return 1.0 / eta - 0.5;
    }
    let target = alpha / eta;
    let f = |y: f64| (y + 1.0).powf(alpha) - y.powf(alpha) - target;
    let mut lo = 0.0;
    let mut hi = 1.0;
    while f(hi) < 0.0 {
        hi *= 2.0;
    }
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        let fm = f(mid);
        if fm.abs() < 1e-14 || (hi - lo) < 1e-13 * mid.max(1.0) {
            return mid;
        }
        if fm < 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// Evaluates `ln B(eta)` for Regime II (`B > B_crit(s)`).
fn regime2_ln_b(s: f64, eta: f64) -> f64 {
    let alpha = 1.0 / s;
    if (alpha - 2.0).abs() < 1e-12 {
        let disc = (4.0 * eta - 1.0).max(1e-15).sqrt();
        let root = (1.0 - eta).max(0.0).sqrt();
        let term1 = 0.5 * ((2.0 + eta) / (eta * (1.0 - root))).ln();
        let term2 = (1.0 / disc) * (((1.0 - eta) / disc).atan() - ((1.0 - 2.0 * root) / disc).atan());
        return term1 + term2;
    }
    let y0 = solve_y0(alpha, eta);
    let y1 = solve_y1(alpha, eta);
    let integrand = |y: f64| (alpha - 1.0) / (eta * y.powf(alpha + 1.0) - y * y + (alpha - 1.0) * y);
    // Composite Simpson quadrature (n = 512 even intervals)
    let n = 512usize;
    let h = (y1 - y0) / n as f64;
    let mut sum = integrand(y0) + integrand(y1);
    for i in 1..n {
        let y = y0 + i as f64 * h;
        let w = if i % 2 == 1 { 4.0 } else { 2.0 };
        sum += w * integrand(y);
    }
    (1.0 + 1.0 / y1).ln() + sum * h / 3.0
}

#[derive(Debug, Clone)]
pub struct LightConeController {
    pub s: f64,
    pub b: f64,
    pub b_crit: f64,
    pub is_regime2: bool,
    pub eta_star: f64,
    pub r_c_star: f64, // Regime I cutoff
    pub y0: f64,
    pub y1: f64,
    pub t_stop: f64,
    frontier: Vec<(f64, f64)>, // (t, r(t)) for t in [1, t_stop]
}

impl LightConeController {
    pub fn new(s: f64, b: f64) -> Self {
        let s = s.clamp(0.05, 0.99);
        let b = b.max(1.0);
        let bc = b_crit(s);
        if b <= bc {
            let rc = regime1_rc_star(s, b);
            let eta = regime1_eta_star(s, b);
            return Self {
                s,
                b,
                b_crit: bc,
                is_regime2: false,
                eta_star: eta,
                r_c_star: rc,
                y0: rc,
                y1: rc,
                t_stop: 0.0,
                frontier: Vec::new(),
            };
        }

        // Regime II: bisect eta* in (s^(1/s), eta_crit(s))
        let alpha = 1.0 / s;
        let target_ln_b = b.ln();
        let eta_floor = s.powf(alpha);
        let eta_ceil = regime1_eta_star(s, bc);
        let mut lo = eta_floor + 1e-9;
        let mut hi = eta_ceil - 1e-9;
        // ln B(eta) is strictly decreasing in eta
        for _ in 0..80 {
            let mid = 0.5 * (lo + hi);
            let val = regime2_ln_b(s, mid);
            if (val - target_ln_b).abs() < 1e-12 || (hi - lo) < 1e-13 {
                lo = mid;
                hi = mid;
                break;
            }
            if val > target_ln_b {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let eta_star = 0.5 * (lo + hi);
        let y0 = solve_y0(alpha, eta_star);
        let y1 = solve_y1(alpha, eta_star);
        let t_stop = b / (1.0 + 1.0 / y1);

        // Precompute ODE frontier (t, r(t) = y(ln t) / t) via RK4
        let mut frontier = Vec::new();
        if t_stop > 1.0 {
            let steps = 256usize;
            let tau_stop = t_stop.ln();
            let dt = tau_stop / steps as f64;
            let rhs = |y: f64| (eta_star * y.powf(alpha + 1.0) - y * y + (alpha - 1.0) * y) / (alpha - 1.0);
            let mut y = y0;
            frontier.push((1.0, y));
            for i in 1..=steps {
                let k1 = rhs(y);
                let k2 = rhs(y + 0.5 * dt * k1);
                let k3 = rhs(y + 0.5 * dt * k2);
                let k4 = rhs(y + dt * k3);
                y = (y + (dt / 6.0) * (k1 + 2.0 * k2 + 2.0 * k3 + k4)).min(y1);
                let tau = i as f64 * dt;
                let t = tau.exp();
                frontier.push((t, y / t));
            }
        }

        Self {
            s,
            b,
            b_crit: bc,
            is_regime2: true,
            eta_star,
            r_c_star: y0,
            y0,
            y1,
            t_stop,
            frontier,
        }
    }

    /// Returns the dynamic rate threshold `r(t)` at normalized time `t`.
    /// Returns `None` strictly after the Event-Horizon Freeze (`t > t_stop`).
    pub fn rate_threshold(&self, t: f64) -> Option<f64> {
        if !self.is_regime2 {
            return if t <= 0.0 { Some(self.r_c_star) } else { None };
        }
        if t > self.t_stop {
            return None;
        }
        if t <= 1.0 {
            return Some(self.y0);
        }
        if self.frontier.len() < 2 {
            return Some(self.y1 / self.t_stop.max(1.0));
        }
        // Linear interpolation over precomputed (t, r(t)) table
        let pos = self.frontier.partition_point(|&(ft, _)| ft < t);
        if pos == 0 {
            return Some(self.frontier[0].1);
        }
        if pos >= self.frontier.len() {
            return Some(self.frontier.last().unwrap().1);
        }
        let (t0, r0) = self.frontier[pos - 1];
        let (t1, r1) = self.frontier[pos];
        let w = (t - t0) / (t1 - t0).max(1e-15);
        Some(r0 + w * (r1 - r0))
    }

    /// Causal compile decision at normalized time `t` for estimated arrival rate `est_rate`.
    /// STRICTLY returns `false` for all `t > t_stop` (zero post-freeze compiles).
    pub fn should_compile(&self, t: f64, est_rate: f64) -> bool {
        if t > self.t_stop {
            return false;
        }
        match self.rate_threshold(t) {
            Some(thr) => est_rate >= thr,
            None => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Paper B Theorems D1–D3: LindyController (s-independent Universal Lindy Curve)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct LindyRuleState {
    first_arrival: f64,
    hits: u64,
    compiled: bool,
}

#[derive(Debug, Clone)]
pub struct LindyController {
    pub theta: f64,
    pub t0: f64,
    pub gamma: f64,
    rules: HashMap<i64, LindyRuleState>,
}

impl LindyController {
    pub fn new(theta: f64, t0: f64, gamma: f64) -> Self {
        Self {
            theta: theta.max(1e-6),
            t0: t0.max(1e-6),
            gamma: gamma.max(1.0 + 1e-6),
            rules: HashMap::new(),
        }
    }

    /// Probe window `t_min = theta^(-1/2) * t0 / gamma`.
    pub fn t_min(&self) -> f64 {
        self.theta.powf(-0.5) * self.t0 / self.gamma
    }

    /// Exact Theorem D3 threshold curve: `gamma * theta * age / (t0 + age)`.
    pub fn threshold_hits(&self, age: f64) -> f64 {
        if age <= 0.0 {
            return f64::INFINITY;
        }
        self.gamma * self.theta * (age / (self.t0 + age))
    }

    /// Direct trigger check given observable first-arrival age `tilde_t` and
    /// subsequent hits `tilde_c = c(t) - 1`.
    pub fn should_compile_observable(&self, tilde_t: f64, tilde_c: f64) -> bool {
        tilde_t >= self.t_min() && tilde_c >= self.threshold_hits(tilde_t)
    }

    /// Records arrival of `rule_id` at time `now` and returns `true` iff it crosses
    /// the Universal Lindy Curve on this arrival (and wasn't already compiled).
    pub fn observe_and_decide(&mut self, rule_id: i64, now: f64) -> bool {
        let t_min = self.t_min();
        let gamma = self.gamma;
        let theta = self.theta;
        let t0 = self.t0;
        let st = self.rules.entry(rule_id).or_insert(LindyRuleState {
            first_arrival: now,
            hits: 0,
            compiled: false,
        });
        st.hits += 1;
        if st.compiled || st.hits <= 1 {
            return false;
        }
        let tilde_t = (now - st.first_arrival).max(0.0);
        let tilde_c = (st.hits - 1) as f64;
        let thr = gamma * theta * (tilde_t / (t0 + tilde_t));
        if tilde_t >= t_min && tilde_c >= thr {
            st.compiled = true;
            true
        } else {
            false
        }
    }

    /// Theorem D3(2): Exponential drift freezing detector (`lambda >= A / theta`).
    pub fn is_exponential_frozen(lambda: f64, top_rate_a: f64, theta: f64) -> bool {
        lambda >= top_rate_a / theta.max(1e-12)
    }

    /// Theorem D3(2): Lindy world peak expected gain (strictly positive for all finite `t0, gamma`).
    pub fn lindy_peak_expected_gain(top_rate_a: f64, theta: f64, t0: f64, gamma: f64) -> f64 {
        let g = gamma.max(1.0 + 1e-6);
        (theta / (g - 1.0)) * ((top_rate_a * t0) / (g * theta)).powf(g)
    }
}

// ---------------------------------------------------------------------------
// Comprehensive Mathematical Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_light_cone_b_crit_and_regime1() {
        let bc = b_crit(0.5);
        let expected_bc = 1.0 + 2.0_f64.sqrt();
        assert!(
            (bc - expected_bc).abs() < 1e-9,
            "b_crit(0.5) = {}, expected {}",
            bc,
            expected_bc
        );

        let eta_2 = regime1_eta_star(0.5, 2.0);
        let expected_eta_2 = 8.0 / 9.0;
        assert!(
            (eta_2 - expected_eta_2).abs() < 1e-12,
            "eta*(0.5, 2.0) = {}, expected {}",
            eta_2,
            expected_eta_2
        );

        let lc1 = LightConeController::new(0.5, 2.0);
        assert!(!lc1.is_regime2);
        assert!((lc1.eta_star - 8.0 / 9.0).abs() < 1e-12);
        assert!(lc1.should_compile(0.0, lc1.r_c_star + 1e-6));
        assert!(!lc1.should_compile(0.0, lc1.r_c_star - 1e-6));
        assert!(!lc1.should_compile(0.01, 100.0));
    }

    #[test]
    fn test_light_cone_regime2_event_horizon_freeze() {
        let lc = LightConeController::new(0.5, 10.0);
        assert!(lc.is_regime2);
        assert!(
            (lc.t_stop - 6.024).abs() < 0.01,
            "expected t_stop ~= 6.024 at s=0.5, B=10.0, got {}",
            lc.t_stop
        );
        assert!(lc.t_stop < lc.b);
        // Strictly blocks ALL compiles after event horizon freeze
        for k in 1..=20 {
            let t = lc.t_stop + k as f64 * 0.25;
            assert!(!lc.should_compile(t, 1e9), "compiled past t_stop at t={}", t);
            assert!(lc.rate_threshold(t).is_none());
        }
        // Before freeze, sufficiently hot rates compile
        assert!(lc.should_compile(0.0, lc.y0 + 0.05));
        assert!(lc.should_compile(2.0, 1.0));
    }

    #[test]
    fn test_theorem_24_minimax_flip() {
        let l_low = lambda_asy_star(1.25, 3.0);
        let l_mid = lambda_asy_star(2.0, 3.0);
        let l_high = lambda_asy_star(2.5, 3.0);
        assert!(l_low > 1.0, "expected lambda*(1.25, 3) > 1, got {}", l_low);
        assert!(
            (l_mid - 1.0).abs() < 1e-9,
            "expected lambda*(2.0, 3) == 1, got {}",
            l_mid
        );
        assert!(l_high < 1.0, "expected lambda*(2.5, 3) < 1, got {}", l_high);
        // Paper 1 v8.3 reference check: at s=1.25, R_u=3, lambda* ~= 1.125
        assert!(
            (l_low - 1.125).abs() < 0.01,
            "expected lambda*(1.25, 3) ~= 1.125, got {}",
            l_low
        );
    }

    #[test]
    fn test_theorem_31_cold_tail_stability_floor() {
        let s = 0.5;
        let floor_bound = 1.0 / s - 1.0; // = 1.0
        let t = Algorithm1Controller::compute_threshold(s, 1.0, 0.0, 0);
        assert!(
            t as f64 > floor_bound,
            "stability floor failed: T={} must be > 1/s - 1 = {}",
            t,
            floor_bound
        );
        assert_eq!(t, 2);

        // Also test via controller with tiny theta
        let mut ctl = Algorithm1Controller::new(16, 1.5, 0.1, 100.0);
        ctl.set_skew_override(0.5);
        assert!(!ctl.observe_and_decide(42, None)); // count=1 <= 1/s-1
        assert!(ctl.observe_and_decide(42, None)); // count=2 >= floor(1/s)
    }

    #[test]
    fn test_theorem_d3_lindy_and_exponential_freeze() {
        let lindy = LindyController::new(100.0, 50.0, 2.5);
        let t_min = lindy.t_min();
        let expected_t_min = 100.0_f64.powf(-0.5) * 50.0 / 2.5;
        assert!((t_min - expected_t_min).abs() < 1e-12);

        let age = 50.0; // t == t0 => threshold = gamma * theta * 0.5
        let exact_thr = 2.5 * 100.0 * (50.0 / 100.0);
        assert!((lindy.threshold_hits(age) - exact_thr).abs() < 1e-12);
        assert!(!lindy.should_compile_observable(t_min * 0.5, 1e6));
        assert!(!lindy.should_compile_observable(age, exact_thr - 1e-3));
        assert!(lindy.should_compile_observable(age, exact_thr));

        // Exponential freezing vs Lindy perpetual non-freezing
        assert!(LindyController::is_exponential_frozen(2.0, 100.0, 100.0));
        assert!(!LindyController::is_exponential_frozen(0.5, 100.0, 100.0));
        let lindy_gain = LindyController::lindy_peak_expected_gain(0.1, 100.0, 50.0, 2.5);
        assert!(lindy_gain > 0.0, "Lindy world must never freeze");
    }

    #[test]
    fn test_shadow_tax_model() {
        let mut st = ShadowTaxModel::new(1000.0, 200.0, 0.5);
        st.update_gc_stats(200.0, 100.0, 1);
        let base_lo = st.omega_eff(50.0, 10.0, 0.0);
        assert!(base_lo > 50.0);

        // Tighter H_free increases Omega_eff strictly
        st.update_gc_stats(850.0, 100.0, 5);
        let base_hi = st.omega_eff(50.0, 10.0, 0.0);
        assert!(
            base_hi > base_lo,
            "Omega_eff must rise as H_free shrinks: {} <= {}",
            base_hi,
            base_lo
        );

        // Escape-analysis allocation savings drop Omega_eff below Omega_comp
        let saved = st.omega_eff(50.0, 0.0, 100.0);
        assert!(
            saved < 50.0,
            "expected Omega_eff < Omega_comp under alloc savings, got {}",
            saved
        );
    }
}
