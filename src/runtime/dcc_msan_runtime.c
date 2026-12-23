/*
 * dcc_msan_runtime.c — `-fsanitize=memory` 的运行时（dcc 自有 ABI）。
 *
 * 为什么要自带：MemorySanitizer 没有可复用的系统库。gcc 不实现 MSan；clang 的
 * `libclang_rt.msan` 走的是「IR 层直接访问 shadow + `__msan_warning`」，而 dcc 的
 * 插桩发的是 `__msan_check_load_N` / `__msan_check_store_N` / `__msan_poison`。
 * 符号集不同，靠 `-fsanitize=memory` 让宿主 cc 自己找库是找不到的（见
 * `driver.rs::sanitizer_link_deps` 的 msan 分支与 docs/reference/support_features.md）。
 *
 * ABI（由 `src/sanitizer.rs` 发射，签名固定，改了要两边一起改）：
 *   void __msan_init(void);                        TU 入口调用一次
 *   void __msan_func_entry(void);                  每个函数入口
 *   void __msan_poison(void *addr, size_t n);      未初始化局部变量的声明处
 *   void __msan_unpoison(void *addr, size_t n);
 *   void __msan_check_load_1/2/4/8/16(void *addr); 读之前检查
 *   void __msan_check_store_1/2/4/8/16(void *addr);写之前**标记为已初始化**
 *
 * 语义约定：shadow 的 1 位表示「该字节尚未被初始化」。默认全 0（已初始化），
 * 只有 `__msan_poison` 显式打标的地方才可能是 poison —— 这与 dcc 的插桩能力
 * 一致（dcc 不做栈帧级 shadow 传播，所以没有 origin tracking，也不跟踪
 * 位级/字段级精度）。
 *
 * 存储：按 8 字节块做开放寻址哈希（key = addr >> 3），每槽一位图覆盖 8 字节。
 * 未命中的块视为已初始化，所以不需要按地址空间预留 shadow。表满时淘汰探测
 * 起点所在的槽而不是崩溃——测漏比误报安全（误报会让正常程序直接退出）。
 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define MSAN_BLOCK 8u
#define MSAN_SLOTS (1u << 20) /* 1M 个 8B 块 = 8 MiB 活跃对象 */
#define MSAN_PROBE 64u

typedef struct {
    uint64_t key; /* addr >> 3，0 表示空槽 */
    uint8_t bits; /* bit i ⇒ 该块第 i 字节未初始化 */
} msan_slot;

static msan_slot *shadow;
static int msan_ready;

static void msan_die(const char *what) {
    fprintf(stderr, "==%d==MemorySanitizer: %s\n", (int)getpid(), what);
    _exit(1);
}

void __msan_init(void) {
    if (msan_ready)
        return;
    shadow = (msan_slot *)calloc(MSAN_SLOTS, sizeof(msan_slot));
    if (!shadow)
        msan_die("cannot allocate shadow memory");
    msan_ready = 1;
}

void __msan_func_entry(void) {
    /* 帧级 shadow 需要编译器在栈上打标；dcc 只对显式局部变量发 poison，
     * 这里保持为空实现，仅维持 ABI。 */
}

static msan_slot *msan_slot_for(uint64_t key, int create) {
    uint32_t h = (uint32_t)((key * 0x9E3779B97F4A7C15ull) >> 40) & (MSAN_SLOTS - 1);
    uint32_t slot = h;
    for (unsigned i = 0; i < MSAN_PROBE; i++) {
        msan_slot *s = &shadow[slot];
        if (s->key == key)
            return s;
        if (s->key == 0) {
            if (!create)
                return NULL;
            s->key = key;
            return s;
        }
        slot = (slot + 1) & (MSAN_SLOTS - 1);
    }
    if (!create)
        return NULL;
    /* 表满：覆盖探测起点。宁可漏报一次，也不让插桩过的程序跑不起来。 */
    shadow[h].key = key;
    shadow[h].bits = 0;
    return &shadow[h];
}

static void msan_poison_range(uintptr_t addr, size_t n, int poison) {
    if (!msan_ready)
        __msan_init();
    while (n) {
        uint64_t key = (uint64_t)(addr >> 3);
        uint8_t bit = (uint8_t)(1u << (addr & 7));
        msan_slot *s = msan_slot_for(key, poison);
        if (s) {
            if (poison)
                s->bits |= bit;
            else
                s->bits &= (uint8_t)~bit;
        }
        addr++;
        n--;
    }
}

void __msan_poison(void *addr, size_t n) {
    msan_poison_range((uintptr_t)addr, n, 1);
}

void __msan_unpoison(void *addr, size_t n) {
    msan_poison_range((uintptr_t)addr, n, 0);
}

static void msan_report(uintptr_t addr) {
    fprintf(stderr, "==%d==WARNING: MemorySanitizer: use-of-uninitialized-value\n",
            (int)getpid());
    fprintf(stderr, "    #0 0x%lx (uninitialized bytes read from here)\n",
            (unsigned long)addr);
    fflush(stderr);
    _exit(1);
}

static void msan_check(uintptr_t addr, size_t n) {
    if (!msan_ready)
        __msan_init();
    for (size_t i = 0; i < n; i++) {
        uintptr_t a = addr + i;
        msan_slot *s = msan_slot_for((uint64_t)(a >> 3), 0);
        if (s && (s->bits & (uint8_t)(1u << (a & 7))))
            msan_report(addr);
    }
}

void __msan_check_load_1(void *addr) { msan_check((uintptr_t)addr, 1); }
void __msan_check_load_2(void *addr) { msan_check((uintptr_t)addr, 2); }
void __msan_check_load_4(void *addr) { msan_check((uintptr_t)addr, 4); }
void __msan_check_load_8(void *addr) { msan_check((uintptr_t)addr, 8); }
void __msan_check_load_16(void *addr) { msan_check((uintptr_t)addr, 16); }

/* store 的语义是「写入之后这段内存就是已初始化的」：清掉 shadow 位。
 * 它在赋值表达式之前被调用（`Comma{check, assign}`），与写入顺序不冲突。 */
void __msan_check_store_1(void *addr) { msan_poison_range((uintptr_t)addr, 1, 0); }
void __msan_check_store_2(void *addr) { msan_poison_range((uintptr_t)addr, 2, 0); }
void __msan_check_store_4(void *addr) { msan_poison_range((uintptr_t)addr, 4, 0); }
void __msan_check_store_8(void *addr) { msan_poison_range((uintptr_t)addr, 8, 0); }
void __msan_check_store_16(void *addr) { msan_poison_range((uintptr_t)addr, 16, 0); }
