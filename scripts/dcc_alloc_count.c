/* scripts/dcc_alloc_count.c —— `LD_PRELOAD` 版分配计数器（只读诊断）。
 *
 * 为什么需要它：报告 §8.22 要把「编译器慢」拆成「分配更多」还是「每次分配更贵」，
 * `perf` 只能给时间占比，给不出次数与字节；`DCC_BIG_ALLOC_TRACE` 只看 ≥ 阈值的大块。
 * 这里拦 malloc/calloc/realloc/free，按尺寸分类累计调用数与请求字节，进程退出时
 * （析构函数）一次性写到 `$DCC_ALLOC_OUT`。不参与任何判据、不改产物字节。
 *
 * 注意：转发用 glibc 的 `__libc_malloc` 等内部符号，**不要**用 `dlsym(RTLD_NEXT)`
 * ——后者自己要分配，会在构造期重入本文件。
 *
 * 用法见 scripts/dcc_alloc_count.sh。
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <stdatomic.h>

extern void *__libc_malloc(size_t);
extern void *__libc_calloc(size_t, size_t);
extern void *__libc_realloc(void *, size_t);
extern void __libc_free(void *);

#define NB 16
static const size_t edges[NB] = {16, 32, 64, 128, 256, 512, 1024, 2048, 4096,
                                 8192, 16384, 32768, 65536, 131072, 1048576, 0};
static _Atomic unsigned long long calls[NB], bytes[NB];
static _Atomic unsigned long long frees_n, realloc_n;
static _Atomic unsigned long long total_calls, total_bytes;
static int on;

static int cls(size_t n)
{
    for (int i = 0; i < NB; i++)
        if (edges[i] == 0 || n <= edges[i])
            return i;
    return NB - 1;
}

static void note(size_t n)
{
    if (!on)
        return;
    int c = cls(n);
    atomic_fetch_add(&calls[c], 1);
    atomic_fetch_add(&bytes[c], (unsigned long long)n);
    atomic_fetch_add(&total_calls, 1);
    atomic_fetch_add(&total_bytes, (unsigned long long)n);
}

void *malloc(size_t n) { note(n); return __libc_malloc(n); }
void *calloc(size_t a, size_t b) { note(a * b); return __libc_calloc(a, b); }
void *realloc(void *p, size_t n)
{
    note(n);
    atomic_fetch_add(&realloc_n, 1);
    return __libc_realloc(p, n);
}
void free(void *p)
{
    if (on)
        atomic_fetch_add(&frees_n, 1);
    __libc_free(p);
}

__attribute__((destructor)) static void dump(void)
{
    const char *out = getenv("DCC_ALLOC_OUT");
    if (!out)
        return;
    FILE *f = fopen(out, "a");
    if (!f)
        return;
    fprintf(f, "TOTAL calls=%llu bytes=%llu frees=%llu reallocs=%llu\n",
            total_calls, total_bytes, frees_n, realloc_n);
    for (int i = 0; i < NB; i++)
        fprintf(f, "  <=%8zu  calls=%12llu bytes=%14llu\n",
                edges[i] ? edges[i] : 999999999, calls[i], bytes[i]);
    fclose(f);
}

__attribute__((constructor)) static void init(void) { on = 1; }
