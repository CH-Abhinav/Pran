#!/usr/bin/env bash
set -euo pipefail

echo "=== Sizes ==="
ls -lh /tmp/wasm_and_lib.wasm /tmp/libpran_demo.so /tmp/libpran_demo.h /tmp/gpu_saxpy.ptx /tmp/gpu_saxpy.s /tmp/jvm_lift_demo /tmp/nogc_cli

echo "=== C Header (/tmp/libpran_demo.h) ==="
cat /tmp/libpran_demo.h

echo "=== Zero GC/JNI/JVM symbol check: nogc_cli ==="
if nm /tmp/nogc_cli | grep -E "pran_gc_alloc|pran_gc_collect|JNI|jvm"; then
  echo "WARNING: found unexpected GC/JVM symbols!"
else
  echo "OK: 0 GC/JNI/JVM symbols in nogc_cli"
fi

echo "=== Zero GC/JNI/JVM symbol check: jvm_lift_demo ==="
if nm /tmp/jvm_lift_demo | grep -E "pran_gc_alloc|pran_gc_collect|JNI|jvm"; then
  echo "WARNING: found unexpected GC/JVM symbols!"
else
  echo "OK: 0 GC/JNI/JVM symbols in jvm_lift_demo"
fi

echo "=== NVPTX64 PTX (/tmp/gpu_saxpy.ptx) ==="
grep -E "entry|fma" /tmp/gpu_saxpy.ptx | head -n 10
grep -q "fma" /tmp/gpu_saxpy.ptx

echo "=== AMDGPU GCN (/tmp/gpu_saxpy.s) ==="
grep -E "amdhsa_kernel|v_fmac|v_fma" /tmp/gpu_saxpy.s | head -n 10
grep -qE "v_fmac|v_fma" /tmp/gpu_saxpy.s
