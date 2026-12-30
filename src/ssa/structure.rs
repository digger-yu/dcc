// src/ssa/structure.rs - 进 SSA 之前的 AST 侧政策与降级
//
//   - 结构化控制流判据 is_structured*: 含 asm-goto 或无法忠实下降的 switch 的函数
//     不进 SSA, 降级回 AST pass；稠密、无 fallthrough 的 switch 保留 `Stmt::Switch`
//     进 SSA 建 `SwitchTable`，稀疏 switch 仍摊成 if-chain。
//     goto/label/computed-goto 一律放行：它们不再被拒，而是由
//     `has_unstructured_flow` 标记为「非结构化」，在 `opt::run_ssa_passes` 里走
//     analysis-only 路径（借 SSA 算活性/家，函数体本身不重建；可约族可由
//     `DCC_SSA_UNSTRUCT` 提升回严格重建）。
//   - **两个问题两个主人（搞混就会错值，评审时又撞上一次）**：
//       * 「这个函数能不能**进** SSA」由 `src/opt.rs::func_has_unsafe_ssa_pattern` 决定
//         （它看的是危险形态：位域 RMW、可写取址、vararg…；第二参数 `allow_static_locals`
//         就是 analysis-only 通道对静态局部的豁免）；
//       * 「进了之后能不能**落地重建**」由本文件的 [`has_unstructured_flow`] 决定
//         （不可约 CFG 不能走 `rebuild_cycle`）。
//     即：准入与本文件无关，本文件只回答「能不能交还给 AST」。
//   - switch -> if-chain 降级: lower_switches_in_func{,_block,_stmt}/lower_switch_stmt/
//     SwitchArm/arm_ends_with_exit/has_switch_bound_*/bound_flow/expr_has_loop_control/
//     is_dense_switch/expr_ty。
//   - 不放: SSA -> AST 的重建 (那是 rebuild.rs / expr_rebuild.rs)。

use crate::ast::TyBox;
use crate::ast::{
    ArraySize, BinOp, Block, BlockItem, Case, Decl, Expr, FuncDecl, Ident, InitItem, QualType,
    Stmt, Type,
};
use crate::diagnostics::Span;

/// SSA 往返的**AST 规模准入**：函数体语句数（含每个 `case` 与每条标签）的上界。
///
/// 为什么要有这一层：SSA 管线在**输入形态**上没有上界 —— 结构化的
/// `build → passes → rebuild` 三步的代价都随 CFG 大小超线性增长，而 AST 是用户写的，
/// 可以是任意大。`gcc.c-torture/compile/20001226-1.c`（8192 条
/// `if (a>b) goto gt;` ⇒ 16k+ 块）在 -O2 上建 IR 花 20 s、随后 passes 把进程
/// 撑到 E1137 OOM；`pr34093.c`（1000 个 case）4005 块时 passes 要 82 s。
/// 两者都不是「哪个 pass 写错了」，而是「这条管线不该对任意大的函数无条件开跑」。
///
/// 阈值来历（`DCC_SSA_SHAPE=1` 实测，2026-12-08）：
///   * gcc-torture（compile+execute，7225 个函数）：p99 = 60、p99.9 = 2085，
///     非病理最大 2085（`memcpy*` 系列那张直写表）；
///   * `sqlite3.c`（2388 个进管线的函数）：最大 4084（`sqlite3VdbeExec`），
///     p99 = 279；
///   * 病理夹具：`limits-caselabels.c` 100002、`20001226-1.c` 16391。
/// 8192 = sqlite 最大值的 2 倍、torture 非病理最大值的 3.9 倍，只拒那两个病理输入。
/// 超限 ⇒ **整函数退出 SSA 往返**（correct-by-bail，与 `has_multi_exit_cycle` /
/// `rebuild_over_budget` 同一退路）：AST 原样交给 AST pass 与后端，-O2 的输出退化成
/// -O1 质量但**不崩、不挂、不 OOM**。
pub const MAX_SSA_STATEMENTS: usize = 8192;

/// 单个 `switch` 允许保留的 case 数上界（决定 if-chain 的嵌套深度与 CFG 规模）。
///
/// if-chain 的深度就等于臂数，而 `ssa/build.rs` 的 `lower_stmt` 是递归的 ——
/// `limits-caselabels.c`（100 000 个 case 标签）因此把 64 MiB 的 worker 栈直接撑爆
/// （`fatal runtime error: stack overflow`），换 2 GB 栈也照样爆（每次递归帧大）。
///
/// 阈值来历（同上实测）：torture 语料里最大 switch 臂数 p99.9 = 35、非病理最大 100；
/// `sqlite3.c` 最大 349（`yy_reduce`）。1024 ≈ 3 倍于最大真实读数，只拦病理性形状。
/// 超过它就不降级（AST 保留 `Stmt::Switch`，于是 `is_structured` 会拒收本函数 ——
/// `ssa/structure.rs` 头注释：含 switch 的函数不进 SSA），同时 `ssa_admission_reject`
/// 会先给出可读的拒收原因。真正兜住「深链爆栈」的是上面那条**语句预算**（它在这条
/// 判据之前生效，十万臂 switch 在降级前就被拒了）；这条是第二道保险。
pub const MAX_IFCHAIN_ARMS: usize = 1024;

/// 单个函数的 CFG 块数上界：`build` 之后一次性核对（AST 预算只是上界估计，
/// 这里是**精确**读数）。与 `rebuild::MAX_STRUCTURED_REBUILD_BLOCKS` 同值同源 ——
/// 超过它，结构化重建本来就已放弃（改走线性 CFG 直译），而 passes 的代价已经
/// 超线性（实测 4005 块 = 82 s）。与其跑完 passes 再让重建走另一条路，不如整函数
/// 退回 AST：SSA 在这个尺度上能买到的东西远小于它的代价。
pub const MAX_SSA_BLOCKS: usize = 2048;

/// AST 规模读数（`DCC_SSA_SHAPE=1` 的诊断窗口，也是准入判据的唯一来源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SsaShape {
    /// 语句数上界：每条语句 1，每个 `case` 再 +1（if-chain 会为每臂造分支）。
    pub statements: usize,
    /// 全函数最大的 `switch` 臂数。
    pub max_switch_arms: usize,
    /// 嵌套 `switch` 臂数之和（if-chain 改写后可能出现多个 chain，代价相加）。
    pub switch_arms_total: usize,
}

/// 迭代（显式栈）统计函数体规模。**不递归**：这份读数本身就必须对任意深的
/// AST 安全 —— 它要拒的正是「深得会爆栈」的输入。
pub fn ssa_shape(body: &Block) -> SsaShape {
    fn as_stmt(item: &BlockItem) -> Option<&Stmt> {
        match item {
            BlockItem::Stmt(s) => Some(s),
            _ => None,
        }
    }
    let mut shape = SsaShape {
        statements: 0,
        max_switch_arms: 0,
        switch_arms_total: 0,
    };
    let mut stack: Vec<&Stmt> = body.items.iter().filter_map(as_stmt).collect();
    while let Some(s) = stack.pop() {
        shape.statements += 1;
        match s {
            Stmt::If { then_, else_, .. } => {
                stack.push(then_);
                if let Some(e) = else_ {
                    stack.push(e);
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                stack.push(body);
            },
            Stmt::Block { b, .. } => stack.extend(b.items.iter().filter_map(as_stmt)),
            Stmt::Switch { cases, prelude, .. } => {
                shape.statements += cases.len();
                shape.max_switch_arms = shape.max_switch_arms.max(cases.len());
                shape.switch_arms_total += cases.len();
                for c in cases {
                    stack.extend(c.body.items.iter().filter_map(as_stmt));
                }
                stack.extend(prelude.iter().filter_map(as_stmt));
            },
            Stmt::Label { stmt, .. } => {
                shape.statements += 1;
                stack.push(stmt);
            },
            // `Invoke` 包一条语句（C++ 析构调用），算作它自己的一条即可。
            _ => {},
        }
    }
    shape
}

/// SSA 准入判据：`Some(原因)` ⇒ 本函数**不进** SSA 往返（留 AST 通道）。
///
/// 判据只看 AST 形态（迭代统计），不看优化档位：同一份源码在 -O2/-O3 上必须
/// 得到同一个「进不进」的答案，否则两个档位会给出不同质量的产物而无从解释。
pub fn ssa_admission_reject(f: &FuncDecl) -> Option<&'static str> {
    let body = f.body.as_ref()?;
    let shape = ssa_shape(body);
    if shape.statements > MAX_SSA_STATEMENTS {
        return Some("函数体语句上界超过 SSA 准入预算");
    }
    if shape.max_switch_arms > MAX_IFCHAIN_ARMS {
        return Some("switch 臂数超过 SSA 准入预算");
    }
    None
}

/// 探测 `FuncDecl::body` 是否含 asm-goto/switch（结构化重建表达不了这两类）。
///
/// goto/label/computed-goto 不在判据里：`build.rs` 已经能把它们建成 CFG
/// （label BB + `Terminator::Dispatch`），限制已经从「进不了 SSA」改成「不重建」
/// —— 后者由 [`has_unstructured_flow`] 单独回答。
pub(super) fn is_structured(body: &Block) -> bool {
    structured_reject(body).is_none()
}

/// `is_structured` 的「为什么」版本：返回第一处无法在 IR 里忠实例化的形态。
///
/// 只服务于 `DCC_SSA_BAIL=1` 的诊断：`is_structured` 返回 false 时函数会**默默**
/// 留在 AST 通道上（没有 bail 文本），而「没进 SSA」与「进了但没优化到」在产物上
/// 长得一模一样。两者只靠读代码区分不是办法。
pub fn structured_reject(body: &Block) -> Option<String> {
    structured_reject_mode(body, false)
}

pub fn structured_reject_mir(body: &Block) -> Option<String> {
    structured_reject_mode(body, true)
}

fn structured_reject_mode(body: &Block, allow_asm_goto: bool) -> Option<String> {
    // `stmt_reject` 只沿**语句**下探；`Stmt::AsmGoto` 藏在 `({ ... })` 语句表达式里
    // 时（内联 `always_inline` 的 `asm goto` 函数进入 `if` 条件就是这一形）它会漏掉，
    // 于是 `build.rs` 的 `lower_stmt` 把这条语句落进 `_ => {}` **静默丢掉**：jump-label
    // 的 `.pushsection` 表项整块消失（实测 `use()` 的 `arch_static_branch` 内联后
    // `__jump_table` 0 条重定位）。这条判据跨越表达式位置，故单独扫一遍。
    if !allow_asm_goto && has_asm_goto_deep(body) {
        return Some("asm goto".to_string());
    }
    structured_items_reject_mode(&body.items, allow_asm_goto)
}

fn structured_items_reject_mode(items: &[BlockItem], allow_asm_goto: bool) -> Option<String> {
    items.iter().find_map(|item| match item {
        BlockItem::Stmt(s) => stmt_reject_mode(s, allow_asm_goto),
        BlockItem::Decl(Decl::Func(f)) => f
            .body
            .as_ref()
            .and_then(|b| structured_reject_mode(b, allow_asm_goto)),
        _ => None,
    })
}

/// `asm goto` 是否出现在函数体的任意位置（含 `Expr::StmtExpr` 的块）。
fn has_asm_goto_deep(body: &Block) -> bool {
    body.items.iter().any(item_has_asm_goto)
}

fn item_has_asm_goto(item: &BlockItem) -> bool {
    match item {
        BlockItem::Stmt(s) => stmt_has_asm_goto(s),
        BlockItem::Decl(Decl::Func(f)) => f.body.as_ref().is_some_and(has_asm_goto_deep),
        BlockItem::Decl(Decl::Var(v)) => v.init.as_ref().is_some_and(expr_has_asm_goto),
        _ => false,
    }
}

fn expr_has_asm_goto(e: &Expr) -> bool {
    let mut hit = false;
    // 复用现成的穷举表达式遍历（`opt::visit_expr_stmtexprs` 会走到所有语句表达式），
    // 再对它们的块做语句级递归 —— 不另写一套表达式匹配树。
    crate::opt::visit_expr_stmtexprs(e, &mut |items| {
        if !hit && items.iter().any(item_has_asm_goto) {
            hit = true;
        }
    });
    hit
}

fn stmt_has_asm_goto(s: &Stmt) -> bool {
    match s {
        Stmt::AsmGoto { .. } => true,
        Stmt::Expr { e, .. } => expr_has_asm_goto(e),
        Stmt::Return { val, .. } => val.as_ref().is_some_and(expr_has_asm_goto),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_asm_goto(cond)
                || stmt_has_asm_goto(then_)
                || else_.as_ref().is_some_and(|e| stmt_has_asm_goto(e))
        },
        Stmt::While { cond, body, .. } => expr_has_asm_goto(cond) || stmt_has_asm_goto(body),
        Stmt::Do { body, cond, .. } => stmt_has_asm_goto(body) || expr_has_asm_goto(cond),
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref().is_some_and(|i| stmt_has_asm_goto(i))
                || cond.as_deref().is_some_and(expr_has_asm_goto)
                || step.as_deref().is_some_and(expr_has_asm_goto)
                || stmt_has_asm_goto(body)
        },
        Stmt::Block { b, .. } => has_asm_goto_deep(b),
        Stmt::Label { stmt, .. } => stmt_has_asm_goto(stmt),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            expr_has_asm_goto(expr)
                || prelude.iter().any(item_has_asm_goto)
                || cases.iter().any(|c| {
                    c.val.as_ref().is_some_and(expr_has_asm_goto) || has_asm_goto_deep(&c.body)
                })
        },
        Stmt::GotoIndirect { expr, .. } => expr_has_asm_goto(expr),
        Stmt::Invoke { call, .. } => stmt_has_asm_goto(call),
        _ => false,
    }
}

fn stmt_reject_mode(s: &Stmt, allow_asm_goto: bool) -> Option<String> {
    match s {
        // asm-goto 与（没能降级的）switch 仍用 AST 层 pass：前者是无法在 IR 里
        // 表达的标签集合，后者是真正的 fallthrough/continue 语义。
        // goto/label/computed-goto 见文件头：已从准入判据里移出。
        Stmt::AsmGoto { .. } if !allow_asm_goto => Some("asm goto".to_string()),
        Stmt::AsmGoto { .. } => None,
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            // 稠密且形态可忠实下降的 switch 留在 AST 里进 SSA：builder 建
            // `SwitchTable` 终结符，passes 照常优化，重建后由跳表降级发射。
            // 其余形态（真 fallthrough / 区间 / prelude / 绑定 continue）仍拒收。
            if switch_ssa_dense_kept(expr, cases, prelude) {
                structured_items_reject_mode(prelude, allow_asm_goto).or_else(|| {
                    cases
                        .iter()
                        .find_map(|c| structured_items_reject_mode(&c.body.items, allow_asm_goto))
                })
            } else {
                Some("switch（含 fallthrough / 区间 case / 绑定 continue，未能降级）".to_string())
            }
        },
        Stmt::If { then_, else_, .. } => stmt_reject_mode(then_, allow_asm_goto).or_else(|| {
            else_
                .as_ref()
                .and_then(|e| stmt_reject_mode(e, allow_asm_goto))
        }),
        Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt_reject_mode(body, allow_asm_goto),
        Stmt::For { body, .. } => stmt_reject_mode(body, allow_asm_goto),
        Stmt::Block { b, .. } => structured_reject_mode(b, allow_asm_goto),
        // 标签本身可以进 SSA（`label.` 前缀的 BB），但它**包裹的语句**必须过同一
        // 道判据 —— C++ EH 的落地垫正是 `eh_lp.N: { EhLandingPad; ... }` 这一形。
        Stmt::Label { stmt, .. } => stmt_reject_mode(stmt, allow_asm_goto),
        // C++ 零成本异常：受保护调用必须与它的 call-site 区间、落地垫共存亡，
        // 而 SSA 通道（`build.rs::lower_stmt`）既不建模异常边，也不归集落地垫区。
        // 以前这两个变体落到 `lower_stmt` 的 `_ => {}` —— 调用整条**静默消失**，
        // `-O1` 下 try/catch 变成空体（实测 throw 在 -O1/-O2 直接被优化没，
        // 运行期既不抛也不捕获）。现在按 SSA 准入门禁挡在 AST 通道上。
        Stmt::Invoke { .. } => Some("C++ 受保护调用（invoke：异常边不在 SSA 里建模）".to_string()),
        Stmt::EhLandingPad { .. } => {
            Some("C++ 落地垫（landing pad：其序言必须是块首指令）".to_string())
        },
        _ => None,
    }
}

/// 函数体里有没有 goto / label / computed-goto —— 也就是「SSA→AST 结构化重建
/// 无法忠实表达」的控制流。
///
/// 这条判据决定 SSA 通道的**落地方式**：
///   * 有 ⇒ 默认仍是 analysis-only：建 IR、算活性与家，把家写回**原封不动的 AST**；
///     但 CFG 可约的那一族（无 `goto *expr`、无共享续体循环）现在会再重建一次，
///     见 [`unstructured_rebuild_enabled`]；
///   * 无 ⇒ 照旧：跑 pass、重建、交付。
///
/// 为什么不直接把非结构化 CFG 交给结构化重建：重建器的 `while`/`if` 恢复算法以
/// 结构化 CFG 为前提（`rebuild_cycle` 按循环头展开路径）。把不可约 CFG 塞进去会
/// 得到一条「能编译、跑得动、但语义已经变了」的产物 —— 比 `luaV_execute` 拿不到
/// 寄存器更糟。可约的那一族也不是走结构化重建，而是 `force_flat` 的线性 CFG 直译。
///
/// 开关 `DCC_SSA_UNSTRUCT`：默认开，置 `0` 退回纯 analysis-only（与旧路径逐字相同）。
/// 打开后 `opt::run_ssa_passes` 会对 `has_unstructured_flow` 为真、但无
/// `goto *expr`、无共享续体循环的函数改用严格通道重建，于是它们第一次拿到完整
/// SSA pass 管线（GVN/CSE/SCCP）而不只是寄存器家。
///
/// 判据本身（`Dispatch` / `has_multi_exit_cycle` 的反面）只是必要条件，等价性由
/// 产物级门禁兜底：`-O0≡-O1≡-O2≡-O3` torture、SQLite `--verify` 哈希、Lua 输出、
/// 夹具差分与可复现门禁。
pub fn unstructured_rebuild_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_SSA_UNSTRUCT")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

/// L3：`goto *表[下标]` 的 `Dispatch` 后继是否收窄到跳表表项引用的标号。
///
/// 旧口径把**全部** label BB 都当后继（`Dispatch.targets`），于是每个派发点
/// 都有一条到每个 case 的边：VdbeExec 85 个 opcode ⇒ O(85²) 前驱，phi 与
/// 活性的精度都被这些「永不发生」的边稀释。静态跳表的表项是 `&&label`，
/// 目标集在编译期可数；只要函数里每一处间接跳转都是 `goto *表[idx]`，
/// 就把后继收窄到表项标号。`DCC_DISPATCH_TARGETS=0` 回退到全标号（A/B）。
pub fn dispatch_targets_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_DISPATCH_TARGETS")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

/// L3：允许含 `Dispatch` 的函数走严格通道的完整 SSA 往返（派发感知重建）。
///
/// 以前这类函数卡在 analysis-only：只回填寄存器家，跑不到 GVN/SCCP，也没有
/// 按 IR 干涉图做的全局分配。现在放行四道闸门（multi-exit×2、块数预算、剩余
/// switch/同名遮蔽/短路 bail），重建侧走 `rebuild_dispatch_linear`：派发目标
/// 按已知多路分支逐边安排 phi 拷贝，块间只保留必要标签与落入跳转。
///
/// 默认**关**（opt-in，`DCC_DISPATCH_STRUCT=1` 打开）：2026-12-15 在 SQLite
/// 3.54.1 `sqlite3VdbeExec` 上实测默认开三项全退（编译 38.09 s vs 10.74 s、
/// 静态 +28.5%、动态 Ir +6.35%、墙钟 +6.8%，§2.20）。在派发重建质量过门
/// （不慢于 analysis-only 基线）以前只能显式开启做实验。
pub fn dispatch_struct_rebuild_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_DISPATCH_STRUCT")
            .map(|v| {
                let t = v.trim();
                t == "1" || t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("on")
            })
            .unwrap_or(false)
    })
}

/// `DCC_SSA_UNSTRUCT_ONLY`：把上面的重建限制在名单内的函数（空 = 不限制）。
///
/// 只用于分诊：整文件级 ddmin 只能靠名单，单名开关跑几千轮。不进任何判据。
pub fn unstructured_rebuild_only_allows(name: &str) -> bool {
    static LIST: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();
    let list = LIST.get_or_init(|| {
        let raw = std::env::var("DCC_SSA_UNSTRUCT_ONLY").ok()?;
        let names: Vec<String> = raw
            .split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();
        (!names.is_empty()).then_some(names)
    });
    match list {
        None => true,
        Some(v) => v.iter().any(|n| n == name),
    }
}

pub fn has_unstructured_flow(body: &Block) -> bool {
    body.items.iter().any(item_has_unstructured_flow)
}

/// 函数体是否含循环（`while`/`do`/`for`）。只用于 P0 的重试分诊：
///
/// 短路/三元降成显式 CFG 后，结构化重建的 `rebuild_cycle` 会按**路径**展开
/// 循环体（`loop_ctx.is_some()` 时不做 `visited` 去重）。把这类 CFG 塞进循环会把
/// 后续代码按每个分支复制一份 —— SQLite 上 `sqlite3.o` 从 2.61 MB 涨到 4.17 MB，
/// speedtest 反而慢 5%。无循环的函数没有这个代价：分支汇合点由 `branch_join`
/// 单次发射，码尺寸与 AST 通道同量级。因此先只对**无循环**函数做完整 SSA 重试；
/// 含循环的函数走 `run_ssa_passes` 的 analysis-only 家回填（不重建，布局不变）。
pub fn body_has_loop(body: &Block) -> bool {
    fn item(it: &BlockItem) -> bool {
        match it {
            BlockItem::Stmt(s) => statement(s),
            BlockItem::Decl(Decl::Func(f)) => f.body.as_ref().is_some_and(body_has_loop),
            _ => false,
        }
    }
    fn block(b: &Block) -> bool {
        b.items.iter().any(item)
    }
    fn statement(s: &Stmt) -> bool {
        match s {
            Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. } => true,
            Stmt::If { then_, else_, .. } => {
                statement(then_) || else_.as_ref().is_some_and(|e| statement(e))
            },
            Stmt::Block { b, .. } => block(b),
            Stmt::Label { stmt, .. } => statement(stmt),
            Stmt::Switch { cases, prelude, .. } => {
                prelude.iter().any(item) || cases.iter().any(|c| block(&c.body))
            },
            Stmt::Invoke { call, .. } => statement(call),
            _ => false,
        }
    }
    block(body)
}

/// 单个 `BlockItem` 是否携带非结构化流。存在理由：`Stmt::Switch` 的 prelude 是一条
/// `Vec<BlockItem>`而不是一个 `Block`，没这个入口就得为它造一个临时 `Block`。
fn item_has_unstructured_flow(item: &BlockItem) -> bool {
    match item {
        BlockItem::Stmt(s) => stmt_has_unstructured_flow(s),
        BlockItem::Decl(Decl::Func(f)) => f.body.as_ref().is_some_and(has_unstructured_flow),
        // 声明的初值里也能藏 `&&label`：`static const void *t[] = {&&a, &&b};` 这一族
        // 是跳转表的本体，标签地址进了 IR 就不再是结构化流，而重建通道看不见它。
        // 以前本函数对 `Decl(Var)` 一律 `false`，于是「唯一的非结构化证据恰好在
        // 局部 static 的初值里」的函数会被误判成结构化并进重建。
        BlockItem::Decl(Decl::Var(v)) => v.init.as_ref().is_some_and(expr_has_unstructured),
        _ => false,
    }
}

/// 表达式子树里有没有非结构化流。两类：
///   * `Expr::LabelAddr`（`&&label`）：标签地址一旦被取走，跳它的边就不在 CFG 里；
///     只有这一类才真正阻碍 SSA 重建（其他形态由 stmt 层判据处理）。
///   * `Expr::StmtExpr`（`({...})`）：语句表达式的块里可以写 `goto` / 标签，
///     但 SSA 管线已在 `build.rs` 里做了 `Expr::StmtExpr` 的处理，不再在此
///     处额外拒收，以免漏掉本可进 SSA 的函数。
///
/// 写成对 `Expr` 的**穷尽** `match`（无 `_` 臂）是故意的编译钉子：以后加变体不填
/// 本函数就编不过，而不是静默少扫一类子树（`Stmt::Switch.prelude` 那一族漏扫就是同一
/// 种错，已在记账）。
fn expr_has_unstructured(e: &Expr) -> bool {
    use Expr as E;
    match e {
        // —— 直接命中 ——
        E::LabelAddr { .. } => true,
        // 语句表达式：不再在此递归检查，SSA 管线已在 build.rs 中处理过
        E::StmtExpr { .. } => false,
        // —— 叶子：不携带子表达式 ——
        E::Int { .. }
        | E::Float { .. }
        | E::ComplexLit { .. }
        | E::ComplexIntLit { .. }
        | E::String { .. }
        | E::Char { .. }
        | E::Ident { .. }
        | E::SizeofTy { .. }
        | E::AlignofTy { .. }
        | E::VaArgPack { .. } => false,
        // —— 单子 ——
        E::Real { e, .. }
        | E::Imag { e, .. }
        | E::Unary { e, .. }
        | E::Cast { e, .. }
        | E::SizeofExpr { e, .. }
        | E::AlignofExpr { e, .. }
        | E::AddrOf { e, .. }
        | E::Deref { e, .. }
        | E::PostInc { e, .. }
        | E::PostDec { e, .. }
        | E::PreInc { e, .. }
        | E::PreDec { e, .. } => expr_has_unstructured(e),
        // —— 多目 ——
        E::Binop { l, r, .. } | E::Assign { l, r, .. } | E::Comma { l, r, .. } => {
            expr_has_unstructured(l) || expr_has_unstructured(r)
        },
        E::Index { arr, idx, .. } => expr_has_unstructured(arr) || expr_has_unstructured(idx),
        E::Member { expr, .. } => expr_has_unstructured(expr),
        E::Cond {
            cond, then_, else_, ..
        } => {
            expr_has_unstructured(cond)
                || expr_has_unstructured(then_)
                || expr_has_unstructured(else_)
        },
        E::Call { callee, args, .. } => {
            expr_has_unstructured(callee) || args.iter().any(expr_has_unstructured)
        },
        E::CompoundLit { inits, .. } | E::InitList { inits, .. } => {
            inits.iter().any(init_item_has_unstructured)
        },
        E::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            // asm 的输入/输出操作数里同样能藏 `&&label`。asm **goto** 的目标不在这里
            // （那是 `Stmt::AsmGoto.goto_labels`，由语句臂判）。
            outputs.iter().any(expr_has_unstructured) || inputs.iter().any(expr_has_unstructured)
        },
        E::VaArg { ap, .. } => expr_has_unstructured(ap),
        E::Offsetof { data, .. } => data.indices.iter().any(|i| expr_has_unstructured(i)),
    }
}

fn init_item_has_unstructured(it: &InitItem) -> bool {
    match it {
        InitItem::Expr(e) => expr_has_unstructured(e),
        InitItem::Designated { value, .. } => expr_has_unstructured(value),
    }
}

fn stmt_has_unstructured_flow(s: &Stmt) -> bool {
    match s {
        // Goto/Label 本身不再 automaticamente 判为 non-structured：
        // SSA 管线已在 build.rs 中能处理这些语句，只在表达式里出现 &&label
        // 或特定形态才拦截，避免漏掉本可进 SSA 的函数。
        Stmt::Goto { .. } | Stmt::GotoIndirect { .. } | Stmt::Label { .. } => {
            // 仅当表达式里有 &&label 才算非结构化；plain goto/label 由 SSA builder 处理
            false
        },
        // 语句的**表达式槽**也要看：`return &&foo;` / `p = &&foo;` / `if (x) goto *p;`
        // 都不以控制流语句的形状出现，而下面每一项都自带一个表达式槽。
        Stmt::Expr { e, .. } => expr_has_unstructured(e),
        Stmt::Return { val, .. } => val.as_ref().is_some_and(expr_has_unstructured),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_unstructured(cond)
                || stmt_has_unstructured_flow(then_)
                || else_
                    .as_ref()
                    .is_some_and(|e| stmt_has_unstructured_flow(e))
        },
        Stmt::While { cond, body, .. } => {
            expr_has_unstructured(cond) || stmt_has_unstructured_flow(body)
        },
        Stmt::Do { body, cond, .. } => {
            expr_has_unstructured(cond) || stmt_has_unstructured_flow(body)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_ref().is_some_and(|i| stmt_has_unstructured_flow(i))
                || cond.as_deref().is_some_and(expr_has_unstructured)
                || step.as_deref().is_some_and(expr_has_unstructured)
                || stmt_has_unstructured_flow(body)
        },
        Stmt::Block { b, .. } => has_unstructured_flow(b),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            // prelude（第一个 `case` 之前的语句与标签）也是 switch 体的一部分：那里出现的
            // `foo:` / `goto foo` 同样让本函数不是结构化的。以前只看 cases，「唯一的标签
            // 恰好在 prelude 里」的函数会被误判成结构化并进重建通道。
            expr_has_unstructured(expr)
                || cases.iter().any(|c| {
                    has_unstructured_flow(&c.body)
                        || c.val.as_ref().is_some_and(expr_has_unstructured)
                })
                || prelude.iter().any(item_has_unstructured_flow)
        },
        // 本函数的职责是「有没有看不见边的控制流」，而 `Stmt::Invoke` 的落地垫、
        // `Stmt::EhLandingPad`、`Stmt::AsmGoto` 的目标边都是**既有判定已经处理**的（它们
        // 以 `Stmt::Label` 的形式出现在体里，上面那条臂已经拦下），本文件不再另开一份。
        Stmt::Invoke { call, .. } => stmt_has_unstructured_flow(call),
        _ => false,
    }
}

// Switch -> If-chain 降级 pass

/// 将函数体中的 switch 语句转换为 if-else 链.
/// 密集 case 值的 switch 保留原样, 由 SSA Builder 生成 SwitchTable 终结符.
/// 这样含 switch 的函数也能进入 SSA 化路径.
pub fn lower_switches_in_func(f: &mut FuncDecl) -> bool {
    if let Some(body) = &mut f.body {
        lower_switches_in_block(body)
    } else {
        false
    }
}

/// L3 严格通道专用：把 `lower_switches_in_func` 放弃的 switch（典型是真
/// fallthrough，如 VdbeExec 的 `switch(len){ default: ... /* fallthrough */ case 6: ... }`）
/// 改写成「标签 + 显式 goto」的块。只改 AST 克隆（strict 构建拒收时原形不动）。
///
/// 与 if-chain 降级的分工：if-chain 仍负责绝大多数普通 switch；这里只在严格
/// 重建通道前做补漏，因此可以接受标签/goto 这种重建器已经能表达的形状：
///   * dispatch: `sel = expr; if (sel == v) goto L; ...; goto default/end;`
///   * case 体按**源码物理序**紧跟各自标签发射 ⇒ 非空体落空自然贯穿下一支；
///   * 绑定到本 switch 的 `break` 改写成 `goto end`（不套 do-while，避免把
///     switch 内的 `continue` 误绑到内层 do）；嵌套循环/switch 里的 break 不动。
pub fn lower_fallthrough_switches_for_ssa_in_func(f: &mut FuncDecl) -> bool {
    let Some(body) = &mut f.body else {
        return false;
    };
    let mut seq: u32 = 0;
    lower_swf_block(body, &mut seq)
}

fn lower_swf_block(block: &mut Block, seq: &mut u32) -> bool {
    let mut modified = false;
    let mut out: Vec<BlockItem> = Vec::with_capacity(block.items.len());
    for mut item in block.items.drain(..) {
        if let BlockItem::Stmt(s) = &mut item {
            if matches!(s, Stmt::Switch { .. }) {
                if let Some(new_stmt) = lower_switch_fallthrough(s, seq) {
                    *s = new_stmt;
                    modified = true;
                }
            }
            if lower_swf_stmt(s, seq) {
                modified = true;
            }
        } else if let BlockItem::Decl(Decl::Func(nf)) = &mut item {
            if let Some(b) = &mut nf.body {
                if lower_swf_block(b, seq) {
                    modified = true;
                }
            }
        }
        out.push(item);
    }
    block.items = out;
    modified
}

fn lower_swf_stmt(s: &mut Stmt, seq: &mut u32) -> bool {
    if matches!(s, Stmt::Switch { .. }) {
        if let Some(new_stmt) = lower_switch_fallthrough(s, seq) {
            *s = new_stmt;
            if let Stmt::Block { b, .. } = s {
                let _ = lower_swf_block(b, seq);
            }
            return true;
        }
        return false;
    }
    match s {
        Stmt::If { then_, else_, .. } => {
            let mut modified = lower_swf_stmt(then_, seq);
            if let Some(e) = else_ {
                modified |= lower_swf_stmt(e, seq);
            }
            modified
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
            lower_swf_stmt(body, seq)
        },
        Stmt::Block { b, .. } => lower_swf_block(b, seq),
        Stmt::Switch { cases, .. } => {
            let mut modified = false;
            for c in cases.iter_mut() {
                modified |= lower_swf_block(&mut c.body, seq);
            }
            modified
        },
        Stmt::Label { stmt, .. } => lower_swf_stmt(stmt, seq),
        _ => false,
    }
}

fn lower_switch_fallthrough(s: &Stmt, seq: &mut u32) -> Option<Stmt> {
    let Stmt::Switch {
        expr,
        cases,
        prelude,
        span,
    } = s
    else {
        return None;
    };
    if cases.is_empty() {
        return Some(Stmt::Block {
            b: Block {
                items: Vec::new(),
                span: span.clone(),
            },
            span: span.clone(),
        });
    }
    let id = *seq;
    *seq += 1;
    let c_label = |i: usize| format!("__swf_c{}_{}", id, i);
    let d_label = format!("__swf_d{id}");
    let e_label = format!("__swf_e{id}");
    let sel_name = format!("__swf_sel_{id}");
    let sel_ty = expr_ty(expr);
    let sel_ident = |sp: &Span| Expr::Ident {
        name: Ident {
            name: sel_name.clone().into(),
            span: sp.clone(),
        },
        span: sp.clone(),
        ty: sel_ty.clone(),
    };
    let mut items: Vec<BlockItem> = vec![BlockItem::Decl(Decl::Var(Box::new(
        crate::opt::plain_var_decl(sel_ty.clone(), sel_name.clone(), Some(expr.clone()), span),
    )))];
    let mut default_idx: Option<usize> = None;
    for (i, c) in cases.iter().enumerate() {
        let Some(v) = &c.val else {
            default_idx = Some(i);
            continue;
        };
        let cond = if let Some(re) = &c.range_end {
            let ge = Expr::Binop {
                op: BinOp::Ge,
                l: Box::new(sel_ident(&c.span)),
                r: Box::new(v.clone()),
                span: c.span.clone(),
                ty: Type::Int,
            };
            let le = Expr::Binop {
                op: BinOp::Le,
                l: Box::new(sel_ident(&c.span)),
                r: Box::new(re.clone()),
                span: c.span.clone(),
                ty: Type::Int,
            };
            Expr::Binop {
                op: BinOp::AndAnd,
                l: Box::new(ge),
                r: Box::new(le),
                span: c.span.clone(),
                ty: Type::Int,
            }
        } else {
            Expr::Binop {
                op: BinOp::EqEq,
                l: Box::new(sel_ident(&c.span)),
                r: Box::new(v.clone()),
                span: c.span.clone(),
                ty: Type::Int,
            }
        };
        items.push(BlockItem::Stmt(Stmt::If {
            cond,
            then_: Box::new(Stmt::Goto {
                target: Ident {
                    name: c_label(i).into(),
                    span: c.span.clone(),
                },
                span: c.span.clone(),
            }),
            else_: None,
            span: c.span.clone(),
        }));
    }
    let goto_default = if default_idx.is_some() {
        d_label.clone()
    } else {
        e_label.clone()
    };
    items.push(BlockItem::Stmt(Stmt::Goto {
        target: Ident {
            name: goto_default.into(),
            span: span.clone(),
        },
        span: span.clone(),
    }));
    // prelude（第一个 case 之前的语句）在 C 里不会顺序执行，只在被 goto 命中时执行。
    items.extend(prelude.iter().cloned());
    for (i, c) in cases.iter().enumerate() {
        let label = if c.val.is_some() { c_label(i) } else { d_label.clone() };
        let mut body_items = c.body.items.clone();
        rewrite_swf_breaks(&mut body_items, &e_label);
        items.push(BlockItem::Stmt(Stmt::Label {
            name: Ident {
                name: label.into(),
                span: c.span.clone(),
            },
            stmt: Box::new(Stmt::Block {
                b: Block {
                    items: body_items,
                    span: c.span.clone(),
                },
                span: c.span.clone(),
            }),
            span: c.span.clone(),
        }));
    }
    items.push(BlockItem::Stmt(Stmt::Label {
        name: Ident {
            name: e_label.into(),
            span: span.clone(),
        },
        stmt: Box::new(Stmt::Block {
            b: Block {
                items: Vec::new(),
                span: span.clone(),
            },
            span: span.clone(),
        }),
        span: span.clone(),
    }));
    Some(Stmt::Block {
        b: Block {
            items,
            span: span.clone(),
        },
        span: span.clone(),
    })
}

fn rewrite_swf_breaks(items: &mut [BlockItem], end_label: &str) {
    for item in items {
        if let BlockItem::Stmt(s) = item {
            rewrite_swf_break_stmt(s, end_label);
        }
    }
}

fn rewrite_swf_break_stmt(s: &mut Stmt, end_label: &str) {
    match s {
        Stmt::Break { span, .. } => {
            *s = Stmt::Goto {
                target: Ident {
                    name: end_label.to_string().into(),
                    span: span.clone(),
                },
                span: span.clone(),
            };
        },
        Stmt::If { then_, else_, .. } => {
            rewrite_swf_break_stmt(then_, end_label);
            if let Some(e) = else_ {
                rewrite_swf_break_stmt(e, end_label);
            }
        },
        Stmt::Block { b, .. } => rewrite_swf_breaks(&mut b.items, end_label),
        Stmt::Label { stmt, .. } => rewrite_swf_break_stmt(stmt, end_label),
        // break 绑定更内层的循环/switch，不得改写到外层 switch 的出口。
        Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. } | Stmt::Switch { .. } => {},
        _ => {},
    }
}

/// 递归扫描 block，将所有 switch 语句替换为 if-else 链.
fn lower_switches_in_block(block: &mut Block) -> bool {
    let mut modified = false;
    let mut new_items = Vec::with_capacity(block.items.len());
    for mut item in block.items.drain(..) {
        match &mut item {
            BlockItem::Stmt(s) => {
                if let Some(new_stmt) = lower_switch_stmt(s) {
                    *s = new_stmt;
                    modified = true;
                }
                // 递归处理嵌套 block
                lower_switches_in_stmt(s);
            },
            BlockItem::Decl(d) => {
                if let Decl::Func(f) = d {
                    if let Some(body) = &mut f.body {
                        if lower_switches_in_block(body) {
                            modified = true;
                        }
                    }
                }
            },
        }
        new_items.push(item);
    }
    block.items = new_items;
    modified
}

/// 递归处理语句中的嵌套 block.
fn lower_switches_in_stmt(s: &mut Stmt) {
    match s {
        Stmt::If { then_, else_, .. } => {
            lower_switches_in_stmt(then_);
            if let Some(e) = else_ {
                lower_switches_in_stmt(e);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            lower_switches_in_stmt(body);
        },
        Stmt::For { body, .. } => {
            lower_switches_in_stmt(body);
        },
        Stmt::Block { b, .. } => {
            lower_switches_in_block(b);
        },
        // 嵌套 switch: 外层降级完成后留下的内层 switch 同样要处理，否则一个
        // 「switch 嵌在 case 体里」的函数会整块失去 SSA 化 (`is_structured` 见
        // Switch 即拒)，而它的内层 switch 本身是完全可以忠实降级的。
        Stmt::Switch { cases, .. } => {
            for c in cases.iter_mut() {
                lower_switches_in_block(&mut c.body);
            }
        },
        Stmt::Label { stmt, .. } => {
            lower_switches_in_stmt(stmt);
        },
        _ => {},
    }
}

/// 一个 if-chain 分支: 「命中这些 case 值 (或 default)」 + 「分支体」。
struct SwitchArm {
    /// `None` 含义上的默认分支由 `is_default` 表达; 有 `is_default` 时 `vals` 无用。
    vals: Vec<Expr>,
    is_default: bool,
    body: Vec<BlockItem>,
    span: Span,
}

/// selector 逐臂 clone 时，重复求值是否**结构上就不可接受**。
///
/// [`crate::semantics::expr_has_side_effects`] 的默认臂对 `StmtExpr`/`AsmExpr`/`VaArg`
/// 一律答「无副作用」（它表达的是「重复读一个值是否有害」）。但 switch 降级是把
/// selector **整棵 clone 进每个臂**：语句表达式会整段重复执行、`asm` 会重复发、
/// `va_arg` 会重复推进。表达式位置内联把 `({ … })` 放进 selector 之后，这条就从
/// 潜在问题变成现场：`tests/fixtures/opt/switch_selector_effects.c` 在 -O2/-O3 选错臂
/// （内联出来的 `({ calls++; … })` 被判「无副作用」⇒ 按臂位重复自增）。
///
/// 只补「结构上不可 clone」这几类，**无副作用的语句表达式仍保持原形态**
/// （`({ int t = a; t; })` 这类 `min()/max()` 形状 clone 多少次都一样），
/// 以免绝大多数 switch 因这条修复而产物漂移。
fn selector_clone_unsafe(e: &Expr) -> bool {
    // volatile 对象的读本身就是可观察效果（C11 6.7.3p6），clone 会多读。
    if crate::ast::type_has_volatile(&e.ty()) {
        return true;
    }
    match e {
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => false,
        Expr::StmtExpr { block, .. } => !stmt_expr_clone_safe(&block.items),
        // 这三类每次求值都有外部效应（发指令 / 推进变参 / 标签地址）。
        Expr::AsmExpr { .. }
        | Expr::VaArg { .. }
        | Expr::VaArgPack { .. }
        | Expr::LabelAddr { .. } => true,
        Expr::PostInc { .. }
        | Expr::PostDec { .. }
        | Expr::PreInc { .. }
        | Expr::PreDec { .. }
        | Expr::Assign { .. }
        | Expr::Call { .. } => true,
        Expr::Unary { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::Member { expr: x, .. } => selector_clone_unsafe(x),
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            selector_clone_unsafe(l) || selector_clone_unsafe(r)
        },
        Expr::Index { arr, idx, .. } => selector_clone_unsafe(arr) || selector_clone_unsafe(idx),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            selector_clone_unsafe(cond)
                || selector_clone_unsafe(then_)
                || selector_clone_unsafe(else_)
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => selector_clone_unsafe(x),
                InitItem::Designated { value, designator } => {
                    let idx_unsafe = match &**designator {
                        crate::ast::Designator::Index(x) => selector_clone_unsafe(x),
                        _ => false,
                    };
                    idx_unsafe || selector_clone_unsafe(value)
                },
            })
        },
        Expr::Offsetof { data, .. } => data.indices.iter().any(|x| selector_clone_unsafe(x)),
        // 认不准就保守：宁可多一个临时量，不要重复求值。
        _ => true,
    }
}

/// 语句表达式体 clone 是否等价于求值一次：只放行「声明 + 纯表达式语句」这一族
/// （`min()/max()` 宏的典型形状）。控制流、标签、`asm`、`return` 一律答否。
fn stmt_expr_clone_safe(items: &[BlockItem]) -> bool {
    items.iter().all(|it| match it {
        BlockItem::Decl(Decl::Var(v)) => {
            !v.is_static
                && !v.is_extern
                && !v.is_thread_local
                && v.cleanup_fn.is_none()
                && v.register_name.is_none()
                && v.alias_name.is_none()
                && v.asm_label.is_none()
                && !crate::ast::type_has_volatile(&v.ty)
                && v.init.as_ref().is_none_or(|e| !selector_clone_unsafe(e))
        },
        BlockItem::Stmt(Stmt::Expr { e, .. }) => !selector_clone_unsafe(e),
        BlockItem::Stmt(Stmt::Block { b, .. }) => stmt_expr_clone_safe(&b.items),
        _ => false,
    })
}

/// 将单个 switch 语句转换为 if-else 链。
///
/// 返回 `None` = 本 switch 不能用 if-chain 忠实表达 ⇒ **放弃降级**，函数带着
/// `Stmt::Switch` 走 AST 路径 (`is_structured` 对 Switch 返回 false，因此不进 SSA；
/// 这比降级错语义好)。放弃的形态只有两类：真正的 fallthrough (含 `[[fallthrough]]`
/// / GNU `case lo ... hi:` 区间)，以及绑定到本 switch 的 `continue`。
///
/// 为什么必须判这两类、又为什么必须包一层 `do { … } while (0)` —— 旧实现直接
/// 把 `case.body` 拼成 `if (e == v) { body } else …`，有两处静默误编译：
///
///   1. **break 改绑**：`break` 原本跳出 switch，摊成 if-chain 后它跳出的是
///      **外层循环**。实测 `for(i<3){switch(i){case 0:break;case 1:s+=1;break;
///      default:s+=2;break;}}` 在 -O2 返回 0 而不是 3：第一圈 `i==0` 的 `break`
///      直接把循环于掉了。这条只在「循环里含 switch」时才发作，而循环此前被
///      `func_has_loop` 闸门挡在 SSA 外，所以长期没被观测到。
///      ⇒ 现在把整条链包进 `do { … } while (0)`：`break` 仍然「跳出整个 switch」。
///   2. **fallthrough 丢失**：C 的 `case 1: x; case 2: y;` 会连着执行，if-chain
///      只会执行 `x`。空体标签 (`case 1: case 2: …`) 是合法的「共享分支」，按值
///      合并即可；非空体且没自带退出语义的就是真 fallthrough ⇒ 放弃降级。
fn lower_switch_stmt(s: &Stmt) -> Option<Stmt> {
    let Stmt::Switch {
        expr,
        cases,
        prelude,
        span,
    } = s
    else {
        return None;
    };
    if cases.is_empty() {
        return None;
    }
    // 稠密、可忠实进 SSA 的 switch 保留原样：builder 会把它建成 SwitchTable，
    // passes 对 selector/臂体照常优化，重建后再改写成跳表分派。
    // 这一步必须在下面的 if-chain 降级之前：if-chain 会让大 switch 退化成
    // 线性比较链（实测 128 臂状态机比 gcc 慢 2.9x）。
    if switch_ssa_dense_kept(expr, cases, prelude) {
        return None;
    }
    // 臂数超过预算就不降级：if-chain 的深度 = 臂数，而 `build.rs::lower_stmt` 是
    // 递归的 ⇒ 十万级 case 会把 worker 栈撑爆（见 `MAX_IFCHAIN_ARMS` 的注释）。
    // 不降级时 AST 保留 `Stmt::Switch`，`build.rs::lower_switch` 会把它建成
    // `Terminator::SwitchTable`；这条路本来就在走（非结构化通道）。
    if cases.len() > MAX_IFCHAIN_ARMS {
        return None;
    }
    // GNU 区间 case 无法用 `==` 表达。
    if cases.iter().any(|c| c.range_end.is_some()) {
        return None;
    }
    // prelude 非空就不降级（与上面跳表那条同一个判据，`switch_jt_plan` 也拒）：C 语义里
    // 第一个 `case` 之前的语句**不会被顺序执行**（控制流直接跳到匹配的子句），而降级只能
    // 把它拼成「链之前的顺序语句」，等于让它在每次进入 switch 时都跑一遍。
    // 实测 `int s(int x){ switch (x) { side = 99; case 1: return 10; default: return 20; } }`
    // 在 -O2/-O3 把 side 写成 99，而 -O0 与 gcc 都是 0（gcc 还会给 `-Wswitch-unreachable`）。
    // 发射器那条路把 prelude 排在分派链**之后**（只能被 fall-through/标签命中），
    // 那是唯一对的形状，所以这里只能放弃降级。
    if !prelude.is_empty() {
        return None;
    }
    // 1. 按源码顺序合并「空体标签」: `case 1: case 2: body` ⇒ 一个分支两个值。
    let mut arms: Vec<SwitchArm> = Vec::new();
    let mut pending_vals: Vec<Expr> = Vec::new();
    let mut pending_default = false;
    for c in cases {
        match &c.val {
            Some(v) => pending_vals.push(v.clone()),
            None => pending_default = true,
        }
        if c.body.items.is_empty() {
            continue;
        }
        arms.push(SwitchArm {
            vals: std::mem::take(&mut pending_vals),
            is_default: std::mem::replace(&mut pending_default, false),
            body: c.body.items.clone(),
            span: c.span.clone(),
        });
    }
    if arms.is_empty() {
        // 整个 switch 只有空体标签 ⇒ 什不发生 (default 不存在时就是无操作)。
        return Some(Stmt::Block {
            b: Block {
                items: Vec::new(),
                span: cases[0].span.clone(),
            },
            span: cases[0].span.clone(),
        });
    }
    // 2. fallthrough / switch-bound continue 判定。
    for (i, arm) in arms.iter().enumerate() {
        if has_switch_bound_continue(&arm.body) {
            return None;
        }
        let is_last_chain_arm = i + 1 == arms.len();
        if !is_last_chain_arm && !arm_ends_with_exit(&arm.body) {
            return None;
        }
        // 没有 default 时，最后一个分支“落空”后还会继续 switch 后面的代码 —— 与
        // if-chain 末尾无 else 同构，无需额外判定；但有 default 时 default 必须是
        // 链的最后一环，否则它前面的分支「落空」会跑到错误的目标。
        if arm.is_default && !is_last_chain_arm {
            return None;
        }
    }
    let need_guard = arms.iter().any(|a| has_switch_bound_break(&a.body));
    // 3'. 有副作用的 selector 必须先求值一次。下面这条链是把条件表达式**逐臂 clone**
    //     出去的（`sel.clone()` 那两处），于是 `switch (i++)` 会按「臂位 + 1」次自增，
    //     并且每个臂比较的是不同的值 ⇒ 选错臂。实测 `tests/fixtures/opt/
    //     switch_selector_effects.c` 在 -O2 得 `pick=-1 i=5`（gcc 是 `pick=300 i=3`），
    //     而 -O0 走 AST 的 `Stmt::Switch` 臂只求值一次所以是对的 —— 静默错值只在
    //     开了降级的档位上露，而且值落在链首时连 -O2 都看不出来（短路替后面的臂
    //     省掉了重复求值），所以夹具里特意放了一条例在末环的 `sw_lastarm`。
    //     这里的处置：把 selector 存进一个临时局部，链里只 clone 那个名字（纯 lvalue，
    //     clone 多少次都无害）。名字按源码位置取 ⇒ 同一 TU 内唯一，且不引入全局
    //     计数器（产物字节必须可复现，`reproducible_output.sh` 在卡这件事）。
    //     **无副作用的 selector 保持原形态**，因而绝大多数 switch 零产物漂移。
    //     残留：`switch (volatile 对象)` 仍会逐臂重读一次。含 volatile 的函数本来就被
    //     `opt::func_refs_volatile` 整函数挡在 SSA 外，这条不在本判据的射程内。
    let (sel, sel_decl): (Expr, Option<BlockItem>) =
        if crate::semantics::expr_has_side_effects(expr) || selector_clone_unsafe(expr) {
            let name = format!("__sw_sel_{}_{}_{}", span.line, span.col, span.len);
            let decl = BlockItem::Decl(Decl::Var(Box::new(crate::opt::plain_var_decl(
                expr_ty(expr),
                name.clone(),
                Some(expr.clone()),
                span,
            ))));
            (
                Expr::Ident {
                    name: Ident {
                        name: name.into(),
                        span: span.clone(),
                    },
                    span: span.clone(),
                    ty: expr_ty(expr),
                },
                Some(decl),
            )
        } else {
            (expr.clone(), None)
        };
    // 4. 从后往前拼 if-else 链。
    let mut current_else: Option<Box<Stmt>> = None;
    for arm in arms.iter().rev() {
        let body = Stmt::Block {
            b: Block {
                items: arm.body.clone(),
                span: arm.span.clone(),
            },
            span: arm.span.clone(),
        };
        current_else = Some(Box::new(if arm.is_default || arm.vals.is_empty() {
            body
        } else {
            let mut cond = Expr::Binop {
                op: BinOp::EqEq,
                l: Box::new(sel.clone()),
                r: Box::new(arm.vals[0].clone()),
                span: arm.span.clone(),
                ty: expr_ty(expr),
            };
            for v in &arm.vals[1..] {
                cond = Expr::Binop {
                    op: BinOp::Or,
                    l: Box::new(cond),
                    r: Box::new(Expr::Binop {
                        op: BinOp::EqEq,
                        l: Box::new(sel.clone()),
                        r: Box::new(v.clone()),
                        span: arm.span.clone(),
                        ty: expr_ty(expr),
                    }),
                    span: arm.span.clone(),
                    ty: Type::Int,
                };
            }
            Stmt::If {
                cond,
                then_: Box::new(body),
                else_: current_else.take(),
                span: arm.span.clone(),
            }
        }));
    }
    let chain = current_else.map(|s| *s)?;
    // 前驱段 (`switch(x){ foo: case 1: ... }` 中 foo 等) 必须原样保留在链之前,
    // 否则 if-chain 化后标签被吞掉 ⇒ goto 悬空 (E1102)。
    let body_stmt = if !need_guard {
        chain
    } else {
        // 4. `do { 链 } while (0)`: 把绑定到 switch 的 `break` 留在「跳出整个 switch」
        //    这个位置上。否则 `break` 在 if-chain 里会绑到外层循环 (上面根因 1)。
        let zero = Expr::Int {
            v: 0,
            span: cases[0].span.clone(),
            ty: Type::Int,
        };
        Stmt::Do {
            body: Box::new(Stmt::Block {
                b: Block {
                    items: vec![BlockItem::Stmt(chain)],
                    span: cases[0].span.clone(),
                },
                span: cases[0].span.clone(),
            }),
            cond: zero,
            span: cases[0].span.clone(),
        }
    };
    // 5. selector 临时量必须排在链之前：C 里控制表达式先于任何臂体求值一次。
    //    有 prelude（`switch(x){ foo: case 1: … }`）时也仍在 prelude 之前：那些标签
    //    本来就是「跳过控制表达式直接进臂体」的目标，把临时量放在它们后面会留
    //    下一个未初始化值，放在前面顶多少走一次初始化（与今天的重复求值相比仍是对的）。
    let body_stmt = match sel_decl {
        Some(d) => Stmt::Block {
            b: Block {
                items: vec![d, BlockItem::Stmt(body_stmt)],
                span: span.clone(),
            },
            span: span.clone(),
        },
        None => body_stmt,
    };
    // prelude 已在函数开头拒掉（见上面那条），这里不可能遇到。
    let _ = prelude;
    Some(body_stmt)
}

/// 稠密 switch 能否留在 AST 里走 SSA 管线（而不是先摊成 if 链）。
///
/// 与 `switch_jt_plan`（跳表密度/类型/规模判据）和 `build.rs::lower_switch`
/// 的语义边界同源：
///   * prelude / 区间 case / 绑定 continue / 重复 case 值 ⇒ 不保留；
///   * 非末尾的非空臂体必须显式离开 switch（否则 `lower_switch` 会把真
///     fallthrough 当成落出 switch，静默错语义）；
///   * 所有 case 值必须常量可求值。
fn switch_ssa_dense_kept(expr: &Expr, cases: &[Case], prelude: &[BlockItem]) -> bool {
    if switch_jt_plan(expr, cases, prelude).is_none() {
        return false;
    }
    if cases
        .iter()
        .any(|c| c.range_end.is_some() || has_switch_bound_continue(&c.body.items))
    {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    for c in cases {
        if let Some(v) = &c.val {
            let Ok(k) = crate::const_eval::eval(v) else {
                return false;
            };
            if !seen.insert(k) {
                return false;
            }
        }
    }
    let Some(last_nonempty) = cases.iter().rposition(|c| !c.body.items.is_empty()) else {
        return true;
    };
    for (i, c) in cases.iter().enumerate() {
        if i < last_nonempty && !c.body.items.is_empty() && !arm_ends_with_exit(&c.body.items) {
            return false;
        }
    }
    true
}

/// 分支体是否 自带「离开 switch」的语义 (fallthrough 判定)。
fn arm_ends_with_exit(items: &[BlockItem]) -> bool {
    let Some(last) = items.last() else {
        return false;
    };
    matches!(
        last,
        BlockItem::Stmt(
            Stmt::Break { .. }
                | Stmt::Return { .. }
                | Stmt::Goto { .. }
                | Stmt::GotoIndirect { .. }
                | Stmt::AsmGoto { .. }
        )
    )
}

/// 体内是否存在「绑定到本 switch」的 `break` (更内层的循环/switch 会屏蔽它)。
fn has_switch_bound_break(items: &[BlockItem]) -> bool {
    items.iter().any(|it| match it {
        BlockItem::Stmt(Stmt::Break { .. }) => true,
        BlockItem::Stmt(s) => bound_flow(s, false),
        BlockItem::Decl(_) => false,
        _ => true,
    })
}

fn has_switch_bound_continue(items: &[BlockItem]) -> bool {
    items.iter().any(|it| match it {
        BlockItem::Stmt(s) => bound_flow(s, true),
        _ => false,
    })
}

/// `want_continue` = 找 `continue` (屏蔽层同样不计算在内); 否则找 `break`。
///
/// 更内层的 `for`/`while`/`do` 体会自已的 `break`/`continue`，`switch` 体会自已
/// `break` (但 `continue` 仍穿透它绑定到更外层循环)，所以屏蔽位必须分开。
fn bound_flow(s: &Stmt, want_continue: bool) -> bool {
    let stmt = |st: &Stmt| bound_flow(st, want_continue);
    match s {
        Stmt::Break { .. } => !want_continue,
        Stmt::Continue { .. } => want_continue,
        Stmt::Block { b, .. } => b.items.iter().any(|i| match i {
            BlockItem::Stmt(st) => stmt(st),
            _ => false,
        }),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_has_loop_control(cond, want_continue)
                || stmt(then_)
                || else_.as_ref().is_some_and(|e| stmt(e))
        },
        Stmt::For { init, .. } => {
            // 内层循环屏蔽 break; continue 在 for-init (声明) 里不可能出现。
            if want_continue {
                init.as_ref().is_some_and(|i| stmt(i))
            } else {
                false
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => {
            if want_continue {
                false
            } else {
                bound_flow(body, false)
            }
        },
        Stmt::Switch { cases, expr, .. } => {
            expr_has_loop_control(expr, want_continue)
                || cases.iter().any(|c| {
                    c.body.items.iter().any(|i| match i {
                        BlockItem::Stmt(st) => bound_flow(st, want_continue),
                        _ => false,
                    })
                })
        },
        _ => false,
    }
}

/// 表达式里的 `break`/`continue` 只能来自语句表达式 `({...})` —— 保守报「有」。
fn expr_has_loop_control(e: &Expr, _want_continue: bool) -> bool {
    matches!(e, Expr::StmtExpr { .. })
}

/// 判断 switch 的 case 值是否密集 (适合跳转表优化).
/// 密集条件: max - min < 4 * count
fn is_dense_switch(cases: &[Case]) -> bool {
    let mut vals: Vec<i128> = Vec::new();
    for c in cases {
        if let Some(Expr::Int { v, .. }) = &c.val {
            vals.push(*v);
        }
    }
    if vals.len() < 2 {
        return false;
    }
    let min_val = *vals.iter().min().unwrap();
    let max_val = *vals.iter().max().unwrap();
    (max_val - min_val) < 4 * vals.len() as i128
}

/// 获取表达式的类型 (简化版).
fn expr_ty(e: &Expr) -> Type {
    match e {
        Expr::Int { ty, .. } => ty.clone(),
        Expr::Float { ty, .. } => ty.clone(),
        Expr::String { ty, .. } => ty.clone(),
        Expr::Char { ty, .. } => ty.clone(),
        Expr::Ident { ty, .. } => ty.clone(),
        Expr::Binop { ty, .. } => ty.clone(),
        Expr::Unary { ty, .. } => ty.clone(),
        Expr::Call { ty, .. } => ty.clone(),
        Expr::Assign { ty, .. } => ty.clone(),
        Expr::Cond { ty, .. } => ty.clone(),
        Expr::Cast { ty, .. } => ty.clone(),
        Expr::SizeofTy { ty, .. } => ty.clone(),
        Expr::SizeofExpr { .. } => Type::ULong,
        Expr::Index { ty, .. } => ty.clone(),
        Expr::Member { ty, .. } => ty.clone(),
        Expr::AddrOf { ty, .. } => ty.clone(),
        Expr::Deref { ty, .. } => ty.clone(),
        Expr::CompoundLit { ty, .. } => ty.clone(),
        Expr::InitList { ty, .. } => ty.clone(),
        Expr::StmtExpr { ty, .. } => ty.clone(),
        Expr::Comma { ty, .. } => ty.clone(),
        Expr::ComplexLit { ty, .. } | Expr::ComplexIntLit { ty, .. } => ty.clone(),
        Expr::Real { ty, .. } => ty.clone(),
        Expr::Imag { ty, .. } => ty.clone(),
        Expr::VaArg { ty, .. } => ty.clone(),
        Expr::Offsetof { data, .. } => data.result_ty.clone(),
        Expr::AlignofTy { .. } => Type::ULong,
        Expr::AlignofExpr { .. } => Type::ULong,
        Expr::PostInc { ty, .. }
        | Expr::PostDec { ty, .. }
        | Expr::PreInc { ty, .. }
        | Expr::PreDec { ty, .. } => ty.clone(),
        Expr::AsmExpr { ty, .. } => ty.clone(),
        Expr::LabelAddr { ty, .. } => ty.clone(),
        _ => Type::Int,
    }
}

// 稠密 switch → 跳表分派
//
// 两条入口：
//   * 非结构化函数（goto/label/computed-goto）在 build 前就降级：它们不重建，
//     AST 改写成什么样就发什么样 ⇒ `&&label` + 静态局部表 + `goto *` 就是 Lua
//     解释器每天在走的那一条通路；
//   * 结构化函数的稠密 switch 走 `SwitchTable` 进 SSA，重建后再由
//     `opt` 的 `lower_switch_tables` 模块 pass 统一降级；严格构建退避回原 AST
//     或被其它门跳过时留下的 `Stmt::Switch` 也由同一 pass 收口，避免任何路径
//     退回 O(臂数) 比较链。
// MIPS 那个 `lower_switch_with_jump_table` 是 `_cases` 未用的 TODO 空壳（且
// `shared/control_flow.rs` 全仓零个 `impl ControlFlowBackend`），不能「接回」。
//
// 开关 `DCC_SWITCHTABLE`：**默认开**。这个默认值只由实测决定：
// 链/表两臂交替跑 15 轮（`scripts/opt/ab_pair.sh`，被测是 sqlite3.c 的 20 万行负载），
// median(r) = 0.7245、95%CI = [0.713, 0.755]、15/15 轮同向，同二进制 dup 臂
// 与表臂只差 0.3% ⇒ 这是 -27.5% 的真实收益，不是布局运气（实测：纯布局
// 就能让 SQLite 动 10%，所以必须配对实测）。要关掉只写 `DCC_SWITCHTABLE=0`：
// 链那一臂保留作为回退定位的把手，不是默认产物。

fn jumptable_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| match std::env::var("DCC_SWITCHTABLE") {
        Ok(v) => {
            let t = v.trim().to_string();
            t.is_empty() || t != "0"
        },
        Err(_) => true,
    })
}

/// 一个能忠实换成跳表的 switch 的解算结果。
struct JtPlan {
    /// 表以 `值 - min` 为下标，所以只需要 `count` 个槽。
    min: i128,
    count: usize,
    /// 每个槽跳去的子句下标；`usize::MAX` = 该槽是洞，去 default（无 default 则去出口）。
    slots: Vec<usize>,
    has_default: bool,
}

/// 能不能上表。判据一条一条给，因为每一条后面都要被反面夹具钉住：
/// 区间 case、非整型 selector、带 prelude（`switch(x){ foo: case 1: }` 的 `foo:`）的
/// 一律不上 —— prelude 那些标签的语义是「跳过控制表达式直接进臂体」，表分派绕过它。
fn switch_jt_plan(expr: &Expr, cases: &[Case], prelude: &[BlockItem]) -> Option<JtPlan> {
    if !prelude.is_empty() {
        return None;
    }
    match expr.ty() {
        Type::Char
        | Type::SChar
        | Type::UChar
        | Type::Bool
        | Type::Short
        | Type::UShort
        | Type::Int
        | Type::UInt
        | Type::Long
        | Type::ULong
        | Type::LongLong
        | Type::ULongLong => {},
        // Enum 的底层型另判；__int128 / 指针 / 聚合都不能做表下标。
        Type::Enum(_, _, Some(inner)) => match inner.base {
            Type::Int | Type::UInt | Type::Long | Type::ULong => {},
            _ => return None,
        },
        _ => return None,
    }
    let mut named = 0usize;
    let mut has_default = false;
    let mut min = i128::MAX;
    let mut max = i128::MIN;
    let mut vals: Vec<(i128, usize)> = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        match &c.val {
            None => has_default = true,
            Some(v) => {
                if c.range_end.is_some() {
                    return None;
                }
                let k = crate::const_eval::eval(v).ok()? as i128;
                named += 1;
                vals.push((k, i));
                if k < min {
                    min = k;
                }
                if k > max {
                    max = k;
                }
            },
        }
    }
    if named < 8 {
        return None;
    }
    let span = max - min + 1;
    if span > 4096 {
        return None;
    }
    // 密度阈值沿用 `is_dense_switch` 那个式子（以前是个从未被调用的死函数），
    // 现在它在真正会用到的位置上生效：洞比具名臂多到 3 倍就不上表，否则表把
    // 比较链「换成更多的 cache 行」而不是减少扫描。
    if (span as usize) > 4 * (named + 1) {
        return None;
    }
    let count = span as usize;
    let mut slots = vec![usize::MAX; count];
    for (k, i) in &vals {
        slots[(*k - min) as usize] = *i;
    }
    Some(JtPlan {
        min,
        count,
        slots,
        has_default,
    })
}

/// 把单个 `Stmt::Switch` 改写成「静态局部表 + 界检 + goto *表[下标]」。
/// 返回 `None` = 不上表，保持原来的 `Stmt::Switch`（发链）。
/// `hoisted_table`：表声明递出去，由调用方拼到函数体顶层（原因见下面写入处的注释）。
/// `seq`：本函数内的改写序号。**名字不能按源码位置取**：sqlite3.c 里 111 个不同
/// switch 共享同一个 `Span`（实测 `__swt_78929_3` 在 `sqlite3Select` 一个函数里
/// 就被 hoist 了 8 次），而标签名只到函数为止隔离（发射器加 `.Ll_<func>_`），
/// 所以同函数内同名 ⇒ `self.labels` 后写覆盖前写 ⇒ 表项跳到错的臂体
/// （实测链到 sqlite3 里一跑就是 SIGSEGV，倒在 `finalizeAggFunctions`）。序号由
/// 本函数单线程递经一遍定序的 `Vec` 走完 ⇒ 可复现（`reproducible_output.sh` 卡）。
fn lower_switch_to_jumptable(
    s: &Stmt,
    hoisted_table: &mut Option<BlockItem>,
    seq: &mut u32,
) -> Option<Stmt> {
    let Stmt::Switch {
        expr,
        cases,
        prelude,
        span,
    } = s
    else {
        return None;
    };
    let plan = switch_jt_plan(expr, cases, prelude)?;
    let sp = span.clone();
    let uid = format!("n{seq}");
    *seq += 1;
    let tbl = format!("__swt_{}", uid);
    let selv = format!("__swv_{}", uid);
    let idxv = format!("__swi_{}", uid);
    let endlab = format!("__swe_{}", uid);
    let deflab = format!("__swd_{}", uid);
    let clab = |i: usize| format!("__swc_{}_{}", uid, i);
    let id = |name: &str, ty: Type| Expr::Ident {
        name: Ident {
            name: name.to_string().into(),
            span: sp.clone(),
        },
        span: sp.clone(),
        ty,
    };
    let labid = |name: &str| Ident {
        name: name.to_string().into(),
        span: sp.clone(),
    };

    // 1) 表：`static const void *const tbl[count] = { &&L, &&L, ... }`。
    //    走的是 Lua `disptab` 那条已跑通的静态局部通道（编译期进 data，
    //    槽里是 `.text` 标号地址；不是运行时逐元素初始化）。
    let void_ptr = Type::Ptr(TyBox::new(QualType::new(Type::Void)));
    let elem = QualType::new(void_ptr.clone());
    let tbl_ty = Type::Array(TyBox::new(elem), ArraySize::Const(plan.count));
    let inits: Vec<InitItem> = plan
        .slots
        .iter()
        .map(|&si| {
            let target = if si == usize::MAX {
                if plan.has_default {
                    deflab.clone()
                } else {
                    endlab.clone()
                }
            } else {
                clab(si)
            };
            InitItem::Expr(Expr::LabelAddr {
                label: labid(&target),
                span: sp.clone(),
                ty: void_ptr.clone(),
            })
        })
        .collect();
    let mut tbl_decl = crate::opt::plain_var_decl(tbl_ty.clone(), tbl.clone(), None, &sp);
    tbl_decl.is_static = true;
    tbl_decl.init = Some(Expr::InitList {
        inits,
        span: sp.clone(),
        ty: tbl_ty.clone(),
    });

    // 2) selector 只求值一次（类型用它自己的）。
    //    但简单局部标识符本身是纯读、无副作用：别再造一个 `__swv` 临时量
    //    （它拿不到寄存器家，每次分派都多一对栈槽写读）。重建后的状态机
    //    selector 正好就是这种形状。
    let simple_sel =
        matches!(expr, Expr::Ident { .. }) && !crate::ast::type_has_volatile(&expr.ty());
    let mut decls: Vec<BlockItem> = Vec::new();
    let sel_use = if simple_sel {
        expr.clone()
    } else {
        decls.push(BlockItem::Decl(Decl::Var(Box::new(crate::opt::plain_var_decl(
            expr.ty(),
            selv.clone(),
            Some(expr.clone()),
            &sp,
        )))));
        id(&selv, expr.ty())
    };

    // 3) 下标的初值：`(unsigned long)selector - (unsigned long)min`。先减再界检，那么
    //    负数与越界同成一个无符号「往回绕」的大值，一条 `ja`/`jbe` 就能一起挡掉。
    //    min==0（VdbeExec 就是这种）时整个减法不发：否则每步多一条 `sub rax,0`。
    //    selector 是简单局部且 min==0 时下标也不必落临时槽：界检与跳转直接读
    //    同一个局部（两次纯读，省掉每步一对栈槽写读）。
    let sel_u = Expr::Cast {
        ty: Type::ULong,
        e: Box::new(sel_use),
        span: sp.clone(),
    };
    let idx_init = if plan.min == 0 {
        sel_u
    } else {
        let min_cast = Expr::Cast {
            ty: Type::ULong,
            e: Box::new(Expr::Int {
                v: plan.min,
                span: sp.clone(),
                ty: Type::Long,
            }),
            span: sp.clone(),
        };
        Expr::Binop {
            op: BinOp::Sub,
            l: Box::new(sel_u),
            r: Box::new(min_cast),
            span: sp.clone(),
            ty: Type::ULong,
        }
    };
    let direct_idx = simple_sel && plan.min == 0;
    let idx_use = if direct_idx {
        idx_init
    } else {
        decls.push(BlockItem::Decl(Decl::Var(Box::new(crate::opt::plain_var_decl(
            Type::ULong,
            idxv.clone(),
            Some(idx_init),
            &sp,
        )))));
        id(&idxv, Type::ULong)
    };

    // 4) 界检：`if (idx > count-1) goto <default 或 出口>;`
    let bound = Expr::Binop {
        op: BinOp::Gt,
        l: Box::new(idx_use.clone()),
        r: Box::new(Expr::Int {
            v: (plan.count - 1) as i128,
            span: sp.clone(),
            ty: Type::ULong,
        }),
        span: sp.clone(),
        ty: Type::Int,
    };
    let out_target = if plan.has_default {
        deflab.clone()
    } else {
        endlab.clone()
    };
    let check = Stmt::If {
        cond: bound,
        then_: Box::new(Stmt::Goto {
            target: labid(&out_target),
            span: sp.clone(),
        }),
        else_: None,
        span: sp.clone(),
    };

    // 5) 分派：`goto *tbl[idx];`（与 Lua 的 `vmdispatch` 同形）。
    let dispatch = Stmt::GotoIndirect {
        expr: Box::new(Expr::Index {
            arr: Box::new(id(&tbl, tbl_ty.clone())),
            idx: Box::new(idx_use),
            span: sp.clone(),
            ty: void_ptr.clone(),
        }),
        span: sp.clone(),
    };

    // 6) 臂体：按**源码物理序**紧跟标签发射（与发射器那条链同一条纪律：物理相邻
    //    == C 的 fall-through；把 default 排到末尾会让上一个臂误落入它）。
    let mut items: Vec<BlockItem> = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let name = match &c.val {
            Some(_) => clab(i),
            None => deflab.clone(),
        };
        // switch 绑定的 `break` 改写为 `goto end`，这样不必再套 `do { } while (0)`
        // —— 那层伪循环会把 case 体内绑定到外层循环的 `continue` 误绑到 do-while
        // 上（`for (...) { switch (s) { case 1: continue; } }`）。改写只碰本 switch
        // 的 break，嵌套循环/switch 里的 break 由 helper 屏蔽。
        let mut body_items = c.body.items.clone();
        rewrite_swf_breaks(&mut body_items, &endlab);
        items.push(BlockItem::Stmt(Stmt::Label {
            name: labid(&name),
            stmt: Box::new(Stmt::Block {
                b: Block {
                    items: body_items,
                    span: c.span.clone(),
                },
                span: c.span.clone(),
            }),
            span: c.span.clone(),
        }));
    }
    items.push(BlockItem::Stmt(Stmt::Label {
        name: labid(&endlab),
        stmt: Box::new(Stmt::Block {
            b: Block {
                items: Vec::new(),
                span: sp.clone(),
            },
            span: sp.clone(),
        }),
        span: sp.clone(),
    }));

    // 表与必要的临时量必须在臂体之前；case 内的 break 已在上面改写为 goto end。
    let mut head = decls;
    head.push(BlockItem::Stmt(check));
    head.push(BlockItem::Stmt(dispatch));
    // 表必须递到**函数体顶层**，不能留在原块里：静态局部的 data blob 由语义阶段填的
    // `static_local_map` 预先登记（`pre_register_static_locals`），而本函数是优化阶段
    // 才造出这个声明的——嵌在循环体里时它拿不到登记，发射出来就是一句
    // `lea r11,[rip+0x0]` 且位移永不回填（实测 VdbeExec 上直接 SIGSEGV）。
    // 函数体顶层是 Lua `disptab` 每天在用的位置，那条通路是通的。
    *hoisted_table = Some(BlockItem::Decl(Decl::Var(Box::new(tbl_decl))));
    head.append(&mut items);
    Some(Stmt::Block {
        b: Block {
            items: head,
            span: sp.clone(),
        },
        span: sp.clone(),
    })
}

/// 入口：非结构化函数在 build 前调用；结构化函数在 SSA 往返之后的模块 pass
/// (`lower_switch_tables`) 调用，处理重建/退避/跳门路径留下的 `Stmt::Switch`。
pub fn lower_switches_to_jumptable_in_func(f: &mut FuncDecl) -> bool {
    if !jumptable_enabled() {
        return false;
    }
    let Some(body) = f.body.as_mut() else {
        return false;
    };
    let mut hoisted: Vec<BlockItem> = Vec::new();
    let mut seq: u32 = 0;
    let changed = lower_jt_in_block(body, &mut hoisted, &mut seq);
    // 诊断窗口：表名、数量与函数名一起打。上面那些「同一函数出现两张同名表」的现象
    // 只能靠这个看，靠读代码推不出来（推了两次都推错）。
    if std::env::var("DCC_SWITCHTABLE_DUMP").is_ok() && !hoisted.is_empty() {
        for h in &hoisted {
            if let BlockItem::Decl(Decl::Var(v)) = h {
                eprintln!("dcc: switch 跳表 hoist：func={} table={}", f.name.name, v.name.name);
            }
        }
    }
    // 表声明全部拼到函数体最前（静态局部在顶层才能拿到 `pre_register_static_locals`
    // 登记）。多个 switch 时各自一张表，位置相邻即可。
    if !hoisted.is_empty() {
        body.items.splice(0..0, hoisted);
    }
    changed
}

fn lower_jt_in_block(block: &mut Block, hoisted: &mut Vec<BlockItem>, seq: &mut u32) -> bool {
    let mut changed = false;
    for i in 0..block.items.len() {
        if let BlockItem::Stmt(Stmt::Switch { .. }) = &block.items[i] {
            // clone 而不是 take：不上表时原样留着，不能把语句挖空。一个 switch
            // 节点的体积相比整个函数体可以忽略，不值得为此引入占位变体。
            let BlockItem::Stmt(s) = block.items[i].clone() else {
                unreachable!()
            };
            let mut tbl: Option<BlockItem> = None;
            if let Some(repl) = lower_switch_to_jumptable(&s, &mut tbl, seq) {
                block.items[i] = BlockItem::Stmt(repl);
                if let Some(t) = tbl {
                    hoisted.push(t);
                }
                changed = true;
            }
        }
    }
    for item in &mut block.items {
        match item {
            BlockItem::Stmt(s) => lower_jt_in_stmt(s, hoisted, seq),
            BlockItem::Decl(Decl::Func(f)) => {
                if let Some(b) = f.body.as_mut() {
                    lower_jt_in_block(b, hoisted, seq);
                }
            },
            _ => {},
        }
    }
    changed
}

fn lower_jt_in_stmt(s: &mut Stmt, hoisted: &mut Vec<BlockItem>, seq: &mut u32) {
    match s {
        Stmt::Block { b, .. } => {
            lower_jt_in_block(b, hoisted, seq);
        },
        Stmt::If { then_, else_, .. } => {
            lower_jt_in_stmt(then_, hoisted, seq);
            if let Some(e) = else_ {
                lower_jt_in_stmt(e, hoisted, seq);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
            lower_jt_in_stmt(body, hoisted, seq);
        },
        Stmt::Label { stmt, .. } => lower_jt_in_stmt(stmt, hoisted, seq),
        Stmt::Switch { cases, .. } => {
            for c in cases.iter_mut() {
                lower_jt_in_block(&mut c.body, hoisted, seq);
            }
        },
        _ => {},
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;

    fn parse_func(src: &str, name: &str) -> FuncDecl {
        let (prog, diags) = crate::parser::parse(src.as_bytes(), "t.c");
        let errs: Vec<&str> = diags
            .iter()
            .filter(|d| matches!(d.sev, crate::diagnostics::Severity::Error))
            .map(|d| d.msg.as_str())
            .collect();
        assert!(errs.is_empty(), "夹具不该有解析错误: {errs:?}");
        prog.decls
            .iter()
            .find_map(|d| match d {
                Decl::Func(f) if f.name.name == name => Some((**f).clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("源里没有函数 {name}"))
    }

    /// 语句预算的两侧：恰好在上界内不拒，超一条就拒（判据是 `>`，不是 `>=`）。
    /// 阈值本身见 `MAX_SSA_STATEMENTS` 上方的实测分布：这条用例钉的是**机制**，
    /// 不是具体数字 —— 数字若因语料变化调整，这里跟着改常量即可。
    #[test]
    fn statement_budget_rejects_only_above_the_limit() {
        let build = |n: usize| {
            let mut src = String::from("long f(long x){long a=0;");
            for _ in 0..n {
                src.push_str("a+=x;");
            }
            src.push('}');
            src
        };
        // `long a=0;` 是 Decl 不算语句；n 条 `a+=x;` 正好 n 条语句。
        let at_limit = parse_func(&build(MAX_SSA_STATEMENTS), "f");
        assert_eq!(ssa_shape(at_limit.body.as_ref().unwrap()).statements, MAX_SSA_STATEMENTS);
        assert_eq!(ssa_admission_reject(&at_limit), None, "恰好在上界内不得拒收");

        let over = parse_func(&build(MAX_SSA_STATEMENTS + 1), "f");
        assert_eq!(
            ssa_admission_reject(&over),
            Some("函数体语句上界超过 SSA 准入预算"),
            "超一条就必须拒收，且拒因可读"
        );
    }

    /// switch 臂预算：臂数直接决定 if-chain 的嵌套深度。`shape` 里 `default` 也计作一臂
    /// （`cases` 含 default），所以「上界」形状是 `MAX_IFCHAIN_ARMS - 1` 个显式 case +
    /// default。臂数各 +1 进 `statements`，上界处远未触发语句预算，能单独测到这条判据。
    #[test]
    fn switch_arm_budget_rejects_only_above_the_limit() {
        // 参数是**显式 case** 数；`default` 另算一臂。
        let build = |explicit: usize| {
            let mut src = String::from("long f(long x){long a=0;switch(x){");
            for i in 0..explicit {
                src.push_str(&format!("case {i}: a+={i};break;"));
            }
            src.push_str("default:break;}}");
            src
        };
        let at_limit = parse_func(&build(MAX_IFCHAIN_ARMS - 1), "f");
        assert_eq!(
            ssa_shape(at_limit.body.as_ref().unwrap()).max_switch_arms,
            MAX_IFCHAIN_ARMS,
            "上界形状应恰好是 MAX_IFCHAIN_ARMS 臂（含 default）"
        );
        assert_eq!(ssa_admission_reject(&at_limit), None, "恰好在上界内不得拒收");

        let over = parse_func(&build(MAX_IFCHAIN_ARMS), "f");
        assert_eq!(
            ssa_admission_reject(&over),
            Some("switch 臂数超过 SSA 准入预算"),
            "超一臂就必须拒收"
        );
    }
}
