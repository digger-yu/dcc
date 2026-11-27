/* __builtin_sin 的常量折叠必须与 MPFR 正确舍入位级一致 (hi_float 内核).
 *
 * gcc.dg/torture/builtin-sin-mpfr-1.c 的判据: 三个 hex float 输入的
 * sin 结果与 MPFR 2.2.1+ 的正确舍入值位级相等 (该测试本是检测 MPFR
 * 2.2.0 的 sin 舍入 bug). libm crate 的 sin 是 fdlibm 派生实现,
 * 前两个输入与正确舍入值差 1 ulp:
 *
 *   sin(-0x1.c0016155c4da3p-1)
 *     MPFR/GCC : -0x1.88fc58bcf030dp-1
 *     libm     : -0x1.88fc58bcf030cp-1
 *
 * 旧实现的两个浮点比较器 bug (两侧截断成 i128 判等; 精确比较后暴露
 * 1 ulp 偏差) 都已被 hi_float 的 double-double sin 修复.
 *
 * 本夹具不链 libm: 漏折即链接失败, 折错即 link_error 引用残留.
 */

extern void link_error(int);

#define TESTIT(ARG, RES) do { \
    if (__builtin_sin(ARG) != RES) link_error(__LINE__); \
} while (0)

int main(void)
{
    TESTIT(-0x1.c0016155c4da3p-1, -0x1.88fc58bcf030dp-1);
    TESTIT(0x1.30654d85c2756p-2, 0x1.2beeb9de27a79p-2);
    TESTIT(0x1.fe68ccaa8e201p+2, 0x1.fc3f0c54e97a7p-1);
    TESTIT(0.0, 0.0);
    return 0;
}
