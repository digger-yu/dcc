// D136: 尺寸 ∉ {1,2,4,8} 的聚合被**整体赋值**时，后端必须逐字节整体搬运，不能发一条
// 定宽标量 store —— 红线静默写坏内存类 (纯 C++ 可达，无需 `__attribute__((packed))`、
// 无需 VLA、无需任何类型扩展属性)。
//
// 现场: `src/codegen/x86_64/emit/expr/dispatch.rs` (值语境) 与 `.../init.rs` (语句语境)
// 里「聚合赋值分发」有同一份尺寸判据被**内联重写**成十处 (Ident / Index / Deref /
// Member / 通用 lvalue 回退 × 两份孪生)，且其中 init.rs 那 5 处的孪生宿主
// `gen_expr_assign` 实测**零调用者** ⇒ 真正在跑的只有 dispatch.rs 的 5 个站点。
// 队集与阈值互不一致：Index/Deref/回退三处形如
// `matches!(ty, Struct|Union|Array|Atomic) && (size() > 8 || has_vla())`。后端定宽 store
// 阶梯只有 `1 / 2 / 4 / _ => movq` 四臂，`_` 臂对**任何**其它尺寸恒发 8 字节，于是尺寸
// ∈ {3,5,6,7} 的聚合经 Index / Deref / 具名局部整体赋值时**越界写 5~1 字节**踩坏紧邻
// 对象，而载荷前几字节常「碰巧对」⇒ 既不报错也不见错值。第二症状: 那三处还漏了 Ident
// 臂早有的 `CompoundLit` 条款，复合字面量的聚合 rvalue 按**地址**交付 ⇒ 地址字节被当
// 数据写入。完整根因/修法/交付轴归一见 C 侧夹具 `fixtures/c/d136_agg_store_width.c`
// 的头注释 (同一处单一真源, 两边各留独立形状的牙齿)。
//
// 本夹具的**独立价值** (C 侧覆盖不到的): C++ 的 `struct S3 { char v[3]; }` 是平凡类型,
// 赋值走的是同一套后端分发, 而帧槽/别名由 C++ 前端产生 —— 实测 10 处内联判据归一
// (其中 **5 处是活的站点**, init.rs 那 5 处的孪生宿主零调用者) 对 C++ 同样
// 生效, 且 `T arr[2]; *dp = src;` 的 canary 牙在 C++ 端与 C 端逐值一致。
//
// 边界 (勿夸大): 具名局部 (Ident) 形的 8 字节写只有载荷观察、没有 canary 牙 —— 越界字节
// 是否落到别的对象上取决于帧槽布局, 语言层面不保证相邻; 该形铁证是反汇编与谓词单测。
// Vector / `_Complex` 不在此轴上 (各有自己的物化路径; 向量字段赋值另见 §0.3 D143)。
#include <cstdio>

struct S1 { char v[1]; };
struct S2 { char v[2]; };
struct S3 { char v[3]; };
struct S4 { char v[4]; };
struct S5 { char v[5]; };
struct S6 { char v[6]; };
struct S7 { char v[7]; };
struct S8 { char v[8]; };
struct S12 { char v[12]; }; /* >8 锚点: 修前即走整体拷贝 */
struct S24 { char v[24]; }; /* >16: 只能内存返回 (sret) */

static int fails;
static void show(const char *tag, int got, int want) {
    if (got != want) {
        printf("MISMATCH %s got=%d want=%d\n", tag, got, want);
        fails++;
    }
}

template <class T, int N>
static void probe(const char *tag) {
    T src;
    for (int i = 0; i < N; i++) src.v[i] = (char)(11 + i);
    {
        T arr[2];
        for (int i = 0; i < N; i++) arr[0].v[i] = 0;
        for (int i = 0; i < N; i++) arr[1].v[i] = (char)(100 + i);
        T *dp = &arr[0];
        *dp = src; // Deref 形: 经地址整体赋值
        for (int i = 0; i < N; i++) show(tag, dp->v[i], 11 + i);
        for (int i = 0; i < N; i++) show(tag, arr[1].v[i], 100 + i); // canary 必须原样
    }
    {
        T arr[2];
        for (int i = 0; i < N; i++) arr[0].v[i] = 0;
        for (int i = 0; i < N; i++) arr[1].v[i] = (char)(100 + i);
        arr[0] = src; // Index 形
        for (int i = 0; i < N; i++) show(tag, arr[0].v[i], 11 + i);
        for (int i = 0; i < N; i++) show(tag, arr[1].v[i], 100 + i);
    }
    {
        // Index 形·**非零下标**: `base + idx * size` 这条缩放轴。上面的下标 0 形永远
        // 量不到它 (乘 0) —— 而 3/5/7 这类奇步长正是本站的轴 (C 侧 ⑩ 同形)。
        // 8 字节越界写从下标 2 出界必踩 strideArr[3] (N ≤ 7 时两个块相邻)。
        // 变量名**故意不与上面两块的 `arr` 重名**: 同级兄弟作用域里重名且**尺寸不同**
        // 的本仓 C++ 前端会把两个名字绑到同一槽 (实测静默错值与 SIGSEGV 两种症状,
        // 与本站无关且 pre-D136 逐字相同 ⇒ 已登 §0.3 D145)。本行旧写「另登
        // §0.3 D148」是**重复登记** —— D145 已把「var_map 按名字键控、x86_64 后端无作
        // 用域栈」这条根因连同九形矩阵登过，f10 复核时另行实测确认同一根因，故引用改指
        // D145，序号 D148 / D149 分给 f10 新坐实的两条独立缺陷。
        T strideArr[4];
        for (int j = 0; j < 4; j++)
            for (int i = 0; i < N; i++) strideArr[j].v[i] = (char)(100 + i);
        strideArr[2] = src;
        for (int i = 0; i < N; i++) show(tag, strideArr[2].v[i], 11 + i);
        for (int i = 0; i < N; i++) show(tag, strideArr[3].v[i], 100 + i); // canary 必须原样
        for (int i = 0; i < N; i++) show(tag, strideArr[0].v[i], 100 + i); // 下标之前的字节也得原样
    }
    {
        T var;
        for (int i = 0; i < N; i++) var.v[i] = 0;
        var = src; // Ident 形 (只有载荷牙)
        for (int i = 0; i < N; i++) show(tag, var.v[i], 11 + i);
    }
    // **刻意不放 C++ 的值语境与链式形状** (`int g = (arr[0]=src).v[N-1];` /
    // `chain = (arr[0]=src);`): 实测与尺寸无关 (N=3/12/24 同病), 且编译期就有
    // `warning[W1010]: member access on non-struct/union type` —— 前端把「聚合赋值
    // 作为表达式」的结果类型丢了, 前者 SIGSEGV (rc=139)、后者静默错值 (gcc 12 /
    // 修前修后都是 0)。根因在 C++ 前端/语义层而非本站的后端分发, 已在 D135 的
    // 返工记录里点名 (`return *d = s;` 同族), 本站只登记不并入。值语境与链式的
    // 牙在 C 侧夹具 `fixtures/c/d136_agg_store_width.c` 的 ③ 组。
}

static S24 mk24(void) {
    S24 t;
    for (int i = 0; i < 24; i++) t.v[i] = (char)(20 + i);
    return t;
}

struct H3 { S3 m; char g[8]; };

int main() {
    probe<S1, 1>("s1");
    probe<S2, 2>("s2");
    probe<S3, 3>("s3");
    probe<S4, 4>("s4");
    probe<S5, 5>("s5");
    probe<S6, 6>("s6");
    probe<S7, 7>("s7");
    probe<S8, 8>("s8");
    probe<S12, 12>("s12");
    probe<S24, 24>("s24");
    {
        S24 ac[2];
        for (int i = 0; i < 24; i++) ac[0].v[i] = 0;
        for (int i = 0; i < 24; i++) ac[1].v[i] = (char)(100 + i);
        ac[0] = mk24(); // 内存返回的调用作源: rax 已是 sret 缓冲地址
        show("sret_head", ac[0].v[0], 20);
        show("sret_tail", ac[0].v[23], 43);
        show("sret_canary", ac[1].v[0], 100);
    }
    {
        H3 h;
        S3 s;
        for (int i = 0; i < 8; i++) h.g[i] = (char)(90 + i);
        for (int i = 0; i < 3; i++) h.m.v[i] = 0;
        s.v[0] = 11;
        s.v[2] = 13;
        h.m = s; // Member 锚点 (仅**语句语境**: 该臂分发不看尺寸，一律整体拷贝)
        show("member3_payload", h.m.v[2], 13);
        show("member3_guard", h.g[0], 90);
        // Member 形的**结果值**交付在 C++ 里拿不到牙: `(h.m = s).v[2]` 在编译期就有
        // `warning[W1010]` 且运行段错误 (实测 gcc FAILS=0 / dcc rc=139，返工前后同病)
        // —— 前端把赋值结果类型丢了 (§0.3 D144)，与 C 侧 ⑨ 组的后端归一是两个根因。
    }
    printf("FAILS=%d\n", fails);
    return fails;
}
