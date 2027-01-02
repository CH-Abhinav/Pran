# 11. Standard Library: `std.*` & Modules

All **11 `std.*` modules** wrap thin, portable C11 OS shims (`runtime/pran_rt.c` with clean `_WIN32` and POSIX implementations) and are embedded directly into `pran`. Modules that touch OS resources are declared `pfun(io)`, so calling them from plain `pfun` is rejected at compile time with **`E0106`**.

## Module Overview

| Module | Tier | Exact Public API |
| :--- | :--- | :--- |
| `std.fs` | `pfun(io)` | `read_to_string(path) -> ptr`, `write_string(path, data, len) -> i64`, `append_string(path, data, len) -> i64`, `exists(path) -> i64`, `file_size(path) -> i64`, `remove(path) -> i64`, `mkdir(path) -> i64` |
| `std.path` | `pfun` | `path_join(out, a, b) -> i64`, `path_has_ext(p, ext) -> i64`, `path_file_name_offset(p) -> i64` |
| `std.io` | `pfun(io)` | `eprint(s)`, `eprintln(s)`, `flush()`, `read_line(buf, cap) -> i64` |
| `std.env` | `pfun(io)` | `args_count() -> i64`, `arg(idx) -> ptr`, `env_var(key) -> ptr`, `has_var(key) -> i64`, `cwd(buf, cap) -> i64` |
| `std.time` | `pfun` | `now_ns() -> i64`, `now_us() -> i64`, `now_ms() -> i64`, `elapsed_ms(start_ns) -> i64`, `sleep_us(us)`, `sleep_ms(ms)` |
| `std.net` | `pfun(io)` | `tcp_listen(port)`, `tcp_listen_blocking(port)`, `tcp_accept(lfd)`, `tcp_accept_blocking(lfd)`, `tcp_read(fd, buf, cap)`, `tcp_write(fd, buf, len)`, `tcp_write_str(fd, s)`, `tcp_close(fd)`, `epoll_create()`, `epoll_add(epfd, fd)`, `epoll_wait(epfd, out_fds, max_ev)`, `http_write_200(fd, resp_buf, body, body_len)`, `http_write_404(fd)` |
| `std.thread` | `pfun` | `thread_spawn(fn_addr, arg) -> i64`, `thread_spawn_owned(fn_addr, handle) -> i64`, `thread_join(tid) -> i64` |
| `std.sync` | `pfun` | `Mutex` (`lock`, `unlock`, `destroy`), `mutex_{new,lock,unlock,destroy}`, `atomic_load(addr)`, `atomic_store(addr, val)`, `atomic_fetch_add(addr, delta)`, `cpu_pause()` |
| `std.channel` | `pfun` | `Channel(capacity = 64)` (`send`, `recv`, `destroy`), `chan_{new,send,recv,try_recv,destroy}` |
| `std.process` | `pfun(io)` | `process_exit(code)`, `process_exec(cmd) -> i64` |
| `std.log` | `pfun(io)` | `log_info(msg)`, `log_warn(msg)`, `log_error(msg)` |

In addition to those 11 `.pran` modules, the compiler provides built-in `std.gc.*` intrinsics (available only in `fun`, rejected in `pfun` with `E0101` and absent from `--bundle=nogc`).

> **Note on `std.net`:** `epoll_*` wraps Linux `epoll` (returning `-1` / stub on Windows); the blocking TCP functions (`tcp_listen_blocking`, `tcp_accept_blocking`, `tcp_read`, `tcp_write`, `tcp_close`) work natively on Linux, macOS, and Windows Winsock2!

## Module Resolution & Multi-File Projects

The module loader (`compiler/src/frontend/modules.rs`) supports four import forms with recursive resolution, deduplication, and cycle detection:

```pran,ignore
use core.vec                        // import embedded stdlib module
use std.fs                          // import std.fs
use core.math.{clamp_i64, gcd_i64}  // selective item import
use std.net as net                  // module alias
use math_helper                     // local <source_dir>/math_helper.pran
use helpers.math                    // local <source_dir>/helpers/math.pran
```

Qualified calls like `std.fs.exists("foo")` also auto-resolve the embedded module even without an explicit `use` statement.

### Example: Using `std.time`, `std.sync`, `std.log`, and `std.env`

```pran
use std.time
use std.sync
use std.env
use std.log

pfun(io) main() {
    let t0 = now_ns()
    let m = Mutex()
    m.lock()
    let argc = args_count()
    m.unlock()
    m.destroy()
    let dt = elapsed_ms(t0)
    log_info("stdlib ok")
    println("argc={argc} elapsed_ms={dt}")
}
```

### Try Breaking It: Calling `std.fs.write_string` From Plain `pfun`

```pran,compile_fail:E0106
use std.fs

pfun bad_writer() -> i64 {
    write_string("out.txt", "hi", 2)
}

pfun(io) main() {
    let _ = bad_writer()
}
```

Because `std.fs.write_string` is declared `pfun(io)`, calling it from plain `pfun bad_writer()` fails with **`E0106`**.
