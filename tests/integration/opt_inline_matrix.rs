// ===========================================================================
// W37 内联入口矩阵（计划 §4.6 W37）
//
// 维度：位置 × 属性 × 实参 × 体形。表格驱动，判据只看**产物**：
//   * `always_inline` / `flatten`：callee 不得有 out-of-line 定义（`nm` 无符号），
//     也不得留到它的调用重定位（`objdump -dr`）；
//   * `noinline`：必须有定义 + 调用重定位（属性被尊重）；
//   * 普通 `static inline`：展开与否是成本模型的自由，只要求运行结果正确；W36
//     打开后表达式位置的两条（`m37_expr_plain_if`、`m37_expr_plain_init`）转正为
//     「必须展开」，它们就是当初被退回的那一类形状。
//
// 每个用例都带 `main()` 并在最后编译+运行一次：只看符号表会把「展开了但算错」
// 判成通过（内联的两台改写器 —— 改名与 return 改写 —— 的失效形态正是静默错值）。
//
// 子文件不得写 `use`/`mod`/`fn main`（tests/integration.rs 是唯一壳，导入权归壳）。
// ===========================================================================

/// 矩阵行的属性口径。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum M37Attr {
    /// 属性在 callee 上：必须展开。
    Always,
    /// 属性在 caller 上（`__attribute__((flatten))`）：必须展开。
    Flatten,
    /// 普通 `static inline`：行为正确即可。
    Plain,
    /// 普通 `static inline`，且 W36 打开后必须展开（表达式位置 body-splice 通道）。
    PlainMustInline,
    /// `noinline`：必须留在产物里。
    NoInline,
}

struct M37Case {
    name: &'static str,
    callee: &'static str,
    attr: M37Attr,
    src: &'static str,
}

/// 矩阵本体。四维取值都至少出现一次：
///   位置：语句 / 表达式 / 循环条件 / 丢弃值 / asm 操作数 / asm goto 操作数 / 初始化器
///   属性：always_inline / flatten / 普通 static inline / noinline
///   实参：无副作用 / 有副作用 / 取地址（`&p->field`）/ 函数指示符 / 常量
///   体形：直落 return / if / switch / 循环 / asm / VLA / typeof
const M37_CASES: &[M37Case] = &[
    // ---- always_inline -----------------------------------------------------
    M37Case {
        name: "m37_stmt_always_ret",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) { return ai(21) == 42 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_if",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { if (x > 0) return 2 * x; return -x; }
int main(void) { return (ai(5) + ai(-3)) == 13 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_const",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 3; }
int main(void) { return (ai(14) + 1) == 43 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_addr_arg",
        callee: "ad",
        attr: M37Attr::Always,
        src: r#"
struct P { int f; };
__attribute__((always_inline)) static inline int ad(int *p) { return *p + 1; }
int main(void) { struct P p; p.f = 41; return (ad(&p.f) + 1) == 43 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_fndesig_arg",
        callee: "ac",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ac(int (*fn)(int), int x) { return fn(x); }
static int twice(int x) { return 2 * x; }
int main(void) { return (ac(twice, 20) + 3) == 43 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_always_sideeffect_arg",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) { int x = 3; int r = ai(x++); return (r == 6 && x == 4) ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_loopcond_always_switch",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) {
    switch (x) { case 1: return 1; case 2: return 1; default: return 0; }
}
int main(void) { int s = 0; for (int i = 1; ai(i); i++) s += i; return s == 3 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_discard_always_void",
        callee: "av",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline void av(int *p) { *p += 3; }
int main(void) { int v = 1; av(&v); return v == 4 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_asm_operand_always_ret",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) {
    int r;
    __asm__ volatile("movl %1, %0" : "=r"(r) : "r"(ai(4)));
    return r == 8 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_asm_goto_operand_always_ret",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) {
    int r = 0;
    __asm__ goto("testl %0, %0\n\tjne %l[miss]" : : "r"(ai(0)) : : miss);
    r = 1;
    goto done;
miss:
    r = 2;
done:
    return r == 1 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_init_always_typeof",
        callee: "at",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int at(int x) { typeof(x) y = x + 1; return (int)y; }
int main(void) { int a = at(4); return a == 5 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_always_loop_body",
        callee: "al",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int al(int n) {
    int s = 0;
    for (int i = 0; i < n; i++) s += i;
    return s;
}
int main(void) { return al(5) == 10 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_always_asm_body",
        callee: "aa",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int aa(int x) {
    int r;
    __asm__("leal 1(%1), %0" : "=r"(r) : "r"(x));
    return r;
}
int main(void) { return aa(41) == 42 ? 0 : 1; }
"#,
    },
    // VLA 体只在**语句位置**展开：表达式位置包出来的 `({…})` 没有块出口的
    // `emit_vla_restore`（见 `inline_decision` 的 VlaStmtOnly 判据）。
    M37Case {
        name: "m37_stmt_always_vla_body",
        callee: "avl",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int avl(int n) {
    int v[n];
    for (int i = 0; i < n; i++) v[i] = i * 3;
    return v[n - 1];
}
int main(void) {
    long s = 0;
    for (int k = 1; k < 1000; k++) s += avl((k % 7) + 1);
    return s == 8991 ? 0 : 1; /* 内联后每次求值都要归还动态栈，否则循环里爆栈 */
}
"#,
    },
    // 同一个 VLA 体换成**表达式位置**（初始化器）：`({…})` 出口同样要归还动态栈，
    // 而且必须只归还本表达式那一段（外侧活着的 VLA 不能被一起扔掉）。
    M37Case {
        name: "m37_expr_always_vla_body",
        callee: "avx",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int avx(int n) {
    int v[n];
    for (int i = 0; i < n; i++) v[i] = i * 3;
    return v[n - 1];
}
int main(void) {
    long s = 0;
    for (int k = 1; k < 1000; k++) {
        int t = avx((k % 7) + 1);
        s += t;
    }
    return s == 8991 ? 0 : 1;
}
"#,
    },
    // ---- flatten（属性在 caller 上） ---------------------------------------
    M37Case {
        name: "m37_expr_flatten_plain_callee",
        callee: "si",
        attr: M37Attr::Flatten,
        src: r#"
static inline int si(int x) { if (x > 0) return 2 * x; return -x; }
__attribute__((flatten)) int caller(int x) { return si(x) + 1; }
int main(void) { return caller(5) == 11 ? 0 : 1; }
"#,
    },
    // ---- noinline ----------------------------------------------------------
    M37Case {
        name: "m37_stmt_noinline_if",
        callee: "ni",
        attr: M37Attr::NoInline,
        src: r#"
__attribute__((noinline)) static int ni(int x) { if (x > 0) return 2 * x; return -x; }
int main(void) { return ni(5) == 10 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_noinline_ret",
        callee: "ni",
        attr: M37Attr::NoInline,
        src: r#"
__attribute__((noinline)) static int ni(int x) { return x + 5; }
int main(void) { return (ni(37) + 1) == 43 ? 0 : 1; }
"#,
    },
    // ---- 普通 static inline（行为正确；W36 后两条转正为必须展开） ----------
    M37Case {
        name: "m37_expr_plain_if",
        callee: "pi",
        attr: M37Attr::PlainMustInline,
        src: r#"
static inline int pi(int x) { if (x > 0) return 2 * x; return -x; }
int main(void) { return (pi(5) + 1) == 11 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_plain_init",
        callee: "pt",
        attr: M37Attr::PlainMustInline,
        src: r#"
static inline int pt(int x) { typeof(x) y = x + 1; return (int)y; }
int main(void) { return (pt(4) + 1) == 6 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_plain_switch",
        callee: "ps",
        attr: M37Attr::Plain,
        src: r#"
static inline int ps(int x) { switch (x) { case 1: return 10; default: return 30; } }
int main(void) { return ps(1) == 10 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_loopcond_plain_loop",
        callee: "pl",
        attr: M37Attr::Plain,
        src: r#"
static inline int pl(int n) { int s = 0; for (int i = 0; i < n; i++) s += i; return s; }
int main(void) {
    int s = 0;
    for (int i = 0; pl(i) < 3; i++) s++;
    return s == 3 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_discard_plain_void",
        callee: "pv",
        attr: M37Attr::Plain,
        src: r#"
static inline void pv(int *p) { *p += 2; }
int main(void) { int v = 0; pv(&v); pv(&v); return v == 4 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_asm_operand_plain_ret",
        callee: "pk",
        attr: M37Attr::Plain,
        src: r#"
static inline int pk(int x) { return x + 1; }
int main(void) {
    int r;
    __asm__ volatile("movl %1, %0" : "=r"(r) : "r"(pk(4)));
    return r == 5 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_stmt_plain_vla_body",
        callee: "pvl",
        attr: M37Attr::Plain,
        src: r#"
static inline int pvl(int n) { int v[n]; for (int i = 0; i < n; i++) v[i] = i; return v[n - 1]; }
int main(void) { return pvl(4) == 3 ? 0 : 1; }
"#,
    },
];

/// 编译成 `.o`（`-c`），返回对象路径。用例都跑 `-O2`：内联的成本模型与档位闸门
/// 在那之上才生效（`-O0` 只留强制内联的语句展开，测不出矩阵的两档口径）。
fn m37_object(name: &str, src: &str, envs: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir();
    let sp = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let op = dir.join(format!("dcc-{name}-{}.o", temp_tag()));
    fs::write(&sp, src).expect("write m37 fixture");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.args(["-c", "-std=gnu23", "-fno-PIE", "-O2"]);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.arg("-o").arg(&op).arg(&sp).output().expect("run dcc");
    let _ = fs::remove_file(&sp);
    assert!(
        out.status.success(),
        "{name}: 编译失败\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    op
}

fn m37_nm(obj: &std::path::Path) -> String {
    let out = Command::new("nm").arg(obj).output().expect("nm");
    assert!(out.status.success(), "nm 失败: {}", obj.display());
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn m37_disasm(obj: &std::path::Path) -> String {
    let out = Command::new("objdump")
        .args(["-dr"])
        .arg(obj)
        .output()
        .expect("objdump -dr");
    assert!(out.status.success(), "objdump -dr 失败: {}", obj.display());
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// `nm` 里有没有这个名字的**定义**（`U` 是未定义引用，不算）。
fn m37_defined(nm: &str, sym: &str) -> bool {
    nm.lines().any(|l| {
        let mut it = l.split_whitespace();
        match (it.next(), it.next(), it.next(), it.next()) {
            (Some(_addr), Some(kind), Some(name), None) => {
                name == sym && kind != "U" && kind != "u"
            },
            _ => false,
        }
    })
}

/// `objdump -dr` 里有没有到 `sym` 的调用重定位（`R_X86_64_PC32 sym-0x4` 这一形）。
fn m37_calls(dump: &str, sym: &str) -> bool {
    dump.lines().any(|l| {
        let Some(pos) = l.find("R_X86_64") else {
            return false;
        };
        let target = l[pos..].split_whitespace().last().unwrap_or("");
        let target = target.split(['-', '+']).next().unwrap_or("");
        target == sym
    })
}

/// 单行验收：产物判据 + 运行判据。
fn m37_check(case: &M37Case) -> Result<(), String> {
    let obj = m37_object(case.name, case.src, &[]);
    let nm = m37_nm(&obj);
    let dump = m37_disasm(&obj);
    let has_def = m37_defined(&nm, case.callee);
    let has_call = m37_calls(&dump, case.callee);
    let _ = fs::remove_file(&obj);

    match case.attr {
        M37Attr::Always | M37Attr::Flatten | M37Attr::PlainMustInline => {
            if has_def {
                return Err(format!(
                    "{}: callee `{}` 仍有 out-of-line 定义（属性/通道没生效）\n{nm}",
                    case.name, case.callee
                ));
            }
            if has_call {
                return Err(format!(
                    "{}: 仍有到 `{}` 的调用重定位（调用点没展开）\n{dump}",
                    case.name, case.callee
                ));
            }
        },
        M37Attr::NoInline => {
            if !has_def {
                return Err(format!(
                    "{}: noinline 的 callee `{}` 没有外带定义\n{nm}",
                    case.name, case.callee
                ));
            }
            if !has_call {
                return Err(format!("{}: noinline 的调用点没有被保留\n{dump}", case.name));
            }
        },
        M37Attr::Plain => {},
    }

    // 运行判据：展开了但算错，符号表看不出来。
    let (out, exe) =
        run_compile_and_run_flags(&format!("m37-run-{}", case.name), case.src, &["-O2"]);
    if !out.status.success() {
        let _ = fs::remove_file(&exe);
        return Err(format!(
            "{}: 链接期编译失败\n{}",
            case.name,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    if code != 0 {
        return Err(format!("{}: 运行结果错（exit={code}）", case.name));
    }
    Ok(())
}

/// 四维矩阵一张表。失败不早停：一次跑完把所有红行一起报出来（矩阵的价值在于
/// 「哪个交叉格不对」，早停只会让人来回跑）。
#[test]
fn inline_matrix_four_dimensions() {
    if !tool_exists("nm") || !tool_exists("objdump") {
        return;
    }
    let mut failures: Vec<String> = Vec::new();
    for case in M37_CASES {
        if let Err(e) = m37_check(case) {
            failures.push(e);
        }
    }
    assert!(
        failures.is_empty(),
        "W37 矩阵有 {} 格红：\n{}",
        failures.len(),
        failures.join("\n---\n")
    );
}

// ---------------------------------------------------------------------------
// W33 五个失败形状的准入用例（§1.5 的五个夹具）
//
// 这五个夹具是「表达式位置普通 static inline」第一次被退回时的失败名单；
// 它们在默认闸门下由既有用例（c_lang / c_pp_c23 / c_abi_vararg / opt_ssa_gate）
// 四档盯住，这里再把 **闸门打开** 的同一批输入跑一遍：W36 打开后它们必须仍然
// 编译通过且结果正确（形状修好是开闸的准入条件，不是历史记录）。
// ---------------------------------------------------------------------------

fn m37_admission(name: &str, src: &str) {
    let envs: &[(&str, &str)] = &[("DCC_INLINE_EXPR_STATIC", "1")];
    let (out, exe) = run_compile_and_run_env(&format!("m37-admission-{name}"), src, &["-O2"], envs);
    assert!(
        out.status.success(),
        "m37 准入 {name}: 编译失败\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(code, 0, "m37 准入 {name}: 运行结果错（exit={code}）");
}

#[test]
fn inline_matrix_admission_stmt_expr() {
    m37_admission("stmt-expr", include_str!("../fixtures/c/stmt_expr.c"));
}

#[test]
fn inline_matrix_admission_typeof() {
    m37_admission("typeof", include_str!("../fixtures/c/typeof.c"));
}

#[test]
fn inline_matrix_admission_va_arg_int128() {
    m37_admission(
        "va-arg-int128",
        include_str!("../fixtures/c/va_arg/int128_loop_local_full_width.c"),
    );
}

#[test]
fn inline_matrix_admission_planned_frame_slots() {
    m37_admission("planned-frame-slots", include_str!("../fixtures/opt/planned_frame_slots.c"));
}

#[test]
fn inline_matrix_admission_switch_selector_effects() {
    m37_admission(
        "switch-selector-effects",
        include_str!("../fixtures/opt/switch_selector_effects.c"),
    );
}

// ---------------------------------------------------------------------------
// W36 条件 5 的回归钉：`volatile` 局部声明可以随体搬移，`volatile` 全局访问
// 不构成拒绝 —— 否则 `READ_ONCE`/`WRITE_ONCE` 一族（体就是「volatile 取/存 +
// 返回」）全部不展开，与帧目标冲突。
// ---------------------------------------------------------------------------

#[test]
fn inline_matrix_volatile_read_once_family() {
    if !tool_exists("nm") {
        return;
    }
    // 内核 `READ_ONCE`/`WRITE_ONCE` 的最小同构：局部 `volatile` 变量 + 全局
    // `volatile` 访问。`always_inline` 体里两者都必须能整体搬。
    let src = r#"
volatile int g_sink;
__attribute__((always_inline)) static inline int rd_once(volatile int *p) {
    volatile int v = *p;
    return v + 1;
}
__attribute__((always_inline)) static inline void wr_once(volatile int *p, int v) {
    volatile int t = v;
    *p = t;
}
int main(void) {
    volatile int x = 41;
    wr_once(&g_sink, rd_once(&x));
    return g_sink == 42 ? 0 : 1;
}
"#;
    let obj = m37_object("m37-volatile-once", src, &[]);
    let nm = m37_nm(&obj);
    let _ = fs::remove_file(&obj);
    for callee in ["rd_once", "wr_once"] {
        assert!(
            !m37_defined(&nm, callee),
            "volatile 局部/全局访问把 `{callee}` 顶成了外带副本（READ_ONCE 一族将全部不展开）\n{nm}"
        );
    }
    m37_runs_like("m37-volatile-once", src);

    // W36 通道（普通 `static inline`、默认闸门）上的同一形状：`volatile` 局部声明
    // 必须能随体搬进调用方，`volatile` 全局访问不构成拒绝。体是多语句，所以走的是
    // `({ … })` 绑定而不是逐表达式替换 —— 正是 READ_ONCE/WRITE_ONCE 同构体。
    let plain = r#"
volatile int g_sink;
static inline int rd_once(volatile int *p) { volatile int v = *p; return v + 1; }
static inline void wr_once(volatile int *p, int v) { volatile int t = v; *p = t; }
int main(void) {
    volatile int x = 41;
    int y;
    y = rd_once(&x);        /* 赋值右侧 */
    wr_once(&g_sink, y);    /* 丢弃值语句 */
    if (rd_once(&g_sink) != 43) return 1;  /* 条件位置 */
    return 0;
}
"#;
    let obj_on = m37_object("m37-volatile-once-plain", plain, &[]);
    let nm_on = m37_nm(&obj_on);
    let _ = fs::remove_file(&obj_on);
    for callee in ["rd_once", "wr_once"] {
        assert!(
            !m37_defined(&nm_on, callee),
            "W36 通道上 volatile 局部/全局访问把 `{callee}` 顶成了外带副本\n{nm_on}"
        );
    }
    // 回退面：`DCC_INLINE_EXPR_STATIC=0` 时这个形状必须回到「外带副本 + 调用」，
    // 否则开关是空的。`wr_once` 在丢弃位置上另有 `inline_discarded_call_expr`
    // 的既有让路，只钉 `rd_once`。
    let obj_off =
        m37_object("m37-volatile-once-plain-off", plain, &[("DCC_INLINE_EXPR_STATIC", "0")]);
    let nm_off = m37_nm(&obj_off);
    let dump_off = m37_disasm(&obj_off);
    let _ = fs::remove_file(&obj_off);
    assert!(
        m37_defined(&nm_off, "rd_once"),
        "DCC_INLINE_EXPR_STATIC=0 时 `rd_once` 仍被内联（回退面丢了）\n{nm_off}"
    );
    assert!(
        m37_calls(&dump_off, "rd_once"),
        "DCC_INLINE_EXPR_STATIC=0 时调用点没有保留\n{dump_off}"
    );
    m37_runs_like("m37-volatile-once-plain", plain);
}

// ---------------------------------------------------------------------------
// W36 尺寸护栏的两层（`INLINE_COST_LIMIT_EXPR_SPLICE` 限单体、
// `INLINE_EXPR_SPLICE_NODE_BUDGET` 限副本数）。两层缺一：只限单体时
// `sched/fair` +19.5%，只限总数时一个 cost 400 的大体能把预算一口吃光。
// ---------------------------------------------------------------------------

/// 单个体超限（cost 181 > 120）：表达式位置的普通 `static` 必须留外带副本。
/// 取值依据：`estimate_inline_cost` 把 `a = a + k;` 算 5–6 个节点（29 条 + 头尾 = 181）。
#[test]
fn inline_matrix_w36_size_guard_single_body() {
    if !tool_exists("nm") || !tool_exists("objdump") {
        return;
    }
    let mut src = String::from("static int huge(int x) {\n    int a = x + 1;\n");
    for i in 2..31 {
        src.push_str(&format!("    a = a + {i};\n"));
    }
    // a = 3 + (2+…+30) = 467。
    src.push_str("    return a;\n}\nint main(void) { return (huge(2) + 1) == 468 ? 0 : 1; }\n");
    let obj = m37_object("m37-size-guard-body", &src, &[]);
    let nm = m37_nm(&obj);
    let dump = m37_disasm(&obj);
    let _ = fs::remove_file(&obj);
    assert!(
        m37_defined(&nm, "huge"),
        "cost 181 > 120 的普通 static 被表达式位置展开了（单体护栏丢了）\n{nm}"
    );
    assert!(m37_calls(&dump, "huge"), "单体护栏拒了展开，但调用点也没保留\n{dump}");
    m37_runs_like("m37-size-guard-body", &src);
}

/// 副本数超限：同一个小体在 300 个表达式站点上，前 ~170 个从预算里扣，
/// 其余必须退回外带。没有这一层，`sched/core` 靠 cost<=20 的小体累出 +6.5%
/// （1000+ 个站点，每个站点一份体）。
#[test]
fn inline_matrix_w36_size_guard_budget() {
    if !tool_exists("nm") || !tool_exists("objdump") {
        return;
    }
    let build = |sites: usize| {
        let mut src = String::from("static int tiny2(int x) { int y = x + 3; return y; }\nint main(void) {\n    int acc = 0;\n");
        for i in 0..sites {
            src.push_str(&format!("    acc += tiny2({i});\n"));
        }
        // sum(0..sites-1) + 3*sites
        let want: usize = sites * (sites - 1) / 2 + 3 * sites;
        src.push_str(&format!("    return acc == {want} ? 0 : 1;\n}}\n"));
        src
    };
    // 对照：20 个站点（~140 节点 < 1200 预算）⇒ 全部展开，外带副本消失。
    let few = build(20);
    let obj = m37_object("m37-size-guard-few", &few, &[]);
    let nm = m37_nm(&obj);
    let dump = m37_disasm(&obj);
    let _ = fs::remove_file(&obj);
    assert!(
        !m37_defined(&nm, "tiny2") && !m37_calls(&dump, "tiny2"),
        "20 个站点（预算内）应全部展开\n{nm}"
    );
    m37_runs_like("m37-size-guard-few", &few);

    // 300 个站点（~2100 节点 > 1200 预算）⇒ 有站点被预算拒回，外带副本与调用必须都在，
    // 且不能一个都没展开（那就成了「预算恒零」的假门）。
    let many = build(300);
    let obj = m37_object("m37-size-guard-many", &many, &[]);
    let nm = m37_nm(&obj);
    let dump = m37_disasm(&obj);
    let _ = fs::remove_file(&obj);
    assert!(
        m37_defined(&nm, "tiny2"),
        "300 个站点超过节点预算，外带副本却没了（预算没生效）\n{nm}"
    );
    let calls = dump
        .lines()
        .filter(|l| l.contains("R_X86_64") && l.contains("tiny2"))
        .count();
    assert!(
        (1..300).contains(&calls),
        "预算闸的呼叫数应介于 1..300（=0 是预算恒零，=300 是从没扣过）：实得 {calls}"
    );
    m37_runs_like("m37-size-guard-many", &many);
}

/// 单独跑一次「编译+链接+运行」判据（矩阵外的小用例共用）。
fn m37_runs_like(name: &str, src: &str) {
    let (out, exe) = run_compile_and_run_flags(name, src, &["-O2"]);
    assert!(
        out.status.success(),
        "{name}: 编译失败\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(code, 0, "{name}: 运行结果错（exit={code}）");
}

// ---------------------------------------------------------------------------
// W36 条件 6 的回归钉：取址实参不一律拒绝 —— `&p->field` 必须能绑成临时量
// （而不是把形参直绑到字段名上，那是错地址），函数指示符直绑必须保留
// （`fn_designator_to_ptr`，§8.6 fix 6/8 的「间接调用变直接调用」）。
// ---------------------------------------------------------------------------

#[test]
fn inline_matrix_addr_of_field_and_fn_designator() {
    let src = r#"
struct P { int f; int g; };
static int twice(int x) { return 2 * x; }
__attribute__((always_inline)) static inline int use_field(int *p) { return *p + 1; }
__attribute__((always_inline)) static inline int call_via(int (*fn)(int), int x) { return fn(x) + 1; }
int main(void) {
    struct P p = { 41, 0 };
    if (use_field(&p.f) != 42) return 1;   /* &p->field 不是 p.f 的地址就错 */
    if (call_via(twice, 20) != 41) return 2; /* 函数指示符直绑后仍是直接调用 */
    return 0;
}
"#;
    m37_runs_like("m37-addr-fn-designator", src);

    // W36 通道（普通 `static inline`、默认闸门）同一形状：体写成多语句，逼它走
    // `({ … })` 绑定路径 —— `&p->field` 必须绑成临时量（不能把形参直绑到字段名上），
    // 函数指示符必须能直绑并保留直接调用。
    let plain = r#"
struct P { int f; int g; };
static int twice(int x) { return 2 * x; }
static inline int use_field(int *p) { int v = *p; return v + 1; }
static inline int call_via(int (*fn)(int), int x) { int r = fn(x); return r + 1; }
int main(void) {
    struct P p = { 41, 0 };
    if (use_field(&p.f) != 42) return 1;
    if (call_via(twice, 20) != 41) return 2;
    return 0;
}
"#;
    let obj_on = m37_object("m37-addr-fn-plain", plain, &[]);
    let nm_on = m37_nm(&obj_on);
    let _ = fs::remove_file(&obj_on);
    for callee in ["use_field", "call_via"] {
        assert!(
            !m37_defined(&nm_on, callee),
            "W36 通道上取址/函数指示符实参把 `{callee}` 顶成了外带副本\n{nm_on}"
        );
    }
    // 回退面：闸门关掉后两者都必须回到外带副本 + 调用。
    let obj_off = m37_object("m37-addr-fn-plain-off", plain, &[("DCC_INLINE_EXPR_STATIC", "0")]);
    let nm_off = m37_nm(&obj_off);
    let dump_off = m37_disasm(&obj_off);
    let _ = fs::remove_file(&obj_off);
    for callee in ["use_field", "call_via"] {
        assert!(
            m37_defined(&nm_off, callee) && m37_calls(&dump_off, callee),
            "DCC_INLINE_EXPR_STATIC=0 时 `{callee}` 必须保留外带定义与调用\n{nm_off}\n{dump_off}"
        );
    }
    m37_runs_like("m37-addr-fn-plain", plain);
}
