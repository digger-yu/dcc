// src/ssa/known_bits.rs - SSA 级已知位分析（KnownBits）
//
// 目的: 在 SSA 值上跟踪「哪些位必为 0 / 哪些位必为 1」，为分支条件、比较、
// 位掩码与三元表达式提供比区间 (VRP) 更细的判据。典型收益形状：
//   * `y = x << 3` 之后 `y & 7` / `y < 0` / `y == 7` 可证；
//   * `y = x & 0xff` 之后 `y & 0x100` / `(y >> 8) != 0` 可证；
//   * `(x | 1) & 1` 恒为 1；`y & 0x1ff == y`（y 高位已知 0）可消掉掩码；
//   * 比较折叠成 0/1 后交给既有 SCCP / jump_threading 收尾。
//
// 分析是 SSA 上的稀疏前向数据流：每个 SSA 名在格 {Uninit, KnownBits, NonInt}
// 上求不动点（phi 用已知位交集 = 所有入边的可证事实）。Uninit 只在迭代期间
// 表示「定义尚未算出」，phi 汇合时忽略它（与 SCCP 的 Undef 同一乐观口径），
// 因此循环不变量也能收敛；迭代结束后仍为 Uninit 的值按完全未知处理。
//
// 所有运算按 C 语义的整数提升/通常算术转换到**操作数公共类型**再算，最后按
// 目标类型转换。SSA IR 的 `dest.ty` 常是赋值目标类型（可能比表达式窄），
// 不能直接拿它当运算宽度。类型信息优先读 `Function::bin_operand_tys`（构建
// 器按指令槽位记下的原始操作数类型），缺失时仅接受能装入 dest 类型的常量。
//
// 改写是保守的：只对纯整数指令做「结果可证精确为常量」的替换（写成 Cast 常量，
// 不改元数据/不删具名赋值），以及少量有明确恒等条件下的掩码消除、常量条件
// 三元化简与分支条件折叠。所有改写重复运行幂等。

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use std::collections::VecDeque;

use crate::ast::{BinOp, Type, UnOp};
use crate::ssa::{Function, InstKind, Operand, Phi, SsaVar, Terminator};

use super::passes::{is_unsigned_ty, mask_to_type, type_bits};

/// 我们跟踪的整数位宽上限（与 VRP 的 64 位口径一致）。
const MAX_WIDTH: u32 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct KnownBits {
    /// 已知为 1 的位；恒有 `ones & zeros == 0`，且高位（>= width）为 0。
    ones: u64,
    /// 已知为 0 的位。
    zeros: u64,
    width: u32,
}

fn mask_for(width: u32) -> u64 {
    if width >= 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    }
}

/// 整数类型的 `(位宽, 是否有符号)`；`Bool` 在 SSA 类型层按 8 位存储（与
/// `passes::type_bits` / `mask_to_type` 同口径），但已知位里只允许 0/1。
fn int_info(ty: &Type) -> Option<(u32, bool)> {
    let width = type_bits(ty)? as u32;
    if width == 0 || width > MAX_WIDTH {
        return None;
    }
    Some((width, !is_unsigned_ty(ty)))
}

fn promote_int(ty: &Type) -> Option<(u32, bool)> {
    let (width, signed) = int_info(ty)?;
    Some(if width < 32 { (32, true) } else { (width, signed) })
}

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

impl KnownBits {
    fn unknown(width: u32) -> Self {
        let width = width.clamp(1, MAX_WIDTH);
        Self {
            ones: 0,
            zeros: 0,
            width,
        }
    }

    fn from_raw(raw: u64, width: u32) -> Self {
        let width = width.clamp(1, MAX_WIDTH);
        let mask = mask_for(width);
        let ones = raw & mask;
        Self {
            ones,
            zeros: !ones & mask,
            width,
        }
    }

    fn exact(value: i128, width: u32) -> Self {
        Self::from_raw(value as u64, width)
    }

    fn mask(self) -> u64 {
        mask_for(self.width)
    }

    fn exact_raw(self) -> Option<u64> {
        let mask = self.mask();
        if (self.ones | self.zeros) & mask == mask {
            Some(self.ones & mask)
        } else {
            None
        }
    }

    fn exact_value(self, signed: bool) -> Option<i128> {
        let raw = self.exact_raw()?;
        Some(raw_to_i128(raw, self.width, signed))
    }

    fn truth(self) -> Option<bool> {
        let mask = self.mask();
        if self.ones & mask != 0 {
            Some(true)
        } else if self.zeros & mask == mask {
            Some(false)
        } else {
            None
        }
    }

    fn known_bit(self, bit: u32) -> Option<bool> {
        if bit >= self.width {
            return None;
        }
        let m = 1u64 << bit;
        if self.ones & m != 0 {
            Some(true)
        } else if self.zeros & m != 0 {
            Some(false)
        } else {
            None
        }
    }

    fn truncate(self, width: u32) -> Self {
        let width = width.clamp(1, MAX_WIDTH);
        let mask = mask_for(width);
        Self {
            ones: self.ones & mask,
            zeros: self.zeros & mask,
            width,
        }
    }

    /// 把已知位的事实扩到更宽的位宽：源有符号按已知符号位填充，源无符号补 0。
    fn extend(self, width: u32, signed: bool) -> Self {
        let width = width.clamp(1, MAX_WIDTH);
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
        Self { ones, zeros, width }
    }

    fn trailing_zeros(self) -> u32 {
        for bit in 0..self.width {
            match self.known_bit(bit) {
                Some(false) => {},
                _ => return bit,
            }
        }
        self.width
    }
}

fn raw_to_i128(raw: u64, width: u32, signed: bool) -> i128 {
    let value = (raw & mask_for(width)) as i128;
    if signed && width <= 64 && raw & (1u64 << (width - 1)) != 0 {
        value - (1i128 << width)
    } else {
        value
    }
}

/// 按 C 转换规则把源类型的位事实变成目标类型：窄化截断；拓宽时有符号按
/// 源符号位扩展、无符号补 0；`_Bool` 是 `(v != 0)` 归一化（结果 0/1）。
fn convert_bits(bits: KnownBits, src_signed: bool, dest_ty: &Type) -> Option<KnownBits> {
    if matches!(dest_ty, Type::Bool) {
        let width = int_info(dest_ty)?.0;
        let high = mask_for(width) & !1u64;
        return Some(match bits.truth() {
            Some(true) => KnownBits::exact(1, width),
            Some(false) => KnownBits::exact(0, width),
            None => KnownBits {
                ones: 0,
                zeros: high,
                width,
            },
        });
    }
    let (dest_width, _dest_signed) = int_info(dest_ty)?;
    if dest_width <= bits.width {
        Some(bits.truncate(dest_width))
    } else {
        Some(bits.extend(dest_width, src_signed))
    }
}

/// 运算前把操作数事实扩到公共宽度；用操作数**自己的**符号性做整数提升/转换。
fn widen_operand(bits: KnownBits, own_ty: &Type, target_width: u32) -> Option<KnownBits> {
    let (_, signed) = int_info(own_ty)?;
    if target_width <= bits.width {
        Some(bits.truncate(target_width))
    } else {
        Some(bits.extend(target_width, signed))
    }
}

fn join_bits(a: KnownBits, b: KnownBits) -> KnownBits {
    debug_assert_eq!(a.width, b.width);
    KnownBits {
        ones: a.ones & b.ones,
        zeros: a.zeros & b.zeros,
        width: a.width,
    }
}

fn bitnot_bits(b: KnownBits) -> KnownBits {
    let mask = b.mask();
    KnownBits {
        ones: b.zeros & mask,
        zeros: b.ones & mask,
        width: b.width,
    }
}

/// 近似取负：低位的连续 0 仍是 0；最低已知 1 位在取负后仍为 1。
fn negate_bits(b: KnownBits) -> KnownBits {
    let mut zeros = 0u64;
    let mut ones = 0u64;
    for bit in 0..b.width {
        match b.known_bit(bit) {
            Some(false) => zeros |= 1u64 << bit,
            Some(true) => {
                ones |= 1u64 << bit;
                break;
            },
            None => break,
        }
    }
    KnownBits {
        ones,
        zeros,
        width: b.width,
    }
}

fn add_bits(l: KnownBits, r: KnownBits, width: u32) -> KnownBits {
    let mut ones = 0u64;
    let mut zeros = 0u64;
    let mut carry = Some(false);
    for bit in 0..width {
        let a = l.known_bit(bit);
        let b = r.known_bit(bit);
        match (a, b, carry) {
            (Some(a), Some(b), Some(c)) => {
                let total = a as u8 + b as u8 + c as u8;
                if total & 1 != 0 {
                    ones |= 1u64 << bit;
                } else {
                    zeros |= 1u64 << bit;
                }
                carry = Some(total >= 2);
            },
            _ => break,
        }
    }
    let mask = mask_for(width);
    KnownBits {
        ones: ones & mask,
        zeros: zeros & mask,
        width,
    }
}

fn shl_bits(l: KnownBits, shift: u32, width: u32) -> KnownBits {
    if shift >= width {
        return KnownBits::unknown(width);
    }
    let mask = mask_for(width);
    let low = mask_for(shift);
    KnownBits {
        ones: (l.ones << shift) & mask,
        zeros: ((l.zeros << shift) | low) & mask,
        width,
    }
}

fn shr_bits(l: KnownBits, shift: u32, width: u32, signed: bool) -> KnownBits {
    if shift >= width {
        return KnownBits::unknown(width);
    }
    let mask = mask_for(width);
    let high = if shift == 0 { 0 } else { mask & !mask_for(width - shift) };
    let (ones, zeros) = if signed {
        match l.known_bit(width - 1) {
            Some(true) => (((l.ones >> shift) | high) & mask, (l.zeros >> shift) & mask),
            Some(false) => ((l.ones >> shift) & mask, ((l.zeros >> shift) | high) & mask),
            None => ((l.ones >> shift) & mask, (l.zeros >> shift) & mask),
        }
    } else {
        ((l.ones >> shift) & mask, ((l.zeros >> shift) | high) & mask)
    };
    KnownBits { ones, zeros, width }
}

fn mul_bits(l: KnownBits, r: KnownBits, width: u32) -> KnownBits {
    let (constant, base) = match (l.exact_raw(), r.exact_raw()) {
        (Some(a), Some(b)) => {
            return KnownBits::from_raw(a.wrapping_mul(b), width);
        },
        (Some(c), None) => (c, r),
        (None, Some(c)) => (c, l),
        (None, None) => {
            let t = l
                .trailing_zeros()
                .saturating_add(r.trailing_zeros())
                .min(width);
            return KnownBits {
                ones: 0,
                zeros: mask_for(t),
                width,
            };
        },
    };
    if constant == 0 {
        return KnownBits::from_raw(0, width);
    }
    let t = constant.trailing_zeros().min(width);
    if t >= width {
        return KnownBits::from_raw(0, width);
    }
    if constant.count_ones() == 1 {
        return shl_bits(base, t, width);
    }
    KnownBits {
        ones: 0,
        zeros: mask_for(t),
        width,
    }
}

fn eval_bin_bits(
    op: BinOp,
    l: KnownBits,
    r: KnownBits,
    width: u32,
    signed: bool,
) -> Option<KnownBits> {
    let mask = mask_for(width);
    let result = match op {
        BinOp::And => KnownBits {
            ones: l.ones & r.ones & mask,
            zeros: (l.zeros | r.zeros) & mask,
            width,
        },
        BinOp::Or => KnownBits {
            ones: (l.ones | r.ones) & mask,
            zeros: l.zeros & r.zeros & mask,
            width,
        },
        BinOp::Xor => KnownBits {
            ones: ((l.ones & r.zeros) | (l.zeros & r.ones)) & mask,
            zeros: ((l.ones & r.ones) | (l.zeros & r.zeros)) & mask,
            width,
        },
        BinOp::Add => add_bits(l, r, width),
        BinOp::Sub => add_bits(l, negate_bits(r), width),
        BinOp::Mul => mul_bits(l, r, width),
        BinOp::Shl => {
            let shift = r.exact_value(false)?;
            if shift < 0 || shift >= width as i128 {
                return None;
            }
            shl_bits(l, shift as u32, width)
        },
        BinOp::Shr => {
            let shift = r.exact_value(false)?;
            if shift < 0 || shift >= width as i128 {
                return None;
            }
            shr_bits(l, shift as u32, width, signed)
        },
        BinOp::Div | BinOp::Mod => {
            let rv = r.exact_value(signed)?;
            if rv <= 0 {
                return None;
            }
            if signed && l.known_bit(width - 1) != Some(false) {
                // Signed division truncates toward zero and negative dividends
                // need sign correction; only model provably nonnegative inputs.
                return None;
            }
            let d = rv as u64;
            if d == 0 {
                return None;
            }
            let mask = mask_for(width);
            if op == BinOp::Div {
                if d.is_power_of_two() {
                    shr_bits(l, d.trailing_zeros(), width, false)
                } else {
                    let qmax = mask / d;
                    let bits = if qmax == 0 { 0 } else { 64 - qmax.leading_zeros() };
                    let low = if bits == 0 { 0 } else { mask_for(bits) };
                    KnownBits {
                        ones: 0,
                        zeros: mask & !low,
                        width,
                    }
                }
            } else if d.is_power_of_two() {
                let low = mask_for(d.trailing_zeros());
                KnownBits {
                    ones: l.ones & low,
                    zeros: (l.zeros & low) | (mask & !low),
                    width,
                }
            } else {
                let remmax = d - 1;
                let bits = if remmax == 0 { 0 } else { 64 - remmax.leading_zeros() };
                let low = if bits == 0 { 0 } else { mask_for(bits) };
                KnownBits {
                    ones: 0,
                    zeros: mask & !low,
                    width,
                }
            }
        },
        _ => return None,
    };
    Some(result)
}

/// 已知位隐含的有符号/无符号闭区间 `[min, max]`。
fn minmax_bits(b: KnownBits, signed: bool) -> (i128, i128) {
    let mask = b.mask();
    let unk = mask & !(b.ones | b.zeros);
    if !signed {
        return (b.ones as i128, ((b.ones | unk) & mask) as i128);
    }
    let sign_bit = 1u64 << (b.width - 1);
    let min_bits = b.ones | (sign_bit & unk);
    let max_bits = b.ones | (unk & !sign_bit);
    (raw_to_i128(min_bits, b.width, true), raw_to_i128(max_bits, b.width, true))
}

fn eval_cmp_bits(op: BinOp, lb: KnownBits, lt: &Type, rb: KnownBits, rt: &Type) -> Option<bool> {
    let (lp, rp) = (promote_int(lt)?, promote_int(rt)?);
    let (width, signed) = usual_arith(lp, rp);
    let lb = widen_operand(lb, lt, width)?;
    let rb = widen_operand(rb, rt, width)?;
    let mask = mask_for(width);
    match op {
        BinOp::EqEq | BinOp::Ne => {
            if let (Some(a), Some(b)) = (lb.exact_value(signed), rb.exact_value(signed)) {
                return Some(if op == BinOp::EqEq { a == b } else { a != b });
            }
            let conflict = ((lb.ones & rb.zeros) | (lb.zeros & rb.ones)) & mask;
            if conflict != 0 {
                return Some(op == BinOp::Ne);
            }
            None
        },
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            let (lmin, lmax) = minmax_bits(lb, signed);
            let (rmin, rmax) = minmax_bits(rb, signed);
            match op {
                BinOp::Lt => {
                    if lmax < rmin {
                        Some(true)
                    } else if lmin >= rmax {
                        Some(false)
                    } else {
                        None
                    }
                },
                BinOp::Le => {
                    if lmax <= rmin {
                        Some(true)
                    } else if lmin > rmax {
                        Some(false)
                    } else {
                        None
                    }
                },
                BinOp::Gt => {
                    if lmin > rmax {
                        Some(true)
                    } else if lmax <= rmin {
                        Some(false)
                    } else {
                        None
                    }
                },
                BinOp::Ge => {
                    if lmin >= rmax {
                        Some(true)
                    } else if lmax < rmin {
                        Some(false)
                    } else {
                        None
                    }
                },
                _ => None,
            }
        },
        _ => None,
    }
}

/// 分析期间每个 SSA 名的格值。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AVal {
    /// 迭代尚未算出（仅 phi 汇合时作为乐观单位元忽略）。
    Uninit,
    Int(KnownBits),
    /// 非整数或超出跟踪位宽：已知位不可用。
    NonInt,
}

type Facts = HashMap<String, AVal>;

/// 事实查询层：既可以是函数级 sparse SSA 事实，也可以是它与当前基本块内
/// 顺序事实（按基名）的叠加。块内层只覆盖本块顺序执行中刚写过的变量，
/// 跨块仍回落到安全的 SSA 事实。
trait FactLookup {
    fn lookup_var(&self, v: &SsaVar) -> AVal;
}

impl FactLookup for Facts {
    fn lookup_var(&self, v: &SsaVar) -> AVal {
        let Some((width, _)) = int_info(&v.ty) else {
            return AVal::NonInt;
        };
        match self.get(&v.name()) {
            Some(AVal::Uninit) => AVal::Uninit,
            Some(AVal::Int(b)) => AVal::Int(*b),
            Some(AVal::NonInt) => AVal::NonInt,
            None => AVal::Int(KnownBits::unknown(width)),
        }
    }
}

struct Overlay<'a> {
    base: &'a Facts,
    local: &'a HashMap<String, AVal>,
}

impl FactLookup for Overlay<'_> {
    fn lookup_var(&self, v: &SsaVar) -> AVal {
        let Some((width, _)) = int_info(&v.ty) else {
            return AVal::NonInt;
        };
        if let Some(state) = self.local.get(&v.base) {
            match state {
                AVal::Int(b) if b.width == width => return AVal::Int(*b),
                AVal::NonInt => return AVal::NonInt,
                _ => {},
            }
        }
        self.base.lookup_var(v)
    }
}

fn const_val(value: i128, ty: &Type) -> AVal {
    match int_info(ty) {
        Some((width, _)) => AVal::Int(KnownBits::from_raw(value as u64, width)),
        None => AVal::NonInt,
    }
}

fn operand_val<F: FactLookup>(
    dest: &SsaVar,
    side: usize,
    o: &Operand,
    bin_ty: Option<&(Type, Type)>,
    facts: &F,
) -> (AVal, Option<Type>) {
    match o {
        Operand::Var(v) => (facts.lookup_var(v), Some(v.ty.clone())),
        Operand::IntTy(v, ty) => (const_val(*v, ty), Some(ty.clone())),
        Operand::Int(v) => {
            let ty = bin_ty.cloned().map(|(l, r)| if side == 0 { l } else { r });
            match ty {
                Some(ty) => (const_val(*v, &ty), Some(ty)),
                None if mask_to_type(*v, &dest.ty) == *v => {
                    (const_val(*v, &dest.ty), Some(dest.ty.clone()))
                },
                None => (AVal::NonInt, None),
            }
        },
        _ => (AVal::NonInt, None),
    }
}

fn unknown_result(ty: &Type) -> AVal {
    let Some((width, _)) = int_info(ty) else {
        return AVal::NonInt;
    };
    if matches!(ty, Type::Bool) {
        AVal::Int(KnownBits {
            ones: 0,
            zeros: mask_for(width) & !1u64,
            width,
        })
    } else {
        AVal::Int(KnownBits::unknown(width))
    }
}

fn bool_bits(value: Option<bool>, dest_ty: &Type) -> AVal {
    let Some((width, _)) = int_info(dest_ty) else {
        return AVal::NonInt;
    };
    AVal::Int(match value {
        Some(true) => KnownBits::exact(1, width),
        Some(false) => KnownBits::exact(0, width),
        None => KnownBits {
            ones: 0,
            zeros: mask_for(width) & !1u64,
            width,
        },
    })
}

fn eval_bin<F: FactLookup>(
    dest: &SsaVar,
    op: BinOp,
    l: &Operand,
    r: &Operand,
    bin_ty: Option<&(Type, Type)>,
    facts: &F,
) -> AVal {
    let (lv, lt) = operand_val(dest, 0, l, bin_ty, facts);
    let (rv, rt) = operand_val(dest, 1, r, bin_ty, facts);
    if lv == AVal::Uninit || rv == AVal::Uninit {
        return AVal::Uninit;
    }
    let is_cmp =
        matches!(op, BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
    if is_cmp {
        let truth = match (&lv, &rv, &lt, &rt) {
            (AVal::Int(lb), AVal::Int(rb), Some(lt), Some(rt)) => {
                eval_cmp_bits(op, *lb, lt, *rb, rt)
            },
            _ => None,
        };
        return bool_bits(truth, &dest.ty);
    }
    if matches!(op, BinOp::AndAnd | BinOp::OrOr) {
        let lt = match lv {
            AVal::Int(b) => b.truth(),
            _ => None,
        };
        let rt = match rv {
            AVal::Int(b) => b.truth(),
            _ => None,
        };
        let truth = match op {
            BinOp::AndAnd => match (lt, rt) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            BinOp::OrOr => match (lt, rt) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
            _ => None,
        };
        return bool_bits(truth, &dest.ty);
    }
    if int_info(&dest.ty).is_none() {
        return AVal::NonInt;
    }
    let (Some(lt), Some(rt)) = (lt, rt) else {
        return unknown_result(&dest.ty);
    };
    if matches!(op, BinOp::Shl | BinOp::Shr) {
        let (Some((op_width, op_signed)), AVal::Int(lb), AVal::Int(rb)) =
            (promote_int(&lt), lv, rv)
        else {
            return unknown_result(&dest.ty);
        };
        let Some((_, r_signed)) = int_info(&rt) else {
            return unknown_result(&dest.ty);
        };
        let Some(shift) = rb.exact_value(r_signed) else {
            return unknown_result(&dest.ty);
        };
        if shift < 0 || shift >= op_width as i128 {
            return unknown_result(&dest.ty);
        }
        let Some(lb) = widen_operand(lb, &lt, op_width) else {
            return unknown_result(&dest.ty);
        };
        let res = if op == BinOp::Shl {
            shl_bits(lb, shift as u32, op_width)
        } else {
            shr_bits(lb, shift as u32, op_width, op_signed)
        };
        return match convert_bits(res, op_signed, &dest.ty) {
            Some(bits) => AVal::Int(bits),
            None => unknown_result(&dest.ty),
        };
    }
    let (Some(lp), Some(rp)) = (promote_int(&lt), promote_int(&rt)) else {
        return unknown_result(&dest.ty);
    };
    let (op_width, op_signed) = usual_arith(lp, rp);
    let (AVal::Int(lb), AVal::Int(rb)) = (lv, rv) else {
        return unknown_result(&dest.ty);
    };
    let (Some(lb), Some(rb)) = (widen_operand(lb, &lt, op_width), widen_operand(rb, &rt, op_width))
    else {
        return unknown_result(&dest.ty);
    };
    let Some(res) = eval_bin_bits(op, lb, rb, op_width, op_signed) else {
        return unknown_result(&dest.ty);
    };
    match convert_bits(res, op_signed, &dest.ty) {
        Some(bits) => AVal::Int(bits),
        None => unknown_result(&dest.ty),
    }
}

fn eval_un<F: FactLookup>(dest: &SsaVar, op: UnOp, e: &Operand, facts: &F) -> AVal {
    let (ev, ety) = operand_val_unary(e, dest, facts);
    if ev == AVal::Uninit {
        return AVal::Uninit;
    }
    if op == UnOp::Not {
        let truth = match ev {
            AVal::Int(b) => b.truth(),
            _ => None,
        };
        return bool_bits(truth.map(|v| !v), &dest.ty);
    }
    let Some(ety) = ety else {
        return unknown_result(&dest.ty);
    };
    let Some((op_width, op_signed)) = promote_int(&ety) else {
        return unknown_result(&dest.ty);
    };
    let AVal::Int(b) = ev else {
        return unknown_result(&dest.ty);
    };
    let Some(b) = widen_operand(b, &ety, op_width) else {
        return unknown_result(&dest.ty);
    };
    let res = match op {
        UnOp::BitNot => bitnot_bits(b),
        UnOp::Neg => negate_bits(b),
        UnOp::Plus => b,
        UnOp::Not => unreachable!(),
    };
    match convert_bits(res, op_signed, &dest.ty) {
        Some(bits) => AVal::Int(bits),
        None => unknown_result(&dest.ty),
    }
}

fn operand_val_unary<F: FactLookup>(o: &Operand, dest: &SsaVar, facts: &F) -> (AVal, Option<Type>) {
    match o {
        Operand::Var(v) => (facts.lookup_var(v), Some(v.ty.clone())),
        Operand::IntTy(v, ty) => (const_val(*v, ty), Some(ty.clone())),
        Operand::Int(v) => {
            // 一元运算没有 `bin_operand_tys` 槽位可查字面量原始类型；目标类型可能是
            // 赋值目标（如 `unsigned long x = ~1U;` 的 dest 是 ULong，而 `~1U` 实际
            // 按 32 位算完再零扩展到 64 位）。只在目标不宽于 32 位时接受按目标宽度
            // 解释（低 32 位对 ~/-/+ 与操作数提升宽度无关），更宽时保守判未知。
            let narrow_enough = int_info(&dest.ty).is_some_and(|(w, _)| w <= 32);
            if narrow_enough && mask_to_type(*v, &dest.ty) == *v {
                (const_val(*v, &dest.ty), Some(dest.ty.clone()))
            } else {
                (AVal::NonInt, None)
            }
        },
        _ => (AVal::NonInt, None),
    }
}

fn eval_cast<F: FactLookup>(dest: &SsaVar, cast_ty: &Type, e: &Operand, facts: &F) -> AVal {
    if dest.ty != *cast_ty {
        return unknown_result(&dest.ty);
    }
    let Some((dest_width, _dest_signed)) = int_info(cast_ty) else {
        return AVal::NonInt;
    };
    match e {
        Operand::Int(v) => {
            if matches!(cast_ty, Type::Bool) {
                bool_bits(Some(*v != 0), cast_ty)
            } else {
                AVal::Int(KnownBits::from_raw(*v as u64, dest_width))
            }
        },
        Operand::IntTy(v, ty) => {
            let Some((src_width, src_signed)) = int_info(ty) else {
                return unknown_result(cast_ty);
            };
            let src = KnownBits::from_raw(*v as u64, src_width);
            match convert_bits(src, src_signed, cast_ty) {
                Some(bits) => AVal::Int(bits),
                None => unknown_result(cast_ty),
            }
        },
        Operand::Var(v) => {
            let sv = facts.lookup_var(v);
            if sv == AVal::Uninit {
                return AVal::Uninit;
            }
            let Some((src_width, src_signed)) = int_info(&v.ty) else {
                return unknown_result(cast_ty);
            };
            let AVal::Int(b) = sv else {
                return unknown_result(cast_ty);
            };
            let b = b.truncate(src_width);
            match convert_bits(b, src_signed, cast_ty) {
                Some(bits) => AVal::Int(bits),
                None => unknown_result(cast_ty),
            }
        },
        _ => unknown_result(cast_ty),
    }
}

fn arm_val<F: FactLookup>(o: &Operand, dest_ty: &Type, facts: &F) -> AVal {
    match o {
        Operand::Var(v) => {
            let sv = facts.lookup_var(v);
            if sv == AVal::Uninit {
                return AVal::Uninit;
            }
            let Some((src_width, src_signed)) = int_info(&v.ty) else {
                return unknown_result(dest_ty);
            };
            let AVal::Int(b) = sv else {
                return unknown_result(dest_ty);
            };
            let b = b.truncate(src_width);
            match convert_bits(b, src_signed, dest_ty) {
                Some(bits) => AVal::Int(bits),
                None => unknown_result(dest_ty),
            }
        },
        Operand::IntTy(v, ty) => {
            let Some((src_width, src_signed)) = int_info(ty) else {
                return unknown_result(dest_ty);
            };
            let b = KnownBits::from_raw(*v as u64, src_width);
            match convert_bits(b, src_signed, dest_ty) {
                Some(bits) => AVal::Int(bits),
                None => unknown_result(dest_ty),
            }
        },
        Operand::Int(v) => {
            if matches!(dest_ty, Type::Bool) {
                return bool_bits(Some(*v != 0), dest_ty);
            }
            let Some((width, _)) = int_info(dest_ty) else {
                return AVal::NonInt;
            };
            AVal::Int(KnownBits::from_raw(*v as u64, width))
        },
        _ => unknown_result(dest_ty),
    }
}

fn cond_truth<F: FactLookup>(o: &Operand, facts: &F) -> Option<bool> {
    match o {
        Operand::Int(v) | Operand::IntTy(v, _) => Some(*v != 0),
        Operand::Var(v) => match facts.lookup_var(v) {
            AVal::Int(b) => b.truth(),
            _ => None,
        },
        _ => None,
    }
}

fn eval_select<F: FactLookup>(
    cond: &Operand,
    then_: &Operand,
    else_: &Operand,
    dest: &SsaVar,
    facts: &F,
) -> AVal {
    let ct = cond_truth(cond, facts);
    if ct.is_none() {
        // 条件未定：若条件本身的定义还未算出则继续等；否则按两臂交集取事实。
        if matches!(cond, Operand::Var(v) if facts.lookup_var(v) == AVal::Uninit) {
            return AVal::Uninit;
        }
    }
    match ct {
        Some(true) => arm_val(then_, &dest.ty, facts),
        Some(false) => arm_val(else_, &dest.ty, facts),
        None => {
            let tv = arm_val(then_, &dest.ty, facts);
            let ev = arm_val(else_, &dest.ty, facts);
            if tv == AVal::Uninit || ev == AVal::Uninit {
                return AVal::Uninit;
            }
            match (tv, ev) {
                (AVal::Int(a), AVal::Int(b)) => AVal::Int(join_bits(a, b)),
                _ => unknown_result(&dest.ty),
            }
        },
    }
}

fn eval_phi<F: FactLookup>(phi: &Phi, facts: &F) -> AVal {
    let Some((dest_width, _)) = int_info(&phi.dest.ty) else {
        return AVal::NonInt;
    };
    let mut acc: Option<KnownBits> = None;
    for (src, _pred) in &phi.incoming {
        let sv = facts.lookup_var(src);
        let Some((src_width, src_signed)) = int_info(&src.ty) else {
            if sv == AVal::Uninit {
                continue;
            }
            return unknown_result(&phi.dest.ty);
        };
        let sbits = match sv {
            AVal::Uninit => continue,
            AVal::Int(b) => b.truncate(src_width),
            AVal::NonInt => return unknown_result(&phi.dest.ty),
        };
        let Some(converted) = convert_bits(sbits, src_signed, &phi.dest.ty) else {
            return unknown_result(&phi.dest.ty);
        };
        acc = Some(match acc {
            Some(a) => join_bits(a, converted),
            None => converted,
        });
    }
    match acc {
        Some(b) => AVal::Int(b.truncate(dest_width)),
        None => AVal::Uninit,
    }
}

#[derive(Clone, Copy)]
struct DefLoc {
    block: usize,
    slot: usize,
    is_phi: bool,
    width: u32,
}

/// 不可作为**跨点事实**传播的名字：多版本基名（重建按基名塌缩）与所有 phi 目的。
/// 单版本临时量/具名对象与单版本 phi 入值仍是安全的 SSA 值。
fn facts_locked_names(func: &Function) -> HashSet<String> {
    let mut locked = super::passes::collapsed_base_names(func);
    for bb in func.blocks.values() {
        for phi in &bb.phis {
            let name = phi.dest.name();
            let same_name_incoming = phi.incoming.iter().any(|(v, _)| v.name() == name);
            if locked.contains(&name) || same_name_incoming {
                locked.insert(name);
            }
        }
    }
    locked
}

fn analyze(func: &Function, locked: &HashSet<String>) -> Facts {
    let blocks = crate::ssa::cfg::ordered_block_names(func);
    // 多版本基名与 phi 目的在重建后会塌缩成同一个可变量（builder 偶尔把回边入值
    // 记成同名 phi），其 SSA 值不能当作恒定位事实（实测 `gvn_loop_header_copy`
    // 的循环 phi 被误读成恒 0）。这些名字只按完全未知处理，不作为改写依据。
    let mut defs: HashMap<String, DefLoc> = HashMap::default();
    let mut order: Vec<String> = Vec::new();
    let mut facts: Facts = HashMap::default();

    for (bi, block_name) in blocks.iter().enumerate() {
        let Some(bb) = func.blocks.get(block_name) else {
            continue;
        };
        for (pi, phi) in bb.phis.iter().enumerate() {
            let Some((width, _)) = int_info(&phi.dest.ty) else {
                continue;
            };
            let name = phi.dest.name();
            if locked.contains(&name) {
                continue;
            }
            defs.insert(
                name.clone(),
                DefLoc {
                    block: bi,
                    slot: pi,
                    is_phi: true,
                    width,
                },
            );
            order.push(name.clone());
            facts.insert(name, AVal::Uninit);
        }
        for (ii, inst) in bb.insts.iter().enumerate() {
            let Some(dest) = &inst.dest else {
                continue;
            };
            let Some((width, _)) = int_info(&dest.ty) else {
                continue;
            };
            let name = dest.name();
            if locked.contains(&name) {
                continue;
            }
            defs.insert(
                name.clone(),
                DefLoc {
                    block: bi,
                    slot: ii,
                    is_phi: false,
                    width,
                },
            );
            order.push(name.clone());
            facts.insert(name, AVal::Uninit);
        }
    }
    if order.is_empty() {
        return facts;
    }

    // 依赖边：被建模的 def 只依赖它读取的 SSA 值。仅当被依赖名本身也是被跟踪
    // 的定义（会从 Uninit 变成事实）时才需要回灌工作队列。
    let mut deps: HashMap<String, Vec<String>> = HashMap::default();
    fn add_dep(
        operand: &Operand,
        target: &str,
        facts: &Facts,
        deps: &mut HashMap<String, Vec<String>>,
    ) {
        if let Operand::Var(v) = operand {
            let name = v.name();
            if facts.contains_key(&name) {
                deps.entry(name).or_default().push(target.to_string());
            }
        }
    }
    for block_name in &blocks {
        let Some(bb) = func.blocks.get(block_name) else {
            continue;
        };
        for phi in &bb.phis {
            if int_info(&phi.dest.ty).is_none() || locked.contains(&phi.dest.name()) {
                continue;
            }
            let target = phi.dest.name();
            for (src, _) in &phi.incoming {
                let name = src.name();
                if facts.contains_key(&name) {
                    deps.entry(name).or_default().push(target.clone());
                }
            }
        }
        for inst in &bb.insts {
            let Some(dest) = &inst.dest else {
                continue;
            };
            if int_info(&dest.ty).is_none() || locked.contains(&dest.name()) {
                continue;
            }
            let target = dest.name();
            match &inst.kind {
                InstKind::Bin { l, r, .. } => {
                    add_dep(l, &target, &facts, &mut deps);
                    add_dep(r, &target, &facts, &mut deps);
                },
                InstKind::Un { e, .. } | InstKind::Cast { e, .. } => {
                    add_dep(e, &target, &facts, &mut deps)
                },
                InstKind::Select { cond, then_, else_ } => {
                    add_dep(cond, &target, &facts, &mut deps);
                    add_dep(then_, &target, &facts, &mut deps);
                    add_dep(else_, &target, &facts, &mut deps);
                },
                _ => {},
            }
        }
    }

    let mut queue: VecDeque<String> = order.iter().cloned().collect();
    let mut queued: HashSet<String> = order.iter().cloned().collect();
    loop {
        while let Some(name) = queue.pop_front() {
            queued.remove(&name);
            let Some(loc) = defs.get(&name).copied() else {
                continue;
            };
            let block_name = &blocks[loc.block];
            let Some(bb) = func.blocks.get(block_name) else {
                continue;
            };
            let new = if loc.is_phi {
                let Some(phi) = bb.phis.get(loc.slot) else {
                    continue;
                };
                eval_phi(phi, &facts)
            } else {
                let Some(inst) = bb.insts.get(loc.slot) else {
                    continue;
                };
                let Some(dest) = &inst.dest else {
                    continue;
                };
                let bin_ty = func.bin_operand_ty_var(dest);
                match &inst.kind {
                    InstKind::Bin { op, l, r } => {
                        eval_bin(dest, *op, l, r, bin_ty.as_ref(), &facts)
                    },
                    InstKind::Un { op, e } => eval_un(dest, *op, e, &facts),
                    InstKind::Cast { ty, e } => eval_cast(dest, ty, e, &facts),
                    InstKind::Select { cond, then_, else_ } => {
                        eval_select(cond, then_, else_, dest, &facts)
                    },
                    _ => unknown_result(&dest.ty),
                }
            };
            if facts.get(&name).copied() == Some(new) {
                continue;
            }
            facts.insert(name.clone(), new);
            if let Some(targets) = deps.get(&name) {
                for target in targets {
                    if queued.insert(target.clone()) {
                        queue.push_back(target.clone());
                    }
                }
            }
        }
        // 仍未算出的定义（无源的相互依赖，通常只在不可达环里）按完全未知收口，
        // 再让依赖它们的值用保守结果重算一遍，避免把乐观假设带到改写阶段。
        let mut released = false;
        for name in &order {
            if facts.get(name).copied() != Some(AVal::Uninit) {
                continue;
            }
            let Some(loc) = defs.get(name).copied() else {
                continue;
            };
            facts.insert(name.clone(), AVal::Int(KnownBits::unknown(loc.width)));
            released = true;
            if let Some(targets) = deps.get(name) {
                for target in targets {
                    if queued.insert(target.clone()) {
                        queue.push_back(target.clone());
                    }
                }
            }
        }
        if !released {
            break;
        }
    }
    facts
}

fn var_known_bits<F: FactLookup>(v: &SsaVar, facts: &F) -> Option<KnownBits> {
    let (width, _) = int_info(&v.ty)?;
    Some(match facts.lookup_var(v) {
        AVal::Int(b) if b.width == width => b,
        _ => KnownBits::unknown(width),
    })
}

fn literal_value(o: &Operand) -> Option<i128> {
    match o {
        Operand::Int(v) | Operand::IntTy(v, _) => Some(*v),
        _ => None,
    }
}

/// 把整数常量写成 Canonical 拷贝形 `C + 0`（与 builder 的常量物化形态一致），
/// 而不是 `Cast`：VRP/后续 pass 只认 `Bin` 的定义形状，写成 Cast 会让 phi 入值
/// 的精确常量在 VRP 里丢掉区间（实测 unit `vrp_folds_*` 回归）。
fn constant_kind(dest: &SsaVar, raw: u64) -> InstKind {
    let (width, _) = int_info(&dest.ty).unwrap_or((32, false));
    let raw = if matches!(dest.ty, Type::Bool) {
        (raw != 0) as u64
    } else {
        raw & mask_for(width)
    };
    let value = mask_to_type(raw as i128, &dest.ty);
    InstKind::Bin {
        op: BinOp::Add,
        l: Operand::IntTy(value, dest.ty.clone()),
        r: Operand::Int(0),
    }
}

fn is_constant_kind(kind: &InstKind, dest: &SsaVar, raw: u64) -> bool {
    let (width, _) = int_info(&dest.ty).unwrap_or((32, false));
    let raw = if matches!(dest.ty, Type::Bool) {
        (raw != 0) as u64
    } else {
        raw & mask_for(width)
    };
    let value = mask_to_type(raw as i128, &dest.ty);
    if matches!(
        kind,
        InstKind::Bin {
            op: BinOp::Add,
            l: Operand::IntTy(v, ty),
            r: Operand::Int(0),
        } if *ty == dest.ty && *v == value
    ) {
        return true;
    }
    // 已经物化成常量的指令（builder 的 `Int(c) + 0`、既有 SCCP 留下的带类型
    // 常量或 Cast）不再改写：改类型/改形状只会扰动后端常量物化，可能把代码变大
    // （实测 SQLite 里 `long long n = 0;` 被重写成 IntTy(0, LongLong) 反而 +128 B）。
    match kind {
        InstKind::Bin {
            op: BinOp::Add,
            l: Operand::Int(v) | Operand::IntTy(v, _),
            r: Operand::Int(0) | Operand::IntTy(0, _),
        } => ((*v as u64) & mask_for(width)) == raw,
        InstKind::Cast {
            ty,
            e: Operand::IntTy(v, _) | Operand::Int(v),
        } if *ty == dest.ty => ((*v as u64) & mask_for(width)) == raw,
        _ => false,
    }
}

fn operand_const_to_dest_raw(o: &Operand, dest_ty: &Type) -> Option<u64> {
    let (dest_width, _) = int_info(dest_ty)?;
    match o {
        Operand::Int(v) => {
            if matches!(dest_ty, Type::Bool) {
                Some((*v != 0) as u64)
            } else {
                Some((*v as u64) & mask_for(dest_width))
            }
        },
        Operand::IntTy(v, ty) => {
            let (src_width, src_signed) = int_info(ty)?;
            let bits = KnownBits::from_raw(*v as u64, src_width);
            let converted = convert_bits(bits, src_signed, dest_ty)?;
            converted.exact_raw()
        },
        _ => None,
    }
}

/// 比较/逻辑结果保留原指令形状：事实仍进入块内层并驱动分支/三元折叠，
/// 但重建端依赖 `bin_operand_tys` 恢复原始操作数符号性（见
/// `bin_operand_ty_is_keyed_by_inst_dest_not_by_value`），把它们整条折成
/// 常量会抹掉那条通道的验证形态。比较参与算术时，下游指令用已知位事实继续折叠。
fn rewritable_exact(kind: &InstKind) -> bool {
    !matches!(
        kind,
        InstKind::Bin {
            op: BinOp::EqEq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::AndAnd
                | BinOp::OrOr,
            ..
        }
    )
}

fn local_inst_state<F: FactLookup>(
    dest: &SsaVar,
    kind: &InstKind,
    bin_ty: Option<&(Type, Type)>,
    facts: &F,
) -> AVal {
    match kind {
        InstKind::Bin { op, l, r } => eval_bin(dest, *op, l, r, bin_ty, facts),
        InstKind::Un { op, e } => eval_un(dest, *op, e, facts),
        InstKind::Cast { ty, e } => eval_cast(dest, ty, e, facts),
        InstKind::Select { cond, then_, else_ } => eval_select(cond, then_, else_, dest, facts),
        _ => unknown_result(&dest.ty),
    }
}

fn rewrite(func: &mut Function, facts: &Facts) -> bool {
    let mut changed = false;
    let mut clear_bin_ty: Vec<(String, u32)> = Vec::new();
    let blocks = crate::ssa::cfg::ordered_block_names(func);
    {
        let Function {
            blocks: block_map,
            bin_operand_tys,
            ..
        } = &mut *func;
        for block_name in blocks {
            let Some(bb) = block_map.get_mut(&block_name) else {
                continue;
            };
            // 块内顺序事实：只在本基本块内有效，按基名覆盖刚写过的当前值。
            // 跨块仍回落到 `facts` 里那些安全的单版本 SSA 事实。
            let mut local: HashMap<String, AVal> = HashMap::default();
            for inst in &mut bb.insts {
                // asm 的输出/内存副作用可见地改值、保留声明可能整块初始化，清掉块内
                // 事实最保守（与 bit_ccp 对 call/opaque write 的处置同口径）。
                if matches!(&inst.kind, InstKind::InlineAsm { .. } | InstKind::PreservedDecl { .. })
                {
                    local.clear();
                }
                let Some(dest) = inst.dest.clone() else {
                    continue;
                };
                let Some((dest_width, _)) = int_info(&dest.ty) else {
                    local.insert(dest.base.clone(), AVal::NonInt);
                    continue;
                };
                let modeled = matches!(&inst.kind, InstKind::Bin { .. })
                    || matches!(
                        &inst.kind,
                        InstKind::Un { .. } | InstKind::Cast { .. } | InstKind::Select { .. }
                    );
                let bin_ty = bin_operand_tys
                    .get(dest.base.as_str())
                    .and_then(|m| m.get(&dest.version))
                    .cloned();
                let state = {
                    let lk = Overlay {
                        base: facts,
                        local: &local,
                    };
                    if modeled {
                        local_inst_state(&dest, &inst.kind, bin_ty.as_ref(), &lk)
                    } else {
                        unknown_result(&dest.ty)
                    }
                };
                if modeled {
                    let was_bin = matches!(inst.kind, InstKind::Bin { .. });
                    let exact = match &state {
                        AVal::Int(b) => b.exact_raw(),
                        _ => None,
                    };
                    if let Some(raw) = exact {
                        if rewritable_exact(&inst.kind) && !is_constant_kind(&inst.kind, &dest, raw)
                        {
                            inst.kind = constant_kind(&dest, raw);
                            if was_bin {
                                clear_bin_ty.push((dest.base.clone(), dest.version));
                            }
                            changed = true;
                        }
                    } else {
                        let lk = Overlay {
                            base: facts,
                            local: &local,
                        };
                        match &mut inst.kind {
                            InstKind::Bin {
                                op: BinOp::And,
                                l,
                                r,
                            } if !matches!(dest.ty, Type::Bool) => {
                                let try_rewrite = |x: &Operand, c: i128| -> Option<SsaVar> {
                                    let Operand::Var(v) = x else {
                                        return None;
                                    };
                                    if v.ty != dest.ty {
                                        return None;
                                    }
                                    if v.base == dest.base {
                                        return None;
                                    }
                                    let (width, _) = int_info(&v.ty)?;
                                    let kb = var_known_bits(v, &lk)?;
                                    let mask = mask_for(width);
                                    let c_low = (c as u64) & mask;
                                    let possible = mask & !kb.zeros;
                                    // x & C 等于 x 当且仅当 C 在 x 所有可能为 1 的位上都为 1。
                                    if possible & !c_low == 0 {
                                        Some(v.clone())
                                    } else {
                                        None
                                    }
                                };
                                let src = literal_value(r)
                                    .and_then(|c| try_rewrite(l, c))
                                    .or_else(|| literal_value(l).and_then(|c| try_rewrite(r, c)));
                                if let Some(src) = src {
                                    inst.kind = InstKind::Cast {
                                        ty: dest.ty.clone(),
                                        e: Operand::Var(src),
                                    };
                                    if was_bin {
                                        clear_bin_ty.push((dest.base.clone(), dest.version));
                                    }
                                    changed = true;
                                }
                            },
                            InstKind::Bin {
                                op: BinOp::Or,
                                l,
                                r,
                            } if !matches!(dest.ty, Type::Bool) => {
                                let try_rewrite = |x: &Operand, c: i128| -> Option<SsaVar> {
                                    let Operand::Var(v) = x else {
                                        return None;
                                    };
                                    if v.ty != dest.ty {
                                        return None;
                                    }
                                    if v.base == dest.base {
                                        return None;
                                    }
                                    let (width, _) = int_info(&v.ty)?;
                                    let kb = var_known_bits(v, &lk)?;
                                    let c_low = (c as u64) & mask_for(width);
                                    // x | C 等于 x 当且仅当 C 的 1 位在 x 里已经必为 1。
                                    if c_low & !kb.ones == 0 {
                                        Some(v.clone())
                                    } else {
                                        None
                                    }
                                };
                                let src = literal_value(r)
                                    .and_then(|c| try_rewrite(l, c))
                                    .or_else(|| literal_value(l).and_then(|c| try_rewrite(r, c)));
                                if let Some(src) = src {
                                    inst.kind = InstKind::Cast {
                                        ty: dest.ty.clone(),
                                        e: Operand::Var(src),
                                    };
                                    if was_bin {
                                        clear_bin_ty.push((dest.base.clone(), dest.version));
                                    }
                                    changed = true;
                                }
                            },
                            InstKind::Select { cond, then_, else_ } => {
                                let truth = match cond {
                                    Operand::Var(v) => {
                                        var_known_bits(v, &lk).and_then(|b| b.truth())
                                    },
                                    Operand::Int(v) | Operand::IntTy(v, _) => Some(*v != 0),
                                    _ => None,
                                };
                                if let Some(truth) = truth {
                                    let chosen = if truth { then_ } else { else_ };
                                    if let Some(raw) = operand_const_to_dest_raw(chosen, &dest.ty) {
                                        if !is_constant_kind(&inst.kind, &dest, raw) {
                                            inst.kind = constant_kind(&dest, raw);
                                            changed = true;
                                        }
                                    } else if let Operand::Var(v) = chosen {
                                        if v.ty == dest.ty && v.base != dest.base {
                                            inst.kind = InstKind::Cast {
                                                ty: dest.ty.clone(),
                                                e: Operand::Var(v.clone()),
                                            };
                                            changed = true;
                                        }
                                    }
                                }
                            },
                            _ => {},
                        }
                    }
                }
                let stored = match state {
                    AVal::Int(b) if b.width == dest_width => AVal::Int(b),
                    _ => AVal::Int(KnownBits::unknown(dest_width)),
                };
                local.insert(dest.base.clone(), stored);
            }
            if let Terminator::Branch { cond, .. } = &mut bb.term {
                if let Operand::Var(v) = cond {
                    let truth = {
                        let lk = Overlay {
                            base: facts,
                            local: &local,
                        };
                        var_known_bits(v, &lk).and_then(|b| b.truth())
                    };
                    if let Some(truth) = truth {
                        *cond = Operand::Int(truth as i128);
                        changed = true;
                    }
                }
            }
        }
    }
    for (base, version) in clear_bin_ty {
        if let Some(slots) = func.bin_operand_tys.get_mut(&base) {
            slots.remove(&version);
            if slots.is_empty() {
                func.bin_operand_tys.remove(&base);
            }
        }
    }
    changed
}

/// 在 SSA IR 上跑一遍已知位分析并按可证事实化简。
pub fn run(func: &mut Function) -> bool {
    let locked = facts_locked_names(func);
    let facts = analyze(func, &locked);
    rewrite(func, &facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Decl;

    fn build_ssa(src: &str) -> Function {
        let (prog, _d) = crate::parser::parse(src.as_bytes(), "t.c");
        let (m, _w) = crate::ir::lower(prog).unwrap();
        for decl in m.source().decls.iter() {
            if let Decl::Func(f) = decl {
                if let Some(ssa) = crate::ssa::build_from_func(f) {
                    return ssa;
                }
            }
        }
        panic!("未能从源码构建 SSA");
    }

    fn branch_const(f: &Function) -> Option<i128> {
        for b in f.blocks.values() {
            if let Terminator::Branch {
                cond: Operand::Int(v) | Operand::IntTy(v, _),
                ..
            } = &b.term
            {
                return Some(*v);
            }
        }
        None
    }

    #[test]
    fn folds_shifted_mask_comparison_and_branch() {
        let mut f = build_ssa(
            "int f(int x) {\n\
                 int y = x << 3;\n\
                 if ((y & 7) != 0) return 1;\n\
                 return 0;\n\
             }\n",
        );
        assert!(run(&mut f));
        assert_eq!(branch_const(&f), Some(0));
    }

    #[test]
    fn folds_comparison_with_known_bits_to_constant() {
        let mut f = build_ssa(
            "int f(int x) {\n\
                 int y = x | 8;\n\
                 if ((y & 8) == 0) return 1;\n\
                 return 0;\n\
             }\n",
        );
        assert!(run(&mut f));
        assert_eq!(branch_const(&f), Some(0), "比较结果应把分支折成恒假");
    }

    #[test]
    fn folds_constant_bitnot_with_correct_bits() {
        let mut f = build_ssa(
            "unsigned int f(void) {\n\
                 return ~255U;\n\
             }\n",
        );
        assert!(run(&mut f));
        let mut saw = false;
        for b in f.blocks.values() {
            for inst in &b.insts {
                if let Some(d) = &inst.dest {
                    if is_constant_kind(&inst.kind, d, 0xffffff00) {
                        saw = true;
                    }
                }
            }
        }
        assert!(saw, "~255U 应折成 0xffffff00，不能丢位");
    }

    #[test]
    fn removes_redundant_mask_and_or() {
        let mut f = build_ssa(
            "int f(int x) {\n\
                 int y = x & 255;\n\
                 int z = y & 511;\n\
                 return z;\n\
             }\n",
        );
        assert!(run(&mut f));
        let mut z_is_copy = false;
        for b in f.blocks.values() {
            for inst in &b.insts {
                if let Some(d) = &inst.dest {
                    if d.base == "z"
                        && matches!(
                            &inst.kind,
                            InstKind::Cast { e: Operand::Var(v), .. } if v.base == "y"
                        )
                    {
                        z_is_copy = true;
                    }
                }
            }
        }
        assert!(z_is_copy, "y & 511 在 y 已知高 24 位为 0 时应等于 y");
    }

    #[test]
    fn signed_promotion_of_narrow_operand_is_not_truncated_early() {
        let mut f = build_ssa(
            "int f(signed char c) {\n\
                 int x = ~c;\n\
                 if ((x & 255) == 0) return 1;\n\
                 return 0;\n\
             }\n",
        );
        run(&mut f);
        // ~c 提升到 int；c 未知时低 8 位取反，高 24 位全 1，不能把 x & 255 误折成 0。
        assert_eq!(branch_const(&f), None);
    }

    #[test]
    fn block_local_facts_follow_named_reassignments() {
        let mut f = build_ssa(
            "int f(int x) {\n\
                 int y = x;\n\
                 y = y & 255;\n\
                 if ((y & 256) != 0) return 1;\n\
                 return 0;\n\
             }\n",
        );
        assert!(run(&mut f));
        assert_eq!(branch_const(&f), Some(0));
    }

    #[test]
    fn unary_on_untyped_literal_does_not_assume_wide_target_type() {
        let mut f = build_ssa(
            "unsigned long f(void) {\n\
                 unsigned long x = ~1U;\n\
                 return x;\n\
             }\n",
        );
        run(&mut f);
        let locked = facts_locked_names(&f);
        let facts = analyze(&f, &locked);
        for b in f.blocks.values() {
            for inst in &b.insts {
                if let Some(d) = &inst.dest {
                    if d.base == "x" {
                        assert!(
                            !matches!(
                                facts.get(&d.name()),
                                Some(AVal::Int(kb))
                                    if kb.exact_raw() == Some(0xfffffffffffffffe)
                            ),
                            "~1U 是 32 位结果再零扩展到 unsigned long，不能折成 64 位取反"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn bool_destination_does_not_use_truncating_mask_identity() {
        let mut f = build_ssa(
            "int f(int x) {\n\
                 _Bool b = x & 1;\n\
                 _Bool r = b | 256;\n\
                 return r;\n\
             }\n",
        );
        run(&mut f);
        // b | 256 提升成 int 后转回 _Bool 恒为 1；不能误把高位的 256 当截断丢掉。
        let locked = facts_locked_names(&f);
        let facts = analyze(&f, &locked);
        let mut r_exact_one = false;
        for b in f.blocks.values() {
            for inst in &b.insts {
                if let Some(d) = &inst.dest {
                    if d.base == "r" {
                        if let Some(AVal::Int(kb)) = facts.get(&d.name()) {
                            if kb.exact_raw() == Some(1) {
                                r_exact_one = true;
                            }
                        }
                    }
                }
            }
        }
        assert!(r_exact_one);
    }
    #[test]
    fn folds_unsigned_div_mod_power_of_two_masks() {
        let mut f = build_ssa(
            "unsigned f(unsigned x) {\n\
                 unsigned q = x / 8u;\n\
                 if ((q & 0xe0000000u) != 0) return 1;\n\
                 return 0;\n\
             }\n",
        );
        assert!(run(&mut f));
        assert_eq!(branch_const(&f), Some(0));
        let mut g = build_ssa(
            "unsigned g(unsigned x) {\n\
                 unsigned r = x % 8u;\n\
                 if ((r & 0xfffffff8u) != 0) return 1;\n\
                 return 0;\n\
             }\n",
        );
        assert!(run(&mut g));
        assert_eq!(branch_const(&g), Some(0));
    }
}
