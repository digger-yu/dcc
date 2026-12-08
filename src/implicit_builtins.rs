// 隐式数学内建：把普通 libm 函数名调用改写成 `__builtin_*` 形式，
// 并在改写后做 pow 恒等化简。
//
// 为什么需要这一趟：GCC 前端对 C 标准库的数学名有内建识别 —— 即使没有
// `#include <math.h>`、只有 `extern double sqrt(double);`，`sqrt(0.0)` 也会在
// 编译期折成常量，`pow(x, 0.0)` 直接是 `1.0`（C99 F.10.4.4）。dcc 的常量求值
// 只认 `__builtin_` 前缀（`eval_math_builtin` 入口强制 strip_prefix），于是
// `torture/builtin-math-1.c` 这类 dg-do link 用例把 libm 调用和 link_error
// 一起留在产物里，链接直接失败。
//
// 改写范围刻意收窄 —— 只动「直接调用 + 名字在 libm 白名单 + TU 里没有同名
// 定义」：
//   * 有定义的函数名不改（用户实现优先，与 GCC 一致）；
//   * 全局变量、形参、局部变量名不改（同名对象可能是函数指针，AST 层分不清
//     直接调用与经变量的间接调用）；
//   * 非 callee 位置（取址、`sizeof` 操作数等）一律不动 —— 名字改写只发生在
//     `Call` 的 callee 上。
//
// 改写不改变产物的符号引用：非常量实参走到 codegen 后仍由
// `libm_builtins::libm_symbol` 转发到同名 libm 符号。

use std::collections::{HashMap, HashSet};

use crate::ast::{
    BinOp, Block, BlockItem, Decl, Designator, Expr, FloatConst, InitItem, Program, Stmt, Type,
    UnOp,
};

/// 把整个程序里的隐式数学调用改写为 `__builtin_*`，并做 pow 恒等化简。
/// `fast_math` 为真时额外做放宽数学代数重写（sqrt/cbrt/pow 规范化）。
pub fn rewrite(prog: &mut Program, fast_math: bool) {
    // 有定义的函数名与全局变量名：TU 里存在同名对象时不做内建改写。
    let mut globals = HashSet::new();
    for d in &prog.decls {
        match d {
            Decl::Func(f) => {
                // 弱定义**不**进保护集：与 GCC 一致 —— 弱符号在链接期可能被
                // libc 的强符号覆盖，所以 GCC 仍按内建处理 `floor(f)` 这类调用
                // （`execute/20030125-1.c` 的 `__attribute__((weak)) floor` 就是
                // 这个形状：定义体里 abort()，但判据要求编译器折掉/内联调用）。
                // 强定义仍然保护：TU 里真实的实现优先于内建。
                if f.body.is_some() && !f.is_weak {
                    globals.insert(f.name.name.to_string());
                }
            },
            Decl::Var(v) => {
                globals.insert(v.name.name.to_string());
            },
            _ => {},
        }
    }
    // 🔴 保护集只建一份，逐函数增删局部名。旧写法在每个函数体上
    // `globals.clone()` 一次，于是 N 个函数 = O(N²) 次 `String` 克隆：
    // 6000 个空函数从 96 ms 涨到 2.0 s、分配 37 M 次（见
    // docs/alloc-arena-interning-plan.md §8.11）。增删量是每函数自己的局部名，
    // 与 TU 规模无关。
    let mut prot = globals.clone();
    for d in &mut prog.decls {
        match d {
            Decl::Func(f) => {
                // 局部保护集按函数构造: 形参 + 体内声明。用 TU 全局集会过度
                // 保护（另一个函数里叫 sqrt 的参数会挡住本函数的改写）。
                let mut local = HashSet::new();
                for p in &f.params {
                    if let Some(n) = &p.name {
                        local.insert(n.name.to_string());
                    }
                }
                if let Some(body) = &mut f.body {
                    collect_block(body, &mut local);
                    let added: Vec<String> = local.difference(&prot).cloned().collect();
                    for n in &added {
                        prot.insert(n.clone());
                    }
                    rewrite_block(body, &prot, fast_math);
                    if fast_math {
                        fold_sqrt_comparison_identities(body, &f.params, &prot);
                        fold_log_exp_identities(body, &f.params, &prot);
                    }
                    for n in &added {
                        prot.remove(n);
                    }
                }
            },
            Decl::Var(v) => {
                if let Some(init) = &mut v.init {
                    rewrite_expr(init, &globals, fast_math);
                }
            },
            Decl::GlobalAsm {
                outputs, inputs, ..
            } => {
                for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                    rewrite_expr(e, &globals, fast_math);
                }
            },
            _ => {},
        }
    }
}

// ---------------------------------------------------------------------------
// 保护集收集（只关心块内声明与嵌套块）
// ---------------------------------------------------------------------------

fn collect_block(b: &Block, out: &mut HashSet<String>) {
    for it in &b.items {
        match it {
            BlockItem::Stmt(s) => collect_stmt(s, out),
            BlockItem::Decl(d) => collect_decl(d, out),
        }
    }
}

fn collect_decl(d: &Decl, out: &mut HashSet<String>) {
    match d {
        Decl::Var(v) => {
            out.insert(v.name.name.to_string());
            if let Some(init) = &v.init {
                collect_expr(init, out);
            }
        },
        Decl::Func(f) => {
            if let Some(b) = &f.body {
                collect_block(b, out);
            }
        },
        _ => {},
    }
}

fn collect_stmt(s: &Stmt, out: &mut HashSet<String>) {
    match s {
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                collect_expr(e, out);
            }
        },
        Stmt::Expr { e, .. } => collect_expr(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_expr(cond, out);
            collect_stmt(then_, out);
            if let Some(e) = else_ {
                collect_stmt(e, out);
            }
        },
        Stmt::While { cond, body, .. } => {
            collect_expr(cond, out);
            collect_stmt(body, out);
        },
        Stmt::Do { body, cond, .. } => {
            collect_stmt(body, out);
            collect_expr(cond, out);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_stmt(i, out);
            }
            if let Some(e) = cond {
                collect_expr(e, out);
            }
            if let Some(e) = step {
                collect_expr(e, out);
            }
            collect_stmt(body, out);
        },
        Stmt::Block { b, .. } => collect_block(b, out),
        Stmt::GotoIndirect { expr, .. } => collect_expr(expr, out),
        Stmt::Label { stmt, .. } => collect_stmt(stmt, out),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_expr(expr, out);
            for it in prelude {
                match it {
                    BlockItem::Stmt(s) => collect_stmt(s, out),
                    BlockItem::Decl(d) => collect_decl(d, out),
                }
            }
            for c in cases {
                if let Some(v) = &c.val {
                    collect_expr(v, out);
                }
                if let Some(v) = &c.range_end {
                    collect_expr(v, out);
                }
                collect_block(&c.body, out);
            }
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for e in outputs.iter().chain(inputs.iter()) {
                collect_expr(e, out);
            }
        },
        Stmt::Invoke { call, .. } => collect_stmt(call, out),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            collect_expr(object, out);
            collect_expr(selector, out);
        },
        Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Goto { .. }
        | Stmt::Fallthrough { .. } => {},
    }
}

/// 收集表达式里 `StmtExpr`/`CompoundLit` 内嵌块中的局部名。
fn collect_expr(e: &Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            collect_expr(l, out);
            collect_expr(r, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_expr(arr, out);
            collect_expr(idx, out);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_expr(cond, out);
            collect_expr(then_, out);
            collect_expr(else_, out);
        },
        Expr::Unary { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::VaArg { ap: e, .. } => collect_expr(e, out),
        Expr::Call { callee, args, .. } => {
            collect_expr(callee, out);
            for a in args {
                collect_expr(a, out);
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for e in outputs.iter().chain(inputs.iter()) {
                collect_expr(e, out);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    InitItem::Expr(x) => collect_expr(x, out),
                    InitItem::Designated { value, .. } => collect_expr(value, out),
                }
            }
        },
        Expr::StmtExpr { block, .. } => collect_block(block, out),
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &**data;
            for x in indices {
                collect_expr(x, out);
            }
        },
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::LabelAddr { .. }
        | Expr::VaArgPack { .. } => {},
    }
}

// ---------------------------------------------------------------------------
// 改写（后序：先把子表达式处理干净，再处理本节点）
// ---------------------------------------------------------------------------

fn rewrite_block(b: &mut Block, prot: &HashSet<String>, fast_math: bool) {
    for it in &mut b.items {
        match it {
            BlockItem::Stmt(s) => rewrite_stmt(s, prot, fast_math),
            BlockItem::Decl(d) => rewrite_decl(d, prot, fast_math),
        }
    }
}

fn rewrite_decl(d: &mut Decl, prot: &HashSet<String>, fast_math: bool) {
    match d {
        Decl::Var(v) => {
            if let Some(init) = &mut v.init {
                rewrite_expr(init, prot, fast_math);
            }
        },
        Decl::Func(f) => {
            if let Some(b) = &mut f.body {
                rewrite_block(b, prot, fast_math);
            }
        },
        Decl::GlobalAsm {
            outputs, inputs, ..
        } => {
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                rewrite_expr(e, prot, fast_math);
            }
        },
        _ => {},
    }
}

fn rewrite_stmt(s: &mut Stmt, prot: &HashSet<String>, fast_math: bool) {
    match s {
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                rewrite_expr(e, prot, fast_math);
            }
        },
        Stmt::Expr { e, .. } => rewrite_expr(e, prot, fast_math),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            rewrite_expr(cond, prot, fast_math);
            rewrite_stmt(then_, prot, fast_math);
            if let Some(e) = else_ {
                rewrite_stmt(e, prot, fast_math);
            }
        },
        Stmt::While { cond, body, .. } => {
            rewrite_expr(cond, prot, fast_math);
            rewrite_stmt(body, prot, fast_math);
        },
        Stmt::Do { body, cond, .. } => {
            rewrite_stmt(body, prot, fast_math);
            rewrite_expr(cond, prot, fast_math);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                rewrite_stmt(i, prot, fast_math);
            }
            if let Some(e) = cond {
                rewrite_expr(e, prot, fast_math);
            }
            if let Some(e) = step {
                rewrite_expr(e, prot, fast_math);
            }
            rewrite_stmt(body, prot, fast_math);
        },
        Stmt::Block { b, .. } => rewrite_block(b, prot, fast_math),
        Stmt::GotoIndirect { expr, .. } => rewrite_expr(expr, prot, fast_math),
        Stmt::Label { stmt, .. } => rewrite_stmt(stmt, prot, fast_math),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            rewrite_expr(expr, prot, fast_math);
            for it in prelude.iter_mut() {
                match it {
                    BlockItem::Stmt(s) => rewrite_stmt(s, prot, fast_math),
                    BlockItem::Decl(d) => rewrite_decl(d, prot, fast_math),
                }
            }
            for c in cases {
                if let Some(v) = &mut c.val {
                    rewrite_expr(v, prot, fast_math);
                }
                if let Some(v) = &mut c.range_end {
                    rewrite_expr(v, prot, fast_math);
                }
                rewrite_block(&mut c.body, prot, fast_math);
            }
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &mut **data;
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                rewrite_expr(e, prot, fast_math);
            }
        },
        Stmt::Invoke { call, .. } => rewrite_stmt(call, prot, fast_math),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            rewrite_expr(object, prot, fast_math);
            rewrite_expr(selector, prot, fast_math);
        },
        Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Goto { .. }
        | Stmt::Fallthrough { .. } => {},
    }
}

fn rewrite_expr(e: &mut Expr, prot: &HashSet<String>, fast_math: bool) {
    // 子节点改写后，若干个父形态可能整条折成常量或化简（取整族恒等、
    // 布尔化 ±1/0 三元、同结构整数自反比较）。替换式先算好，等 match
    // 的字段借用结束后再落盘。
    let mut rep: Option<Expr> = None;
    match e {
        Expr::Binop { op, l, r, span, ty } => {
            rewrite_expr(l, prot, fast_math);
            rewrite_expr(r, prot, fast_math);
            rep = cond_bool_cmp(*op, l, r, span);
            rep = rep.or_else(|| self_cmp(*op, l, r, ty, span, fast_math));
            rep = rep.or_else(|| fold_integral_cmp(*op, l, r, ty, span));
            if fast_math {
                rep = rep.or_else(|| root_mul_fold(*op, l, r, ty, span));
                rep = rep.or_else(|| pow_mul_fold(*op, l, r, ty, span));
            }
        },
        Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            rewrite_expr(l, prot, fast_math);
            rewrite_expr(r, prot, fast_math);
        },
        Expr::Index { arr, idx, .. } => {
            rewrite_expr(arr, prot, fast_math);
            rewrite_expr(idx, prot, fast_math);
        },
        Expr::Cond {
            cond,
            then_,
            else_,
            span,
            ty,
        } => {
            rewrite_expr(cond, prot, fast_math);
            rewrite_expr(then_, prot, fast_math);
            rewrite_expr(else_, prot, fast_math);
            rep = flatten_cond_bool(cond, then_, else_, span, ty);
        },
        Expr::Cast { ty, e: inner, span } => {
            rewrite_expr(inner, prot, fast_math);
            rep = bool_cast_cond(ty, inner, span);
        },
        Expr::Unary {
            op, e: inner, ty, ..
        } => {
            rewrite_expr(inner, prot, fast_math);
            rep = double_neg(*op, inner, ty);
        },
        Expr::Deref { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::VaArg { ap: e, .. } => rewrite_expr(e, prot, fast_math),
        Expr::Call { callee, args, .. } => {
            rewrite_expr(callee, prot, fast_math);
            for a in args.iter_mut() {
                rewrite_expr(a, prot, fast_math);
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &mut **data;
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                rewrite_expr(e, prot, fast_math);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits.iter_mut() {
                match it {
                    InitItem::Expr(x) => rewrite_expr(x, prot, fast_math),
                    InitItem::Designated { designator, value } => {
                        rewrite_designator(designator, prot, fast_math);
                        rewrite_expr(value, prot, fast_math);
                    },
                }
            }
        },
        Expr::StmtExpr { block, .. } => rewrite_block(block, prot, fast_math),
        Expr::Offsetof { data, .. } => {
            let crate::ast::OffsetofPayload { indices, .. } = &mut **data;
            for x in indices.iter_mut() {
                rewrite_expr(x, prot, fast_math);
            }
        },
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::LabelAddr { .. }
        | Expr::VaArgPack { .. } => {},
    }
    if let Some(rep) = rep {
        *e = rep;
        return;
    }
    // 子表达式都已处理完，再处理自身（后序）。
    rewrite_call(e, prot, fast_math);
}

fn rewrite_designator(d: &mut Designator, prot: &HashSet<String>, fast_math: bool) {
    match d {
        Designator::Index(e) => rewrite_expr(e, prot, fast_math),
        Designator::Range(a, b) => {
            rewrite_expr(a, prot, fast_math);
            rewrite_expr(b, prot, fast_math);
        },
        Designator::Chain(v) => {
            for d in v {
                rewrite_designator(d, prot, fast_math);
            }
        },
        Designator::Field(_) => {},
    }
}

// ---------------------------------------------------------------------------
// Call 节点：pow 恒等 + 名字改写
// ---------------------------------------------------------------------------

fn rewrite_call(e: &mut Expr, prot: &HashSet<String>, fast_math: bool) {
    // pow/ldexp 族的恒等需要可能替换整个节点，先在只读借用里算好替换式。
    let mut replacement: Option<Expr> = None;
    {
        let Expr::Call {
            callee,
            args,
            ty,
            span,
            ..
        } = &*e
        else {
            return;
        };
        let Expr::Ident { name, .. } = &**callee else {
            return;
        };
        let bare = name
            .name
            .strip_prefix("__builtin_")
            .unwrap_or(name.name.as_str());
        if let Some(b) = crate::libm_builtins::classify(bare) {
            let protected = prot.contains(name.name.as_str());
            if b.base == "pow" {
                replacement = pow_identity(args, ty).map(|c| Expr::Float {
                    c,
                    span: span.clone(),
                    ty: ty.clone(),
                });
                if replacement.is_none() && fast_math && !protected {
                    replacement = pow_fold(args, ty, span);
                }
            } else if matches!(b.base, "ldexp" | "scalbn" | "scalbln") {
                replacement = ldexp_identity(args, ty).map(|f| match f {
                    LdexpFold::Const(c) => Expr::Float {
                        c,
                        span: span.clone(),
                        ty: ty.clone(),
                    },
                    LdexpFold::Arg0 => args[0].clone(),
                });
            } else if b.base == "isinf_sign" {
                replacement = expand_isinf_sign(args, ty, span);
            } else if !protected
                && matches!(b.suffix, crate::libm_builtins::MathSuffix::None)
                && narrow_exact_round(b.base)
                && args.len() == 1
                && float_promoted_arg(&args[0]).is_some()
            {
                // `floor((double) f)` 里的 float→double 是**精确**的，而
                // `floor`/`ceil`/`trunc`/`round`/`rint`/`nearbyint`
                // 在 float 输入上的结果又一定能用 float 精确表示 ⇒
                //     floor((double) f) == (double) floorf(f)
                // 恒成立（GCC 的 convert_to_real 同一结论）。
                // 这条对 torture/execute/20030125-1.c 是必需的：弱定义里
                // `floor`/`sinf` 会 abort，GCC 把 `floor((double)f)` 折成
                // 内联的 floorf 序列后再把调用点常量折叠掉；只按原型传参
                // 不改写时，dcc 永远发一条对弱 `floor` 的调用。
                // 只收 `MathSuffix::None`（`floor` 而非 `floorf`）——带 f
                // 后缀的调用实参类型本来就该是 float，走下面的普通改名。
                let mut new_callee = (**callee).clone();
                if let Expr::Ident { name: nm, .. } = &mut new_callee {
                    nm.name = format!("__builtin_{}f", b.base).into();
                }
                replacement = Some(Expr::Cast {
                    ty: ty.clone(),
                    span: span.clone(),
                    e: Box::new(Expr::Call {
                        callee: Box::new(new_callee),
                        args: vec![float_promoted_arg(&args[0]).unwrap().clone()],
                        span: span.clone(),
                        ty: Type::Float,
                    }),
                });
            } else if fast_math && matches!(b.base, "sqrt" | "cbrt") && !protected {
                replacement = root_fold(b.base, args, ty, span);
                if replacement.is_none() {
                    replacement = parity_fold(e, b.base);
                }
            } else if fast_math && !protected {
                replacement = parity_fold(e, b.base);
            }
        } else if fast_math
            && !prot.contains(name.name.as_str())
            && matches!(bare, "abs" | "labs" | "llabs" | "imaxabs")
        {
            // 整型 abs 族不在 libm 名字表里，但同属偶函数：abs(-x) -> abs(x)。
            replacement = parity_fold(e, bare);
        }
    }
    if let Some(rep) = replacement {
        *e = rep;
        return;
    }
    // 普通 libm 名 → `__builtin_` 前缀。只在直接调用、名字未被保护、
    // 且**有 libm 转发路径**时改写；`__builtin_` 前缀的调用原样保留。
    // Predicate/IntMath 类（lrint/lround/ilogb/lfloor/...）不改：它们的
    // 返回值宽度与 libm 同名符号不一致（`libm_symbol` 故意不转发），
    // 改写后非常量实参在 codegen 会报 E0018（torture/pr89663-1.c 的
    // 自定义 `long lrint ()` 就是这个形状）。
    let Expr::Call {
        callee,
        args: call_args,
        ..
    } = e
    else {
        return;
    };
    let Expr::Ident { name, .. } = &mut **callee else {
        return;
    };
    if name.name.starts_with("__builtin_") || prot.contains(name.name.as_str()) {
        return;
    }
    let Some(b) = crate::libm_builtins::classify(&name.name) else {
        return;
    };
    // pow 族不改名：codegen 的 `__builtin_pow` 显式分支直接按 xmm0/xmm1
    // 取实参，不做 C 的 int→double 隐式转换 —— torture/pr68264.c 的
    // `pow(i, d)` 实测把 i 读进 rax 后就地 call pow，xmm0 是垃圾，运行期
    // 行为与 libm 不一致（errno 也不同）。math-1 对 pow 的全部需求由
    // pow_identity 在改名之前处理，不需要这一层。
    if b.base == "pow" {
        return;
    }
    // codegen 把 `__builtin_sqrt`/`__builtin_sqrtf` 内联成 sqrtsd/sqrtss,
    // 不经过 libm —— 与 GCC 一样只有 -fno-math-errno 语义下合法。默认
    // -fmath-errno 的用例会检查 errno：torture/pr68264.c 的 `sqrt(-1e80)`
    // 期望 EDOM，内联指令不置 errno。故只在实参是浮点字面量（常量折叠
    // 或直装 xmm，无运行期 libm 调用）时才改写；sqrtl 不内联，不受限。
    let inline_sqrt =
        b.base == "sqrt" && !matches!(b.suffix, crate::libm_builtins::MathSuffix::LongDouble);
    let lit_args = call_args.iter().all(|a| matches!(a, Expr::Float { .. }));
    if inline_sqrt && !lit_args {
        return;
    }
    // 转发分支按实参**自身类型**装载 xmm/st(0)，同样没有隐式浮点转换：
    // `log(1)` 的 int 实参会被当 double 传（xmm0 里是旧值），`log(f)`
    // 的分量宽度也不对。每个实参要么类型宽度与后缀一致，要么是浮点
    // 字面量（常量直装或折叠）。
    let want_ty = |t: &Type| match b.suffix {
        crate::libm_builtins::MathSuffix::None => matches!(t, Type::Double),
        crate::libm_builtins::MathSuffix::Float => matches!(t, Type::Float),
        crate::libm_builtins::MathSuffix::LongDouble => matches!(t, Type::LongDouble),
    };
    // 全常量实参是另一条安全路径：改名后 const_eval 立即把调用折成常量，
    // 不存在运行期 xmm 传参口径问题（`ldexp(5.0, 3)` 的 int 指数无需与
    // double 形参同宽；旧判据因此把整条常量折叠挡在门外，裸名 ldexp 的
    // 常量对留到链接期变成 undefined reference）。
    let all_const = call_args.iter().all(|a| {
        matches!(
            crate::const_eval::eval_full(a, false),
            Ok(crate::const_eval::ConstValue::Int(_)) | Ok(crate::const_eval::ConstValue::Float(_))
        )
    });
    let args_ok = all_const
        || call_args
            .iter()
            .all(|a| want_ty(&a.ty()) || matches!(a, Expr::Float { .. }));
    let forwardable = matches!(
        b.class,
        crate::libm_builtins::MathClass::Real
            | crate::libm_builtins::MathClass::ComplexToReal
            | crate::libm_builtins::MathClass::ComplexToComplex
    ) && args_ok;
    if forwardable {
        name.name = format!("__builtin_{}", name.name).into();
    }
}

/// 奇偶函数归类（GCC builtins.def 的 EVEN/ODD 标注，供 `F(-x)` 化简）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parity {
    Even,
    Odd,
}

fn parity_of(base: &str) -> Option<Parity> {
    const EVEN: &[&str] = &[
        "cos", "cosh", "fabs", "cabs", "ccos", "ccosh", "abs", "labs", "llabs", "imaxabs",
    ];
    const ODD: &[&str] = &[
        "asin",
        "asinh",
        "atan",
        "atanh",
        "cbrt",
        "erf",
        "llrint",
        "llround",
        "lrint",
        "lround",
        "nearbyint",
        "rint",
        "round",
        "sin",
        "sinh",
        "tan",
        "tanh",
        "trunc",
        "casin",
        "casinh",
        "catan",
        "catanh",
        "cproj",
        "csin",
        "csinh",
        "ctan",
        "ctanh",
    ];
    if EVEN.contains(&base) {
        Some(Parity::Even)
    } else if ODD.contains(&base) {
        Some(Parity::Odd)
    } else {
        None
    }
}

/// float 输入上**结果可被 float 精确表示**的一元取整函数。
///
/// 这些函数的 float 版与 double 版在「先精确拓宽到 double」的输入上给出
/// 相等等值：`|f| < 2^24` 时结果是可表示的整数，更大的 float 本身已是
/// 整数。`sqrt`/`sin` 这类**不在**名单里：它们的 float 结果与
/// (float)double 结果可能因二次舍入不同。
///
/// `fabs` **不在**名单里，虽然它也精确：pow/root 的代数规范化只认
/// `fabs`/`__builtin_fabs` 的形状，窄化成 `(double)__builtin_fabsf` 会让
/// 本夹具的 5 处恒等式漏折（power_ident_fold 在 -ffast-math 下链接失败）。
fn narrow_exact_round(base: &str) -> bool {
    matches!(base, "floor" | "ceil" | "trunc" | "round" | "rint" | "nearbyint")
}

/// 实参是不是「float 值精确拓宽到 double」的形态；是则给出那个 float 表达式。
///
/// parser 会把 `floor(f)` 的实参改写成 `(double) f`（D1005 的隐式类别转换），
/// 所以只看 `ty()` 会看到 `Double` 而漏掉 float 来源；反过来，真正的 double
/// 实参必须**不**被认成 float，否则 `floor(d)` 换成 `floorf(d)` 会截断精度。
fn float_promoted_arg(a: &Expr) -> Option<&Expr> {
    match a {
        Expr::Cast {
            ty: Type::Double,
            e,
            ..
        } if matches!(e.ty(), Type::Float) => Some(e),
        e if matches!(e.ty(), Type::Float) => Some(e),
        _ => None,
    }
}

/// `F(-x)` 的奇偶化简：偶函数剥掉实参取负，奇函数再套一层取负。
/// 与 GCC 一样只在 -ffast-math 下进行（NaN/±0 语义放宽）；化简后
/// `F(x) != F(x)` / `-(-F(x)) != F(x)` 才能被 self_cmp 整条定值。
fn parity_fold(call: &Expr, base: &str) -> Option<Expr> {
    let Expr::Call {
        callee,
        args,
        ty,
        span,
    } = call
    else {
        return None;
    };
    if args.len() != 1 {
        return None;
    }
    let Expr::Unary {
        op: UnOp::Neg,
        e: inner,
        ty: neg_ty,
        ..
    } = &args[0]
    else {
        return None;
    };
    // 无符号整数取负会回绕（`-(unsigned)x` 不是 `-(double)x`），不能剥。
    if !neg_commutes(neg_ty) {
        return None;
    }
    let with_arg = |a: Expr| Expr::Call {
        callee: callee.clone(),
        args: vec![a],
        span: span.clone(),
        ty: ty.clone(),
    };
    match parity_of(base)? {
        Parity::Even => Some(with_arg((**inner).clone())),
        Parity::Odd => Some(Expr::Unary {
            op: UnOp::Neg,
            e: Box::new(with_arg((**inner).clone())),
            span: span.clone(),
            ty: ty.clone(),
        }),
    }
}

/// 实参取负与「提升到形参类型」可交换的类型：浮点（舍入对称）、
/// 复数浮点、有符号整数（`-x` 再转换 == 转换再取负；INT_MIN 溢出是 UB）。
fn neg_commutes(t: &Type) -> bool {
    match t {
        Type::Float | Type::Double | Type::LongDouble | Type::Float128 => true,
        Type::Complex(inner) => {
            matches!(inner.base, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
        },
        // 无符号整数取负回绕，类型与原值不同。
        Type::Bool
        | Type::UChar
        | Type::UShort
        | Type::UInt
        | Type::ULong
        | Type::ULongLong
        | Type::UInt128 => false,
        _ => t.is_int(),
    }
}

/// `-(-e)` -> `e`：两层取负互相抵消（浮点连 NaN 符号位也复原）。
/// 内外类型必须一致；volatile 操作数少一次读会被观察到，拒绝。
fn double_neg(op: UnOp, inner: &Expr, ty: &Type) -> Option<Expr> {
    if !matches!(op, UnOp::Neg) {
        return None;
    }
    let Expr::Unary {
        op: UnOp::Neg,
        e,
        ty: inner_ty,
        ..
    } = inner
    else {
        return None;
    };
    if ty != inner_ty || &e.ty() != ty || crate::ast::type_has_volatile(ty) {
        return None;
    }
    Some((**e).clone())
}

/// pow 恒等化简（C99 F.10.4.4）：
///   * `pow(x, ±0) = 1`（x 可为 NaN/±Inf），
///   * `pow(+1, y) = 1`（y 可为 NaN/±Inf）。
/// 被丢掉的实参必须**不带必发代码**（[`crate::semantics::discarded_value_needs_code`]
/// 为假）才化简 —— 否则参数求值本身是可观察行为。
/// `ty` 是调用表达式的结果类型，决定 1 的精度；非浮点返回类型不化简。
fn pow_identity(args: &[Expr], ty: &Type) -> Option<FloatConst> {
    if args.len() != 2 {
        return None;
    }
    let one = match ty {
        Type::Float => FloatConst::F32(1.0),
        Type::Double => FloatConst::F64(1.0),
        Type::LongDouble => FloatConst::LongDouble(crate::float80::from_f64(1.0)),
        _ => return None,
    };
    let base_is_one = const_float_value(&args[0]) == Some(1.0);
    let exp_is_zero = const_float_value(&args[1]) == Some(0.0);
    if exp_is_zero && !crate::semantics::discarded_value_needs_code(&args[0]) {
        return Some(one);
    }
    if base_is_one && !crate::semantics::discarded_value_needs_code(&args[1]) {
        return Some(one);
    }
    None
}

/// 实参的编译期浮点值（穿透 Cast 壳；整型字面量按 C 的转换取数值）。
fn const_float_value(e: &Expr) -> Option<f64> {
    match e {
        Expr::Float { c, .. } => Some(c.as_f64()),
        Expr::Cast { e, .. } => const_float_value(e),
        Expr::Int { v, .. } => Some(*v as f64),
        _ => None,
    }
}

/// ldexp 族化简结果：常量替换，或零指数时退化为底数表达式。
enum LdexpFold {
    Const(FloatConst),
    Arg0,
}

/// `ldexp`/`scalbn`/`scalbln` 的恒等化简（C 附件 F）：
///   * `f(±0, n) = ±0`、`f(±Inf, n) = ±Inf`、`f(NaN, n) = NaN`——结果由底数
///     唯一确定，指数被丢弃（必须不带必发代码才化简）；
///   * `f(x, 0) = x`——指数为常量 0 时精确退化，底数保留求值。
///
/// torture/builtin-ldexp-1.c 的前三组 TESTIT 靠这两条把条件折成常量：
/// 指数是**运行期**参数（`int i`），纯常量折叠进不去；特值判定走完整
/// 常量求值，`__builtin_inf()`/`__builtin_nan("")` 也是实参形状。
fn ldexp_identity(args: &[Expr], ty: &Type) -> Option<LdexpFold> {
    if args.len() != 2 || !matches!(ty, Type::Float | Type::Double | Type::LongDouble) {
        return None;
    }
    // f(x, 0) = x：指数常量求值为 0 且底数类型与结果一致时直接退化。
    if &args[0].ty() == ty
        && matches!(
            crate::const_eval::eval_full(&args[1], false),
            Ok(crate::const_eval::ConstValue::Int(0))
        )
    {
        return Some(LdexpFold::Arg0);
    }
    // 特值底数：零/Inf/NaN 经指数缩放后不变（符号/NaN 载荷保留）。
    let v = match crate::const_eval::eval_full(&args[0], false) {
        Ok(crate::const_eval::ConstValue::Float(fc)) if !fc.is_float128() => fc,
        _ => return None,
    };
    let x = v.as_f64();
    // 特值判定必须按**原生位型**：long double 降 f64 会把 __LDBL_MIN__
    // (2^-16382) 下溢成 0.0，按 as_f64 判就会被当成零底数 ——
    // `ldexpl(LDBL_MIN, n)` 会被错折成 LDBL_MIN 本身（丢弃指数缩放）。
    let is_special = match v {
        FloatConst::LongDouble(b) => {
            let e = crate::float80::exp_field(&b);
            e == 0x7FFF || (e == 0 && crate::float80::mantissa(&b) == 0)
        },
        _ => x == 0.0 || !x.is_finite(),
    };
    if !is_special || crate::semantics::discarded_value_needs_code(&args[1]) {
        return None;
    }
    let c = match ty {
        Type::Float => {
            let f = x as f32;
            // f64->f32 的零/NaN 符号位按显式判据保留，不赌转型指令行为。
            FloatConst::F32(if x == 0.0 {
                if x.is_sign_negative() {
                    -0.0
                } else {
                    0.0
                }
            } else if f.is_nan() {
                // NaN 载荷可能不带符号：按源值 x 的符号重新施加（无条件
                // `-f` 在转型已保留负号时反而会把负 NaN 翻成正 NaN）。
                // abs 只清符号位（NaN 安全），再按 x 的符号位取反。
                if x.is_sign_negative() {
                    -f.abs()
                } else {
                    f.abs()
                }
            } else {
                f
            })
        },
        Type::Double => FloatConst::F64(x),
        Type::LongDouble => match v {
            FloatConst::LongDouble(b) => FloatConst::LongDouble(b),
            _ => FloatConst::LongDouble(crate::float80::from_f64(x)),
        },
        _ => return None,
    };
    Some(LdexpFold::Const(c))
}

// ---------------------------------------------------------------------------
// 取整族整值恒等（torture/builtin-integral-1.c）
//
// GCC 的 `fold_builtin_int_roundingfn` / `fold_builtin_roundingfn`：当取整
// 内建的实参是**整值表达式**（tree_expr_integer_valued_real_p）时，
//   * ceil/floor/trunc/rint/nearbyint/round(x) = x（返回类型不变），
//   * lround/llround/lrint/llrint/lceil/llceil/lfloor/llfloor(x) = (整型)x。
// 测试的判据是 `取整(x) != y` 形态，且 y 与 x 在比较上下文下同值；恒等成立
// 后两边结构等价，link_failure 引用消失。
//
// dcc 没有 SSA 值编号可依（gvn_key_inner 不认 Call），所以在 AST 层直接
// 定值：一侧是取整族调用、另一侧与其实参「按比较的公共实型转换后同值」
// 时，把整个比较折成常量。整值分析走保守区间：拿不准就放弃，绝不错折。

/// 整值表达式的保守整数区间。
#[derive(Clone, Copy)]
struct IntRange {
    min: i128,
    max: i128,
}

impl IntRange {
    fn point(v: i128) -> Self {
        Self { min: v, max: v }
    }

    fn within(self, other: IntRange) -> bool {
        self.min >= other.min && self.max <= other.max
    }
}

/// 整型类型的完整值域；128 位（i128 装不下 UInt128 的上界）一律拒绝。
fn int_type_range(ty: &Type) -> Option<IntRange> {
    let (min, max) = match ty {
        Type::Bool => (0, 1),
        Type::Char | Type::SChar => (i8::MIN as i128, i8::MAX as i128),
        Type::UChar | Type::Char8 => (0, u8::MAX as i128),
        Type::Short => (i16::MIN as i128, i16::MAX as i128),
        Type::UShort | Type::Char16 => (0, u16::MAX as i128),
        Type::Int => (i32::MIN as i128, i32::MAX as i128),
        Type::UInt | Type::Char32 => (0, u32::MAX as i128),
        Type::Long | Type::LongLong => (i64::MIN as i128, i64::MAX as i128),
        Type::ULong | Type::ULongLong => (0, u64::MAX as i128),
        _ => return None,
    };
    Some(IntRange { min, max })
}

/// 该浮点类型能**精确**表示所有整数 |n| <= 上界的上界。
fn float_exact_int_range(ty: &Type) -> Option<IntRange> {
    let bound = match ty {
        // f32 尾数 24 位；f64 尾数 53 位；x87 尾数 64 位。
        Type::Float => 1i128 << 24,
        Type::Double => 1i128 << 53,
        Type::LongDouble => 1i128 << 64,
        _ => return None,
    };
    Some(IntRange {
        min: -bound,
        max: bound,
    })
}

fn is_float_ty(ty: &Type) -> bool {
    matches!(ty, Type::Float | Type::Double | Type::LongDouble)
}

fn float_rank(ty: &Type) -> Option<u8> {
    match ty {
        Type::Float => Some(0),
        Type::Double => Some(1),
        Type::LongDouble => Some(2),
        _ => None,
    }
}

/// 表达式是否必然求值为一个整数，并给出保守的数量级区间。
/// 拿不准（含除法、浮点常量非整值、long double 字面量、Float128 等）一律
/// 返回 None。
fn int_valued(e: &Expr) -> Option<IntRange> {
    match e {
        Expr::Int { v, .. } => Some(IntRange::point(*v)),
        Expr::Char { v, .. } => Some(IntRange::point(*v)),
        Expr::Float { c, .. } => {
            // long double / binary128 字面量的 as_f64 中转可能丢精度，拒绝。
            if c.is_float128() || c.is_long_double() {
                return None;
            }
            let x = c.as_f64();
            if !x.is_finite() || x.fract() != 0.0 || x.abs() > (1i128 << 62) as f64 {
                return None;
            }
            Some(IntRange::point(x as i128))
        },
        // 整型左值：值必为整数，区间取类型值域（volatile 读的副作用由
        // can_drop 把关）。
        Expr::Ident { ty, .. } if ty.is_int() => int_type_range(ty),
        Expr::Cast { e: inner, ty, .. } => {
            let r = int_valued(inner)?;
            if ty.is_int() {
                // 浮点→整型的截断只在整值本就落在目标范围内时无损。
                let tr = int_type_range(ty)?;
                r.within(tr).then_some(r)
            } else if is_float_ty(ty) {
                // 整→浮点转换保持整值（舍入结果也是整数）。不精确时把
                // 区间按相对误差 2^-24 放宽（覆盖 f32 的 ulp/2；f64/x87
                // 更小，放宽即更保守，不会导致错折）。
                let hi = r.min.unsigned_abs().max(r.max.unsigned_abs());
                let slack = i128::try_from(hi >> 24).unwrap_or(i128::MAX);
                Some(IntRange {
                    min: r.min.saturating_sub(slack),
                    max: r.max.saturating_add(slack),
                })
            } else {
                None
            }
        },
        Expr::Unary {
            op: UnOp::Neg,
            e: inner,
            ..
        } => {
            let r = int_valued(inner)?;
            Some(IntRange {
                min: -r.max,
                max: -r.min,
            })
        },
        Expr::Unary {
            op: UnOp::Plus,
            e: inner,
            ..
        } => int_valued(inner),
        Expr::Binop { op, l, r, ty, .. } => {
            let a = int_valued(l)?;
            let b = int_valued(r)?;
            let rng = match op {
                BinOp::Add => IntRange {
                    min: a.min.checked_add(b.min)?,
                    max: a.max.checked_add(b.max)?,
                },
                BinOp::Sub => IntRange {
                    min: a.min.checked_sub(b.max)?,
                    max: a.max.checked_sub(b.min)?,
                },
                BinOp::Mul => {
                    let c = [
                        a.min.checked_mul(b.min)?,
                        a.min.checked_mul(b.max)?,
                        a.max.checked_mul(b.min)?,
                        a.max.checked_mul(b.max)?,
                    ];
                    IntRange {
                        min: *c.iter().min()?,
                        max: *c.iter().max()?,
                    }
                },
                _ => return None,
            };
            // 整型结果必须装得下整个区间；浮点结果只要求数量级不溢出
            // （i128 区间 <= 1.7e38 << f32 的 3.4e38 上限）。
            if ty.is_int() {
                if !rng.within(int_type_range(ty)?) {
                    return None;
                }
            } else if !is_float_ty(ty) {
                return None;
            }
            Some(rng)
        },
        Expr::Comma { r, .. } => int_valued(r),
        Expr::Call {
            callee, args, ty, ..
        } => {
            let Expr::Ident { name, .. } = &**callee else {
                return None;
            };
            let bare = name
                .name
                .strip_prefix("__builtin_")
                .unwrap_or(name.name.as_str());
            let b = crate::libm_builtins::classify(bare)?;
            if args.len() != 1 {
                return None;
            }
            match b.base {
                // 取整结果必为整数，区间随实参（取整不会把值推出 [min,max]）。
                "ceil" | "floor" | "trunc" | "rint" | "nearbyint" | "round"
                    if is_float_ty(ty) || ty.is_int() =>
                {
                    int_valued(&args[0])
                },
                "fabs" if is_float_ty(ty) => {
                    let r = int_valued(&args[0])?;
                    let hi = r.min.unsigned_abs().max(r.max.unsigned_abs());
                    Some(IntRange {
                        min: 0,
                        max: i128::try_from(hi).ok()?,
                    })
                },
                _ => None,
            }
        },
        _ => None,
    }
}

/// 剥离连续的单层标量 Cast，返回（内核表达式, 从内到外的类型序列）。
fn strip_casts(e: &Expr) -> (&Expr, Vec<Type>) {
    let mut chain = Vec::new();
    let mut cur = e;
    while let Expr::Cast { e: inner, ty, .. } = cur {
        if !(ty.is_int() || is_float_ty(ty)) {
            break;
        }
        chain.push(ty.clone());
        cur = inner;
    }
    chain.reverse();
    (cur, chain)
}

/// 该取整族调用按精度后缀对应的形参类型（实参隐式转换的目标）。
fn rounding_param_ty(call: &Expr) -> Option<Type> {
    let Expr::Call { callee, .. } = call else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let b = crate::libm_builtins::classify(bare)?;
    Some(b.suffix.real_type())
}

/// 一步类型转换对区间内的所有整数值是否无损。
fn lossless_step(from: &Type, to: &Type, rng: IntRange) -> bool {
    if from == to {
        return true;
    }
    match (from.is_int(), to.is_int()) {
        (true, true) => int_type_range(to).is_some_and(|t| rng.within(t)),
        (true, false) => float_exact_int_range(to).is_some_and(|t| rng.within(t)),
        // 浮点整值转整型：值是整数，只要落在目标值域内截断即无损。
        (false, true) => int_type_range(to).is_some_and(|t| rng.within(t)),
        (false, false) => match (float_rank(from), float_rank(to)) {
            (Some(a), Some(b)) => b >= a,
            _ => false,
        },
    }
}

/// `short` 是 `long` 的前缀，且 `long` 的每一步转换都不改变整值。
fn chain_prefix_ok(short: &[Type], long: &[Type], base_ty: &Type, rng: IntRange) -> bool {
    if short.len() > long.len() || short != &long[..short.len()] {
        return false;
    }
    if short.len() == long.len() {
        // 完整链相同：同一起点、同一舍入序列，值必然一致，
        // 即使某步（如 int→float）对区间并不精确。
        return true;
    }
    let mut cur = base_ty.clone();
    for t in long {
        if !lossless_step(&cur, t, rng) {
            return false;
        }
        cur = t.clone();
    }
    true
}

/// 表达式结构键（含类型标签），用于「同一子表达式」的判定。
fn expr_key(e: &Expr) -> Option<String> {
    if crate::ast::type_has_volatile(&e.ty()) {
        return None;
    }
    match e {
        Expr::Int { v, ty, .. } => Some(format!("i:{v}:{}", ty.identity_tag()?)),
        Expr::Char { v, ty, .. } => Some(format!("c:{v}:{}", ty.identity_tag()?)),
        Expr::Float { c, .. } => Some(format!("f:{c:?}")),
        Expr::Ident { name, ty, .. } => Some(format!("v:{}:{}", name.name, ty.identity_tag()?)),
        Expr::Cast { ty, e: inner, .. } => {
            Some(format!("t:{}:{}", ty.identity_tag()?, expr_key(inner)?))
        },
        Expr::Unary {
            op, e: inner, ty, ..
        } => Some(format!("u:{op:?}:{}:{}", ty.identity_tag()?, expr_key(inner)?)),
        Expr::Binop { op, l, r, ty, .. } => {
            Some(format!("b:{op:?}:{}:{}:{}", ty.identity_tag()?, expr_key(l)?, expr_key(r)?))
        },
        Expr::Comma { l, r, .. } => Some(format!("m:{}:{}", expr_key(l)?, expr_key(r)?)),
        Expr::Cond {
            cond,
            then_,
            else_,
            ty,
            ..
        } => Some(format!(
            "q:{}:{}:{}:{}",
            ty.identity_tag()?,
            expr_key(cond)?,
            expr_key(then_)?,
            expr_key(else_)?
        )),
        Expr::Call {
            callee, args, ty, ..
        } => {
            let Expr::Ident { name, .. } = &**callee else {
                return None;
            };
            let mut s = format!("k:{}:{}", name.name, ty.identity_tag()?);
            for a in args {
                s.push(':');
                s.push_str(&expr_key(a)?);
            }
            Some(s)
        },
        _ => None,
    }
}

/// 两个整值表达式在指定公共类型下是否必然同值。
///
/// `a` 是取整调用的实参，`a_via` 是形参类型（实参会先隐式转换成它），
/// `b` 是比较另一侧，`common` 是两侧比较时的公共类型。判据是：剥掉 Cast
/// 后内核相同，且两侧的舍入路径要么完全一致，要么一条是另一条的无损
/// 前缀扩展。
fn int_valued_cmp_equal(a: &Expr, a_via: &Type, b: &Expr, common: &Type) -> bool {
    let ra = match int_valued(a) {
        Some(r) => r,
        None => return false,
    };
    let rb = match int_valued(b) {
        Some(r) => r,
        None => return false,
    };
    let (ba, cha) = strip_casts(a);
    let (bb, chb) = strip_casts(b);
    match (expr_key(ba), expr_key(bb)) {
        (Some(ka), Some(kb)) if ka == kb => {},
        _ => return false,
    }
    let fa = complete_chain_via(&cha, &ba.ty(), Some(a_via), common);
    let fb = complete_chain_via(&chb, &bb.ty(), None, common);
    if common.is_int() {
        // 比较在整型里进行：整值必须落在公共整型值域内，末尾「浮点→整型」
        // 的截断对整数无损，只比较它前面的浮点链。
        let tr = match int_type_range(common) {
            Some(t) => t,
            None => return false,
        };
        if !ra.within(tr) || !rb.within(tr) {
            return false;
        }
        let fa = trim_common_tail(fa, common);
        let fb = trim_common_tail(fb, common);
        chain_prefix_ok(&fa, &fb, &bb.ty(), rb) || chain_prefix_ok(&fb, &fa, &ba.ty(), ra)
    } else {
        chain_prefix_ok(&fa, &fb, &bb.ty(), rb) || chain_prefix_ok(&fb, &fa, &ba.ty(), ra)
    }
}

/// 同 [`complete_chain`]，但允许在链尾额外插入形参类型的隐式转换
/// （函数调用的实参转换）。
fn complete_chain_via(
    chain: &[Type],
    base_ty: &Type,
    via: Option<&Type>,
    common: &Type,
) -> Vec<Type> {
    let mut cur = base_ty.clone();
    let mut steps = Vec::new();
    for t in chain {
        if t != &cur {
            steps.push(t.clone());
            cur = t.clone();
        }
    }
    if let Some(v) = via {
        if &cur != v {
            steps.push(v.clone());
            cur = v.clone();
        }
    }
    if &cur != common {
        steps.push(common.clone());
    }
    steps
}

fn trim_common_tail(mut chain: Vec<Type>, common: &Type) -> Vec<Type> {
    if chain.last() == Some(common) {
        chain.pop();
    }
    chain
}

/// 该表达式是取整族内建的调用时返回真（`__builtin_` 前缀可有可无）。
fn is_rounding_call(e: &Expr) -> bool {
    let Expr::Call { callee, args, .. } = e else {
        return false;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return false;
    };
    if args.len() != 1 {
        return false;
    }
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let Some(b) = crate::libm_builtins::classify(bare) else {
        return false;
    };
    matches!(
        b.base,
        "ceil"
            | "floor"
            | "trunc"
            | "rint"
            | "nearbyint"
            | "round"
            | "lround"
            | "llround"
            | "lrint"
            | "llrint"
            | "lceil"
            | "llceil"
            | "lfloor"
            | "llfloor"
    )
}

/// 无副作用的调用名：libm 数学调用、abs/ffs 族，以及 `__builtin_`
/// 前缀的位操作/NaN 构造内建。裸标准名按库函数语义处理（与既有
/// libm 判据同口径）。
fn pure_call_name(full: &str, bare: &str) -> bool {
    const STANDARD: &[&str] = &["abs", "labs", "llabs", "imaxabs", "ffs", "ffsl", "ffsll"];
    const BUILTIN: &[&str] = &[
        "clz",
        "clzl",
        "clzll",
        "ctz",
        "ctzl",
        "ctzll",
        "clrsb",
        "clrsbl",
        "clrsbll",
        "parity",
        "parityl",
        "parityll",
        "popcount",
        "popcountl",
        "popcountll",
        "bswap16",
        "bswap32",
        "bswap64",
        "bswap128",
        "nan",
        "nanf",
        "nanl",
        "nans",
        "nansf",
        "nansl",
        "huge_val",
        "huge_valf",
        "huge_vall",
        "inf",
        "inff",
        "infl",
    ];
    crate::libm_builtins::classify(bare).is_some()
        || STANDARD.contains(&bare)
        || (full.starts_with("__builtin_") && BUILTIN.contains(&bare))
}

/// 折叠会丢弃该表达式的求值：只有纯读（或内建数学调用且实参纯读）才允许。
fn can_drop(e: &Expr) -> bool {
    if crate::ast::type_has_volatile(&e.ty()) {
        return false;
    }
    match e {
        Expr::Call { callee, args, .. } => {
            let Expr::Ident { name, .. } = &**callee else {
                return false;
            };
            let bare = name
                .name
                .strip_prefix("__builtin_")
                .unwrap_or(name.name.as_str());
            pure_call_name(&name.name, bare) && args.iter().all(can_drop)
        },
        // 显式转换本身不产生副作用（溢出无陷阱），剥掉再判内核。
        Expr::Cast { e: inner, .. } => can_drop(inner),
        // 纯比较/三元：子节点都可丢弃即可。整数除/模可能 #DE，仍拒绝；
        // 浮点除只产生 Inf/NaN，无陷阱。
        Expr::Binop { op, l, r, ty, .. } => {
            let traps = matches!(op, BinOp::Div | BinOp::Mod) && ty.is_int();
            !traps && can_drop(l) && can_drop(r)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => can_drop(cond) && can_drop(then_) && can_drop(else_),
        _ => !crate::semantics::discarded_value_needs_code(e),
    }
}

/// 比较一侧是取整族调用、另一侧与其实参同值时，整条比较定值。
fn fold_integral_cmp(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if !matches!(op, BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
        return None;
    }
    let (call, other) = if is_rounding_call(l) {
        (l, r)
    } else if is_rounding_call(r) {
        (r, l)
    } else {
        return None;
    };
    let Expr::Call { args, ty: cty, .. } = call else {
        unreachable!()
    };
    let arg0 = &args[0];
    let rng = int_valued(arg0)?;
    // 整型返回（lround 族）：恒等是 `(整型)x`，整值必须落在目标值域内。
    if cty.is_int() && !rng.within(int_type_range(cty)?) {
        return None;
    }
    let param_ty = rounding_param_ty(call)?;
    // 比较的公共类型是浮点优先（usual_arith_type 的浮点秩为 0，会把
    // 浮点侧让给整型，不能直接用）。
    let common = cty.common_real_type(&other.ty());
    if !int_valued_cmp_equal(arg0, &param_ty, other, &common) {
        return None;
    }
    if !can_drop(l) || !can_drop(r) {
        return None;
    }
    let v = match op {
        BinOp::EqEq | BinOp::Le | BinOp::Ge => 1,
        _ => 0,
    };
    Some(Expr::Int {
        v,
        span: span.clone(),
        ty: ty.clone(),
    })
}

// ---------------------------------------------------------------------------
// isinf_sign 展开与整数布尔化化简（torture/builtin-isinf_sign-1.c）
//
// GCC 把 __builtin_isinf_sign(x) 求值成 -1/0/1：+Inf→1、-Inf→-1，
// 其余（含 NaN）→0。用例把它的四种上下文与「手写等价式」比较：
//   * isinf_sign(x) != (isinf(x) ? (signbit(x) ? -1 : 1) : 0)
//   * (_Bool)isinf_sign(x) != (isinf(x) != 0)
//   * (isinf_sign(x) != 0) != (isinf(x) != 0)
//   * (isinf_sign(x) ? 5 : 6) != (isinf(x) ? 5 : 6)
// 左侧统一展开成 isinf(x) ? (signbit(x) ? -1 : 1) : 0 后与右侧同形；
// 四条布尔化化简把两侧折成同一表达式，末了由整数自反比较定值：
//   * `(c ? t : 0) != 0` -> `c != 0`（t 恒非零，判定只看 c 的真假）
//   * `(_Bool)(c ? t : 0)` -> `c != 0`
//   * `(c ? t : 0) ? a : b` -> `c ? a : b`
//   * 同结构整数比较 `A op A` -> 常量（expr_key 相同且可丢弃）
// 全部是整数域的精确变换，不依赖 -ffast-math；NaN 归 0 由 isinf 的
// 语义承担，与 codegen 的 isinf_sign 合成一致。

/// 整型字面量 0（`0` / `'\0'`）。
fn is_int_zero(e: &Expr) -> bool {
    matches!(e, Expr::Int { v: 0, .. } | Expr::Char { v: 0, .. })
}

/// 整数表达式恒非零（只看字面量与三元；拿不准一律 false）。
fn nonzero_int(e: &Expr) -> bool {
    match e {
        Expr::Int { v, .. } => *v != 0,
        Expr::Char { v, .. } => *v != 0,
        Expr::Unary {
            op: UnOp::Neg,
            e: inner,
            ..
        } => nonzero_int(inner),
        Expr::Cond { then_, else_, .. } => nonzero_int(then_) && nonzero_int(else_),
        _ => false,
    }
}

/// `c ? t : 0` 且 t 恒非零、c 是整型时返回 (c, t)：该三元的布尔值
/// 恒等于 c 的布尔值。
fn cond_bool_parts(e: &Expr) -> Option<(&Expr, &Expr)> {
    let Expr::Cond {
        cond, then_, else_, ..
    } = e
    else {
        return None;
    };
    if !is_int_zero(else_) || !nonzero_int(then_) || !cond.ty().is_int() {
        return None;
    }
    Some((cond, then_))
}

/// `(c ? t : 0) != 0` / `0 != (c ? t : 0)` -> `c != 0`。
fn cond_bool_cmp(op: BinOp, l: &Expr, r: &Expr, span: &crate::diagnostics::Span) -> Option<Expr> {
    if op != BinOp::Ne {
        return None;
    }
    let c = if is_int_zero(r) {
        cond_bool_parts(l)?.0
    } else if is_int_zero(l) {
        cond_bool_parts(r)?.0
    } else {
        return None;
    };
    Some(Expr::Binop {
        op: BinOp::Ne,
        l: Box::new(c.clone()),
        r: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    })
}

/// `(c ? t : 0) ? a : b` -> `c ? a : b`。
fn flatten_cond_bool(
    cond: &Expr,
    then_: &Expr,
    else_: &Expr,
    span: &crate::diagnostics::Span,
    ty: &Type,
) -> Option<Expr> {
    let (c, _) = cond_bool_parts(cond)?;
    Some(Expr::Cond {
        cond: Box::new(c.clone()),
        then_: Box::new(then_.clone()),
        else_: Box::new(else_.clone()),
        span: span.clone(),
        ty: ty.clone(),
    })
}

/// `(_Bool)(c ? t : 0)` -> `c != 0`。
fn bool_cast_cond(ty: &Type, inner: &Expr, span: &crate::diagnostics::Span) -> Option<Expr> {
    if !matches!(ty, Type::Bool) {
        return None;
    }
    let (c, _) = cond_bool_parts(inner)?;
    Some(Expr::Binop {
        op: BinOp::Ne,
        l: Box::new(c.clone()),
        r: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    })
}

/// 同结构的整数/浮点比较 `A op A` 定值：整型自反恒成立/恒不成立；
/// 浮点只有 -ffast-math（无 NaN 假设）下才自反。含调用的表达式
///（isinf/signbit/pow 等）由 expr_key + can_drop 把关。
fn self_cmp(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
    fast_math: bool,
) -> Option<Expr> {
    if !matches!(op, BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
        return None;
    }
    let int_ok = l.ty().is_int() && r.ty().is_int();
    let lt = l.ty();
    let float_ok =
        fast_math && matches!(lt, Type::Float | Type::Double | Type::LongDouble) && lt == r.ty();
    // 复数比较按分量判等，同样只有 fast-math（无 NaN）下自反。
    let complex_ok = fast_math
        && matches!(
            &lt,
            Type::Complex(inner)
                if matches!(inner.base, Type::Float | Type::Double | Type::LongDouble)
        )
        && lt == r.ty();
    if !int_ok && !float_ok && !complex_ok {
        return None;
    }
    if expr_key(l)? != expr_key(r)? {
        return None;
    }
    if !can_drop(l) || !can_drop(r) {
        return None;
    }
    let v = match op {
        BinOp::EqEq | BinOp::Le | BinOp::Ge => 1,
        _ => 0,
    };
    Some(Expr::Int {
        v,
        span: span.clone(),
        ty: ty.clone(),
    })
}

/// 把 `__builtin_isinf_sign(x)` 展开成
/// `isinf(x) ? (signbit(x) ? -1 : 1) : 0`（与用例右侧的手写式同形）。
fn expand_isinf_sign(args: &[Expr], ty: &Type, span: &crate::diagnostics::Span) -> Option<Expr> {
    if args.len() != 1 || !matches!(ty, Type::Int) {
        return None;
    }
    let arg = &args[0];
    // 展开后实参出现两次（isinf 与 signbit 各一次），有副作用就不能展开。
    if !can_drop(arg) {
        return None;
    }
    let sp = span.clone();
    let call = |name: &str| Expr::Call {
        callee: Box::new(Expr::Ident {
            name: crate::ast::Ident {
                name: name.to_string().into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: Type::Int,
        }),
        args: vec![arg.clone()],
        span: sp.clone(),
        ty: Type::Int,
    };
    let one = || Expr::Int {
        v: 1,
        span: sp.clone(),
        ty: Type::Int,
    };
    Some(Expr::Cond {
        cond: Box::new(call("__builtin_isinf")),
        then_: Box::new(Expr::Cond {
            cond: Box::new(call("__builtin_signbit")),
            then_: Box::new(Expr::Unary {
                op: UnOp::Neg,
                e: Box::new(one()),
                span: sp.clone(),
                ty: Type::Int,
            }),
            else_: Box::new(one()),
            span: sp.clone(),
            ty: Type::Int,
        }),
        else_: Box::new(Expr::Int {
            v: 0,
            span: sp.clone(),
            ty: Type::Int,
        }),
        span: sp,
        ty: ty.clone(),
    })
}

// ---------------------------------------------------------------------------
// power 代数规范化（torture/builtin-power-1.c）
//
// -ffast-math 下 GCC 把 sqrt/cbrt/pow 的组合按实数代数恒等重写：
//   * root1(root2(x))   -> pow(x, 1/(n1*n2))
//   * pow(root(x), y)   -> pow(x, y/n)     (cbrt 版需底数非负)
//   * root(pow(x, y))   -> pow(x, y/n)     (需底数非负)
//   * pow(pow(x, y), z) -> pow(x, y*z)     (需底数非负)
//   * root(a)*root(b)   -> root(a*b)
//   * pow(a,b)*pow(a,c) -> pow(a, b+c)     (底数纯读才能合并求值)
// 用例拿这些形态与手写等价式比较，靠本层把左侧规范成与右侧**逐节点
// 同构**的树，再由 self_cmp 折成常量。指数常量必须复用右侧的原始
// 骨架（`1.0/(2*2)` 的乘法节点），不能预先求值——结构键比较发生在
// 常量折叠 pass 之前。负数底实数幂不成立，cbrt 一侧按用例只对 fabs
// 实参改写。

/// 数学内建调用识别：(去 `__builtin_` 前缀后的基名, 结果类型, 实参)。
fn math_call(e: &Expr) -> Option<(&'static str, &Type, &[Expr])> {
    let Expr::Call {
        callee, args, ty, ..
    } = e
    else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let b = crate::libm_builtins::classify(bare)?;
    Some((b.base, ty, args.as_slice()))
}

fn fold_sqrt_comparison_identities(
    body: &mut Block,
    params: &[crate::ast::Param],
    protected: &HashSet<String>,
) {
    let dispatch = crate::ast_dispatch::collect(body);
    if dispatch.any_asm
        || dispatch.any_nested_func
        || dispatch.any_indirect_goto
        || !dispatch.goto_targets.is_empty()
    {
        return;
    }
    let mut has_candidate = false;
    crate::opt::walk_block_ref(body, &mut |e| {
        has_candidate |= sqrt_call_parts(e, protected).is_some();
    });
    if !has_candidate {
        return;
    }
    let mut writes = HashMap::new();
    let mut addr_taken = HashSet::new();
    let mut asm_mentioned = HashSet::new();
    let mut incdec = HashSet::new();
    crate::opt::scan_copy_facts_items(
        &body.items,
        &mut writes,
        &mut addr_taken,
        &mut asm_mentioned,
        &mut incdec,
    );
    let stable_names: HashSet<String> = params
        .iter()
        .filter_map(|p| {
            let name = p.name.as_ref()?;
            (!p.quals.has_non_const()
                && !crate::ast::type_has_volatile(&p.ty)
                && !addr_taken.contains(name.name.as_str())
                && !asm_mentioned.contains(name.name.as_str())
                && !incdec.contains(name.name.as_str())
                && writes.get(name.name.as_str()).is_none_or(|w| w.is_empty()))
            .then(|| name.name.to_string())
        })
        .collect();
    let mut locals: HashMap<String, LogExpLocal> = HashMap::new();
    for item in &body.items {
        let BlockItem::Decl(Decl::Var(v)) = item else {
            continue;
        };
        if stable_names.contains(v.name.name.as_str())
            || addr_taken.contains(v.name.name.as_str())
            || asm_mentioned.contains(v.name.name.as_str())
            || incdec.contains(v.name.name.as_str())
            || !writes
                .get(v.name.name.as_str())
                .is_none_or(|w| w.is_empty())
        {
            continue;
        }
        if let Some(local) = log_exp_local(v) {
            if local.stable && sqrt_call_parts(&local.init, protected).is_some() {
                locals.insert(v.name.name.to_string(), local);
            }
        }
    }
    if locals.is_empty() {
        return;
    }
    let mut stored: Option<(String, Expr)> = None;
    for item in &mut body.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.init.as_ref().is_some_and(|e| !can_drop(e)) {
                    stored = None;
                }
            },
            BlockItem::Stmt(Stmt::Expr { e, .. }) => {
                if let Expr::Assign { l, r, span, .. } = e {
                    fold_sqrt_value_expr(r, &locals, &stable_names, stored.as_ref(), protected);
                    stored = sqrt_lvalue_key(l, &stable_names)
                        .filter(|_| {
                            // Assign.op 对 = 与 += 都是 Add 哨兵，只有单字节运算符是普通存储。
                            span.len == 1 && l.ty() == r.ty() && can_drop(r)
                        })
                        .map(|key| (key, r.as_ref().clone()));
                } else {
                    stored = None;
                }
            },
            BlockItem::Stmt(Stmt::If {
                cond,
                then_,
                else_,
                span,
            }) => {
                fold_sqrt_value_expr(cond, &locals, &stable_names, stored.as_ref(), protected);
                if matches!(cond, Expr::Int { v: 0, .. })
                    && else_.is_none()
                    && crate::ast_dispatch::label_defs_of_stmt(then_).is_empty()
                {
                    *item = BlockItem::Stmt(Stmt::Block {
                        b: Block {
                            items: Vec::new(),
                            span: span.clone(),
                        },
                        span: span.clone(),
                    });
                }
                stored = None;
            },
            _ => stored = None,
        }
    }
}

fn sqrt_call_parts<'a>(e: &'a Expr, protected: &HashSet<String>) -> Option<(&'a Type, &'a Expr)> {
    let Expr::Call {
        callee, args, ty, ..
    } = e
    else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    if protected.contains(name.name.as_str()) {
        return None;
    }
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    if crate::libm_builtins::classify(bare)?.base != "sqrt"
        || args.len() != 1
        || args[0].ty() != *ty
        || !is_float_ty(ty)
    {
        return None;
    }
    Some((ty, &args[0]))
}

fn sqrt_lvalue_key(e: &Expr, stable_names: &HashSet<String>) -> Option<String> {
    if crate::ast::type_has_volatile(&e.ty()) {
        return None;
    }
    match e {
        Expr::Ident { name, .. } if stable_names.contains(name.name.as_str()) => {
            Some(format!("v:{}", name.name))
        },
        Expr::Index { arr, idx, .. } => {
            let Expr::Ident { name, .. } = &**arr else {
                return None;
            };
            if !stable_names.contains(name.name.as_str()) || !can_drop(idx) {
                return None;
            }
            Some(format!("v:{}[{}]", name.name, crate::const_eval::eval(idx).ok()?))
        },
        _ => None,
    }
}

fn fold_sqrt_value_expr(
    e: &mut Expr,
    locals: &HashMap<String, LogExpLocal>,
    stable_names: &HashSet<String>,
    stored: Option<&(String, Expr)>,
    protected: &HashSet<String>,
) {
    if let Some((key, value)) = stored {
        if sqrt_lvalue_key(e, stable_names).as_ref() == Some(key) && e.ty() == value.ty() {
            *e = value.clone();
            return;
        }
    }
    match e {
        Expr::Binop { op, l, r, ty, span } => {
            fold_sqrt_value_expr(l, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(r, locals, stable_names, stored, protected);
            let mut used = HashSet::new();
            let (Some(left), Some(right)) = (
                resolve_log_exp_value(l, locals, &mut used, 0),
                resolve_log_exp_value(r, locals, &mut used, 0),
            ) else {
                return;
            };
            if !used
                .iter()
                .all(|name| stable_names.contains(name) || locals.contains_key(name))
            {
                return;
            }
            if let Some(rep) = sqrt_zero_cmp(*op, &left, &right, ty, span, protected) {
                *e = rep;
            } else if let Some(rep) = self_cmp(*op, &left, &right, ty, span, true) {
                *e = rep;
            }
        },
        Expr::Unary {
            op, e: inner, span, ..
        } => {
            fold_sqrt_value_expr(inner, locals, stable_names, stored, protected);
            if *op == UnOp::Not {
                if let Expr::Int { v, .. } = inner.as_ref() {
                    let v = i128::from(*v == 0);
                    *e = Expr::Int {
                        v,
                        span: span.clone(),
                        ty: Type::Int,
                    };
                }
            }
        },
        Expr::Cast { e: inner, .. }
        | Expr::Deref { e: inner, .. }
        | Expr::Member { expr: inner, .. } => {
            fold_sqrt_value_expr(inner, locals, stable_names, stored, protected)
        },
        Expr::Index { arr, idx, .. } => {
            fold_sqrt_value_expr(arr, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(idx, locals, stable_names, stored, protected);
        },
        Expr::Comma { l, r, .. } => {
            fold_sqrt_value_expr(l, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(r, locals, stable_names, stored, protected);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            fold_sqrt_value_expr(cond, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(then_, locals, stable_names, stored, protected);
            fold_sqrt_value_expr(else_, locals, stable_names, stored, protected);
        },
        _ => {},
    }
}

fn float_zero(e: &Expr) -> bool {
    match e {
        Expr::Int { v: 0, .. } | Expr::Char { v: 0, .. } => true,
        Expr::Float { c, .. } => c.is_zero(),
        _ => false,
    }
}

fn sqrt_zero_cmp(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
    protected: &HashSet<String>,
) -> Option<Expr> {
    let (call, zero, call_on_left) = if sqrt_call_parts(l, protected).is_some() {
        (l, r, true)
    } else if sqrt_call_parts(r, protected).is_some() {
        (r, l, false)
    } else {
        return None;
    };
    if !float_zero(zero) || !can_drop(call) || !can_drop(zero) {
        return None;
    }
    let (_, arg) = sqrt_call_parts(call, protected)?;
    let constant = |v| Expr::Int {
        v,
        span: span.clone(),
        ty: ty.clone(),
    };
    let arg_cmp = |op| Expr::Binop {
        op,
        l: Box::new(arg.clone()),
        r: Box::new(zero.clone()),
        span: span.clone(),
        ty: ty.clone(),
    };
    let rep = match (op, call_on_left) {
        (BinOp::Lt, true) | (BinOp::Gt, false) => constant(0),
        (BinOp::Ge, true) | (BinOp::Le, false) => constant(1),
        (BinOp::Le, true) | (BinOp::Ge, false) | (BinOp::EqEq, _) => arg_cmp(BinOp::EqEq),
        (BinOp::Ne, _) => arg_cmp(BinOp::Ne),
        (BinOp::Gt, true) | (BinOp::Lt, false) => arg_cmp(BinOp::Gt),
        _ => return None,
    };
    Some(rep)
}

struct LogExpLocal {
    init: Expr,
    stable: bool,
}

struct LogExpFacts<'a> {
    writes: HashMap<String, Vec<Expr>>,
    addr_taken: HashSet<String>,
    incdec: HashSet<String>,
    stable_params: HashSet<String>,
    protected: &'a HashSet<String>,
}

/// `exp/log(x) CMP c` 与 `x CMP log/exp(c)` 在 fast-math 下同真值。
/// 调用先被存进局部，故只在直接声明顺序确定、对象未逃逸且未被修改时代回证明。
fn fold_log_exp_identities(
    body: &mut Block,
    params: &[crate::ast::Param],
    protected: &HashSet<String>,
) {
    let dispatch = crate::ast_dispatch::collect(body);
    if dispatch.any_asm
        || dispatch.any_nested_func
        || dispatch.any_indirect_goto
        || !dispatch.goto_targets.is_empty()
    {
        return;
    }
    let mut returns_twice = false;
    let mut has_candidate = false;
    crate::opt::walk_block_ref(body, &mut |e| {
        if let Expr::Call { callee, .. } = e {
            if let Expr::Ident { name, .. } = &**callee {
                returns_twice |= matches!(
                    name.name.as_str(),
                    "setjmp" | "_setjmp" | "sigsetjmp" | "__sigsetjmp"
                );
            }
        }
        has_candidate |= builtin_log_exp_call(e, protected);
    });
    if returns_twice || !has_candidate {
        return;
    }
    let mut writes = HashMap::new();
    let mut addr_taken = HashSet::new();
    let mut asm_mentioned = HashSet::new();
    let mut incdec = HashSet::new();
    crate::opt::scan_copy_facts_items(
        &body.items,
        &mut writes,
        &mut addr_taken,
        &mut asm_mentioned,
        &mut incdec,
    );
    let stable_params = params
        .iter()
        .filter_map(|p| {
            let name = p.name.as_ref()?;
            (!p.quals.has_non_const()
                && !crate::ast::type_has_volatile(&p.ty)
                && matches!(&p.ty, Type::Float | Type::Double | Type::LongDouble))
            .then(|| name.name.to_string())
        })
        .collect();
    let facts = LogExpFacts {
        writes,
        addr_taken,
        incdec,
        stable_params,
        protected,
    };
    fold_log_exp_items(&mut body.items, &facts);
}

fn fold_log_exp_items(items: &mut [BlockItem], facts: &LogExpFacts<'_>) {
    let mut locals = HashMap::new();
    for it in items {
        match it {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(local) = log_exp_local(v) {
                    locals.insert(v.name.name.to_string(), local);
                }
            },
            BlockItem::Stmt(Stmt::If { cond, .. }) => {
                fold_log_exp_condition(cond, &locals, facts);
            },
            _ => {},
        }
    }
}

fn log_exp_local(v: &crate::ast::VarDecl) -> Option<LogExpLocal> {
    if !matches!(&v.ty, Type::Bool | Type::Float | Type::Double | Type::LongDouble)
        || v.is_extern
        || v.is_static
        || v.is_thread_local
        || v.quals.has_non_const()
        || v.register_name.is_some()
        || v.cleanup_fn.is_some()
        || crate::ast::type_has_volatile(&v.ty)
    {
        return None;
    }
    let init = v.init.clone()?;
    let stable = can_drop(&init);
    Some(LogExpLocal { init, stable })
}

fn fold_log_exp_condition(
    cond: &mut Expr,
    locals: &HashMap<String, LogExpLocal>,
    facts: &LogExpFacts<'_>,
) {
    let Expr::Binop {
        op, l, r, ty, span, ..
    } = &*cond
    else {
        return;
    };
    if !matches!(op, BinOp::EqEq | BinOp::Ne)
        || !matches!(l.ty(), Type::Bool)
        || !matches!(r.ty(), Type::Bool)
    {
        return;
    }
    let mut used = HashSet::new();
    let (Some(left), Some(right)) = (
        resolve_log_exp_value(l, locals, &mut used, 0),
        resolve_log_exp_value(r, locals, &mut used, 0),
    ) else {
        return;
    };
    let (Some(lkey), Some(rkey)) = (
        log_exp_cmp_key(&left, facts.protected),
        log_exp_cmp_key(&right, facts.protected),
    ) else {
        return;
    };
    if lkey != rkey
        || !used.iter().all(|name| {
            (facts.stable_params.contains(name)
                || locals.get(name).is_some_and(|local| local.stable))
                && facts.writes.get(name).is_none_or(|w| w.is_empty())
                && !facts.addr_taken.contains(name)
                && !facts.incdec.contains(name)
        })
    {
        return;
    }
    let replacement = Expr::Int {
        v: if *op == BinOp::EqEq { 1 } else { 0 },
        span: span.clone(),
        ty: ty.clone(),
    };
    *cond = replacement;
}

fn resolve_log_exp_value(
    e: &Expr,
    locals: &HashMap<String, LogExpLocal>,
    used: &mut HashSet<String>,
    depth: usize,
) -> Option<Expr> {
    if depth > 16 {
        return None;
    }
    match e {
        Expr::Ident { name, .. } => {
            used.insert(name.name.to_string());
            match locals.get(name.name.as_str()) {
                Some(local) => resolve_log_exp_value(&local.init, locals, used, depth + 1),
                None => Some(e.clone()),
            }
        },
        Expr::Cast { ty, e: inner, span } => Some(Expr::Cast {
            ty: ty.clone(),
            e: Box::new(resolve_log_exp_value(inner, locals, used, depth + 1)?),
            span: span.clone(),
        }),
        Expr::Unary {
            op,
            e: inner,
            ty,
            span,
        } => Some(Expr::Unary {
            op: *op,
            e: Box::new(resolve_log_exp_value(inner, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Binop { op, l, r, ty, span } => Some(Expr::Binop {
            op: *op,
            l: Box::new(resolve_log_exp_value(l, locals, used, depth + 1)?),
            r: Box::new(resolve_log_exp_value(r, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Comma { l, r, ty, span } => Some(Expr::Comma {
            l: Box::new(resolve_log_exp_value(l, locals, used, depth + 1)?),
            r: Box::new(resolve_log_exp_value(r, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Cond {
            cond,
            then_,
            else_,
            ty,
            span,
        } => Some(Expr::Cond {
            cond: Box::new(resolve_log_exp_value(cond, locals, used, depth + 1)?),
            then_: Box::new(resolve_log_exp_value(then_, locals, used, depth + 1)?),
            else_: Box::new(resolve_log_exp_value(else_, locals, used, depth + 1)?),
            ty: ty.clone(),
            span: span.clone(),
        }),
        Expr::Call {
            callee,
            args,
            ty,
            span,
        } => {
            let mut args = args.clone();
            for arg in &mut args {
                *arg = resolve_log_exp_value(arg, locals, used, depth + 1)?;
            }
            Some(Expr::Call {
                callee: callee.clone(),
                args,
                ty: ty.clone(),
                span: span.clone(),
            })
        },
        _ => Some(e.clone()),
    }
}

fn builtin_log_exp_call(e: &Expr, protected: &HashSet<String>) -> bool {
    let Expr::Call { callee, .. } = e else {
        return false;
    };
    if !matches!(&**callee, Expr::Ident { name, .. }
        if name.name.starts_with("__builtin_") && !protected.contains(name.name.as_str()))
    {
        return false;
    }
    matches!(math_call(e), Some((base, _, _)) if matches!(base, "exp" | "exp2" | "exp10" | "log" | "log2" | "log10"))
}

fn inverse_log_exp_base(base: &str) -> Option<&'static str> {
    match base {
        "exp" => Some("log"),
        "exp2" => Some("log2"),
        "exp10" => Some("log10"),
        "log" => Some("exp"),
        "log2" => Some("exp2"),
        "log10" => Some("exp10"),
        _ => None,
    }
}

fn swap_log_exp_cmp(op: BinOp) -> Option<BinOp> {
    match op {
        BinOp::Le => Some(BinOp::Ge),
        BinOp::Ge => Some(BinOp::Le),
        _ => None,
    }
}

fn finite_float_constant(e: &Expr, ty: &Type) -> Option<(String, bool)> {
    let Expr::Float { c, ty: actual, .. } = e else {
        return None;
    };
    if actual != ty {
        return None;
    }
    let positive = match c {
        FloatConst::F32(v) if v.is_finite() => *v > 0.0,
        FloatConst::F64(v) if v.is_finite() => *v > 0.0,
        FloatConst::LongDouble(b) if crate::float80::exp_field(b) != 0x7FFF => {
            !crate::float80::sign_bit(b) && !crate::float80::is_zero(b)
        },
        _ => return None,
    };
    Some((format!("f:{c:?}"), positive))
}

fn log_exp_cmp_key(e: &Expr, protected: &HashSet<String>) -> Option<String> {
    if !can_drop(e) {
        return None;
    }
    let mut builtin_calls_only = true;
    crate::opt::walk_expr_ref(e, &mut |node| {
        if matches!(node, Expr::Call { .. }) && !builtin_log_exp_call(node, protected) {
            builtin_calls_only = false;
        }
    });
    if !builtin_calls_only {
        return None;
    }
    let Expr::Binop { op, l, r, .. } = e else {
        return None;
    };
    if !matches!(op, BinOp::Le | BinOp::Ge) || l.ty() != r.ty() || !is_float_ty(&l.ty()) {
        return None;
    }
    let (call, other, call_on_left) = if builtin_log_exp_call(l, protected) {
        (l, r, true)
    } else if builtin_log_exp_call(r, protected) {
        (r, l, false)
    } else {
        return None;
    };
    let (base, call_ty, args) = math_call(call)?;
    if args.len() != 1 || call_ty != &l.ty() || &args[0].ty() != call_ty {
        return None;
    }
    let (op, family, variable, constant) =
        match (finite_float_constant(&args[0], call_ty), finite_float_constant(other, call_ty)) {
            (Some((constant, positive)), None) => {
                if base.starts_with("log") && !positive {
                    return None;
                }
                (
                    if call_on_left { swap_log_exp_cmp(*op)? } else { *op },
                    base,
                    other.as_ref(),
                    constant,
                )
            },
            (None, Some((constant, positive))) => {
                let family = inverse_log_exp_base(base)?;
                if family.starts_with("log") && !positive {
                    return None;
                }
                (
                    if call_on_left { *op } else { swap_log_exp_cmp(*op)? },
                    family,
                    &args[0],
                    constant,
                )
            },
            _ => return None,
        };
    Some(format!(
        "{op:?}:{}:{family}:{}:{constant}",
        call_ty.identity_tag()?,
        expr_key(variable)?
    ))
}

/// 按结果类型选 pow 的裸名：power 用例的 pow 族不走 `__builtin_` 改名
///（见 rewrite_call 的 pow 特例），这里必须与另一侧手写名的改写结果一致。
fn pow_name(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::Float => Some("powf"),
        Type::Double => Some("pow"),
        Type::LongDouble => Some("powl"),
        _ => None,
    }
}

/// 实参是否 fabs 族调用（非负底的判据；`__builtin_` 前缀可有可无）。
fn is_fabs_call(e: &Expr) -> bool {
    matches!(math_call(e), Some(("fabs", _, args)) if args.len() == 1)
}

/// sqrt/cbrt 单实参调用：(callee 标识, 基名, 实参)。
fn root_call_parts(e: &Expr) -> Option<(&Expr, &'static str, &Expr)> {
    let Expr::Call { callee, args, .. } = e else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let b = crate::libm_builtins::classify(bare)?;
    if !matches!(b.base, "sqrt" | "cbrt") || args.len() != 1 {
        return None;
    }
    Some((callee.as_ref(), b.base, &args[0]))
}

/// pow 两实参调用：(callee 标识, 实参)。
fn pow_call_parts(e: &Expr) -> Option<(&Expr, &[Expr])> {
    let Expr::Call { callee, args, .. } = e else {
        return None;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return None;
    };
    let bare = name
        .name
        .strip_prefix("__builtin_")
        .unwrap_or(name.name.as_str());
    let b = crate::libm_builtins::classify(bare)?;
    if b.base != "pow" || args.len() != 2 {
        return None;
    }
    Some((callee.as_ref(), args.as_slice()))
}

/// 构造 `pow*(x, y)` 调用（裸名，与用例手写 pow 的改写结果一致）。
fn build_pow_call(
    name: &str,
    x: Expr,
    y: Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Expr {
    let sp = span.clone();
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: crate::ast::Ident {
                name: name.to_string().into(),
                span: sp.clone(),
            },
            span: sp.clone(),
            ty: Type::Int,
        }),
        args: vec![x, y],
        span: sp,
        ty: ty.clone(),
    }
}

/// `pow(x, 1/(n1*n2))`：指数保持「浮点 1 除以整数乘式」的骨架，
/// 与用例右侧 `1.0/(N1*N2)` 逐节点同构（常量折叠前比较结构键）。
fn build_pow_root_root(
    n1: i128,
    n2: i128,
    x: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    let name = pow_name(ty)?;
    let sp = span.clone();
    let one = match ty {
        Type::Float => FloatConst::F32(1.0),
        Type::Double => FloatConst::F64(1.0),
        Type::LongDouble => FloatConst::LongDouble(crate::float80::from_f64(1.0)),
        _ => return None,
    };
    let denom = Expr::Binop {
        op: BinOp::Mul,
        l: Box::new(Expr::Int {
            v: n1,
            span: sp.clone(),
            ty: Type::Int,
        }),
        r: Box::new(Expr::Int {
            v: n2,
            span: sp.clone(),
            ty: Type::Int,
        }),
        span: sp.clone(),
        ty: Type::Int,
    };
    let exp = Expr::Binop {
        op: BinOp::Div,
        l: Box::new(Expr::Float {
            c: one,
            span: sp.clone(),
            ty: ty.clone(),
        }),
        r: Box::new(denom),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(build_pow_call(name, x.clone(), exp, ty, span))
}

/// `pow(x, y/n)`：指数保持「变量除以整数字面量」形态（用例 `d2/N`）。
fn build_pow_div(
    x: &Expr,
    y: &Expr,
    n: i128,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    let name = pow_name(ty)?;
    let sp = span.clone();
    let exp = Expr::Binop {
        op: BinOp::Div,
        l: Box::new(y.clone()),
        r: Box::new(Expr::Int {
            v: n,
            span: sp.clone(),
            ty: Type::Int,
        }),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(build_pow_call(name, x.clone(), exp, ty, span))
}

/// `pow(x, y*z)`（用例 `d2*d3`）。
fn build_pow_mul(
    x: &Expr,
    y: &Expr,
    z: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    let name = pow_name(ty)?;
    let sp = span.clone();
    let exp = Expr::Binop {
        op: BinOp::Mul,
        l: Box::new(y.clone()),
        r: Box::new(z.clone()),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(build_pow_call(name, x.clone(), exp, ty, span))
}

/// sqrt/cbrt 调用上的组合重写（root(root)、root(pow)）。
fn root_fold(
    base: &str,
    args: &[Expr],
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if args.len() != 1 {
        return None;
    }
    let n = match base {
        "sqrt" => 2,
        "cbrt" => 3,
        _ => return None,
    };
    let x = &args[0];
    // root1(root2(x)) -> pow(x, 1/(n1*n2))；cbrt(cbrt) 只有非负底成立。
    if let Some((_, inner, iarg)) = root_call_parts(x) {
        let m = if inner == "sqrt" { 2 } else { 3 };
        if n == 2 || m == 2 || is_fabs_call(iarg) {
            return build_pow_root_root(n, m, iarg, ty, span);
        }
    }
    // root(pow(x, y)) -> pow(x, y/n)：实数幂只对非负底成立。
    if let Some((_, pargs)) = pow_call_parts(x) {
        if is_fabs_call(&pargs[0]) {
            return build_pow_div(&pargs[0], &pargs[1], n, ty, span);
        }
    }
    None
}

/// pow 调用上的组合重写（pow(root)、pow(pow)）。
fn pow_fold(args: &[Expr], ty: &Type, span: &crate::diagnostics::Span) -> Option<Expr> {
    if args.len() != 2 {
        return None;
    }
    let (base_expr, y) = (&args[0], &args[1]);
    // pow(root(x), y) -> pow(x, y/n)；cbrt 版只有非负底成立。
    if let Some((_, inner, iarg)) = root_call_parts(base_expr) {
        let n = if inner == "sqrt" { 2 } else { 3 };
        if n == 2 || is_fabs_call(iarg) {
            return build_pow_div(iarg, y, n, ty, span);
        }
    }
    // pow(pow(x, y), z) -> pow(x, y*z)：同样要求非负底。
    if let Some((_, pargs)) = pow_call_parts(base_expr) {
        if is_fabs_call(&pargs[0]) {
            return build_pow_mul(&pargs[0], &pargs[1], y, ty, span);
        }
    }
    None
}

/// `root(a)*root(b) -> root(a*b)`：两因子必须是同名 root 调用。
fn root_mul_fold(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if op != BinOp::Mul {
        return None;
    }
    let (lc, lb, la) = root_call_parts(l)?;
    let (rc, rb, ra) = root_call_parts(r)?;
    if lb != rb || callee_name(lc)? != callee_name(rc)? {
        return None;
    }
    let sp = span.clone();
    let prod = Expr::Binop {
        op: BinOp::Mul,
        l: Box::new(la.clone()),
        r: Box::new(ra.clone()),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(Expr::Call {
        callee: Box::new(lc.clone()),
        args: vec![prod],
        span: sp,
        ty: ty.clone(),
    })
}

/// `pow(a,b)*pow(a,c) -> pow(a,b+c)`：底数结构相同且纯读才能合并求值。
fn pow_mul_fold(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    ty: &Type,
    span: &crate::diagnostics::Span,
) -> Option<Expr> {
    if op != BinOp::Mul {
        return None;
    }
    let (lc, la) = pow_call_parts(l)?;
    let (rc, ra) = pow_call_parts(r)?;
    if callee_name(lc)? != callee_name(rc)? {
        return None;
    }
    if expr_key(&la[0])? != expr_key(&ra[0])? || !can_drop(&la[0]) {
        return None;
    }
    let sp = span.clone();
    let sum = Expr::Binop {
        op: BinOp::Add,
        l: Box::new(la[1].clone()),
        r: Box::new(ra[1].clone()),
        span: sp.clone(),
        ty: ty.clone(),
    };
    Some(Expr::Call {
        callee: Box::new(lc.clone()),
        args: vec![la[0].clone(), sum],
        span: sp,
        ty: ty.clone(),
    })
}

/// 直调标识符的名字（非 Ident 返回 None）。
fn callee_name(callee: &Expr) -> Option<&str> {
    match callee {
        Expr::Ident { name, .. } => Some(name.name.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Ident;
    use crate::diagnostics::Span;

    fn id(name: &str, ty: Type) -> Expr {
        let sp = Span::point("t", 1, 1);
        Expr::Ident {
            name: Ident {
                name: name.to_string().into(),
                span: sp.clone(),
            },
            span: sp,
            ty,
        }
    }

    fn round_call(name: &str, arg: Expr, ty: Type) -> Expr {
        let sp = Span::point("t", 1, 1);
        Expr::Call {
            callee: Box::new(Expr::Ident {
                name: Ident {
                    name: name.to_string().into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: Type::Int,
            }),
            args: vec![arg],
            span: sp,
            ty,
        }
    }

    fn cast(ty: Type, e: Expr) -> Expr {
        let sp = Span::point("t", 1, 1);
        Expr::Cast {
            ty,
            e: Box::new(e),
            span: sp,
        }
    }

    fn folds(call: &Expr, other: &Expr) -> bool {
        fold_integral_cmp(BinOp::Ne, call, other, &Type::Int, &Span::point("t", 1, 1)).is_some()
    }

    #[test]
    fn rounding_identity_on_int_arg() {
        let i1 = id("i1", Type::Int);
        // CHECK_FN 形态：取整调用与实参比较（ceilf 的实参经隐式 Float 转换）。
        assert!(folds(&round_call("__builtin_ceil", i1.clone(), Type::Double), &i1));
        assert!(folds(&round_call("__builtin_ceilf", i1.clone(), Type::Float), &i1));
        assert!(folds(&round_call("__builtin_ceill", i1.clone(), Type::LongDouble), &i1));
        // CHECK_FN_RET 形态：另一侧是 (RET)(FP)i1 显式转换链。
        assert!(folds(&round_call("__builtin_lround", i1.clone(), Type::Long), &i1));
        assert!(folds(
            &round_call("__builtin_lroundf", i1.clone(), Type::Long),
            &cast(Type::Long, cast(Type::Float, i1.clone()))
        ));
        assert!(folds(
            &round_call("__builtin_lroundl", i1.clone(), Type::Long),
            &cast(Type::Long, cast(Type::LongDouble, i1.clone()))
        ));
    }

    #[test]
    fn rounding_lroundf_wide_arg_not_folded() {
        // lroundf 的实参超出 f32 精确整数范围时，先转 float 会改变值，
        // `lroundf(i1) != i1` 不是恒等。
        let i1 = id("i1", Type::Int);
        assert!(!folds(&round_call("__builtin_lroundf", i1.clone(), Type::Long), &i1));
    }

    #[test]
    fn rounding_lroundl_fabs_arg() {
        // CHECK_EXPR(fabs(i1)) 的 lroundl 侧：实参是内建调用。
        let i1 = id("i1", Type::Int);
        let fabs = round_call("__builtin_fabs", i1.clone(), Type::Double);
        let call = round_call("__builtin_lroundl", fabs.clone(), Type::Long);
        let other = cast(Type::Long, cast(Type::LongDouble, fabs.clone()));
        assert!(is_rounding_call(&call));
        let param = rounding_param_ty(&call).unwrap();
        assert_eq!(param, Type::LongDouble);
        let common = Type::Long.common_real_type(&other.ty());
        assert_eq!(common, Type::Long);
        assert!(int_valued(&fabs).is_some());
        assert!(int_valued(&other).is_some());
        assert!(can_drop(&call));
        assert!(can_drop(&other));
        assert!(int_valued_cmp_equal(&fabs, &param, &other, &common));
        assert!(folds(&call, &other));
    }

    #[test]
    fn rounding_non_integral_not_folded() {
        // 实参不是整值：不折。
        let xf = id("xf", Type::Float);
        assert!(!folds(&round_call("__builtin_ceilf", xf.clone(), Type::Float), &xf));
    }

    // ---- isinf_sign 展开与整数布尔化化简 ----

    fn int_lit(v: i128) -> Expr {
        Expr::Int {
            v,
            span: Span::point("t", 1, 1),
            ty: Type::Int,
        }
    }

    fn cond(c: Expr, t: Expr, e: Expr, ty: Type) -> Expr {
        Expr::Cond {
            cond: Box::new(c),
            then_: Box::new(t),
            else_: Box::new(e),
            span: Span::point("t", 1, 1),
            ty,
        }
    }

    fn is_call(e: &Expr, name: &str) -> bool {
        matches!(e, Expr::Call { callee, .. }
            if matches!(&**callee, Expr::Ident { name: n, .. } if n.name == name))
    }

    #[test]
    fn isinf_sign_expands_to_isinf_signbit_cond() {
        // isinf_sign(xf) 展开为 isinf(xf) ? (signbit(xf) ? -1 : 1) : 0。
        let xf = id("xf", Type::Double);
        let e = expand_isinf_sign(&[xf], &Type::Int, &Span::point("t", 1, 1)).unwrap();
        let Expr::Cond {
            cond: outer_c,
            then_,
            else_,
            ..
        } = &e
        else {
            panic!("expect Cond")
        };
        assert!(is_call(outer_c, "__builtin_isinf"));
        assert!(matches!(&**else_, Expr::Int { v: 0, .. }));
        let Expr::Cond {
            cond: inner_c,
            then_: neg,
            else_: pos,
            ..
        } = &**then_
        else {
            panic!("expect nested Cond")
        };
        assert!(is_call(inner_c, "__builtin_signbit"));
        assert!(matches!(&**neg, Expr::Unary { op: UnOp::Neg, .. }));
        assert!(matches!(&**pos, Expr::Int { v: 1, .. }));
    }

    #[test]
    fn isinf_sign_side_effect_arg_not_expanded() {
        // 实参有副作用时不能展开：展开会把实参求值两次。
        let xf = id("xf", Type::Double);
        let inc = Expr::PreInc {
            e: Box::new(xf),
            span: Span::point("t", 1, 1),
            ty: Type::Double,
        };
        assert!(expand_isinf_sign(&[inc], &Type::Int, &Span::point("t", 1, 1)).is_none());
    }

    #[test]
    fn bool_context_cond_folds() {
        // (c ? 1 : 0) != 0 -> c != 0；(_Bool)(c ? 1 : 0) -> c != 0；
        // (c ? 1 : 0) ? a : b -> c ? a : b。
        let c = id("c", Type::Int);
        let b = cond(c.clone(), int_lit(1), int_lit(0), Type::Int);
        let z = int_lit(0);
        let r = cond_bool_cmp(BinOp::Ne, &b, &z, &Span::point("t", 1, 1)).unwrap();
        assert!(matches!(&r, Expr::Binop { op: BinOp::Ne, l, .. }
            if matches!(&**l, Expr::Ident { name, .. } if name.name == "c")));
        let r = bool_cast_cond(&Type::Bool, &b, &Span::point("t", 1, 1)).unwrap();
        assert!(matches!(&r, Expr::Binop { op: BinOp::Ne, l, .. }
            if matches!(&**l, Expr::Ident { name, .. } if name.name == "c")));
        let outer = cond(b, int_lit(5), int_lit(6), Type::Int);
        let Expr::Cond {
            cond: oc,
            then_,
            else_,
            span,
            ty,
        } = &outer
        else {
            panic!("expect Cond")
        };
        let r = flatten_cond_bool(oc, then_, else_, span, ty).unwrap();
        assert!(matches!(&r, Expr::Cond { cond, .. }
            if matches!(&**cond, Expr::Ident { name, .. } if name.name == "c")));
        // 非零分支不恒真（`c ? x : 0 == 0` 形态）时不化简。
        let b2 = cond(c, id("x", Type::Int), int_lit(0), Type::Int);
        assert!(cond_bool_cmp(BinOp::Ne, &b2, &z, &Span::point("t", 1, 1)).is_none());
    }

    #[test]
    fn same_shape_int_cmp_folds() {
        // (isinf(x) ? -1 : 1) == (isinf(x) ? -1 : 1) 折成常量。
        let xf = id("xf", Type::Double);
        let neg = Expr::Unary {
            op: UnOp::Neg,
            e: Box::new(int_lit(1)),
            span: Span::point("t", 1, 1),
            ty: Type::Int,
        };
        let v =
            cond(round_call("__builtin_isinf", xf.clone(), Type::Int), neg, int_lit(1), Type::Int);
        let sp = Span::point("t", 1, 1);
        assert!(matches!(
            self_cmp(BinOp::Ne, &v, &v, &Type::Int, &sp, false),
            Some(Expr::Int { v: 0, .. })
        ));
        assert!(matches!(
            self_cmp(BinOp::EqEq, &v, &v, &Type::Int, &sp, false),
            Some(Expr::Int { v: 1, .. })
        ));
        // 浮点结果的三元比较不折。
        let fv = cond(
            round_call("__builtin_isinf", xf, Type::Int),
            id("a", Type::Double),
            id("b", Type::Double),
            Type::Double,
        );
        assert!(self_cmp(BinOp::Ne, &fv, &fv, &Type::Int, &sp, false).is_none());
    }

    // ---- power 代数规范化 ----

    fn pw_call(name: &str, x: Expr, y: Expr, ty: Type) -> Expr {
        let sp = Span::point("t", 1, 1);
        Expr::Call {
            callee: Box::new(Expr::Ident {
                name: Ident {
                    name: name.to_string().into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: Type::Int,
            }),
            args: vec![x, y],
            span: sp,
            ty,
        }
    }

    fn fabs_of(x: Expr) -> Expr {
        round_call("fabs", x, Type::Double)
    }

    #[test]
    fn power_root_root_fold() {
        let d1 = id("d1", Type::Double);
        let sp = Span::point("t", 1, 1);
        // sqrt(sqrt(x)) / sqrt(cbrt(x)) / cbrt(sqrt(x)) 都折成 pow。
        for (out, inn) in [("sqrt", "sqrt"), ("sqrt", "cbrt"), ("cbrt", "sqrt")] {
            let e =
                root_fold(out, &[round_call(inn, d1.clone(), Type::Double)], &Type::Double, &sp)
                    .unwrap();
            assert!(matches!(&e, Expr::Call { callee, args, .. }
                if matches!(&**callee, Expr::Ident { name, .. } if name.name == "pow")
                    && args.len() == 2));
        }
        // cbrt(cbrt(x)) 对负底不成立，只有 fabs 底才折。
        let cc = round_call("cbrt", d1.clone(), Type::Double);
        assert!(root_fold(
            "cbrt",
            &[round_call("cbrt", cc.clone(), Type::Double)],
            &Type::Double,
            &sp
        )
        .is_none());
        let ccf = round_call("cbrt", fabs_of(d1.clone()), Type::Double);
        assert!(root_fold("cbrt", &[ccf], &Type::Double, &sp).is_some());
    }

    #[test]
    fn power_pow_fold() {
        let d1 = id("d1", Type::Double);
        let d2 = id("d2", Type::Double);
        let d3 = id("d3", Type::Double);
        let sp = Span::point("t", 1, 1);
        // pow(root(x), y) -> pow(x, y/n)；cbrt 非 fabs 底拒绝。
        let e = pow_fold(
            &[round_call("sqrt", d1.clone(), Type::Double), d2.clone()],
            &Type::Double,
            &sp,
        )
        .unwrap();
        assert!(matches!(&e, Expr::Call { args, .. }
            if matches!(&args[1], Expr::Binop { op: BinOp::Div, .. })));
        assert!(pow_fold(
            &[round_call("cbrt", d1.clone(), Type::Double), d2.clone()],
            &Type::Double,
            &sp
        )
        .is_none());
        assert!(pow_fold(
            &[
                round_call("cbrt", fabs_of(d1.clone()), Type::Double),
                d2.clone()
            ],
            &Type::Double,
            &sp
        )
        .is_some());
        // pow(pow(fabs(x), y), z) -> pow(fabs(x), y*z)；非 fabs 底拒绝。
        let inner = pw_call("pow", fabs_of(d1.clone()), d2.clone(), Type::Double);
        assert!(pow_fold(&[inner, d3.clone()], &Type::Double, &sp).is_some());
        let inner2 = pw_call("pow", d1.clone(), d2.clone(), Type::Double);
        assert!(pow_fold(&[inner2, d3.clone()], &Type::Double, &sp).is_none());
    }

    #[test]
    fn power_mul_fold() {
        let d1 = id("d1", Type::Double);
        let d2 = id("d2", Type::Double);
        let d3 = id("d3", Type::Double);
        let sp = Span::point("t", 1, 1);
        // root(a)*root(b) -> root(a*b)：不同 root 族不合并。
        let ls = round_call("sqrt", d1.clone(), Type::Double);
        let rs = round_call("sqrt", d2.clone(), Type::Double);
        assert!(root_mul_fold(BinOp::Mul, &ls, &rs, &Type::Double, &sp).is_some());
        let rc = round_call("cbrt", d2.clone(), Type::Double);
        assert!(root_mul_fold(BinOp::Mul, &ls, &rc, &Type::Double, &sp).is_none());
        // pow(a,b)*pow(a,c) -> pow(a,b+c)：底数不同不合并。
        let p1 = pw_call("pow", d1.clone(), d2.clone(), Type::Double);
        let p2 = pw_call("pow", d1.clone(), d3.clone(), Type::Double);
        let p3 = pw_call("pow", id("e1", Type::Double), d3.clone(), Type::Double);
        assert!(pow_mul_fold(BinOp::Mul, &p1, &p2, &Type::Double, &sp).is_some());
        assert!(pow_mul_fold(BinOp::Mul, &p1, &p3, &Type::Double, &sp).is_none());
    }

    #[test]
    fn float_self_cmp_needs_fast_math() {
        // 浮点 `A != A` 只有 -ffast-math（无 NaN 假设）下才能折。
        let v = pw_call("pow", id("d1", Type::Double), id("d2", Type::Double), Type::Double);
        let sp = Span::point("t", 1, 1);
        assert!(matches!(
            self_cmp(BinOp::Ne, &v, &v, &Type::Int, &sp, true),
            Some(Expr::Int { v: 0, .. })
        ));
        assert!(self_cmp(BinOp::Ne, &v, &v, &Type::Int, &sp, false).is_none());
    }
}
