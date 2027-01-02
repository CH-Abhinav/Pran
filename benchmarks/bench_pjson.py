#!/usr/bin/env python3
"""Fair benchmark comparing zero-GC Pran `pjson` against Python 3 (and `jq` if installed)."""
import json
import os
import resource
import shutil
import subprocess
import sys
import time

DATA_PATH = "/tmp/pjson_500k.jsonl"
BIN_PATH = "/tmp/pjson"
ROWS = 500_000


def generate_dataset():
    if os.path.exists(DATA_PATH) and os.path.getsize(DATA_PATH) > 10_000_000:
        return
    print(f"Generating {ROWS:,} JSONL rows at {DATA_PATH}...")
    lines = []
    for i in range(ROWS):
        side = i & 1
        price = 1000 + (i % 500)
        qty = 1 + (i % 25)
        lines.append(f'{{"id":{i},"side":{side},"price":{price},"qty":{qty}}}\n')
    with open(DATA_PATH, "w", encoding="utf-8") as f:
        f.writelines(lines)


def run_with_rss(cmd):
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, capture_output=True, text=True, check=True)
    dt = time.perf_counter() - t0
    return dt, proc.stdout.strip()


def measure_self_python(path):
    t0 = time.perf_counter()
    matched = 0
    notional = 0
    with open(path, "rb") as f:
        for line in f:
            obj = json.loads(line)
            if obj["side"] == 1:
                matched += 1
                notional += obj["price"] * obj["qty"]
    dt = time.perf_counter() - t0
    rss_kb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return dt, matched, notional, rss_kb


def main():
    generate_dataset()
    size_bytes = os.path.getsize(DATA_PATH)
    size_mb = size_bytes / (1024 * 1024)
    print(f"Dataset: {ROWS:,} rows, {size_mb:.2f} MB ({size_bytes:,} bytes)")

    # Build pjson if missing
    if not os.path.exists(BIN_PATH):
        subprocess.run(
            ["./target/release/pran", "build", "examples/systems/pjson.pran", "--bundle=nogc", "--release", "-o", BIN_PATH],
            check=True,
        )
    bin_size = os.path.getsize(BIN_PATH)
    nm_out = subprocess.run(["nm", BIN_PATH], capture_output=True, text=True)
    gc_syms = [ln for ln in nm_out.stdout.splitlines() if "pran_gc_" in ln]
    print(f"pjson binary size: {bin_size:,} bytes ({bin_size/1024:.1f} KB), GC symbols: {len(gc_syms)}")

    # Benchmark Pran pjson via /usr/bin/time if available for exact child RSS
    time_bin = shutil.which("/usr/bin/time")
    if time_bin:
        t0 = time.perf_counter()
        proc = subprocess.run(
            [time_bin, "-f", "RSS_KB=%M", BIN_PATH, DATA_PATH],
            capture_output=True,
            text=True,
            check=True,
        )
        p_dt = time.perf_counter() - t0
        p_out = proc.stdout.strip()
        p_rss = int(proc.stderr.strip().split("RSS_KB=")[-1]) if "RSS_KB=" in proc.stderr else -1
    else:
        p_dt, p_out = run_with_rss([BIN_PATH, DATA_PATH])
        p_rss = -1

    # Extract Pran totals
    parts = dict(tok.split("=", 1) for tok in p_out.split() if "=" in tok)
    p_matched = int(parts["matched"])
    p_notional = int(parts["notional"])
    scan_ms = int(parts["ms"])
    scan_mbs = size_mb / max(scan_ms / 1000.0, 1e-6)
    e2e_mbs = size_mb / max(p_dt, 1e-6)
    print(
        f"Pran pjson   : matched={p_matched} notional={p_notional} "
        f"scan_ms={scan_ms} ({scan_mbs:.1f} MB/s) e2e_ms={p_dt*1000:.1f} ({e2e_mbs:.1f} MB/s) peak_rss_kb={p_rss}"
    )

    # Benchmark Python 3
    py_dt, py_matched, py_notional, py_rss = measure_self_python(DATA_PATH)
    assert py_matched == p_matched, f"matched mismatch: {py_matched} vs {p_matched}"
    assert py_notional == p_notional, f"notional mismatch: {py_notional} vs {p_notional}"
    print(
        f"Python 3 json: matched={py_matched} notional={py_notional} "
        f"e2e_ms={py_dt*1000:.1f} ({size_mb/py_dt:.1f} MB/s) peak_rss_kb={py_rss} "
        f"speedup_vs_py={py_dt/p_dt:.1f}x"
    )

    # Benchmark streaming jq (constant-memory reduce, NO slurp `-s`)
    jq_bin = shutil.which("jq")
    if jq_bin:
        jq_filter = (
            "reduce inputs as $r ({matched:0, notional:0}; "
            "if $r.side == 1 then {matched:(.matched+1), notional:(.notional + ($r.price * $r.qty))} else . end)"
        )
        jq_dt, jq_out = run_with_rss([jq_bin, "-n", jq_filter, DATA_PATH])
        jq_obj = json.loads(jq_out)
        assert jq_obj["matched"] == p_matched and jq_obj["notional"] == p_notional
        print(
            f"jq streaming : matched={jq_obj['matched']} notional={jq_obj['notional']} "
            f"e2e_ms={jq_dt*1000:.1f} ({size_mb/jq_dt:.1f} MB/s) speedup_vs_jq={jq_dt/p_dt:.1f}x"
        )
    else:
        print("jq           : not installed (skipped)")

    print(
        "NOTE (fairness): pjson is a zero-copy schema-specialized byte scanner for "
        "{\"side\",\"price\",\"qty\"} integer JSONL; jq (streaming) and Python json are "
        "general-purpose RFC 8259 parsers handling arbitrary Unicode escapes and dynamic objects."
    )
    print("PARITY OK: exact matched & notional totals verified!")


if __name__ == "__main__":
    main()
