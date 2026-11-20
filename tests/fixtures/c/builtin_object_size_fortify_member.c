/*
 * 脱离内核头文件的 FORTIFY memcpy 判据夹具（内核
 * arch/x86/kernel/cpu/topology_common.c 的 cpu_init_topology() 形状）：
 *
 *     struct x86_topology_system { unsigned int dom_shifts[7]; ... };
 *     struct x86_topology_system x86_topo_system;
 *     memcpy(x86_topo_system.dom_shifts, tscan.dom_shifts,
 *            sizeof(x86_topo_system.dom_shifts));
 *
 * include/linux/fortify-string.h 的 fortify_memcpy_chk() 末尾是
 * "field-spanning write" 的运行时判据：
 *
 *     if (p_size_field != SIZE_MAX && p_size != p_size_field &&
 *         p_size_field < size)
 *             return true;      // fortify_warn_once() -> WARN
 *
 * 对上面的 memcpy（size == 28）：
 *   p_size       = __builtin_object_size(g.dom_shifts, 0) = 56（整个全局对象剩余大小）
 *   p_size_field = __builtin_object_size(g.dom_shifts, 1) = 28（成员数组本身）
 * 第三项 28 < 28 为假，检查必须整段折掉、不得发出 warn 桩。
 *
 * dcc 曾把「数组成员」的 mode 1 答成元素大小 4：4 < 28 为真，warn 桩被发出。
 * 内核里这条 WARN 在 IDT 尚未能解码 __WARN_trap 的极早期（cpu_init_topology
 * 在 copy_bootdata 之后不久）触发 ud1 → 早期 #UD 处理失败 → 启动死掉。
 *
 * 第二个形状（kernel/printk/printk_ringbuffer.c 的 prb_read）：
 *
 *     memcpy(r->info, info, sizeof(*(r->info)));
 *
 * `r->info` 是**指针成员**，它的值不是对象：gcc 对 mode 0/1 都答 (size_t)-1。
 * dcc 曾答成指针本身的大小 8，于是 8 < 112 让 panic 判据成立（runtime
 * fortify_panic → __fortify_report → WARN → 早期 #UD 处理失败）。取地址
 * （`&r->info`）时才有 8 字节的「指针对象」大小可言。
 */
typedef __SIZE_TYPE__ size_word;

struct topo {
        unsigned int dom_shifts[7];
        unsigned int dom_size[7];
};

struct topo topo_sys;

struct pinfo {
        unsigned long a[14];
};

struct prec {
        struct pinfo *info;
        char buf[64];
        unsigned int n;
};

extern void fortify_warn_stub(void);
extern void fortify_panic_stub(void);

#define SIZE_MAX_W ((size_word)-1)

static int fortify_memcpy_chk(size_word size, size_word p_size,
                              size_word p_size_field)
{
        if (p_size != SIZE_MAX_W && p_size < size) {
                fortify_panic_stub();
                return 1;
        }
        if (p_size_field != SIZE_MAX_W && p_size != p_size_field &&
            p_size_field < size) {
                fortify_warn_stub();
                return 2;
        }
        return 0;
}

void copy_topo_shifts(const unsigned int *src)
{
        if (fortify_memcpy_chk(sizeof(topo_sys.dom_shifts),
                               __builtin_object_size(topo_sys.dom_shifts, 0),
                               __builtin_object_size(topo_sys.dom_shifts, 1)))
                fortify_panic_stub();
        (void)src;
}

void copy_rec_info(struct prec *r, const struct pinfo *info)
{
        if (fortify_memcpy_chk(sizeof(struct pinfo),
                               __builtin_dynamic_object_size(r->info, 0),
                               __builtin_dynamic_object_size(r->info, 1)))
                fortify_panic_stub();
        (void)info;
}

void copy_rec_info_addr(struct prec *r)
{
        /* 取地址时指针对象本身才有 8 字节大小；size == 8 不应触发任何判据。 */
        if (fortify_memcpy_chk(sizeof(r->info),
                               __builtin_object_size(&r->info, 0),
                               __builtin_object_size(&r->info, 1)))
                fortify_panic_stub();
}
