#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PRANC="$ROOT/target/release/pranc"

if [ ! -x "$PRANC" ]; then
  echo "Building pranc..."
  cargo build --release
fi

echo "=== 1. Build FastMath.jar fixture ==="
javac examples/targets/FastMath.java
jar cf examples/targets/FastMath.jar -C examples/targets FastMath.class

PASS=0
FAIL=0

run_pos() {
  local label="$1"; shift
  echo "--- [POS] $label ---"
  if "$@"; then
    PASS=$((PASS + 1))
  else
    echo "FAIL: $label"
    FAIL=$((FAIL + 1))
  fi
}

run_neg() {
  local file="$1"
  local pat="$2"
  echo "--- [NEG] $file ---"
  local out
  if out="$("$PRANC" check "$file" 2>&1)"; then
    echo "FAIL: $file unexpectedly succeeded!"
    FAIL=$((FAIL + 1))
  elif echo "$out" | grep -qi "$pat"; then
    echo "PASS (rejected as expected): $out"
    PASS=$((PASS + 1))
  else
    echo "FAIL: $file rejected with unexpected error: $out"
    FAIL=$((FAIL + 1))
  fi
}

echo "=== 2. Positive Examples & Multi-Target Builds ==="
run_pos "point_demo" "$PRANC" run examples/basics/point_demo.pran
run_pos "world_sim (--dev lie detector)" "$PRANC" run examples/systems/world_sim.pran --dev --link examples/systems/sim_aux.c
run_pos "nogc_cli (--bundle=nogc)" "$PRANC" run examples/basics/nogc_cli.pran --bundle=nogc --release
run_pos "generics_enum_constfor" "$PRANC" run examples/basics/generics_enum_constfor.pran
run_pos "gc_and_result" "$PRANC" run examples/basics/gc_and_result.pran
run_pos "bucket_checkpoint_replay (--dev)" "$PRANC" run examples/systems/bucket_checkpoint_replay.pran --bundle=nogc --dev
run_pos "wasm target" "$PRANC" build examples/targets/wasm_and_lib.pran --target=wasm -o /tmp/wasm_and_lib.wasm
run_pos "shared lib + C header (--lib)" "$PRANC" build examples/targets/wasm_and_lib.pran --lib -o /tmp/libpran_demo.so
run_pos "gpu NVPTX64 PTX" "$PRANC" build examples/targets/gpu_saxpy.pran --target=gpu -o /tmp/gpu_saxpy.ptx
run_pos "amdgpu GCN" "$PRANC" build examples/targets/gpu_saxpy.pran --target=amdgpu -o /tmp/gpu_saxpy.s
run_pos "jvm_lift_demo (--bundle=nogc)" "$PRANC" run examples/targets/jvm_lift_demo.pran --bundle=nogc --release
run_pos "pran_disruptor" "$PRANC" run examples/systems/pran_disruptor.pran
run_pos "pran_disruptor_storm" "$PRANC" run examples/systems/pran_disruptor_storm.pran
run_pos "pran_bigcache" "$PRANC" run examples/systems/pran_bigcache.pran
run_pos "pran_bigcache_storm" "$PRANC" run examples/systems/pran_bigcache_storm.pran
run_pos "pran_json" "$PRANC" run examples/systems/pran_json.pran
run_pos "pran_json_storm" "$PRANC" run examples/systems/pran_json_storm.pran
run_pos "deque_pool_demo" "$PRANC" run examples/systems/deque_pool_demo.pran
run_pos "safe_channel_demo" "$PRANC" run examples/systems/safe_channel_demo.pran
run_pos "pingpong_filter" "$PRANC" run examples/basics/pingpong_filter.pran
run_pos "mega_pgo_jit (--bundle=jit)" "$PRANC" run examples/adaptive_jit/mega_pgo_jit.pran --bundle=jit
run_pos "pran_exchange (--bundle=jit)" "$PRANC" run examples/adaptive_jit/pran_exchange.pran --bundle=jit
run_pos "adaptive_laws_jit (--bundle=jit)" "$PRANC" run examples/adaptive_jit/adaptive_laws_jit.pran --bundle=jit
run_pos "stdlib_tour (--bundle=nogc)" "$PRANC" run examples/systems/stdlib_tour.pran --bundle=nogc --release
run_pos "stdlib_tour (--bundle=jit-nogc)" "$PRANC" run examples/systems/stdlib_tour.pran --bundle=jit-nogc
run_pos "ergonomic_demo (--bundle=nogc)" "$PRANC" run examples/basics/ergonomic_demo.pran --bundle=nogc --release
run_pos "ergonomic_demo (--bundle=jit-nogc)" "$PRANC" run examples/basics/ergonomic_demo.pran --bundle=jit-nogc
run_pos "PIR emit + run (point_demo.pir)" bash -c "'$PRANC' build examples/basics/point_demo.pran --emit=pir -o /tmp/point_demo.pir && '$PRANC' run /tmp/point_demo.pir"
run_pos "multi_file (--bundle=nogc)" "$PRANC" run tests/multi_file/main.pran --bundle=nogc --release
run_pos "multi_file (--bundle=jit-nogc)" "$PRANC" run tests/multi_file/main.pran --bundle=jit-nogc

echo "=== 3. Pran-Only Compute Benchmarks ==="
run_pos "bench world_sim" "$PRANC" run benchmarks/world_sim.pran --bundle=nogc --release
run_pos "bench matmul_512" "$PRANC" run benchmarks/matmul_512.pran --bundle=nogc --release
run_pos "bench dijkstra_200k" "$PRANC" run benchmarks/dijkstra_200k.pran --bundle=nogc --release

echo "=== 4. Negative Compile-Time Tests ==="
run_neg tests/negative/err_alias.pran "aliasing"
run_neg tests/negative/err_budget.pran "budget"
run_neg tests/negative/err_checkfree.pran "checkfree"
run_neg tests/negative/err_escape.pran "bucket escape"
run_neg tests/negative/err_gpu_illegal.pran "@gpu"
run_neg tests/negative/err_jvm_nonleaf.pran "0xBB new"
run_neg tests/negative/err_match_arity.pran "arity"
run_neg tests/negative/err_match_nonexhaustive.pran "non-exhaustive"
run_neg tests/negative/err_pub_read.pran "pub(read)"
run_neg tests/negative/err_try_exit.pran "try operator"
run_neg tests/negative/err_thread_uaf.pran "cross-thread ownership violation"

echo "=== 5. @replay Runtime Crash Test ==="
rm -f /tmp/pran_checked_step.replay
set +e
"$PRANC" run tests/runtime/test_replay_crash.pran
RC=$?
set -e
if [ "$RC" -eq 2 ] && [ -f /tmp/pran_checked_step.replay ] && head -n 1 /tmp/pran_checked_step.replay | grep -q "PRAN_REPLAY_V1"; then
  echo "PASS: test_replay_crash exited 2 and wrote PRAN_REPLAY_V1"
  PASS=$((PASS + 1))
else
  echo "FAIL: test_replay_crash rc=$RC"
  FAIL=$((FAIL + 1))
fi

echo "=== 6. Runtime Bounds-Check Panic Test ==="
cat > /tmp/pran_oob_test.pran << 'EOF'
fun main() {
    var xs = Slab[i64](8)
    let _v = xs[12]
}
EOF
set +e
"$PRANC" run /tmp/pran_oob_test.pran
OOB_RC=$?
set -e
if [ "$OOB_RC" -eq 4 ]; then
  echo "PASS: OOB index trapped deterministically with exit 4"
  PASS=$((PASS + 1))
else
  echo "FAIL: OOB index rc=$OOB_RC (expected 4)"
  FAIL=$((FAIL + 1))
fi

echo "=== 7. Rust Compiler Unit Tests (cargo test) ==="
CARGO_BIN="$(command -v cargo || echo "$HOME/.cargo/bin/cargo")"
if "$CARGO_BIN" test --release; then
  PASS=$((PASS + 1))
else
  echo "FAIL: cargo test"
  FAIL=$((FAIL + 1))
fi

echo "=== SUMMARY: PASS=$PASS FAIL=$FAIL ==="
[ "$FAIL" -eq 0 ]
