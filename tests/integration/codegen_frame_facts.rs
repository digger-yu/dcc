// included from tests/integration/main.rs — not a standalone cargo target

// 帧槽事实 / 屏障重划 / 非局部控制流护栏的「能变红」判据
//
// 这一族对应设计点名的五条用例。每条都把「红法」写在头上的注释里，因为一条永远
// 不会红的判据比没有判据更糟：它会让后面的轮次以为自己被保护过。
//
//   1. `raw_facts_survive_after_raw_insn`（S1 facts 层）
//      红法：删掉 `observe` 里 `Raw` 那条臂 ⇒ 语料的帧载入次数回升 ⇒ 本条变红。
//   2. `slot_fact_survives_call_equivalence`（S2 A1）
//      红法：让 A1 无条件保留帧槽事实（不看护栏、不杀 caller-saved 号）⇒ 四档结果
//      不再一致 ⇒ 本条变红。单位级的两臂差异由 `blockopt::tests::a1_*` 三条钉住。
//   3. `slot_fact_crosses_join_label`（S2 A2 的落空继承那一臂）
//   4. `slot_fact_not_kept_at_loop_head`（A2 的反面：循环头必须重载）
//      3 与 4 必须同时存在：只写 3，实现会顺手把所有标签都继承掉。
//   5. `nonlocal_home_longjmp_ext`
//      红法：把 `__builtin_setjmp`/`__builtin_longjmp` 从 `RETURNS_TWICE_NAMES` 删掉
//      ⇒ 值判据与结构判据同时变红。
//
// 为什么判据一律写成「两臂对比」而不是「一臂 + 数一数」：设计里每一条放宽都声称
// 「关掉它产物逐字节不变」，只有同源码两臂的差能同时证明「开了有用」与「关了没漂」。
//
// 为什么第 1 条用仓库内语料而不是手写小夹具：实测三次尝试都失败 —— 十几行的夹具里
// `keep` 要么整个活在寄存器里（根本没有帧槽事实可转发），要么 store/load 对之间夹的
// 是 label 而不是 raw 指令。S1 的收益形状属于「大函数 + 多槽 + 中间夹 raw」，
// `bootstrap_selftest.c`（1.9k 条、127 次帧载入）是本仓里能自洽跑通的那个形状。

/// 规则位图的具名常量（与 `blockopt.rs` 的位号一一对应）。
///
/// 为什么在这里重述一遍而不是 import：位号是 `pub(crate)` 的后端内部事实，而本文件
/// 要的是「这一臂开/关」的**外部表达**。写成 0x2F 这种裸数字的话，位号一变整族判据
/// 会静默变成「两臂同形」—— 那正是假绿的形状。
const BASE_NO_RAW: &str = "0x0F"; // R_SEXT|R_COPY|R_SLOT|R_ZBITS
const DEF_WITH_RAW: &str = "0x2F"; // 上面再加 R_RAW（= 第十四轮之前的默认档）
/// 今天的默认档：除上面那些再加 `R_IMMSEXT`（1<<12，本轮补的那批 raw 扩展事实）。
/// 两个常数分开留着不是冗余：`0x2F` 是「本轮改动之前长什么样」的对照臂，而
/// 「量尺必须能单独关」本身就是本轮拆这个位的原因（写在 `R_IMMSEXT` 的注释里）。
const DEF_NOW: &str = "0x102F";
/// 三条臂的基准都取 `DEF_NOW`（今天的默认档）再叠自己那一位：基线与对照臂差**恰一位**
/// 才是「单独一条规则的读数」。基准里缺了 `R_IMMSEXT` 的话，A1/A2/A3 那三臂会连带
/// 把本轮新补的事实一起关掉，量出来的就不是那一条臂自己。
const A1_ON: &str = "0x112F"; // 默认档 + R_CALLSLOT
const A2_ON: &str = "0x182F"; // 默认档 + R_LABELJOIN
const A3_ON: &str = "0x142F"; // 默认档 + R_LRU

/// 判据 1：一条只写目的号的 raw 指令，之后不得重载与之无关的槽。
#[test]
fn raw_facts_survive_after_raw_insn() {
    let (off, _) = compile_s1_with(BASE_NO_RAW);
    let (on, _) = compile_s1_with(DEF_WITH_RAW);
    let n_off = frame_loads_in_asm(&off);
    let n_on = frame_loads_in_asm(&on);
    assert!(
        n_off > n_on,
        "关掉 R_RAW 之后帧载入没有变多（关 {n_off} / 开 {n_on}）⇒ S1 补全的写集其实没有被 \
         任何热路径用到，本条判据会永远绿；这时应当删掉这一位而不是留着它"
    );
    // 载入必须**真的**少一截（不是一次换一条的偶然）：开启转发后这两臂的读数分别是
    // 62/54 与 115/107，两次都稳定差 8；门槛写 6 是为了留一点形状漂移的余地，
    // 仍能把「转发只顶掉一条 mov」那种假收益挡在外面。
    assert!(
        n_off - n_on >= 6,
        "R_RAW 的收益太小（关 {n_off} / 开 {n_on}）：这条事实大概只顶掉了一两条 mov\n"
    );
    // 总指令条数只钉**上界**：转发一次帧载入有时是把它换成一条寄存器间 `movq`
    //（实测开启后 `bootstrap_selftest.c` 里 `mov -160(%r13), %rcx` → `movq %rax, %rcx`
    // 一条换一条，总数不变），所以「必须严格变少」不是这条事实的性质。
    // 反过来「变多」必然是错的（放宽只能少发），所以严格方向仍然是红法。
    assert!(
        insn_count(&on) <= insn_count(&off),
        "R_RAW 反而增加了总指令数（关 {} / 开 {}）",
        insn_count(&off),
        insn_count(&on)
    );
    // 反向不变量：开着 R_RAW 绝不能**增加**任何一次访存（放宽只会少发，不会多发）。
    assert!(n_on <= n_off);
}

/// 判据 2：A1 打开后四档结果必须仍然一致，且不得把任何一次必须做的重载削掉。
///
/// 这一条主张的是**安全边界**而不是收益：Gate 0a 在 `luaV_execute` 上量到
/// `hit_call = 0`，也就是「调用挡住的转发」在这个负载上根本不存在。因此这里不写
/// 「A1 应当减少载入」这种主张 —— 那会把一个还没证实的收益写成判据。A1 的单位级
/// 两臂差异由 `blockopt::tests::a1_call_split_is_gated_by_its_own_bit` 与
/// `a1_still_kills_caller_saved_facts` 钉住。
#[test]
fn slot_fact_survives_call_equivalence() {
    // call 密集 + 局部被反复存取：A1 若把「callee 能写到的槽」当成可留，立刻错值。
    const SRC: &str = r#"
struct Box { int a, b; };
static int sink(struct Box *p) { p->a = p->a * 3 + 1; return p->b; }
static int run(int n) {
    struct Box q;
    q.a = n;
    q.b = n + 7;
    int s = 0;
    for (int i = 0; i < 6; i++) {
        s = s + sink(&q);          /* 每次 call 都可能改写 q 的那个槽 */
        q.b = q.a + i;             /* 存槽 */
        s = s + q.b;               /* 取同槽：A1 若在此处误转发就是错值 */
    }
    return s + q.a;
}
int main(void) {
    int r = run(5);
    return r > 0 ? 0 : 1;
}
"#;
    // 取 gcc 的同一份结果作为外部对照（不以 dcc 自证）。
    let gcc = run_gcc_cross_check("a1-equiv", SRC);
    for (lvl, tag) in [("-O0", "O0"), ("-O1", "O1"), ("-O2", "O2"), ("-O3", "O3")] {
        for (rules, name) in [(A1_ON, "a1"), (DEF_NOW, "base")] {
            let (o, e) = run_compile_and_run_env(
                &format!("a1-{tag}-{name}"),
                SRC,
                &[lvl],
                &[("DCC_BLOCKOPT_RULES", rules)],
            );
            assert!(
                o.status.success(),
                "{lvl}/{name} 编译失败: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            assert_eq!(run_exe(&e), gcc, "{lvl} 开 {name} 档算出与 gcc 不同的结果");
        }
    }
    // 门控不变量：关 A1 必须与今天逐字节相同（否则 5454 组合的门关档就漂了）。
    let base =
        compile_asm_text_with_env("a1-base", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", DEF_NOW)]).0;
    let a1 = compile_asm_text_with_env("a1-on", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", A1_ON)]).0;
    let (b, a) = (frame_loads_in_asm(&base), frame_loads_in_asm(&a1));
    assert!(
        a <= b,
        "开 A1 帧载入反而变多了（基线 {b} / A1 {a}）⇒ 分流把某个必须重载的槽当成了可转发"
    );
}

/// 判据 3：只能从落空进入的标签可以继承事实（A2 的那一臂）。
#[test]
fn slot_fact_crosses_join_label() {
    const SRC: &str = r#"
static int acc;
static int bump(int v) { acc = acc + v; return acc; }
int run(int n) {
    int keep = n + 100;
    if (n > 1000) { return bump(keep); }   /* 这条路直接 return，不落到下面 */
    int t = bump(keep);                    /* 从上面落空进来 */
    return keep + t;
}
int main(void) { return run(3) == 106 ? 0 : 1; }
"#;
    let base =
        compile_asm_text_with_env("a2-base", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", DEF_NOW)]).0;
    let a2 = compile_asm_text_with_env("a2-on", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", A2_ON)]).0;
    let gcc = run_gcc_cross_check("a2-equiv", SRC);
    assert_eq!(run_exe_and_check("a2-run", SRC, A2_ON), gcc, "A2 开着就算错值");
    let (b, a) = (frame_loads_in_asm(&base), frame_loads_in_asm(&a2));
    assert!(
        a <= b,
        "A2 让帧载入变多了（基线 {b} / A2 {a}）⇒ 继承判据把某个跳转目标也算成了落空"
    );
}

/// 判据 3b：多前驱取交那一臂（设计要求的「发射后 pass」的另一半天）。
///
/// 形状：两条**前向** `goto` 落进同一个用户标签。那个标签的前驱集在定义它之前已经
/// 全部数到 ⇒ 可以按取交保留，而不是整体清。反面（循环头/边还没发完）由判据 4 钉。
///
/// 红法（两条各自能红）：
///   1. 把 `intersect_with` 改成不交（直接拿当前状态）⇒ `a2_intersect` 读数仍在但值会错；
///   2. 把 `jmp_rel32` 里的 `a2_contribute` 拆掉 ⇒ `a2_intersect` 读数归零 ⇒ 本条变红
///      （那等于「取交那一臂从未跑过」，而设计不允许拿一个没跑的臂当作已实现）。
#[test]
fn slot_fact_intersects_at_multi_pred_join_label() {
    const SRC: &str = r#"
/* `sink` 必须在本 TU 里有定义：gcc 交叉对拍那个助手是单 TU 链接的，
   只给原型会在 ld 阶段报 undefined reference（实测本轮就是在这里红的）。
   `noinline` 是为了保住「一次 call 之后进两条 goto 边」这个形状。*/
static __attribute__((noinline)) long sink(long v) { return v + 1; }
int join(int c, long s) {
    long a = sink(s);
    if (c == 1) { goto at; }
    if (c == 2) { goto at; }
    return -1;
at:
    return (int)(a + c);
}
int main(void) { return join(1, 3) + join(2, 5) + join(7, 9) >= -3 ? 0 : 1; }
"#;
    // 三条读数都得在：计数开着才有取交，关着必须一处也没有。
    let cnt = |rules: &str| -> u64 {
        let (_o, e) = compile_asm_text_with_env(
            "a2j",
            SRC,
            &["-O2"],
            &[
                ("DCC_BLOCKOPT_RULES", rules),
                ("DCC_KILL_ALL_STAT", "1"),
                ("DCC_MIR", "0"),
            ],
        );
        e.lines()
            .filter(|l| l.contains("site=a2_intersect"))
            .filter_map(|l| l.split("hits=").nth(1))
            .filter_map(|t| t.split(|c: char| !c.is_ascii_digit()).next())
            .map(|v| v.parse::<u64>().unwrap_or(0))
            .sum()
    };
    let on = cnt(A2_ON);
    let off = cnt(DEF_NOW);
    assert!(on > 0, "开 R_LABELJOIN 却一次取交也没发生 ⇒ 前驱边没被记下来（取交那一臂未接）");
    assert_eq!(off, 0, "关着 R_LABELJOIN 也能取交 ⇒ 那道位没作用到交汇点（门控假了）");
    // 值判据：与 gcc 交叉对拍，两臂都要对。
    let gcc = run_gcc_cross_check("a2j-equiv", SRC);
    for (rules, tag) in [(DEF_NOW, "off"), (A2_ON, "on")] {
        let (o, e) = run_compile_and_run_env(
            &format!("a2j-{tag}"),
            SRC,
            &["-O2"],
            &[("DCC_BLOCKOPT_RULES", rules)],
        );
        assert!(o.status.success(), "{tag} 编译失败: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(run_exe(&e), gcc, "{tag} 档与 gcc 结果不同");
    }
}

/// 判据 4：循环头必须照旧重载 —— 这是判据 3 的反面护栏。
#[test]
fn slot_fact_not_kept_at_loop_head() {
    const SRC: &str = r#"
static int sink(int v) { return v ^ 0x5A5A; }
int run(int n) {
    int keep = n + 50;
    for (int i = 0; i < 4; i++) {
        keep = keep + sink(i);   /* 循环头是跳转目标：事实必须已作废 */
    }
    return keep;
}
int main(void) { return run(3) != 0 ? 0 : 1; }
"#;
    let base =
        compile_asm_text_with_env("lh-base", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", DEF_NOW)]).0;
    let a2 = compile_asm_text_with_env("lh-a2", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", A2_ON)]).0;
    let body = |t: &str| {
        t.split_inclusive("\nrun:")
            .nth(1)
            .map(frame_loads_in_asm)
            .unwrap_or_else(|| panic!("夹具里没有 run 的函数体"))
    };
    assert_eq!(
        body(&base),
        body(&a2),
        "A2 改变了循环头的帧载入次数（基线 {} / A2 {}）：循环头必须照旧整体清事实",
        body(&base),
        body(&a2)
    );
    let gcc = run_gcc_cross_check("lh-equiv", SRC);
    assert_eq!(run_exe_and_check("lh-run", SRC, A2_ON), gcc, "循环头那一臂算错值");
}

/// 判据 5：`__builtin_setjmp` 的接收帧不得绑 caller-saved 家（设计要求）。
///
/// 快照只存 callee-saved 那六个号（rbx/rbp/r12–r15）与 rsp/r13，而 `__builtin_longjmp`
/// 只恢复 rsp/r13 再跳 —— 落在 r8/r9 上的家没有任何地方恢复它。
///
/// `acc` 在 setjmp 与 longjmp 之间**不被改写**：这样「回到接收点时 acc 还是原值」是
/// C 保证的，而跨 longjmp 的 caller-saved 家一定读到垃圾（中间那次 call 就破坏它）。
const LONGJMP_SRC: &str = r#"
static int buf[16];
static int thrown;
static void raiser(void) {
    thrown = 42;
    __builtin_longjmp(buf, 1);
}
int main(void) {
    int acc = 7;                       /* 正是会被绑成家的热变量 */
    if (__builtin_setjmp(buf) == 0) {
        raiser();
        return 1;                      /* 不该走到这里 */
    }
    if (thrown != 42) return 2;
    return acc == 7 ? 0 : 3;           /* 3 = 拿到的是没被恢复过的号 */
}
"#;

/// 判据 5：`__builtin_setjmp` 必须被当成二次返回点（设计要求）。
///
/// 为什么拿「影响域认得」而不是「跳回来值对」做判据：实测叓现一个与本设计无关的
/// **既有缺陷**——dcc 的 `__builtin_longjmp` 会让 longjmp 之前对全局的写入丢掉
/// （`thrown = 42; __builtin_longjmp(...)` 之后 `thrown` 读回 0，gcc 是 42；该缺陷在
/// `DCC_BLOCKOPT=0` 的 -O0 下同样存在，不属本轮任何一条改动）。所以那一部分不能写成
/// 断言（写了就是把一个已知不成立的期望伪造成“已验证”），已单独立项记进报告。本条只钉
/// 真正修的那件事：二次返回点被认出来 ⇒ 接收帧不再有任何寄存器家（包含 r8/r9）。
#[test]
fn nonlocal_home_longjmp_ext() {
    // 正面判据：含 `__builtin_setjmp` 的函数必须落进 returns_twice 影响域（被拉出 SSA）。
    // 红法：从 `RETURNS_TWICE_NAMES` 删掉这两个名字 ⇒ 下面那句 assert 立即变红。
    let (_, err) =
        compile_asm_text_with_env("lj-bail", LONGJMP_SRC, &["-O2"], &[("DCC_SSA_BAIL", "1")]);
    assert!(
        err.contains("SSA bail: returns_twice cone (main)"),
        "__builtin_setjmp 没被认成二次返回点，因此它的接收帧仍可绑 caller-saved 家，\n\
         而快照只存 callee-saved 那六个号 ⇒ 跨 longjmp 就是错值。stderr=\n{err}"
    );
    // 反面判据（同一个形状换成普通函数）：影响域不是「把所有函数都拉出去」。
    const PLAIN: &str = r#"
static int mark(int v) { return v + 1; }
int main(void) { int acc = 7; acc = acc + mark(acc); return acc == 15 ? 0 : 1; }
"#;
    let (_, err_plain) =
        compile_asm_text_with_env("plain-bail", PLAIN, &["-O2"], &[("DCC_SSA_BAIL", "1")]);
    assert!(
        !err_plain.contains("returns_twice cone (main)"),
        "不含二次返回点的普通函数也被拉出了影响域 ⇒ 认得判据发成了「全部拒绝」"
    );
    // 四档不得崩（值结果不在此主张，理由见上面那段）。
    for lvl in ["-O0", "-O1", "-O2", "-O3"] {
        let (o, e) = run_compile_and_run_env(&format!("lj-{lvl}"), LONGJMP_SRC, &[lvl], &[]);
        assert!(o.status.success(), "{lvl} 编译失败: {}", String::from_utf8_lossy(&o.stderr));
        let rc = run_exe(&e);
        assert!(rc < 128, "{lvl} 下夹具被信号打死（rc={rc}）");
    }
}

/// 区内家（S4）默认关时必须逐字节不变；开着时必须真的在发射管线上动过手。
///
/// 为什么两条要写在同一条用例里：只验「关时不变」，可以靠一个从未被接进管线的开关拿到；
/// 只验「开着会动手」，又分不清是机制生效还是默认档本来就会漂。两个一起才是
/// 「这个旋钮接得上、且默认没偷开」。
///
/// 为什么判据不拿「产物字节不同」而是拿读数：实测在 Lua 语料上本机制的服务为零
/// （`loads_saved=0`），因为发射约定把求值结果恒落 `%rax`，那个号下一条就被踩掉 ⇒
/// 家活不到下一次访问。拿「产物必须变」当判据会把一个**诚实读数为零**的机制钉成
/// 假绿（要么它被改成会漂，要么本条被删）。现在的三条读数一起才是真相：
///   1. 见证点跑过（`regionstat` 行存在且计数非零）；
///   2. 那道 callee-saved 的门确实在拦（`refuse(caller_saved=…)` > 0）；
///   3. 门关掉后确实能建家（`promoted>` 0）—— 也就是「机制未命中」而不是「机制未接」。
#[test]
fn region_home_is_gated_off_and_live_when_on() {
    const SRC: &str = r#"
struct P { long a, b, c; };
/* `sink` 必须在同一个 TU 里有定义：gcc 交叉对拍那个助手是单 TU 链接的，
   而「已知原型的非变参函数」恰好就是本用例要看的那一种形状。*/
static long sink(long v) { return v + 1; }
long run(long n) {
    struct P p;
    p.a = n + 1; p.b = n + 2; p.c = n + 3;
    long t = sink(p.a) + sink(p.b) + sink(p.c);
    return p.a + p.b + p.c + t;
}
int main(void) { return run(5) > 0 ? 0 : 1; }
"#;
    let off = compile_asm_text_with_env("rg-off", SRC, &["-O2"], &[("DCC_REGION_HOME", "0")]).0;
    let def = compile_asm_text_with_env("rg-def", SRC, &["-O2"], &[]).0;
    // 比之前先剔掉 `.file "…"` 那一行：助手把夹具写到带名字的临时路径里，不剔的话
    // 「两臂同文件」会被文件名差异抖成假红（实测就是它）。
    let strip = |s: &str| -> String {
        s.lines()
            .filter(|l| !l.trim_start().starts_with(".file"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (off, def) = (strip(&off), strip(&def));
    assert_eq!(off, def, "默认档与显式关的产物不同 ⇒ S4 的旋钮偷开了");
    // 两臂都得算对（开着时无论如何不得错值）。
    let gcc = run_gcc_cross_check("rg-equiv", SRC);
    for (tag, env) in [
        ("off", &[("DCC_REGION_HOME", "0")][..]),
        ("on", &[("DCC_REGION_HOME", "1")][..]),
        ("any", &[("DCC_REGION_HOME", "1"), ("DCC_REGION_CALLEE", "0")][..]),
    ] {
        let (o, e) = run_compile_and_run_env(&format!("rg-{tag}"), SRC, &["-O2"], env);
        assert!(o.status.success(), "{tag} 编译失败: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(run_exe(&e), gcc, "{tag} 档与 gcc 结果不同");
    }
    // 「接得上」的证据：逐函数读数必须报出本层真的看过这些指令。
    let stat_of = |env: &[(&str, &str)]| -> String {
        let (o, e) = compile_asm_text_with_env("rg-stat", SRC, &["-O2"], env);
        assert!(o.lines().count() > 0, "产物为空");
        e
    };
    // 两臂都显式关掉形参家：本用例钉的是「region 提升点能不能匹配上真实指令」，
    // 而形参家有默认开启之后，这个夹具里的值本来就已经在号上，没有任何
    // `mov 号 → 槽` 形状可提升 —— 判据会变成对空集断言（`promoted > 0` 恒假）。
    let gated = stat_of(&[
        ("DCC_REGION_HOME", "1"),
        ("DCC_REGION_STAT", "1"),
        ("DCC_HOME_PARAMS", "0"),
    ]);
    let ungated = stat_of(&[
        ("DCC_REGION_HOME", "1"),
        ("DCC_REGION_STAT", "1"),
        ("DCC_REGION_CALLEE", "0"),
        ("DCC_HOME_PARAMS", "0"),
    ]);
    let num = |s: &str, key: &str| -> u64 {
        s.lines()
            .filter(|l| l.contains("regionstat"))
            .filter_map(|l| l.split(key).nth(1))
            .filter_map(|t| {
                t.trim_start_matches('=')
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
            })
            .map(|v| v.parse::<u64>().unwrap_or(0))
            .sum()
    };
    assert!(
        gated.contains("regionstat"),
        "旋钮开着却一行读数也没有 ⇒ 见证点根本没接进 emit_insn（S4 是个假开关）"
    );
    assert!(
        num(&gated, "caller_saved") > 0,
        "callee-saved 那道门一次也没拦 ⇒ 要么门写错了，要么本层根本没看到存出/载入。读数：{gated}"
    );
    assert!(
        num(&ungated, "promoted") > 0,
        "把门关掉仍然一个家也建不起来 ⇒ 提升点匹配不上任何真实指令（机制未接）"
    );
}

/// A3 的门控不变量：溢出淘汰只影响「事实表还剩多少」，不影响任何值。
///
/// 这一条不主张收益：Gate 0a 在 `luaV_execute` 上量到 `hit_capacity = 0`，也就是
/// 16 槽容量门在那个数上根本不绑。单位级的两臂差异由
/// `blockopt::tests::slot_capacity_evicts_one_not_all` 钉住。
#[test]
fn slot_capacity_lru_is_value_neutral() {
    const SRC: &str = r#"
static int sink(int v) { return v * 3 + 1; }
int wide(int n) {
    int a0 = n, a1 = n + 1, a2 = n + 2, a3 = n + 3, a4 = n + 4, a5 = n + 5;
    int a6 = n + 6, a7 = n + 7, a8 = n + 8, a9 = n + 9, a10 = n + 10, a11 = n + 11;
    int a12 = n + 12, a13 = n + 13, a14 = n + 14, a15 = n + 15, a16 = n + 16;
    int a17 = n + 17, a18 = n + 18, a19 = n + 19;
    int s = 0;
    /* 20 个活跃局部：帧槽数超过 MAX_SLOTS=16，正是容量臂的形状 */
    s += sink(a0) + sink(a1) + sink(a2) + sink(a3) + sink(a4) + sink(a5);
    s += sink(a6) + sink(a7) + sink(a8) + sink(a9) + sink(a10) + sink(a11);
    s += sink(a12) + sink(a13) + sink(a14) + sink(a15) + sink(a16) + sink(a17);
    return s + a18 + a19;
}
int main(void) { return wide(2) > 0 ? 0 : 1; }
"#;
    let gcc = run_gcc_cross_check("a3-equiv", SRC);
    for (tag, rules) in [("off", DEF_NOW), ("on", A3_ON)] {
        let r = run_exe_and_check(&format!("a3-{tag}"), SRC, rules);
        assert_eq!(r, gcc, "{tag} 档与 gcc 结果不同");
    }
    let off =
        compile_asm_text_with_env("a3-off", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", DEF_NOW)]).0;
    let on = compile_asm_text_with_env("a3-on", SRC, &["-O2"], &[("DCC_BLOCKOPT_RULES", A3_ON)]).0;
    let (a, b) = (frame_loads_in_asm(&off), frame_loads_in_asm(&on));
    assert!(b <= a, "开 A3 帧载入变多了（关 {a} / 开 {b}）：容量淘汰不能新增任何一次访存");
}

/// 设计要求 `-g` 下的位置必须能分段（loclist），而区内家不得依赖它。
///
/// 两件分开的事，本条同时钉住：
///   1. **区内家（S4）带 `-g` 可以开工**：本层从不推迟存出（内存一直是权威），单
///      `DW_AT_location` 就是正确答案。红法：拿硬互斥把 `-g` 那一档关掉 ⇒ 下面的
///      `allowed=true` 断言变红（那等于本层还在逃，而不是满上它）；
///   2. **今天确实有分段位置要描述**：延伸池（caller-saved）家在 call 序列里会被存进
///      保存槽，那段区间里号里的值会被 callee 破坏。不开 loclist 时 `-g` 产物里根本
///      不会有 `.debug_loc`，而调试器在调用期间会读一个错号。
#[test]
fn debug_info_loclists_describe_home_windows_and_region_needs_none() {
    // POOL 满 + 多个跨 call 的活变量 ⇒ 至少一个家落在延伸池上。
    const SRC: &str = r#"
static __attribute__((noinline)) long sink(long v) { return v + 1; }
long run(long n) {
    long k1 = n + 1, k2 = n + 2, k3 = n + 3, k4 = n + 4, k5 = n + 5, k6 = n + 6;
    long t = 0;
    for (int i = 0; i < 4; i++) {
        t += sink(k1) + sink(k2) + sink(k3) + sink(k4) + sink(k5) + sink(k6);
        k1 += i; k2 += i; k3 += i; k4 += i; k5 += i; k6 += i;
    }
    return t + sink(k1) + sink(k2) + sink(k3) + sink(k4) + sink(k5) + sink(k6);
}
int main(void) { return run(5) > 0 ? 0 : 1; }
"#;
    // 1) 带 -g 时区内家开工，而它不得产生任何区间（本层不推迟存出）。
    let (asm_on, err_on) = compile_asm_text_with_env(
        "g-rg",
        SRC,
        &["-O2", "-g"],
        &[("DCC_REGION_HOME", "1"), ("DCC_REGION_STAT", "1")],
    );
    assert!(!asm_on.is_empty(), "带 -g 编译失败: {err_on}");
    assert!(
        err_on.contains("allowed=true"),
        "带 -g 时区内家不开工 ⇒ 本层还靠硬互斥逃面，没有真去满足 loclist 那条要求"
    );
    // 2) 带 -g 且确实有延伸池存/取窗口时，产物里必须有解得开的 `.debug_loc`。
    //    拿仓库里真语料（POOL 满 + 多个跳 call 的活变量才能把家挤到 caller-saved
    //    的延伸池号上；自己编的小夹具实测拿不到）。但**不锁某一个文件名**：“哪个夹具
    //    真有延伸池家”是寄存器分配的产物，不是这条断言要钉的东西（实例：
    //    `arrow_on_array_member.c` 在 -O0..-O2 都已经拿不到延伸池家了，而断言本身
    //    要求的机制没坏）。所以改成“在候选语料里找到至少一个会出 `.debug_loc` 的，
    //    再在它身上跑全部严格检查”——一个都没有就红，而不是默默变宽。
    const LOC_CANDIDATES: [&str; 4] = [
        "arrow_on_array_member.c",
        "strcasecmp.c",
        "static_agg_by_value.c",
        "attr_target_clones_selected.c",
    ];
    let mut corpus = String::new();
    let mut obj = Vec::new();
    let mut picked = String::new();
    for name in LOC_CANDIDATES {
        let src_path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/c/");
        let text = std::fs::read_to_string(format!("{src_path}{name}"))
            .unwrap_or_else(|_| panic!("读夹具 {name} 失败"));
        // 延伸池号默认**不再**当家的候选（见 `ext_pool_selection` 的实测表：
        // 它们同时是表达式暂存池，当家净亏）。但本用例要钉的正是延伸池存/取窗口
        // 与 `.debug_loc` 的关系，所以显式把池打开 —— 否则候选语料全都不出窗口，
        // 断言会变成"空跑"。
        let candidate = region_obj_with_env(
            "g-loc",
            &text,
            &["-O2", "-g"],
            &[("DCC_EXT_POOL", "r8,r9"), ("DCC_MIR", "0")],
        );
        if elf_section_names(&candidate).contains(".debug_loc") {
            corpus = text;
            obj = candidate;
            picked = name.to_string();
            break;
        }
    }
    assert!(
        !picked.is_empty(),
        "候选语料 {LOC_CANDIDATES:?} 没有一个在 -O2 -g 下产生 `.debug_loc` ⇒ \n\
         要么延伸池存/取窗口全没了（机制退化），要么 loclist 生产点被关掉了；\n\
         无论哪种都不能当‘断言已过’算。"
    );
    let sections = elf_section_names(&obj);
    assert!(
        sections.contains(".debug_loc"),
        "夹具 {picked} 的 -g 产物里没有 `.debug_loc`，而它确实有延伸池存/取窗口 ⇒ \n\
         调用期间调试器会读一个被 callee 破坏的号（要 loclist 的那个理由）。节表：{sections}"
    );
    // 区间必须单调且能解（写错地址口径时 readelf 报 unused bytes 或 begin>end）。
    let dump = elf_dump_section(&obj, ".debug_loc");
    assert!(
        !dump.contains("unused bytes") && !dump.contains("开始 > 结束"),
        "`.debug_loc` 解不干净：\n{dump}"
    );
    assert!(
        dump.contains("DW_OP_fbreg") && dump.contains("DW_OP_reg"),
        "loclist 里必须同时看到「号里」与「保存槽里」两种位置（只有一种就等于没分段）：\n{dump}"
    );
    // 反向对照：不开 `-g` 时不得多出这个节（新机制不得动旧字节）。
    let obj_nog = region_obj_with_env("g-nog", &corpus, &["-O2"], &[("DCC_MIR", "0")]);
    assert!(
        !elf_section_names(&obj_nog).contains(".debug_loc"),
        "不开 -g 的产物里多了 `.debug_loc` ⇒ 新机制改了旧字节"
    );
    // 值判据：开与关、带不带 -g 都算得与 gcc 一样。
    let gcc = run_gcc_cross_check("g-loc-equ", SRC);
    for (tag, flags, knob) in [
        ("g0", &["-O2", "-g"][..], "1"),
        ("g1", &["-O2", "-g"][..], "0"),
        ("g2", &["-O2"][..], "1"),
    ] {
        let (o, e) = run_compile_and_run_env(
            &format!("g-loc-{tag}"),
            SRC,
            flags,
            &[("DCC_REGION_HOME", knob)],
        );
        assert!(o.status.success(), "{tag} 编译失败: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(run_exe(&e), gcc, "{tag} 档与 gcc 结果不同");
    }
}

/// 判据 5b（设计点名的 `region_home_volatile_memops`）：volatile 局部必须零绑定，
/// 而且它那六次访问一次都不能被合提。
///
/// 为什么与单位那条 `volatile_slot_is_neither_forwarded_nor_deduplicated` 分开：那条只验
/// 事实层不建 volatile 槽的等价；本条验**产物层**两个后果：
///   * 区内家（旋钮开着）不能把 volatile 槽绑到一个号上（`refuse(vol=…)` 必须非零，
///     否则就是门未接）；
///   * 调试信息不能把它说成寄存器位置（`DW_OP_fbreg`，不是 `DW_OP_reg*`）——一个 volatile
///     对象的每次访问都是可观察事件，把它说成住在号里就是允许调试器错过那些写。
/// 再加上一条硬数量判据：函数体里带 `(%r13)` 的行必须把六次访问全跳出来（转发/合并
/// 任何一次都是错），且四档与 gcc 同结果。
#[test]
fn region_home_volatile_memops_binds_nothing_and_keeps_six_accesses() {
    const SRC: &str = r#"
int readn(void);
long run(long n) {
    volatile long v = n;      /* 1 写 */
    v = v + 1;                /* 2 读 + 3 写 */
    v = v + readn();          /* 4 读 + 5 写 */
    return v;                 /* 6 读 */
}
int readn(void) { return 2; }
int main(void) { return run(3) == 8 ? 0 : 1; }
"#;
    let (asm_on, err_on) = compile_asm_text_with_env(
        "vh-on",
        SRC,
        &["-O2", "-g"],
        &[("DCC_REGION_HOME", "1"), ("DCC_REGION_STAT", "1")],
    );
    let body = extract_function_body(&asm_on, "run");
    // 六次对 `v` 的访问：本函数只这一个局部，所以带 (%r13) 的访存行就是它（callee-saved
    // 的序言/尾声保存行不叫 `(%r13)` 而叫 -0x10(%r13) 那些，它们同样计入，所以判据取
    // 「不少于六次」而不是「恰好六次」：少了就是被转发/合提，那才是本条要红的事。
    let memops = body
        .lines()
        .filter(|l| l.contains("(%r13)") && !l.trim_start().starts_with("lea"))
        .count();
    assert!(
        memops >= 6,
        "volatile 槽的六次访问被提掉了（只剩 {memops} 次访 %r13 的行）：volatile 的每一次访问\n\
         都是可观察事件，转发/合并它就是改变语义。函数体：\n{body}"
    );
    // 区内家必须真的不碰这个函数：护栏里 volatile 是**函数级**判定，所以这里要
    // 看到的是「护栏=false ⇒ allowed=false」，而不是“进了见证层再拒”。两种都叫零绑定，
    // 但只有前者才是护栏真正接上了线（后者说明 `volatile_obj` 没被算出来）。
    assert!(
        err_on.contains("fn=run 护栏=false") && err_on.contains("allowed=false"),
        "带 volatile 局部的函数仍然进了区内家 ⇒ 函数级护栏没接上（零绑定不成立）。\n\
         读数：{err_on}"
    );
    // 调试信息：volatile 局部只能被说成栈槽位置，不能是寄存器家。
    let obj = region_obj_with_env("vh-obj", SRC, &["-O2", "-g"], &[("DCC_REGION_HOME", "1")]);
    // 拿行序找：读到了 `DW_AT_name ... : v` 之后，往后最多四行里必须出现它的
    // `DW_AT_location`。
    let info = elf_dump_section(&obj, ".debug_info");
    let lines: Vec<&str> = info.lines().collect();
    let mut loc_line = String::new();
    for (i, l) in lines.iter().enumerate() {
        if l.contains("DW_AT_name") && l.trim_end().ends_with(": v") {
            loc_line = lines[i..(i + 4).min(lines.len())]
                .iter()
                .find(|n| n.contains("DW_AT_location"))
                .unwrap_or(&"<本 DIE 没有 DW_AT_location>")
                .to_string();
            break;
        }
    }
    assert!(
        !loc_line.is_empty(),
        "在 `.debug_info` 里找不到局部 `v` 的 DIE（那等于 -g 下这个变量根本来就不存在）。\n\
         dump 开头：\n{}",
        lines
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        loc_line.contains("DW_OP_fbreg") && !loc_line.contains("DW_OP_reg"),
        "volatile 局部 `v` 的位置被说成了寄存器家（零绑定不成立）：\n{loc_line}"
    );
    // 值判据：四档 × 旋钮开/关都要与 gcc 同结果。
    let gcc = run_gcc_cross_check("vh-equ", SRC);
    for lvl in ["-O0", "-O1", "-O2", "-O3"] {
        for knob in ["0", "1"] {
            let (o, e) = run_compile_and_run_env(
                &format!("vh-{lvl}-{knob}"),
                SRC,
                &[lvl],
                &[("DCC_REGION_HOME", knob)],
            );
            assert!(o.status.success(), "{lvl}/{knob} 编译失败");
            assert_eq!(run_exe(&e), gcc, "{lvl} 旋钮={knob} 与 gcc 结果不同");
        }
    }
}

/// S6 的合并机制：两条全等的冷尾必须合成一条，且不改变任何值。
///
/// 判据为什么写成「不加重 + 值等价」而不是「必须合掉 N 对」：实测 Lua 上合了 0 对。
/// 原因是 80 条冷尾各自的汇合点不同（分派循环的头部被复制进每一条臂），合并判据
/// 「字节 + 块内跳转目标全等」因此永不成立。这一条因此只守机制本身正确，而把
/// 「到底合了几对」交给 `flush_cold_arms` 的 `coldmerge` 读数（gate0 的脚本采）。
#[test]
fn cold_tail_merge_is_value_neutral() {
    const SRC: &str = r#"
static int log1(int n) { return n + 1; }
static int log2(int n) { return n + 2; }
int run(int n) {
    int r = n;
    if (__builtin_expect(n > 1000000, 0)) { r = log1(r) + 7; }
    if (__builtin_expect(n < -1000000, 0)) { r = log2(r) + 9; }
    /* 两条形状相同、汇合点也相同的冷尾：合并判据必须能对上 */
    if (__builtin_expect(n == 424242, 0)) { r = log1(r) + 7; }
    return r;
}
int main(void) { return run(5) == 5 ? 0 : 1; }
"#;
    let off = &[("DCC_COLD_OUTLINE", "1"), ("DCC_COLD_MERGE", "0")][..];
    let on = &[("DCC_COLD_OUTLINE", "1"), ("DCC_COLD_MERGE", "1")][..];
    let gcc = run_gcc_cross_check("merge-equiv", SRC);
    for (tag, env) in [("off", off), ("on", on)] {
        let (o, e) = run_compile_and_run_env(&format!("merge-{tag}"), SRC, &["-O2"], env);
        assert!(o.status.success(), "{tag} 编译失败: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(run_exe(&e), gcc, "{tag} 档与 gcc 结果不同");
    }
    // 合并的字节判据：把重复体删掉必须让对象变小或不变，绝不允许变大。
    let (_, b_off) = run_compile_object_env("merge-bytes-off", SRC, "-O2", off);
    let (_, b_on) = run_compile_object_env("merge-bytes-on", SRC, "-O2", on);
    assert!(
        b_on.len() <= b_off.len(),
        "开合并后对象反而变大了（{} → {}）：回退重复体时没有把字节截干净",
        b_off.len(),
        b_on.len()
    );
}

// 调用点栈对齐（SysV AMD64：`call` 指令处 rsp ≡ 0 mod 16）
//
// 红法：删掉 `emit_insn` 里 `stack_shift` 对 `sub/add rsp, imm` 的记账
// （instructions.rs 的 `rsp_imm_delta`）⇒ 外层调用已下推出参区之后，内层调用
// 仍按陈旧的偏移再补一次 8 ⇒ 本条在第一个 `call` 处读到 rsp ≡ 8 ⇒ 变红。
//
// 语料取自 SQLite amalgamation 第 47589 行
// `pPath->rc = unixLogError(SQLITE_CANTOPEN_BKPT, "lstat", zIn);` 的形状：
// 左值地址要跨调用活着（push），外层调用的实参里还有一次内层调用。
// 这正是 testfixture 在 oserror-1.4.1 崩在 libtcl 的 `movaps` 上的那个形状。
const NESTED_CALL_ALIGN_SRC: &str = r#"
struct P { int rc; };
int lasterr(int e);
int logerr(int code, const char *fn, const char *path, int line);
int f(struct P *p, const char *path, int line) {
    p->rc = logerr(lasterr(line), "lstat", path, line);
    return p->rc;
}
int main(void) { return 0; }
"#;

#[test]
fn nested_call_sites_are_16_byte_aligned() {
    let (out, asm) = run_asm_output_test_flags("nested-call-align", NESTED_CALL_ALIGN_SRC, "-O1");
    assert!(
        out.status.success(),
        "dcc -O1 -S 失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body = extract_function_body(&asm, "f");
    assert!(!body.is_empty(), "汇编里找不到 f:\n{asm}");
    let offs = call_site_rsp_offsets(&body);
    assert_eq!(
        offs.len(),
        2,
        "预期 f 里两次调用（内层 lasterr + 外层 logerr），实际 {} 次:\n{body}",
        offs.len()
    );
    let bad: Vec<i64> = offs
        .iter()
        .copied()
        .filter(|o| o.rem_euclid(16) != 0)
        .collect();
    assert!(bad.is_empty(), "call 处 rsp 未 16 对齐（偏移 {bad:?}；合法值只有 0）:\n{body}");
}

// 帧槽复用（frame economy）

/// 块作用域退出即回收水位：兄弟块 / 已退出的内联块共用同一批栈槽。
///
/// 判据是**产物里的帧大小**，不是行为：这是纯经济性属性，四档对拍只能证明
/// 「复用没有把两个同时活着的变量写到一起」，那是本条的语义半边（也一起跑）。
///
/// 红法：把 `ScopedVarAlloc::block` 的 `release` 去掉（退回扁平水位）⇒ 夹具里
/// 12 块 × 6 个唯一 volatile 局部 + 4 份内联 `mix` 全部相加，`frame_subject`
/// 的帧从 256B 涨回 1312B（旧二进制实测），本条按 0x180 的上界立刻变红。
#[test]
fn block_scopes_reuse_frame_slots() {
    const SRC: &str = include_str!("../fixtures/c/scoped_frame_reuse.c");
    let body = dcc_fn_body_at("scoped-frame-reuse", SRC, "-O2", "frame_subject");
    let mut frame = 0i64;
    for line in body.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("sub $") {
            if let Some((imm, dst)) = rest.split_once(',') {
                if dst.trim() == "%rsp" {
                    if let Ok(v) = imm.trim().parse::<i64>() {
                        frame = frame.max(v);
                    }
                }
            }
        }
    }
    assert!(frame > 0, "没找到 frame_subject 的 `sub $N, %rsp`:\n{body}");
    assert!(
        frame <= 0x180,
        "frame_subject 的帧 {frame}B 超过 0x180 —— 块作用域的槽没有被复用\n\
         （扁平水位下这份夹具是 1312B；作用域复用后实测 256B）:\n{body}"
    );
    // 语义半边：复用只能发生在生命周期不相交的变量之间，四档与 gcc 对拍。
    assert_all_levels_match_gcc("scoped-frame-reuse", SRC, "帧槽复用后活变量被已退出块的变量覆盖");
}

// 过对齐帧锚点：必须在零初始化**之后**写

/// 过对齐帧（`aligned(32/64)` 局部对象）的序言先把「对齐前的帧顶」存进锚点槽，
/// 再 `and $-64, %r13` / `mov %r13, %rsp`；尾声用 `mov -N(%r13), %rsp` 恢复。
///
/// `-ftrivial-auto-var-init=zero` 清的是 `[r13-frame_size, r13)`，锚点槽正落在
/// 这一段里 —— 先写锚点再清帧，槽就是 0，尾声把 rsp 置 0、`pop %r13` 当场
/// #PF→#DF（kbuild14 boot 的停点）。
///
/// 红法：把 `emit_over_align_anchor()` 的调用挪回 `emit_zero_init_frame()` 之前
/// ⇒ `anchor > zero` 立刻变红。锚点偏移由尾声自己给出，不写死 -0x50。
#[test]
fn over_align_anchor_written_after_zero_init() {
    let src = r#"
typedef unsigned long ulong;
__attribute__((noinline)) int f(void)
{
	int buf[4] __attribute__((aligned(64)));
	buf[0] = 7;
	buf[1] = (int)((ulong)buf & 63);
	return buf[0] + buf[1];
}
"#;
    let (asm, _) = harness::compile_asm_text_with_env(
        "over-align-anchor-order",
        src,
        &["-std=gnu23", "-O0", "-ftrivial-auto-var-init=zero"],
        &[],
    );
    let lines: Vec<&str> = asm.lines().collect();
    let epi = lines
        .iter()
        .position(|l| {
            let t = l.trim();
            t.starts_with("mov") && t.contains("(%r13), %rsp")
        })
        .expect("尾声必须从过对齐锚点槽恢复 rsp");
    let off = lines[epi]
        .split("(%r13)")
        .next()
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .to_string();
    let zero = lines
        .iter()
        .position(|l| l.contains("rep stos"))
        .expect("零初始化帧必须发出 rep stos");
    let anchor = lines
        .iter()
        .position(|l| {
            let t = l.trim();
            t.starts_with("mov") && t.contains(&format!(", {}(%r13)", off))
        })
        .expect("序言必须写锚点槽");
    assert!(
        anchor > zero,
        "锚点写在第 {anchor} 行、零初始化在第 {zero} 行：{off}(%r13) 会被清成 0\
         （回归）:\n{asm}"
    );
}

/// `switch` 的 case 体必须参与 `max_expr_depth` 扫描。
///
/// 红法：删掉 `max_expr_depth_stmt_inner` 的 `Stmt::Switch` 臂 ⇒ `temp_slots`
/// 只剩最小值 2，case 内第 3 层溅出槽（`-(16+8*2)`）正好落到变量区首槽。
/// 实测 SQLite `SIX_BYTE_INT`：参数 `buf` 的槽被常量 256 覆盖，
/// `sqlite3VdbeSerialGet` 在 `-O0…-O3` 全部读 `[0x100]` 段错误。
/// 帧布局四档共用，所以四档都要跑；判据是 gcc 对拍的退出码，不是「能编译」。
#[test]
fn switch_case_expression_depth_fits_temp_slots() {
    const SRC: &str = r#"
typedef long long i64;
typedef signed char i8;
typedef unsigned char u8;
typedef unsigned int u32;
typedef struct Mem Mem;
struct Mem { i64 u; int flags; };
#define TWO_BYTE_INT(x)    (256*(i8)((x)[0])|(x)[1])
#define FOUR_BYTE_UINT(x)  (((u8*)(x))[0]<<24 | ((u8*)(x))[1]<<16 | ((u8*)(x))[2]<<8 | ((u8*)(x))[3])
#define SIX_BYTE_INT(x)    (FOUR_BYTE_UINT((x)+2)+4294967296LL*TWO_BYTE_INT(x))
static void decode(const unsigned char *buf, u32 serial_type, Mem *pMem){
  switch( serial_type ){
    case 4: { pMem->u = FOUR_BYTE_UINT(buf); pMem->flags = 1; break; }
    case 5: { pMem->u = SIX_BYTE_INT(buf);  pMem->flags = 1; break; }
    default:{ pMem->u = 0; pMem->flags = 0; break; }
  }
}
int main(void){
  unsigned char b[8] = {1,2,3,4,5,6,7,8};
  Mem a = {0,0}, c = {0,0};
  decode(b, 5, &a);
  decode(b, 4, &c);
  if( a.u != 0x00010203040506LL || a.flags != 1 ) return 1;
  if( c.u != 0x01020304LL || c.flags != 1 ) return 2;
  return 0;
}
"#;
    for flags in [&["-O0"][..], &["-O1"][..], &["-O2"][..], &["-O3"][..]] {
        let code = run_gcc_cross_check_opt("switch-case-deep-expr", SRC, flags);
        assert_eq!(
            code,
            0,
            "switch-case-deep-expr [{}]: case 体里的深表达式结果错（scratch 槽压到了参数）",
            flags.join(" ")
        );
    }
}

// 帧几何重构的验收判据

/// `DCC_FRAME_SKIP_HOMED=0/1` 两臂 × 四档的执行结果必须一致（产物允许不同）。
///
/// 这条同时守住两件事：
///   1. 帧槽裁剪（与 `DCC_FRAME_SKIP_HOMED` 同一条判据）只影响帧几何，不影响值；
///   2. 两臂都是可跑的（`0` 是 A/B 关臂，不是一条死代码路径）。
///
/// 参照系取 gcc 的 `-O0` 结果（同样的夹具、同样的 main 返回值），不拿 dcc 自证。
#[test]
fn frame_skip_homed_arms_are_value_equivalent() {
    const SRC: &str = r#"
static long mix(long a, long b, long c) { return a * 3 + b * 5 + c; }
long run(long n) {
    long a = n + 1, b = n * 2, c = n - 3, s = 0;
    for (int i = 0; i < 8; i++) {
        s += mix(a, b, c);      /* 三个跨 call 活变量：正是寄存器家/帧槽的分歧点 */
        a += i;
        b ^= s;
        c -= i;
    }
    return a + b + c + s;
}
int main(void) { return run(5) > 0 ? 0 : 1; }
"#;
    let gcc = run_gcc_cross_check("skip-homed-equiv", SRC);
    for lvl in ["-O0", "-O1", "-O2", "-O3"] {
        for arm in ["0", "1"] {
            let (o, e) = run_compile_and_run_env(
                &format!("skip-homed-{lvl}-{arm}"),
                SRC,
                &[lvl],
                &[("DCC_FRAME_SKIP_HOMED", arm)],
            );
            assert!(
                o.status.success(),
                "{lvl}/DCC_FRAME_SKIP_HOMED={arm} 编译失败: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            assert_eq!(
                run_exe(&e),
                gcc,
                "{lvl}/DCC_FRAME_SKIP_HOMED={arm} 与 gcc 结果不同（帧槽裁剪改变了值）"
            );
        }
    }
}

/// 没有 Binop 溅出站点的零参零局部叶函数不得再 `sub rsp`（`frame_size == 0`）。
///
/// 判据取 `.s` 文本：函数体里没有 `sub $N, %rsp`（序言的 `push %r13` / `mov %rsp,%r13`
/// 仍在）。红法：把 `SpillDepth::NoSite` 按 1 槽处理（`DCC_FRAME_TEMP_ZERO=0` 就是那条
/// 回退臂的显式形式），或让它退回 `(max_expr_depth+1).max(2)` ⇒ `sub` 再次出现。
///
/// 夹具里不能写内联 asm：`compute_callee_plan` 对含 asm 的函数恒留 4 个 callee-saved
/// 槽（32B，见该函数的注释），那会让本用例的帧非零而与这条判据无关。
#[test]
fn leaf_without_spill_site_has_no_sub_rsp() {
    const SRC: &str = "void leaf(void) { }\nint main(void) { leaf(); return 0; }\n";
    let (asm, err) = compile_asm_text_with_env(
        "leaf-zero-frame",
        SRC,
        &["-O0"],
        &[("DCC_FRAME_TEMP_ZERO", "1")],
    );
    assert!(!asm.is_empty(), "dcc -S 失败: {err}");
    let body = extract_function_body(&asm, "leaf");
    assert!(!body.is_empty(), "汇编里找不到 leaf:\n{asm}");
    let has_sub = body
        .lines()
        .any(|l| l.trim_start().starts_with("sub") && l.contains("%rsp"));
    assert!(!has_sub, "零参零局部、无 Binop 的叶函数仍在 `sub $N, %rsp`:\n{body}");
    // 回退臂：显式关掉 temp 归零 ⇒ 至少 1 个 temp 槽 ⇒ 重新出现 sub（证明上面那条不是空跑）。
    let (asm_old, err_old) = compile_asm_text_with_env(
        "leaf-zero-frame-old",
        SRC,
        &["-O0"],
        &[("DCC_FRAME_TEMP_ZERO", "0")],
    );
    assert!(!asm_old.is_empty(), "dcc -S 失败: {err_old}");
    let body_old = extract_function_body(&asm_old, "leaf");
    assert!(
        body_old
            .lines()
            .any(|l| l.trim_start().starts_with("sub") && l.contains("%rsp")),
        "DCC_FRAME_TEMP_ZERO=0 没有回到「至少 1 槽」的旧地板:\n{body_old}"
    );
}

/// §12.1 的 32 位 int 值模型路径：帧驻留局部的 `a op= imm` 折叠成单条
/// `op<l> $imm, -off(%r13)`，把 load+alu+store 的 2 次帧访存降为 1 次。
/// 三件事同时把守：产物形态、回退臂逐字节、以及 gcc 执行语义对照。
#[test]
fn int32_frame_rmw_folds_and_matches_gcc() {
    const SRC: &str = r#"
int loop(int n) {
    int a = 0;
    int *p = &a;             /* 强制 a 留帧槽，不提升到寄存器家 */
    for (int i = 0; i < n; i++) {
        a += 3;
        a -= 1;
        a &= 0xff;
        a |= 0x100;
        a ^= 0x55;
        *p = a;
    }
    return a;
}
int main(void) {
    int r = loop(3);
    return r == 336 ? 0 : 1;
}
"#;
    let (asm_on, err_on) = compile_asm_text_with_env(
        "rmw-on",
        SRC,
        &["-O2"],
        &[("DCC_INT32", "1"), ("DCC_INT32_RMW", "1")],
    );
    assert!(!asm_on.is_empty(), "dcc -S 失败: {err_on}");
    let body = extract_function_body(&asm_on, "loop");
    for mnemonic in ["addl", "subl", "andl", "orl", "xorl"] {
        assert!(
            body.contains(&format!("{mnemonic}\t$")),
            "帧槽 {mnemonic} 就地 RMW 未出现在产物里:\n{body}"
        );
    }
    // 关臂：逐字节回到折叠前的形态，没有任何内存目的 ALU。
    let (asm_off, err_off) = compile_asm_text_with_env(
        "rmw-off",
        SRC,
        &["-O2"],
        &[("DCC_INT32", "1"), ("DCC_INT32_RMW", "0")],
    );
    assert!(!asm_off.is_empty(), "dcc -S 失败: {err_off}");
    let body_off = extract_function_body(&asm_off, "loop");
    assert!(
        !body_off.contains("addl\t$") && !body_off.contains("subl\t$"),
        "DCC_INT32_RMW=0 仍出现就地 RMW:\n{body_off}"
    );
    // 值模型关 ⇒ 折叠自动失效（与 DCC_INT32 绑定）。
    let (asm_i32off, _) =
        compile_asm_text_with_env("rmw-i32off", SRC, &["-O2"], &[("DCC_INT32", "0")]);
    let body_i32off = extract_function_body(&asm_i32off, "loop");
    assert!(!body_i32off.contains("addl\t$"), "DCC_INT32=0 时 RMW 仍生效:\n{body_i32off}");

    let gcc = run_gcc_cross_check("rmw-gcc", SRC);
    for (tag, env) in [
        ("on", ("DCC_INT32_RMW", "1")),
        ("off", ("DCC_INT32_RMW", "0")),
    ] {
        let (o, exe) = run_compile_and_run_env(&format!("rmw-run-{tag}"), SRC, &["-O2"], &[env]);
        assert!(o.status.success(), "{tag} 编译失败: {}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(run_exe(&exe), gcc, "{tag} 与 gcc 结果不符");
    }
}

// MIR 调用结果类型转换：SSA 分配可能把目标变量直接作为 Call 的 dest，
// 此时 ABI 返回类型与目标类型不同（如 `float t = dcallee(...)` 返回 double），
// MIR lowering 必须经正确宽度的临时量再显式转换，不能把返回寄存器原样当作窄值。
#[test]
fn mir_call_return_conversion_matches_gcc() {
    const SRC: &str = r#"
#include <stdio.h>
#include <stdbool.h>
__attribute__((noinline)) double dret(double x) { volatile double y = x; return y + 2.75; }
__attribute__((noinline)) float fret(int x) { volatile float y = (float)x; return y * 0.5f + 1.25f; }
__attribute__((noinline)) int iret(long x) { volatile long y = x; return (int)(y * 3); }
__attribute__((noinline)) long lret(int x) { volatile int y = x; return (long)y * 10000000000L; }
__attribute__((noinline)) unsigned int uret(void) { return 0xffffffffu; }
__attribute__((noinline)) bool bret(int x) { return x != 0; }
int main(void) {
    float f = dret(1.5);
    double d = fret(-3);
    int i = iret(123456789L);
    long l = lret(-7);
    unsigned long ul = uret();
    bool b1 = bret(5), b2 = bret(0), b3 = iret(0);
    unsigned char uc = iret(1000);
    short s = lret(3);
    printf("%.3f %.3f %d %ld %lu %d %d %d %u %d\n",
           (double)f, d, i, l, ul, b1, b2, b3, (unsigned)uc, (int)s);
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "mir-call-ret-conv",
        SRC,
        "MIR 调用返回值类型转换错误",
        &[("DCC_MIR", "1")],
    );
}

// caller-saved 逐 call live window 与 `%rbp` 统一分配池/帧指针模式：
// 跨 call 的活值超过 callee-saved 数量时分配器落入 caller-saved 并在窗口前后
// 保存/恢复；`-fno-omit-frame-pointer` 下 `%rbp` 退出分配池并建立帧指针。
#[test]
fn mir_caller_saved_live_window_and_rbp() {
    const SRC: &str = r#"
#include <stdio.h>
__attribute__((noinline)) long callee(long x) { volatile long y = x; return y + 1; }
__attribute__((noinline)) double dcallee(double x) { volatile double y = x; return y + 1.5; }
__attribute__((noinline)) long live10(long x) {
    long a=x+1,b=x+2,c=x+3,d=x+4,e=x+5,f=x+6,g=x+7,h=x+8,i=x+9,j=x+10;
    long t1=callee(a^b), t2=callee(c^d), t3=callee(e^f);
    return a+b*2+c*3+d*4+e*5+f*6+g*7+h*8+i*9+j*10+t1+t2+t3;
}
__attribute__((noinline)) double flive8(double x) {
    double a=x+1.25,b=x+2.25,c=x+3.25,d=x+4.25,e=x+5.25,f=x+6.25,g=x+7.25,h=x+8.25;
    double t1=dcallee(a), t2=dcallee(b);
    return a+b*c+d+e+f+g+h+t1+t2;
}
__attribute__((noinline)) long indir(long (*fn)(long), long x) {
    long a=x+1,b=x+2,c=x+3,d=x+4,e=x+5,f=x+6,g=x+7,h=x+8;
    long r1=fn(a), r2=fn(b), r3=fn(c);
    return a+b*2+c*3+d*4+e*5+f*6+g*7+h*8+r1+r2+r3;
}
int main(void) {
    for (long k=0;k<3;k++)
        printf("%ld %.2f %ld\n", live10(k), flive8(k+0.5), indir(callee, k+7));
    return 0;
}
"#;
    assert_all_levels_match_gcc_env(
        "mir-ra-window",
        SRC,
        "MIR call live window 语义错误",
        &[("DCC_MIR", "1")],
    );
    let (asm, err) = compile_asm_text_with_env(
        "mir-ra-window-debug",
        SRC,
        &["-O2"],
        &[("DCC_MIR", "1"), ("DCC_MIR_RA_DEBUG", "1")],
    );
    assert!(
        err.contains("window_saves=[WindowSave"),
        "高压力跨 call 活值未触发 caller-saved 窗口保存/恢复:\n{err}"
    );
    assert!(!asm.is_empty(), "dcc -S 失败: {err}");

    let (asm_fp, err_fp) = compile_asm_text_with_env(
        "mir-fp-window",
        SRC,
        &["-O2", "-fno-omit-frame-pointer"],
        &[("DCC_MIR", "1")],
    );
    assert!(!asm_fp.is_empty(), "dcc -S 失败: {err_fp}");
    let body = extract_function_body(&asm_fp, "live10");
    assert!(
        body.contains("push %rbp") && body.contains("mov %rsp, %r13"),
        "帧指针模式序言缺少 push %rbp / mov %rsp, %r13:\n{body}"
    );
}
