#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
PRAN="${PRAN_BIN:-$ROOT/target/release/pran}"
TDIR="$ROOT/tests/torture20"

if [ ! -x "$PRAN" ]; then
  echo "Building pran..."
  cargo build --release
fi

PASS=0
FAIL=0

run_parity() {
  local id="$1"
  local expected="$2"
  local file="$TDIR/$id.pran"
  local aot_bin="/tmp/torture_${id}"
  rm -f "$aot_bin"

  local aot_out jit_out
  if ! "$PRAN" build "$file" --release -o "$aot_bin" >/dev/null 2>&1; then
    echo "FAIL [$id] AOT build failed"
    FAIL=$((FAIL + 1))
    return
  fi
  aot_out="$("$aot_bin" 2>&1 | tr -d '\r')"
  jit_out="$("$PRAN" run "$file" --bundle=jit 2>&1 | tr -d '\r')"

  if [ "$aot_out" = "$expected" ] && [ "$jit_out" = "$expected" ]; then
    echo "PASS [$id] parity: $expected"
    PASS=$((PASS + 1))
  else
    echo "FAIL [$id] expected='$expected' aot='$aot_out' jit='$jit_out'"
    FAIL=$((FAIL + 1))
  fi
}

run_jit_only() {
  local id="$1"
  local expected="$2"
  local file="$TDIR/$id.pran"
  local jit_out
  jit_out="$("$PRAN" run "$file" --bundle=jit 2>&1 | tr -d '\r')"
  if [ "$jit_out" = "$expected" ]; then
    echo "PASS [$id] jit-only: $expected"
    PASS=$((PASS + 1))
  else
    echo "FAIL [$id] expected='$expected' jit='$jit_out'"
    FAIL=$((FAIL + 1))
  fi
}

run_soundness() {
  local id="$1"
  local pat="$2"
  shift 2
  local file="$TDIR/$id.pran"
  local out
  if out="$("$PRAN" check "$file" "$@" 2>&1)"; then
    echo "FAIL [$id] unexpectedly passed check!"
    FAIL=$((FAIL + 1))
  elif echo "$out" | grep -q "$pat"; then
    echo "PASS [$id] rejected ($pat)"
    PASS=$((PASS + 1))
  else
    echo "FAIL [$id] wrong error (expected $pat): $out"
    FAIL=$((FAIL + 1))
  fi
}

run_leak() {
  local id="$1"
  local mode="$2"
  local expected="$3"
  local file="$TDIR/$id.pran"
  local out
  if [ "$mode" = "jit" ]; then
    out="$("$PRAN" run "$file" --bundle=jit 2>&1 | tr -d '\r')"
  else
    local bin="/tmp/torture_${id}"
    rm -f "$bin"
    if ! "$PRAN" build "$file" --bundle=nogc --release -o "$bin" >/dev/null 2>&1; then
      echo "FAIL [$id] AOT build failed"
      FAIL=$((FAIL + 1))
      return
    fi
    out="$("$bin" 2>&1 | tr -d '\r')"
  fi
  if [ "$out" = "$expected" ]; then
    echo "PASS [$id] leak-stress: $expected"
    PASS=$((PASS + 1))
  else
    echo "FAIL [$id] expected='$expected' got='$out'"
    FAIL=$((FAIL + 1))
  fi
}

echo "=== Pran v0.2 Torture20 Suite (AOT-vs-JIT Parity, Soundness, Zero-Leak) ==="

run_parity T01 "ans=676511"
run_parity T02 "ans=1544"
run_parity T03 "ans=12503"
run_parity T04 "ans=1101"
run_parity T05 "ans=109"
run_parity T06 "ans=23016"
run_parity T07 "ans=162"
run_parity T08 "ans=1001159"
run_parity T09 "v1=4242 f1=0 uaf=-1 df=-1 stale=-1 v2=777"
run_jit_only T10 "ok=1 bad=0 v=31"

run_soundness T11 "E0101"
run_soundness T12 "E0101"
run_soundness T13 "E0106"
run_soundness T14 "E0107" --bundle=nogc
run_soundness T15 "E0104"
run_soundness T16 "E0111"

run_leak T17 aot "acc=124999750000"
run_leak T18 aot "acc=19999900000 live=0"
run_leak T19 jit "sum=13005000 ev=1998"

run_parity T20 "ans=189"

echo "=== TORTURE20 SUMMARY: PASS=$PASS FAIL=$FAIL ==="
[ "$FAIL" -eq 0 ]
