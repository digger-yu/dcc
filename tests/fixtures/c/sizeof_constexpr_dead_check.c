/*
 * `sizeof` 常量表达式与 FORTIFY 死支折叠（内核
 * security/selinux/ss/ebitmap.c 的 ebitmap_equal() 形状）。
 *
 * 内核 include/linux/fortify-string.h 的 memcmp() 是 __always_inline：
 *
 *     const size_t p_size = __struct_size(p);   // __builtin_dynamic_object_size(p, 0)
 *     const size_t q_size = __struct_size(q);
 *     if (__builtin_constant_p(size)) {
 *             if (__compiletime_lessthan(p_size, size)) __read_overflow();
 *             if (__compiletime_lessthan(q_size, size)) __read_overflow2();
 *     }
 *     ...
 *
 * 调用点传的是 `EBITMAP_SIZE / 8`，展开后含
 * `(52 / sizeof(unsigned long)) * 64 / 8`。这里的 `sizeof` 让表达式在 AST 层
 * 折不成 Int（`fold_expr` 曾没有 sizeof 臂）；而 `__builtin_constant_p(size)`
 * 由 const_eval 判成 1、`p_size`/`q_size` 又都是 SIZE_MAX。于是
 * `p_size < size` 被当成运行时比较，`__read_overflow*`（只有声明、没有定义的
 * `__compiletime_error` 桩）被发射 ⇒ `LD vmlinux` 报 undefined reference。
 * gcc 在 fold-const 就把整条式子折成常量假，一处引用都不留。
 *
 * 判据：产物里不允许出现两个桩的 undefined 引用（与 gcc 对照一致）。
 */
typedef __SIZE_TYPE__ size_word;

extern void link_error_stub(void);
extern void read_overflow_stub(void);

struct ebitmap_node {
        struct ebitmap_node *next;
        unsigned long maps[(64 - sizeof(void *) - sizeof(unsigned int)) /
                           sizeof(unsigned long)];
        unsigned int startbit;
};

static __inline__ __attribute__((always_inline))
int memcmp_chk(const void *p, const void *q, size_word size)
{
        const size_word p_size = __builtin_dynamic_object_size(p, 0);
        const size_word q_size = __builtin_dynamic_object_size(q, 0);

        if (__builtin_constant_p(size)) {
                if (__builtin_constant_p(p_size < size) && p_size < size)
                        link_error_stub();
                if (__builtin_constant_p(q_size < size) && q_size < size)
                        read_overflow_stub();
        }
        return 0;
}

int cmp_nodes(const struct ebitmap_node *a, const struct ebitmap_node *b)
{
        return memcmp_chk(a->maps, b->maps,
                          (52 / sizeof(unsigned long)) * 64 / 8);
}
