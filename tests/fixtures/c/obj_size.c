/* __builtin_object_size FORTIFY 模式：数组/结构体成员
 *
 * 期望值与 gcc 13 -O2 实测一致：
 *   - `char buf[16]` 的 mode 1 是**整个数组**（16），不是元素大小 1
 *     （`buf` 退化到 `&buf[0]` 后最近包围子对象仍是数组本身）；
 *   - 本地 `struct pkt p` 的 `p.data` 的 mode 0 是整个结构体（12），
 *     mode 1 才是数组成员（8）。
 *   - **全局** `struct topo gtopo` 的数组成员 `dom_shifts[7]`（28 字节）：
 *     mode 0 是整个全局对象的剩余大小（56），mode 1 是数组本身（28），
 *     绝不能被答成元素大小 4 —— 内核 `cpu_init_topology()` 的
 *     `memcpy(x86_topo_system.dom_shifts, …, sizeof(...))` 就是这个形状，
 *     答成 4 会让 FORTIFY 的 field-spanning 判据（4 < 28）成立，
 *     在 IDT 还不能解码 `__WARN_trap` 的极早期发出 WARN → 启动死。
 *     内核走的是 `__builtin_dynamic_object_size`，这里两种 builtin 都验。
 */
struct pkt {
        char data[8];
        int len;
};

struct topo {
        unsigned int dom_shifts[7];
        unsigned int dom_size[7];
};

struct topo gtopo;

struct inner {
        int a;
};

struct outer {
        struct inner *p;
        char buf[16];
        int x;
};

struct outer gout;

int main(void) {
        struct pkt p;
        char buf[16];
        if (__builtin_object_size(buf, 1) != 16) {
                return 1;
        }
        if (__builtin_object_size(buf, 0) != 16) {
                return 2;
        }
        if (__builtin_object_size(p.data, 0) != 12) {
                return 3;
        }
        if (__builtin_object_size(p.data, 1) != 8) {
                return 6;
        }
        if (__builtin_object_size(&p.len, 0) != 4) {
                return 4;
        }
        if (__builtin_object_size(&p.len, 1) != 4) {
                return 5;
        }
        if (__builtin_object_size(gtopo.dom_shifts, 0) != 56) {
                return 7;
        }
        if (__builtin_object_size(gtopo.dom_shifts, 1) != 28) {
                return 8;
        }
        if (__builtin_dynamic_object_size(gtopo.dom_shifts, 0) != 56) {
                return 9;
        }
        if (__builtin_dynamic_object_size(gtopo.dom_shifts, 1) != 28) {
                return 10;
        }
        /* 指针成员的值不是对象：gcc 对 mode 0/1 都答 (size_t)-1。
         * 答成 8（指针本身大小）会让 `memcpy(r->info, …, 112)` 的
         * FORTIFY 判据 `p_size_field < size` 成立 → 早期启动 WARN。 */
        if (__builtin_object_size(gout.p, 0) != (__SIZE_TYPE__)-1) {
                return 11;
        }
        if (__builtin_object_size(gout.p, 1) != (__SIZE_TYPE__)-1) {
                return 12;
        }
        if (__builtin_dynamic_object_size(gout.p, 0) != (__SIZE_TYPE__)-1) {
                return 13;
        }
        if (__builtin_dynamic_object_size(gout.p, 1) != (__SIZE_TYPE__)-1) {
                return 14;
        }
        /* 真正取地址时，指针对象本身才有大小：&gout.p 的 mode 0 是整
         * 个全局对象（32），mode 1 是指针成员（8）。 */
        if (__builtin_object_size(&gout.p, 0) != 32) {
                return 15;
        }
        if (__builtin_object_size(&gout.p, 1) != 8) {
                return 16;
        }
        return 0;
}
