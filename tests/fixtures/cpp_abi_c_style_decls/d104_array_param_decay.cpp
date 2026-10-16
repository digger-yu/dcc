// 缺陷 D104：函数**形参**声明成数组（`T name[N]` / `T name[]` / 多维 / `const char s[N]`）
// 时，parser 只用 bracket depth 把名后的 `[...]` 整段跳过、把形参登记成**元素标量类型**，
// 未按 [dcl.fct]/5「array of T 形参调整为 pointer to T」处理，于是下标形参名（`pmatch[i]`）
// 在 sema 落到「既非 Array 亦非 Pointer」分支 → `subscripted value is not an array or
// pointer`（纯干净拒绝）。GCC 真实形状：`gcc/gengtype.cc:2081`
// `matching_file_name_substitute (const char *filnam, regmatch_t pmatch[10], const char *trs)`
// 在 :2105 `pmatch[dolnum].rm_so` 下标该形参；glibc `tmpnam(char __s[L_tmpnam])` 同形。
// 修复：parse_param_list 的数组后缀消费改走 `adjust_param_array_to_pointer`——复用声明符
// 数组后缀单真源 `parse_array_declarator_suffix` 捕获各维，只把**最外层**一维转成指针
// （多维 `T name[A][B]` → `T (*name)[B]`，内层维折进 pointee），保守门控对 unmodeled
// （VLA 等）与保留维含依赖 `Sym` 一律不调整、维持旧行为（构造性零回归）。
//
// 本夹具走完全确定的子集（g++ 为有效 oracle，无 libc 依赖 beyond <cstdio>）：
// ① 1D 具名结构体数组形参下标取成员（对齐 pmatch[10]）；② 未定长数组形参 `int a[]`；
// ③ 多维数组形参 `int m[2][3]`（验证只剥最外层、内层维正确保留）；④ `const char s[4]`；
// ⑤ 回归护栏：指针形参（D104 前本就正常）；⑥ 调用点把真实数组传给数组形参（数组到指针
// 退化）。所有输出值为固定、可逐行核对。
#include <cstdio>

struct rm_t { int so; int eo; };  // 对应 regmatch_t

// (A) D104 本体：1D 具名结构体数组形参，下标形参名取成员。
static int sum_first(rm_t pmatch[10], int n) {
    int s = 0;
    for (int i = 0; i < n; i++) s += pmatch[i].so;
    return s;
}

// (B) 未定长数组形参 `int a[]` → 调整为 int*。
static void fill_any(int a[]) { a[0] = 7; a[1] = 9; }

// (C) 多维数组形参 `int m[2][3]` → 调整为 int (*)[3]（只剥最外层，下标两层仍可求值）。
static int pick_2d(int m[2][3]) { return m[1][2]; }

// (D) 常量字符数组形参 `const char s[4]` → 调整为 const char*。
static char pick_char(const char s[4]) { return s[1]; }

// (E) 回归护栏：指针形参（D104 之前也本就正确），确保修法不扰动既有通过形态。
static int via_ptr(int *p) { return p[0] + p[1]; }

int main() {
    rm_t rules[10];
    for (int i = 0; i < 10; i++) { rules[i].so = i; rules[i].eo = 0; }
    int a1 = sum_first(rules, 4);            // 0+1+2+3 = 6

    int buf[2] = {0, 0};
    fill_any(buf);
    int b1 = buf[0] + buf[1];                // 7+9 = 16

    int m2[2][3] = {{1, 2, 3}, {4, 5, 6}};
    int c1 = pick_2d(m2);                    // m2[1][2] = 6

    char d1 = pick_char("abcd");             // 'b'

    int ebuf[2] = {10, 32};
    int e1 = via_ptr(ebuf);                  // 10+32 = 42

    printf("a1=%d\n", a1);
    printf("b1=%d\n", b1);
    printf("c1=%d\n", c1);
    printf("d1=%c\n", d1);
    printf("e1=%d\n", e1);
    return (a1 == 6 && b1 == 16 && c1 == 6 && d1 == 'b' && e1 == 42) ? 0 : 1;
}
