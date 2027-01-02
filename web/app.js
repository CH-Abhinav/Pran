(() => {
  'use strict';

  // ── Helper: copy button ──
  window.copyText = (text, btn) => {
    navigator.clipboard.writeText(text).then(() => {
      const prev = btn.textContent;
      btn.textContent = 'Copied';
      setTimeout(() => { btn.textContent = prev; }, 1200);
    });
  };

  // ── 1. Installer Tabs ──
  const INSTALLERS = {
    unix: {
      cmd: 'curl -fsSL https://ch-abhinav.github.io/Pran/install.sh | sh',
      note: 'Installs ~/.pran/bin/pran + prebuilt libpran_rt_*.{so,dylib,a}. Zero Cargo, zero GCC required for JIT & PIR.',
    },
    win: {
      cmd: 'irm https://ch-abhinav.github.io/Pran/install.ps1 | iex',
      note: 'Installs %LOCALAPPDATA%\\Pran\\ with 0 MinGW DLL dependencies and updates your User PATH automatically.',
    },
    exe: {
      cmd: 'pran-v0.2.0-x86_64-windows-setup.exe',
      note: 'Per-user Inno Setup GUI installer on <a href="https://github.com/CH-Abhinav/Pran/releases/latest">GitHub Releases</a> — adds PATH & optional .pran file association.',
    },
    ai: {
      cmd: "Read https://ch-abhinav.github.io/Pran/llms-full.txt and use 'pran check --json' to write and verify Pran code.",
      note: 'Auto-generated from all 15 chapters of The Pran Book + exact stdlib signatures (<a href="llms.txt">llms.txt</a> / <a href="llms-full.txt">llms-full.txt</a>).',
    },
  };
  let curInstall = 'unix';
  const instCmdEl = document.getElementById('install-cmd-text');
  const instNoteEl = document.getElementById('install-note');
  const instCopyBtn = document.getElementById('install-copy-btn');
  document.querySelectorAll('[data-install-tab]').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('[data-install-tab]').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      curInstall = btn.dataset.installTab;
      instCmdEl.textContent = INSTALLERS[curInstall].cmd;
      instNoteEl.innerHTML = INSTALLERS[curInstall].note;
    });
  });
  instCopyBtn.addEventListener('click', () => window.copyText(INSTALLERS[curInstall].cmd, instCopyBtn));

  // ── 2. Hero Code Card Tabs ──
  const HERO_CODE = {
    ergo: {
      html: `<span class="kw">use</span> core.vec
<span class="kw">use</span> core.map
<span class="kw">use</span> core.str
<span class="kw">use</span> core.rand

<span class="kw">struct</span> Point {
    <span class="kw">pub</span> x: <span class="ty">f32</span>,
    <span class="kw">pub</span> y: <span class="ty">f32</span>,
}

<span class="kw">impl</span> Point {
    <span class="kw">new</span>(x: <span class="ty">f32</span>, y: <span class="ty">f32</span> = <span class="nm">0.0</span>) -&gt; Point {
        Point { x: x, y: y }
    }
    <span class="kw">pfun</span> length_sq(<span class="kw">in</span> <span class="kw">self</span>) -&gt; <span class="ty">f32</span> {
        <span class="kw">self</span>.x * <span class="kw">self</span>.x + <span class="kw">self</span>.y * <span class="kw">self</span>.y
    }
}

<span class="kw">pfun</span>(io) main() {
    <span class="kw">let</span> p = Point(<span class="nm">3.0</span>, <span class="nm">4.0</span>)       <span class="cm">// real f32, default y = 0.0</span>
    <span class="kw">let</span> v = <span class="ty">VecF64</span>()              <span class="cm">// 0-GC IEEE-754 vector</span>
    v.push(<span class="nm">1.5</span>); v.push(<span class="nm">2.25</span>)
    <span class="kw">let</span> m = <span class="ty">FlatMap</span>()             <span class="cm">// open-addressing map</span>
    m.insert(<span class="nm">7</span>, <span class="nm">42</span>)
    <span class="kw">var</span> rng = <span class="ty">Rng</span>(<span class="nm">42</span>)             <span class="cm">// in-place mut self</span>
    <span class="kw">let</span> r = rng.range(<span class="nm">1</span>, <span class="nm">100</span>)
    println(<span class="st">"lsq={p.length_sq()} sum={v.get(0)+v.get(1)} r={r}"</span>)
    v.free(); m.free()
}`,
      foot: 'examples/basics/ergonomic_demo.pran · 0 lifetimes · JIT & AOT identical',
    },
    soa: {
      html: `<span class="kw">soa struct</span> Particle {
    <span class="kw">pub</span> x: <span class="ty">f32</span>,
    <span class="kw">pub</span> y: <span class="ty">f32</span>,
    <span class="kw">pub</span> vx: <span class="ty">f32</span>,
    <span class="kw">pub</span> vy: <span class="ty">f32</span>,
}

<span class="at">@checkfree</span>
<span class="kw">pfun</span> step_particles(<span class="kw">mut</span> px: <span class="ty">Slice</span>[<span class="ty">f32</span>], <span class="kw">in</span> vx: <span class="ty">Slice</span>[<span class="ty">f32</span>], dt: <span class="ty">f32</span>) -&gt; <span class="ty">f64</span> {
    <span class="kw">var</span> acc: <span class="ty">f64</span> = <span class="nm">0.0</span>
    <span class="kw">if</span> px.len == vx.len {
        <span class="kw">for</span> i <span class="kw">in</span> <span class="nm">0</span>..px.len {
            <span class="kw">let</span> next = px[i] + vx[i] * dt
            px[i] = next
            acc = acc + (next <span class="kw">as</span> <span class="ty">f64</span>)
        }
    }
    acc
}

<span class="kw">fun</span> main() {
    <span class="kw">var</span> world = <span class="ty">Slab</span>[Particle](<span class="nm">1024</span>)
    <span class="kw">for</span> i <span class="kw">in</span> <span class="nm">0</span>..<span class="nm">1024</span> {
        world.x[i] = (i <span class="kw">as</span> <span class="ty">f32</span>) * <span class="nm">0.1f32</span>
        world.vx[i] = <span class="nm">1.5f32</span>
    }
    <span class="kw">let</span> total = step_particles(<span class="kw">mut</span> world.x, world.vx, <span class="nm">0.016f32</span>)
    println(<span class="st">"total={total}"</span>)
}`,
      foot: 'examples/systems/world_sim.pran · 64B-aligned SoA · noalias + 0 bounds checks',
    },
  };
  const heroPre = document.getElementById('hero-code-pre');
  const heroFoot = document.getElementById('hero-code-foot');
  document.querySelectorAll('[data-hero-tab]').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('[data-hero-tab]').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      const d = HERO_CODE[btn.dataset.heroTab];
      heroPre.innerHTML = d.html;
      heroFoot.textContent = d.foot;
    });
  });

  // ── 3. Benchmarks Explorer (Exact 10-Language Xeon Platinum 8481C Dossier) ──
  const BENCHMARKS = {
    soa: {
      unit: 'ms/pass',
      note: '<strong>10M-Particle SoA Physics (152.6 MiB, 3 warmup + 10 timed, AVX-512 Xeon Platinum 8481C).</strong> Lower is better. Pran (nogc+fm) compiles in 81.6 ms to a 32.8 KB binary (vs Rust 4.4 MB / 400 ms).',
      rows: [
        { name: 'Java 25 LTS (warmed)', val: 14.73, meta: '197.9 MiB' },
        { name: 'C++20 (g++ -O3)', val: 14.74, meta: '152.8 MiB' },
        { name: 'Rust 1.100.1', val: 14.95, meta: '152.9 MiB · 4.4 MB' },
        { name: 'Pran (nogc+fm)', val: 16.51, meta: '152.6 MiB · 32.8 KB', pran: true },
        { name: 'C (gcc -O3)', val: 17.76, meta: '152.6 MiB · 15.7 KB' },
        { name: 'Zig 0.17.1', val: 24.58, meta: '152.9 MiB · 137 KB' },
        { name: 'Go 1.27.4', val: 28.53, meta: '155.1 MiB' },
        { name: 'LuaJIT 2.1', val: 46.73, meta: '153.3 MiB' },
        { name: 'Node.js V8', val: 57.03, meta: '169.3 MiB' },
        { name: 'Python NumPy', val: 206.28, meta: '354.9 MiB' },
      ],
    },
    dijkstra: {
      unit: 'ms',
      note: '<strong>500k-Node / 2M-Edge Dijkstra (chk=36546180). Lower is better.</strong> Honest footnote: Pran’s 64.88 MiB RSS vs 35.6 MiB in Rust/Zig/C reflects using i64 CSR arrays in the Pran fixture rather than i32/u32.',
      rows: [
        { name: 'Pran (nogc) ★ #1', val: 17.04, meta: '32.7 KB · 70 ms comp', pran: true },
        { name: 'Rust 1.100.1', val: 20.60, meta: '35.7 MiB · 4.4 MB' },
        { name: 'Zig 0.17.1', val: 23.60, meta: '35.6 MiB · 138 KB' },
        { name: 'C (gcc -O3)', val: 26.88, meta: '35.4 MiB' },
        { name: 'C++20 (g++ -O3)', val: 26.99, meta: '35.4 MiB' },
        { name: 'Go 1.27.4', val: 29.34, meta: '37.7 MiB' },
        { name: 'Node.js V8', val: 34.62, meta: '36.1 MiB' },
        { name: 'Java 28 EA', val: 35.80, meta: '111.1 MiB' },
        { name: 'Java 25 LTS', val: 36.37, meta: '107.9 MiB' },
        { name: 'LuaJIT 2.1', val: 59.81, meta: '42.8 MiB' },
        { name: 'Python heapq', val: 367.92, meta: '106.8 MiB' },
      ],
    },
    pool: {
      unit: 'ms',
      note: '<strong>500k Live 64B Objects + 5M Random-Slot Churn (chk=125000250000). Lower is better.</strong> Honest footnote: Pran’s built-in Pool is a safe generational arena compared here against standard heap allocation (Box/C malloc/Zig malloc), tracing GCs, and Zig’s unsafe manual free-list; a Rust slotmap/arena crate sits in the same safe-pool tier.',
      rows: [
        { name: 'Zig Unsafe Pool', val: 39.27, meta: 'p99.9 21.7 us (unsafe)' },
        { name: 'Pran Pool (safe)', val: 172.04, meta: 'p99.9 72.0 us · UAF/DF trap', pran: true },
        { name: 'C malloc/free', val: 226.00, meta: 'p99.9 93.4 us (unsafe)' },
        { name: 'Zig malloc/free', val: 245.46, meta: 'p99.9 70.4 us (unsafe)' },
        { name: 'Java 28 G1', val: 266.92, meta: 'p99.9 11,949 us · 294 MiB' },
        { name: 'Java 25 G1', val: 317.85, meta: 'p99.9 14,009 us · 323 MiB' },
        { name: 'Go GC', val: 336.14, meta: 'p99.9 4,466 us · 84 MiB' },
        { name: 'Rust Box<Obj>', val: 550.03, meta: 'p99.9 203.5 us · 42 MiB' },
        { name: 'Node.js V8', val: 979.78, meta: 'p99.9 20,101 us · 264 MiB' },
        { name: 'LuaJIT GC', val: 2717.48, meta: 'p99.9 44,023 us · 235 MiB' },
      ],
    },
    storm: {
      unit: 'ms steady',
      note: '<strong>5M-Op 3-Phase Adaptive JIT + Live 256B GC Storm (chk=124804036181). Lower is better.</strong> LightConeODE runs in 39.18 ms with live GC vs 38.27 ms under jit-nogc — GC storm overhead is just 0.91 ms (5.75 MiB RSS vs 75 MiB ZGC).',
      rows: [
        { name: 'Pran AOT (nogc)', val: 12.64, meta: 'static upper bound · 5.75 MiB', pran: true },
        { name: 'Go 1.27.4 Storm', val: 27.82, meta: '35.8 ms wall · 8.56 MiB' },
        { name: 'Java 25 ZGC', val: 33.60, meta: '228.3 ms wall · 75.0 MiB' },
        { name: 'Pran LightConeODE', val: 39.18, meta: '43.6 ms wall · 5.75 MiB', pran: true },
        { name: 'Pran LindyCurve', val: 41.91, meta: '46.6 ms wall · p99 56.5 us', pran: true },
        { name: 'Java 25 G1', val: 46.86, meta: '198.8 ms wall · 60.5 MiB' },
        { name: 'Pran Algorithm1', val: 50.66, meta: '55.4 ms wall · 5.75 MiB', pran: true },
        { name: 'Node.js V8', val: 621.60, meta: '909 ms wall · 55.2 MiB' },
        { name: 'LuaJIT 2.1', val: 701.93, meta: '1,075 ms wall · 4.9 MiB' },
      ],
    },
    http: {
      unit: 'req/s',
      higherIsBetter: true,
      note: '<strong>32-Client Concurrent HTTP/1.1 KV Server (90% GET / 10% SET, 65,536 keys, 3-trial median, 0 errors). Higher is better.</strong> Honest footnote: Zig, Pran, and Rust std run minimal raw-TCP HTTP/1.1 handlers (apples-to-apples), while Go net/http and Java VThreads include full stdlib HTTP routing/parsing stacks.',
      rows: [
        { name: 'Zig 0.17.1 (32T)', val: 253734, meta: 'p99 219.6 us · 9.00 MiB' },
        { name: 'Pran JIT (jit-nogc)', val: 222074, meta: 'peak 239.4k · 4.53 MiB', pran: true },
        { name: 'Pran AOT (nogc)', val: 217174, meta: '1.09 MiB · 41.5 KB bin', pran: true },
        { name: 'Rust 1.100.1 std', val: 216070, meta: '1.24 MiB · 4.46 MB bin' },
        { name: 'Go net/http', val: 128988, meta: 'p99 7,201 us · 12.15 MiB' },
        { name: 'Java 28 VThreads', val: 36395, meta: '106.8 MiB' },
        { name: 'Java 25 VThreads', val: 25121, meta: '172.9 MiB' },
      ],
    },
  };

  function renderBench(key) {
    const data = BENCHMARKS[key];
    const maxVal = Math.max(...data.rows.map(r => r.val));
    const html = data.rows.map(r => {
      const pct = data.higherIsBetter
        ? Math.max(4, (r.val / maxVal) * 100)
        : Math.max(4, Math.min(100, (r.val / maxVal) * 100));
      const valStr = data.higherIsBetter ? r.val.toLocaleString('en-US') : r.val.toFixed(2);
      return `<div class="bar-row${r.pran ? ' is-pran' : ''}">
        <div class="bar-label">${r.name}</div>
        <div class="bar-track"><div class="bar-fill" style="width:${pct.toFixed(1)}%"></div></div>
        <div class="bar-meta">${valStr} ${data.unit}<small>${r.meta}</small></div>
      </div>`;
    }).join('') + `<div class="footnote">${data.note}</div>`;
    document.getElementById('bench-body').innerHTML = html;
  }
  renderBench('dijkstra');
  document.querySelectorAll('[data-bench-tab]').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('[data-bench-tab]').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      renderBench(btn.dataset.benchTab);
    });
  });

  // ── 4. Soundness Inspector (Exact real pran check diagnostics) ──
  const SOUNDNESS = {
    ok: {
      file: 'valid_checkfree.pran',
      code: `@checkfree\npfun scale_add(mut dst: Slice[f64], in src: Slice[f64], k: f64) {\n    if dst.len == src.len {\n        for i in 0..dst.len {\n            dst[i] = dst[i] + src[i] * k\n        }\n    }\n}\n\npfun(io) main() {\n    println("verified")\n}`,
      term: 'OK: 0 errors, 0 warnings\n  pfun scale_add: [no_gc, no_io, @checkfree verified, noalias]\n  PIR verifier: PRAN_PIR_V1 sound',
      json: '[]',
      ok: true,
    },
    e0103: {
      file: 'tests/negative/err_escape.pran',
      code: `pfun leaky() -> Bucket[f64] {\n    var b = Bucket[f64](16)\n    b\n}`,
      term: 'error[E0103]: bucket escape error in pfun \'leaky\': Bucket[T] or bucket-backed reference cannot escape defining pfun scope\n  --> tests/negative/err_escape.pran\n  fix: Copy scalar/POD values out via return/leftover[T], or allocate long-lived output in a Slab[T].',
      json: '[{"code":"E0103","severity":"error","message":"bucket escape error in pfun \'leaky\': Bucket[T] or bucket-backed reference cannot escape defining pfun scope","file":"tests/negative/err_escape.pran","fix":"Copy scalar/POD values out via return/leftover[T], or allocate long-lived output in a Slab[T]."}]',
    },
    e0104: {
      file: 'tests/negative/err_alias.pran',
      code: `@checkfree\npfun add_inplace(mut dst: Slice[f64], in src: Slice[f64]) { ... }\n\nfun main() {\n    var xs = Slab[f64](16)\n    add_inplace(mut xs, xs)\n}`,
      term: 'error[E0104]: Rule 4 aliasing error in \'main\': variable \'xs\' passed multiple times to pfun \'add_inplace\' with overlapping mut access\n  why: Rule 4 enforces disjoint mutability so pfun slices can lower to LLVM noalias safely.',
      json: '[{"code":"E0104","severity":"error","message":"Rule 4 aliasing error: variable \'xs\' passed multiple times to pfun \'add_inplace\' with overlapping mut access","why":"Rule 4 enforces disjoint mutability so pfun slices can lower to LLVM noalias safely."}]',
    },
    e0105: {
      file: 'tests/negative/err_budget.pran',
      code: `pfun(budget: 4.kb) too_big() -> f64 {\n    var scratch = Bucket[f64](1024)\n    scratch[0]\n}`,
      term: 'error[E0105]: static budget overrun in pfun \'too_big\': Bucket allocation requires 8192 bytes, exceeding declared budget of 4096 bytes',
      json: '[{"code":"E0105","severity":"error","message":"static budget overrun in pfun \'too_big\': Bucket allocation requires 8192 bytes, exceeding declared budget of 4096 bytes"}]',
    },
    e0108: {
      file: 'tests/negative/err_checkfree.pran',
      code: `@checkfree\npfun unsafe_read(in xs: Slice[f64], idx: i64) -> f64 {\n    xs[idx]\n}`,
      term: 'error[E0108]: @checkfree bounds proof error in \'unsafe_read\': index into \'xs\' is not statically proved in-bounds\n  why: @checkfree removes runtime bounds checks and requires a static proof that every index is in-bounds.',
      json: '[{"code":"E0108","severity":"error","message":"@checkfree bounds proof error: index into \'xs\' is not statically proved in-bounds","why":"@checkfree removes runtime bounds checks and requires a static proof that every index is in-bounds."}]',
    },
    e0110: {
      file: 'tests/negative/err_jvm_nonleaf.pran',
      code: `extern "JVM" "BadAlloc.jar" {\n    pfun BadAlloc.make(n: i32) -> i32\n}`,
      term: 'error[E0110]: JVM pure-leaf verification failed: illegal opcode 0xBB new (heap allocation forbidden)',
      json: '[{"code":"E0110","severity":"error","message":"JVM pure-leaf verification failed: illegal opcode 0xBB new (heap allocation forbidden)"}]',
    },
    e0111: {
      file: 'tests/negative/err_thread_uaf.pran',
      code: `let ch = pran_chan_new(16)\nlet tid = pran_thread_spawn_owned(worker, ch)\nlet _ = pran_chan_send(ch, 99)`,
      term: 'error[E0111]: cross-thread ownership violation: \'ch\' was moved to a spawned thread via pran_thread_spawn_owned and cannot be used in parent scope',
      json: '[{"code":"E0111","severity":"error","message":"cross-thread ownership violation: \'ch\' was moved to a spawned thread via pran_thread_spawn_owned and cannot be used in parent scope"}]',
    },
  };
  let curSound = 'e0104';
  let jsonMode = false;
  function renderSound() {
    const s = SOUNDNESS[curSound];
    document.getElementById('sound-file').textContent = s.file;
    document.getElementById('sound-code').textContent = s.code;
    const outEl = document.getElementById('sound-out');
    outEl.textContent = jsonMode ? s.json : s.term;
    outEl.className = s.ok ? 'term-ok' : 'term-err';
    document.getElementById('sound-mode-lbl').textContent = jsonMode ? 'pran check --json' : 'pran check';
  }
  renderSound();
  document.querySelectorAll('[data-sound-tab]').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('[data-sound-tab]').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      curSound = btn.dataset.soundTab;
      renderSound();
    });
  });
  document.getElementById('json-mode-chk').addEventListener('change', (e) => {
    jsonMode = e.target.checked;
    renderSound();
  });

  // ── 5. Multi-Target Tabs ──
  const TARGETS = {
    native: {
      cmd: 'pran build examples/basics/ergonomic_demo.pran --emit=pir -o app.pir && pran run app.pir',
      code: `// One verified PIR feeds LLVM AOT, nogc, shared --lib, and Cranelift JIT\npran build app.pran --bundle=nogc --release -o app   // ~32 KB binary\npran build app.pran --lib -o libpran_demo.so         // C-ABI .so + .h`,
      note: 'PRAN_PIR_V1 carries a 64-bit FNV-1a checksum and is independently verified for pfun purity (E0101 / E0106) before Cranelift compiles a single instruction.',
    },
    wasm: {
      cmd: 'pran build examples/targets/wasm_particles.pran --target=wasm -o web/particles.wasm',
      code: `@wasm\n@export_c\npub pfun step_particles(px: ptr, py: ptr, vx: ptr, vy: ptr, n: i32, dt: f32, ...) -> f32 {\n    // freestanding wasm32-unknown-unknown, zero libc imports -> 984 bytes\n}`,
      note: 'Both the 984 B particle micro-kernel and this page’s interactive site.wasm compile via --target=wasm with zero JS imports.',
    },
    gpu: {
      cmd: 'pran build examples/targets/gpu_saxpy.pran --target=gpu -o saxpy.ptx   # or --target=amdgpu',
      code: `@gpu\npfun saxpy_kernel(a: f32, in x: ptr, mut y: ptr, n: i32) {\n    let idx = gpu_bid_x() * gpu_bdim_x() + gpu_tid_x()\n    if idx < n {\n        mem_store_f32(y, idx, fma_f32(a, mem_load_f32(x, idx), mem_load_f32(y, idx)))\n    }\n}`,
      note: 'Emits verified NVPTX64 (.ptx) and AMDGPU GCN (.s) kernel modules only. E0109 rejects recursion, I/O, or Bucket[T]. Unified host launcher API is planned for v0.3.',
    },
    jvm: {
      cmd: 'pran build examples/targets/jvm_lift_demo.pran --bundle=nogc --release -o jvm_lift_demo',
      code: `extern "JVM" "FastMath.jar" {\n    pfun FastMath.gcd(a: i32, b: i32) -> i32\n    pfun FastMath.fib(n: i32) -> i32\n    pfun FastMath.fma3(a: f32, b: f32, c: f32) -> f32\n}`,
      note: 'Pure-leaf bytecode lifter (E0110 rejects 0xBB new, virtual dispatch, monitors, throws). Resulting native binary links 0 JVM and 0 JNI symbols.',
    },
  };
  function renderTarget(key) {
    const t = TARGETS[key];
    document.getElementById('target-body').innerHTML = `
      <div>
        <div class="target-cmd">$ ${t.cmd}</div>
        <p class="target-note">${t.note}</p>
      </div>
      <div class="pane"><div class="pane-head"><span>source</span></div><pre>${t.code.replace(/</g, '&lt;')}</pre></div>`;
  }
  renderTarget('native');
  document.querySelectorAll('[data-target-tab]').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('[data-target-tab]').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      renderTarget(btn.dataset.targetTab);
    });
  });

  // ── 6. Load Pran-WASM Engine (web/site.wasm) with Clean Fallback ──
  const statusChip = document.getElementById('wasm-status');
  let wasm = null;
  let wasmMem = null;

  // Fallback JS implementations matching web/site.pran exactly (used only if site.wasm isn't built locally yet)
  const jsFallback = (() => {
    const zipfCov = (s, phi) => {
      const p = Math.min(1, Math.max(0, phi));
      if (p <= 0) return 0; if (p >= 1) return 1;
      const eps = 0.005;
      if (Math.abs(s - 1) < 1e-3) return Math.log((p + eps) / eps) / Math.log((1 + eps) / eps);
      const e = 1 - s;
      return Math.min(1, Math.max(0, (Math.pow(p + eps, e) - Math.pow(eps, e)) / (Math.pow(1 + eps, e) - Math.pow(eps, e))));
    };
    const sphi = (s, s0, rho, k, phi) => {
      const p = Math.min(1, Math.max(0, phi));
      const c = zipfCov(s, p);
      return 1 / (c / s0 + (1 - c) + rho * p + k * p * p);
    };
    const bcrit = (s) => {
      if (Math.abs(s - 0.5) < 1e-4) return 1 + Math.SQRT2;
      const a = 1 / s; let lo = 1.05, hi = 12;
      for (let i = 0; i < 50; i++) {
        const m = 0.5 * (lo + hi);
        const r = (a - 1) * (m - 1) * (Math.pow(m, a) - 1) - a * m * (Math.pow(m, a - 1) - 1);
        if (r < 0) lo = m; else hi = m;
      }
      return 0.5 * (lo + hi);
    };
    const lnB = (eta) => {
      const ec = Math.min(0.999999, Math.max(0.250001, eta));
      const sq1 = Math.sqrt(1 - ec), sq4 = Math.sqrt(4 * ec - 1);
      return 0.5 * Math.log((2 + ec) / (ec * (1 - sq1))) + (1 / sq4) * (Math.atan((1 - ec) / sq4) - Math.atan((1 - 2 * sq1) / sq4));
    };
    const eta = (s, b) => {
      const bc = bcrit(s);
      if (b <= bc) return Math.abs(s - 0.5) < 1e-4 ? (4 * b) / ((b + 1) * (b + 1)) : Math.min(1, (1 / s) * b * (Math.pow(b, 1 / s - 1) - 1) / ((b - 1) * (Math.pow(b, 1 / s) - 1)));
      const target = Math.log(b * (bc / (1 + Math.SQRT2)));
      let lo = 0.25005, hi = 0.9995;
      for (let i = 0; i < 48; i++) { const m = 0.5 * (lo + hi); if (lnB(m) > target) lo = m; else hi = m; }
      return 0.5 * (lo + hi);
    };
    const tstop = (s, b) => { if (b <= bcrit(s)) return 0; const y1 = 1 / eta(s, b) - 0.5; return b / (1 + 1 / y1); };
    const optPhi = (s, s0, rho, k) => { let bp = 0, bv = sphi(s, s0, rho, k, 0); for (let i = 1; i <= 200; i++) { const p = i / 200, v = sphi(s, s0, rho, k, p); if (v > bv) { bv = v; bp = p; } } return bp; };
    return { sphi, optPhi, bcrit, eta, tstop, eager: (s, s0, rho, k) => sphi(s, s0, rho, k, 1) };
  })();

  function mathApi() {
    if (wasm && wasm.site_sphi_eval) {
      return {
        sphi: wasm.site_sphi_eval,
        eager: wasm.site_sphi_eager,
        optPhi: wasm.site_sphi_opt_phi,
        bcrit: wasm.site_bcrit,
        eta: wasm.site_lightcone_eta,
        tstop: wasm.site_lightcone_tstop,
      };
    }
    return jsFallback;
  }

  // ── 7. Particle Canvas (50k SoA powered by site.wasm) ──
  const pCanvas = document.getElementById('particle-canvas');
  const pCtx = pCanvas.getContext('2d');
  const fpsEl = document.getElementById('fps-readout');
  let pCount = 25000;
  let mouseX = 0.5, mouseY = 0.5, attracting = 0;
  let jsParticles = null;

  function resizeCanvas() {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const rect = pCanvas.getBoundingClientRect();
    pCanvas.width = Math.max(1, Math.floor(rect.width * dpr));
    pCanvas.height = Math.max(1, Math.floor(rect.height * dpr));
  }
  resizeCanvas();
  window.addEventListener('resize', resizeCanvas);

  pCanvas.addEventListener('pointermove', (e) => {
    const r = pCanvas.getBoundingClientRect();
    mouseX = (e.clientX - r.left) / r.width;
    mouseY = (e.clientY - r.top) / r.height;
  });
  pCanvas.addEventListener('pointerdown', () => { attracting = 1; });
  window.addEventListener('pointerup', () => { attracting = 0; });

  function initParticles(n) {
    pCount = n;
    if (wasm && wasm.site_particles_init) {
      wasm.site_particles_init(n, 421337);
    } else {
      const px = new Float32Array(n), py = new Float32Array(n), vx = new Float32Array(n), vy = new Float32Array(n);
      let s = 421337 | 0;
      const rnd = () => { s = (Math.imul(s, 1664525) + 1013904223) | 0; return ((s >>> 8) & 65535) / 65535; };
      for (let i = 0; i < n; i++) { px[i] = rnd(); py[i] = rnd(); vx[i] = (rnd() - 0.5) * 0.16; vy[i] = (rnd() - 0.5) * 0.16; }
      jsParticles = { px, py, vx, vy };
    }
  }
  document.querySelectorAll('[data-pcount]').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('[data-pcount]').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      initParticles(parseInt(btn.dataset.pcount, 10));
    });
  });

  let frameN = 0, lastFpsT = performance.now();
  function tickParticles(now) {
    const w = pCanvas.width, h = pCanvas.height;
    pCtx.fillStyle = 'rgba(7, 9, 12, 0.28)';
    pCtx.fillRect(0, 0, w, h);

    let pxArr, pyArr, vxArr;
    if (wasm && wasm.site_particles_step && wasmMem) {
      wasm.site_particles_step(pCount, 0.016, mouseX, mouseY, attracting);
      pxArr = new Float32Array(wasmMem.buffer, wasm.site_particles_x_ptr(), pCount);
      pyArr = new Float32Array(wasmMem.buffer, wasm.site_particles_y_ptr(), pCount);
      vxArr = new Float32Array(wasmMem.buffer, wasm.site_particles_vx_ptr(), pCount);
    } else if (jsParticles) {
      const { px, py, vx, vy } = jsParticles;
      const pull = attracting ? 0.48 : 0.14;
      const swirl = attracting ? 0.055 : 0.018;
      for (let i = 0; i < pCount; i++) {
        let x = px[i], y = py[i], uvx = vx[i], uvy = vy[i];
        const dx = mouseX - x, dy = mouseY - y, d2 = dx * dx + dy * dy + 0.018, inv = pull / d2;
        uvx = (uvx + (dx * inv - dy * swirl / d2) * 0.016) * 0.992;
        uvy = (uvy + (dy * inv + dx * swirl / d2) * 0.016) * 0.992;
        let nx = x + uvx * 0.016, ny = y + uvy * 0.016;
        if (nx < 0) { nx = 0; uvx = -uvx * 0.82; } else if (nx > 1) { nx = 1; uvx = -uvx * 0.82; }
        if (ny < 0) { ny = 0; uvy = -uvy * 0.82; } else if (ny > 1) { ny = 1; uvy = -uvy * 0.82; }
        px[i] = nx; py[i] = ny; vx[i] = uvx; vy[i] = uvy;
      }
      pxArr = px; pyArr = py; vxArr = vx;
    }

    if (pxArr) {
      pCtx.fillStyle = '#F59E0B';
      for (let i = 0; i < pCount; i++) {
        const sp = Math.abs(vxArr[i]);
        if (sp > 0.22) continue;
        pCtx.fillRect((pxArr[i] * w) | 0, (pyArr[i] * h) | 0, 2, 2);
      }
      pCtx.fillStyle = '#FDE68A';
      for (let i = 0; i < pCount; i++) {
        if (Math.abs(vxArr[i]) <= 0.22) continue;
        pCtx.fillRect((pxArr[i] * w) | 0, (pyArr[i] * h) | 0, 2, 2);
      }
    }

    frameN++;
    if (now - lastFpsT >= 500) {
      fpsEl.textContent = `${Math.round((frameN * 1000) / (now - lastFpsT))} FPS`;
      frameN = 0;
      lastFpsT = now;
    }
    requestAnimationFrame(tickParticles);
  }

  // ── 8. Adaptive Laws Lab Charts (Dual Canvas powered by site.wasm) ──
  const slS = document.getElementById('sl-s');
  const slB = document.getElementById('sl-b');
  const slS0 = document.getElementById('sl-s0');

  function drawLaws() {
    const api = mathApi();
    const s = parseFloat(slS.value);
    const b = parseFloat(slB.value);
    const s0 = parseFloat(slS0.value);
    const rho = 0.25, kCat = 0.65;
    document.getElementById('lbl-s').textContent = s.toFixed(2);
    document.getElementById('lbl-b').textContent = b.toFixed(1);
    document.getElementById('lbl-s0').textContent = `${s0.toFixed(0)}x`;

    // Left: Theorem 1.0 S(phi)
    const c1 = document.getElementById('chart-sphi');
    const ctx1 = c1.getContext('2d');
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    c1.width = Math.max(1, Math.floor(c1.clientWidth * dpr));
    c1.height = Math.max(1, Math.floor(260 * dpr));
    ctx1.scale(dpr, dpr);
    const W1 = c1.clientWidth, H1 = 260, pad = { l: 42, r: 16, t: 18, b: 30 };
    const pw1 = W1 - pad.l - pad.r, ph1 = H1 - pad.t - pad.b;
    const pts = [];
    let maxY = 1.6;
    for (let i = 0; i <= 100; i++) {
      const phi = i / 100, val = api.sphi(s, s0, rho, kCat, phi);
      pts.push([phi, val]);
      if (val > maxY) maxY = val;
    }
    maxY = Math.ceil(maxY * 1.12 * 2) / 2;
    const yTo = v => pad.t + ph1 - (v / maxY) * ph1;
    const xTo = p => pad.l + p * pw1;

    ctx1.clearRect(0, 0, W1, H1);
    // Retrograde zone (< 1.0x)
    const y1x = yTo(1.0);
    ctx1.fillStyle = 'rgba(239, 68, 68, 0.11)';
    ctx1.fillRect(pad.l, y1x, pw1, pad.t + ph1 - y1x);
    ctx1.strokeStyle = 'rgba(239, 68, 68, 0.5)';
    ctx1.setLineDash([4, 4]);
    ctx1.beginPath(); ctx1.moveTo(pad.l, y1x); ctx1.lineTo(pad.l + pw1, y1x); ctx1.stroke();
    ctx1.setLineDash([]);

    // Axes
    ctx1.strokeStyle = '#222833';
    ctx1.beginPath(); ctx1.moveTo(pad.l, pad.t); ctx1.lineTo(pad.l, pad.t + ph1); ctx1.lineTo(pad.l + pw1, pad.t + ph1); ctx1.stroke();
    ctx1.fillStyle = '#8B95A5'; ctx1.font = '11px monospace';
    ctx1.fillText('1.0x', 6, y1x + 4); ctx1.fillText(`${maxY.toFixed(1)}x`, 4, pad.t + 8);
    ctx1.fillText('φ=0', pad.l, H1 - 10); ctx1.fillText('φ=1 (PureEager)', W1 - 108, H1 - 10);

    // Curve
    ctx1.strokeStyle = '#F59E0B'; ctx1.lineWidth = 2.4;
    ctx1.beginPath();
    pts.forEach(([p, v], i) => { if (i === 0) ctx1.moveTo(xTo(p), yTo(v)); else ctx1.lineTo(xTo(p), yTo(v)); });
    ctx1.stroke(); ctx1.lineWidth = 1;

    const optP = api.optPhi(s, s0, rho, kCat);
    const optV = api.sphi(s, s0, rho, kCat, optP);
    const eagV = api.eager(s, s0, rho, kCat);
    ctx1.fillStyle = '#10B981';
    ctx1.beginPath(); ctx1.arc(xTo(optP), yTo(optV), 5, 0, Math.PI * 2); ctx1.fill();
    ctx1.fillStyle = '#EF4444';
    ctx1.beginPath(); ctx1.arc(xTo(1), yTo(eagV), 5, 0, Math.PI * 2); ctx1.fill();

    document.getElementById('m-opt').innerHTML = `Optimum φ* = <strong class="em">${(optP * 100).toFixed(1)}%</strong> (${optV.toFixed(2)}x)`;
    document.getElementById('m-eag').innerHTML = `PureEager (φ=1) = <strong class="${eagV < 1 ? 'co' : ''}">${eagV.toFixed(2)}x</strong>`;

    // Right: Theorem L1 Light Cone & Event-Horizon Freeze
    const c2 = document.getElementById('chart-cone');
    const ctx2 = c2.getContext('2d');
    c2.width = Math.max(1, Math.floor(c2.clientWidth * dpr));
    c2.height = Math.max(1, Math.floor(260 * dpr));
    ctx2.scale(dpr, dpr);
    const W2 = c2.clientWidth, H2 = 260, p2 = { l: 42, r: 16, t: 22, b: 32 };
    const pw2 = W2 - p2.l - p2.r, ph2 = H2 - p2.t - p2.b;
    const sc = Math.min(0.95, Math.max(0.2, s));
    const bcrit = api.bcrit(sc);
    const tstop = api.tstop(sc, b);
    const eta = api.eta(sc, b);

    ctx2.clearRect(0, 0, W2, H2);
    const barY = p2.t + 68, barH = 54;
    if (b <= bcrit) {
      ctx2.fillStyle = 'rgba(16, 185, 129, 0.22)';
      ctx2.fillRect(p2.l, barY, pw2, barH);
      ctx2.strokeStyle = '#10B981'; ctx2.strokeRect(p2.l, barY, pw2, barH);
      ctx2.fillStyle = '#ECEFF4'; ctx2.font = 'bold 12px monospace';
      ctx2.fillText('REGIME I · One-Shot (t_stop = 0)', p2.l + 14, barY + 32);
    } else {
      const splitX = p2.l + (tstop / b) * pw2;
      ctx2.fillStyle = 'rgba(245, 158, 11, 0.22)';
      ctx2.fillRect(p2.l, barY, splitX - p2.l, barH);
      ctx2.strokeStyle = '#F59E0B'; ctx2.strokeRect(p2.l, barY, splitX - p2.l, barH);
      ctx2.fillStyle = 'rgba(239, 68, 68, 0.16)';
      ctx2.fillRect(splitX, barY, p2.l + pw2 - splitX, barH);
      ctx2.strokeStyle = '#EF4444'; ctx2.strokeRect(splitX, barY, p2.l + pw2 - splitX, barH);

      ctx2.fillStyle = '#FDE68A'; ctx2.font = 'bold 11.5px monospace';
      ctx2.fillText('ODE Compile Zone', p2.l + 10, barY + 26);
      ctx2.fillText(`0..${tstop.toFixed(2)}`, p2.l + 10, barY + 42);
      ctx2.fillStyle = '#FCA5A5';
      ctx2.fillText('EVENT-HORIZON FREEZE', Math.min(splitX + 8, p2.l + pw2 - 148), barY + 26);
      ctx2.fillText('0 compiles allowed', Math.min(splitX + 8, p2.l + pw2 - 148), barY + 42);

      // Freeze marker
      ctx2.strokeStyle = '#10B981'; ctx2.lineWidth = 2.5;
      ctx2.beginPath(); ctx2.moveTo(splitX, barY - 16); ctx2.lineTo(splitX, barY + barH + 16); ctx2.stroke();
      ctx2.lineWidth = 1;
      ctx2.fillStyle = '#10B981'; ctx2.font = '11px monospace';
      ctx2.fillText(`t_stop=${tstop.toFixed(2)}`, Math.max(p2.l, splitX - 38), barY - 22);
    }

    // Horizon axis
    ctx2.strokeStyle = '#222833';
    ctx2.beginPath(); ctx2.moveTo(p2.l, barY + barH + 34); ctx2.lineTo(p2.l + pw2, barY + barH + 34); ctx2.stroke();
    ctx2.fillStyle = '#8B95A5'; ctx2.font = '11px monospace';
    ctx2.fillText('t = 0', p2.l, barY + barH + 52);
    ctx2.fillText(`B_crit = ${bcrit.toFixed(2)}`, p2.l + pw2 * 0.36, barY + barH + 52);
    ctx2.fillText(`B = ${b.toFixed(1)}`, p2.l + pw2 - 48, barY + barH + 52);

    document.getElementById('m-bcrit').innerHTML = `B_crit = <strong>${bcrit.toFixed(3)}</strong>`;
    document.getElementById('m-tstop').innerHTML = `t_stop = <strong class="em">${tstop.toFixed(3)}</strong>`;
    document.getElementById('m-eta').innerHTML = `η* = <strong>${eta.toFixed(3)}</strong>`;
  }
  [slS, slB, slS0].forEach(el => el.addEventListener('input', drawLaws));
  window.addEventListener('resize', drawLaws);

  // Load site.wasm
  async function bootWasm() {
    try {
      const resp = await fetch('site.wasm');
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      const bytes = await resp.arrayBuffer();
      const { instance } = await WebAssembly.instantiate(bytes, {});
      wasm = instance.exports;
      wasmMem = wasm.memory;
      if (wasmMem && wasmMem.buffer.byteLength < 1048576) {
        const need = Math.ceil((1048576 - wasmMem.buffer.byteLength) / 65536);
        wasmMem.grow(need);
      }
      statusChip.textContent = `ENGINE: site.wasm (${(bytes.byteLength / 1024).toFixed(1)} KB · 0 JS imports)`;
      statusChip.classList.remove('warn');
      initParticles(pCount);
      drawLaws();
    } catch (_) {
      statusChip.textContent = 'PREVIEW FALLBACK (run pages.yml / llvm+wasm-ld to emit web/site.wasm)';
      statusChip.classList.add('warn');
      initParticles(pCount);
      drawLaws();
    }
    requestAnimationFrame(tickParticles);
  }
  bootWasm();
})();
