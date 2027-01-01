# Good First Issues (Pran v0.1)

Twelve well-scoped, high-impact tasks for new contributors:

1. **Add `slice.reverse()` helper to core/LLVM codegen** — Emit an in-place swap loop in `src/codegen_llvm.rs` for `Slice[T]` and add a unit test.
2. **Windows native LLVM/Clang AOT driver** — Auto-detect `clang`/`lld-link` and `.exe` output paths in `src/lib.rs` so `pran build` and `pran run` work natively on Windows without WSL2.
3. **Hover type info in `pran lsp`** — Implement `textDocument/hover` in `src/lsp.rs` returning inferred types/signatures for identifiers and `pfun` functions.
4. **Directory walk for `pran fmt --check <dir>`** — Recursively format/check all `*.pran` files when a directory path is passed to `pran fmt`.
5. **Emit DWARF debug info (`-g` flag)** — Add `-g` / `--debug` CLI flag in `src/lib.rs` emitting `!DICompileUnit` / `!DILocation` metadata in `src/codegen_llvm.rs`.
6. **Add `go-to-definition` in `pran lsp`** — Track top-level `FnDecl`/`StructDecl` spans and serve `textDocument/definition` requests.
7. **Support `const for field in T.fields` struct reflection** — Extend `src/mono.rs` to unroll over struct field names and types at compile time.
8. **Add `pran doc <file.pran>` generator** — Extract `///` doc comments and `pfun` signatures into Markdown.
9. **Add `pfun` purity badge comments in LLVM IR** — Annotate emitted `.ll` functions with `; pfun(budget: ...)` and `; @checkfree verified` comments for easier auditing.
10. **Extend `pjson` to handle escaped strings and floating-point `price`** — Keep zero-GC `--bundle=nogc` execution while adding optional float/decimal support in `examples/pjson.pran`.
11. **Add `pran check --watch`** — Poll or watch modified `.pran` files and re-run diagnostics on save.
12. **Add syntax highlighting tests & README screenshot for `editors/vscode`** — Package `.vsix` cleanly and add grammar snapshot fixtures.
