#ifndef PRAN_RT_H
#define PRAN_RT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32) && defined(PRAN_BUILD_SHARED)
#define PRAN_API __declspec(dllexport)
#elif defined(_WIN32) && defined(PRAN_USE_SHARED)
#define PRAN_API __declspec(dllimport)
#else
#define PRAN_API
#endif

/* ========================================================================= */
/* Bucket Arena (TLS O(1) Bump Allocator, 64-byte aligned)                   */
/* ========================================================================= */
PRAN_API void    pran_bucket_set_dev_poison(int enable);
PRAN_API size_t  pran_bucket_mark(void);
PRAN_API size_t  pran_bucket_top(void);
PRAN_API int64_t pran_bucket_used_bytes(void);
PRAN_API int64_t pran_bucket_peak_bytes(void);
PRAN_API void    pran_bucket_reset(size_t mark);
PRAN_API void   *pran_bucket_alloc(size_t bytes);

/* ========================================================================= */
/* @replay Deterministic Crash Snapshots                                     */
/* ========================================================================= */
PRAN_API void pran_replay_assert(int cond, const char *fn_name, int64_t code, int64_t arg0);

/* ========================================================================= */
/* 64-Byte Aligned Off-Heap Slabs                                            */
/* ========================================================================= */
PRAN_API void *pran_alloc_aligned(size_t bytes, size_t align);
PRAN_API void  pran_free_aligned(void *ptr);
PRAN_API void *pran_slab_alloc(size_t elem_size, size_t count);
PRAN_API void  pran_slab_free(void *ptr);

/* ========================================================================= */
/* SPSC Contract Ring (`contract emit`)                                      */
/* ========================================================================= */
PRAN_API void       *pran_ring_new(size_t elem_size, size_t cap);
PRAN_API int         pran_ring_push(void *rp, const void *item);
PRAN_API size_t      pran_ring_len(void *rp);
PRAN_API const void *pran_ring_get(void *rp, size_t idx);
PRAN_API void        pran_ring_free(void *rp);

/* ========================================================================= */
/* Deterministic Fixed-Lane SIMD Reduction                                   */
/* ========================================================================= */
PRAN_API double pran_simd_reduce_sum_f32(const float *ptr, size_t len);
PRAN_API double pran_simd_reduce_sum_f64(const double *ptr, size_t len);

/* ========================================================================= */
/* --dev FFI Lie Detector                                                    */
/* ========================================================================= */
PRAN_API uint64_t pran_dev_hash_bytes(const void *ptr, size_t len);
PRAN_API void     pran_dev_check_readonly(const char *fn_name, const void *ptr, size_t len, uint64_t before_hash);
PRAN_API void     pran_dev_check_no_alias(const char *fn_name, const void *a, size_t a_bytes, const void *b, size_t b_bytes);

/* ========================================================================= */
/* I/O, Args, JSON, Clock, Panic & Printing                                  */
/* ========================================================================= */
PRAN_API char       *pran_fs_read_to_string(const char *path);
PRAN_API void        pran_init_args(int argc, char **argv);
PRAN_API int64_t     pran_argc(void);
PRAN_API const char *pran_argv(int64_t idx);
PRAN_API int64_t     pran_file_size(const char *path);
PRAN_API int64_t     pran_read_file_bytes(const char *path, uint8_t *buf, int64_t max_len);
PRAN_API double      pran_json_get_f64(const char *json, const char *key);
PRAN_API int64_t     pran_json_get_i64(const char *json, const char *key);
PRAN_API int64_t     pran_clock_ns(void);
PRAN_API void        pran_sleep_us(int64_t us);
PRAN_API void        pran_panic_err(const char *msg);
PRAN_API void        pran_bounds_panic(int64_t idx, int64_t len);
PRAN_API void        pran_print_str(const char *s);
PRAN_API void        pran_print_i64(int64_t v);
PRAN_API void        pran_print_u32(uint32_t v);
PRAN_API void        pran_print_f32(float v);
PRAN_API void        pran_print_f64(double v);
PRAN_API void        pran_print_bool(int v);
PRAN_API void        pran_print_nl(void);

/* ========================================================================= */
/* 2-Generation GC (Hybrid Mode / JIT No-GC Stubs)                           */
/* ========================================================================= */
#ifndef PRAN_NO_GC
PRAN_API void pran_gc_register_bucket_region(void *base, size_t size);
#endif

#if !defined(PRAN_NO_GC) || defined(PRAN_JIT_RT)
PRAN_API void    pran_gc_push_root(void **slot);
PRAN_API void    pran_gc_pop_roots(size_t n);
PRAN_API void    pran_gc_collect(void);
PRAN_API void   *pran_gc_alloc(size_t size);
PRAN_API int64_t pran_gc_cycles(void);
PRAN_API int64_t pran_gc_live_bytes(void);
PRAN_API int64_t pran_gc_freed_bytes(void);
PRAN_API int64_t pran_gc_old_bytes(void);
PRAN_API void    pran_gc_storm_start(int alloc_size);
PRAN_API void    pran_gc_storm_stop(void);
#endif

/* ========================================================================= */
/* Concurrency, Atomics & Sorting                                            */
/* ========================================================================= */
PRAN_API int64_t pran_atomic_load_acq(volatile int64_t *addr);
PRAN_API void    pran_atomic_store_rel(volatile int64_t *addr, int64_t val);
PRAN_API void    pran_cpu_pause(void);
PRAN_API int64_t pran_thread_spawn(void *(*fn)(void *), void *arg);
PRAN_API int64_t pran_thread_spawn_owned(void *(*fn)(void *), void *handle);
PRAN_API int64_t pran_thread_join(int64_t tid);
PRAN_API void    pran_sort_i64(int64_t *arr, int64_t len);

/* ========================================================================= */
/* Live Telemetry & Loopback HTTP/1.1 Server                                 */
/* ========================================================================= */
PRAN_API int  pran_telemetry_json_gc(char *buf, size_t cap, void *ctx);
PRAN_API int  pran_http_start(int port, void *metrics_ctx);
PRAN_API void pran_http_stop(void);

/* ========================================================================= */
/* Deque-Backed Generational Pool (PranDequePool)                            */
/* ========================================================================= */
PRAN_API void   *pran_pool_new(int64_t capacity, int64_t slot_bytes);
PRAN_API int64_t pran_pool_alloc(void *pp);
PRAN_API int64_t pran_pool_free(void *pp, int64_t handle);
PRAN_API int64_t pran_pool_get_i64(void *pp, int64_t handle, int64_t field_off);
PRAN_API int64_t pran_pool_set_i64(void *pp, int64_t handle, int64_t field_off, int64_t val);
PRAN_API int64_t pran_pool_live(void *pp);
PRAN_API void    pran_pool_destroy(void *pp);

/* ========================================================================= */
/* Safe Cache-Line-Padded SPSC Channel (PranChannel)                         */
/* ========================================================================= */
PRAN_API void   *pran_chan_new(int64_t capacity);
PRAN_API int64_t pran_chan_send(void *cp, int64_t val);
PRAN_API int64_t pran_chan_try_recv(void *cp, int64_t *out_val);
PRAN_API int64_t pran_chan_recv(void *cp);
PRAN_API void    pran_chan_destroy(void *cp);

/* ========================================================================= */
/* std.net: TCP + epoll / blocking socket runtime                            */
/* ========================================================================= */
PRAN_API int64_t pran_net_listen(int64_t port);
PRAN_API int64_t pran_net_accept(int64_t lfd);
PRAN_API int64_t pran_net_listen_blocking(int64_t port);
PRAN_API int64_t pran_net_accept_blocking(int64_t lfd);
PRAN_API int64_t pran_net_epoll_create(void);
PRAN_API int64_t pran_net_epoll_add(int64_t epfd, int64_t fd);
PRAN_API int64_t pran_net_epoll_wait(int64_t epfd, int64_t *out_fds, int64_t max_ev);
PRAN_API int64_t pran_net_read(int64_t fd, uint8_t *buf, int64_t cap);
PRAN_API int64_t pran_net_write(int64_t fd, const uint8_t *buf, int64_t len);
PRAN_API void    pran_net_close(int64_t fd);

/* ========================================================================= */
/* v0.2 stdlib OS shims: fs, env, process, stdio, str, sync, mem, math, seed */
/* ========================================================================= */
PRAN_API int64_t     pran_fs_write_string(const char *path, const char *data, int64_t len);
PRAN_API int64_t     pran_fs_append_string(const char *path, const char *data, int64_t len);
PRAN_API int64_t     pran_fs_exists(const char *path);
PRAN_API int64_t     pran_fs_remove(const char *path);
PRAN_API int64_t     pran_fs_mkdir(const char *path);

PRAN_API const char *pran_env_get(const char *key);
PRAN_API int64_t     pran_env_has(const char *key);
PRAN_API int64_t     pran_env_cwd(char *buf, int64_t cap);
PRAN_API void        pran_process_exit(int64_t code);
PRAN_API int64_t     pran_process_exec(const char *cmd);

PRAN_API void        pran_eprint_str(const char *s);
PRAN_API void        pran_eprint_nl(void);
PRAN_API void        pran_stdout_flush(void);
PRAN_API int64_t     pran_stdin_read_line(char *buf, int64_t cap);
PRAN_API int64_t     pran_str_len(const char *s);
PRAN_API int64_t     pran_str_eq(const char *a, const char *b);
PRAN_API int64_t     pran_i64_to_str(int64_t val, char *buf, int64_t cap);

PRAN_API void       *pran_mutex_new(void);
PRAN_API void        pran_mutex_lock(void *m);
PRAN_API void        pran_mutex_unlock(void *m);
PRAN_API void        pran_mutex_destroy(void *m);
PRAN_API int64_t     pran_atomic_fetch_add(volatile int64_t *addr, int64_t delta);

PRAN_API void        pran_mem_copy(void *dst, const void *src, int64_t n);
PRAN_API void        pran_mem_zero(void *dst, int64_t n);
PRAN_API int64_t     pran_mem_eq(const void *a, const void *b, int64_t n);

PRAN_API double      pran_math_pow(double a, double b);
PRAN_API double      pran_math_exp(double x);
PRAN_API double      pran_math_log(double x);
PRAN_API double      pran_math_floor(double x);
PRAN_API double      pran_math_ceil(double x);
PRAN_API int64_t     pran_rand_os_seed(void);

#ifdef __cplusplus
}
#endif

#endif /* PRAN_RT_H */
