/* D136: 尺寸不属于 {1,2,4,8} 的聚合被**整体赋值**时，后端必须逐字节整体搬运，
 * 不能发一条定宽标量 store —— 红线静默错值/静默写坏内存类。
 *
 * 现场: `src/codegen/x86_64/emit/expr/dispatch.rs` 与 `.../init.rs` 里「聚合赋值分发」
 * 把同一份尺寸判据**内联重写**成十处 (Ident / Index / Deref / Member / 通用 lvalue
 * 回退 × dispatch.rs 与 init.rs 两份孪生)，且其中 init.rs 那五处的孪生宿主
 * `gen_expr_assign` 实测**零调用者** ⇒ 真正在跑的只有 dispatch.rs 的五个站点；
 * 队集与阈值还互不一致：Index/Deref/回退三处形如
 * `matches!(ty, Struct|Union|Array|Atomic) && (size() > 8 || has_vla())`。后端定宽
 * store 阶梯只有 `1 / 2 / 4 / _ => movq` 四臂，`_` 臂对**任何**其它尺寸恒发 8 字节，
 * 于是尺寸 ∈ {3,5,6,7} 的聚合经 Index / Deref / 具名局部整体赋值时**越界写 5~1 字节**
 * 踩坏紧邻对象，而载荷前几字节常「碰巧对」⇒ 既不报错也不见错值 (实测
 * `struct S3 { char v[3]; }` 的 `*p = s` / `a[0] = s` / `var = s`，canary 被踩)。
 * 无需 `__attribute__((packed))`、无需 VLA、纯 C++ 亦可达 —— 可达性不依赖任何扩展属性。
 *
 * 第二症状 (同一分发点判据分叉的另一面): Index/Deref/回退三处还漏了 Ident 臂早有的
 * `CompoundLit` 条款。复合字面量的聚合 rvalue 按**地址**交付，于是
 * `qa[0] = (struct Q){1,2};` (size 4，宽度本可表达) 把**指针字节当数据**写入。
 *
 * 修法 (单一真源，站点不重写任何队集/阈值): 新增正交判据
 * `aggregate.rs::agg_store_is_whole_copy` (存储宽度轴: `has_vla() || size ∉ {1,2,4,8}`)
 * 与总分发 `agg_assign_is_whole_copy` (宽度轴 ∪ 「装不进寄存器」ABI 轴 ∪ CompoundLit
 * 地址交付轴)，十处内联判据全部改问后者 (真正在跑的是五个)。
 * **不得**放宽既有的 `value_is_whole_copy` ——
 * 它问的是 ABI 能否进寄存器 (返回/实参/va_arg 共用)，与「一条 store 触达几字节」正交。
 *
 * 归一后两条本来就被分叉写坏的**交付约定**必须同步收口 (否则本站把奇尺寸改向
 * 拷贝臂反而引入新的静默错值/崩溃)，它们各自也只问单一真源:
 *  · 取源 (`gen_agg_src_addr` / `agg_src_is_buffer_addr`): 聚合 RHS 的 rax 可能是
 *   缓冲地址 (lvalue / CompoundLit / 内存返回 Call / >8 赋值块值)，也可能是**数据**
 *   (寄存器返回的 ≤8 聚合)。`gen_agg_elem_store` 历史上只有「一律当地址」，
 *   `a3[0] = sidemake()` 即把 0x0d0c0b 当地址解引用 → SIGSEGV；
 *   `gen_aggregate_assign_to` 的链式赋值臂同样不分支 → `chain = (a3[0] = s3);` 段错误。
 *  · 结果值 (`emit_agg_assign_value`): >8 / VM 交**目标地址**，≤8 交**数据** —— 就是
 *   `rvalue_is_buffer_addr` 声明的那条轴。消费端 `lvalue.rs::gen_expr_member_rvalue`
 *   历史上自写一份「`size() > 16` 即地址」的阈值，与 ABI 真分界 (>8) 错开一个
 *   eightbyte，所以 9..16 字节的聚合赋值结果一直读出指针字节 (`(ab[0]=sb).v[11]`
 *   实测 gcc 72 / 修前 dcc 0) —— 归一到同一真源后该形状一并转绿。
 * 顺带修正 (都是归一后首次可达、或本臂自身就有的契约违反): Index 的 desc 路径
 * `push(0)` 违反 `gen_agg_elem_store` 的入口契约 (目标地址在 rcx) → `mov(1,0)`;
 * 通用 lvalue 回退臂把拷贝大小装进了 **rdx** (`mov_imm(2, sz)`) 而 `rep movsb` 的
 * 计数器是 rcx，且源固定取 `-frame_size + 8` —— 改走 `gen_agg_elem_store` 后两者
 * 一起消失; 回退臂「先按标量求值 RHS 再整体拷贝」改成单次求值 (否则带副作用的
 * RHS 会被执行两次)。
 *
 * 边界 (勿夸大): 具名局部 (Ident) 形的 8 字节写在**本夹具里只有载荷观察、没有 canary
 * 牙** —— 越界字节是否落到别的对象上取决于帧槽布局，语言层面无法保证相邻；该形的
 * 铁证是反汇编 (`mov %rax,-0x40(%r13)` → `rep movsb` 且 rcx=3) 与谓词单测。
 * Member 形**不是**「修前即正确」(首登时的这句已被 f9 实测证否)：该臂的分发确实
 * 不看尺寸，故**语句语境** (`h.m = s`) 一直对；但它整块拷贝后**不交付结果值**，
 * 而消费端已按归一后的交付轴把 ≤8 的 `rax` 当数据读 ⇒ 值语境 / 拷贝初始化形在
 * 本站归一后从「对」变「错」(实测 `(h.m = s).v[2]`：gcc 13 / pre-D136 13 /
 * 归一后未接真源 0x…指针字节 `-47`) —— 是本站**加重**，因此本站必须把它接上
 * 真源并闭合，见 ⑨ 组。Vector / `_Complex` 不在此轴上 (各有自己的物化路径)。
 * 静态存储具名聚合的整体赋值是**干净拒绝** (`error[E0500]`)，另族登记，不在本站。
 *
 * 观察点全部取自 `gcc -std=gnu11 -O0` 直编实测，逐条与 dcc 双端一致 (rc=0)。
 * 分组: ① Deref ② Index ③ 值语境与链式 ④ CompoundLit ⑤ 副作用单次求值
 * ⑥ Member 与具名局部锚点 ⑦ 内存返回 (>16) 调用作源
 * ⑧ 寄存器返回的 >8 调用作源 + >8 赋值作块值/链式源 (取源 spill 的 rax:rdx 两半、
 *    暂存槽宽度、结果值交付轴三条支路的牙)。
 * ⑨ Member 形的**结果值交付** (f9 复审坐定的第 9 个站点，非先于本站) 与
 * ⑩ 非零**奇步长** Index (② 组全用下标 0，从未量过 `base + idx * size` 的缩放)。
 * ⑪ 跨求值顺序 / 暂存落槽 / callee 解析 (f10 复审坐定的三条本站回归:
 *    目标地址的求值表达式含调用、非 lvalue 源的自写暂存区踩邻居、
 *    把函数指针变量当链接期符号发 `call`)。
 * ⑫ **同型 Cast 包住的复合字面量** (f11 复审坐定的判据口径分叉: CL 轴的「剥不剥
 *    no-op `Cast`」当时仍由五个活站点各传一个 bool —— 只有 Member 臂传剥壳后的值,
 *    Ident / Index / Deref / 通用回退 四臂传未剥壳的值, 于是尺寸 ∈{1,2,4,8}
 *    (宽度轴与 ABI 轴都为假、完全靠 CL 条款路由) 的聚合把**临时槽地址当数据**写入,
 *    rc=0 的静默错值; 修法是把 RHS 交给真源自己剥, 站点无从再带第二套口径)。
 */
#include <stdio.h>

struct S1 { char v[1]; };
struct S2 { char v[2]; };
struct S3 { char v[3]; };
struct S4 { char v[4]; };
struct S5 { char v[5]; };
struct S6 { char v[6]; };
struct S7 { char v[7]; };
struct S8 { char v[8]; };
struct SB { char v[12]; }; /* >8 控制组: 修前即走整体拷贝 */
struct SC { char v[24]; }; /* >16: 只能内存返回 (sret) */
struct Q4 { short a, b; }; /* size 4, 宽度可表达, 只缺 CompoundLit 条款 */
struct H3 { struct S3 m; char g[8]; };
struct H6 { struct S6 m; char g[8]; };
struct H7 { struct S7 m; char g[8]; };
struct H12 { struct SB m; char g[8]; }; /* >8 的聚合字段: 结果值应交**地址** */
struct H8 { struct S8 m; char g[8]; };  /* 尺寸恰为 8 的字段: 只有 CL 条款能拦地址当数据 */
struct HH { struct H3 h; };            /* 嵌套成员链 */

static int fails;
static void expect(const char *tag, int got, int want) {
    if (got != want) {
        printf("FAIL %s got=%d want=%d\n", tag, got, want);
        fails++;
    }
}

/* ① Deref: 指针指向数组元素 => 下一个元素是布局确定的 canary */
static void asg_deref(void) {
    struct S3 a3[2];
    struct S5 a5[2];
    struct S6 a6[2];
    struct S7 a7[2];
    struct S8 a8[2];
    struct SB ab[2];
    struct S3 s3;
    struct S5 s5;
    struct S6 s6;
    struct S7 s7;
    struct S8 s8;
    struct SB sb;
    int i;
    for (i = 0; i < 3; i++) { a3[0].v[i] = 0; a3[1].v[i] = (char)(101 + i); }
    for (i = 0; i < 5; i++) { a5[0].v[i] = 0; a5[1].v[i] = (char)(101 + i); }
    for (i = 0; i < 6; i++) { a6[0].v[i] = 0; a6[1].v[i] = (char)(101 + i); }
    for (i = 0; i < 7; i++) { a7[0].v[i] = 0; a7[1].v[i] = (char)(101 + i); }
    for (i = 0; i < 8; i++) { a8[0].v[i] = 0; a8[1].v[i] = (char)(101 + i); }
    for (i = 0; i < 12; i++) { ab[0].v[i] = 0; ab[1].v[i] = (char)(101 + i); }
    s3.v[0] = 11; s3.v[1] = 12; s3.v[2] = 13;
    s5.v[0] = 21; s5.v[4] = 25;
    s6.v[0] = 31; s6.v[5] = 36;
    s7.v[0] = 41; s7.v[6] = 47;
    s8.v[0] = 51; s8.v[7] = 58;
    sb.v[0] = 61; sb.v[11] = 72;
    *(&a3[0]) = s3;
    expect("deref3_payload", a3[0].v[2], 13);
    expect("deref3_canary", a3[1].v[0], 101);
    *(&a5[0]) = s5;
    expect("deref5_payload", a5[0].v[4], 25);
    expect("deref5_canary", a5[1].v[0], 101);
    *(&a6[0]) = s6;
    expect("deref6_payload", a6[0].v[5], 36);
    expect("deref6_canary", a6[1].v[0], 101);
    *(&a7[0]) = s7;
    expect("deref7_payload", a7[0].v[6], 47);
    expect("deref7_canary", a7[1].v[0], 101);
    *(&a8[0]) = s8; /* 锚点: 宽度可表达, 修前修后都必须绿 */
    expect("deref8_payload", a8[0].v[7], 58);
    expect("deref8_canary", a8[1].v[0], 101);
    *(&ab[0]) = sb; /* 锚点: >8 修前即整体拷贝 */
    expect("derefB_payload", ab[0].v[11], 72);
    expect("derefB_canary", ab[1].v[0], 101);
}

/* ② Index: 数组元素整体赋值 */
static void asg_index(void) {
    struct S1 a1[2];
    struct S2 a2[2];
    struct S3 a3[2];
    struct S4 a4[2];
    struct S6 a6[2];
    struct S7 a7[2];
    struct S8 a8[2];
    struct SB ab[2];
    struct S1 s1; struct S2 s2; struct S3 s3; struct S4 s4;
    struct S6 s6; struct S7 s7; struct S8 s8; struct SB sb;
    int i;
    for (i = 0; i < 8; i++) {
        a1[0].v[0] = 0; a1[1].v[0] = 111;
        a2[0].v[0] = 0; a2[0].v[1] = 0; a2[1].v[0] = 111;
        a3[0].v[i % 3] = 0; a3[1].v[i % 3] = (char)(111 + (i % 3));
        a4[0].v[i % 4] = 0; a4[1].v[i % 4] = (char)(111 + (i % 4));
        a6[0].v[i % 6] = 0; a6[1].v[i % 6] = (char)(111 + (i % 6));
        a7[0].v[i % 7] = 0; a7[1].v[i % 7] = (char)(111 + (i % 7));
        a8[0].v[i % 8] = 0; a8[1].v[i % 8] = (char)(111 + (i % 8));
        ab[0].v[i] = 0; ab[1].v[i] = (char)(111 + i);
    }
    s1.v[0] = 11; s2.v[0] = 12; s2.v[1] = 13;
    s3.v[0] = 21; s3.v[2] = 23;
    s4.v[0] = 31; s4.v[3] = 34;
    s6.v[0] = 41; s6.v[5] = 46;
    s7.v[0] = 51; s7.v[6] = 57;
    s8.v[0] = 61; s8.v[7] = 68;
    sb.v[0] = 71; sb.v[11] = 82;
    a1[0] = s1;
    expect("index1_payload", a1[0].v[0], 11);
    expect("index1_canary", a1[1].v[0], 111);
    a2[0] = s2;
    expect("index2_payload", a2[0].v[1], 13);
    expect("index2_canary", a2[1].v[0], 111);
    a3[0] = s3;
    expect("index3_payload", a3[0].v[2], 23);
    expect("index3_canary", a3[1].v[0], 111);
    expect("index3_canary2", a3[1].v[2], 113);
    a4[0] = s4;
    expect("index4_payload", a4[0].v[3], 34);
    expect("index4_canary", a4[1].v[0], 111);
    a6[0] = s6;
    expect("index6_payload", a6[0].v[5], 46);
    expect("index6_canary", a6[1].v[0], 111);
    expect("index6_canary4", a6[1].v[4], 115);
    a7[0] = s7;
    expect("index7_payload", a7[0].v[6], 57);
    expect("index7_canary", a7[1].v[0], 111);
    a8[0] = s8; /* 锚点 */
    expect("index8_payload", a8[0].v[7], 68);
    expect("index8_canary", a8[1].v[0], 111);
    ab[0] = sb; /* 锚点: >8 */
    expect("indexB_payload", ab[0].v[11], 82);
    expect("indexB_canary", ab[1].v[0], 111);
}

/* ③ 值语境 (`gen_expr` 的 Assign 臂 —— 这才是**活的**那一份；init.rs 的语句语境孪生
 * `gen_expr_assign` 实测零调用者): 赋值表达式作为左值被再次读取，各活站点必须各自有牙 */
static void asg_value_ctx(void) {
    struct S3 a3[2];
    struct S6 a6[2];
    struct SB ab[2];
    struct S3 s3;
    struct S6 s6;
    struct SB sb;
    int i, got;
    struct S3 var;
    struct S3 chain;
    struct SB chainB;
    for (i = 0; i < 3; i++) { a3[0].v[i] = 0; a3[1].v[i] = (char)(101 + i); }
    for (i = 0; i < 6; i++) { a6[0].v[i] = 0; a6[1].v[i] = (char)(101 + i); }
    for (i = 0; i < 12; i++) { ab[0].v[i] = 0; ab[1].v[i] = (char)(101 + i); }
    s3.v[0] = 11; s3.v[2] = 13;
    s6.v[0] = 21; s6.v[5] = 26;
    sb.v[0] = 61; sb.v[11] = 72;
    var.v[0] = 0; var.v[1] = 0; var.v[2] = 0;
    /* Index 形 (拷贝臂) 的赋值结果被当左值再读: ≤8 必须按**数据**交付 */
    got = (a3[0] = s3).v[2];
    expect("vctx3_result", got, 13);
    expect("vctx3_canary", a3[1].v[0], 101);
    got = (a6[0] = s6).v[5];
    expect("vctx6_result", got, 26);
    expect("vctx6_canary", a6[1].v[0], 101);
    /* Deref 形同上 */
    got = (*(&a3[0]) = s3).v[0];
    expect("vctxderef3_result", got, 11);
    /* Ident 形 (gen_aggregate_assign 路径) 的交付也必须同轴 */
    got = (var = s3).v[2];
    expect("vctxident3_result", got, 13);
    /* >8 形交**地址** (链式拷贝与内存返回同形): 消费端不得把地址当数据物化。
     * 修前即是静默错值 (尺寸 9..16 落在 `size() > 16` 与 ABI 分界 >8 的缝里),
     * 本站归一交付轴后转绿。 */
    got = (ab[0] = sb).v[11];
    expect("vctxB_result", got, 72);
    expect("vctxB_canary", ab[1].v[0], 101);
    /* 链式聚合赋值: 内层的交付形态必须与外层取源的方式同源 */
    chain = (a3[0] = s3);
    expect("chain3_payload", chain.v[2], 13);
    expect("chain3_canary", a3[1].v[0], 101);
    chainB = (ab[0] = sb);
    expect("chainB_payload", chainB.v[11], 72);
}

/* ④ CompoundLit 作 RHS: 聚合 rvalue 按地址交付, 宽度可表达也不得把地址当数据 */
static void asg_compound(void) {
    struct Q4 qa[2];
    struct S6 sa[2];
    struct S8 ea[2];
    qa[0].a = 0; qa[0].b = 0; qa[1].a = 111; qa[1].b = 112;
    sa[0].v[0] = 0; sa[0].v[5] = 0; sa[1].v[0] = 111; sa[1].v[5] = 116;
    ea[0].v[0] = 0; ea[0].v[7] = 0; ea[1].v[0] = 111; ea[1].v[7] = 118;
    qa[0] = (struct Q4){ 7, 9 };
    expect("cl4_a", qa[0].a, 7);
    expect("cl4_b", qa[0].b, 9);
    expect("cl4_canary", qa[1].a, 111);
    *(&sa[0]) = (struct S6){ { 31, 0, 0, 0, 0, 36 } };
    expect("cl6_head", sa[0].v[0], 31);
    expect("cl6_tail", sa[0].v[5], 36);
    expect("cl6_canary", sa[1].v[0], 111);
    *(&ea[0]) = (struct S8){ { 41, 0, 0, 0, 0, 0, 0, 48 } };
    expect("cl8_head", ea[0].v[0], 41);
    expect("cl8_tail", ea[0].v[7], 48);
    expect("cl8_canary", ea[1].v[0], 111);
}

/* ⑤ 带副作用的 RHS 只能被执行一次 (归一后 Index 的 desc 路径首次对 <=8 可达) */
static int sidefx;
static struct S3 sidemake(void) {
    struct S3 t;
    sidefx++;
    t.v[0] = 11; t.v[1] = 12; t.v[2] = 13;
    return t;
}
static void asg_single_eval(void) {
    struct S3 a3[2];
    int i;
    for (i = 0; i < 3; i++) { a3[0].v[i] = 0; a3[1].v[i] = (char)(101 + i); }
    sidefx = 0;
    a3[0] = sidemake();
    expect("sfx_once", sidefx, 1);
    expect("sfx_payload", a3[0].v[2], 13);
    expect("sfx_canary", a3[1].v[0], 101);
}

/* ⑦ 内存返回 (>16) 的聚合函数调用作 Index 形 RHS: 取源的交付分类必须认得
 * 「rax 已是 sret 缓冲地址」, 不能按寄存器交付 spill rax:rdx */
static struct SC mk24(void) {
    struct SC t;
    int i;
    for (i = 0; i < 24; i++) t.v[i] = (char)(20 + i);
    return t;
}
static void asg_sret_src(void) {
    struct SC ac[2];
    int i;
    for (i = 0; i < 24; i++) { ac[0].v[i] = 0; ac[1].v[i] = (char)(101 + i); }
    ac[0] = mk24();
    expect("sret_head", ac[0].v[0], 20);
    expect("sret_tail", ac[0].v[23], 43);
    expect("sret_canary", ac[1].v[0], 101);
}

/* ⑧ 寄存器返回 (SysV Integer 类 9..16 字节 = rax:rdx) 的聚合做源: 交付分类判它
 * 「不是缓冲地址」⇒ 必须把 rax **与 rdx** 两半一起 spill 进足够宽的帧槽再取槽地址。
 * 另两形检验结果值交付轴 (>8 交目标地址 / <=8 交数据): 语句表达式块值与链式赋值。
 * 观察点 = `gcc -std=gnu11 -O0` 直编实测 a:31 38 42 101 / b:61 72 / c:51 62 101。 */
static struct SB mk12(void) {
    struct SB t;
    int i;
    for (i = 0; i < 12; i++) t.v[i] = (char)(31 + i);
    return t;
}
static struct SB mk12b(void) {
    struct SB t;
    int i;
    for (i = 0; i < 12; i++) t.v[i] = (char)(51 + i);
    return t;
}
static void asg_reg_return_gt8(void) {
    struct SB ab[2];
    struct SB sb;
    struct SB t;
    struct SB x;
    int i;
    for (i = 0; i < 12; i++) { ab[0].v[i] = 0; ab[1].v[i] = (char)(101 + i); }
    sb.v[0] = 61; sb.v[11] = 72;
    ab[0] = mk12();
    expect("regB_w1", ab[0].v[0], 31);
    expect("regB_mid", ab[0].v[7], 38);
    expect("regB_w2", ab[0].v[8], 39); /* rdx 高半的第一字节: 撤 rdx 落槽即回到 0 */
    expect("regB_tail", ab[0].v[11], 42);
    expect("regB_canary", ab[1].v[0], 101);
    for (i = 0; i < 12; i++) t.v[i] = 0;
    t = ({ ab[0] = sb; }); /* 块值 = >8 聚合赋值 ⇒ 交的是目标地址 */
    expect("blkB_head", t.v[0], 61);
    expect("blkB_tail", t.v[11], 72);
    for (i = 0; i < 12; i++) x.v[i] = 0;
    x = (ab[0] = mk12b()); /* 链式: 内层 >8 赋值的结果值作外层源 */
    expect("chainB2_head", x.v[0], 51);
    expect("chainB2_tail", x.v[11], 62);
    expect("chainB2_canary", ab[1].v[0], 101);
}

/* ⑥ Member 锚点 (仅指**语句语境**: 该臂分发根本不看尺寸，任何聚合字段一律整体拷贝)
 * + 具名局部载荷锚点。Member 形的**结果值**交付不在这一组 —— 见 ⑨。 */
static void asg_anchor(void) {
    struct H3 h3;
    struct H6 h6;
    struct H7 h7;
    struct S3 s3; struct S6 s6; struct S7 s7;
    int i;
    for (i = 0; i < 8; i++) { h3.g[i] = (char)(121 + i); h6.g[i] = (char)(121 + i); h7.g[i] = (char)(121 + i); }
    for (i = 0; i < 3; i++) h3.m.v[i] = 0;
    for (i = 0; i < 6; i++) h6.m.v[i] = 0;
    for (i = 0; i < 7; i++) h7.m.v[i] = 0;
    s3.v[0] = 11; s3.v[2] = 13;
    s6.v[0] = 21; s6.v[5] = 26;
    s7.v[0] = 31; s7.v[6] = 37;
    h3.m = s3;
    expect("member3_payload", h3.m.v[2], 13);
    expect("member3_guard", h3.g[0], 121);
    h6.m = s6;
    expect("member6_payload", h6.m.v[5], 26);
    expect("member6_guard", h6.g[0], 121);
    h7.m = s7;
    expect("member7_payload", h7.m.v[6], 37);
    expect("member7_guard", h7.g[0], 121);
    {
        struct S3 var; /* 具名局部: 只有载荷牙 (帧槽布局不由语言保证相邻) */
        var.v[0] = 0; var.v[1] = 0; var.v[2] = 0;
        var = s3;
        expect("ident3_payload", var.v[2], 13);
    }
}

/* ⑨ Member 形的**结果值交付** —— f9 专家复审发现、独立实测坐定的第 9 个站点。
 * 该臂自写队集 (只列 Struct/Union/Array，既无尺寸轴也无 CompoundLit 条款)、
 * 整块拷贝后**不交付结果值**，与已归一的消费端 (`lvalue.rs` 按 `rvalue_is_buffer_addr`
 * 把 ≤8 的 `rax` 当**数据**读) 错开 ⇒ 值语境 / 拷贝初始化形交出指针字节。
 * 观察点 = `gcc -std=gnu11 -O0` 直编实测 (m3_ctx 13 / m12_ctx 32 / arrow 13 /
 * 嵌套 13 / CL 43 / call 73 且只求值一次 / 各 guard 111-125)。
 * 牙的归属 (实测而非推测): 在**归一后未接真源**的二进制 `83d8789d` 上本组有
 * **6 条端到端牙** (mem8_ctx / mem8_ci_head / mem8_ci_tail / memptr_ctx /
 * memnest_ctx / memcl_ctx 全部读出指针字节，FAILS=6)；>8 字段的两条
 * (memB_*) 与 memcall_* 在它上面**本来就是对的**，只作锚点。 */
static int sidefx9;
static struct S3 sides3(void) {
    struct S3 t;
    sidefx9++;
    t.v[0] = 71; t.v[1] = 72; t.v[2] = 73;
    return t;
}
static void asg_member_deliver(void) {
    struct H3 h, hcl, hcall;
    struct H8 h8;
    struct H12 hB;
    struct HH ho;
    struct S3 s, t3;
    struct SB sbB, tB;
    struct H3 *hp;
    int i, got;
    for (i = 0; i < 3; i++) {
        h.m.v[i] = 0; hcl.m.v[i] = 0; hcall.m.v[i] = 0; ho.h.m.v[i] = 0; t3.v[i] = 0;
    }
    for (i = 0; i < 8; i++) h8.m.v[i] = 0;
    for (i = 0; i < 12; i++) { hB.m.v[i] = 0; tB.v[i] = 0; }
    for (i = 0; i < 8; i++) {
        h.g[i] = (char)(121 + i); ho.h.g[i] = (char)(121 + i);
        hcl.g[i] = (char)(125 + i); hcall.g[i] = (char)(125 + i);
        hB.g[i] = (char)(111 + i);
        h8.g[i] = (char)(115 + i);
    }
    s.v[0] = 11; s.v[1] = 12; s.v[2] = 13;
    sbB.v[0] = 61; sbB.v[11] = 72;
    /* ≤8 字段: 赋值结果被当左值再读成员 —— 必须按**数据**交付 (归一前交指针) */
    got = (h.m = s).v[2];
    expect("mem8_ctx", got, 13);
    expect("mem8_side", h.m.v[0], 11); /* 赋值确实执行了一次 */
    expect("mem8_guard", h.g[0], 121);
    /* ≤8 字段: 赋值结果整体拷贝进另一个对象 */
    t3 = (h.m = s);
    expect("mem8_ci_head", t3.v[0], 11);
    expect("mem8_ci_tail", t3.v[2], 13);
    /* >8 字段: 交**目标地址** (与 ABI 分界 >8 同轴)，链式再拷必须拿到载荷 */
    got = (hB.m = sbB).v[11];
    expect("memB_ctx", got, 72);
    tB = (hB.m = sbB);
    expect("memB_ci_head", tB.v[0], 61);
    expect("memB_ci_tail", tB.v[11], 72);
    expect("memB_guard", hB.g[0], 111);
    /* `->` 形 (同一臂，目标经指针) */
    hp = &hcl;
    got = (hp->m = s).v[2];
    expect("memptr_ctx", got, 13);
    expect("memptr_side", hcl.m.v[2], 13);
    /* 嵌套成员链 */
    got = (ho.h.m = s).v[2];
    expect("memnest_ctx", got, 13);
    expect("memnest_guard", ho.h.g[0], 121);
    /* CL 作源的 Member 形: 宽度可表达也必须走整体拷贝 (地址交付) */
    got = (hcl.m = (struct S3) {{ 41, 42, 43 }}).v[2];
    expect("memcl_ctx", got, 43);
    expect("memcl_head", hcl.m.v[0], 41);
    expect("memcl_guard", hcl.g[0], 125);
    /* 尺寸恰为 8 的字段 + CL 作源: 宽度轴在这里**放行** (8 ∈ {1,2,4,8})，只有
     * CL 条款能拦住「把临时槽地址当数据写入」 —— Member 臂接上总分发的凭据。 */
    got = (h8.m = (struct S8) {{ 51, 52, 53, 54, 55, 56, 57, 58 }}).v[7];
    expect("mem8cl_ctx", got, 58);
    expect("mem8cl_head", h8.m.v[0], 51);
    expect("mem8cl_guard", h8.g[0], 115);
    /* 函数调用作源: 单次求值 + 结果值同轴 */
    got = (hcall.m = sides3()).v[2];
    expect("memcall_ctx", got, 73);
    expect("memcall_once", sidefx9, 1);
    expect("memcall_guard", hcall.g[0], 125);
}

/* ⑩ 非零**奇步长**的 Index 形: ② 组全部用下标 0，于是
 * `dst = base + idx * size` 这条缩放轴从来没有牙 —— 而 3/5/7 这类步长正是本站的轴。
 * 观察点 = `gcc -std=gnu11 -O0` 直编实测；canary 取下一元素的首字节 (8 字节写
 * 从下标 1/2 越出必踩它)。
 * 牙的归属: 本组对 **pre-D136** (`cfb33232`) 是端到端牙 (同一形状直接 SIGSEGV，
 * rc=139)；对 f9 返工**不是**牙 (返工前后均 FAILS=0) —— 它的价值是把缩放轴从
 * 下标 0 里拉出来，不虚构它抓到了返工自身的错。 */
static void asg_index_stride(void) {
    struct S3 a3[5];
    struct S5 b5[4];
    struct S7 c7[4];
    struct S3 s, u3;
    struct S5 s5;
    struct S7 s7;
    int i, k, got;
    s.v[0] = 11; s.v[1] = 12; s.v[2] = 13;
    for (i = 0; i < 5; i++) s5.v[i] = (char)(21 + i);
    for (i = 0; i < 7; i++) s7.v[i] = (char)(31 + i);
    for (i = 0; i < 5; i++) { a3[i].v[0] = 111; a3[i].v[1] = 112; a3[i].v[2] = 113; }
    for (i = 0; i < 4; i++) {
        b5[i].v[0] = 121; b5[i].v[1] = 122; b5[i].v[2] = 123;
        b5[i].v[3] = 124; b5[i].v[4] = 125;
        c7[i].v[0] = 121; c7[i].v[6] = 125;
    }
    a3[1] = s;
    expect("stride3_payload", a3[1].v[2], 13);
    expect("stride3_head", a3[1].v[0], 11);
    expect("stride3_guard", a3[2].v[0], 111);
    expect("stride3_guard_far", a3[3].v[2], 113);
    expect("stride3_low", a3[0].v[2], 113);
    b5[2] = s5;
    expect("stride5_payload", b5[2].v[4], 25);
    expect("stride5_head", b5[2].v[0], 21);
    expect("stride5_guard", b5[3].v[0], 121);
    expect("stride5_guard_far", b5[3].v[2], 123);
    c7[1] = s7;
    expect("stride7_payload", c7[1].v[6], 37);
    expect("stride7_head", c7[1].v[0], 31);
    expect("stride7_guard", c7[2].v[0], 121);
    /* 运行期下标 (非常量缩放) + 越界落在最后一项之后的 canary 上 */
    k = 3;
    a3[k] = s;
    expect("stridevar_payload", a3[k].v[2], 13);
    expect("stridevar_guard", a3[4].v[0], 111);
    /* 非零下标的结果值交付 (与 ⑨ 同轴，不同臂) */
    got = (a3[1] = s).v[2];
    expect("stride3_ctx", got, 13);
    u3.v[0] = 0; u3.v[1] = 0; u3.v[2] = 0;
    u3 = (a3[1] = s);
    expect("stride3_ci", u3.v[2], 13);
    expect("stride3_ctxguard", a3[2].v[0], 111);
}

/* ⑪ 跨求值顺序 / 暂存落槽 / callee 解析 —— f10 专家复审坐定、独立实测复核的
 * 三条本站回归 (三态台账见 .work_tmp/d136/f9b/run_f10.out):
 *  · `*(pick(…)) = s` : Deref 臂历史上先算源 (rsi) 再 `gen_expr(ptr_e)`，那个
 *    调用的参数装载 (rdi/rsi/rcx/r8-r10) 踩掉刚放好的源地址 ⇒ `rep movsb` 从野
 *    地址取源，返工前件 `fe9aa0a5` 实测 rc=139、pre-D136 件 rc=0 ⇒ 本站引入。
 *  · `x = (bump(), src)` : 非 lvalue 源走通用尾路径，该臂历史上自写
 *    `dst_off - padded(sz)` 当暂存区 —— 本仓帧槽按 8 字节递减连续分配，那段
 *    正是**紧邻的活变量** ⇒ 静默写坏邻居 (返工前件 victim 被覆写成 x 的副本)。
 *  · `x = f3()` 且 `f3` 是**函数指针变量**: 聚合快路径只看「callee 是不是
 *    Ident」⇒ 发出 `call f3`，链接期 undefined reference (≤8 半本站引入；>8 半
 *    pre 件同坏 ⇒ 先于本站，修它不构成本站的牙)。 */
struct S3 g11a3[4];
struct S5 g11a5[4];
struct S3 g11q3; /* 全局函数指针的返回值落点 (全局目标 = staged 路径) */
static int tick_11;
static int bump_11(void) {
    tick_11++;
    return 7;
}
static struct S3 mk3_11(void) {
    struct S3 s;
    s.v[0] = 5;
    s.v[1] = 6;
    s.v[2] = 7;
    return s;
}
static struct SB mk12_11(void) {
    struct SB s;
    int i;
    for (i = 0; i < 12; i++) s.v[i] = (char)(101 + i);
    return s;
}
/* 六个参数: 把 rdi/rsi/rcx/r8/r9/r10 全部写一遍 —— 目标地址若靠寄存器活着
 * 穿过这次调用, 只有真源 (压栈) 能保住它 */
static struct S3 *pick3_11(int i, int j, int k, int l, int m, int n) {
    return &g11a3[(i + j + k + l + m + n) & 3];
}
static struct S5 *pick5_11(int i, int j, int k, int l, int m, int n) {
    return &g11a5[(i + j + k + l + m + n) & 3];
}
static struct S3 g11fp3(void) { return mk3_11(); }

static void asg_call_in_pointer_expr(void) {
    struct S3 s3;
    struct S5 s5;
    int i;
    for (i = 0; i < 3; i++) s3.v[i] = (char)(11 + i);
    for (i = 0; i < 5; i++) s5.v[i] = (char)(21 + i);
    for (i = 0; i < 4; i++) {
        g11a3[i].v[0] = 91;
        g11a3[i].v[1] = 92;
        g11a3[i].v[2] = 93;
        g11a5[i].v[0] = 61;
        g11a5[i].v[2] = 63;
        g11a5[i].v[4] = 65;
    }
    /* (1+1+1+1+1+1) & 3 = 2 */
    *(pick3_11(1, 1, 1, 1, 1, 1)) = s3;
    expect("ptrcall3_head", g11a3[2].v[0], 11);
    expect("ptrcall3_payload", g11a3[2].v[2], 13);
    expect("ptrcall3_guard_next", g11a3[3].v[0], 91);
    expect("ptrcall3_guard_prev", g11a3[1].v[2], 93);
    /* 目标与源**都是**调用: 两侧的临时槽与寄存器必须互不干涉 */
    *(pick3_11(0, 0, 0, 0, 0, 0)) = mk3_11();
    expect("dcall3_head", g11a3[0].v[0], 5);
    expect("dcall3_payload", g11a3[0].v[2], 7);
    expect("dcall3_guard_next", g11a3[1].v[1], 92);
    /* (2+0+0+0+0+0) & 3 = 2, 尺寸 5 */
    *(pick5_11(2, 0, 0, 0, 0, 0)) = s5;
    expect("ptrcall5_head", g11a5[2].v[0], 21);
    expect("ptrcall5_payload", g11a5[2].v[4], 25);
    expect("ptrcall5_guard_next", g11a5[3].v[0], 61);
    expect("ptrcall5_guard_prev", g11a5[1].v[4], 65);
}

static void asg_reg_src_staging(void) {
    struct S3 src, alt, x, victim3;
    struct SB srcb, xb, victimb;
    int i, flag;
    for (i = 0; i < 3; i++) src.v[i] = (char)(40 + i);
    for (i = 0; i < 3; i++) alt.v[i] = (char)(50 + i);
    for (i = 0; i < 3; i++) x.v[i] = 0;
    for (i = 0; i < 3; i++) victim3.v[i] = (char)(1 + i);
    for (i = 0; i < 12; i++) srcb.v[i] = (char)(60 + i);
    for (i = 0; i < 12; i++) xb.v[i] = 0;
    for (i = 0; i < 12; i++) victimb.v[i] = (char)(21 + i);
    tick_11 = 0;
    /* 逗号表达式作源: 既不是 lvalue 也不是 CompoundLit ⇒ 只能走通用尾路径 */
    x = (bump_11(), src);
    expect("stage3_payload", x.v[2], 42);
    expect("stage3_head", x.v[0], 40);
    expect("stage3_once", tick_11, 1);
    expect("stage3_guard", victim3.v[0], 1);
    expect("stage3_guard_mid", victim3.v[2], 3);
    /* 条件表达式作源: 同一条尾路径的另一形态 */
    flag = 1;
    x = (flag ? alt : src);
    expect("cond3_payload", x.v[2], 52);
    expect("cond3_guard", victim3.v[1], 2);
    /* >8 的寄存器返回两半 (rax:rdx) 也走同一条落槽路径。本站只负责「暂存区
     * 踩邻居」这一轴: v[8..12] 的**载荷**缺口是另一回事 —— 聚合 lvalue 经逗号
     * / 条件表达式转成 rvalue 时只装载低 8 字节 (高半 rdx 从不设)，实测
     * pre-D136 (`cfb33232`) / 返工前件 (`fe9aa0a5`) / 返工后新件**三态同坏**
     * (`m5 hi=0` 而 gcc 得 71) ⇒ 先于本站的正交缺陷, 只登记 (§0.3 D148)，
     * 不并入本站 (故这里不设 v[11] 的 expect, 不把错值当基线)。 */
    xb = (bump_11(), srcb);
    expect("stage12_head", xb.v[0], 60);
    expect("stage12_once", tick_11, 2);
    expect("stage12_guard", victimb.v[0], 21);
    expect("stage12_guard_hi", victimb.v[11], 32);
}

static void asg_fnpointer_src(void) {
    struct S3 (*f3)(void);
    struct SB (*f12)(void);
    struct S3 x3, victim3;
    struct SB y12;
    int i;
    for (i = 0; i < 3; i++) x3.v[i] = 0;
    for (i = 0; i < 3; i++) victim3.v[i] = (char)(80 + i);
    for (i = 0; i < 12; i++) y12.v[i] = 0;
    f3 = mk3_11;
    x3 = f3();
    expect("fnp3_head", x3.v[0], 5);
    expect("fnp3_payload", x3.v[2], 7);
    expect("fnp3_guard", victim3.v[0], 80);
    /* `(*fp)()` : Deref 壳是函数指示符转换, 同一条判据 */
    for (i = 0; i < 3; i++) x3.v[i] = 0;
    x3 = (*f3)();
    expect("fnp3_deref_payload", x3.v[2], 7);
    expect("fnp3_deref_guard", victim3.v[2], 82);
    /* >8 半: pre-D136 件同样链接失败 ⇒ 先于本站, 本条不是本站的牙 */
    f12 = mk12_11;
    y12 = f12();
    expect("fnp12_lo", y12.v[0], 101);
    expect("fnp12_mid", y12.v[5], 106);
    expect("fnp12_hi", y12.v[11], 112);
    /* 全局函数指针变量 (is_global_var 那半条判据) + 全局目标 (staged 路径) */
    g11q3 = g11fp3();
    expect("fnp3_globvar_payload", g11q3.v[2], 7);
    expect("fnp3_globvar_head", g11q3.v[0], 5);
}

static struct Q4 g12q; /* 全局目标 (避开与其它组同名的全局 —— §0.3 D145) */

static void asg_cast_wrapped_cl(void) {
    struct Q4 v12id, v12dq, v12qa[2];
    struct Q4 *v12qp = &v12dq;
    struct H8 v12w;  /* 字段恰为 8 字节: 宽度轴为假, 只有 CL 条款能拦「地址当数据」 */
    struct H3 v12h3; /* 字段 3 字节: 宽度轴本已兜住, 只钉「不因包装掉出拷贝臂」 */
    struct S1 v12c1;
    struct S2 v12c2;
    struct S4 v12s4;
    int i, t12;
    v12id.a = v12id.b = -1;
    v12dq.a = v12dq.b = -1;
    for (i = 0; i < 2; i++) { v12qa[i].a = -1; v12qa[i].b = -1; }
    v12w.m.v[0] = 0; v12w.m.v[7] = 0; v12w.g[0] = 91; v12w.g[7] = 92;
    v12h3.m.v[0] = 0; v12h3.m.v[2] = 0; v12h3.g[0] = 93;
    v12c1.v[0] = 0; v12c2.v[0] = 0; v12c2.v[1] = 0;
    v12s4.v[0] = 0; v12s4.v[3] = 0;
    g12q.a = -1; g12q.b = -1;
    /* Ident 形 (f11 实测返工前件交出栈地址低 4 字节) */
    v12id = (struct Q4)(struct Q4){14, 15};
    expect("cl12_ident_a", v12id.a, 14);
    expect("cl12_ident_b", v12id.b, 15);
    /* Index 形: 非零下标 + 邻居锚点 */
    v12qa[1] = (struct Q4)(struct Q4){16, 17};
    expect("cl12_idx_a", v12qa[1].a, 16);
    expect("cl12_idx_b", v12qa[1].b, 17);
    expect("cl12_idx_neighbor", v12qa[0].a, -1);
    /* Deref 形 —— 目标**刻意用独立对象 v12dq**, 不与 Member 形共用:
       f10 的取证探针 m4.c 里 `gp = &hd.h` 让 Deref 写覆盖同一个对象,
       `member=` 打印的是最后写者留下的字节, 结构上量不到 Member 臂
       (f11 实测坐实, 见 §0.3 D149 的订正)。 */
    *v12qp = (struct Q4)(struct Q4){18, 19};
    expect("cl12_deref_a", v12qp->a, 18);
    expect("cl12_deref_b", v12qp->b, 19);
    /* Member 形 (唯一历史上剥了壳的那一臂) + 紧邻 guard */
    v12w.m = (struct S8)(struct S8){101, 102, 103, 104, 105, 106, 107, 112};
    expect("cl12_member_lo", v12w.m.v[0], 101);
    expect("cl12_member_hi", v12w.m.v[7], 112);
    expect("cl12_member_guard", v12w.g[0], 91);
    expect("cl12_member_guard_hi", v12w.g[7], 92);
    v12h3.m = (struct S3)(struct S3){7, 8, 9};
    expect("cl12_member3_lo", v12h3.m.v[0], 7);
    expect("cl12_member3_hi", v12h3.m.v[2], 9);
    expect("cl12_member3_guard", v12h3.g[0], 93);
    /* 尺寸 1 / 2 / 4: 宽度轴为假, 这三档历史上完全靠 CL 条款 */
    v12c1 = (struct S1)(struct S1){77};
    expect("cl12_sz1", v12c1.v[0], 77);
    v12c2 = (struct S2)(struct S2){88, 99};
    expect("cl12_sz2_lo", v12c2.v[0], 88);
    expect("cl12_sz2_hi", v12c2.v[1], 99);
    v12s4 = (struct S4)(struct S4){21, 22, 23, 24};
    expect("cl12_sz4_lo", v12s4.v[0], 21);
    expect("cl12_sz4_hi", v12s4.v[3], 24);
    /* 全局目标 (通用回退臂可达性) */
    g12q = (struct Q4)(struct Q4){30, 31};
    expect("cl12_glob_a", g12q.a, 30);
    expect("cl12_glob_b", g12q.b, 31);
    /* 值语境: 包装形赋值的结果值交付。刻意写成独立语句 —— 同一个 printf 里
       取 `(...).b` 与读 `v12id.a` 的实参求值顺序**未规定** (gcc -O0 右到左
       给出 41/-1、dcc 左到右给出 41/40), 那种差异是另一回事, 不得当基线抄。 */
    t12 = (v12id = (struct Q4)(struct Q4){40, 41}).b;
    expect("cl12_vctx_result", t12, 41);
    expect("cl12_vctx_target", v12id.a, 40);
    /* 裸复合字面量对照: 这条历史上就对 (四处站点传的 bool 都是真) */
    v12id = (struct Q4){50, 51};
    expect("cl12_bare_a", v12id.a, 50);
    expect("cl12_bare_b", v12id.b, 51);
}

int main(void) {
    asg_deref();
    asg_index();
    asg_value_ctx();
    asg_compound();
    asg_single_eval();
    asg_sret_src();
    asg_reg_return_gt8();
    asg_anchor();
    asg_member_deliver();
    asg_index_stride();
    asg_call_in_pointer_expr();
    asg_reg_src_staging();
    asg_fnpointer_src();
    asg_cast_wrapped_cl();
    printf("FAILS=%d\n", fails);
    return fails;
}
