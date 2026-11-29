// D46: 以 `_` 开头的用户局部不得被 SSA 重建当成「可内联合成临时量」。
//
// 根因: src/ssa.rs 的「合成临时值」判定原本写作
//     is_temp = d.base.starts_with('_') || (is_lower_ir_temp_base(..) && !original_locals.contains(..))
// 第二个析取项有 original_locals 守卫, 第一个没有。名字以 `_` 开头、且某个 SSA
// 版本只被使用一次的用户局部因此被当成编译器临时量: 赋值从定义点抽走 (store 消失),
// 定义表达式被内联进使用点重算。
//
// 两种后果, 本夹具各钉一节:
//   (1) 静默错值 —— 定义在 if 分支里、读取点在合并点之后时, 读到的是**根本没执行**
//       的那条表达式的值 (GCC 与修复前的 dcc 给出不同数字)。
//   (2) 不终止的循环 —— `_` 开头的循环控制变量被同样抽走后, 节点头块的比较连同写入
//       一起丢失, 循环条件恒真。修复前本文件的 while/do-while/for 三节全部挂死。
//
// 刻意不使用函数体内 brace 初值的数组/聚合 (`int a[3] = {1,2,3};`) —— 那是已登记的
// D23 (codegen 层 brace 初值未物化), 与本缺陷正交, 混进来只会让本夹具长期红。
#include <cstdio>

static unsigned long g_room = 20;
static unsigned long room() { return g_room; }
static int g_calls = 0;
static int bump() { ++g_calls; return g_calls; }

struct node { int v; struct node *next; };

int main() {
    // --- 1. 分支内赋值 + 合并点读取: 分支不执行时不得读到那条表达式的值 ---
    {
        unsigned long __len = 8;
        if (room() < __len) __len = room();       // 20 < 8 为假, 不执行
        printf("1 len_eq_8=%d len=%lu\n", (int)(__len == 8UL), __len);
    }
    {
        unsigned long __len = 8;
        g_room = 3;
        if (room() < __len) __len = room();       // 3 < 8 为真, 执行
        printf("2 len_eq_3=%d len=%lu\n", (int)(__len == 3UL), __len);
        g_room = 20;
    }
    // 同一形状的非 `_` 前缀对照 (修复前后都必须正确)
    {
        unsigned long len = 8;
        if (room() < len) len = room();
        printf("3 ctrl_plain_eq8=%d\n", (int)(len == 8UL));
    }

    // --- 2. while: `_` 开头的控制变量, 循环必须终止并累加出正确值 ---
    {
        int __n = 5;
        int s = 0;
        while (__n > 0) { s += __n; __n--; }
        printf("4 n=%d s=%d\n", __n, s);          // n=0 s=15
    }
    // --- 3. 两个 `_` 开头的控制变量 ---
    {
        int __i = 0;
        int __acc = 0;
        while (__i < 3) { __acc += 10; __i++; }
        printf("5 i=%d acc=%d\n", __i, __acc);    // i=3 acc=30
    }
    // --- 4. 单次使用 + 双定义: 条件里只读一次, 体里改两次 ---
    {
        int __flag = 1;
        int i = 0;
        while (__flag) { i++; if (i > 3) __flag = 0; }
        printf("6 i=%d flag=%d\n", i, __flag);    // i=4 flag=0
    }
    // --- 5. do-while ---
    {
        int __n = 2;
        int __t = 0;
        do { __t = __t * 10 + __n; __n--; } while (__n > 0);
        printf("7 t=%d n=%d\n", __t, __n);        // t=21 n=0
    }
    // --- 6. for 的初始化段里声明 `_` 开头控制变量 ---
    {
        int __c = 0;
        for (int __i = 0; __i < 4; __i++) { __c += __i; }
        printf("8 c=%d\n", __c);                  // c=6
    }
    // --- 7. 嵌套循环, 外层游标是 `_` 开头且只在内层条件里被读 ---
    {
        int __outer = 3;
        int total = 0;
        for (int r = 0; r < 2; r++) {
            for (int k = 0; k < __outer; k++) { total += 1; }
            __outer--;
        }
        printf("9 total=%d outer=%d\n", total, __outer);  // 5 1  (内层分别跑 3 与 2 次)
    }
    // --- 8. 副作用只能发生一次: 单次使用的 `_` 开头局部若被内联重算, 计数会翻 ---
    {
        g_calls = 0;
        int __once = bump();
        printf("10 once=%d calls=%d\n", __once, g_calls);  // once=1 calls=1
    }
    // --- 9. `_` 开头的指针局部, 跨分支读取指向目标 ---
    {
        int a = 11;
        int b = 22;
        int cond = 0;
        int *__p = &a;
        if (cond) __p = &b;
        printf("11 p_is_a=%d v=%d\n", (int)(__p == &a), *__p);  // 1 11
        if (!cond) __p = &b;
        printf("12 p_is_b=%d v=%d\n", (int)(__p == &b), *__p);  // 1 22
    }
    // --- 10. `_` 开头的静态局部数组 (逐元素显式赋值, 避开 D23) ---
    {
        int __buf[4];
        for (int i = 0; i < 4; i++) __buf[i] = i * i;
        int sum = 0;
        for (int i = 0; i < 4; i++) sum += __buf[i];
        printf("13 sum=%d b3=%d\n", sum, __buf[3]);   // sum=14 b3=9
    }
    // --- 11. 链表遍历里 `_` 开头的游标 (逐字段显式赋值, 同样避开 D23) ---
    {
        struct node n1, n2, n3;
        n1.v = 1; n2.v = 2; n3.v = 3;
        n1.next = &n2; n2.next = &n3; n3.next = 0;
        struct node *__cur = &n1;
        int steps = 0;
        while (__cur) { steps += __cur->v; __cur = __cur->next; }
        printf("14 steps=%d cur_null=%d\n", steps, (int)(__cur == 0));  // 6 1
    }
    return 0;
}
