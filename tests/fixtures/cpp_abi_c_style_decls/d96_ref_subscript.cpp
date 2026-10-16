// D96 交叉夹具：基数是「引用到指针」的下标 `r[i]`（读 / 写 / 取址 / 复合四个消费点）。
// 每个观察 printf 出可回读的值，dcc 与 g++ 必须逐值一致。
//
// 覆盖 D96 放行的两类**函数作用域可坐实**引用基数（`deref_base_form` 名单）：
//   * 形参 / 块内局部引用 (`int *const &r` / `int *&r`)：`r[i]`、`r[i]=v`、
//     `&r[i]`、`r[i]+=v` —— `lower_value` 走 `ref_rvalue` 给出指针**值**；
//   * 返回引用的调用 (`slot_ref(0)[i]`，模拟 `vec<T*>::operator[]` 返回 `T *&`)：
//     走 `NeedsReferentLoad` 补一次 `Load`，是 libcpp 下标骨架的本体。
//   `o_wr_call_once` 用全局计数钉「基数只求值一次」（否则退回 D91 同型翻倍 = 静默错值）。
//
// 刻意**不**放进本夹具的形态（不是「dcc 编不过」，而是「g++ 也编不过、或属别的 D 号」，
// 放进交叉夹具会让整份夹具无法对照；它们由 d96 单测 + 负向探针 + .work_tmp/d96/iso 覆盖）：
//   * **命名空间作用域 / 函数局部 static 引用变量**作基数 (`int *const &gr = arr; gr[i]`)：
//     引用物化是既有 latent 缺陷（`*gr` 在 D92 release 即给垃圾值），本站在 `subscript_base_value`
//     用 `linkage_name` 判静态存储 → **保持干净拒绝**（放开前经 sema 拒、放开后经此门控拒，
//     不回退成静默错值）；
//   * **引用数据成员**作基数 (`struct S{int*&r;} s.r[i]`)：形态未坐实 = `Unclassified` →
//     保持干净拒绝。
#include <cstdio>

int g_backing[8] = {10, 20, 30, 40, 50, 60, 70, 80};
int *g_ptr = g_backing;
int slot_calls = 0;

// 模拟 `vec<int*>::operator[]`：返回「指针的引用」(int *&)，每次计数。
int *&slot_ref(int i) {
    slot_calls += 1;
    (void)i;
    return g_ptr;
}

// 形参引用基数：读 / 写 / 取址（返回元素地址）/ 复合
int rd_param(int *const &r, int i) { return r[i]; }
void wr_param(int *&r, int i, int v) { r[i] = v; }
int *addr_param(int *&r, int i) { return &r[i]; }
int cmp_param(int *&r, int i, int v) { return r[i] += v; }

// 返回引用的调用作基数：读 / 写（并回报基数求值次数）
int rd_call(int i) { return slot_ref(0)[i]; }
int wr_call_once(int v) {
    slot_calls = 0;
    slot_ref(0)[3] = v;
    return slot_calls; // 必须为 1（基数只求值一次）
}

int main() {
    int a[4] = {1, 2, 3, 4};
    int *p = a;
    int *&r = p; // 块内局部引用（函数作用域，可坐实）

    printf("rd_param %d\n", rd_param(p, 2));
    wr_param(r, 1, 99);
    printf("wr_param %d\n", a[1]);
    int *ap = addr_param(r, 2); // 经「取址」消费点得到 &a[2]
    printf("addr_param %d\n", *ap);
    printf("cmp_param %d\n", cmp_param(r, 2, 100));
    printf("rd_call %d\n", rd_call(5));
    int sc = wr_call_once(999); // 先完成写 + 取基数求值次数，再单独回读
    printf("wr_call_once %d %d\n", sc, g_backing[3]);
    return 0;
}
