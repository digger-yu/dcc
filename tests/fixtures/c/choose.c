/* builtin_choose.c - 验证 choose_expr + object_size + constant_p
 *
 * object_size 的期望值按 gcc 13 -O2 实测：
 *   - 完整数组/字符串字面量的 mode 1/3 是**整个对象**（数组退化到 &a[0] 后
 *     最近包围子对象仍是数组本身），不是元素大小；
 *   - `buf + 1` 按偏移扣减 → 63。 */

int main(void) {
    /* choose_expr */
    int t1 = __builtin_choose_expr(1, 100, 200);   /* 100 */
    int t2 = __builtin_choose_expr(0, 100, 200);   /* 200 */
    int t3 = __builtin_choose_expr(2 - 2, 300, 400); /* 400 */

    /* constant_p */
    int cp1 = __builtin_constant_p(42);            /* 1 */
    int cp2 = __builtin_constant_p(1 + 2);         /* 1 */
    volatile int v;
    int cp3 = __builtin_constant_p(v);             /* 0 (volatile) */

    /* object_size */
    char buf[64];
    int os1 = __builtin_object_size(buf, 0);   /* 64 (整个对象) */
    int os2 = __builtin_object_size(buf, 1);   /* 64 (最近子对象=整个数组) */
    int os3 = __builtin_object_size(buf, 2);   /* 64 (mode 2: 严格整个) */
    int os4 = __builtin_object_size("abcd", 0);    /* 5 (含 '\0') */
    int os5 = __builtin_object_size("abcd", 1);    /* 5 (整串) */
    int os6 = __builtin_object_size("abcd", 2);    /* 5 */
    int os7 = __builtin_object_size("abcd", 3);    /* 5 (整串) */
    int os8 = __builtin_object_size(buf + 1, 0);   /* 63 (按偏移扣减) */

    if (t1 != 100) return 1;
    if (t2 != 200) return 2;
    if (t3 != 400) return 3;
    if (cp1 != 1) return 4;
    if (cp2 != 1) return 5;
    if (cp3 != 0) return 6;
    if (os1 != 64) return 7;
    if (os2 != 64) return 8;
    if (os3 != 64) return 9;
    if (os4 != 5) return 10;
    if (os5 != 5) return 11;
    if (os6 != 5) return 12;
    if (os7 != 5) return 13;
    if (os8 != 63) return 14;
    return 0;
}
