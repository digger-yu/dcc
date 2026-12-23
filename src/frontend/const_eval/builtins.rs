/// 表达式在 C 的真值意义下是不是**恒定**的非零/零，只看得到值域就能定案时返回。
///
/// 只翻这几形：整数常量、`!`（`BUILD_BUG_ON` 展开成 `if (!(!(cond)))`，两层都得翻得过去）、
/// 逗号（值只看右边）与比较。其它形状一律「不知道」——调用方据此**保留原条件求值**
/// （见 `opt::fold_branches_block`），所以这里回答 false 不会改变任何求值。
pub fn truth_by_int_range(e: &Expr) -> Option<bool> {
    match e {
        Expr::Int { v, .. } => Some(*v != 0),
        Expr::Char { v, .. } => Some(*v != 0),
        Expr::Unary {
            op: UnOp::Not,
            e: x,
            ..
        } => truth_by_int_range(x).map(|b| !b),
        Expr::Comma { r, .. } => truth_by_int_range(r),
        Expr::Binop { op, l, r, .. } => cmp_by_int_range(*op, l, r),
        _ => None,
    }
}

/// 左值是不是位域成员（`s.m` / `p->m` / `arr[i].m`；嵌套成员只取最外层字段，
/// 内层基类型已经是那条 Member 的 `ty()`，与 `expr_bitfield_width` 同一判法）。
fn lvalue_is_bitfield_member(e: &Expr) -> bool {
    let Expr::Member {
        expr: inner, field, ..
    } = e
    else {
        return false;
    };
    let inner_ty = inner.ty();
    let struct_ty = match &inner_ty {
        Type::Ptr(p) => &p.base,
        Type::Array(elem, _) => &elem.base,
        other => other,
    };
    match struct_ty {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, false, _) => {
            find_field(fields, &field.name)
                .map(|(f, _)| f.bit_width.is_some())
                .unwrap_or(false)
        },
        _ => false,
    }
}

/// 按类型规范化整数值: 有符号类型截断到位宽后符号扩展, 无符号
/// 类型截断到位宽 (零扩展, 结果非负)。使 i128 承载的常量值与其
/// C 类型宽度语义一致 (如 UInt 上下文中的 -1 → 4294967295)。
fn normalize_int_value(v: i128, ty: &Type) -> i128 {
    if let Some(bits) = int_type_bits(ty) {
        if bits < 128 {
            let mask = if bits == 64 {
                u64::MAX as i128
            } else {
                (1i128 << bits) - 1
            };
            let truncated = v & mask;
            if !is_unsigned_int_ty(ty) && (truncated & (1i128 << (bits - 1))) != 0 {
                truncated | !mask
            } else {
                truncated
            }
        } else {
            v
        }
    } else {
        v
    }
}

/// 类型感知的双目运算求值 (eval_binop 与 eval_with_env 共用)。
/// binop_ty 为常用算术转换后的结果类型:
/// - Div/Mod: 无符号结果类型时, 操作数先重解释为无符号再运算
///   (C99 6.3.1.8)。纯 i128 有符号除法会把 -18U / -__INT_MAX__
///   折叠为 -1, 正确值为 1 (pr94412)。
/// - And/Or/Xor/Shl/Shr: 结果规范化到类型宽度 (有符号符号扩展,
///   无符号掩码), 避免未截断的 i128 中间值泄漏到后续折叠
///   (如有符号 (-1 << 3) 应为 -8 而非 0xFFFFFFF8)。
/// - 比较: 按各操作数自身类型规范化; 任一操作数整型提升后为
///   无符号 (宽度 >= int) 时按无符号比较。
fn arith_binop_values(
    op: BinOp,
    binop_ty: &Type,
    l: &Expr,
    r: &Expr,
    lv: ConstValue,
    rv: ConstValue,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    let is_signed = !is_unsigned_int_ty(binop_ty);
    match op {
        // binary128 加减走 128 位整数尾数精确通道：fold_float 对 f128 一律
        // 拒绝，实参拼接（`0x1p64+0.5f128`）折不下来时外层 roundeven 也
        // 拿不到常量（gcc.dg/torture/builtin-round-roundevenf128.c）。
        BinOp::Add => {
            if !fenv_access && matches!(binop_ty, Type::Float128) {
                if let Some(v) = f128_add_sub(&lv, &rv, false) {
                    return Ok(v);
                }
            }
            // long double 加减同样优先走 80 位精确通道：fold_float 的无损
            // 降级检查会拒掉「f64 溢出但 80 位不溢出」的组合（如
            // torture/960405-1.c 的 `X + X`，X = 2^16383，结果应是 Inf），
            // 全局初始化器物化就只剩 0 —— 那是错值。
            if !fenv_access && ld_operand(&lv) && ld_operand(&rv) {
                if let Some(v) = ld_add_sub(&lv, &rv, false) {
                    return Ok(v);
                }
            }
            add_values(lv, rv, binop_ty, fenv_access)
        },
        BinOp::Sub => {
            if !fenv_access && matches!(binop_ty, Type::Float128) {
                if let Some(v) = f128_add_sub(&lv, &rv, true) {
                    return Ok(v);
                }
            }
            if !fenv_access && ld_operand(&lv) && ld_operand(&rv) {
                if let Some(v) = ld_add_sub(&lv, &rv, true) {
                    return Ok(v);
                }
            }
            sub_values(lv, rv, binop_ty, fenv_access)
        },
        BinOp::Mul => {
            // long double 与 2 的幂相乘是指数平移（尾数不动、无舍入），
            // 在 80 位域精确完成，不受 fold_float 的「无损降 f64」限制：
            // __LDBL_MIN__(2^-16382) 降 f64 直接变 0，但 ×2^n 仍是精确的。
            // 现场：torture/builtin-ldexp-1.c 的 TESTIT4 全是
            // `LDBL_MIN/MAX × exp2l(EXP)` 形态。
            if !fenv_access
                && (matches!(&lv, ConstValue::Float(FloatConst::LongDouble(_)))
                    || matches!(&rv, ConstValue::Float(FloatConst::LongDouble(_))))
            {
                if let Some(v) = ld_mul_pow2(&lv, &rv) {
                    return Ok(v);
                }
            }
            mul_values(lv, rv, binop_ty, fenv_access)
        },
        BinOp::Div | BinOp::Mod => {
            if let (ConstValue::Int(a), ConstValue::Int(b)) = (&lv, &rv) {
                let (a, b) = (*a, *b);
                let a = normalize_int_value(a, binop_ty);
                let b = normalize_int_value(b, binop_ty);
                if b == 0 {
                    return Err(ConstEvalError::DivisionByZero);
                }
                let val = if op == BinOp::Div {
                    if is_signed {
                        a.checked_div(b)
                    } else {
                        (a as u128).checked_div(b as u128).map(|v| v as i128)
                    }
                } else if is_signed {
                    a.checked_rem(b)
                } else {
                    (a as u128).checked_rem(b as u128).map(|v| v as i128)
                };
                val.map(ConstValue::Int).ok_or(ConstEvalError::Overflow)
            } else if op == BinOp::Div {
                div_values(lv, rv, binop_ty, fenv_access)
            } else {
                mod_values(lv, rv, fenv_access)
            }
        },
        BinOp::And => match (lv, rv) {
            (ConstValue::Int(a), ConstValue::Int(b)) => Ok(ConstValue::Int(normalize_int_value(
                normalize_int_value(a, binop_ty) & normalize_int_value(b, binop_ty),
                binop_ty,
            ))),
            _ => Err(ConstEvalError::NotConstant),
        },
        BinOp::Or => match (lv, rv) {
            (ConstValue::Int(a), ConstValue::Int(b)) => Ok(ConstValue::Int(normalize_int_value(
                normalize_int_value(a, binop_ty) | normalize_int_value(b, binop_ty),
                binop_ty,
            ))),
            _ => Err(ConstEvalError::NotConstant),
        },
        BinOp::Xor => match (lv, rv) {
            (ConstValue::Int(a), ConstValue::Int(b)) => Ok(ConstValue::Int(normalize_int_value(
                normalize_int_value(a, binop_ty) ^ normalize_int_value(b, binop_ty),
                binop_ty,
            ))),
            _ => Err(ConstEvalError::NotConstant),
        },
        BinOp::Shl | BinOp::Shr if !(0..128).contains(&rv.as_int().unwrap_or(-1)) => {
            Err(ConstEvalError::InvalidShift(rv.as_int().unwrap_or(0)))
        },
        BinOp::Shl => match (lv, rv) {
            (ConstValue::Int(a), ConstValue::Int(b)) => {
                let a = normalize_int_value(a, binop_ty);
                Ok(ConstValue::Int(normalize_int_value(a.wrapping_shl(b as u32), binop_ty)))
            },
            _ => Err(ConstEvalError::NotConstant),
        },
        BinOp::Shr => match (lv, rv) {
            (ConstValue::Int(a), ConstValue::Int(b)) => {
                // 有符号: 规范化 (符号扩展) 后算术右移; 无符号:
                // 规范化 (掩码) 后逻辑右移。
                let a = normalize_int_value(a, binop_ty);
                Ok(ConstValue::Int(normalize_int_value(a >> b, binop_ty)))
            },
            _ => Err(ConstEvalError::NotConstant),
        },
        BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
            // 地址常量 vs 空指针常量：`(fn == (fn_type)NULL) ? fn : fn` 是内核
            // `_OF_DECLARE` 的静态初始化器形状（`include/linux/of.h:1591`，
            // 实测 `kernel/dma/contiguous.c` 的 `__of_table_cma` 被 E1006 拒掉）。
            // `&obj` 建不出空指针（C11 6.3.2.3p3），比较结果在链接前就确定。
            if let Some(v) = addr_vs_null_cmp(op, &lv, &rv) {
                return Ok(ConstValue::Int(v));
            }
            cmp_binop_values(l, r, lv, rv, op)
        },
        _ => Err(ConstEvalError::NotConstant),
    }
}

/// 地址常量与空指针常量的比较折叠。
///
/// 只接「一侧是地址常量、另一侧是整数 0」这一形：`&obj != 0` 在链接前就为真
/// （C11 6.3.2.3p3），而 `&a == &b` 这类跨符号顺序不可知，必须留给后端。
/// 调用方已在比较臂里，`op` 必为六种比较之一。
fn addr_vs_null_cmp(op: BinOp, lv: &ConstValue, rv: &ConstValue) -> Option<i128> {
    let addr_is_left = matches!(lv, ConstValue::Addr { .. });
    let is_addr_vs_null = matches!(
        (lv, rv),
        (ConstValue::Addr { .. }, ConstValue::Int(0))
            | (ConstValue::Int(0), ConstValue::Addr { .. })
    );
    if !is_addr_vs_null {
        return None;
    }
    // 地址非零：`<` 恒假，`>`/`!=`/`>=` 恒真，`==`/`<=` 恒假。
    // 交换了左右侧时 `a < b` 与 `b > a` 同值，所以只需按「地址在左」翻译。
    let (lt, gt) = if addr_is_left { (false, true) } else { (true, false) };
    Some(match op {
        BinOp::Lt => lt as i128,
        BinOp::Gt => gt as i128,
        BinOp::Le => lt as i128,
        BinOp::Ge => gt as i128,
        BinOp::EqEq => 0,
        _ => 1,
    })
}

/// 两个表达式是否结构等价且都是纯（无副作用、非 volatile 读）。
///
/// 覆盖面收窄到整数自反比较需要的形状：字面量 / 标识符 / 转型 / 一元与
/// 二元运算的递归组合。volatile 读不是纯操作（每次读都可能变），任意
/// 一层类型带 volatile 就拒绕。
fn same_pure_expr(a: &Expr, b: &Expr) -> bool {
    if crate::ast::type_has_volatile(&a.ty()) || crate::ast::type_has_volatile(&b.ty()) {
        return false;
    }
    match (a, b) {
        (Expr::Int { v: va, .. }, Expr::Int { v: vb, .. }) => va == vb,
        (Expr::Char { v: va, .. }, Expr::Char { v: vb, .. }) => va == vb,
        (Expr::Float { c: ca, .. }, Expr::Float { c: cb, .. }) => ca == cb,
        (Expr::Ident { name: na, .. }, Expr::Ident { name: nb, .. }) => na.name == nb.name,
        (Expr::Cast { ty: ta, e: ea, .. }, Expr::Cast { ty: tb, e: eb, .. }) => {
            ta == tb && same_pure_expr(ea, eb)
        },
        (Expr::Unary { op: oa, e: ea, .. }, Expr::Unary { op: ob, e: eb, .. }) => {
            oa == ob && same_pure_expr(ea, eb)
        },
        (
            Expr::Binop {
                op: oa,
                l: la,
                r: ra,
                ..
            },
            Expr::Binop {
                op: ob,
                l: lb,
                r: rb,
                ..
            },
        ) => oa == ob && same_pure_expr(la, lb) && same_pure_expr(ra, rb),
        _ => false,
    }
}

/// 类型感知的整数比较: 在【公共类型】里求值 (C11 6.3.1.8)。
///
/// 公共类型由 `ast::Type::usual_arith_type` 给出 —— 与前端类型推导、SSA→AST
/// 重建、codegen 共用同一真源, 其中已含整数提升 (6.3.1.1p2): `UChar`/`UShort` 提升
/// 为 `int` 后自然留在有符号侧, 不需要另列例外。比较结果本身是 `int`, 与公共类型
/// 无关, 故不能像算术臂那样直接取 `binop_ty`。非整数对回退到 f64 比较。
fn cmp_binop_values(
    l: &Expr,
    r: &Expr,
    lv: ConstValue,
    rv: ConstValue,
    op: BinOp,
) -> Result<ConstValue, ConstEvalError> {
    if let (&ConstValue::Int(a), &ConstValue::Int(b)) = (&lv, &rv) {
        // 两侧都是整数常量时，比较必须在常见算术转换之后的公共类型里进行。
        // 非整数类型（例如用 Int 承载位模式的指针）不套用 usual_arith_type，
        // 保留各自的规范化与既有比较口径。
        let (lt, rt) = (l.ty(), r.ty());
        let common = if int_type_bits(&lt).is_some() && int_type_bits(&rt).is_some() {
            lt.usual_arith_type(&rt)
        } else {
            let unsigned_cmp =
                matches!(&lt, Type::UInt | Type::ULong | Type::ULongLong | Type::UInt128)
                    || matches!(&rt, Type::UInt | Type::ULong | Type::ULongLong | Type::UInt128);
            let a = normalize_int_value(a, &lt);
            let b = normalize_int_value(b, &rt);
            return Ok(ConstValue::Int(if unsigned_cmp {
                cmp_i128(op, unsigned_order(a), unsigned_order(b))
            } else {
                cmp_i128(op, a, b)
            }));
        };
        // 先按各自类型取回常量真值，再截断到公共类型宽度。
        let a = normalize_int_value(normalize_int_value(a, &lt), &common);
        let b = normalize_int_value(normalize_int_value(b, &rt), &common);
        let res = if is_unsigned_int_ty(&common) {
            cmp_i128(op, unsigned_order(a), unsigned_order(b))
        } else {
            cmp_i128(op, a, b)
        };
        return Ok(ConstValue::Int(res));
    }
    // 非整数对（浮点, 或整数/浮点混合）必须在 **f64 域**比较。旧实现把两侧
    // 都 `as i128` 再交给整数比较器: `exp(1.0) <= 2.71` 里 2.718→2 与
    // 2.71→2 被判相等, 整个范围判据折成真 (torture/builtin-math-1.c 靠它
    // 消 link_error); `1e-300 == 0.0` 的 (0,1) 区间小数同理。
    //
    // 任一侧是 long double 时改在 **80 位域**比较: `expl(1.0L) <= 2.71L`
    // 两侧都不可无损降 f64 (2.71L 的 80 位尾数低 11 位非零), 降级路径只能
    // 拒绝折叠, 判据全部留到运行期。binary128 同理改在 **128 位域**：
    // `roundevenf128(0x1p64+0.5) != 0x1p64f128` 的右侧常量 f64 装不下。
    let has_f128 = matches!(&lv, ConstValue::Float(FloatConst::Float128(_)))
        || matches!(&rv, ConstValue::Float(FloatConst::Float128(_)));
    if has_f128 {
        return cmp_float128(lv, rv, op);
    }
    let has_ld = matches!(&lv, ConstValue::Float(FloatConst::LongDouble(_)))
        || matches!(&rv, ConstValue::Float(FloatConst::LongDouble(_)));
    if has_ld {
        return cmp_long_double(lv, rv, op);
    }
    cmp_values(lv, rv, |x, y| cmp_f64(op, x, y))
}

/// 至少一侧是 binary128 的比较: 两侧都提升到 128 位域。
///
/// f32/f64 → binary128 与 long double → binary128 都是精确拓宽，比较结果
/// 与原类型直接比较同序；整数按 C 的转换语义舍入到 113 位尾数。
fn cmp_float128(lv: ConstValue, rv: ConstValue, op: BinOp) -> Result<ConstValue, ConstEvalError> {
    let to128 = |v: &ConstValue| -> Result<[u8; 16], ConstEvalError> {
        match v {
            ConstValue::Float(FloatConst::Float128(b)) => Ok(*b),
            ConstValue::Float(FloatConst::LongDouble(b)) => Ok(crate::float128::from_f80(b)),
            ConstValue::Float(f) => Ok(crate::float128::from_f64(f.as_f64())),
            ConstValue::Int(i) => Ok(crate::float128::from_int(*i)),
            _ => Err(ConstEvalError::NotConstant),
        }
    };
    let a = to128(&lv)?;
    let b = to128(&rv)?;
    match crate::float128::cmp(&a, &b) {
        Some(ord) => Ok(ConstValue::Int(cmp_ordering(op, ord))),
        // NaN: 除 `!=` 外全假 (IEEE 754)。
        None => Ok(ConstValue::Int(matches!(op, BinOp::Ne) as i128)),
    }
}

/// 至少一侧是 long double 的比较: 两侧都提升到 80 位域。
///
/// f32/f64 提升到 80 位是精确的 (80 位尾数更宽、指数范围更大), 提升后的
/// 比较与原类型比较同序; 整数→long double 的转换与 C 的转换语义一致
/// (按 80 位尾数舍入)。binary128 (113 位尾数) 仍拒绝折叠。
fn cmp_long_double(
    lv: ConstValue,
    rv: ConstValue,
    op: BinOp,
) -> Result<ConstValue, ConstEvalError> {
    let to_bits = |v: &ConstValue| -> Result<crate::float80::Bits, ConstEvalError> {
        match v {
            ConstValue::Float(FloatConst::LongDouble(b)) => Ok(*b),
            ConstValue::Float(c) if c.is_float128() => Err(ConstEvalError::NotConstant),
            ConstValue::Float(c) => Ok(crate::float80::from_f64(c.as_f64())),
            ConstValue::Int(i) => Ok(crate::float80::from_i128(*i)),
            _ => Err(ConstEvalError::NotConstant),
        }
    };
    let a = to_bits(&lv)?;
    let b = to_bits(&rv)?;
    match crate::float80::cmp(&a, &b) {
        Some(ord) => Ok(ConstValue::Int(cmp_ordering(op, ord))),
        // NaN: 除 `!=` 外全假 (IEEE 754)。
        None => Ok(ConstValue::Int(matches!(op, BinOp::Ne) as i128)),
    }
}

fn cmp_ordering(op: BinOp, ord: std::cmp::Ordering) -> i128 {
    use std::cmp::Ordering::*;
    match op {
        BinOp::Lt => (ord == Less) as i128,
        BinOp::Gt => (ord == Greater) as i128,
        BinOp::Le => (ord != Greater) as i128,
        BinOp::Ge => (ord != Less) as i128,
        BinOp::EqEq => (ord == Equal) as i128,
        _ => (ord != Equal) as i128,
    }
}

/// 六种比较在 i128 域的求值（已按公共类型规范化/排序）。
fn cmp_i128(op: BinOp, a: i128, b: i128) -> i128 {
    match op {
        BinOp::Lt => (a < b) as i128,
        BinOp::Gt => (a > b) as i128,
        BinOp::Le => (a <= b) as i128,
        BinOp::Ge => (a >= b) as i128,
        BinOp::EqEq => (a == b) as i128,
        _ => (a != b) as i128,
    }
}

/// 六种比较在 f64 域的求值（NaN 语义与 IEEE 754 一致: 除 `!=` 外全假）。
fn cmp_f64(op: BinOp, a: f64, b: f64) -> i128 {
    match op {
        BinOp::Lt => (a < b) as i128,
        BinOp::Gt => (a > b) as i128,
        BinOp::Le => (a <= b) as i128,
        BinOp::Ge => (a >= b) as i128,
        BinOp::EqEq => (a == b) as i128,
        _ => (a != b) as i128,
    }
}

/// 把「按无符号解释的 i128 位模式」单调嵌入到 i128 的全体序, 使调用方可以复用
/// 同一个 `Fn(i128, i128)` 比较器。
///
/// 旧写法 `f(a as u128 as i128, b as u128 as i128)` 是**往返恒等** —— Rust 的
/// `i128 as u128` 保留位模式、`u128 as i128` 再原样取回, 负数还是那个负数,
/// 于是「重解释为无符号」完全没生效, `-1 > 0xffffffffUL` 被折成 0 (gcc 给 1)。
/// 公共类型宽度 < 128 时上一步截断已保证两值非负, 直接比也对; 但 `UInt128`
/// 常量在 i128 里本就以补码负数承载, 只有异或最高位这一种映射同时对两类
/// 宽度都保序。
fn unsigned_order(v: i128) -> i128 {
    ((v as u128) ^ (1u128 << 127)) as i128
}

/// 指针算术的字节缩放: ptr±n 中 n 乘 pointee 大小。
/// 数组类型取元素大小, 指针取 pointee 大小, 其余为 None。
fn pointee_byte_scale(ty: &Type) -> Option<i128> {
    match ty {
        Type::Ptr(inner) => Some(inner.base.size().max(1) as i128),
        Type::Array(elem, _) => Some(elem.base.size().max(1) as i128),
        _ => None,
    }
}

/// 在 f64 域折叠两个浮点常量。任一操作数为 long double 或 binary128 时拒绝折叠：
/// 宿主无 80-bit / 128-bit 运算，f64 折叠会静默改变 `0.1L` / `0.1q` 等的值并
/// 把 113 位尾数截到 53 位，必须留给后端在运行时用 x87 / libgcc TF 例程求值。
/// 结果的表示宽度按表达式类型（`ty`）取舍，见下。
fn fold_float<F>(
    a: FloatConst,
    b: FloatConst,
    ty: &Type,
    fenv_access: bool,
    f: F,
) -> Result<ConstValue, ConstEvalError>
where
    F: FnOnce(f64, f64) -> f64,
{
    if fenv_access || a.is_float128() || b.is_float128() {
        return Err(ConstEvalError::NotConstant);
    }
    // long double 只有在**两边都能无损降为 f64**（位型 round-trip 不变）
    // 时才进 f64 通道。字面量 3.0L/-0x1p5L 这类无损可算；1.1L 这类十进制
    // 展开后丢位的仍拒绝。torture/builtin-logb-1.c 的 LD 判据全靠它：
    // `-100/3.0L` 不折时整个 logbl/significandl 判据都留到运行期。
    let (x, y) = match (lossless_f64(a), lossless_f64(b)) {
        (Some(x), Some(y)) => (x, y),
        _ => return Err(ConstEvalError::NotConstant),
    };
    // 结果按表达式的**目标类型**舍入：`float*float` 的结果就是 float（C11
    // 6.3.1.8 的常用算术转换不会把 float 提升成 double, 提升只发生在函数实参/
    // 可变参等语境）。旧实现统一返回 F64, `-100/96.0f` 于是保留 double 精度,
    // 与 `__builtin_significandf(-100/3.0f)` 的 f32 结果不相等
    // (torture/builtin-logb-1.c 的 TESTIT 判据; 旧比较器的 i128 截断把它
    // 掩盖成了「相等」)。
    let v = f(x, y);
    Ok(ConstValue::Float(match ty {
        Type::Float => FloatConst::F32(v as f32),
        _ => FloatConst::F64(v),
    }))
}

/// 无损降到 f64：LongDouble 要求位型 round-trip 不变，其余直接 as_f64。
fn lossless_f64(v: FloatConst) -> Option<f64> {
    match v {
        FloatConst::LongDouble(bits) => {
            let x = crate::float80::to_f64(&bits);
            (crate::float80::from_f64(x) == bits).then_some(x)
        },
        _ => Some(v.as_f64()),
    }
}

/// 任一侧是 long double 时，加减才能进入 80 位精确通道（结果类型
/// 由 usual arithmetic conversions 保证也是 LongDouble）。
fn ld_operand(v: &ConstValue) -> bool {
    matches!(v, ConstValue::Float(FloatConst::LongDouble(_)))
}

/// long double 加减的 80 位域精确通道（整数尾数实现，RNE，与 x87 等价）。
fn ld_add_sub(lv: &ConstValue, rv: &ConstValue, sub: bool) -> Option<ConstValue> {
    let to80 = |v: &ConstValue| -> Option<crate::float80::Bits> {
        match v {
            ConstValue::Float(FloatConst::LongDouble(b)) => Some(*b),
            ConstValue::Float(FloatConst::Float128(_)) => None,
            ConstValue::Float(f) => Some(crate::float80::from_f64(f.as_f64())),
            ConstValue::Int(i) => Some(crate::float80::from_i128(*i)),
            _ => None,
        }
    };
    let (a, b) = (to80(lv)?, to80(rv)?);
    let r = if sub {
        crate::float80::sub(&a, &b)
    } else {
        crate::float80::add(&a, &b)
    };
    Some(ConstValue::Float(FloatConst::LongDouble(r)))
}

/// binary128 加减的 128 位域精确通道（整数尾数实现，RNE，与 libgcc 等价）。
fn f128_add_sub(lv: &ConstValue, rv: &ConstValue, sub: bool) -> Option<ConstValue> {
    let to128 = |v: &ConstValue| -> Option<[u8; 16]> {
        match v {
            ConstValue::Float(FloatConst::Float128(b)) => Some(*b),
            // 80 位 → binary128 是精确拓宽（64 位有效数字 ⊂ 113 位）。
            ConstValue::Float(FloatConst::LongDouble(b)) => Some(crate::float128::from_f80(b)),
            ConstValue::Float(f) => Some(crate::float128::from_f64(f.as_f64())),
            ConstValue::Int(i) => Some(crate::float128::from_int(*i)),
            _ => None,
        }
    };
    let (a, b) = (to128(lv)?, to128(rv)?);
    let r = if sub {
        crate::float128::sub(&a, &b)
    } else {
        crate::float128::add(&a, &b)
    };
    Some(ConstValue::Float(FloatConst::Float128(r)))
}

/// long double × 2 的幂的精确乘法通道：一侧是 2 的幂时纯指数平移，
/// 不受 fold_float 的无损降 f64 限制。
fn ld_mul_pow2(lv: &ConstValue, rv: &ConstValue) -> Option<ConstValue> {
    let to80 = |v: &ConstValue| -> Option<crate::float80::Bits> {
        match v {
            ConstValue::Float(FloatConst::LongDouble(b)) => Some(*b),
            ConstValue::Float(FloatConst::Float128(_)) => None,
            ConstValue::Float(f) => Some(crate::float80::from_f64(f.as_f64())),
            ConstValue::Int(i) => Some(crate::float80::from_i128(*i)),
            _ => None,
        }
    };
    let (a, b) = (to80(lv)?, to80(rv)?);
    let (n, other, flip) = match pow2_exponent(&a) {
        Some(n) => (n, b, a[9] & 0x80 != 0),
        None => (pow2_exponent(&b)?, a, b[9] & 0x80 != 0),
    };
    let mut r = crate::float80::ldexp(other, n);
    if flip {
        r[9] ^= 0x80;
    }
    Some(ConstValue::Float(FloatConst::LongDouble(r)))
}

/// `b` 是 ±2^n（非零、非 Inf/NaN）时返回 n。
fn pow2_exponent(b: &crate::float80::Bits) -> Option<i32> {
    let e = crate::float80::exp_field(b);
    let m = crate::float80::mantissa(b);
    if e == 0x7FFF {
        return None;
    }
    if e == 0 {
        // 非规格化段：单比特尾数 = 2^(k-16445)。
        return (m.count_ones() == 1).then(|| m.trailing_zeros() as i32 - 16445);
    }
    // 规格化段：只有 j-bit 的尾数才是 2 的幂。
    (m == 1u64 << 63).then(|| e as i32 - 16383)
}

fn add_values(
    l: ConstValue,
    r: ConstValue,
    ty: &Type,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    match (l, r) {
        (ConstValue::Int(a), ConstValue::Int(b)) => Ok(ConstValue::Int(a.wrapping_add(b))),
        (ConstValue::Float(a), ConstValue::Float(b)) => {
            fold_float(a, b, ty, fenv_access, |x, y| x + y)
        },
        (ConstValue::Int(a), ConstValue::Float(b)) => fold_float(
            FloatConst::F64(crate::float80::i128_to_f64(a)),
            b,
            ty,
            fenv_access,
            |x, y| x + y,
        ),
        (ConstValue::Float(a), ConstValue::Int(b)) => fold_float(
            a,
            FloatConst::F64(crate::float80::i128_to_f64(b)),
            ty,
            fenv_access,
            |x, y| x + y,
        ),
        _ => Err(ConstEvalError::NotConstant),
    }
}
fn sub_values(
    l: ConstValue,
    r: ConstValue,
    ty: &Type,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    match (l, r) {
        (ConstValue::Int(a), ConstValue::Int(b)) => Ok(ConstValue::Int(a.wrapping_sub(b))),
        (ConstValue::Float(a), ConstValue::Float(b)) => {
            fold_float(a, b, ty, fenv_access, |x, y| x - y)
        },
        (ConstValue::Int(a), ConstValue::Float(b)) => fold_float(
            FloatConst::F64(crate::float80::i128_to_f64(a)),
            b,
            ty,
            fenv_access,
            |x, y| x - y,
        ),
        (ConstValue::Float(a), ConstValue::Int(b)) => fold_float(
            a,
            FloatConst::F64(crate::float80::i128_to_f64(b)),
            ty,
            fenv_access,
            |x, y| x - y,
        ),
        _ => Err(ConstEvalError::NotConstant),
    }
}
fn mul_values(
    l: ConstValue,
    r: ConstValue,
    ty: &Type,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    match (l, r) {
        (ConstValue::Int(a), ConstValue::Int(b)) => Ok(ConstValue::Int(a.wrapping_mul(b))),
        (ConstValue::Float(a), ConstValue::Float(b)) => {
            fold_float(a, b, ty, fenv_access, |x, y| x * y)
        },
        (ConstValue::Int(a), ConstValue::Float(b)) => fold_float(
            FloatConst::F64(crate::float80::i128_to_f64(a)),
            b,
            ty,
            fenv_access,
            |x, y| x * y,
        ),
        (ConstValue::Float(a), ConstValue::Int(b)) => fold_float(
            a,
            FloatConst::F64(crate::float80::i128_to_f64(b)),
            ty,
            fenv_access,
            |x, y| x * y,
        ),
        _ => Err(ConstEvalError::NotConstant),
    }
}
fn div_values(
    l: ConstValue,
    r: ConstValue,
    ty: &Type,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    match (l, r) {
        (ConstValue::Int(_), ConstValue::Int(0)) => Err(ConstEvalError::DivisionByZero),
        (ConstValue::Int(a), ConstValue::Int(b)) => a
            .checked_div(b)
            .map(ConstValue::Int)
            .ok_or(ConstEvalError::Overflow),
        (ConstValue::Float(a), ConstValue::Float(b)) => {
            fold_float(a, b, ty, fenv_access, |x, y| x / y)
        },
        (ConstValue::Int(a), ConstValue::Float(b)) => fold_float(
            FloatConst::F64(crate::float80::i128_to_f64(a)),
            b,
            ty,
            fenv_access,
            |x, y| x / y,
        ),
        (ConstValue::Float(a), ConstValue::Int(b)) => fold_float(
            a,
            FloatConst::F64(crate::float80::i128_to_f64(b)),
            ty,
            fenv_access,
            |x, y| x / y,
        ),
        _ => Err(ConstEvalError::NotConstant),
    }
}
fn mod_values(
    l: ConstValue,
    r: ConstValue,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    match (l, r) {
        (ConstValue::Int(_), ConstValue::Int(0)) => Err(ConstEvalError::DivisionByZero),
        (ConstValue::Int(a), ConstValue::Int(b)) => a
            .checked_rem(b)
            .map(ConstValue::Int)
            .ok_or(ConstEvalError::Overflow),
        (ConstValue::Float(a), ConstValue::Float(b)) => {
            if fenv_access
                || a.is_long_double()
                || b.is_long_double()
                || a.is_float128()
                || b.is_float128()
            {
                return Err(ConstEvalError::NotConstant);
            }
            // C fmod semantics: a - trunc(a/b) * b
            // Rust f64 % f64 matches C fmod()
            let (af, bf) = (a.as_f64(), b.as_f64());
            if bf == 0.0 {
                return Err(ConstEvalError::DivisionByZero);
            }
            Ok(ConstValue::Float(FloatConst::F64(af % bf)))
        },
        _ => Err(ConstEvalError::NotConstant),
    }
}
fn cmp_values<F: Fn(f64, f64) -> i128>(
    l: ConstValue,
    r: ConstValue,
    f: F,
) -> Result<ConstValue, ConstEvalError> {
    // LongDouble / Float128 不做编译期比较折叠: 宿主无 80-bit / 128-bit
    // 运算, 降级到 f64 会把仅尾数低位不同的两个值判成相等 (与解释器
    // 对该类型的真实比较结果相反)。与 fold_float / mod_values 同口径。
    //
    // 例外: 能**无损**降到 f64 的 long double 值（from_f64(to_f64(b)) 后
    // 位型不变, 即尾数低 11 位为 0 且指数在 f64 范围内）转 f64 比较与
    // 80-bit 比较逐位一致, 可以折。torture/builtin-rounding-1.c 的
    // `__builtin_truncl(3.2) != 3` 这类整值判据靠它成常量; binary128
    // 仍一律拒绝。NaN 的位型经 round-trip 会被规范化 ⇒ 自然落到拒绝。
    let promote = |v: &ConstValue| -> Result<f64, ConstEvalError> {
        match v {
            ConstValue::Float(c @ FloatConst::LongDouble(b)) => {
                let x = c.as_f64();
                if crate::float80::from_f64(x) == *b {
                    Ok(x)
                } else {
                    Err(ConstEvalError::NotConstant)
                }
            },
            ConstValue::Float(c) if c.is_float128() => Err(ConstEvalError::NotConstant),
            _ => v.as_float().ok_or(ConstEvalError::NotConstant),
        }
    };
    // 提升到 f64 比较; 整数/整数走 i128 -> f64 精确
    let a = promote(&l)?;
    let b = promote(&r)?;
    Ok(ConstValue::Int(f(a, b)))
}

/// 字符串字面量稳定性 ID: 不直接哈希 (避免开销), 仅在 const_eval
/// 内部使用, codegen 仍按需要 dedup。 实际 label 由 codegen
/// 分配; const_eval 这里给的是 logical label。
pub fn const_str_id(data: &[u8]) -> u64 {
    // FNV-1a 64-bit
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 把词法器抓出来的整型字面量文本解析为 i128。
/// 支持十进制 / 0x / 0X / 0b / 0B / 八进制, 后缀 u/l/ll/U/L 忽略。
/// 仅用于 __builtin_* 折叠等需要从字面量文本构造常量的场景。
pub fn eval_int_lit(s: &str) -> Option<i128> {
    // Integer literal text has a single source of truth in the C++ front end;
    // it strips suffixes before radix parsing and also handles C23 digit separators.
    crate::cpp::const_text::parse_integer_literal_text(s)
}

/// __builtin_offsetof(type, member) 编译期偏移
///
/// 兼容旧调用点的形状：折不动就返回 0（与历史行为逐字相同）。需要区分
/// 「下标不是整型常量表达式」的调用点请用 [`Self::eval_offsetof_opt`]。
pub fn eval_offsetof(ty: &Type, member: &str) -> usize {
    eval_offsetof_opt(ty, member).unwrap_or(0)
}

/// `__builtin_offsetof(type, member)` 的编译期偏移。
///
/// 路径是 `.` 连接的 member-designator，**每一段都能带任意个 `[常量]` 下标**
/// （C11 6.7.9p6；内核大量使用，如 `drivers/tty/serial/serial_core.c:3581` 的
/// `offsetof(struct serial_rs485, padding[1])`）。旧实现把 `[...]` 截掉不看，于是
/// 下标一律算成首元素偏移（上面那条给 12 而不是 16），`_Static_assert` 假失败
/// （实测 W0010，gcc 同文件 0 条）。另一处旧行为是把**顶层联合体**直接返回 0，
/// 而联合体各成员偏移本就是 0，与结构体走同一条字段下降路径即可。
///
/// 只在「下标存在但读不出整型常量」时返回 `None`（那按 C 本来就不是合法的
/// offsetof，上层据此报非常量，而不是悄悄折成一个偏小的数）；找不到字段仍然
/// 按旧行为**就地停下**并返回已累加到的偏移，不给新的错误路径让已有调用点改行为。
pub fn eval_offsetof_opt(ty: &Type, member: &str) -> Option<usize> {
    // 字段表一律拿副本：这一步只在编译期跑几次 offsetof，不值得为借用生命周期
    // 再把函数拆成两段。
    let mut current_fields: Vec<crate::ast::Field> = match ty {
        Type::Struct(_, f, _, _, _) | Type::Union(_, f, _, _, _) => f.as_ref().clone(),
        _ => return Some(0),
    };
    let parts: Vec<&str> = member.split('.').collect();
    let mut offset = 0usize;
    for (i, part) in parts.iter().enumerate() {
        let (name, subs) = split_offsetof_part(part);
        let Some((field, inner_off)) =
            find_field(&current_fields, name).map(|(f, o)| (f.clone(), o))
        else {
            break;
        };
        offset += field.offset + inner_off;
        let mut cur_ty = field.ty;
        for sub in subs {
            let elem = match &cur_ty {
                Type::Array(inner, _) => inner.base.clone(),
                // 不是数组却带下标：这形状旧实现也是直接丢掉下标，保持不前进。
                _ => break,
            };
            let idx = offsetof_subscript_index(sub)?;
            offset += (idx as usize).wrapping_mul(elem.size());
            cur_ty = elem;
        }
        if i + 1 < parts.len() {
            current_fields = match &cur_ty {
                Type::Struct(_, f, _, _, _) | Type::Union(_, f, _, _, _) => f.as_ref().clone(),
                _ => break,
            };
        }
    }
    Some(offset)
}

/// 把 `offsetof` 路径中的一段拆成「字段名 + 若干下标」：`padding[1]` →
/// `("padding", ["1"])`，`m[1][2]` → `("m", ["1", "2"])`，下标里还能套括号。
fn split_offsetof_part(part: &str) -> (&str, Vec<&str>) {
    let Some(bp) = part.find('[') else {
        return (part, Vec::new());
    };
    let name = &part[..bp];
    let b = part.as_bytes();
    let mut subs = Vec::new();
    let mut i = bp;
    while i < b.len() {
        if b[i] != b'[' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut d = 1_i32;
        let mut j = i + 1;
        while j < b.len() {
            match b[j] {
                b'[' => d += 1,
                b']' => {
                    d -= 1;
                    if d == 0 {
                        break;
                    }
                },
                _ => {},
            }
            j += 1;
        }
        if d != 0 {
            break; // 括号不配对：剩下的原样丢掉，不猜
        }
        subs.push(&part[start..j]);
        i = j + 1;
    }
    (name, subs)
}

/// 下标文本 → 整型值。先试单个字面量（能处理 `0x10`、`2UL` 这类后缀），
/// 不行再交给已有的纯算术折叠（`+ - * ( )`，内联汇编位移那套同一工具），
/// 不另开第三个算术子集。
fn offsetof_subscript_index(s: &str) -> Option<i64> {
    let t = s.trim();
    if let Some(v) = eval_int_lit(t) {
        return i64::try_from(v).ok();
    }
    crate::codegen::x86_64::Codegen::eval_pure_numeric_arith(t)
}

pub fn is_constant(expr: &Expr) -> bool {
    // 函数设计符（`func` 不带 `&`）在 C 里就是一个链接期地址常量：内核
    // `arch/x86/include/asm/irq_stack.h` 的 `call_on_stack(func, ...)` 传的是
    // `[__func] "i" (func)`，GCC 在这里折成符号名后发 `call handle_stack_overflow`。
    // 只看 `eval`（返回 i128）会把它当成非常量，于是只立即数约束硬失败。
    if matches!(
        expr,
        Expr::Ident {
            ty: crate::ast::Type::Func(..),
            ..
        }
    ) {
        return true;
    }
    eval(expr).is_ok()
}

/// `__builtin_constant_p(x)` 专用的判据：比 `is_constant` 多算一类 —— **字符串字面量**。
///
/// 为什么不直接改 `is_constant`：那个函数还喂给内联汇编的立即数约束与 `_Static_assert`，
/// 那边要的确实是「能算出一个数值」；字符串是链接期地址，算不出 `i128`，把它当常量会
/// 让那些消费点在“拿值”的那一步硬失败。而 gcc 对 `__builtin_constant_p("hi")` 给 1
/// （字面量就是一个静态对象地址），实测差这一条直接打坏 gcc-torture 的 `bcp-1.c`。
pub fn is_constant_p_arg(expr: &Expr) -> bool {
    matches!(expr, Expr::String { .. }) || is_constant(expr)
}

/// 把表达式渲染为可读文本 (用于 `_Static_assert` 失败时的诊断)。
/// 模仿 GCC 的 `stringify` 风格：操作符前后留空格，标识符原样输出。
pub struct ExprDebug<'a>(pub &'a Expr);

impl<'a> std::fmt::Display for ExprDebug<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Expr::Int { v, .. } => write!(f, "{}", v),
            Expr::Char { v, .. } => {
                if *v >= 0 && *v <= 0x10ffff {
                    if let Some(c) = char::from_u32(*v as u32) {
                        write!(f, "'{}'", c)
                    } else {
                        write!(f, "'\\x{:x}'", *v)
                    }
                } else {
                    write!(f, "'\\x{:x}'", *v)
                }
            },
            Expr::Float { c, .. } => write!(f, "{}", c.as_f64()),
            Expr::String { data, .. } => {
                write!(f, "\"")?;
                for b in data {
                    if *b == 0 {
                        break;
                    }
                    if *b == b'"' {
                        write!(f, "\\\"")?;
                    } else if *b == b'\\' {
                        write!(f, "\\\\")?;
                    } else if (0x20..0x7f).contains(b) {
                        write!(f, "{}", *b as char)?;
                    } else {
                        write!(f, "\\x{:02x}", b)?;
                    }
                }
                write!(f, "\"")
            },
            Expr::Ident { name, .. } => write!(f, "{}", name.name),
            Expr::Binop { op, l, r, .. } => {
                let sym = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Mod => "%",
                    BinOp::And => "&",
                    BinOp::Or => "|",
                    BinOp::Xor => "^",
                    BinOp::Shl => "<<",
                    BinOp::Shr => ">>",
                    BinOp::Lt => "<",
                    BinOp::Gt => ">",
                    BinOp::Le => "<=",
                    BinOp::Ge => ">=",
                    BinOp::EqEq => "==",
                    BinOp::Ne => "!=",
                    BinOp::AndAnd => "&&",
                    BinOp::OrOr => "||",
                };
                write!(f, "({} {} {})", ExprDebug(l), sym, ExprDebug(r))
            },
            Expr::Unary { op, e, .. } => {
                let sym = match op {
                    UnOp::Neg => "-",
                    UnOp::Not => "!",
                    UnOp::BitNot => "~",
                    UnOp::Plus => "+",
                };
                write!(f, "{}{}", sym, ExprDebug(e))
            },
            Expr::SizeofTy { ty, .. } => write!(f, "sizeof({})", ty),
            Expr::SizeofExpr { e, .. } => write!(f, "sizeof({})", ExprDebug(e)),
            Expr::AlignofTy { ty, .. } => write!(f, "_Alignof({})", ty),
            Expr::AlignofExpr { e, .. } => write!(f, "_Alignof({})", ExprDebug(e)),
            Expr::Cast { ty, e, .. } => write!(f, "({}){}", ty, ExprDebug(e)),
            Expr::Index { arr, idx, .. } => write!(f, "{}[{}]", ExprDebug(arr), ExprDebug(idx)),
            Expr::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                if *is_arrow {
                    write!(f, "{}->{}", ExprDebug(expr), field.name)
                } else {
                    write!(f, "{}.{}", ExprDebug(expr), field.name)
                }
            },
            Expr::AddrOf { e, .. } => write!(f, "&{}", ExprDebug(e)),
            Expr::Deref { e, .. } => write!(f, "*{}", ExprDebug(e)),
            Expr::Call { callee, args, .. } => {
                write!(f, "{}(", ExprDebug(callee))?;
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", ExprDebug(a))?;
                }
                write!(f, ")")
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                write!(f, "({} ? {} : {})", ExprDebug(cond), ExprDebug(then_), ExprDebug(else_))
            },
            Expr::Assign { l, r, .. } => write!(f, "{} = {}", ExprDebug(l), ExprDebug(r)),
            Expr::PostInc { e, .. } => write!(f, "{}++", ExprDebug(e)),
            Expr::PostDec { e, .. } => write!(f, "{}--", ExprDebug(e)),
            Expr::PreInc { e, .. } => write!(f, "++{}", ExprDebug(e)),
            Expr::PreDec { e, .. } => write!(f, "--{}", ExprDebug(e)),
            Expr::Comma { l, r, .. } => write!(f, "({}, {})", ExprDebug(l), ExprDebug(r)),
            Expr::CompoundLit { ty, inits, .. } => {
                write!(f, "({}){{", ty)?;
                for (i, it) in inits.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    match it {
                        crate::ast::InitItem::Expr(e) => write!(f, "{}", ExprDebug(e))?,
                        crate::ast::InitItem::Designated { value, .. } => {
                            write!(f, "{}", ExprDebug(value))?
                        },
                    }
                }
                write!(f, "}}")
            },
            Expr::InitList { inits, .. } => {
                write!(f, "{{")?;
                for (i, it) in inits.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    match it {
                        crate::ast::InitItem::Expr(e) => write!(f, "{}", ExprDebug(e))?,
                        crate::ast::InitItem::Designated { value, .. } => {
                            write!(f, "{}", ExprDebug(value))?
                        },
                    }
                }
                write!(f, "}}")
            },
            Expr::Offsetof { ty, data, .. } => write!(f, "offsetof({}, {})", ty, data.member),
            _ => write!(f, "<expr>"),
        }
    }
}

/// 剥掉「末端是字符串字面量」的强制转换链：`(u8*)" "` 与 `" "` 在静态
/// 初始化槽里指向同一地址。只有末端确实是 `Expr::String` 时才剥，
/// 其余转换原样返回，以免影响整型截断等语义。
/// 静态数据发射器只认 `Expr::String` 形态，缺了这一步 `(T*)"x"` 初始化
/// 指针槽会被 0 填充（sqlite3.c trimFunc 的 `azOne = {(u8*)" "}`）。
pub fn unwrap_string_cast(e: &Expr) -> &Expr {
    match e {
        Expr::Cast { e: inner, .. } => {
            let stripped = unwrap_string_cast(inner);
            if matches!(stripped, Expr::String { .. }) {
                stripped
            } else {
                e
            }
        },
        // `&"abc"` 与退化后的 `"abc"` 指向同一个字符对象 (C11 6.3.2.1p3 +
        // 6.5.3.2p3: `&*E` 等价 `E`)，静态指针槽里应写同一个 rodata 地址。
        // 内核 `STATIC_LOCKDEP_MAP_INIT(name, &name)` 的 `.key = &"file:line"`
        // 完全依赖这一步：旧实现只认 Cast→String，`&String` 落到
        // `Expr::AddrOf` 的 `_ => NotConstant`，key 槽被 0 填充，随后
        // `lockdep_copy_map()` 把这份 map 拷到栈上，`assign_lock_key()` 认定
        // 它是「non-static key」并关闭 lockdep。
        Expr::AddrOf { e: inner, .. } => {
            let stripped = unwrap_string_cast(inner);
            if matches!(stripped, Expr::String { .. }) {
                stripped
            } else {
                e
            }
        },
        _ => e,
    }
}

/// `__builtin_object_size` / `__builtin_dynamic_object_size` 无法证明对象大小时的返回值：
/// `type & 2 == 0`（「最大已知大小」，mode 0/1）→ `(size_t)-1`；`type & 2 != 0`
/// （「最小已知大小」，mode 2/3）→ 0。
///
/// 这个极性不是可选的：内核 FORTIFY 用 `if (p_size != SIZE_MAX && p_size < size)`
/// 判溢出，mode 0/1 的未知必须给 `SIZE_MAX` 才折得掉检查；给 0 会把每次
/// `memset(extern_array, …)` 都判成越界（`clear_bss()` 在 IDT 之前 panic → triple fault）。
pub fn object_size_unknown(type_arg: i128) -> i128 {
    if type_arg & 2 == 0 {
        u64::MAX as i128
    } else {
        0
    }
}

/// `__builtin_object_size(ptr, type)` 的最终常量值（未知按 `type` 取 [`object_size_unknown`]）。
pub fn object_size_value(ptr: &Expr, type_arg: i128) -> i128 {
    object_size(ptr, type_arg).unwrap_or_else(|| object_size_unknown(type_arg))
}

/// 编译期 `__builtin_object_size(ptr, type)` 求值。未知时返回 `None`，
/// 调用方应回退为 [`object_size_unknown`]（mode 0/1 → `(size_t)-1`，mode 2/3 → 0）。
///
/// 语义（与 GCC 13/Clang 对齐，`type & 1` 选「整体对象」还是「最近包围子对象」）：
/// * 已知对象的整体大小 → mode 0/2；
/// * 已知对象的成员子对象大小（数组成员取整个数组）→ mode 1/3；
/// * 外部/不完整数组、函数形参指针、无法证明的指针值 → 未知。
pub fn object_size(ptr: &Expr, type_arg: i128) -> Option<i128> {
    let (whole, sub) = object_size_pair(ptr, false);
    if type_arg & 1 == 0 {
        whole
    } else {
        sub
    }
}

/// 从已知大小里扣掉指针偏移；扣成负数（越界）按未知处理。
fn shift_size(size: Option<i128>, off: i128) -> Option<i128> {
    size.and_then(|s| s.checked_sub(off)).filter(|s| *s >= 0)
}

/// 指针/数组表达式的元素大小（用于指针算术的偏移换算）。
/// `sizeof(void)` == 1（GCC/Clang 口径）；`Type::Void.size()` 为 0，需夹到 1。
fn pointee_size(ty: &Type) -> Option<i128> {
    match ty {
        Type::Ptr(inner) => Some(inner.size().max(1) as i128),
        Type::Array(elem, _) => Some(elem.size().max(1) as i128),
        _ => None,
    }
}
