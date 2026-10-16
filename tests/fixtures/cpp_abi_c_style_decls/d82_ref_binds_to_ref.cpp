// D82 交叉夹具：把「引用变量」绑定到「另一个引用变量」（`int *&b = a;` / `int &r2 = r;`）。
// [dcl.init.ref]：新引用与源引用必须别名**同一个对象**——源引用持有的那个地址。
// 每个观察 printf 出可回读的值，dcc 与 g++ 必须逐值一致；两条零改动对照（聚合所指、
// 调用返回引用）钉住「本站只改标量所指具名引用一支、其余逐字不变」。
//
// §0.3 D82 根因形状（修前静默段错误 rc=-11 / 静默错值，见 `.work_tmp/d82_83/iso/`）：
//   * `int *&b = a;`（a 本身是 `int *&`）：修前 `lower_init_value` 的「引用绑引用」支落到
//     `lower_value`，对标量所指补了一次 `ref_rvalue` 间接 → b 绑到「`*a` 的值」而非
//     「a 持有的地址」，少一层别名、叠加间接即越界 / 段错误。
//   * `int &r2 = r;`（r 是 `int&`）：同族，标量所指具名引用。
// 对照形态（本站刻意零改动，由 named_ref_slot_addr 的覆盖名单保证）：
//   * 聚合所指的具名引用 `P &r2 = r1;`：`scalar_ref_referent` 对 Class 返回 None，
//     `lower_value` 本就退化成 `lower_expr`（那个存放地址），与修复同值；
//   * 调用返回引用的绑定 `P &r3 = getpref();`：`named_ref_slot_addr` 对 Call 返回 None，
//     保持既有 `lower_value`（调用返回的地址形表示）。
// 刻意**不**放进本夹具：命名空间作用域 / 函数局部 static 引用变量作绑定源（全局引用物化
// 是 §0.3 D83 既有 latent 缺陷，仍是干净拒绝，非本站修复面）。
#include <cstdio>

struct P {
    int x;
    int y;
};
P gobj = {7, 8};
P &getpref() { return gobj; } // 返回引用的调用（零改动对照）

int g_backing[4] = {100, 101, 102, 103};

// (1) 指针引用绑指针引用：经别名写、经源读回 + 两个引用所指同一对象
int bind_ptrref(int v) {
    int *p = g_backing;
    int *&a = p;
    int *&b = a;   // D82: b 必须与 a 别名同一个「指针对象」p
    *b = v;        // 经 b 改写 p 所指的元素
    int same = (*a == *b) ? 1 : 0; // a、b 所指同一 int* → 相等
    int via_src = *a;              // 经 a 读回 b 的写
    printf("ptrref_same %d\n", same);
    printf("ptrref_writeback %d\n", via_src);
    (void)p;
    return 0;
}

// (2) 标量 int& 链：末端写、源头读；末端再按值拷贝到一个 int（非引用声明）
int bind_scalar() {
    int base = 5;
    int &mid = base;
    int &last = mid; // D82: last 必须别名 base
    last = 42;
    int copy = last; // 非引用声明 + 引用源：走 lower_value 取**值**（named_ref 分支不得触发）
    printf("scalar_chain %d %d\n", base, mid);
    printf("scalar_copy %d\n", copy);
    return 0;
}

// (3) 聚合所指的具名引用（零改动对照）：经 r2 写、经 r1 读回
int agg_ref_alias() {
    P &r1 = gobj;
    P &r2 = r1;   // 聚合所指 named ref：行为逐字不变
    r2.x = 777;
    int back = r1.x;
    r2.x = 7; // 复原，保持 (4) 观察确定
    printf("agg_ref %d %d\n", back, r1.y);
    return 0;
}

// (4) 调用返回引用的绑定（零改动对照）：读取所指字段
int call_ref_bind() {
    P &r3 = getpref(); // named_ref_slot_addr 对 Call 返回 None → 保持既有取值
    printf("call_ref %d %d\n", r3.x, r3.y);
    return 0;
}

int main() {
    bind_ptrref(999);
    bind_scalar();
    agg_ref_alias();
    call_ref_bind();
    return 0;
}
