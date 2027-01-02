# 4. Options, Results & Errors

Pran has **no `null` reference** and **no exceptions**. Recoverable absence and failure are ordinary tagged values checked exhaustively by the compiler.

## `Option[T]` (`T?`)

Use `T?` (shorthand for `Option[T]`) when a value may be absent:

- Constructors: `Some(val)` and `None`
- Unwrap via `match` or propagate early via postfix `?`.

```pran
pfun safe_div(a: i64, b: i64) -> i64? {
    if b == 0 {
        return None
    }
    Some(a / b)
}

pfun double_div(a: i64, b: i64) -> i64? {
    let q = safe_div(a, b)?
    Some(q * 2)
}

pfun(io) main() {
    let ok_val = double_div(20, 4)
    let bad_val = double_div(20, 0)
    match ok_val {
        Some(v) => println("ok={v}"),
        None => println("ok=none"),
    }
    match bad_val {
        Some(v) => println("bad={v}"),
        None => println("bad=none"),
    }
}
```

Output:

```text
ok=10
bad=none
```

## `Result[T, E]` (`T ! E`)

Use `T ! E` (shorthand for `Result[T, E]`) when failure carries an error code or value:

- Constructors: `Ok(val)` and `Err(err)`
- Unwrap via `match` or propagate early via postfix `?`.

```pran
pfun parse_positive(n: i64) -> i64 ! i64 {
    if n <= 0 {
        return Err(-1)
    }
    Ok(n)
}

pfun add_positives(a: i64, b: i64) -> i64 ! i64 {
    let x = parse_positive(a)?
    let y = parse_positive(b)?
    Ok(x + y)
}

pfun(io) main() {
    let r = add_positives(10, 32)
    match r {
        Ok(v) => println("sum={v}"),
        Err(e) => println("err={e}"),
    }
}
```

Output:

```text
sum=42
```

## Exhaustiveness & Postfix `?` Rules (`E0112`)

The semantic checker enforces two guarantees:

1. **Exhaustive `match`:** Covering `Some` without `None`, or `Ok` without `Err`, is rejected with **`E0112`**.
2. **Return-type compatibility for `?`:** Using postfix `?` inside a function returning a plain scalar (like `i64` or `void`) instead of `Option[T]` or `Result[T, E]` is rejected with **`E0112`**.

### Try Breaking It: Postfix `?` in a Non-`Option`/`Result` Function

```pran,compile_fail:E0112
pfun maybe_num() -> i64? {
    Some(7)
}

pfun bad() -> i64 {
    let x = maybe_num()?
    x
}

pfun(io) main() {
    let _ = bad()
}
```

Compiler error: **`E0112: try operator '?' return-type mismatch in 'bad': enclosing function returns I64, expected Option[T] or Result[T, E]`**.

## Unrecoverable Traps & Crash Replay

For invariant bugs (out-of-bounds indexing in non-`@checkfree` code, stale generational `Pool` handles, or `@replay` assertion failures), Pran traps deterministically instead of corrupting memory silently. See [Chapter 7](07_soundness_and_errors.md) and [Chapter 13](13_targets_wasm_gpu_replay.md).
