/* m27_attr_ifunc.c - __attribute__((ifunc)) IFUNC 符号表验证 */
/* 验证: IFUNC 符号类型应为 STT_GNU_IFUNC, 解析器符号存在 */

/* 🔴 `D828`：解析器体里用的那一枚名字要在**它之前**声明（宿主 gcc 15.3.0 按位置问名字查找：
   旧形把 `default_impl` 写在解析器之后 ⇒ gcc `‘default_impl’ undeclared (first use in this function)`、
   `rc=1` 不落产物。本夹具要验的是符号表形状，不是名字查找 ⇒ 按 gcc 的形状补一枚前置声明。） */
int default_impl(void);

/* IFUNC 解析器 */
static void *resolve_ifunc(void) {
    return (void *)default_impl;
}

/* IFUNC 实现 */
int default_impl(void) {
    return 1;
}

/* IFUNC 声明 */
int ifunc_func(void) __attribute__((ifunc("resolve_ifunc")));

int main(void) {
    int r = ifunc_func();
    if (r != 1 && r != 2) return 1;
    return 0;
}
