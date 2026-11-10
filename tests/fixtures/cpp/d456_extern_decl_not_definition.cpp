// D456 之一（行为腿）: `extern` 声明不是定义 ([basic.def]/2)，初始化不属于声明所在的那一圈；
// 而**同一 TU 里的后随定义**仍然是定义，必须照常构造恰好一次。
// 修前 dcc 把「只有声明」也当成对象来合成 `__dcc_global_init_*`（实测 g++ 对
// `extern poly_uint16 mode_size[N];` 发 0 条、dcc 发 1 条），代价是每枚引用它的 TU 各构造
// 一遍 + 一堆指向未定义构造变体的重定位。这里把「恰好一次」写成可观察的值。
struct needs_ctor {
    int v;
    needs_ctor() : v(0) {}
    needs_ctor(int x) : v(x) {}
};

extern needs_ctor one;         // 只有声明
extern needs_ctor arr[2];      // 只有声明（元素需要默认构造）

needs_ctor one = needs_ctor(7);   // 同一 TU 内的定义 —— 该构造
needs_ctor arr[2];                // 同一 TU 内的定义 —— 两个元素各默认构造

int probe_sum() { return one.v + arr[0].v + arr[1].v; }

int main() {
    // 期望 7 + 0 + 0 = 7。`one.v == 7` 单独再看一次: 「声明也构造一遍」的表现是同一枚对象
    // 被构造两次（第二次是默认构造，把 7 覆盖成 0），那一格就会红。
    // 定义写的是 `= needs_ctor(7)` 而不是 `one(7)` —— 后一形在文件作用域上另有一账
    // (`D431`: 被读成不透明声明)，与本条根无关，不把两件事混在一张夹具里。
    int s = probe_sum();
    return (s == 7 && one.v == 7) ? 0 : 1;
}
