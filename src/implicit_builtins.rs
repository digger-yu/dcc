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

use std::collections::HashSet;

use crate::ast::{
    Block, BlockItem, Decl, Designator, Expr, FloatConst, InitItem, Program, Stmt, Type,
};

/// 把整个程序里的隐式数学调用改写为 `__builtin_*`，并做 pow 恒等化简。
pub fn rewrite(prog: &mut Program) {
    // 有定义的函数名与全局变量名：TU 里存在同名对象时不做内建改写。
    let mut globals = HashSet::new();
    for d in &prog.decls {
        match d {
            Decl::Func(f) => {
                if f.body.is_some() {
                    globals.insert(f.name.name.clone());
                }
            },
            Decl::Var(v) => {
                globals.insert(v.name.name.clone());
            },
            _ => {},
        }
    }
    for d in &mut prog.decls {
        match d {
            Decl::Func(f) => {
                // 局部保护集按函数构造: 形参 + 体内声明。用 TU 全局集会过度
                // 保护（另一个函数里叫 sqrt 的参数会挡住本函数的改写）。
                let mut local = HashSet::new();
                for p in &f.params {
                    if let Some(n) = &p.name {
                        local.insert(n.name.clone());
                    }
                }
                if let Some(body) = &mut f.body {
                    collect_block(body, &mut local);
                    let mut prot = globals.clone();
                    prot.extend(local);
                    rewrite_block(body, &prot);
                }
            },
            Decl::Var(v) => {
                if let Some(init) = &mut v.init {
                    rewrite_expr(init, &globals);
                }
            },
            Decl::GlobalAsm {
                outputs, inputs, ..
            } => {
                for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                    rewrite_expr(e, &globals);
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
            out.insert(v.name.name.clone());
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
        Stmt::AsmGoto {
            outputs, inputs, ..
        } => {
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
        Expr::AsmExpr {
            outputs, inputs, ..
        } => {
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
        Expr::Offsetof { indices, .. } => {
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

fn rewrite_block(b: &mut Block, prot: &HashSet<String>) {
    for it in &mut b.items {
        match it {
            BlockItem::Stmt(s) => rewrite_stmt(s, prot),
            BlockItem::Decl(d) => rewrite_decl(d, prot),
        }
    }
}

fn rewrite_decl(d: &mut Decl, prot: &HashSet<String>) {
    match d {
        Decl::Var(v) => {
            if let Some(init) = &mut v.init {
                rewrite_expr(init, prot);
            }
        },
        Decl::Func(f) => {
            if let Some(b) = &mut f.body {
                rewrite_block(b, prot);
            }
        },
        Decl::GlobalAsm {
            outputs, inputs, ..
        } => {
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                rewrite_expr(e, prot);
            }
        },
        _ => {},
    }
}

fn rewrite_stmt(s: &mut Stmt, prot: &HashSet<String>) {
    match s {
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                rewrite_expr(e, prot);
            }
        },
        Stmt::Expr { e, .. } => rewrite_expr(e, prot),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            rewrite_expr(cond, prot);
            rewrite_stmt(then_, prot);
            if let Some(e) = else_ {
                rewrite_stmt(e, prot);
            }
        },
        Stmt::While { cond, body, .. } => {
            rewrite_expr(cond, prot);
            rewrite_stmt(body, prot);
        },
        Stmt::Do { body, cond, .. } => {
            rewrite_stmt(body, prot);
            rewrite_expr(cond, prot);
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                rewrite_stmt(i, prot);
            }
            if let Some(e) = cond {
                rewrite_expr(e, prot);
            }
            if let Some(e) = step {
                rewrite_expr(e, prot);
            }
            rewrite_stmt(body, prot);
        },
        Stmt::Block { b, .. } => rewrite_block(b, prot),
        Stmt::GotoIndirect { expr, .. } => rewrite_expr(expr, prot),
        Stmt::Label { stmt, .. } => rewrite_stmt(stmt, prot),
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            rewrite_expr(expr, prot);
            for it in prelude.iter_mut() {
                match it {
                    BlockItem::Stmt(s) => rewrite_stmt(s, prot),
                    BlockItem::Decl(d) => rewrite_decl(d, prot),
                }
            }
            for c in cases {
                if let Some(v) = &mut c.val {
                    rewrite_expr(v, prot);
                }
                if let Some(v) = &mut c.range_end {
                    rewrite_expr(v, prot);
                }
                rewrite_block(&mut c.body, prot);
            }
        },
        Stmt::AsmGoto {
            outputs, inputs, ..
        } => {
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                rewrite_expr(e, prot);
            }
        },
        Stmt::Invoke { call, .. } => rewrite_stmt(call, prot),
        Stmt::EhLandingPad {
            object, selector, ..
        } => {
            rewrite_expr(object, prot);
            rewrite_expr(selector, prot);
        },
        Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Goto { .. }
        | Stmt::Fallthrough { .. } => {},
    }
}

fn rewrite_expr(e: &mut Expr, prot: &HashSet<String>) {
    match e {
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            rewrite_expr(l, prot);
            rewrite_expr(r, prot);
        },
        Expr::Index { arr, idx, .. } => {
            rewrite_expr(arr, prot);
            rewrite_expr(idx, prot);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            rewrite_expr(cond, prot);
            rewrite_expr(then_, prot);
            rewrite_expr(else_, prot);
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
        | Expr::VaArg { ap: e, .. } => rewrite_expr(e, prot),
        Expr::Call { callee, args, .. } => {
            rewrite_expr(callee, prot);
            for a in args.iter_mut() {
                rewrite_expr(a, prot);
            }
        },
        Expr::AsmExpr {
            outputs, inputs, ..
        } => {
            for e in outputs.iter_mut().chain(inputs.iter_mut()) {
                rewrite_expr(e, prot);
            }
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits.iter_mut() {
                match it {
                    InitItem::Expr(x) => rewrite_expr(x, prot),
                    InitItem::Designated { designator, value } => {
                        rewrite_designator(designator, prot);
                        rewrite_expr(value, prot);
                    },
                }
            }
        },
        Expr::StmtExpr { block, .. } => rewrite_block(block, prot),
        Expr::Offsetof { indices, .. } => {
            for x in indices.iter_mut() {
                rewrite_expr(x, prot);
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
    // 子表达式都已处理完，再处理自身（后序）。
    rewrite_call(e, prot);
}

fn rewrite_designator(d: &mut Designator, prot: &HashSet<String>) {
    match d {
        Designator::Index(e) => rewrite_expr(e, prot),
        Designator::Range(a, b) => {
            rewrite_expr(a, prot);
            rewrite_expr(b, prot);
        },
        Designator::Chain(v) => {
            for d in v {
                rewrite_designator(d, prot);
            }
        },
        Designator::Field(_) => {},
    }
}

// ---------------------------------------------------------------------------
// Call 节点：pow 恒等 + 名字改写
// ---------------------------------------------------------------------------

fn rewrite_call(e: &mut Expr, prot: &HashSet<String>) {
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
            if b.base == "pow" {
                replacement = pow_identity(args, ty).map(|c| Expr::Float {
                    c,
                    span: span.clone(),
                    ty: ty.clone(),
                });
            } else if matches!(b.base, "ldexp" | "scalbn" | "scalbln") {
                replacement = ldexp_identity(args, ty).map(|f| match f {
                    LdexpFold::Const(c) => Expr::Float {
                        c,
                        span: span.clone(),
                        ty: ty.clone(),
                    },
                    LdexpFold::Arg0 => args[0].clone(),
                });
            }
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
    if name.name.starts_with("__builtin_") || prot.contains(&name.name) {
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
        name.name = format!("__builtin_{}", name.name);
    }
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
