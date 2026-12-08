//! 直线代码上的位级常量传播，供 `-O` 的条件折叠使用。
//!
//! 只跟踪单个函数体里可证明的“已知 0 / 已知 1”位。它刻意不处理跨分支、
//! 跨循环或取地址后的变量：一旦流控制可能改变值或存在别名，就丢掉该变量
//! 的事实。这样它只能把**确定恒真/恒假**的条件折成常量，不会把猜测当事实。

use crate::ast::*;
use crate::diagnostics::Span;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
struct Bits {
    ones: u128,
    zeros: u128,
    width: u32,
}

impl Bits {
    fn unknown(width: u32) -> Self {
        let width = width.clamp(1, 128);
        Self {
            ones: 0,
            zeros: 0,
            width,
        }
    }

    fn exact(value: i128, width: u32) -> Self {
        let width = width.clamp(1, 128);
        let mask = mask_for(width);
        let v = (value as u128) & mask;
        Self {
            ones: v,
            zeros: (!v) & mask,
            width,
        }
    }

    fn mask(self) -> u128 {
        mask_for(self.width)
    }

    fn known(self) -> bool {
        (self.ones | self.zeros) & self.mask() == self.mask()
    }

    fn exact_value(self) -> Option<i128> {
        if !self.known() {
            return None;
        }
        let mask = self.mask();
        let raw = self.ones & mask;
        if self.width >= 128 {
            Some(raw as i128)
        } else if raw & (1u128 << (self.width - 1)) != 0 {
            Some((raw | !mask) as i128)
        } else {
            Some(raw as i128)
        }
    }

    /// 已知值的「零扩展」读法：把值当作该宽度的无符号数。
    ///
    /// `exact_value` 按有符号语义做符号扩展，是**依赖类型符号性**的猜测：同一位
    /// 模式 0xFFFF 在 `unsigned short` 里是 65535、在 `short` 里是 -1。无符号比较
    /// 必须走这里，否则 `w1 = (unsigned short)-1; w1 != 65535` 会被判成恒真。
    fn raw_value(self) -> Option<u128> {
        if !self.known() {
            return None;
        }
        Some(self.ones & self.mask())
    }

    /// 把事实搬到更宽的位宽上：无符号一律零扩展，有符号按符号位扩展（符号位
    /// 未知时高位同样未知）。赋值/初始化时用它把事实对齐到**目标对象**的宽度，
    /// 否则 `unsigned short us; long l = us;` 之类会把 16 位事实贴到 64 位变量上。
    fn extend(self, width: u32, signed: bool) -> Self {
        let width = width.clamp(1, 128);
        if width <= self.width {
            return self.truncate(width);
        }
        let fill = if signed {
            self.known_bit(self.width - 1)
        } else {
            Some(false)
        };
        let mut ones = self.ones & self.mask();
        let mut zeros = self.zeros & self.mask();
        let high = mask_for(width) & !mask_for(self.width);
        match fill {
            Some(true) => ones |= high,
            Some(false) => zeros |= high,
            None => {},
        }
        Bits { ones, zeros, width }
    }

    fn known_bit(self, bit: u32) -> Option<bool> {
        if bit >= self.width {
            return Some(false);
        }
        let m = 1u128 << bit;
        if self.ones & m != 0 {
            Some(true)
        } else if self.zeros & m != 0 {
            Some(false)
        } else {
            None
        }
    }

    fn truncate(self, width: u32) -> Self {
        let width = width.clamp(1, 128);
        let mask = mask_for(width);
        Self {
            ones: self.ones & mask,
            zeros: self.zeros & mask,
            width,
        }
    }
}

fn mask_for(width: u32) -> u128 {
    if width >= 128 {
        u128::MAX
    } else {
        (1u128 << width) - 1
    }
}

fn int_width(ty: &Type) -> Option<(u32, bool)> {
    use Type::*;
    Some(match ty {
        Bool => (1, false),
        Char | SChar => (8, true),
        UChar | Char8 => (8, false),
        Char16 => (16, false),
        Short => (16, true),
        UShort => (16, false),
        Int => (32, true),
        UInt => (32, false),
        Long | LongLong => (64, true),
        ULong | ULongLong => (64, false),
        Int128 => (128, true),
        UInt128 => (128, false),
        Enum(_, _, Some(under)) => int_width(&under.base)?,
        Enum(_, _, None) => (32, true),
        _ => return None,
    })
}

/// 整数转换（C11 6.3.1.3）：按**数学值**转换，再对 `2^width` 取模。
///
/// 已知值时给出精确结果，因此 `(unsigned short)(signed char)-31` 得到 65505、
/// `(int)(unsigned short)65535` 得到 65535、`(signed char)200` 得到 -56。
/// 只做位模式截断会把前两者分别留在 8 位/16 位的原始模式下，符号性判断随之出错
/// （实测 `execute/pr35163.c`：`a > (unsigned short)b` 被折成恒真，-O1 起无条件
/// `abort()`）。
///
/// 值未知时退回截断：高位保持未知是保守方向（少折，不会错折）。
fn cast_bits(b: Bits, src_signed: bool, width: u32) -> Bits {
    match to_common_width(b, src_signed, width) {
        Some(raw) if b.width <= width || b.known() => {
            // `to_common_width` 已在 `width` 位上取模，按无符号读回即可精确重建。
            Bits {
                ones: raw & mask_for(width),
                zeros: !raw & mask_for(width),
                width: width.clamp(1, 128),
            }
        },
        _ => b.truncate(width),
    }
}

/// `_Bool` 目标的赋值不是「按 1 位截断」，而是 C11 6.3.1.2 的 `(v != 0)`
/// 归一化：`_Bool lb; lb = 512;` 得 1（截断到 1 位会得 0，于是 `!lb` 被折成
/// 恒真 —— fixtures/c/bool_conversion_nonzero.c 的失败码 1）。
fn bool_fact(value: Option<Bits>) -> Bits {
    match value.and_then(truth_bits) {
        Some(true) => Bits::exact(1, 1),
        Some(false) => Bits::exact(0, 1),
        None => Bits::unknown(1),
    }
}

/// `x + c` / `x - c` 的逐位传播。c 为常数，按补码逐位加。
fn add_const(b: Bits, c: i128) -> Bits {
    let width = b.width;
    let mask = mask_for(width);
    let c = (c as u128) & mask;
    let mut ones = 0u128;
    let mut zeros = 0u128;
    let mut carry: Option<bool> = Some(false);
    for i in 0..width {
        let bit = b.known_bit(i);
        let cb = (c >> i) & 1 != 0;
        let (sum, carry_out) = match (bit, carry) {
            (Some(x), Some(cy)) => {
                let total = x as u8 + cb as u8 + cy as u8;
                (Some(total & 1 != 0), Some(total >= 2))
            },
            _ => (None, None),
        };
        match sum {
            Some(true) => ones |= 1u128 << i,
            Some(false) => zeros |= 1u128 << i,
            None => {},
        }
        carry = carry_out;
    }
    Bits { ones, zeros, width }
}

fn negate(b: Bits) -> Bits {
    // 补码取负：低位的连续 0 仍然是 0；更高位一般不可知。
    // 这里只保留这个可证明的部分，避免把未知位误标成已知。
    let mut zeros = 0u128;
    for i in 0..b.width {
        match b.known_bit(i) {
            Some(false) => zeros |= 1u128 << i,
            Some(true) => break,
            None => break,
        }
    }
    Bits {
        ones: 0,
        zeros,
        width: b.width,
    }
}

/// 整数提升（C11 6.3.1.1p2）：rank 低于 `int` 的类型一律提升为 `int`。
///
/// 这不是「更宽就好」的近似：`unsigned short` 的全部值（0..65535）都能被 `int`
/// 表示，所以它**提升成有符号 int**，而不是变成 `unsigned int`。比较的符号性
/// 完全由提升后的类型决定，见 [`usual_arith`]。
fn promote_int(ty: &Type) -> Option<(u32, bool)> {
    let (w, s) = int_width(ty)?;
    Some(if w < 32 { (32, true) } else { (w, s) })
}

/// 通常算术转换用于比较的结果：`(公共宽度, 是否按无符号比较)`（C11 6.3.1.8）。
///
/// 两条容易写反的规则：
///   * 一侧无符号且**宽度不小于**有符号一侧 ⇒ 无符号比较（无符号型装不进更窄的
///     有符号型，只能两边都转成无符号）；
///   * 一侧无符号但**更窄** ⇒ 有符号比较（更宽的有符号型能表示它的全部值）。
///
/// 实测形状（`execute/pr35163.c`）：`signed char a = -30; a > (unsigned short)-31`。
/// 两侧都提升成 `int` ⇒ 有符号比较 ⇒ -30 > 65505 为**假**。旧实现取「任一侧
/// 无符号就按无符号」，把 -30 变成 65506 判成真，-O1 起直接把 `abort()` 发成
/// 无条件调用。同一个错误也覆盖 `unsigned short 0xFFFF == -1`（应为假）与
/// `unsigned int u; long l; u > l`（`long` 更宽 ⇒ 有符号）这类形态。
fn usual_arith(l: (u32, bool), r: (u32, bool)) -> (u32, bool) {
    let (lw, ls) = l;
    let (rw, rs) = r;
    if ls == rs {
        return (lw.max(rw), ls);
    }
    let (uw, sw) = if ls { (rw, lw) } else { (lw, rw) };
    if uw >= sw {
        (uw, false)
    } else {
        (sw, true)
    }
}

/// 把已知位模式按 C 的转换规则搬到公共宽度 `uw`，返回它的 `uw` 位模式。
///
/// 先取**数学值**（有符号按符号扩展、无符号按零扩展），再对 `2^uw` 取模 ——
/// 这一条同时覆盖「有符号 → 无符号」（`-1` 变成全 1）与「无符号 → 更宽有符号」
/// （`65505` 原样保留）两种方向。只按各自原始位宽比较会漏掉前者。
fn to_common_width(bits: Bits, own_signed: bool, uw: u32) -> Option<u128> {
    let v: i128 = if own_signed {
        bits.exact_value()?
    } else {
        bits.raw_value()? as i128
    };
    Some((v as u128) & mask_for(uw))
}

/// 把 `uw` 位模式按有符号解释（符号扩展）。
fn as_signed_at(raw: u128, uw: u32) -> i128 {
    if uw >= 128 {
        return raw as i128;
    }
    let mask = mask_for(uw);
    if raw & (1u128 << (uw - 1)) != 0 {
        (raw | !mask) as i128
    } else {
        raw as i128
    }
}

fn eval_bits(e: &Expr, env: &HashMap<String, Bits>, width: u32) -> Option<Bits> {
    match e {
        Expr::Int { v, ty, .. } => {
            let (w, _) = int_width(ty).unwrap_or((width, true));
            Some(Bits::exact(*v, w.min(width)))
        },
        Expr::Ident { name, .. } => env.get(name.name.as_str()).copied(),
        Expr::Cast { e, ty, .. } => {
            let inner = eval_bits(e, env, width)?;
            let (w, _) = int_width(ty).unwrap_or((width, true));
            // 源类型的符号性决定「怎么把值搬过去」：`(unsigned short)(signed char)-31`
            // 是 65505（按 2^16 取模），不是把位模式截断后仍读成 -31。
            let src_signed = int_width(&e.ty()).map(|(_, s)| s).unwrap_or(true);
            Some(cast_bits(inner, src_signed, w.min(width)))
        },
        Expr::Unary { op, e, .. } => {
            let inner = eval_bits(e, env, width)?;
            match op {
                UnOp::Neg => Some(negate(inner)),
                UnOp::Plus => Some(inner),
                UnOp::BitNot => Some(Bits {
                    ones: inner.zeros & inner.mask(),
                    zeros: inner.ones & inner.mask(),
                    width: inner.width,
                }),
                UnOp::Not => {
                    let t = truth_bits(inner);
                    t.map(|v| Bits::exact(if v { 0 } else { 1 }, width))
                },
            }
        },
        Expr::Binop { op, l, r, .. } => {
            let lb = eval_bits(l, env, width)?;
            let rb = eval_bits(r, env, width)?;
            let signed = int_width(&l.ty()).map(|(_, s)| s).unwrap_or(true);
            eval_binop_bits(*op, lb, rb, width, signed)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let c = eval_bool(cond, env)?;
            if c {
                eval_bits(then_, env, width)
            } else {
                eval_bits(else_, env, width)
            }
        },
        _ => None,
    }
}

fn eval_binop_bits(op: BinOp, l: Bits, r: Bits, width: u32, signed: bool) -> Option<Bits> {
    // 运算发生在**提升后**的宽度上：C 的整数提升把 `_Bool` / `char` / `short`
    // 抬到 int，两侧不同宽时取较宽的一侧。旧实现取三者最小值，于是
    // `_Bool b = 0; b += 0x200;` 里 `0 + 512` 被按 1 位算成 0（`!b` 折成恒真）。
    let w = l.width.max(r.width).max(32).min(width);
    let l = l.truncate(w);
    let r = r.truncate(w);
    let mask = mask_for(w);
    match op {
        BinOp::And => Some(Bits {
            ones: l.ones & r.ones & mask,
            zeros: (l.zeros | r.zeros) & mask,
            width: w,
        }),
        BinOp::Or => Some(Bits {
            ones: (l.ones | r.ones) & mask,
            zeros: l.zeros & r.zeros & mask,
            width: w,
        }),
        BinOp::Xor => {
            let lv = l.exact_value();
            let rv = r.exact_value();
            match (lv, rv) {
                (Some(a), Some(b)) => Some(Bits::exact(a ^ b, w)),
                (Some(c), None) => {
                    let c = (c as u128) & mask;
                    Some(Bits {
                        ones: (r.zeros & c) | (r.ones & !c) & mask,
                        zeros: (r.ones & c) | (r.zeros & !c) & mask,
                        width: w,
                    })
                },
                (None, Some(c)) => {
                    let c = (c as u128) & mask;
                    Some(Bits {
                        ones: (l.zeros & c) | (l.ones & !c) & mask,
                        zeros: (l.ones & c) | (l.zeros & !c) & mask,
                        width: w,
                    })
                },
                _ => None,
            }
        },
        BinOp::Shl => {
            let sh = r.exact_value()?;
            if sh < 0 || sh >= w as i128 {
                return None;
            }
            let sh = sh as u32;
            Some(Bits {
                ones: (l.ones << sh) & mask,
                zeros: ((l.zeros << sh) | mask_for(sh)) & mask,
                width: w,
            })
        },
        BinOp::Shr => {
            let sh = r.exact_value()?;
            if sh < 0 || sh >= w as i128 {
                return None;
            }
            let sh = sh as u32;
            let high = if sh == 0 { 0 } else { mask_for(w) & !mask_for(w - sh) };
            // 无符号类型是逻辑右移，高位补 0；有符号类型是算术右移，高位补
            // 符号位，符号位本身未知时这些位依旧不可知。
            let (ones, zeros) = if signed {
                match l.known_bit(w - 1) {
                    Some(true) => (((l.ones >> sh) & mask) | high, (l.zeros >> sh) & mask),
                    Some(false) => ((l.ones >> sh) & mask, ((l.zeros >> sh) & mask) | high),
                    None => ((l.ones >> sh) & mask, (l.zeros >> sh) & mask),
                }
            } else {
                ((l.ones >> sh) & mask, ((l.zeros >> sh) & mask) | high)
            };
            Some(Bits {
                ones,
                zeros,
                width: w,
            })
        },
        BinOp::Add => {
            if let Some(c) = r.exact_value() {
                Some(add_const(l, c))
            } else {
                l.exact_value().map(|c| add_const(r, c))
            }
        },
        BinOp::Sub => r.exact_value().map(|c| add_const(l, -c)),
        BinOp::Mul => {
            let (constant, base) = match (l.exact_value(), r.exact_value()) {
                (Some(a), Some(b)) => return Some(Bits::exact(a.wrapping_mul(b), w)),
                (Some(c), None) => (c, r),
                (None, Some(c)) => (c, l),
                _ => return None,
            };
            if constant == 0 {
                return Some(Bits::exact(0, w));
            }
            let trailing = constant.trailing_zeros().min(w);
            // 只对 2 的幂做可靠的位传播；其它常数保守地只保留低位的 0。
            if constant.count_ones() == 1 && trailing < w {
                return Some(Bits {
                    ones: (base.ones << trailing) & mask,
                    zeros: ((base.zeros << trailing) | mask_for(trailing)) & mask,
                    width: w,
                });
            }
            Some(Bits {
                ones: 0,
                zeros: mask_for(trailing) & mask,
                width: w,
            })
        },
        _ => None,
    }
}

fn truth_bits(b: Bits) -> Option<bool> {
    if let Some(v) = b.exact_value() {
        return Some(v != 0);
    }
    if b.ones & b.mask() != 0 {
        Some(true)
    } else if b.zeros & b.mask() == b.mask() {
        Some(false)
    } else {
        None
    }
}

fn eval_bool(e: &Expr, env: &HashMap<String, Bits>) -> Option<bool> {
    match e {
        Expr::Int { v, .. } => Some(*v != 0),
        Expr::Unary {
            op: UnOp::Not, e, ..
        } => eval_bool(e, env).map(|v| !v),
        Expr::Binop {
            op: BinOp::AndAnd,
            l,
            r,
            ..
        } => {
            let a = eval_bool(l, env)?;
            let b = eval_bool(r, env)?;
            Some(a && b)
        },
        Expr::Binop {
            op: BinOp::OrOr,
            l,
            r,
            ..
        } => {
            let a = eval_bool(l, env)?;
            let b = eval_bool(r, env)?;
            Some(a || b)
        },
        Expr::Binop { op, l, r, .. } if is_cmp(*op) => eval_cmp(*op, l, r, env),
        _ => {
            let width = expr_int_width(e).unwrap_or(32);
            let b = eval_bits(e, env, width)?;
            truth_bits(b)
        },
    }
}

fn is_cmp(op: BinOp) -> bool {
    matches!(op, BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::EqEq | BinOp::Ne)
}

fn eval_cmp(op: BinOp, l: &Expr, r: &Expr, env: &HashMap<String, Bits>) -> Option<bool> {
    // 比较发生在**整数提升之后**的公共类型上（C11 6.3.1.1 + 6.3.1.8）。这件事
    // 不能只看写下来的类型：`unsigned short` 与 `int` 比，前者提升成 int，整体是
    // 有符号比较（见 `usual_arith` 上记的 pr35163 实测）。
    //
    // 求值宽度必须是**公共宽度**而不是左操作数自己的宽度：`signed char` vs
    // `unsigned short` 若按 8 位求值，`(unsigned short)-31` 会被截成 8 位、
    // 又读回 -31，提升规则再怎么对也救不回来。
    let lp = promote_int(&l.ty()).unwrap_or_else(|| (expr_int_width(l).unwrap_or(32), true));
    let rp = promote_int(&r.ty()).unwrap_or_else(|| (expr_int_width(r).unwrap_or(32), true));
    let (uw, is_signed) = usual_arith(lp, rp);
    // 读**值**要用操作数自身类型的符号性（`unsigned short` 的 0xFFE1 是 65505），
    // 而 `lp.1`/`rp.1` 是提升之后的符号性（提升成 int 后恒为有符号）。两者混用会把
    // `(unsigned short)-31` 读成 -31 再符号扩展回 32 位。
    let l_orig_signed = int_width(&l.ty()).map(|(_, s)| s).unwrap_or(true);
    let r_orig_signed = int_width(&r.ty()).map(|(_, s)| s).unwrap_or(true);
    let width = uw;
    let lb = eval_bits(l, env, width)?;
    let rb = eval_bits(r, env, width)?;
    let lv = lb.exact_value();
    let rv = rb.exact_value();
    if lv.is_some() && rv.is_some() {
        // 两侧都已知：搬到公共宽度后按公共类型的符号性比。
        let a = to_common_width(lb, l_orig_signed, uw)?;
        let b = to_common_width(rb, r_orig_signed, uw)?;
        let ord = if is_signed {
            as_signed_at(a, uw).cmp(&as_signed_at(b, uw))
        } else {
            a.cmp(&b)
        };
        use std::cmp::Ordering::*;
        return Some(match op {
            BinOp::Lt => ord == Less,
            BinOp::Gt => ord == Greater,
            BinOp::Le => ord != Greater,
            BinOp::Ge => ord != Less,
            BinOp::EqEq => ord == Equal,
            BinOp::Ne => ord != Equal,
            _ => return None,
        });
    }
    // 与 0 比较时符号位就够（这是本 pass 最常用的形态）。`lb` 是**左侧操作数**的
    // 事实，它的宽度是该对象自身的宽度：`signed char` 的符号位是 bit 7，不是
    // 提升后 `int` 的 bit 31（`known_bit` 对越界位恒返回 false，用错位宽会把负数
    // 判成非负）。无符号操作数提升后仍非负，符号位恒 0。
    let sign = |bits: Bits, promoted: (u32, bool)| -> Option<bool> {
        if promoted.1 {
            bits.known_bit(bits.width - 1)
        } else {
            Some(false)
        }
    };
    match op {
        BinOp::Lt | BinOp::Ge if rv == Some(0) => {
            if !is_signed {
                // 无符号数永远 >= 0。
                return Some(op == BinOp::Ge);
            }
            let s = sign(lb, lp)?;
            Some(if op == BinOp::Lt { s } else { !s })
        },
        BinOp::Le | BinOp::Gt if rv == Some(0) => {
            if !is_signed {
                // 无符号数与 0 比较：x <= 0 ⇔ x == 0，x > 0 ⇔ x != 0。
                let nonzero = truth_bits(lb)?;
                return Some(if op == BinOp::Le { !nonzero } else { nonzero });
            }
            // 有符号：`x < 0` 由符号位决定，但 `x <= 0` / `x > 0` 还要求知道
            // `x != 0` —— 只有符号位为 0 时不能断言 x > 0（x 可能就是 0）。
            let s = sign(lb, lp)?;
            if s {
                return Some(op == BinOp::Le);
            }
            match truth_bits(lb) {
                Some(true) => Some(op == BinOp::Gt),
                Some(false) => Some(op == BinOp::Le),
                None => None,
            }
        },
        BinOp::EqEq | BinOp::Ne => {
            // 同样先搬到公共宽度：`(unsigned short)0xFFFF == -1` 在提升后是
            // `65535 == -1`（假），按各自的位模式比会误判相等。
            let (bits, own_signed, known, known_signed) = match (lv, rv) {
                (Some(_), _) => (rb, r_orig_signed, lb, l_orig_signed),
                (_, Some(_)) => (lb, l_orig_signed, rb, r_orig_signed),
                _ => return None,
            };
            let cm = to_common_width(known, known_signed, uw)?;
            let wide = bits.extend(uw, own_signed);
            let mask = wide.mask();
            if (wide.ones & !cm) & mask != 0 || (wide.zeros & cm) & mask != 0 {
                return Some(op == BinOp::Ne);
            }
            if wide.known() {
                let equal = wide.raw_value() == Some(cm);
                return Some(if op == BinOp::EqEq { equal } else { !equal });
            }
            None
        },
        _ => None,
    }
}

fn expr_int_width(e: &Expr) -> Option<u32> {
    int_width(&e.ty()).map(|(w, _)| w)
}

/// 变量被取地址后可能被任意指针写入：丢掉它（或整个环境）的事实。
fn kill_addressed(e: &Expr, env: &mut HashMap<String, Bits>) {
    match e {
        Expr::Ident { name, ty, .. } => match int_width(ty) {
            Some((width, _)) => {
                env.insert(name.name.to_string(), Bits::unknown(width));
            },
            None => {
                env.remove(name.name.as_str());
            },
        },
        _ => env.clear(),
    }
}

/// 表达式里是否含函数调用。
///
/// 调用可以写穿任何**逃逸**出去的对象（取过地址的局部、指针形参指向的对象、
/// 静态存储），而本 pass 不做别名/逃逸分析：`void bar() { jj = -20; } bar();`
/// 里 `jj` 的地址在稍后的 `check(&jj)` 才真正交出，但嵌套函数 `bar` 已经通过
/// 静态链写了它。旧实现把 `Call` 落到 `invalidate_assigned` 的 `_ => {}`，
/// 于是拿 `jj = 0` 把 `if (jj != -20)` 折成恒真（execute/nest-align-1.c）。
/// 判定不了就整表作废。
fn has_call(e: &Expr) -> bool {
    match e {
        Expr::Call { .. } | Expr::StmtExpr { .. } => true,
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            has_call(l) || has_call(r)
        },
        Expr::Unary { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Cast { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::Member { expr: e, .. }
        | Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::VaArg { ap: e, .. } => has_call(e),
        Expr::Index { arr, idx, .. } => has_call(arr) || has_call(idx),
        Expr::Cond {
            cond, then_, else_, ..
        } => has_call(cond) || has_call(then_) || has_call(else_),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => has_call(x),
                InitItem::Designated { value, .. } => has_call(value),
            })
        },
        _ => false,
    }
}

/// 表达式里是否含语句表达式（`({ … })`）——里面有看不见的写。
///
/// 语句表达式的块不进本 pass 的分析，一旦放过就会拿旧事实折叠后面的条件
/// （`int x = 0; int f = 3 + ({ lb3: { x = 4; }; x; }); if (x != 4) …`）。
/// 内联 asm 的输出由 `invalidate_assigned` 的 `AsmExpr` 分支单独处理。
fn has_opaque_write(e: &Expr) -> bool {
    match e {
        Expr::StmtExpr { .. } => true,
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                inputs, outputs, ..
            } = &**data;
            inputs.iter().chain(outputs.iter()).any(has_opaque_write)
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
            has_opaque_write(l) || has_opaque_write(r)
        },
        Expr::Unary { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Cast { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::Member { expr: e, .. } => has_opaque_write(e),
        Expr::Index { arr, idx, .. } => has_opaque_write(arr) || has_opaque_write(idx),
        Expr::Call { callee, args, .. } => {
            has_opaque_write(callee) || args.iter().any(has_opaque_write)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => has_opaque_write(cond) || has_opaque_write(then_) || has_opaque_write(else_),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|it| match it {
                InitItem::Expr(x) => has_opaque_write(x),
                InitItem::Designated { value, .. } => has_opaque_write(value),
            })
        },
        _ => false,
    }
}

fn invalidate_assigned(e: &Expr, env: &mut HashMap<String, Bits>) {
    if has_opaque_write(e) || has_call(e) {
        env.clear();
        return;
    }
    match e {
        Expr::Assign { l, .. } => {
            if let Expr::Ident { name, .. } = l.as_ref() {
                if let Some(b) = env.get(name.name.as_str()).copied() {
                    env.insert(name.name.to_string(), Bits::unknown(b.width));
                } else {
                    env.remove(name.name.as_str());
                }
            }
            // 取地址或写穿指针：保守地清空，不做别名推断。
            if matches!(l.as_ref(), Expr::Deref { .. } | Expr::Index { .. } | Expr::Member { .. }) {
                env.clear();
            }
        },
        Expr::Unary {
            op: UnOp::Plus, e, ..
        } => invalidate_assigned(e, env),
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload { outputs, .. } = &**data;
            // 内联 asm 的输出是「不可见」的写：`"=r"(x)` 直接改 x 的寄存器/槽，
            // `"+m"(*p)` 写穿内存。旧实现落到 `_ => {}`，于是 `int r = 0;
            // __asm__("movl $11, %0" : "=r"(r)); int a = r;` 里 `a` 被折成 0，
            // `a == 11` 折成恒假（fixtures/opt/ssa_asm_output_slot_alignment.c）。
            for out in outputs {
                match out {
                    Expr::Ident { name, .. } => {
                        if let Some(b) = env.get(name.name.as_str()).copied() {
                            env.insert(name.name.to_string(), Bits::unknown(b.width));
                        }
                    },
                    // 内存输出可能写到任意局部：不做别名推断，整张表作废。
                    _ => {
                        env.clear();
                        return;
                    },
                }
            }
        },
        Expr::AddrOf { e, .. } => kill_addressed(e, env),
        Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => {
            if let Expr::Ident { name, .. } = e.as_ref() {
                if let Some(b) = env.get(name.name.as_str()).copied() {
                    env.insert(name.name.to_string(), Bits::unknown(b.width));
                }
            } else {
                env.clear();
            }
        },
        _ => {},
    }
}

fn update_assignment(op: BinOp, l: &Expr, r: &Expr, env: &mut HashMap<String, Bits>) -> bool {
    let Expr::Ident { name, ty, .. } = l else {
        return false;
    };
    let Some((width, _)) = int_width(ty) else {
        return false;
    };
    if !env.contains_key(name.name.as_str()) {
        return false;
    }
    // 普通 `a = e` 在 AST 里也用 Assign{op: Add} 表示；只有右端是
    // `a op e` 的形态才是复合赋值，二者对位传播是等价的。
    let rhs = match (op, r) {
        (
            BinOp::Add,
            Expr::Binop {
                op: BinOp::Add,
                l: inner_l,
                ..
            },
        ) if matches!(inner_l.as_ref(), Expr::Ident { name: n, .. } if n.name == name.name) => r,
        (BinOp::Add, _) => r,
        _ => r,
    };
    // `_Bool` 的左值宽度只有 1 位：按 1 位求值会把 `512` 之类的常量截成 0，
    // 归一化前先按提升后的宽度（int）求值。
    let eval_width = if matches!(ty, Type::Bool) { 64 } else { width };
    let value = eval_bits(rhs, env, eval_width);
    // 右端的位宽可能比左值窄（`long w1 = (unsigned short)-1`）或更宽
    // （`unsigned short us; us = 70000`）：事实一律对齐到左值宽度，否则后面
    // 的比较会拿 16 位的位模式去和 64 位的常量比。
    //
    // 扩展用**右端**的符号性：`(unsigned short)-1` 的值是 65535，存进 `long`
    // 依旧是 65535（零扩展）；`(short)-1` 才是 -1（符号扩展）。用左值的符号性
    // 会把 0xFFFF 补成 -1，正是本 pass 曾经把 `w1 != 65535` 折成恒真的原因。
    let src_signed = int_width(&rhs.ty()).map(|(_, s)| s).unwrap_or(true);
    let fact = if matches!(ty, Type::Bool) {
        bool_fact(value)
    } else {
        value
            .map(|b| b.extend(width, src_signed))
            .unwrap_or_else(|| Bits::unknown(width))
    };
    env.insert(name.name.to_string(), fact);
    true
}

fn stmt_assigns(stmt: &Stmt, name: &str) -> bool {
    match stmt {
        Stmt::Expr { e, .. } => expr_assigns(e, name),
        Stmt::If {
            then_, else_, cond, ..
        } => {
            expr_assigns(cond, name)
                || stmt_assigns(then_, name)
                || else_.as_deref().is_some_and(|s| stmt_assigns(s, name))
        },
        Stmt::While { cond, body, .. } => expr_assigns(cond, name) || stmt_assigns(body, name),
        Stmt::Do { body, cond, .. } => stmt_assigns(body, name) || expr_assigns(cond, name),
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            init.as_deref().is_some_and(|s| stmt_assigns(s, name))
                || cond.as_ref().is_some_and(|e| expr_assigns(e, name))
                || step.as_ref().is_some_and(|e| expr_assigns(e, name))
                || stmt_assigns(body, name)
        },
        Stmt::Block { b, .. } => block_assigns(b, name),
        Stmt::Switch { expr, cases, .. } => {
            expr_assigns(expr, name)
                || cases
                    .iter()
                    .any(|c| c.body.items.iter().any(|it| item_assigns(it, name)))
        },
        _ => false,
    }
}

fn item_assigns(item: &BlockItem, name: &str) -> bool {
    match item {
        BlockItem::Stmt(s) => stmt_assigns(s, name),
        BlockItem::Decl(Decl::Var(v)) => v.name.name == name,
        _ => false,
    }
}

fn block_assigns(b: &Block, name: &str) -> bool {
    b.items.iter().any(|it| item_assigns(it, name))
}

fn expr_assigns(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Assign { l, r, .. } => {
            matches!(l.as_ref(), Expr::Ident { name: n, .. } if n.name == name)
                || expr_assigns(l, name)
                || expr_assigns(r, name)
        },
        Expr::Binop { l, r, .. } => expr_assigns(l, name) || expr_assigns(r, name),
        Expr::Unary { e, .. } | Expr::Cast { e, .. } => expr_assigns(e, name),
        Expr::Cond {
            cond, then_, else_, ..
        } => expr_assigns(cond, name) || expr_assigns(then_, name) || expr_assigns(else_, name),
        Expr::Call { callee, args, .. } => {
            expr_assigns(callee, name) || args.iter().any(|a| expr_assigns(a, name))
        },
        Expr::Index { arr, idx, .. } => expr_assigns(arr, name) || expr_assigns(idx, name),
        Expr::Member { expr, .. } => expr_assigns(expr, name),
        Expr::AddrOf { e, .. } | Expr::Deref { e, .. } => expr_assigns(e, name),
        Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => expr_assigns(e, name),
        Expr::Comma { l, r, .. } => expr_assigns(l, name) || expr_assigns(r, name),
        _ => false,
    }
}

/// 本块**直接**声明的变量名（嵌套块自己负责自己的名字）。
fn declared_names(b: &Block, out: &mut Vec<String>) {
    for item in &b.items {
        if let BlockItem::Decl(Decl::Var(v)) = item {
            out.push(v.name.name.to_string());
        }
    }
}

fn fold_block(b: &mut Block, env: &mut HashMap<String, Bits>) -> bool {
    let mut changed = false;
    for item in &mut b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some((width, _)) = int_width(&v.ty) {
                    let is_bool = matches!(v.ty, Type::Bool);
                    // `_Bool` 只有 1 位：按 1 位求值会把 `512` 截成 0。
                    let eval_width = if is_bool { 64 } else { width };
                    let raw = v.init.as_ref().and_then(|e| eval_bits(e, env, eval_width));
                    let fact = if is_bool {
                        bool_fact(raw)
                    } else {
                        match (raw, v.init.as_ref()) {
                            (Some(b), Some(e)) => {
                                let src_signed = int_width(&e.ty()).map(|(_, s)| s).unwrap_or(true);
                                b.extend(width, src_signed)
                            },
                            _ => Bits::unknown(width),
                        }
                    };
                    env.insert(v.name.name.to_string(), fact);
                }
                if let Some(init) = v.init.as_mut() {
                    // 声明初始化器里也可能把局部变量的地址交给别处：`int n = f(&t);`
                    // 的 `&t` 必须让 `t` 的事实立即失效，否则 `int t = 0; …;
                    // if (t == 186) break;` 会把 `t` 当成常量 0、把 break 折掉
                    // （SQLite `alterRtrimConstraint` 在 -O1+ 因此死循环）。
                    // `invalidate_assigned` 只看 Assign/AddrOf/asm 这几类顶层形状，
                    // 看不到 Cast(Call(..., &t))；`fold_expr_in_stmt` 才会递归到
                    // Call/Cast/Binop/Cond 里的 AddrOf 并调 `kill_addressed`。
                    changed |= fold_expr_in_stmt(init, env);
                    invalidate_assigned(init, env);
                }
            },
            BlockItem::Stmt(s) => {
                changed |= fold_stmt(s, env);
            },
            _ => {},
        }
    }
    changed
}

fn fold_stmt(s: &mut Stmt, env: &mut HashMap<String, Bits>) -> bool {
    match s {
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let mut changed = false;
            if let Some(v) = eval_bool(cond, env) {
                let ty = cond.ty();
                *cond = Expr::Int {
                    v: if v { 1 } else { 0 },
                    span: Span::point("", 0, 0),
                    ty,
                };
                changed = true;
                // 常量分支只走确定的一边；另一边不可能执行，不必再分析。
                // 被选中的分支一定会执行，它内部对变量的写必须带回外层环境：
                // 旧实现只在 `child` 里分析完就丢掉，于是
                // `if (rc==0) { if (pGroup==0) rc = NOMEM; }` 后面的
                // `if (rc==0)` 仍拿入口处的 rc=0 去折，SQLite multiplex
                // 因此在 malloc 失败后继续用 NULL pGroup 做 memset。
                let branch = if v { Some(then_) } else { else_.as_mut() };
                if let Some(branch) = branch {
                    let mut child = env.clone();
                    changed |= fold_stmt(branch, &mut child);
                    *env = child;
                }
                return changed;
            }
            // 条件不可判定时，两个分支都可能改值；分析完就丢掉全部事实。
            changed |= fold_expr_in_stmt(cond, env);
            let mut then_env = env.clone();
            changed |= fold_stmt(then_, &mut then_env);
            if let Some(e) = else_ {
                let mut else_env = env.clone();
                changed |= fold_stmt(e, &mut else_env);
            }
            env.clear();
            changed
        },
        Stmt::Block { b, .. } => {
            // 块内对外层变量的写必须带出去（`{ total += 7; } { total += 11; }`），
            // 而块内**声明**的名字不得带出（兄弟块同名声明各归各的）。旧实现整个
            // 子环境丢弃，外层变量于是停在入块前的值上。
            let mut declared = Vec::new();
            declared_names(b, &mut declared);
            let mut child = env.clone();
            let changed = fold_block(b, &mut child);
            let mut merged = HashMap::with_capacity(env.len().max(child.len()));
            for (k, v) in env.iter() {
                if declared.iter().any(|d| d == k) {
                    // 块内声明遮蔽了它：出块后仍是外层的事实。
                    merged.insert(k.clone(), *v);
                } else if let Some(cv) = child.get(k) {
                    merged.insert(k.clone(), *cv);
                }
                // 子环境里被丢弃/作废的键：出块后不再保留事实。
            }
            *env = merged;
            changed
        },
        Stmt::Do { body, cond, .. } => {
            // 体内可能执行任意多轮（`do { if (i == 2) break; i++; } while (i < n);`
            // 第二轮 i 就不是入口值了），所以体内从**空环境**开始分析；出循环后
            // 外部事实同样作废。
            let mut child = HashMap::new();
            let changed = fold_stmt(body, &mut child) | fold_expr_in_stmt(cond, &mut child);
            env.clear();
            changed
        },
        Stmt::Expr { e, .. } => {
            // 顶层赋值由这里更新一次事实；`fold_expr_in_stmt` 的 Assign 分支服务的是
            // 嵌在更大表达式里的赋值（实参、条件、逗号右侧）。两者都跑会把复合赋值
            // 应用两次：`total += v;` 被 parser 展开成 `total = total + v`，第一次
            // 得 0+7，第二次拿新事实再算 7+7（sibling_blocks 的 total 因此变成 36，
            // `total == 18` 折成假）。
            let changed = match e {
                Expr::Assign { op, l, r, .. } => {
                    let changed = fold_expr_in_stmt(l, env) | fold_expr_in_stmt(r, env);
                    if let Expr::Ident { name, .. } = l.as_ref() {
                        let exists = env.contains_key(name.name.as_str());
                        if exists {
                            update_assignment(*op, l, r, env);
                        }
                    } else if matches!(
                        l.as_ref(),
                        Expr::Deref { .. } | Expr::Index { .. } | Expr::Member { .. }
                    ) {
                        env.clear();
                    }
                    // 右端的 `&t` / asm 输出 / 调用仍要让相应事实失效。
                    invalidate_assigned(r, env);
                    changed
                },
                _ => {
                    let changed = fold_nested_ifs(e, env);
                    invalidate_assigned(e, env);
                    changed
                },
            };
            changed
        },
        Stmt::Return { val, .. } => {
            if let Some(e) = val {
                fold_nested_ifs(e, env);
            }
            false
        },
        Stmt::While { .. } | Stmt::For { .. } | Stmt::Switch { .. } | Stmt::Goto { .. } => {
            // 循环/跳转的汇合点没有做数据流；直接丢弃事实，只递归折叠其中
            // 能独立判定的条件。
            let changed = fold_nested_control(s, env);
            env.clear();
            changed
        },
        Stmt::Label { stmt, .. } => {
            // label 是跳转汇合点：可以从任意 goto 进来，入口处的事实不再成立
            //（`yynewstate: if (yystate != 0) return 1; … goto yynewstate;` 的第二轮）。
            // 回边交叉处的精细分析交给 const_store_forward。
            env.clear();
            fold_stmt(stmt, env)
        },
        _ => false,
    }
}

fn fold_nested_control(s: &mut Stmt, env: &HashMap<String, Bits>) -> bool {
    let mut local = env.clone();
    match s {
        Stmt::While { cond, body, .. } => {
            let mut changed = fold_expr_in_stmt(cond, &mut local);
            // 循环体可能执行任意轮：进入体内时循环外的一切事实都已失效
            // （`for (; d; ++n) if (n >= 2) …` 里的 n 每轮都在变）。
            let mut body_env = HashMap::new();
            changed |= fold_stmt(body, &mut body_env);
            changed
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            let mut changed = false;
            if let Some(s) = init.as_deref_mut() {
                changed |= fold_stmt(s, &mut local);
            }
            if let Some(e) = cond.as_mut() {
                changed |= fold_expr_in_stmt(e, &mut local);
            }
            let mut body_env = HashMap::new();
            changed |= fold_stmt(body, &mut body_env);
            if let Some(e) = step.as_mut() {
                changed |= fold_expr_in_stmt(e, &mut body_env);
            }
            changed
        },
        Stmt::Do { body, cond, .. } => {
            let mut body_env = HashMap::new();
            let mut changed = fold_stmt(body, &mut body_env);
            changed |= fold_expr_in_stmt(cond, &mut body_env);
            changed
        },
        Stmt::Switch { expr, cases, .. } => {
            let mut changed = fold_expr_in_stmt(expr, &mut local);
            for c in cases {
                // 每个 case 都可能在跳转表里被直接选中：用入口处的同一份事实，
                // 且不要把一个 case 里学到的事实喂给下一个。
                let mut case_env = local.clone();
                for it in &mut c.body.items {
                    if let BlockItem::Stmt(st) = it {
                        changed |= fold_stmt(st, &mut case_env);
                    }
                }
            }
            changed
        },
        _ => false,
    }
}

fn fold_expr_in_stmt(e: &mut Expr, env: &mut HashMap<String, Bits>) -> bool {
    match e {
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            let mut changed = fold_expr_in_stmt(cond, env);
            if let Some(v) = eval_bool(cond, env) {
                let ty = cond.ty();
                **cond = Expr::Int {
                    v: if v { 1 } else { 0 },
                    span: Span::point("", 0, 0),
                    ty,
                };
                changed = true;
            }
            // 两条分支互斥：分支内写下的值不能当作后续语句的前提，各自在副本里
            // 传下去即可（旧实现把同一个 env 交给两边，then 里 `d=1` 会漏到 else）。
            let mut tenv = env.clone();
            changed |= fold_expr_in_stmt(then_, &mut tenv);
            let mut eenv = env.clone();
            changed |= fold_expr_in_stmt(else_, &mut eenv);
            changed
        },
        // `&&` / `||` 的右操作数可能根本不求值，同样只能写进副本。
        Expr::Binop {
            op: BinOp::AndAnd | BinOp::OrOr,
            l,
            r,
            ..
        } => {
            let mut changed = fold_expr_in_stmt(l, env);
            let mut renv = env.clone();
            changed |= fold_expr_in_stmt(r, &mut renv);
            changed
        },
        Expr::Binop { l, r, .. } => fold_expr_in_stmt(l, env) | fold_expr_in_stmt(r, env),
        Expr::Unary { e, .. } | Expr::Cast { e, .. } => fold_expr_in_stmt(e, env),
        Expr::Assign { op, l, r, .. } => {
            let mut changed = fold_expr_in_stmt(l, env);
            changed |= fold_expr_in_stmt(r, env);
            // 赋值出现在**表达式内部**时（实参、条件、逗号右侧……）同样要更新事实。
            // 旧实现只在「整条语句就是一个赋值」时更新，于是 `f (d = c && e, 1);`
            // 这类写法之后 `d` 仍保留初始化时的值；实测 execute/20000511-1.c 的
            // `f (d?c||e:0, 0)` 按过期的 d=7 折成 1，-O1 起 abort()。
            match l.as_ref() {
                Expr::Ident { name, .. } if env.contains_key(name.name.as_str()) => {
                    update_assignment(*op, l, r, env);
                },
                Expr::Deref { .. } | Expr::Index { .. } | Expr::Member { .. } => env.clear(),
                _ => {},
            }
            changed
        },
        Expr::Call { callee, args, .. } => {
            let mut changed = fold_expr_in_stmt(callee, env);
            for a in args {
                changed |= fold_expr_in_stmt(a, env);
            }
            // 实参里的折叠用调用**之前**的事实是对的；调用一执行，逃逸对象的
            // 事实就全部作废（见 `has_call` 的说明）。
            env.clear();
            changed
        },
        Expr::Index { arr, idx, .. } => fold_expr_in_stmt(arr, env) | fold_expr_in_stmt(idx, env),
        Expr::Member { expr, .. } => fold_expr_in_stmt(expr, env),
        Expr::AddrOf { e, .. } => {
            // `f (&x)` / `p = &x`：x 之后可能被写穿，事实立即失效。
            kill_addressed(e, env);
            false
        },
        Expr::Deref { e, .. } => fold_expr_in_stmt(e, env),
        Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. } => {
            let changed = fold_expr_in_stmt(e, env);
            // 自增/自减写在**表达式内部**时同样改了对象的值。旧实现只递归看被
            // 操作数，不改事实，于是 `((-1ULL / one) < a++, one); if (a != 1)`
            // 里 a 仍按 0 处理、`a != 1` 折成恒真（execute/pr94809.c）。
            match e.as_ref() {
                Expr::Ident { name, .. } => {
                    if let Some(b) = env.get(name.name.as_str()).copied() {
                        env.insert(name.name.to_string(), Bits::unknown(b.width));
                    }
                },
                _ => env.clear(),
            }
            changed
        },
        Expr::Comma { l, r, .. } => fold_expr_in_stmt(l, env) | fold_expr_in_stmt(r, env),
        _ => false,
    }
}

fn fold_nested_ifs(e: &mut Expr, env: &mut HashMap<String, Bits>) -> bool {
    fold_expr_in_stmt(e, env)
}

pub fn run(module: &mut crate::ir::Module) -> bool {
    let prog = module.source_mut();
    let mut changed = false;
    for decl in &mut prog.decls {
        let Decl::Func(f) = decl else {
            continue;
        };
        let Some(body) = f.body.as_mut() else {
            continue;
        };
        let mut env = HashMap::new();
        for p in &f.params {
            if let Some(name) = &p.name {
                if let Some((width, _)) = int_width(&p.ty) {
                    env.insert(name.name.to_string(), Bits::unknown(width));
                }
            }
        }
        changed |= fold_block(body, &mut env);
    }
    changed
}
