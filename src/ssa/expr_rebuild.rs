// src/ssa/expr_rebuild.rs - SSA→AST 的表达式重建与类型推导
//
// 放什么: 单条指令→表达式的翻译 (`inst_to_expr{,_resolved}`/`operand_to_expr`/
//   `resolve_operand`/`ssa_ident_expr`)、使用计数 (`collect_op_uses{,_op}`/`op_count_in_*`)
//   与类型推导判据。
// 不放什么: 控制流重建 (`rebuild_block`/`rebuild_bb`/`rebuild_cycle` 等在 `rebuild.rs`)。
// 类型推导判据 (`infer_binop_type`/`store_pointee_ty`/`addr_of_ty`/`unary_result_ty`/
//   `int_const_ty`) 在本文件唯一, 不要在 `rebuild.rs` 复制一份。

use crate::ast::TyBox;
use std::collections::{HashMap, HashSet};

use crate::ast::{BinOp, Expr, QualType, Type, UnOp};
use crate::diagnostics::Span;

use crate::ssa::ir::{Function, InstKind, Operand, SsaVar};

/// SSA 变量 → AST `Ident` 的唯一出口。重建的多条路径共用一份构造，避免各自漂移。
///
/// 注意：这里**不能**给数组类型的临时值做「衰减成指针」的改写。试过，错的：同一个
/// 「数组类型的 SSA 值」在本 IR 里有两种存储语义（子对象的别名，与住在自己槽里的
/// 聚合），按类型一刀切会让 `may_alias.c` 在 -O2 段错误。正确的修在 GVN 侧（
/// `val_key` 不给数组类型结果编号），见那里的根因说明。
fn ssa_ident_expr(name: &str, v: &SsaVar) -> Expr {
    Expr::Ident {
        name: crate::ast::Ident {
            name: name.to_string().into(),
            span: v.span.clone(),
        },
        span: v.span.clone(),
        ty: v.ty.clone(),
    }
}

/// 解析操作数: 先查 subst 内联映射, 再回退到基础名。
pub(super) fn resolve_operand(
    o: &Operand,
    env: &HashMap<String, SsaVar>,
    subst: &HashMap<String, Option<Expr>>,
    func: &Function,
) -> Expr {
    match o {
        Operand::Var(v) => {
            let ssa_name = v.name();
            if let Some(Some(expr)) = subst.get(&ssa_name) {
                return expr.clone();
            }
            // 非内联: 用该版本在 AST 里的局部名（同基名的版本被分了
            // 不同的家时，它们不再塌缩成同一个变量）。没分裂时就是基名。
            if let Some(found) = env.get(&ssa_name) {
                ssa_ident_expr(&func.local_splits.ast_name(found), v)
            } else {
                ssa_ident_expr(&func.local_splits.ast_name(v), v)
            }
        },
        _ => operand_to_expr(o, env, func),
    }
}

/// 整数常量的 AST 类型: 与 C++ 字面量类型推导共用 [`crate::cpp::const_text::int_literal_rank_bits`]
/// 这一份真源 (秩 32 → `Int`, 秩 64 → 64 位整型)。
///
/// 这是**只能猜时的兜底** (无后缀十进制常量的量级规则): 字面量真实类型存
/// 在 [`crate::ssa::ir::Function::const_int_tys`] 里, 优先走 [`int_const_ty_for`]。
/// 此处额外修掉一处「谎报类型」: 旧写法对所有 ≥2^32 的值一律写 `long long`,
/// 而 ≥2^63 的值 **根本装不下** `long long` —— 节点携带一个表示不了自己值的有符号
/// 类型, 下游就把它当负数参与有符号比较。超出 64 位有符号范围时给能装下它的类型。
pub(super) fn int_const_ty(v: i128) -> Type {
    match crate::cpp::const_text::int_literal_rank_bits(v) {
        32 => Type::Int,
        _ if v >= i64::MIN as i128 && v <= i64::MAX as i128 => Type::LongLong,
        _ if v > i64::MAX as i128 && v <= u64::MAX as i128 => Type::ULongLong,
        _ => Type::Int128,
    }
}

/// SSA 整数常量的重建类型唯一入口: 先读前端写下的**字面量类型**, 命中不了
/// (常量由求值产生、或同值异型有歧义) 才回落到 [`int_const_ty`] 的量级阶梯。
///
/// 为何不能只靠阶梯: `0xffffffffUL` 与 `4294967295LL` 是同一个值, 阶梯只能给出一个
/// 答案, 而无符号性恰恰是两者唯一有语义差别的部分 (丢它 ⇒ 无符号比较编成有符号条件码)。
pub(super) fn int_const_ty_for(func: &Function, v: i128) -> Type {
    func.const_int_ty(v).unwrap_or_else(|| int_const_ty(v))
}

/// 把重建出的**裸整常量**操作数的类型换成前端记下的原始类型。
///
/// 只对 `Expr::Int` 生效：其它形状（`Ident` / `Cast` / 嵌套 `Binop`）本身就带着
/// 类型，它们不是被 `Operand::Int` 抹掉的那一类，不应被重写。也不改值 ——
/// 这里修的是「这个常量在 C 里是什么类型」，而不是「它等于多少」。
fn restore_int_operand_ty(e: &mut Expr, ty: &Type) {
    if let Expr::Int { ty: got, .. } = e {
        *got = ty.clone();
    }
}

/// 是否是「用整数类型表示的零」。builder 的 Copy 恒等式统一记作 `x + 0`；
/// 重建的 `restore_int_operand_ty` 可能把裸零刷成任意整型（UInt/Long 等），
/// 这里只看值和「是不是整型」，不要求具体宽度。
fn is_zero_int_expr(e: &Expr) -> bool {
    matches!(e, Expr::Int { v: 0, ty, .. } if ty.is_int() || ty.is_ptr())
}

/// SSA 重建时修正基址表达式的类型。
///
/// 契约 (`obj_ty` 的**唯一**定义, 见 `src/ssa/ir.rs` 的 `Member*{obj_ty}`): `obj_ty`
/// 必须是**基址操作数自身的类型** —— 点访问是类/数组类型, 箭头访问是 `Ptr(类)`。
/// 因此这里对 `is_arrow` 同样写回、**不得**加 `if *is_arrow` 守卫: SSA 变量会被简化
/// 掉指针类型 (`arr[i]->f` 的基址在 -O2 落成 `Int`/`Ptr(Int)`), 少了这次写回语义层的
/// 箭头臂就认不出「基址是指针」, 读写整体搬进帧临时 (实测
/// `arrow_on_array_member_keeps_field_type_matches_gcc` 读出栈地址字节)。
/// 写回对诚实的 `obj_ty` 是幂等的类型修复; 生产端 (`src/ssa/build.rs`、
/// `src/ssa/lower.rs`、`src/cpp/lower_ir.rs::arrow_member_obj_ty`) 交回类类型时,
/// 同一处写回会把指针钉成类, `src/semantics.rs` 的箭头臂于是取存放指针的那个槽的
/// **地址**而不是指针值 —— `p->v[i]` 全部落在指针变量自己的帧位上 (实测 m136)。
fn set_expr_ty_if_compatible(expr: &mut Expr, desired_ty: &Type) {
    // 只对 Ident / Deref 等叶子节点修正类型; 复杂表达式保留其计算类型
    match expr {
        Expr::Ident { ty, .. } => {
            *ty = desired_ty.clone();
        },
        Expr::Deref { ty, .. } => {
            *ty = desired_ty.clone();
        },
        _ => {},
    }
}

/// 从两个操作数推导 BinOp 的结果类型
pub(super) fn infer_binop_type(op: &BinOp, l: &Expr, r: &Expr) -> Type {
    let lt = l.ty();
    let rt = r.ty();
    // 指针算术: `ptr ± int` 的结果仍是该指针类型 (C11 6.5.6)。
    // 必须在这里保留, 否则下游 x86_64 codegen 会按 `Type::Int`(4 字节)
    // 对加法结果做 movslq 截断, 把 64 位地址的高 32 位丢掉
    // (栈地址 0x7ffd_XXXX_XXXX 被截成 0xFFFFFFFF_xxxx, 直接段错误)。
    if matches!(op, BinOp::Add | BinOp::Sub) {
        // `Type::Func` 也算指针类: 函数名作右值时会衰减成函数指针
        // (C11 6.3.2.1/4)。遗这里不得把结果类型回退成 `Int`: SSA 重建里「把值拷进
        // 变量」的 copy 形态就是 `fn + 0`, 不保留指针就得到 32 位截断的地址
        // (实测 -O2 下 `int (*fn)(...) = printf;` 存进 0xffffffffd8e60100,
        // 而真实值是 0x7f... —— 动态库函数地址全部错高位)。
        let is_ptr = |t: &Type| matches!(t, Type::Ptr(_) | Type::Array(_, _) | Type::Func(..));
        let decay = |t: &Type| -> Type {
            match t {
                Type::Func(..) => Type::Ptr(TyBox::new(QualType::new(t.clone()))),
                other => other.clone(),
            }
        };
        // C11 6.2.5p17：枚举类型属于**整数类型**，与 `int` 一样可作指针算术的下标。
        // `Type::is_int()` 只列标准整型变体，枚举单独一支，所以这里不能只问它：
        // 否则 `arr + enum` 会掉到本函数末尾的 `Type::Int` 兜底，SSA→AST 重建把
        // 结果标成 32 位（内核 `cpuhp_hp_states + state` 的地址被截断）。
        let is_int_like = |t: &Type| t.is_int() || matches!(t, Type::Enum(..));
        if is_ptr(&lt) && is_int_like(&rt) {
            return decay(&lt);
        }
        if is_ptr(&rt) && is_int_like(&lt) {
            return decay(&rt);
        }
    }
    // 向量操作: 结果类型与向量操作数相同 (比较也返回向量, 全 1/0 每元素)
    if matches!(&lt, Type::Vector(_, _)) {
        return lt.clone();
    }
    if matches!(&rt, Type::Vector(_, _)) {
        return rt.clone();
    }
    if matches!(
        op,
        BinOp::EqEq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::AndAnd
            | BinOp::OrOr
    ) && !matches!(&lt, Type::Vector(_, _))
        && !matches!(&rt, Type::Vector(_, _))
    {
        // [expr.rel] / [expr.eq] / C11 6.5.13: **关系、相等、逻辑运算符的结果类型是
        // `int`**, 与操作数是不是浮点无关。必须排在浮点分支之前:
        // C 前端 (`src/parser.rs::parse_binary`) 就是先判关系再算算术类型, 后端
        // 则从**两个操作数自己的类型**选出 `ucomisd` / x87 比较。重建时若把
        // 比较节点标成浮点, 消费端 (赋值 / 存栈槽) 会认为需要一次浮点→整数转换,
        // 于是 `int r = (d < 0.4);` 在 `ucomisd/setb/movzbq` 之后又多一条
        // `cvttsd2si %xmm0,%eax`, 把已算好的 0/1 用残留的浮操作数盖掉
        // (实测 dcc r=0 / g++ r=1; `d < 0.4` 直接作变量用时得到 2)。
        // 向量比较是 GNU 扩展的例外: 结果逐元素为全 1/全 0, 类型同操作数。
        return Type::Int;
    }
    // 复数运算：结果类型是复数，其内部类型取两侧实部的通常算术类型 (C11 6.2.5p13
    // 与 6.3.1.8：`_Complex double` 与 `double` 运算得 `_Complex double`)。必须排在
    // 浮点分支之前、比较分支之后：复数的关系/相等运算结果仍是 int（上面已返回），
    // 而复数算术若不在此定型，就会掉到最后的 Int 回退 —— codegen 靠操作数与结果
    // 类型选择 `gen_complex_binop`，类型一变复数加减就退化成标量浮点/整数运算。
    // 实测：`double _Complex add_dc(x,y){ return x + y; }` 在 -O2 得到 (1.0e9, 0)，
    // 而 gcc 与 -O0 都是 (6, 8)。
    let is_ca = matches!(&lt, Type::Complex(_));
    let is_cb = matches!(&rt, Type::Complex(_));
    let is_ia = matches!(&lt, Type::Imaginary(_));
    let is_ib = matches!(&rt, Type::Imaginary(_));
    if is_ca || is_cb || is_ia || is_ib {
        // 复数 / 虚数二元运算的结果 shape 必须与 parser.rs 的 binop 类型推导
        // 保持一致: imag ± imag → imag; imag * imag → real (取负); imag / imag
        // → real; real ± imag → complex; real * imag / real / imag → imag;
        // 所有 complex_* 组合 → complex.
        // 旧实现把 _Imaginary 与 _Complex 混为一谈一律返回 Complex(inner),
        // 导致 O2 SSA→AST 重建后 `_Imaginary long double + _Imaginary long double`
        // 被标注为 Complex(LongDouble), 消费端 `emit_operand_to_st0` 认为它
        // 不在 st(0) 通道, 转而 emit_int_to_st0 → `fild qword [rsp]` 把
        // faddp 算好的 st(0) 覆盖成 rax 里的垃圾 (REX 卫生门禁抓的就是它)。
        let real_part = |t: &Type| -> Type {
            match t {
                Type::Complex(q) | Type::Imaginary(q) => q.base.clone(),
                other => other.clone(),
            }
        };
        let (li, ri) = (real_part(&lt), real_part(&rt));
        let rank = |t: &Type| -> u8 {
            match t {
                Type::LongDouble => 3,
                Type::Double => 2,
                Type::Float => 1,
                _ => 0,
            }
        };
        let base = if rank(&li) >= rank(&ri) { li } else { ri };
        if is_ca || is_cb {
            // 任一侧复数: 结果恒复数 (C11 6.3.1.8p4)。
            return Type::Complex(TyBox::new(QualType::new(base)));
        }
        // 两侧皆为虚数 / 一边虚一边实。
        return match op {
            BinOp::Add | BinOp::Sub if is_ia && is_ib => {
                // imag ± imag → imag
                Type::Imaginary(TyBox::new(QualType::new(base)))
            },
            BinOp::Mul | BinOp::Div if is_ia && is_ib => {
                // imag * imag → real (负); imag / imag → real
                base
            },
            BinOp::Add | BinOp::Sub => {
                // real ± imag → complex
                Type::Complex(TyBox::new(QualType::new(base)))
            },
            BinOp::Mul | BinOp::Div => {
                // real * imag → imag; real / imag → imag
                Type::Imaginary(TyBox::new(QualType::new(base)))
            },
            _ => base,
        };
    }
    if matches!(&lt, Type::Float | Type::Double | Type::LongDouble)
        || matches!(&rt, Type::Float | Type::Double | Type::LongDouble)
    {
        if matches!(&lt, Type::LongDouble) || matches!(&rt, Type::LongDouble) {
            Type::LongDouble
        } else if matches!(&lt, Type::Double) || matches!(&rt, Type::Double) {
            Type::Double
        } else if matches!(&lt, Type::Float) || matches!(&rt, Type::Float) {
            Type::Float
        } else {
            Type::Double
        }
    } else if lt.is_int() && rt.is_int() {
        // 整数运算。旧实现在这里无条件返回 `Type::Int`, 把 64 位整数运算
        // 降格成 32 位记账: SSA→AST 重建后, 把该结果存回 `long` 对象时插入的
        // `Cast{long}` 被当作 sext(i32→i64) 而非原值搬运, 高 32 位静默截掉
        // (`long fp = 103060990L; fp = fp*100 - 10;` 得 1716164398)。
        // C++ 前端整条链都走这条重建路径, 故同一段代码 .c 正常、.cpp 错。
        // 现在与 C 前端共用 [`Type::usual_arith_type`] 单一真源。
        if matches!(
            op,
            BinOp::EqEq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::AndAnd
                | BinOp::OrOr
        ) {
            // C11 6.5.13/6.5.14: 关系与逻辑运算符结果为 `int`。
            Type::Int
        } else if matches!(op, BinOp::Shl | BinOp::Shr) {
            // C11 6.5.7: 移位结果类型 = 左操作数整数提升后的类型
            // (右操作数仅是移位计数, 不参与通常算术转换)。
            lt.int_promotion()
        } else {
            lt.usual_arith_type(&rt)
        }
    } else if lt.is_ptr() && rt.is_ptr() {
        // 指针差: 结果为 ptrdiff_t (有符号 64 位)。若回退成 32 位 `Int`,
        // SSA→AST 重建后存回 ptrdiff_t 对象会再插入 sext(i32→i64), 高 32 位
        // 静默截掉 —— 与 Select 结果钉死 `Int` 是同一类 32 位截断 bug
        // (lua 的 `savestack`/`cast` 大量依赖指针差, 截断后得坏指针并踩栈)。
        Type::Long
    } else {
        // `_Complex`/`_Imaginary`、枚举等非纯整数情形沿用旧口径
        // (调用方或下游 codegen 自己处理结果表示)。
        Type::Int
    }
}

/// `InstKind::Store` 重建 LHS `Expr::Deref` 时的 **pointee 类型** (store 宽度真源)。
///
/// SSA 的 `Store` 不携带「被写对象类型」, 旧实现一律重建为
/// `Expr::Deref { ty: Type::Void }`; 后端按 `lvalue.ty().size()` 选 store 指令,
/// `Void` 回退 8 字节 ⇒ 恒发 `mov %rax,(%rcx)`。对窄对象就是越界写: 实测 C++
/// 析构里 `int` 全局 `g_b = g_b + 1` 会把紧邻的 `g_d` 高 4 字节清零
/// (Itanium 对象模型下 `delete p` 的基类析构计数被抹掉)。
///
/// 宽度只能从**地址操作数自身的类型**还原: `lower_ir` 侧所有 `Store` 的地址
/// 都是 `Ptr(对象类型)` —— 静态存储 (`AddrOf`/`lower_sym_addr`)、引用槽、
/// `*p = v`、vptr 槽。
///
/// 聚合 pointee 必须**原样带出类型**, 不能压成 `Void`: 后端的整体拷贝分支
/// (`emit/expr/dispatch.rs` 的 `value_is_whole_copy` + `gen_aggregate_assign_to`)
/// 正是靠 LHS 的类型认出「这笔写装不进一个寄存器」。压成 `Void` 后它只看见一次
/// 恒 8 字节的标量 store, 于是 `*pItem = zeroItem` 这类**聚合整体赋值**只搬走
/// 第一字 —— 实测 -O2 下 sqlite 的 `sqlite3ExprListAppend` 因此留下未初始化
/// `ExprList.a[i].zEName`, 名字解析读它而段错误。尺寸 ≤8 的聚合与非聚合走同
/// 一条标量路径, 宽度由 `size()` 给, 与 -O0 的 AST 通道一致。
fn store_pointee_ty(addr: &Expr) -> Type {
    match addr.ty() {
        Type::Ptr(inner) => inner.base.clone(),
        _ => Type::Void,
    }
}

/// `*(&sym)` 的摘除（与 `inline_temps::addr_temp_folds_at_sole_memop`
/// 配对）：地址临时值被就地内联后，`Store`/`Load` 的地址操作数正好重建为
/// `Expr::AddrOf { e: Ident{sym} }`。这种形状下「按地址访问」与「直接访问 `sym`」
/// 逐位等价 —— `&sym` 就是 `sym` 自己的存储位置，中间没有任何指针值参与运算，也没有
/// 第二次访问。
///
/// 三道门：volatile 不折（那条通路要靠 `*(&v)` 保住访问次数）；类型不一致不折（宽度与
/// 符号性是 store/load 指令的真源，类型双关时两者本就不是同一个对象）；形状不完全是
/// `AddrOf{Ident}` 不折。其它一切父级（指针值算术、再套一层取址、下标基址）拿不到这次
/// 内联，`is_addr_producer` 的原有禁令在那些方向上仍然生效。
fn fold_direct_named_access(addr: &Expr, want_ty: &Type, volatile: bool) -> Option<Expr> {
    if volatile {
        return None;
    }
    let Expr::AddrOf { e, .. } = addr else {
        return None;
    };
    let lvalue = matches!(
        **e,
        Expr::Ident { .. } | Expr::Member { .. } | Expr::Index { .. } | Expr::Deref { .. }
    );
    if lvalue && e.ty() == *want_ty {
        Some((**e).clone())
    } else {
        None
    }
}

/// `arr` 若由内联的地址临时值变成 `&(数组左值)`，摘掉这层 `&` 交给 `Expr::Index`
/// 直接按数组退化/元素步长发射。`MemberAddr` 的 dest 类型是 `Ptr(字段类型)`，对
/// 数组成员字段而言 `Ptr(Array)` 与 `IndexLoad` 期望的 `Ptr(elem)` 步长不同；只有
/// 明确是数组左值时改写成 `Index{arr: 数组左值}` 才语义一致。
fn array_index_base(e: Expr) -> Expr {
    if let Expr::AddrOf { e: inner, .. } = &e {
        if matches!(inner.ty(), Type::Array(_, _)) {
            return (**inner).clone();
        }
    }
    e
}

/// `InstKind::AddrOf` 重建 `&base` 的指针类型。
///
/// 旧实现恒写 `Ptr(void)`, 丢掉了「`base` 到底是什么类型」这一件信息:
/// 下游 `*(&sym) = v` (静态存储 / volatile 局部 / 引用槽的回写全部长这样)
/// 只能看到一个 `Ptr(void)` 地址, store 宽度因此回退到 8 字节 —— 对 `int`
/// 对象就是越界写邻位。指真类型就在指令自己的 `dest` 上 (`lower_ir` /
/// `build_from_func` 都以 `Ptr(对象类型)` 声明), 原样带回去即可。
fn addr_of_ty(dest_ty: Option<&Type>) -> Type {
    match dest_ty {
        Some(t @ Type::Ptr(_)) => t.clone(),
        _ => Type::Ptr(TyBox::new(QualType::new(Type::Void))),
    }
}

/// `&base` 重建时**内层** `Ident` 的类型: 取 dest 的 `Ptr<T>` 的 `T`。
///
/// 旧实现恒写 `Void`, 丢了指真类型, 而下游两处都按这个类型决定「这是函数名还是普通
/// 局部」: `collect_free_idents` 只对 `Type::Func(..)` 跳过注册, codegen 也只对不在
/// `var_map` 里的名字发符号地址。写成 `Void` 时 `&io_noclose` 里的函数名过不了那道
/// 跳过、被 `register_var` 收进 `var_map` 当局部, 于是 `&函数` 被发成
/// `lea 局部槽(%r13)` —— 一个从未赋值的槽的地址。实测形状: Lua liolib 的
/// `p->closef = &io_noclose` 因此把栈地址存进函数指针字段, GC 终结器调用时跳栈
/// 段错误 (`aux_close` → `(*cf)(L)`)。指真类型就在 dest 的 `Ptr(对象类型)` 上,
/// 与 `addr_of_ty` 同一来源。
fn addr_of_pointee_ty(dest_ty: Option<&Type>) -> Type {
    match dest_ty {
        Some(Type::Ptr(inner)) => inner.base.clone(),
        _ => Type::Void,
    }
}

/// 一元指令重建时的**结果类型**。
///
/// 第一真源是指令 `dest` 的类型：构建器在 `lower_expr` 里就是用原始
/// `Expr::Unary.ty` 给 dest 定型的，所以它已经带好了「`-d` 是 double、`!x` 是 int」
/// 这类 C 语义。旧实现只认向量，其余一律写 `Type::Int` ⇒ `n = -b`（b 是 double）
/// 重建后成了 `Unary{ty: Int}`，codegen 的一元负号分支（`emit/expr/unary.rs` 靠
/// `e.ty()` 判走不走 xorpd）于是落回整数 `neg r64`，浮点取负直接丢失（实测 -O2
/// 打印 `0.000000` 而不是 `-2.300000`）。dest 缺失时才按 op 与操作数类型推。
fn unary_result_ty(dest_ty: Option<&Type>, op: &UnOp, inner_ty: &Type) -> Type {
    if let Some(t) = dest_ty {
        if !matches!(t, Type::Void) {
            return t.clone();
        }
    }
    match op {
        // `!x` 的结果在 C 里永远是 int。
        UnOp::Not => Type::Int,
        // 其余一元运算保持操作数类型（Neg/BitNot/Plus 在向量上逐元素，类型不变）。
        UnOp::Neg | UnOp::BitNot | UnOp::Plus => inner_ty.clone(),
    }
}

/// 将 SSA 指令转换为 AST 表达式, 同时应用内联替换。
/// `inst_dest` 是该指令的 `dest` 变器：它的**类型**是 `AddrOf` 重建 `&base` 与
/// `Un` 重建一元结果（`-d` 必须仍是 double）这两个分支的类型**唯一真源**；它的
/// **名字**则是 [`crate::ssa::ir::Function::bin_operand_tys`] 的索引 —— 操作数被
/// 常量传播或 cast 折叠抹成无类型 `Operand::Int` 后，只有按指令还能找回它们在 AST 里的类型。
pub(super) fn inst_to_expr_resolved(
    kind: &InstKind,
    subst: &HashMap<String, Option<Expr>>,
    inst_span: &Span,
    func: &Function,
    inst_dest: Option<&SsaVar>,
) -> Expr {
    let sp = inst_span.clone();
    let dest_ty: Option<&Type> = inst_dest.map(|d| &d.ty);
    let fake_env: HashMap<String, SsaVar> = HashMap::new();
    match kind {
        InstKind::VaArg { ap, ty } => Expr::VaArg {
            ap: Box::new(resolve_operand(ap, &fake_env, subst, func)),
            ty: ty.clone(),
            span: sp.clone(),
        },
        InstKind::Bin { op, l, r } => {
            let mut l_expr = resolve_operand(l, &fake_env, subst, func);
            let mut r_expr = resolve_operand(r, &fake_env, subst, func);
            // 把被 SCCP/拷贝传播、以及被 `Expr::Cast{整型, 常量}` 折叠抹掉的操作数类型
            // 补回去。两个面都需要：符号性（比较的条件码）与**宽度**（算术的发射口径，
            // 实测内核 `put_dec_full8` 少了宽度就把 `(r*(u64)magic) >> 32` 编成
            // `imul; mov %eax,%eax; shr $32` 恒得 0）。判据与记账条件见
            // [`crate::ssa::ir::Function::bin_operand_tys`]；两边都只在操作数重建为
            // 裸 `Expr::Int` 时改动 `ty`，带类型的 Var / 临时量一律不碰。
            let mut ty_from_inst_slot = false;
            if let Some(d) = inst_dest {
                if let Some((lt, rt)) = func.bin_operand_ty(&d.name()) {
                    restore_int_operand_ty(&mut l_expr, &lt);
                    restore_int_operand_ty(&mut r_expr, &rt);
                    ty_from_inst_slot = true;
                }
            }
            // 移位的结果类型在 C 里就是「左操作数整数提升后的类型」（右操作数只是计数）。
            // 左操作数若是字面量，这份事实在 SSA 里已经没了：`Operand::Int` 只记值不记类型，
            // `(Bitmask)1` 降到 IR 就是裸 `Int(1)`（上面比较操作要另开一张按 `dest` 名索引的
            // 表，正是因为这类信息会被 SCCP 抹掉；移位只有左侧会中招）。于是
            // `infer_binop_type` 只能推出 `Int`，codegen 按 32 位记账再符号扩展。实测 -O2 下
            // `((unsigned long long)1) << i`：i=31 得 0xffffffff80000000（该是 0x80000000）、
            // i>=32 得 0（该是 0x100000000 起）。
            // 目的变量上的类型是前端在还看得见 AST 类型时当场记下的（`fresh("bin", ty)`），
            // 而对移位来说移位结果类型 == 左操作数类型，所以直接拿它补回左操作数，不新增表。
            // 真实受害者：`sqlite3WhereGetMask()` 的 `return MASKBIT(i);` —— 第 33 号游标的
            // maskSelf 记成 0，查询规划器把同一个游标开两遍、最后一个游标从未打开，字节码在
            // OP_Column 读 [NULL+0x50] 段错误（docs H）。
            // 本位只作为「指令槽上没有记账」时的退路（pass 克隆出的新 dest）：槽上那份是
            // AST 当场留下的操作数类型，而 dest 型可能比它窄（`unsigned q = (u64)… >> 32;`
            // dest 是 UInt），拿 dest 型反过来刷左操作数就是把乘法压回 32 位。
            if !ty_from_inst_slot && matches!(op, BinOp::Shl | BinOp::Shr) {
                if let Some(ty) = dest_ty {
                    if ty.is_int() {
                        restore_int_operand_ty(&mut l_expr, ty);
                    }
                }
            }
            let binop_ty = infer_binop_type(op, &l_expr, &r_expr);
            // builder 没有独立 Copy 指令，一律用 `x + 0` 表达（形参入栈、
            // post-inc 快照、版本号绑定）。-O2 的 DIE/SCCP 会顺手折掉，但 -O1
            // 跳过整条 SSA pass 管线，这些 `+0` 就活到重建，codegen 逐条发成
            // `add $0x0` + `movsxd`，还把快照 temp 的使用计数抬到 2、挡住内联。
            // 这里做**恒等折叠**：仅整型/指针加零，类型与结果一致才折；浮点
            // `-0.0 + 0.0 = +0.0` 不是恒等，函数设计符需要 `fn + 0` 衰减成
            // 指针，二者都不碰。
            if *op == BinOp::Add {
                let lz = is_zero_int_expr(&l_expr);
                let rz = is_zero_int_expr(&r_expr);
                if lz || rz {
                    let kept = if lz { &r_expr } else { &l_expr };
                    let kt = kept.ty();
                    if (kt.is_int() || kt.is_ptr()) && kt == binop_ty {
                        return kept.clone();
                    }
                }
            }
            Expr::Binop {
                op: *op,
                l: Box::new(l_expr),
                r: Box::new(r_expr),
                span: sp.clone(),
                ty: binop_ty,
            }
        },
        InstKind::Un { op, e } => {
            let inner = resolve_operand(e, &fake_env, subst, func);
            let ty = unary_result_ty(dest_ty, op, &inner.ty());
            Expr::Unary {
                op: *op,
                e: Box::new(inner),
                span: sp.clone(),
                ty,
            }
        },
        InstKind::Cast { ty, e } => Expr::Cast {
            ty: ty.clone(),
            e: Box::new(resolve_operand(e, &fake_env, subst, func)),
            span: sp.clone(),
        },
        InstKind::AddrOf { base } => Expr::AddrOf {
            e: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    name: base.clone().into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: addr_of_pointee_ty(dest_ty),
            }),
            span: sp.clone(),
            ty: addr_of_ty(dest_ty),
        },
        InstKind::Load { e, ty, is_volatile } => {
            let addr = resolve_operand(e, &fake_env, subst, func);
            match fold_direct_named_access(&addr, ty, *is_volatile) {
                Some(v) => v,
                None => Expr::Deref {
                    e: Box::new(addr),
                    span: sp.clone(),
                    ty: ty.clone(),
                },
            }
        },
        InstKind::Store {
            e,
            src,
            is_volatile,
        } => {
            let addr = resolve_operand(e, &fake_env, subst, func);
            let val = resolve_operand(src, &fake_env, subst, func);
            let dty = store_pointee_ty(&addr);
            // 折叠后的 `l` 自带类型（与 `store_pointee_ty` 同源：两者都取自本条
            // 指令 `dest` 声明的 `Ptr(对象类型)`），宽度不会倒退。
            let lhs = match fold_direct_named_access(&addr, &dty, *is_volatile) {
                Some(v) => Box::new(v),
                None => Box::new(Expr::Deref {
                    e: Box::new(addr),
                    span: sp.clone(),
                    ty: dty,
                }),
            };
            Expr::Assign {
                op: BinOp::Add,
                // C11 6.5.16p3: 赋值表达式的类型 = 左操作数的类型（见下方
                // IndexStore 同一条注释：钉成 Void 会骗过 cx 物化带的扫描）。
                ty: lhs.ty(),
                l: lhs,
                r: Box::new(val),
                span: sp.clone(),
            }
        },
        InstKind::IndexLoad { arr, idx, ty, .. } => Expr::Index {
            arr: Box::new(array_index_base(resolve_operand(arr, &fake_env, subst, func))),
            idx: Box::new(resolve_operand(idx, &fake_env, subst, func)),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::IndexAddr { arr, idx, ty } => Expr::AddrOf {
            // 下标取址: 装回 `&arr[idx]`，由 codegen 的 AddrOf(Index) 分支算步长。
            e: Box::new(Expr::Index {
                arr: Box::new(array_index_base(resolve_operand(arr, &fake_env, subst, func))),
                idx: Box::new(resolve_operand(idx, &fake_env, subst, func)),
                span: sp.clone(),
                ty: ty.clone(),
            }),
            span: sp.clone(),
            ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(ty.clone()))),
        },
        InstKind::IndexStore {
            arr, idx, src, ty, ..
        } => Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Index {
                arr: Box::new(array_index_base(resolve_operand(arr, &fake_env, subst, func))),
                idx: Box::new(resolve_operand(idx, &fake_env, subst, func)),
                span: sp.clone(),
                ty: ty.clone(),
            }),
            r: Box::new(resolve_operand(src, &fake_env, subst, func)),
            span: sp.clone(),
            // C11 6.5.16p3: 赋值表达式的类型 = 左操作数的类型。钉成 Void 会让
            // 帧规划（`emit/func_setup.rs::expr_materializes_small_aggregate`）
            // 看不到「这是一次聚合整体赋值」，`a3[0] = sidemake()`（≤16B 寄存器
            // 返回的聚合 rvalue）在 -O1 SSA 往返后就会漏掉 cx 物化带（实测断言
            // `complex_result_off`）。`MemberStore` 一处早已按本条写。
            ty: ty.clone(),
        },
        InstKind::Call {
            callee,
            args,
            ret_ty,
        } => {
            let mut call_args: Vec<Expr> = args
                .iter()
                .map(|a| resolve_operand(a, &fake_env, subst, func))
                .collect();
            // 实参被常量传播/折叠抹成裸 `Expr::Int` 时，把它在 AST 里的类型补回去
            // （判据与记账条件见 [`crate::ssa::ir::Function::call_arg_tys`]）。
            // 只碰裸整常量：带类型的 Var / 嵌套表达式一律不动。
            if let Some(d) = inst_dest {
                if let Some(tys) = func.call_arg_ty(&d.name()) {
                    for (a, t) in call_args.iter_mut().zip(tys.iter()) {
                        restore_int_operand_ty(a, t);
                    }
                }
            }
            Expr::Call {
                callee: Box::new(resolve_operand(callee, &fake_env, subst, func)),
                args: call_args,
                span: sp.clone(),
                ty: ret_ty.clone(),
            }
        },
        // C++ 零成本 EH: 受保护调用的**正常路径**与普通调用完全同形 (落地垫由
        // unwinder 按地址区间进入, 不是表达式的一部分)。`rebuild_bb` 会先把这条
        // 指令拦下来包成 `Stmt::Invoke`, 这里只负责调用表达式本身。
        InstKind::Invoke {
            callee,
            args,
            ret_ty,
            ..
        } => Expr::Call {
            callee: Box::new(resolve_operand(callee, &fake_env, subst, func)),
            args: args
                .iter()
                .map(|a| resolve_operand(a, &fake_env, subst, func))
                .collect(),
            span: sp.clone(),
            ty: ret_ty.clone(),
        },
        // 落地垫序言由 `rebuild_bb` 拦截成 `Stmt::EhLandingPad`, 不会走到这里;
        // 保留一个无副作用占位, 以免新增 InstKind 被误当成可内联的纯计算。
        InstKind::EhLandingPad { .. } => Expr::Int {
            v: 0,
            span: sp.clone(),
            ty: Type::Int,
        },
        InstKind::MemberAddr {
            obj,
            obj_ty,
            field,
            ty,
            is_arrow,
            ..
        } => {
            // 子对象地址: 装回 `&obj->field` / `&(obj.field)`，偏移由 codegen 的
            // 地址形态给出（与 `MemberLoad` 同一个单一真源约定）。
            let mut base = resolve_operand(obj, &fake_env, subst, func);
            set_expr_ty_if_compatible(&mut base, obj_ty);
            Expr::AddrOf {
                e: Box::new(Expr::Member {
                    expr: Box::new(base),
                    field: crate::ast::Ident {
                        name: field.clone().into(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: ty.clone(),
                    is_arrow: *is_arrow,
                }),
                span: sp.clone(),
                ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(ty.clone()))),
            }
        },
        InstKind::MemberLoad {
            obj,
            obj_ty,
            field,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = resolve_operand(obj, &fake_env, subst, func);
            // 箭头访问 `p->fld` 时, resolve_operand 返回的 Ident 类型可能因 SSA
            // 简化而丢失原始指针类型 (例如 pDb 被简化成 Int/Ptr(Int)), 导致
            // codegen 按错误的基类型查字段偏移 — 实测 `pX = pDb->pBt` 编译成
            // movslq (%rax),%rax, 把 zDbSName 当 32 位 int 截断塞进 pX。
            // 对 is_arrow 同样调用 set_expr_ty_if_compatible, 把 obj_ty (Ptr(Db))
            // 写回 base 的 Ident/Deref.ty。
            set_expr_ty_if_compatible(&mut base, obj_ty);
            Expr::Member {
                expr: Box::new(base),
                field: crate::ast::Ident {
                    name: field.clone().into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: ty.clone(),
                is_arrow: *is_arrow,
            }
        },
        InstKind::MemberStore {
            obj,
            obj_ty,
            field,
            src,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = resolve_operand(obj, &fake_env, subst, func);
            set_expr_ty_if_compatible(&mut base, obj_ty);
            Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Member {
                    expr: Box::new(base),
                    field: crate::ast::Ident {
                        name: field.clone().into(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: ty.clone(),
                    is_arrow: *is_arrow,
                }),
                r: Box::new(resolve_operand(src, &fake_env, subst, func)),
                span: sp.clone(),
                // C11 6.5.16p3: 赋值表达式的类型 = 左操作数的类型
                ty: ty.clone(),
            }
        },
        InstKind::Select { cond, then_, else_ } => {
            // 三元 (Select) 的结果类型必须等于其两个分支的真实类型, 不能钉死成
            // `Int`(32 位)。否则 `m = cond ? p : q` 这类指针/64 位结果会被重建为
            // `Expr::Cond{ ty: Int }`, 下游当作 `Int→指针` 转换插入 `movsxd`(sext
            // i32→i64), 把 64 位指针高 32 位静默截断 (`lua -v` 因此段错误)。
            let then_expr = resolve_operand(then_, &fake_env, subst, func);
            Expr::Cond {
                cond: Box::new(resolve_operand(cond, &fake_env, subst, func)),
                then_: Box::new(then_expr.clone()),
                else_: Box::new(resolve_operand(else_, &fake_env, subst, func)),
                span: sp.clone(),
                ty: then_expr.ty().clone(),
            }
        },
        InstKind::InlineAsm {
            asm_str,
            outputs,
            output_names,
            output_constraints,
            inputs,
            input_names,
            input_constraints,
            clobbers,
            volatile,
            ty,
            output_vars,
            ..
        } => {
            // `+` 输出（读—改—写）的操作数在 build 侧被追加到 `inputs` 的**尾部**
            // （真实输入之后，按 outputs 顺序；见 `ssa/build.rs` 同一段注释）。重建
            // 必须用那枚操作数，不能把原表达式再发一次 —— 否则
            // `asm("" : "+r"(*bar()))` 里的 `bar()` 在「SSA 降级算一次 + 重建重发
            // 一次」下被调用两次（torture execute/990130-1.c 的 `count != 1`），
            // 带自增下标的 `+m` 操作数同理。
            let mut rmw_cursor = input_names.len();
            let resolved_outputs = outputs
                .iter()
                .enumerate()
                .map(|(idx, output)| {
                    // `output_vars` 与 `outputs` 逐位对齐（见 `InstKind::InlineAsm::output_vars`）；
                    // 没 def 的位置一律保持原表达式，不要把相邻输出的名字搬过来。
                    // 名字走 `local_splits.ast_name`，与 `resolve_operand` 同一事实：
                    // 版本分裂过的局部要代回它自己在 AST 里的名字。
                    let raw = output_constraints
                        .get(idx)
                        .map(String::as_str)
                        .unwrap_or("");
                    let rmw = raw.contains('+');
                    let lowered = if rmw {
                        let op = inputs.get(rmw_cursor);
                        rmw_cursor += 1;
                        op
                    } else {
                        None
                    };
                    if let Some(v) = output_vars.get(idx).and_then(|v| v.as_ref()) {
                        if matches!(output, Expr::Ident { .. }) {
                            return ssa_ident_expr(&func.local_splits.ast_name(v), v);
                        }
                    }
                    // build 侧对「非 Ident 的 `+` 输出」一律存**地址**（`addr_form`
                    // 与那边同一判据），这里还原成 `*addr`：发射端对 `Deref` 走的
                    // 就是「取地址—读—写回」那条路，一次求值。
                    let Some(op) = lowered else {
                        return output.clone();
                    };
                    let expr = resolve_operand(op, &fake_env, subst, func);
                    let addr_form = !matches!(output, Expr::Ident { .. })
                        || crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                            raw, true,
                        );
                    if addr_form {
                        if let Type::Ptr(q) = expr.ty() {
                            return Expr::Deref {
                                e: Box::new(expr),
                                span: sp.clone(),
                                ty: q.base.clone(),
                            };
                        }
                    }
                    expr
                })
                .collect();
            Expr::AsmExpr {
                data: Box::new(crate::ast::AsmPayload {
                asm_str: asm_str.clone(),
                outputs: resolved_outputs,
                output_names: output_names.clone(),
                output_constraints: output_constraints.clone(),
                inputs: inputs
                    .iter()
                    .take(input_names.len())
                    .enumerate()
                    .map(|(idx, o)| {
                        let raw = input_constraints
                            .get(idx)
                            .map(String::as_str)
                            .unwrap_or("r");
                        // 立即数约束的符号地址：build 侧把 `&x` / 数组名 / 函数名降级成
                        // `Operand::SymAddr`（它们不是值，是链接期常量契约），这里按**同一
                        // 份约束表**还原成 `&sym` —— 后端 `eval_asm_operand` 对
                        // `AddrOf(Ident)` 折出符号立即数；原样给 `Ident(x)` 则标量对象会被
                        // 当值读，折不出常量，只剩 `impossible constraint`。
                        if crate::codegen::shared::asm_constraints::constraint_is_immediate_only(
                            raw,
                        ) {
                            if let Operand::SymAddr(..) | Operand::FnAddr(..) = o {
                                let inner = resolve_operand(o, &fake_env, subst, func);
                                let ty = Type::Ptr(TyBox::new(QualType::new(inner.ty())));
                                return Expr::AddrOf {
                                    e: Box::new(inner),
                                    span: sp.clone(),
                                    ty,
                                };
                            }
                        }
                        let expr = resolve_operand(o, &fake_env, subst, func);
                        // `"m"` / `"+m"` 操作数在 IR 里存的是**地址**（与 `ssa/build.rs` 的
                        // 降级同一份判据）：发射侧需要的是一个左值，把地址直接当成值会
                        // 变成「拿指针值当地址」（内核实测 triple fault）。这里还原成
                        // `*addr`：`asm_memory_operand_str` 对 `Deref` 走的就是求地址那条路。
                        if crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                            raw,
                            raw.contains('+'),
                        ) {
                            if let Type::Ptr(q) = expr.ty() {
                                return Expr::Deref {
                                    e: Box::new(expr),
                                    span: sp.clone(),
                                    ty: q.base.clone(),
                                };
                            }
                        }
                        expr
                    })
                    .collect(),
                input_names: input_names.clone(),
                input_constraints: input_constraints.clone(),
                clobbers: clobbers.clone(),
                volatile: *volatile,
                }),
                span: sp.clone(),
                ty: ty.clone(),
            }
        },
        InstKind::PreservedDecl { .. } => {
            // Handled before inst_to_expr_resolved is called
            Expr::Int {
                v: 0,
                span: sp.clone(),
                ty: Type::Int,
            }
        },
    }
}

/// 收集 InstKind 中所有被引用的 SSA 变量名。
pub(super) fn collect_op_uses(kind: &InstKind, out: &mut HashSet<String>) {
    match kind {
        InstKind::Bin { l, r, .. } => {
            collect_op_uses_op(l, out);
            collect_op_uses_op(r, out);
        },
        InstKind::Un { e, .. } => collect_op_uses_op(e, out),
        InstKind::Cast { e, .. } => collect_op_uses_op(e, out),
        InstKind::Load { e, .. } => collect_op_uses_op(e, out),
        InstKind::Store { e, src, .. } => {
            collect_op_uses_op(e, out);
            collect_op_uses_op(src, out);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            collect_op_uses_op(arr, out);
            collect_op_uses_op(idx, out);
        },
        // `IndexAddr` 与 `IndexLoad` 同一操作数形状（`arr` 基址 + `idx` 下标），内联计划
        // 使用计数必须一视同仁：漏了它，作为下一层基址的行地址临时值会被当成
        // 「无消费者」而内联进取址操作数 → 嵌套 AddrOf（历史段错误的根因）。
        InstKind::IndexAddr { arr, idx, .. } => {
            collect_op_uses_op(arr, out);
            collect_op_uses_op(idx, out);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            collect_op_uses_op(arr, out);
            collect_op_uses_op(idx, out);
            collect_op_uses_op(src, out);
        },
        InstKind::Call { callee, args, .. } => {
            collect_op_uses_op(callee, out);
            for a in args {
                collect_op_uses_op(a, out);
            }
        },
        // C++ 零成本 EH: 同 `collect_var_uses_op`。
        InstKind::Invoke { callee, args, .. } => {
            collect_op_uses_op(callee, out);
            for a in args {
                collect_op_uses_op(a, out);
            }
        },
        InstKind::MemberLoad { obj, .. } => collect_op_uses_op(obj, out),
        InstKind::MemberStore { obj, src, .. } => {
            collect_op_uses_op(obj, out);
            collect_op_uses_op(src, out);
        },
        InstKind::MemberAddr { obj, .. } => collect_op_uses_op(obj, out),
        InstKind::Select { cond, then_, else_ } => {
            collect_op_uses_op(cond, out);
            collect_op_uses_op(then_, out);
            collect_op_uses_op(else_, out);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                collect_op_uses_op(input, out);
            }
        },
        _ => {},
    }
}

pub(super) fn collect_op_uses_op(o: &Operand, out: &mut HashSet<String>) {
    if let Operand::Var(v) = o {
        out.insert(v.name());
    }
}

/// 计算某个 SSA 变量在 InstKind 中被引用的次数。
pub(super) fn op_count_in_kind(kind: &InstKind, name: &str) -> usize {
    let mut count = 0;
    match kind {
        InstKind::Bin { l, r, .. } => {
            count += op_count_in_op(l, name);
            count += op_count_in_op(r, name);
        },
        InstKind::Un { e, .. } => count += op_count_in_op(e, name),
        InstKind::Cast { e, .. } => count += op_count_in_op(e, name),
        InstKind::Load { e, .. } => count += op_count_in_op(e, name),
        InstKind::Store { e, src, .. } => {
            count += op_count_in_op(e, name);
            count += op_count_in_op(src, name);
        },
        InstKind::IndexLoad { arr, idx, .. } => {
            count += op_count_in_op(arr, name);
            count += op_count_in_op(idx, name);
        },
        // 同 `collect_op_uses`：`IndexAddr` 的 `arr`/`idx` 都是真实使用，必须计入使用次数。
        InstKind::IndexAddr { arr, idx, .. } => {
            count += op_count_in_op(arr, name);
            count += op_count_in_op(idx, name);
        },
        InstKind::IndexStore { arr, idx, src, .. } => {
            count += op_count_in_op(arr, name);
            count += op_count_in_op(idx, name);
            count += op_count_in_op(src, name);
        },
        InstKind::Call { callee, args, .. } => {
            count += op_count_in_op(callee, name);
            for a in args {
                count += op_count_in_op(a, name);
            }
        },
        // C++ 零成本 EH: 受保护调用的操作数必须计入使用次数。
        InstKind::Invoke { callee, args, .. } => {
            count += op_count_in_op(callee, name);
            for a in args {
                count += op_count_in_op(a, name);
            }
        },
        InstKind::MemberLoad { obj, .. } => count += op_count_in_op(obj, name),
        InstKind::MemberStore { obj, src, .. } => {
            count += op_count_in_op(obj, name);
            count += op_count_in_op(src, name);
        },
        InstKind::MemberAddr { obj, .. } => count += op_count_in_op(obj, name),
        InstKind::Select { cond, then_, else_ } => {
            count += op_count_in_op(cond, name);
            count += op_count_in_op(then_, name);
            count += op_count_in_op(else_, name);
        },
        InstKind::InlineAsm { inputs, .. } => {
            for input in inputs {
                count += op_count_in_op(input, name);
            }
        },
        _ => {},
    }
    count
}

pub(super) fn op_count_in_op(o: &Operand, name: &str) -> usize {
    if let Operand::Var(v) = o {
        if v.name() == name {
            return 1;
        }
    }
    0
}

fn operand_to_expr(o: &Operand, env: &HashMap<String, SsaVar>, func: &Function) -> Expr {
    match o {
        Operand::Var(v) => {
            if let Some(found) = env.get(&v.name()) {
                ssa_ident_expr(&func.local_splits.ast_name(found), v)
            } else {
                ssa_ident_expr(&func.local_splits.ast_name(v), v)
            }
        },
        // 🔴 `D963`：代入时带进来的类型原样交回 ⇒ `infer_binop_type` 从操作数类型推出的
        // 常见算术转换才与 C 一致（无符号侧不许被量级猜成带符号）。
        Operand::IntTy(v, ty) => Expr::Int {
            v: *v,
            span: Span::point("ssa", 0, 0),
            ty: ty.clone(),
        },
        Operand::Int(v) => Expr::Int {
            v: *v,
            span: Span::point("ssa", 0, 0),
            // 整数常量在 SSA 里是**无类型**的 (`Operand::Int(i128)`), 重建时必须
            // 还原它的类型 —— 旧实现硬写 `Type::Int`, 于是
            // ① 立即数按 32 位物化, `10306098990L / 100L` 的高位被截成 1716164398;
            // ② `infer_binop_type` 从操作数类型推常见算术转换, 整个运算也跟着降格
            //    成 32 位记账 (与下面 `infer_binop_type` 的根因说明同一轴)。
            // 类型先读 [`crate::ssa::ir::Function::const_int_tys`] (前端写下的字面量
            // 类型, 含后缀带来的无符号性), 读不到才按「能表示该值的最小秩」估。
            ty: int_const_ty_for(func, *v),
        },
        Operand::Float(c, ty) => Expr::Float {
            c: *c,
            span: Span::point("ssa", 0, 0),
            ty: ty.clone(),
        },
        Operand::Str(d, elem) => Expr::String {
            data: d.clone(),
            span: Span::point("ssa", 0, 0),
            // D65/D66: 元素类型跟着字面量的执行编码走, 长度是**元素数**而不是字节数
            // —— `u"ab"` 是 3 个 `char16_t` (6 字节), 按 `Array(Char, 6)` 建形会让
            // `u"ab"[1]` 取到第 2 个字节 (0) 而 g++ 给第 2 个码元 (98)。
            ty: Type::Array(
                TyBox::new(QualType::new(elem.clone())),
                crate::ast::ArraySize::Const(d.len() / elem.size().max(1)),
            ),
        },
        Operand::SymAddr(n, ty) => Expr::Ident {
            name: crate::ast::Ident {
                name: n.clone().into(),
                span: Span::point("ssa", 0, 0),
            },
            span: Span::point("ssa", 0, 0),
            ty: ty.clone(),
        },
        Operand::FnAddr(n, ty) => Expr::Ident {
            name: crate::ast::Ident {
                name: n.clone().into(),
                span: Span::point("ssa", 0, 0),
            },
            span: Span::point("ssa", 0, 0),
            ty: Type::Ptr(TyBox::new(QualType::new(ty.clone()))),
        },
        Operand::Void => Expr::Int {
            v: 0,
            span: Span::point("ssa", 0, 0),
            ty: Type::Void,
        },
        Operand::Call(_) => Expr::Int {
            v: 0,
            span: Span::point("ssa", 0, 0),
            ty: Type::Int,
        },
        Operand::Phi(_) => Expr::Int {
            v: 0,
            span: Span::point("ssa", 0, 0),
            ty: Type::Int,
        },
    }
}

/// 将 SSA 指令的 kind 转换为 AST 表达式 (右侧值)。
fn inst_to_expr(kind: &InstKind, env: &HashMap<String, SsaVar>, func: &Function) -> Expr {
    let sp = Span::point("ssa", 0, 0);
    match kind {
        InstKind::VaArg { ap, ty } => Expr::VaArg {
            ap: Box::new(operand_to_expr(ap, env, func)),
            ty: ty.clone(),
            span: sp.clone(),
        },
        InstKind::Bin { op, l, r } => {
            let l_expr = operand_to_expr(l, env, func);
            let r_expr = operand_to_expr(r, env, func);
            let binop_ty = infer_binop_type(op, &l_expr, &r_expr);
            Expr::Binop {
                op: *op,
                l: Box::new(l_expr),
                r: Box::new(r_expr),
                span: sp.clone(),
                ty: binop_ty,
            }
        },
        InstKind::Un { op, e } => Expr::Unary {
            op: *op,
            e: Box::new(operand_to_expr(e, env, func)),
            span: sp.clone(),
            // 与 `inst_to_expr_resolved` 共用同一推型规则（本函数目前无调用点，
            // 但两套规则一旦分叉，将来启用它就会拿到错类型）。
            ty: unary_result_ty(
                None,
                op,
                &match e {
                    Operand::Var(v) => v.ty.clone(),
                    Operand::Float(_, t) => t.clone(),
                    Operand::SymAddr(_, t) => t.clone(),
                    Operand::FnAddr(_, t) => t.clone(),
                    Operand::Int(_) => Type::Int,
                    Operand::IntTy(_, t) => t.clone(),
                    _ => Type::Int,
                },
            ),
        },
        InstKind::Cast { ty, e } => Expr::Cast {
            ty: ty.clone(),
            e: Box::new(operand_to_expr(e, env, func)),
            span: sp.clone(),
        },
        InstKind::AddrOf { base } => Expr::AddrOf {
            e: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    name: base.clone().into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: Type::Void,
            }),
            span: sp.clone(),
            ty: addr_of_ty(None),
        },
        InstKind::Load { e, ty, .. } => Expr::Deref {
            e: Box::new(operand_to_expr(e, env, func)),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::Store { e, src, .. } => {
            let addr = operand_to_expr(e, env, func);
            let dty = store_pointee_ty(&addr);
            Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Deref {
                    e: Box::new(addr),
                    span: sp.clone(),
                    ty: dty.clone(),
                }),
                r: Box::new(operand_to_expr(src, env, func)),
                span: sp.clone(),
                // C11 6.5.16p3: 赋值表达式的类型 = 左操作数的类型（与上面两处
                // Store/IndexStore 同一事实）。
                ty: dty,
            }
        },
        InstKind::IndexLoad { arr, idx, ty, .. } => Expr::Index {
            arr: Box::new(operand_to_expr(arr, env, func)),
            idx: Box::new(operand_to_expr(idx, env, func)),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::IndexAddr { arr, idx, ty } => Expr::AddrOf {
            // 与上面同一形态（本函数是内联临时值用的另一份表达式构造器）。
            e: Box::new(Expr::Index {
                arr: Box::new(operand_to_expr(arr, env, func)),
                idx: Box::new(operand_to_expr(idx, env, func)),
                span: sp.clone(),
                ty: ty.clone(),
            }),
            span: sp.clone(),
            ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(ty.clone()))),
        },
        InstKind::IndexStore {
            arr, idx, src, ty, ..
        } => Expr::Assign {
            op: BinOp::Add,
            l: Box::new(Expr::Index {
                arr: Box::new(operand_to_expr(arr, env, func)),
                idx: Box::new(operand_to_expr(idx, env, func)),
                span: sp.clone(),
                ty: ty.clone(),
            }),
            r: Box::new(operand_to_expr(src, env, func)),
            span: sp.clone(),
            // 与上面 `inst_to_expr_resolved` 的 IndexStore 同一事实（C11 6.5.16p3）：
            // 赋值表达式的类型 = 左操作数类型；Void 会骗过帧规划的 cx 带扫描。
            ty: ty.clone(),
        },
        InstKind::Call {
            callee,
            args,
            ret_ty,
        } => Expr::Call {
            callee: Box::new(operand_to_expr(callee, env, func)),
            args: args.iter().map(|a| operand_to_expr(a, env, func)).collect(),
            span: sp.clone(),
            ty: ret_ty.clone(),
        },
        // C++ 零成本 EH: 同 `inst_to_expr_resolved`, 受保护调用的正常路径就是
        // 一次普通调用; 落地垫序言由 `rebuild_bb` 拦截, 此处仅占位。
        InstKind::Invoke {
            callee,
            args,
            ret_ty,
            ..
        } => Expr::Call {
            callee: Box::new(operand_to_expr(callee, env, func)),
            args: args.iter().map(|a| operand_to_expr(a, env, func)).collect(),
            span: sp.clone(),
            ty: ret_ty.clone(),
        },
        InstKind::EhLandingPad { .. } => Expr::Int {
            v: 0,
            span: sp.clone(),
            ty: Type::Int,
        },
        InstKind::MemberAddr {
            obj,
            obj_ty,
            field,
            ty,
            is_arrow,
            ..
        } => {
            // 子对象地址: 装回 `&obj->field` / `&(obj.field)`, 偏移交给 codegen
            // 现有的地址形态（与 `MemberLoad` 单一真源同一约定）。
            let mut base = operand_to_expr(obj, env, func);
            set_expr_ty_if_compatible(&mut base, obj_ty);
            Expr::AddrOf {
                e: Box::new(Expr::Member {
                    expr: Box::new(base),
                    field: crate::ast::Ident {
                        name: field.clone().into(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: ty.clone(),
                    is_arrow: *is_arrow,
                }),
                span: sp.clone(),
                ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(ty.clone()))),
            }
        },
        InstKind::MemberLoad {
            obj,
            obj_ty,
            field,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = operand_to_expr(obj, env, func);
            set_expr_ty_if_compatible(&mut base, obj_ty);
            Expr::Member {
                expr: Box::new(base),
                field: crate::ast::Ident {
                    name: field.clone().into(),
                    span: sp.clone(),
                },
                span: sp.clone(),
                ty: ty.clone(),
                is_arrow: *is_arrow,
            }
        },
        InstKind::MemberStore {
            obj,
            obj_ty,
            field,
            src,
            ty,
            is_arrow,
            ..
        } => {
            let mut base = operand_to_expr(obj, env, func);
            set_expr_ty_if_compatible(&mut base, obj_ty);
            Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Member {
                    expr: Box::new(base),
                    field: crate::ast::Ident {
                        name: field.clone().into(),
                        span: sp.clone(),
                    },
                    span: sp.clone(),
                    ty: ty.clone(),
                    is_arrow: *is_arrow,
                }),
                r: Box::new(operand_to_expr(src, env, func)),
                span: sp.clone(),
                // C11 6.5.16p3: 赋值表达式的类型 = 左操作数的类型
                ty: ty.clone(),
            }
        },
        InstKind::Select { cond, then_, else_ } => {
            // 三元 (Select) 的结果类型必须等于其两个分支的真实类型, 不能钉死成
            // `Int`(32 位), 否则指针/64 位结果被重建为 `Expr::Cond{ ty: Int }` 后,
            // 下游当作 `Int→指针` 转换插入 `movsxd`(sext i32→i64), 截断高 32 位。
            let then_expr = operand_to_expr(then_, env, func);
            Expr::Cond {
                cond: Box::new(operand_to_expr(cond, env, func)),
                then_: Box::new(then_expr.clone()),
                else_: Box::new(operand_to_expr(else_, env, func)),
                span: sp.clone(),
                ty: then_expr.ty().clone(),
            }
        },
        InstKind::InlineAsm {
            asm_str,
            outputs,
            output_names,
            output_constraints,
            inputs,
            input_names,
            input_constraints,
            clobbers,
            volatile,
            ty,
            output_vars,
            ..
        } => Expr::AsmExpr {
            data: Box::new(crate::ast::AsmPayload {
                asm_str: asm_str.clone(),
                // 与 `inst_to_expr_resolved` 同一代回规则（逐位对齐 + 只在 Ident 位上代），
                // 两处不一致会让「走哪条重建路径」决定 asm 输出绑到哪个对象上。
                outputs: outputs
                    .iter()
                    .enumerate()
                    .map(|(idx, output)| match output_vars.get(idx).and_then(|v| v.as_ref()) {
                        Some(v) if matches!(output, Expr::Ident { .. }) => {
                            ssa_ident_expr(&func.local_splits.ast_name(v), v)
                        },
                        _ => output.clone(),
                    })
                    .collect(),
                output_names: output_names.clone(),
                output_constraints: output_constraints.clone(),
                inputs: inputs
                    .iter()
                    .take(input_names.len())
                    .map(|a| operand_to_expr(a, env, func))
                    .collect(),
                input_names: input_names.clone(),
                input_constraints: input_constraints.clone(),
                clobbers: clobbers.clone(),
                volatile: *volatile,
            }),
            span: sp.clone(),
            ty: ty.clone(),
        },
        InstKind::PreservedDecl { .. } => {
            // Handled separately in rebuild; should not reach here
            Expr::Int {
                v: 0,
                span: sp.clone(),
                ty: Type::Int,
            }
        },
    }
}
