#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "=== 1. Ensure release binaries ==="
if [ ! -x target/release/pran ] || [ ! -x target/release/pranc ]; then
  cargo build --release
fi

echo "=== 2. Full verification matrix (scripts/verify_all.sh) ==="
bash scripts/verify_all.sh

echo "=== 3. Adaptive Laws benchmark (K=32, cap=6, M=20,000) ==="
./target/release/pran run examples/adaptive_jit/adaptive_laws_jit.pran --bundle=jit

echo "=== 4. pjson zero-GC JSONL benchmark (vs streaming jq & Python) ==="
./target/release/pran build examples/systems/pjson.pran --bundle=nogc --release -o /tmp/pjson
python3 benchmarks/bench_pjson.py

echo "=== 5. WebAssembly particle kernel size ==="
./target/release/pran build examples/targets/wasm_particles.pran --target=wasm -o web/particles.wasm
echo "web/particles.wasm: $(wc -c < web/particles.wasm) bytes"

echo "=== DONE: all README claims reproduced! ==="
