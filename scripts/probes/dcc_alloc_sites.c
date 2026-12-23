/* scripts/probes/dcc_alloc_sites.c —— 小分配（默认 <=16B）的调用点归因（只读诊断）。
 *
 * 目的：dcc_alloc_count 的直方图显示 <=16B 的分配占约 50% 的 malloc 次数，
 * 但不知道它们来自哪里。本拦截器按调用栈采样，输出「频次 + 栈帧」，
 * 再由 dcc_alloc_sites.sh 用 addr2line 符号化。
 *
 * 口径纪律：
 *   - 只采样，不做完整记录；DCC_SITE_RATE 控制每 N 次小分配采一次。
 *   - 自身不得分配：调用栈缓冲区、哈希表全是静态内存；backtrace 可能
 *     首次调用时惰性分配，用 in_probe 重入保护挡掉。
 *   - 转发仍用 glibc 的 __libc_* 内部符号（与 dcc_alloc_count.c 一致）。
 *
 * 环境变量：
 *   DCC_SITE_OUT   输出文件（append）
 *   DCC_SITE_MAX   只采样 <= 该字节数的分配，默认 16
 *   DCC_SITE_RATE  每 N 次采样 1 次，默认 50
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <execinfo.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern void *__libc_malloc(size_t);
extern void *__libc_calloc(size_t, size_t);
extern void *__libc_realloc(void *, size_t);
extern void __libc_free(void *);

#define NF 6
#define NE (1u << 16)

static struct ent {
    void *f[NF];
    unsigned long long n;
} tab[NE];
static _Atomic unsigned int used;
static _Atomic unsigned long long seen, sampled;
static _Atomic int in_probe;
static int on, rate;
static size_t maxsz, minsz;

static int wanted(size_t n)
{
    return on && n <= maxsz && n >= minsz;
}

static unsigned long long hashf(void *f[NF])
{
    unsigned long long h = 1469598103934665603ULL;
    for (int i = 0; i < NF; i++) {
        h ^= (unsigned long long)(size_t)f[i];
        h *= 1099511628211ULL;
        h ^= h >> 29;
    }
    return h;
}

static void record(void)
{
    if (atomic_exchange(&in_probe, 1))
        return; /* 重入：backtrace 自己分配，直接放弃本次记录 */

    unsigned long long k = atomic_fetch_add(&seen, 1);
    if (rate > 1 && (k % (unsigned long long)rate) != 0) {
        atomic_store(&in_probe, 0);
        return;
    }

    void *buf[NF];
    int got = backtrace(buf, NF);
    for (int i = got; i < NF; i++)
        buf[i] = NULL;

    unsigned long long h = hashf(buf) & (NE - 1);
    for (unsigned int probe = 0; probe < NE; probe++) {
        unsigned int idx = (unsigned int)((h + probe) & (NE - 1));
        struct ent *e = &tab[idx];
        /* 空槽：地址全 NULL 视为空（backtrace 至少给 1 帧，安全） */
        if (e->f[0] == NULL && e->n == 0) {
            for (int i = 0; i < NF; i++)
                e->f[i] = buf[i];
            e->n = 1;
            atomic_fetch_add(&used, 1);
            atomic_fetch_add(&sampled, 1);
            atomic_store(&in_probe, 0);
            return;
        }
        if (memcmp(e->f, buf, sizeof(buf)) == 0) {
            e->n++;
            atomic_fetch_add(&sampled, 1);
            atomic_store(&in_probe, 0);
            return;
        }
    }
    atomic_store(&in_probe, 0);
}

void *malloc(size_t n)
{
    if (wanted(n))
        record();
    return __libc_malloc(n);
}

void *calloc(size_t a, size_t b)
{
    if (wanted(a * b))
        record();
    return __libc_calloc(a, b);
}

void *realloc(void *p, size_t n)
{
    if (wanted(n))
        record();
    return __libc_realloc(p, n);
}

void free(void *p) { __libc_free(p); }

/* 返回 1 表示该帧属于本拦截器 .so（要跳过）。 */
static int is_self(void *a)
{
    Dl_info di;
    if (a && dladdr(a, &di) && di.dli_fname &&
        strstr(di.dli_fname, "dcc_alloc_sites"))
        return 1;
    return 0;
}

static unsigned long long off(void *a)
{
    Dl_info di;
    if (a && dladdr(a, &di) && di.dli_fbase)
        return (unsigned long long)((char *)a - (char *)di.dli_fbase);
    return 0;
}

__attribute__((destructor)) static void dump(void)
{
    const char *out = getenv("DCC_SITE_OUT");
    if (!out)
        return;
    FILE *f = fopen(out, "a");
    if (!f)
        return;
    fprintf(f, "# seen=%llu sampled=%llu entries=%u min=%zu max=%zu rate=%d\n",
            (unsigned long long)seen, (unsigned long long)sampled,
            (unsigned int)used, minsz, maxsz, rate);
    for (unsigned int i = 0; i < NE; i++) {
        if (tab[i].n == 0)
            continue;
        fprintf(f, "%llu", tab[i].n);
        for (int j = 0; j < NF; j++) {
            if (is_self(tab[i].f[j]))
                continue; /* 跳过拦截器自身的帧 */
            fprintf(f, " 0x%llx", off(tab[i].f[j]));
        }
        fputc('\n', f);
    }
    fclose(f);
}

__attribute__((constructor)) static void init(void)
{
    const char *m = getenv("DCC_SITE_MAX");
    const char *lo = getenv("DCC_SITE_MIN");
    const char *r = getenv("DCC_SITE_RATE");
    maxsz = m ? (size_t)strtoull(m, NULL, 10) : 16;
    minsz = lo ? (size_t)strtoull(lo, NULL, 10) : 0;
    rate = r ? atoi(r) : 50;
    if (rate <= 0)
        rate = 1;
    /* 预热：让 backtrace/dladdr 的一次性分配发生在采样关闭时 */
    void *warm[NF];
    in_probe = 0;
    backtrace(warm, NF);
    for (unsigned int i = 0; i < NE; i++)
        tab[i].f[0] = NULL;
    on = 1;
}
