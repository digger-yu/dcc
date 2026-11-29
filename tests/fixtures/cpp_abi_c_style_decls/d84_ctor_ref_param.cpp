// D84 交叉夹具: 构造函数**标量引用形参** (`S(int &x) : r(x)`) 的实参按 ABI 传**地址**。
// 每个观察 printf 出可回读的值, dcc 与 g++ 必须逐值一致。
//
// §0.3 D84 曾: `lower_construct` / `lower_new`(标量) 对所有 ctor 实参一律 `lower_expr`,
// 于是 `S s(v)` 绑定 `S(int &x)` 时把 `v` 的**值** (7) 塞进引用槽, ctor 内 `ref_rvalue`
// 从地址 7 载入 → 运行段错误 (rc=-11/-139), 而编译与链接都报成功 (门禁最难发现的一类)。
// 修法只对**标量**所指引用形参改走 `lower_call_arg` (与自由/成员函数调用同一真源)。
//
// 覆盖 D84 放行的安全子集:
//   * 形参绑定到可坐实左值 (`TakeRef t(v)`): 取 `&v`;
//   * 引用链 (`int&last = mid = base`): 取链末端存放地址;
//   * `const int &` 绑右值 (`TakeConstRef c(3 + 4)`): 物化临时量再取其地址;
//   * 体内赋值 (`TakeBody` 的 `r = x`) 与 mem-init (`r(x)`) 两条读法;
//   * 经函数构造 (`via_fn(int &z)` 内 `TakeRef t(z)`);
//   * 双枚标量引用形参;
//   * `new` 表达式 (`new TakeRef(v)`);
//   * 写回快照: ctor 把值拷进标量成员后, 改源不影响成员 (证「按所指值物化」而非别名)。
//
// 下面这枚 `CopyProbe` 对照**不是** D84 修法 (标量引用形参改道) 的牙 —— 登记 D84 时
// 曾断言「类引用形参的拷贝构造今天已逐值正确, 修复保留 `lower_expr` 不动」, 该论据
// 已被 **D116 R7 实测证否**: `lower_construct` / `new` 的**类引用形参**实参今天一律走
// `lower_call_arg` (判据收敛到纯谓词 `ctor_arg_binds_reference`, 只看形参是不是引用),
// 不再有「按标量/聚合分叉、类引用留 `lower_expr`」这回事。本观察 `cb(ca)` 之所以仍与
// g++ 逐值一致 (= `7`), 靠的是 **D131** (构造重载决议把类左值实参错配给 `CopyProbe(int)`
// 标量候选、拷贝构造 `RKCP` 从未被选) 与「`r` 恰好是 0 号字段」两重巧合 —— 不是本夹具
// 在证明引用形参降级正确。真正测拷贝构造的形状放在 D116 主夹具 `d116_ref_result_context_
// binds_address.cpp` 的 31 号观察 (元数可区分形 `PV(int,int)` vs `PV(const PV&)`)。
//
// 刻意**不**放进本夹具的形态 (属别的 D 号 / g++ 需额外头, 放了会让整份夹具无法对照):
//   * **类引用形参上再做 `&x` 取址** (`S(T &x) : p(&x)`) —— 属在引用形参上取地址的
//     子形 (mem-init 侧经 D116 R6 的 `lower_ctor_init_member` / `lower_operand_for_target`),
//     本夹具不列 (保持 D84 交叉基线不变), 留作子形跟踪 (§0.3 D84 备注);
//   * `S s{7};` 无用户 ctor 类的直接列表初值 (正交 **D85**, emit 未定义 `S_ctor_complete`);
//   * placement new `new (buf) S(v)` (需 `<new>`, 且走已修的 `lower_construct` 支, 不单列)。
#include <cstdio>

struct TakeRef {
    int r;
    TakeRef(int &x) : r(x) {}
};

struct TakeBody {
    int r;
    TakeBody(int &x) { r = x; }
};

struct TakeConstRef {
    int r;
    TakeConstRef(const int &x) : r(x) {}
};

struct TakeTwo {
    int a;
    int b;
    TakeTwo(int &p, int &q) : a(p), b(q) {}
};

// CopyProbe 对照 (见文件头说明): 本观察绿是 D131 巧合, 不是 D84 修法的牙。
struct CopyProbe {
    int r;
    CopyProbe(int x) : r(x) {}
    CopyProbe(const CopyProbe &o) : r(o.r) {}
};

int via_fn(int &z) {
    TakeRef t(z);
    return t.r;
}

int main() {
    int v = 7;
    TakeRef direct(v);
    printf("d84_direct %d\n", direct.r);

    int b = 9;
    TakeBody body(b);
    printf("d84_body %d\n", body.r);

    printf("d84_viafn %d\n", via_fn(v));

    int base = 42;
    int &mid = base;
    int &last = mid;
    TakeRef chain(last);
    printf("d84_chain %d\n", chain.r);

    TakeConstRef cl(7);
    TakeConstRef ce(3 + 4);
    printf("d84_rvalue %d %d\n", cl.r, ce.r);

    int x1 = 1;
    int x2 = 2;
    TakeTwo two(x1, x2);
    printf("d84_two %d %d\n", two.a, two.b);

    TakeRef *np = new TakeRef(v);
    printf("d84_new %d\n", np->r);
    delete np;

    // 写回快照: 标量成员在构造时拷入所指值, 之后改源不回写成员 (证非别名)。
    int src = 7;
    TakeRef snap(src);
    src = 99;
    printf("d84_snap %d %d\n", snap.r, src);

    CopyProbe ca(7);
    CopyProbe cb(ca);
    printf("d84_copy %d\n", cb.r);

    return 0;
}
