# 3. Structs, Enums & Generics

Pran models data with **flat value structs**, **Structure-of-Arrays (`soa struct`)** layouts, **tagged enums**, **exhaustive `match`**, **square-bracket generics `[T]`**, and **compile-time unrolled `const for`**. All of these lower through typed `PIR`, so they execute identically in LLVM AOT and Cranelift JIT.

## Flat Structs & Visibility

Struct fields default to private visibility unless marked `pub` (read/write anywhere) or `pub(read)` (readable anywhere, **mutable only inside `impl` blocks for that struct**).

```pran
struct Point {
    pub(read) x: f32,
    pub y: f32,
}

impl Point {
    new(x: f32, y: f32 = 0.0) -> Point {
        Point { x: x, y: y }
    }

    pfun length_sq(in self) -> f32 {
        self.x * self.x + self.y * self.y
    }

    pfun shift_x(mut self, dx: f32) {
        self.x = self.x + dx
    }
}

pfun(io) main() {
    let p1 = Point(3.0)       // uses default y = 0.0
    var p2 = Point(3.0, 4.0)
    p2.shift_x(1.0)
    let l1 = p1.length_sq()
    let l2 = p2.length_sq()
    println("l1={l1} l2={l2} x={p2.x}")
}
```

### Method Receivers & Inherited Mutability

- `in self` borrows the receiver read-only.
- `mut self` mutates the caller's struct slot **in place** (the caller binding must be declared `var`, not `let`).
- `new(...) -> Self` defines the constructor invoked via `TypeName(...)` and supports **default argument values** such as `y: f32 = 0.0`.

> **Under the Hood:** Pure constructors (`new(...)` containing zero GC or I/O calls) are automatically promoted to `pfun` inside `pir/lower.rs`, so `Point(3.0)`, `VecI64()`, `FlatMap()`, and `Rng(42)` work directly inside `pfun(io) main()` and `--bundle=nogc` binaries.

### Try Breaking It: `pub(read)` Mutation Outside `impl`

```pran,compile_fail:E0112
struct Counter {
    pub(read) count: i64,
}

impl Counter {
    new(v: i64) -> Counter { Counter { count: v } }
}

fun main() {
    var c = Counter(0)
    c.count = 5
}
```

Attempting to write `c.count` outside `impl Counter` fails compilation with **`E0112`**.

## Tagged Enums & Exhaustive `match`

Enums carry zero-cost tags plus optional tuple payloads. `match` is **verified exhaustive** at compile time (`E0112` catches missing variants or wrong tuple arity).

```pran
enum Shape {
    Circle(f64),
    Rect(f64, f64),
    Unit,
}

pfun area(s: Shape) -> f64 {
    match s {
        Circle(r) => 3.14159265 * r * r,
        Rect(w, h) => w * h,
        Unit => 1.0,
    }
}

pfun(io) main() {
    let a = area(Shape::Rect(3.0, 4.0))
    let b = area(Shape::Unit)
    println("rect={a} unit={b}")
}
```

### Try Breaking It: Non-Exhaustive `match`

```pran,compile_fail:E0112
enum Mode {
    Fast,
    Safe,
}

pfun code(m: Mode) -> i64 {
    match m {
        Fast => 1,
    }
}

pfun(io) main() {
    let _ = code(Mode::Fast)
}
```

Missing `Safe` triggers **`E0112: non-exhaustive match on enum 'Mode': missing variant(s): Safe`**.

## Square-Bracket Generics `[T]`

Pran uses `[T]` rather than `<T>`, keeping comparisons unambiguous and parsing LL(1)-fast. Generics are **monomorphized** at compile time (`compiler/src/frontend/mono.rs`) with zero boxing or dynamic dispatch.

```pran
pfun pick_first[T](a: T, b: T) -> T {
    let _ = b
    a
}

pfun(io) main() {
    let n = pick_first[i64](42, 99)
    let x = pick_first[f64](3.5, 9.5)
    println("n={n} x={x}")
}
```

Built-in generic containers also use `[T]`: `Slice[T]`, `Slab[T]`, `Bucket[T]`, `Option[T]`, and `Result[T, E]`.

## Compile-Time Unrolling: `const for`

`const for i in 0..N` is fully unrolled during monomorphization before semantic analysis and PIR lowering—ideal for fixed-size vector kernels, SIMD-friendly dot products, or static lookup tables:

```pran
pfun dot4(a0: f64, a1: f64, a2: f64, a3: f64) -> f64 {
    var acc: f64 = 0.0
    const for i in 0..4 {
        let k = (i + 1) as f64
        acc = acc + k * (a0 + a1 + a2 + a3) * 0.25
    }
    acc
}

pfun(io) main() {
    let d = dot4(1.0, 2.0, 3.0, 4.0)
    println("dot4={d}")
}
```

## Structure-of-Arrays: `soa struct`

Prefixing a struct declaration with `soa` instructs the compiler to lay out `Slab[T]` and `Bucket[T]` storage in **contiguous column arrays** rather than interleaved records. We explore `soa struct` in depth in [Chapter 6](06_memory_and_containers.md).
