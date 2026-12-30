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
                // 原型不符时也保留原名，避免常量实参在 MIR 之前就被折叠。
                let incompatible = crate::libm_builtins::inline_math_signature(&f.name.name)
                    .is_some_and(|(ty, arity)| {
                        f.is_variadic
                            || f.ret_ty != ty
                            || f.params.len() != arity
                            || f.params.iter().any(|p| p.ty != ty)
                    });
                if (f.body.is_some() && !f.is_weak) || incompatible {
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
    // docs/design/alloc-arena-interning-plan.md §8.11）。增删量是每函数自己的局部名，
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
