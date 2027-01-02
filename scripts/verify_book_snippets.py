#!/usr/bin/env python3
"""Extracts every fenced ```pran block from book/src/*.md and README.md
and verifies it with the real `pran check` binary.

Tags supported:
  ```pran                  -> must pass `pran check` with exit code 0
  ```pran,ignore           -> skipped (partial syntax fragment or external JAR/header)
  ```pran,compile_fail:E01xx -> must fail `pran check` with E01xx in output
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FENCE_RE = re.compile(r"```(pran[^\n]*)\r?\n(.*?)```", re.DOTALL)


def find_pran_bin() -> str:
    env_bin = os.environ.get("PRAN_BIN")
    if env_bin and Path(env_bin).is_file():
        return env_bin
    candidates = (
        (ROOT / "target" / "release" / "pran.exe", ROOT / "target" / "debug" / "pran.exe")
        if os.name == "nt"
        else (ROOT / "target" / "release" / "pran", ROOT / "target" / "debug" / "pran")
    )
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    found = shutil.which("pran")
    if found:
        return found
    raise SystemExit("ERROR: could not find compiled `pran` binary. Run `cargo build --release --bins` first.")


def collect_docs() -> list[Path]:
    docs = sorted((ROOT / "book" / "src").glob("*.md"))
    readme = ROOT / "README.md"
    if readme.is_file():
        docs.append(readme)
    return docs


def main() -> None:
    pran = find_pran_bin()
    passed = 0
    skipped = 0
    failures: list[str] = []

    with tempfile.TemporaryDirectory(prefix="pran_book_check_") as td:
        tmp_dir = Path(td)
        for doc in collect_docs():
            rel = doc.relative_to(ROOT)
            text = doc.read_text(encoding="utf-8")
            for idx, m in enumerate(FENCE_RE.finditer(text), start=1):
                tag = m.group(1).strip()
                code = m.group(2)
                if "ignore" in tag:
                    skipped += 1
                    continue

                line_no = text[:m.start()].count("\n") + 1
                snip_path = tmp_dir / f"{doc.stem}_{idx}.pran"
                snip_path.write_text(code, encoding="utf-8")

                cmd = [pran, "check", str(snip_path)]
                if "nogc" in tag:
                    cmd.append("--bundle=nogc")
                proc = subprocess.run(cmd, capture_output=True, text=True)
                combined = (proc.stdout + "\n" + proc.stderr).strip()

                if "compile_fail" in tag:
                    exp_match = re.search(r"E01\d\d", tag)
                    expected_code = exp_match.group(0) if exp_match else None
                    if proc.returncode == 0:
                        failures.append(f"{rel}:{line_no} [{tag}] unexpectedly PASSED `pran check`")
                    elif expected_code and expected_code not in combined:
                        failures.append(
                            f"{rel}:{line_no} [{tag}] failed, but expected {expected_code}, got:\n{combined}"
                        )
                    else:
                        passed += 1
                else:
                    if proc.returncode != 0:
                        failures.append(
                            f"{rel}:{line_no} [{tag}] FAILED `pran check`:\n{combined}"
                        )
                    else:
                        passed += 1

    print(f"verify_book_snippets: passed={passed} skipped={skipped} failed={len(failures)}")
    if failures:
        print("\n".join(failures), file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
