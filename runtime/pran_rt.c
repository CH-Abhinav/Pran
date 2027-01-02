#ifndef _WIN32
#define _GNU_SOURCE
#endif
#include "pran_rt.h"
#include <errno.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <direct.h>
#include <malloc.h>
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
typedef SOCKET pran_sock_t;
#define PRAN_INVALID_SOCK INVALID_SOCKET
#define pran_sock_close(s) closesocket(s)
#define pran_sock_shutdown(s) shutdown((s), SD_BOTH)
static void pran_ensure_winsock(void) {
    static _Atomic int inited = 0;
    if (atomic_load_explicit(&inited, memory_order_acquire) == 0) {
        WSADATA wsa;
        WSAStartup(MAKEWORD(2, 2), &wsa);
        atomic_store_explicit(&inited, 1, memory_order_release);
    }
}
static int pran_aligned_alloc_raw(void **out, size_t align, size_t size) {
    void *p = _aligned_malloc(size, align);
    if (!p) return ENOMEM;
    *out = p;
    return 0;
}
static void pran_aligned_free_raw(void *ptr) {
    _aligned_free(ptr);
}
#else
#include <arpa/inet.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#include <sys/stat.h>
#ifdef __linux__
#include <sys/epoll.h>
#endif
#include <unistd.h>
typedef int pran_sock_t;
#define PRAN_INVALID_SOCK (-1)
#define pran_sock_close(s) close(s)
#define pran_sock_shutdown(s) shutdown((s), SHUT_RDWR)
static void pran_ensure_winsock(void) {}
static int pran_aligned_alloc_raw(void **out, size_t align, size_t size) {
    return posix_memalign(out, align, size);
}
static void pran_aligned_free_raw(void *ptr) {
    free(ptr);
}
#endif

#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
#endif

#ifndef PRAN_BUCKET_CAP
#define PRAN_BUCKET_CAP (64ULL * 1024ULL * 1024ULL)
#endif

#ifndef PRAN_NURSERY_CAP
#define PRAN_NURSERY_CAP (2ULL * 1024ULL * 1024ULL)
#endif

#define PRAN_GC_FLAG_BUCKET 1U
#define PRAN_GC_FLAG_MARKED 2U
#define PRAN_GC_FLAG_OLD    4U
#define PRAN_GC_FLAG_OPAQUE 8U

/* ========================================================================= */
/* 1. Forward declarations (see pran_rt.h)                                   */
/* ========================================================================= */

/* ========================================================================= */
/* 2. TLS O(1) Bump Bucket Arena (64 MiB default, 64-byte aligned)           */
/* ========================================================================= */

typedef struct {
    uint8_t *base;
    size_t   cap;
    size_t   top;
    size_t   peak;
    int      registered_gc;
} PranTlsBucket;

static _Thread_local PranTlsBucket g_tls_bucket = { NULL, 0, 0, 0, 0 };
static int g_dev_poison = 0;

void pran_bucket_set_dev_poison(int enable) {
    g_dev_poison = enable ? 1 : 0;
}

static size_t align_up_64(size_t n) {
    return (n + 63ULL) & ~63ULL;
}

static PranTlsBucket *ensure_tls_bucket(void) {
    if (__builtin_expect(g_tls_bucket.base == NULL, 0)) {
        void *ptr = NULL;
        if (pran_aligned_alloc_raw(&ptr, 64, PRAN_BUCKET_CAP) != 0 || !ptr) {
            fprintf(stderr, "pran_rt: failed to allocate TLS bucket (%llu bytes)\n",
                    (unsigned long long)PRAN_BUCKET_CAP);
            abort();
        }
        g_tls_bucket.base = (uint8_t *)ptr;
        g_tls_bucket.cap  = PRAN_BUCKET_CAP;
        g_tls_bucket.top  = 0;
        g_tls_bucket.peak = 0;
#ifndef PRAN_NO_GC
        if (!g_tls_bucket.registered_gc) {
            pran_gc_register_bucket_region(g_tls_bucket.base, g_tls_bucket.cap);
            g_tls_bucket.registered_gc = 1;
        }
#endif
    }
    return &g_tls_bucket;
}

size_t pran_bucket_mark(void) {
    return ensure_tls_bucket()->top;
}

size_t pran_bucket_top(void) {
    return ensure_tls_bucket()->top;
}

int64_t pran_bucket_used_bytes(void) {
    return (int64_t)ensure_tls_bucket()->top;
}

int64_t pran_bucket_peak_bytes(void) {
    return (int64_t)ensure_tls_bucket()->peak;
}

void pran_bucket_reset(size_t mark) {
    PranTlsBucket *b = ensure_tls_bucket();
    if (mark < b->top) {
        if (g_dev_poison) {
            memset(b->base + mark, 0xDE, b->top - mark);
        }
        b->top = mark;
    }
}

void *pran_bucket_alloc(size_t bytes) {
    PranTlsBucket *b = ensure_tls_bucket();
    size_t sz = align_up_64(bytes == 0 ? 64 : bytes);
    if (__builtin_expect(b->top + sz > b->cap, 0)) {
        fprintf(stderr, "pran_rt: bucket overflow (requested %llu, used %llu, cap %llu)\n",
                (unsigned long long)sz, (unsigned long long)b->top, (unsigned long long)b->cap);
        abort();
    }
    void *ptr = b->base + b->top;
    b->top += sz;
    if (b->top > b->peak) {
        b->peak = b->top;
    }
    return ptr;
}

/* ========================================================================= */
/* 3. @replay Crash Snapshots                                                */
/* ========================================================================= */

void pran_replay_assert(int cond, const char *fn_name, int64_t code, int64_t arg0) {
    if (__builtin_expect(cond != 0, 1)) {
        return;
    }
    const char *safe_fn = (fn_name && fn_name[0]) ? fn_name : "unknown";
    char path[256];
#ifdef _WIN32
    const char *tmp = getenv("TEMP");
    if (!tmp || !tmp[0]) tmp = ".";
    snprintf(path, sizeof(path), "%s\\pran_%s.replay", tmp, safe_fn);
#else
    snprintf(path, sizeof(path), "/tmp/pran_%s.replay", safe_fn);
#endif
    FILE *f = fopen(path, "wb");
    if (f) {
        PranTlsBucket *b = ensure_tls_bucket();
        fprintf(f, "PRAN_REPLAY_V1\n");
        fprintf(f, "fn=%s\n", safe_fn);
        fprintf(f, "code=%lld\n", (long long)code);
        fprintf(f, "arg0=%lld\n", (long long)arg0);
        fprintf(f, "bucket_used=%llu\n", (unsigned long long)b->top);
        fprintf(f, "bucket_peak=%llu\n", (unsigned long long)b->peak);
        size_t dump = b->top < 4096 ? b->top : 4096;
        if (dump > 0) {
            fprintf(f, "bucket_hex_len=%llu\n", (unsigned long long)dump);
            for (size_t i = 0; i < dump; i++) {
                fprintf(f, "%02x", b->base[i]);
            }
            fprintf(f, "\n");
        }
        fclose(f);
    }
    fprintf(stderr, "pran_replay: trap in %s (code=%lld, arg0=%lld) -> %s\n",
            safe_fn, (long long)code, (long long)arg0, path);
    exit(2);
}

/* ========================================================================= */
/* 4. 64-Byte Aligned Off-Heap Slabs                                         */
/* ========================================================================= */

void *pran_alloc_aligned(size_t bytes, size_t align) {
    size_t a = align < sizeof(void *) ? sizeof(void *) : align;
    if ((a & (a - 1)) != 0) a = 64;
    size_t sz = bytes == 0 ? a : bytes;
    void *ptr = NULL;
    if (pran_aligned_alloc_raw(&ptr, a, sz) != 0 || !ptr) {
        fprintf(stderr, "pran_rt: aligned alloc failed (%llu bytes, align %llu)\n",
                (unsigned long long)sz, (unsigned long long)a);
        abort();
    }
    memset(ptr, 0, sz);
    return ptr;
}

void pran_free_aligned(void *ptr) {
    pran_aligned_free_raw(ptr);
}

void *pran_slab_alloc(size_t elem_size, size_t count) {
    size_t total = elem_size * count;
    return pran_alloc_aligned(total, 64);
}

void pran_slab_free(void *ptr) {
    pran_aligned_free_raw(ptr);
}

/* ========================================================================= */
/* 5. SPSC Contract Ring (`contract emit`)                                   */
/* ========================================================================= */

typedef struct {
    uint8_t *buf;
    size_t   elem_size;
    size_t   cap;
    _Alignas(64) _Atomic size_t head;
    _Alignas(64) _Atomic size_t tail;
} PranContractRing;

void *pran_ring_new(size_t elem_size, size_t cap) {
    PranContractRing *r = (PranContractRing *)pran_alloc_aligned(sizeof(PranContractRing), 64);
    r->elem_size = elem_size == 0 ? 8 : elem_size;
    r->cap = cap == 0 ? 1024 : cap;
    r->buf = (uint8_t *)pran_alloc_aligned(r->elem_size * r->cap, 64);
    atomic_init(&r->head, 0);
    atomic_init(&r->tail, 0);
    return r;
}

int pran_ring_push(void *rp, const void *item) {
    PranContractRing *r = (PranContractRing *)rp;
    if (!r || !item) return 0;
    size_t h = atomic_load_explicit(&r->head, memory_order_relaxed);
    size_t t = atomic_load_explicit(&r->tail, memory_order_acquire);
    if (h - t >= r->cap) {
        return 0;
    }
    size_t slot = h % r->cap;
    memcpy(r->buf + slot * r->elem_size, item, r->elem_size);
    atomic_store_explicit(&r->head, h + 1, memory_order_release);
    return 1;
}

size_t pran_ring_len(void *rp) {
    PranContractRing *r = (PranContractRing *)rp;
    if (!r) return 0;
    size_t h = atomic_load_explicit(&r->head, memory_order_acquire);
    size_t t = atomic_load_explicit(&r->tail, memory_order_relaxed);
    return h >= t ? (h - t) : 0;
}

const void *pran_ring_get(void *rp, size_t idx) {
    PranContractRing *r = (PranContractRing *)rp;
    if (!r) return NULL;
    size_t t = atomic_load_explicit(&r->tail, memory_order_relaxed);
    size_t slot = (t + idx) % r->cap;
    return r->buf + slot * r->elem_size;
}

void pran_ring_free(void *rp) {
    PranContractRing *r = (PranContractRing *)rp;
    if (!r) return;
    pran_aligned_free_raw(r->buf);
    pran_aligned_free_raw(r);
}

/* ========================================================================= */
/* 6. Deterministic Fixed-Lane SIMD Reduction                                */
/* ========================================================================= */

double pran_simd_reduce_sum_f32(const float *ptr, size_t len) {
    if (!ptr || len == 0) return 0.0;
    double lanes[8] = {0, 0, 0, 0, 0, 0, 0, 0};
    size_t i = 0;
    for (; i + 8 <= len; i += 8) {
        lanes[0] += (double)ptr[i + 0];
        lanes[1] += (double)ptr[i + 1];
        lanes[2] += (double)ptr[i + 2];
        lanes[3] += (double)ptr[i + 3];
        lanes[4] += (double)ptr[i + 4];
        lanes[5] += (double)ptr[i + 5];
        lanes[6] += (double)ptr[i + 6];
        lanes[7] += (double)ptr[i + 7];
    }
    for (; i < len; i++) {
        lanes[i & 7] += (double)ptr[i];
    }
    double s0 = (lanes[0] + lanes[1]) + (lanes[2] + lanes[3]);
    double s1 = (lanes[4] + lanes[5]) + (lanes[6] + lanes[7]);
    return s0 + s1;
}

double pran_simd_reduce_sum_f64(const double *ptr, size_t len) {
    if (!ptr || len == 0) return 0.0;
    double lanes[4] = {0, 0, 0, 0};
    size_t i = 0;
    for (; i + 4 <= len; i += 4) {
        lanes[0] += ptr[i + 0];
        lanes[1] += ptr[i + 1];
        lanes[2] += ptr[i + 2];
        lanes[3] += ptr[i + 3];
    }
    for (; i < len; i++) {
        lanes[i & 3] += ptr[i];
    }
    return (lanes[0] + lanes[1]) + (lanes[2] + lanes[3]);
}

/* ========================================================================= */
/* 7. --dev FFI Lie Detector                                                 */
/* ========================================================================= */

uint64_t pran_dev_hash_bytes(const void *ptr, size_t len) {
    uint64_t h = 14695981039346656037ULL;
    const uint8_t *p = (const uint8_t *)ptr;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)p[i];
        h *= 1099511628211ULL;
    }
    return h;
}

void pran_dev_check_readonly(const char *fn_name, const void *ptr, size_t len, uint64_t before_hash) {
    uint64_t after_hash = pran_dev_hash_bytes(ptr, len);
    if (__builtin_expect(after_hash != before_hash, 0)) {
        fprintf(stderr, "pran --dev lie detector: @readonly violation in extern '%s' (before=0x%016llx after=0x%016llx)\n",
                fn_name ? fn_name : "?",
                (unsigned long long)before_hash,
                (unsigned long long)after_hash);
        exit(3);
    }
}

void pran_dev_check_no_alias(const char *fn_name, const void *a, size_t a_bytes, const void *b, size_t b_bytes) {
    uintptr_t a0 = (uintptr_t)a;
    uintptr_t a1 = a0 + a_bytes;
    uintptr_t b0 = (uintptr_t)b;
    uintptr_t b1 = b0 + b_bytes;
    if (__builtin_expect(a_bytes > 0 && b_bytes > 0 && a0 < b1 && b0 < a1, 0)) {
        fprintf(stderr, "pran --dev lie detector: @no_alias overlap in extern '%s'\n",
                fn_name ? fn_name : "?");
        exit(3);
    }
}

/* ========================================================================= */
/* 8. I/O, JSON, Clock, Panic & Printing                                     */
/* ========================================================================= */

char *pran_fs_read_to_string(const char *path) {
    if (!path) return NULL;
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    if (sz < 0) {
        fclose(f);
        return NULL;
    }
    fseek(f, 0, SEEK_SET);
    char *buf = (char *)malloc((size_t)sz + 1);
    if (!buf) {
        fclose(f);
        return NULL;
    }
    size_t n = fread(buf, 1, (size_t)sz, f);
    buf[n] = '\0';
    fclose(f);
    return buf;
}

static int g_pran_argc = 0;
static char **g_pran_argv = NULL;

void pran_init_args(int argc, char **argv) {
    g_pran_argc = argc;
    g_pran_argv = argv;
}

int64_t pran_argc(void) {
    return (int64_t)g_pran_argc;
}

const char *pran_argv(int64_t idx) {
    if (!g_pran_argv || idx < 0 || idx >= g_pran_argc) return "";
    return g_pran_argv[idx];
}

int64_t pran_file_size(const char *path) {
    if (!path) return -1;
    FILE *f = fopen(path, "rb");
    if (!f) return -1;
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fclose(f);
    return (int64_t)sz;
}

int64_t pran_read_file_bytes(const char *path, uint8_t *buf, int64_t max_len) {
    if (!path || !buf || max_len <= 0) return -1;
    FILE *f = fopen(path, "rb");
    if (!f) return -1;
    size_t n = fread(buf, 1, (size_t)max_len, f);
    fclose(f);
    return (int64_t)n;
}

static const char *json_find_key(const char *json, const char *key) {
    if (!json || !key) return NULL;
    char pat[128];
    snprintf(pat, sizeof(pat), "\"%s\"", key);
    const char *p = strstr(json, pat);
    if (!p) return NULL;
    p += strlen(pat);
    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r') p++;
    if (*p != ':') return NULL;
    p++;
    while (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r') p++;
    return p;
}

double pran_json_get_f64(const char *json, const char *key) {
    const char *p = json_find_key(json, key);
    if (!p) return 0.0;
    return strtod(p, NULL);
}

int64_t pran_json_get_i64(const char *json, const char *key) {
    const char *p = json_find_key(json, key);
    if (!p) return 0;
    return strtoll(p, NULL, 10);
}

int64_t pran_clock_ns(void) {
#ifdef _WIN32
    static LARGE_INTEGER freq = {0};
    LARGE_INTEGER counter;
    if (freq.QuadPart == 0) {
        QueryPerformanceFrequency(&freq);
    }
    QueryPerformanceCounter(&counter);
    return (int64_t)((counter.QuadPart * 1000000000LL) / freq.QuadPart);
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
#endif
}

void pran_sleep_us(int64_t us) {
    if (us <= 0) return;
#ifdef _WIN32
    Sleep((DWORD)((us + 999LL) / 1000LL));
#else
    struct timespec ts;
    ts.tv_sec = us / 1000000LL;
    ts.tv_nsec = (us % 1000000LL) * 1000LL;
    nanosleep(&ts, NULL);
#endif
}

void pran_panic_err(const char *msg) {
    fprintf(stderr, "pran panic: %s\n", msg ? msg : "error");
    exit(1);
}

void pran_bounds_panic(int64_t idx, int64_t len) {
    fprintf(stderr, "pran bounds check panic: index %lld out of bounds for length %lld\n",
            (long long)idx, (long long)len);
    exit(4);
}

void pran_print_str(const char *s) {
    if (s) fputs(s, stdout);
}

void pran_print_i64(int64_t v) {
    printf("%lld", (long long)v);
}

void pran_print_u32(uint32_t v) {
    printf("%u", v);
}

void pran_print_f32(float v) {
    printf("%.6f", (double)v);
}

void pran_print_f64(double v) {
    printf("%.6f", v);
}

void pran_print_bool(int v) {
    fputs(v ? "true" : "false", stdout);
}

void pran_print_nl(void) {
    putchar('\n');
    fflush(stdout);
}

/* ========================================================================= */
/* 9. 2-Generation GC (Hybrid Mode)                                          */
/* ========================================================================= */

#ifndef PRAN_NO_GC

typedef struct PranGcObj {
    struct PranGcObj *next;
    size_t            size;
    uint32_t          flags;
    uint32_t          age;
    uint8_t          *data;
} PranGcObj;

static pthread_mutex_t g_gc_mu = PTHREAD_MUTEX_INITIALIZER;
static PranGcObj *g_gc_young = NULL;
static PranGcObj *g_gc_old   = NULL;
static PranGcObj *g_gc_buckets = NULL;

static uint8_t *g_nursery_base = NULL;
static size_t   g_nursery_top  = 0;
static size_t   g_nursery_cap  = PRAN_NURSERY_CAP;

static size_t   g_gc_young_bytes = 0;
static size_t   g_gc_old_bytes   = 0;
static size_t   g_gc_old_threshold = 4ULL * 1024ULL * 1024ULL;
static size_t   g_gc_bucket_bytes = 0;
static int64_t  g_gc_cycles = 0;
static int64_t  g_gc_minor_cycles = 0;
static int64_t  g_gc_major_cycles = 0;
static int64_t  g_gc_freed_bytes = 0;

static void **g_gc_roots[4096];
static size_t g_gc_root_top = 0;

static _Atomic int g_gc_storm_running = 0;
static pthread_t g_gc_storm_thread;
static int g_gc_storm_alloc_sz = 256;

static void ensure_nursery_locked(void) {
    if (!g_nursery_base) {
        void *ptr = NULL;
        if (pran_aligned_alloc_raw(&ptr, 64, g_nursery_cap) != 0 || !ptr) {
            fprintf(stderr, "pran_rt: nursery alloc failed\n");
            abort();
        }
        g_nursery_base = (uint8_t *)ptr;
        g_nursery_top = 0;
    }
}

void pran_gc_register_bucket_region(void *base, size_t size) {
    if (!base || size == 0) return;
    pthread_mutex_lock(&g_gc_mu);
    PranGcObj *o = (PranGcObj *)calloc(1, sizeof(PranGcObj));
    if (o) {
        o->data = (uint8_t *)base;
        o->size = size;
        o->flags = PRAN_GC_FLAG_BUCKET | PRAN_GC_FLAG_OPAQUE;
        o->next = g_gc_buckets;
        g_gc_buckets = o;
        g_gc_bucket_bytes += size;
    }
    pthread_mutex_unlock(&g_gc_mu);
}

void pran_gc_push_root(void **slot) {
    pthread_mutex_lock(&g_gc_mu);
    if (g_gc_root_top < 4096) {
        g_gc_roots[g_gc_root_top++] = slot;
    }
    pthread_mutex_unlock(&g_gc_mu);
}

void pran_gc_pop_roots(size_t n) {
    pthread_mutex_lock(&g_gc_mu);
    if (n >= g_gc_root_top) {
        g_gc_root_top = 0;
    } else {
        g_gc_root_top -= n;
    }
    pthread_mutex_unlock(&g_gc_mu);
}

static bool is_rooted_locked(const void *ptr) {
    for (size_t i = 0; i < g_gc_root_top; i++) {
        if (g_gc_roots[i] && *g_gc_roots[i] == ptr) {
            return true;
        }
    }
    return false;
}

static void gc_collect_locked(bool force_major) {
    g_gc_cycles++;
    g_gc_minor_cycles++;

    /* Minor GC: sweep only young generation */
    size_t max_nursery_end = 0;
    PranGcObj **pp = &g_gc_young;
    while (*pp) {
        PranGcObj *o = *pp;
        bool alive = is_rooted_locked(o->data);
        if (alive) {
            o->age++;
            if (o->age >= 2) {
                /* Promote to old generation (copy off nursery so nursery can reset) */
                uint8_t *old_mem = (uint8_t *)malloc(o->size);
                if (old_mem) {
                    memcpy(old_mem, o->data, o->size);
                    for (size_t i = 0; i < g_gc_root_top; i++) {
                        if (g_gc_roots[i] && *g_gc_roots[i] == o->data) {
                            *g_gc_roots[i] = old_mem;
                        }
                    }
                    o->data = old_mem;
                    o->flags |= PRAN_GC_FLAG_OLD;
                    *pp = o->next;
                    o->next = g_gc_old;
                    g_gc_old = o;
                    g_gc_young_bytes = g_gc_young_bytes >= o->size ? g_gc_young_bytes - o->size : 0;
                    g_gc_old_bytes += o->size;
                    continue;
                }
            }
            if (o->data >= g_nursery_base && o->data < g_nursery_base + g_nursery_cap) {
                size_t end = (size_t)(o->data - g_nursery_base) + align_up_64(o->size);
                if (end > max_nursery_end) max_nursery_end = end;
            }
            pp = &o->next;
        } else {
            *pp = o->next;
            g_gc_freed_bytes += (int64_t)o->size;
            g_gc_young_bytes = g_gc_young_bytes >= o->size ? g_gc_young_bytes - o->size : 0;
            if (!(o->data >= g_nursery_base && o->data < g_nursery_base + g_nursery_cap)) {
                free(o->data);
            }
            free(o);
        }
    }
    g_nursery_top = max_nursery_end;

    /* Major GC: only when old generation exceeds threshold or forced */
    if (force_major || g_gc_old_bytes > g_gc_old_threshold) {
        g_gc_major_cycles++;
        pp = &g_gc_old;
        while (*pp) {
            PranGcObj *o = *pp;
            if (o->flags & PRAN_GC_FLAG_BUCKET) {
                pp = &o->next;
                continue;
            }
            if (is_rooted_locked(o->data)) {
                pp = &o->next;
            } else {
                *pp = o->next;
                g_gc_freed_bytes += (int64_t)o->size;
                g_gc_old_bytes = g_gc_old_bytes >= o->size ? g_gc_old_bytes - o->size : 0;
                free(o->data);
                free(o);
            }
        }
        g_gc_old_threshold = g_gc_old_bytes * 2 + (4ULL * 1024ULL * 1024ULL);
    }
}

void pran_gc_collect(void) {
    pthread_mutex_lock(&g_gc_mu);
    gc_collect_locked(false);
    pthread_mutex_unlock(&g_gc_mu);
}

void *pran_gc_alloc(size_t size) {
    size_t sz = align_up_64(size == 0 ? 64 : size);
    pthread_mutex_lock(&g_gc_mu);
    ensure_nursery_locked();
    uint8_t *data = NULL;
    if (sz <= g_nursery_cap / 2) {
        if (g_nursery_top + sz > g_nursery_cap) {
            gc_collect_locked(false);
        }
        if (g_nursery_top + sz <= g_nursery_cap) {
            data = g_nursery_base + g_nursery_top;
            g_nursery_top += sz;
        }
    }
    if (!data) {
        data = (uint8_t *)malloc(sz);
        if (!data) {
            pthread_mutex_unlock(&g_gc_mu);
            abort();
        }
    }
    memset(data, 0, sz);
    PranGcObj *o = (PranGcObj *)malloc(sizeof(PranGcObj));
    if (!o) {
        pthread_mutex_unlock(&g_gc_mu);
        abort();
    }
    o->data = data;
    o->size = sz;
    o->flags = 0;
    o->age = 0;
    o->next = g_gc_young;
    g_gc_young = o;
    g_gc_young_bytes += sz;
    pthread_mutex_unlock(&g_gc_mu);
    return data;
}

int64_t pran_gc_cycles(void) {
    pthread_mutex_lock(&g_gc_mu);
    int64_t v = g_gc_cycles;
    pthread_mutex_unlock(&g_gc_mu);
    return v;
}

int64_t pran_gc_live_bytes(void) {
    pthread_mutex_lock(&g_gc_mu);
    int64_t v = (int64_t)(g_gc_young_bytes + g_gc_old_bytes);
    pthread_mutex_unlock(&g_gc_mu);
    return v;
}

int64_t pran_gc_freed_bytes(void) {
    pthread_mutex_lock(&g_gc_mu);
    int64_t v = g_gc_freed_bytes;
    pthread_mutex_unlock(&g_gc_mu);
    return v;
}

int64_t pran_gc_old_bytes(void) {
    pthread_mutex_lock(&g_gc_mu);
    int64_t v = (int64_t)g_gc_old_bytes;
    pthread_mutex_unlock(&g_gc_mu);
    return v;
}

static void *gc_storm_worker(void *arg) {
    (void)arg;
    size_t sz = g_gc_storm_alloc_sz > 0 ? (size_t)g_gc_storm_alloc_sz : 256;
    while (atomic_load_explicit(&g_gc_storm_running, memory_order_relaxed)) {
        for (int i = 0; i < 64; i++) {
            uint8_t *p = (uint8_t *)pran_gc_alloc(sz);
            p[0] = (uint8_t)i;
        }
        pran_gc_collect();
        pran_sleep_us(200);
    }
    return NULL;
}

void pran_gc_storm_start(int alloc_size) {
    if (atomic_exchange(&g_gc_storm_running, 1) == 0) {
        g_gc_storm_alloc_sz = alloc_size > 0 ? alloc_size : 256;
        pthread_create(&g_gc_storm_thread, NULL, gc_storm_worker, NULL);
    }
}

void pran_gc_storm_stop(void) {
    if (atomic_exchange(&g_gc_storm_running, 0) == 1) {
        pthread_join(g_gc_storm_thread, NULL);
    }
}

#else

/* Under AOT --bundle=nogc, omit GC symbols completely so nm shows 0 GC symbols.
 * Only expose no-op stubs when building libpran_rt_nogc.so for Cranelift JIT. */
#ifdef PRAN_JIT_RT
void *pran_gc_alloc(size_t size) { (void)size; return NULL; }
void pran_gc_collect(void) {}
void pran_gc_push_root(void **slot) { (void)slot; }
void pran_gc_pop_roots(size_t n) { (void)n; }
int64_t pran_gc_cycles(void) { return 0; }
int64_t pran_gc_live_bytes(void) { return 0; }
int64_t pran_gc_freed_bytes(void) { return 0; }
int64_t pran_gc_old_bytes(void) { return 0; }
void pran_gc_storm_start(int alloc_size) { (void)alloc_size; }
void pran_gc_storm_stop(void) {}
#endif

#endif

/* ========================================================================= */
/* 10. Concurrency & Sorting                                                 */
/* ========================================================================= */

int64_t pran_atomic_load_acq(volatile int64_t *addr) {
    return __atomic_load_n(addr, __ATOMIC_ACQUIRE);
}

void pran_atomic_store_rel(volatile int64_t *addr, int64_t val) {
    __atomic_store_n(addr, val, __ATOMIC_RELEASE);
}

void pran_cpu_pause(void) {
#if defined(__x86_64__) || defined(_M_X64)
    _mm_pause();
#elif defined(__aarch64__)
    __asm__ __volatile__("yield");
#endif
}

typedef struct {
    void *(*fn)(void *);
    void *arg;
    void *ret;
} PranThreadTask;

static void *pran_thread_trampoline(void *p) {
    PranThreadTask *t = (PranThreadTask *)p;
    t->ret = t->fn(t->arg);
    return t;
}

int64_t pran_thread_spawn(void *(*fn)(void *), void *arg) {
    PranThreadTask *t = (PranThreadTask *)malloc(sizeof(PranThreadTask));
    if (!t) return 0;
    t->fn = fn;
    t->arg = arg;
    t->ret = NULL;
    pthread_t th;
    if (pthread_create(&th, NULL, pran_thread_trampoline, t) != 0) {
        free(t);
        return 0;
    }
    return (int64_t)(uintptr_t)th;
}

int64_t pran_thread_spawn_owned(void *(*fn)(void *), void *handle) {
    return pran_thread_spawn(fn, handle);
}

int64_t pran_thread_join(int64_t tid) {
    if (tid == 0) return 0;
    pthread_t th = (pthread_t)(uintptr_t)tid;
    void *res = NULL;
    pthread_join(th, &res);
    int64_t ret = 0;
    if (res) {
        PranThreadTask *t = (PranThreadTask *)res;
        ret = (int64_t)(uintptr_t)t->ret;
        free(t);
    }
    return ret;
}

static int cmp_i64(const void *a, const void *b) {
    int64_t va = *(const int64_t *)a;
    int64_t vb = *(const int64_t *)b;
    return (va > vb) - (va < vb);
}

void pran_sort_i64(int64_t *arr, int64_t len) {
    if (!arr || len <= 1) return;
    qsort(arr, (size_t)len, sizeof(int64_t), cmp_i64);
}

/* ========================================================================= */
/* 11. Live GC Telemetry & Loopback HTTP/1.1 Server                          */
/* ========================================================================= */

typedef struct {
    volatile int64_t fills;
    volatile int64_t rejected;
    volatile int64_t matched_vol;
    volatile int64_t total_fees;
    volatile int64_t rules_loaded;
} PranMetrics;

int pran_telemetry_json_gc(char *buf, size_t cap, void *ctx) {
    if (!buf || cap == 0) return 0;
#ifndef PRAN_NO_GC
    int64_t cycles = pran_gc_cycles();
    int64_t live   = pran_gc_live_bytes();
    int64_t freed  = pran_gc_freed_bytes();
#else
    int64_t cycles = 0, live = 0, freed = 0;
#endif
    int64_t bucket = pran_bucket_used_bytes();
    int64_t fills = 0, rej = 0, vol = 0, fees = 0, rules = 0;
    if (ctx) {
        int64_t *m = (int64_t *)ctx;
        fills = m[0];
        rej   = m[1];
        vol   = m[2];
        fees  = m[3];
        rules = m[4];
    }
#ifndef PRAN_NO_GC
    size_t bbytes = g_gc_bucket_bytes;
    int64_t minor = g_gc_minor_cycles;
    int64_t major = g_gc_major_cycles;
#else
    size_t bbytes = 0;
    int64_t minor = 0, major = 0;
#endif
    return snprintf(
        buf, cap,
        "{\"gc_cycles\":%lld,\"minor_cycles\":%lld,\"major_cycles\":%lld,"
        "\"live_bytes\":%lld,\"freed_bytes\":%lld,\"bucket_used\":%lld,"
        "\"bucket_regions_bytes\":%llu,\"fills\":%lld,\"rejected\":%lld,"
        "\"matched_vol\":%lld,\"total_fees\":%lld,\"rules_loaded\":%lld}",
        (long long)cycles, (long long)minor, (long long)major,
        (long long)live, (long long)freed, (long long)bucket, (unsigned long long)bbytes,
        (long long)fills, (long long)rej, (long long)vol,
        (long long)fees, (long long)rules);
}

static _Atomic int g_http_running = 0;
static pran_sock_t g_http_fd = PRAN_INVALID_SOCK;
static pthread_t g_http_thread;
static void *g_http_metrics_ctx = NULL;

static void *pran_http_worker(void *arg) {
    (void)arg;
    while (atomic_load_explicit(&g_http_running, memory_order_relaxed)) {
        struct sockaddr_in cli;
        socklen_t clilen = (socklen_t)sizeof(cli);
        pran_sock_t cfd = accept(g_http_fd, (struct sockaddr *)&cli, &clilen);
        if (cfd == PRAN_INVALID_SOCK) {
            if (!atomic_load_explicit(&g_http_running, memory_order_relaxed)) break;
            continue;
        }
        char req[512];
#ifdef _WIN32
        int n = recv(cfd, req, (int)(sizeof(req) - 1), 0);
#else
        ssize_t n = recv(cfd, req, sizeof(req) - 1, 0);
#endif
        if (n > 0) {
            req[n] = '\0';
            char body[1024];
            int blen = pran_telemetry_json_gc(body, sizeof(body), g_http_metrics_ctx);
            char resp[1400];
            int rlen = snprintf(
                resp, sizeof(resp),
                "HTTP/1.1 200 OK\r\n"
                "Content-Type: application/json\r\n"
                "Content-Length: %d\r\n"
                "Connection: close\r\n\r\n%s",
                blen, body);
#ifdef _WIN32
            (void)send(cfd, resp, rlen, 0);
#else
            (void)send(cfd, resp, (size_t)rlen, 0);
#endif
        }
        pran_sock_close(cfd);
    }
    return NULL;
}

int pran_http_start(int port, void *metrics_ctx) {
    if (atomic_exchange(&g_http_running, 1) == 1) {
        return 0;
    }
    pran_ensure_winsock();
    g_http_metrics_ctx = metrics_ctx;
    pran_sock_t fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd == PRAN_INVALID_SOCK) {
        atomic_store(&g_http_running, 0);
        return -1;
    }
    int opt = 1;
#ifdef _WIN32
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, (const char *)&opt, (int)sizeof(opt));
#else
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &opt, sizeof(opt));
#endif
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)port);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (bind(fd, (struct sockaddr *)&addr, (int)sizeof(addr)) < 0) {
        pran_sock_close(fd);
        atomic_store(&g_http_running, 0);
        return -1;
    }
    if (listen(fd, 16) < 0) {
        pran_sock_close(fd);
        atomic_store(&g_http_running, 0);
        return -1;
    }
    g_http_fd = fd;
    pthread_create(&g_http_thread, NULL, pran_http_worker, NULL);
    return 0;
}

void pran_http_stop(void) {
    if (atomic_exchange(&g_http_running, 0) == 1) {
        if (g_http_fd != PRAN_INVALID_SOCK) {
            pran_sock_shutdown(g_http_fd);
            pran_sock_close(g_http_fd);
            g_http_fd = PRAN_INVALID_SOCK;
        }
        pthread_join(g_http_thread, NULL);
    }
}

/* ========================================================================= */
/* 12. Deque-Backed Generational Pool (PranDequePool)                        */
/* ========================================================================= */

typedef struct {
    uint8_t  *slots;
    uint32_t *gens;
    uint8_t  *alive;
    uint32_t *free_deque;
    int64_t   cap;
    int64_t   slot_bytes;
    int64_t   dq_head;
    int64_t   dq_tail;
    int64_t   dq_count;
    int64_t   live;
} PranDequePool;

void *pran_pool_new(int64_t capacity, int64_t slot_bytes) {
    if (capacity <= 0) capacity = 16;
    if (slot_bytes < 8) slot_bytes = 8;
    PranDequePool *p = (PranDequePool *)pran_alloc_aligned(sizeof(PranDequePool), 64);
    p->cap = capacity;
    p->slot_bytes = (int64_t)align_up_64((size_t)slot_bytes);
    p->slots = (uint8_t *)pran_alloc_aligned((size_t)p->cap * (size_t)p->slot_bytes, 64);
    p->gens  = (uint32_t *)pran_alloc_aligned((size_t)p->cap * sizeof(uint32_t), 64);
    p->alive = (uint8_t *)pran_alloc_aligned((size_t)p->cap * sizeof(uint8_t), 64);
    p->free_deque = (uint32_t *)pran_alloc_aligned((size_t)p->cap * sizeof(uint32_t), 64);
    for (int64_t i = 0; i < capacity; i++) {
        p->gens[i] = 1;
        p->alive[i] = 0;
        p->free_deque[i] = (uint32_t)i;
    }
    p->dq_head = 0;
    p->dq_tail = 0;
    p->dq_count = capacity;
    p->live = 0;
    return p;
}

int64_t pran_pool_alloc(void *pp) {
    PranDequePool *p = (PranDequePool *)pp;
    if (!p || p->dq_count == 0) return -1;
    uint32_t idx = p->free_deque[p->dq_head];
    p->dq_head = (p->dq_head + 1) % p->cap;
    p->dq_count--;
    p->alive[idx] = 1;
    p->live++;
    uint32_t gen = p->gens[idx];
    return ((int64_t)gen << 32) | (int64_t)idx;
}

static bool pool_handle_valid(const PranDequePool *p, int64_t handle, uint32_t *out_idx) {
    if (!p || handle < 0) return false;
    uint32_t idx = (uint32_t)(handle & 0xFFFFFFFFLL);
    uint32_t gen = (uint32_t)((uint64_t)handle >> 32);
    if ((int64_t)idx >= p->cap) return false;
    if (!p->alive[idx] || p->gens[idx] != gen) return false;
    *out_idx = idx;
    return true;
}

int64_t pran_pool_free(void *pp, int64_t handle) {
    PranDequePool *p = (PranDequePool *)pp;
    uint32_t idx = 0;
    if (!pool_handle_valid(p, handle, &idx)) {
        return -1;
    }
    p->alive[idx] = 0;
    p->gens[idx]++;
    if (p->gens[idx] == 0) p->gens[idx] = 1;
    p->free_deque[p->dq_tail] = idx;
    p->dq_tail = (p->dq_tail + 1) % p->cap;
    p->dq_count++;
    p->live--;
    return 0;
}

int64_t pran_pool_get_i64(void *pp, int64_t handle, int64_t field_off) {
    PranDequePool *p = (PranDequePool *)pp;
    uint32_t idx = 0;
    if (!pool_handle_valid(p, handle, &idx)) return -1;
    if (field_off < 0 || field_off + 8 > p->slot_bytes) return -1;
    int64_t val = 0;
    memcpy(&val, p->slots + (size_t)idx * (size_t)p->slot_bytes + (size_t)field_off, sizeof(int64_t));
    return val;
}

int64_t pran_pool_set_i64(void *pp, int64_t handle, int64_t field_off, int64_t val) {
    PranDequePool *p = (PranDequePool *)pp;
    uint32_t idx = 0;
    if (!pool_handle_valid(p, handle, &idx)) return -1;
    if (field_off < 0 || field_off + 8 > p->slot_bytes) return -1;
    memcpy(p->slots + (size_t)idx * (size_t)p->slot_bytes + (size_t)field_off, &val, sizeof(int64_t));
    return 0;
}

int64_t pran_pool_live(void *pp) {
    PranDequePool *p = (PranDequePool *)pp;
    return p ? p->live : 0;
}

void pran_pool_destroy(void *pp) {
    PranDequePool *p = (PranDequePool *)pp;
    if (!p) return;
    pran_aligned_free_raw(p->slots);
    pran_aligned_free_raw(p->gens);
    pran_aligned_free_raw(p->alive);
    pran_aligned_free_raw(p->free_deque);
    pran_aligned_free_raw(p);
}

/* ========================================================================= */
/* 13. Safe Cache-Line-Padded SPSC Channel (PranChannel)                     */
/* ========================================================================= */

typedef struct {
    int64_t *buf;
    int64_t  cap;
    int64_t  mask;
    _Alignas(64) volatile int64_t head;
    _Alignas(64) volatile int64_t tail;
} PranChannel;

static int64_t next_pow2_i64(int64_t x) {
    int64_t p = 1;
    while (p < x) p <<= 1;
    return p < 16 ? 16 : p;
}

void *pran_chan_new(int64_t capacity) {
    PranChannel *c = (PranChannel *)pran_alloc_aligned(sizeof(PranChannel), 64);
    c->cap = next_pow2_i64(capacity > 0 ? capacity : 1024);
    c->mask = c->cap - 1;
    c->buf = (int64_t *)pran_alloc_aligned((size_t)c->cap * sizeof(int64_t), 64);
    c->head = 0;
    c->tail = 0;
    return c;
}

int64_t pran_chan_send(void *cp, int64_t val) {
    PranChannel *c = (PranChannel *)cp;
    if (!c) return -1;
    int64_t h = c->head;
    while (h - __atomic_load_n(&c->tail, __ATOMIC_ACQUIRE) >= c->cap) {
        pran_cpu_pause();
    }
    c->buf[h & c->mask] = val;
    __atomic_store_n(&c->head, h + 1, __ATOMIC_RELEASE);
    return 0;
}

int64_t pran_chan_try_recv(void *cp, int64_t *out_val) {
    PranChannel *c = (PranChannel *)cp;
    if (!c || !out_val) return 0;
    int64_t t = c->tail;
    if (__atomic_load_n(&c->head, __ATOMIC_ACQUIRE) <= t) {
        return 0;
    }
    *out_val = c->buf[t & c->mask];
    __atomic_store_n(&c->tail, t + 1, __ATOMIC_RELEASE);
    return 1;
}

int64_t pran_chan_recv(void *cp) {
    PranChannel *c = (PranChannel *)cp;
    if (!c) return -1;
    int64_t t = c->tail;
    while (__atomic_load_n(&c->head, __ATOMIC_ACQUIRE) <= t) {
        pran_cpu_pause();
    }
    int64_t val = c->buf[t & c->mask];
    __atomic_store_n(&c->tail, t + 1, __ATOMIC_RELEASE);
    return val;
}

void pran_chan_destroy(void *cp) {
    PranChannel *c = (PranChannel *)cp;
    if (!c) return;
    pran_aligned_free_raw(c->buf);
    pran_aligned_free_raw(c);
}

/* ========================================================================= */
/* 14. std.net: TCP + epoll / blocking networking (SO_REUSEPORT ready)       */
/* ========================================================================= */

static void pran_net_set_nb(pran_sock_t fd) {
#ifdef _WIN32
    u_long mode = 1;
    ioctlsocket(fd, FIONBIO, &mode);
    int one = 1;
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, (int)sizeof(one));
#else
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl >= 0) fcntl(fd, F_SETFL, fl | O_NONBLOCK);
    int one = 1;
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
#endif
}

int64_t pran_net_listen(int64_t port) {
    pran_ensure_winsock();
    pran_sock_t fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd == PRAN_INVALID_SOCK) return -1;
    int one = 1;
#ifdef _WIN32
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, (int)sizeof(one));
#else
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
#ifdef SO_REUSEPORT
    setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &one, sizeof(one));
#endif
#endif
    pran_net_set_nb(fd);
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)port);
    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) { pran_sock_close(fd); return -1; }
    if (listen(fd, 512) < 0) { pran_sock_close(fd); return -1; }
    return (int64_t)fd;
}

int64_t pran_net_accept(int64_t lfd) {
    pran_sock_t cfd = accept((pran_sock_t)lfd, NULL, NULL);
    if (cfd == PRAN_INVALID_SOCK) return -1;
    pran_net_set_nb(cfd);
    return (int64_t)cfd;
}

int64_t pran_net_epoll_create(void) {
#ifdef __linux__
    return (int64_t)epoll_create1(0);
#else
    return -1;
#endif
}

int64_t pran_net_epoll_add(int64_t epfd, int64_t fd) {
#ifdef __linux__
    struct epoll_event ev;
    ev.events = EPOLLIN;
    ev.data.fd = (int)fd;
    return (int64_t)epoll_ctl((int)epfd, EPOLL_CTL_ADD, (int)fd, &ev);
#else
    (void)epfd; (void)fd;
    return -1;
#endif
}

int64_t pran_net_epoll_wait(int64_t epfd, int64_t *out_fds, int64_t max_ev) {
#ifdef __linux__
    struct epoll_event evs[64];
    int cap = max_ev > 64 ? 64 : (int)max_ev;
    int n = epoll_wait((int)epfd, evs, cap, 50);
    for (int i = 0; i < n; i++) out_fds[i] = (int64_t)evs[i].data.fd;
    return (int64_t)n;
#else
    (void)epfd; (void)out_fds; (void)max_ev;
    return -1;
#endif
}

int64_t pran_net_read(int64_t fd, uint8_t *buf, int64_t cap) {
#ifdef _WIN32
    return (int64_t)recv((pran_sock_t)fd, (char *)buf, (int)cap, 0);
#else
    return (int64_t)recv((int)fd, buf, (size_t)cap, 0);
#endif
}

int64_t pran_net_write(int64_t fd, const uint8_t *buf, int64_t len) {
#ifdef _WIN32
    return (int64_t)send((pran_sock_t)fd, (const char *)buf, (int)len, 0);
#else
#ifdef MSG_NOSIGNAL
    return (int64_t)send((int)fd, buf, (size_t)len, MSG_NOSIGNAL);
#else
    return (int64_t)send((int)fd, buf, (size_t)len, 0);
#endif
#endif
}

void pran_net_close(int64_t fd) {
    pran_sock_close((pran_sock_t)fd);
}

int64_t pran_net_listen_blocking(int64_t port) {
    pran_ensure_winsock();
    pran_sock_t fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd == PRAN_INVALID_SOCK) return -1;
    int one = 1;
#ifdef _WIN32
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, (int)sizeof(one));
#else
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
#ifdef SO_REUSEPORT
    setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, &one, sizeof(one));
#endif
#endif
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons((uint16_t)port);
    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) { pran_sock_close(fd); return -1; }
    if (listen(fd, 512) < 0) { pran_sock_close(fd); return -1; }
    return (int64_t)fd;
}

int64_t pran_net_accept_blocking(int64_t lfd) {
    pran_sock_t cfd = accept((pran_sock_t)lfd, NULL, NULL);
    if (cfd == PRAN_INVALID_SOCK) return -1;
    int one = 1;
#ifdef _WIN32
    setsockopt(cfd, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, (int)sizeof(one));
#else
    setsockopt(cfd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
#endif
    return (int64_t)cfd;
}

/* ========================================================================= */
/* 15. v0.2 stdlib OS shims: fs, env, process, stdio, str, sync, mem, math   */
/* ========================================================================= */

int64_t pran_fs_write_string(const char *path, const char *data, int64_t len) {
    if (!path) return -1;
    FILE *f = fopen(path, "wb");
    if (!f) return -1;
    size_t n = (len >= 0) ? (size_t)len : (data ? strlen(data) : 0);
    size_t w = (n > 0 && data) ? fwrite(data, 1, n, f) : 0;
    fclose(f);
    return (w == n) ? (int64_t)w : -1;
}

int64_t pran_fs_append_string(const char *path, const char *data, int64_t len) {
    if (!path) return -1;
    FILE *f = fopen(path, "ab");
    if (!f) return -1;
    size_t n = (len >= 0) ? (size_t)len : (data ? strlen(data) : 0);
    size_t w = (n > 0 && data) ? fwrite(data, 1, n, f) : 0;
    fclose(f);
    return (w == n) ? (int64_t)w : -1;
}

int64_t pran_fs_exists(const char *path) {
    if (!path || !path[0]) return 0;
#ifdef _WIN32
    return (GetFileAttributesA(path) != INVALID_FILE_ATTRIBUTES) ? 1 : 0;
#else
    return (access(path, F_OK) == 0) ? 1 : 0;
#endif
}

int64_t pran_fs_remove(const char *path) {
    if (!path || !path[0]) return -1;
    return (remove(path) == 0) ? 0 : -1;
}

int64_t pran_fs_mkdir(const char *path) {
    if (!path || !path[0]) return -1;
#ifdef _WIN32
    return (_mkdir(path) == 0 || errno == EEXIST) ? 0 : -1;
#else
    return (mkdir(path, 0755) == 0 || errno == EEXIST) ? 0 : -1;
#endif
}

const char *pran_env_get(const char *key) {
    if (!key || !key[0]) return "";
    const char *v = getenv(key);
    return v ? v : "";
}

int64_t pran_env_has(const char *key) {
    if (!key || !key[0]) return 0;
    return getenv(key) ? 1 : 0;
}

int64_t pran_env_cwd(char *buf, int64_t cap) {
    if (!buf || cap <= 1) return -1;
#ifdef _WIN32
    if (!_getcwd(buf, (int)cap)) return -1;
#else
    if (!getcwd(buf, (size_t)cap)) return -1;
#endif
    return (int64_t)strlen(buf);
}

void pran_process_exit(int64_t code) {
    exit((int)code);
}

int64_t pran_process_exec(const char *cmd) {
    if (!cmd) return -1;
    return (int64_t)system(cmd);
}

void pran_eprint_str(const char *s) {
    if (s) fputs(s, stderr);
}

void pran_eprint_nl(void) {
    fputc('\n', stderr);
    fflush(stderr);
}

void pran_stdout_flush(void) {
    fflush(stdout);
}

int64_t pran_stdin_read_line(char *buf, int64_t cap) {
    if (!buf || cap <= 1) return -1;
    if (!fgets(buf, (int)cap, stdin)) return -1;
    return (int64_t)strlen(buf);
}

int64_t pran_str_len(const char *s) {
    return s ? (int64_t)strlen(s) : 0;
}

int64_t pran_str_eq(const char *a, const char *b) {
    if (a == b) return 1;
    if (!a || !b) return 0;
    return strcmp(a, b) == 0 ? 1 : 0;
}

int64_t pran_i64_to_str(int64_t val, char *buf, int64_t cap) {
    if (!buf || cap <= 0) return -1;
    int n = snprintf(buf, (size_t)cap, "%lld", (long long)val);
    if (n < 0 || n >= cap) return -1;
    return (int64_t)n;
}

void *pran_mutex_new(void) {
#ifdef _WIN32
    CRITICAL_SECTION *cs = (CRITICAL_SECTION *)malloc(sizeof(CRITICAL_SECTION));
    if (!cs) return NULL;
    InitializeCriticalSection(cs);
    return cs;
#else
    pthread_mutex_t *m = (pthread_mutex_t *)malloc(sizeof(pthread_mutex_t));
    if (!m) return NULL;
    pthread_mutex_init(m, NULL);
    return m;
#endif
}

void pran_mutex_lock(void *m) {
    if (!m) return;
#ifdef _WIN32
    EnterCriticalSection((CRITICAL_SECTION *)m);
#else
    pthread_mutex_lock((pthread_mutex_t *)m);
#endif
}

void pran_mutex_unlock(void *m) {
    if (!m) return;
#ifdef _WIN32
    LeaveCriticalSection((CRITICAL_SECTION *)m);
#else
    pthread_mutex_unlock((pthread_mutex_t *)m);
#endif
}

void pran_mutex_destroy(void *m) {
    if (!m) return;
#ifdef _WIN32
    DeleteCriticalSection((CRITICAL_SECTION *)m);
    free(m);
#else
    pthread_mutex_destroy((pthread_mutex_t *)m);
    free(m);
#endif
}

int64_t pran_atomic_fetch_add(volatile int64_t *addr, int64_t delta) {
    if (!addr) return 0;
    return __atomic_fetch_add(addr, delta, __ATOMIC_SEQ_CST);
}

void pran_mem_copy(void *dst, const void *src, int64_t n) {
    if (!dst || !src || n <= 0) return;
    memmove(dst, src, (size_t)n);
}

void pran_mem_zero(void *dst, int64_t n) {
    if (!dst || n <= 0) return;
    memset(dst, 0, (size_t)n);
}

int64_t pran_mem_eq(const void *a, const void *b, int64_t n) {
    if (n <= 0) return 1;
    if (!a || !b) return 0;
    return memcmp(a, b, (size_t)n) == 0 ? 1 : 0;
}

double pran_math_pow(double a, double b) { return pow(a, b); }
double pran_math_exp(double x) { return exp(x); }
double pran_math_log(double x) { return log(x); }
double pran_math_floor(double x) { return floor(x); }
double pran_math_ceil(double x) { return ceil(x); }

int64_t pran_rand_os_seed(void) {
#ifdef _WIN32
    LARGE_INTEGER c;
    QueryPerformanceCounter(&c);
    uint64_t s = (uint64_t)c.QuadPart ^ ((uint64_t)GetCurrentProcessId() << 32) ^ (uint64_t)GetTickCount64();
    s ^= s >> 30;
    s *= 0xbf58476d1ce4e5b9ULL;
    s ^= s >> 27;
    s *= 0x94d049bb133111ebULL;
    s ^= s >> 31;
    return (int64_t)s;
#else
    uint64_t s = 0;
    FILE *f = fopen("/dev/urandom", "rb");
    if (f) {
        size_t r = fread(&s, 1, sizeof(s), f);
        fclose(f);
        if (r == sizeof(s) && s != 0) return (int64_t)s;
    }
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    s = ((uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec) ^ ((uint64_t)getpid() << 32);
    return (int64_t)s;
#endif
}
