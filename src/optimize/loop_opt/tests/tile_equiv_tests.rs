use super::*;
use std::collections::HashMap;

/// 一个只覆盖「分块前后会出现的形态」的小解释器: 把每次写入 `acc` 时
/// 归纳变量 (i, j) 的取值记录下来, 得到该循环结构的**迭代序列**。
/// 未知形态一律 panic —— 宁可测试炸掉, 也不要在覆盖不到的形态上给出「等价」的假结论。
fn eval_expr(e: &Expr, env: &HashMap<String, i128>) -> i128 {
    match e {
        Expr::Int { v, .. } => *v,
        Expr::Char { v, .. } => *v,
        Expr::Ident { name, .. } => *env
            .get(name.name.as_str())
            .unwrap_or_else(|| panic!("解释器: 读了未赋值的名字 {}", name.name)),
        Expr::Binop { op, l, r, .. } => {
            let a = eval_expr(l, env);
            let b = eval_expr(r, env);
            match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Lt => (a < b) as i128,
                BinOp::Gt => (a > b) as i128,
                BinOp::EqEq => (a == b) as i128,
                BinOp::And => (a != 0 && b != 0) as i128,
                BinOp::Or => (a != 0 || b != 0) as i128,
                o => panic!("解释器: 未覆盖的二元运算 {:?}", o),
            }
        },
        Expr::Unary {
            op: crate::ast::UnOp::Neg,
            e: inner,
            ..
        } => -eval_expr(inner, env),
        Expr::Cast { e: inner, .. } => eval_expr(inner, env),
        other => panic!("解释器: 未覆盖的表达式形态 {:?}", other),
    }
}

fn run_stmt(s: &Stmt, env: &mut HashMap<String, i128>, trace: &mut Vec<(i128, i128)>) {
    match s {
        Stmt::Block { b, .. } => run_block(b, env, trace),
        Stmt::Expr { e, .. } => run_expr_stmt(e, env, trace),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            if eval_expr(cond, env) != 0 {
                run_stmt(then_, env, trace);
            } else if let Some(el) = else_ {
                run_stmt(el, env, trace);
            }
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                run_stmt(i, env, trace);
            }
            loop {
                if let Some(c) = cond {
                    if eval_expr(c, env) == 0 {
                        break;
                    }
                }
                run_stmt(body, env, trace);
                if let Some(st) = step {
                    run_expr_stmt(st, env, trace);
                }
            }
        },
        // `return` 在分块前后都只会出现一次且不影响体内的归纳变量序列,
        // 这里取它的值但不记录 (函数级行为由执行级夹具守)。
        Stmt::Return { .. } => {},
        other => panic!("解释器: 未覆盖的语句形态 {:?}", other),
    }
}

fn run_block(b: &Block, env: &mut HashMap<String, i128>, trace: &mut Vec<(i128, i128)>) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                let val = v
                    .init
                    .as_ref()
                    .map(|i| eval_expr(i, env))
                    .unwrap_or_else(|| env.get(v.name.name.as_str()).copied().unwrap_or(0));
                env.insert(v.name.name.to_string(), val);
            },
            BlockItem::Stmt(s) => run_stmt(s, env, trace),
            other => panic!("解释器: 未覆盖的块条目 {:?}", other),
        }
    }
}

fn run_expr_stmt(e: &Expr, env: &mut HashMap<String, i128>, trace: &mut Vec<(i128, i128)>) {
    match e {
        Expr::Assign { l, r, .. } => {
            let name = match l.as_ref() {
                Expr::Ident { name, .. } => name.name,
                other => panic!("解释器: 不支持的左值 {:?}", other),
            };
            let val = eval_expr(r, env);
            if name == "acc" {
                // 记录一次「体内写入」时两个归纳变量的取值 ⇒ 迭代序列。
                trace.push((env["i"], env["j"]));
            }
            env.insert(name.to_string(), val);
        },
        Expr::PostInc { e: inner, .. } | Expr::PreInc { e: inner, .. } => {
            let name = match inner.as_ref() {
                Expr::Ident { name, .. } => name.name,
                other => panic!("解释器: 不支持的自增操作数 {:?}", other),
            };
            let cur = env[name.as_str()];
            env.insert(name.to_string(), cur + 1);
        },
        other => panic!("解释器: 未覆盖的表达式语句 {:?}", other),
    }
}

fn trace_of(b: &Block) -> Vec<(i128, i128)> {
    let mut env = HashMap::new();
    let mut trace = Vec::new();
    run_block(b, &mut env, &mut trace);
    trace
}

fn nest_body() -> Block {
    let src = "int f(void){int acc=0;for(int i=0;i<6;i++)for(int j=0;j<5;j++)acc=acc+i*100+j;return acc;}\n";
    let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
    let (m, _w) = crate::ir::lower(prog).unwrap();
    m.source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) => f.body.clone(),
            _ => None,
        })
        .expect("函数体")
}

#[test]
fn tile_preserves_loop_free_branches() {
    let mut body = body_of_src("int f(int x){if(x) return 1; else if(!x) return 2; return 0;}");
    let before = format!("{body:?}");
    tile_block(&mut body, 4, &mut 0);
    assert_eq!(format!("{body:?}"), before);
}

/// 分块必须保持**逐个相同的迭代序列** (顺序、集合与重数都不可以变)。
/// 同时断言分块真的发生了 —— 否则「一致」是空判。
///
/// 这里为什么判「按序相等」而不是旧断言的「多重集相等」: 旧形态只保证同集合,
/// 而「同集合 + 不同顺序」在体内有可观察副作用时就是错值 (实测 -O3 的
/// `for(i<7)for(k<7)printf(...)` 与 gcc 集合相同、顺序不同) —— 那条断言恰恰
/// 把缺陷写成了「预期行为」。现在产物不重排, 所以能上更强的判据。
#[test]
fn tile_nest_preserves_iteration_space() {
    let before = nest_body();
    let seq_before = trace_of(&before);
    assert_eq!(seq_before.len(), 30, "6×5 两层嵌套应执行 30 次体内写入");

    let mut after = nest_body();
    let mut ctr = 0u32;
    tile_block(&mut after, 4, &mut ctr);
    assert_eq!(ctr, 1, "6×5 完美两层嵌套必须被分段 (否则本测试是空判)");
    let seq_after = trace_of(&after);
    assert_eq!(
        seq_before, seq_after,
        "分段不得重排迭代空间 (逐位对比的 (i,j) 序列必须完全一致)"
    );
    assert_eq!(seq_after.len(), seq_before.len(), "分段不得改变体内写入次数");
}

/// 分段必须**逐字保留循环体** (不做任何名字替换) —— 这是它不依赖名字分析、
/// 结构上排除捕获的依据。旧实现把体内 `i` 换成 `ii + j` 正是错值来源。
#[test]
fn tile_keeps_body_verbatim() {
    // 取原构造的内层 For 的体 (逐字对比的基准)。
    let orig = nest_body();
    let mut orig_inner: &Stmt = orig
        .items
        .iter()
        .find_map(|it| match it {
            BlockItem::Stmt(s @ Stmt::For { .. }) => Some(s),
            _ => None,
        })
        .expect("原形态应有一个外层 For");
    // 原形态: acc=0; for(i) for(j) BODY → 钻两层到 BODY
    while let Stmt::For { body, .. } = orig_inner {
        orig_inner = body.as_ref();
    }
    let orig_body_dump = format!("{:?}", orig_inner);

    let mut after = nest_body();
    let mut ctr = 0u32;
    tile_block(&mut after, 4, &mut ctr);
    assert_eq!(ctr, 1, "6×5 嵌套应被分段");
    // 钻到最内层: i → tj → j 三层 For 的体。
    let mut inner: Option<&Stmt> = None;
    for item in &after.items {
        if let BlockItem::Stmt(s @ Stmt::For { .. }) = item {
            inner = Some(s);
        }
    }
    let mut cur = inner.expect("分段后应仍有最外层 For");
    let mut depth = 0;
    while let Stmt::For { body, .. } = cur {
        depth += 1;
        cur = body.as_ref();
    }
    assert_eq!(depth, 3, "分段应产出 i/tj/j 三层 For, 实际 {depth} 层");
    let dumped = format!("{:?}", cur);
    assert_eq!(
        dumped, orig_body_dump,
        "最内层体必须与原体逐字相同 (分段不得改名字或 replacer 表达式)"
    );
    assert!(
        dumped.contains("\"i\"") && dumped.contains("\"j\""),
        "体应仍引用归纳变量 i / j: {}",
        dumped
    );
    assert!(
        !dumped.contains("__dcc_tile_i") && !dumped.contains("__dcc_tile_j"),
        "体内不得出现块索引 (出现即说明做了名字替换): {}",
        dumped
    );
}

/// 体内有**未被更内层循环屏蔽的 `break`** 时不得分段: 那个 `break` 原绑到内层
/// 循环并直接进下一轮外层, 分段后它只跳出子循环, 块计数器还要再往上推一段
/// ⇒ 静默多跑迭代 (`tile_refuses_unsafe_break_in_body`)。
#[test]
fn tile_refuses_unsafe_nests() {
    // 体内写 i (与分块后的子循环推进冲突)
    let body = body_of_src(
            "int f(void){int acc=0;for(int i=0;i<6;i++)for(int j=0;j<5;j++){i=i+1;acc=acc+i*j;}return acc;}\n",
        );
    let before = format!("{:?}", body);
    let mut ctr = 0u32;
    let mut body = body;
    tile_block(&mut body, 4, &mut ctr);
    assert_eq!(ctr, 0, "体内写归纳变量的嵌套不得分块");
    assert_eq!(format!("{:?}", body), before, "放弃分块时不得留下任何改动");
}

/// `break` 闸门 (与 [`unroll_stmt_is_safe`] 拦的是同一类静默改变控制流):
/// 分段把原本只有一层的 `for (j…)` 拆成「块计数器 `tj` + 子循环 `j`」两层,
/// 未被屏蔽的 `break` 原本跳出内层循环后**直接进下一轮外层**, 现在却还要把
/// `tj` 往上推剩下的块 ⇒ 多跑本不该跑的迭代。判决性实测 (本轮在 worktree 里把
/// 本闸门改写成 `if false && …` 后重编译): `for(i<6)for(j<5){if(j==2)break;acc++;}`
/// `acc` 在 gcc -O0 与 dcc -O0 都是 **12**, 而在 dcc -O3 得 **18**
/// (每轮外层多跑了一个 `tj=4` 块里的 1 次) —— 闸门接回后三档均为 12。
///
/// 同时必须证明这不是一刀切拒分: 被更内层循环接住的 `break` 仍然可以分段
/// (对照探针里 `g()` = 30 在四档与 gcc 一致)。
#[test]
fn tile_refuses_unshielded_break() {
    // (a) 体内未屏蔽的 `break` ⇒ 拒绝分块, 且不留痕迹
    let src_a = "int f(void){int acc=0;for(int i=0;i<6;i++)for(int j=0;j<5;j++){\
                     if(j==2)break;acc=acc+i*j;}return acc;}\n";
    let body = body_of_src(src_a);
    let before = format!("{:?}", body);
    let mut body = body;
    let mut ctr = 0u32;
    tile_block(&mut body, 4, &mut ctr);
    assert_eq!(ctr, 0, "体内有绑定到被分段那层循环的 `break` 时不得分段");
    assert_eq!(format!("{:?}", body), before, "放弃分块时不得留下任何改动");

    // (b) 同一个 `break` 但被更内层循环接住 ⇒ 屏蔽成立, 仍应分段
    let src_b = "int f(void){int acc=0;for(int i=0;i<6;i++)for(int j=0;j<5;j++){\
                     for(int t=0;t<2;t++)break;acc=acc+i*j;}return acc;}\n";
    let mut body = body_of_src(src_b);
    let mut ctr = 0u32;
    tile_block(&mut body, 4, &mut ctr);
    assert_eq!(ctr, 1, "被更内层循环屏蔽的 `break` 不构成拒绝理由 (否则闸门一刀切)");
}

/// 外置归纳变量不得展开：展开后必须补写 `i = trip`，而那条补写是 SSA 里的
/// 无读者存储，寄存器分配会把它分到 `return` 仍在读的活跃变量同一个家
/// （实测 `for (i=0;i<4;i++){...} return s+n;` 在 -O3 得 11 而不是 53）。
/// 原循环自己会 `i++`，保持不展开即可（execute/20050502-2.c 的 `x[i+i]`）。
#[test]
fn unroll_skips_extra_scope_induction() {
    let mut body = body_of_src("int f(char *x){int i;for(i=0;i<2;i++);x[i+i]=0;return 0;}\n");
    unroll_block(&mut body, 4);
    let dump = format!("{:?}", body);
    assert!(dump.contains("For {"), "外置归纳变量的循环不应展开: {dump}");
}

/// 归纳变量在 for 头里声明时照常展开（作用域随循环结束，无终值问题）。
#[test]
fn unroll_keeps_for_scoped_induction() {
    let mut body =
        body_of_src("int f(const int *p){int s=0;for(int i=0;i<4;i++)s+=p[i];return s;}\n");
    unroll_block(&mut body, 4);
    let dump = format!("{:?}", body);
    assert!(!dump.contains("For {"), "for 头内声明归纳变量的循环应展开: {dump}");
}

/// 体内写归纳变量时不得展开：`subst_induction` 会把左值也换成常量
/// （`i = 5` → `5 = 5`）。
#[test]
fn unroll_refuses_body_write_to_induction() {
    let src = "int f(void){int i,s=0;for(i=0;i<2;i++){s+=10;i=5;}return s;}\n";
    let mut body = body_of_src(src);
    let before = format!("{:?}", body);
    unroll_block(&mut body, 4);
    assert_eq!(format!("{:?}", body), before, "体内写归纳变量时不得展开");
}

/// 从源码取函数体 (与 [`nest_body`] 同一路线, 但参数化以便逐形态验证)。
fn body_of_src(src: &str) -> Block {
    let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
    let (m, _w) = crate::ir::lower(prog).unwrap();
    m.source()
        .decls
        .iter()
        .find_map(|d| match d {
            Decl::Func(f) => f.body.clone(),
            _ => None,
        })
        .expect("函数体")
}
