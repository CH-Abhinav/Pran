# 2. Language Basics

Pran's syntax is intentionally minimal and predictable: Go-style optional semicolons, `let` / `var` bindings, expression-oriented `if` / `else`, explicit numeric types, and zero hidden allocations.

## Bindings: `let` and `var`

- `let` declares an **immutable** binding.
- `var` declares a **mutable** binding.
- Type annotations are optional when inferred from the initializer, and mandatory for function parameters and struct fields.

```pran
pfun(io) main() {
    let answer = 42
    var count: i64 = 0
    count += 1
    count = count + answer
    println("count={count}")
}
```

Output:

```text
count=43
```

## Primitive Types

| Type | Width / Representation | Example Literal |
| :--- | :--- | :--- |
| `i32` | Signed 32-bit integer | `10` (in typed context) |
| `i64` | Signed 64-bit integer (default int) | `42`, `-7` |
| `u32` | Unsigned 32-bit integer | `10` |
| `f32` | IEEE-754 single-precision float | `3.0f32`, `1.5` (in `f32` context) |
| `f64` | IEEE-754 double-precision float (default float) | `3.14159`, `2.25` |
| `bool` | Boolean (`true` / `false`) | `true`, `false` |
| `str` | UTF-8 string slice / pointer | `"hello"` |
| `ptr` | Raw opaque pointer (used in FFI & low-level buffers) | `alloc_bytes(64)` |
| `void` | Unit / no return value | omitted return type |

Explicit numeric conversions use `as`:

```pran
pfun(io) main() {
    let n: i64 = 7
    let ratio: f64 = (n as f64) / 2.0
    let truncated: i64 = ratio as i64
    println("ratio={ratio} truncated={truncated}")
}
```

## Strings & String Interpolation

Normal double-quoted strings interpolate `{expr}` directly:

```pran
pfun(io) main() {
    let x = 3
    let y = 4
    let sum = x + y
    println("x={x} y={y} sum={sum}")
}
```

> **Escaping `{` in strings:** Because `{` opens interpolation inside `"..."`, write `{{` for a literal left brace—for example, `"{{\"id\": 77}}"` produces `{"id": 77}`. Use raw strings (`r"..."`) when embedding Pran source code or regex-like literals without interpolation (as in `pran_adaptive_register_rule(h, 0, r"pfun r0(x: i64) -> i64 { x * 3 }", 8)`).

## Operators & Short-Circuit Logic

Pran supports standard arithmetic (`+`, `-`, `*`, `/`, `%`), bitwise (`&`, `|`, `^`, `<<`, `>>`), comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`), compound assignment (`+=`, `-=`), and **true short-circuit** logical operators (`&&`, `||`).

Both LLVM and Cranelift lower `&&` and `||` through explicit basic blocks in Pran IR (`PIR`), so guarding a memory access or division with `if idx < len && load(idx) == 0` never evaluates the right-hand side when the left-hand side decides the result.

## Control Flow

### `if` / `else` as Expressions

```pran
pfun classify(x: i64) -> i64 {
    if x < 0 {
        -1
    } else if x == 0 {
        0
    } else {
        1
    }
}

pfun(io) main() {
    let a = classify(-5)
    let b = classify(0)
    let c = classify(9)
    println("{a} {b} {c}")
}
```

### Loops: `for`, `while`, and `loop`

`for i in lo..hi` iterates half-open `[lo, hi)`. Both `break` and `continue` work across arbitrarily nested loops identically in AOT and JIT.

```pran
pfun sum_even_under(limit: i64) -> i64 {
    var acc: i64 = 0
    for i in 0..limit {
        if (i & 1) == 1 {
            continue
        }
        acc += i
    }
    acc
}

pfun(io) main() {
    var k: i64 = 0
    while k < 3 {
        k += 1
    }
    let s = sum_even_under(10)
    println("k={k} s={s}")
}
```

### Implicit Tail Return & `return`

The final expression of a block (without a trailing semicolon) is its return value. Use `return expr` for early exits.

### `defer`

`defer` schedules cleanup code to run in **LIFO order** when the enclosing block or function returns—including across early returns:

```pran
use core.vec

pfun work() -> i64 {
    let v = VecI64()
    defer v.free()
    v.push(10)
    v.push(32)
    v.get(0) + v.get(1)
}

pfun(io) main() {
    let total = work()
    println("total={total}")
}
```

### Block-Scoped Shadowing

Inner blocks may shadow an outer binding without overwriting it; once the block ends, the outer binding retains its original value.

```pran
pfun(io) main() {
    let x = 10
    if true {
        let x = 99
        println("inner={x}")
    }
    println("outer={x}")
}
```

Output:

```text
inner=99
outer=10
```

## Comments

Single-line comments begin with `//`. Doc comments follow the same syntax in v0.2.0.
