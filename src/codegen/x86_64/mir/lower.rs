// src/codegen/x86_64/mir/lower.rs - Lower SSA Function (and AST metadata) to MIR.
//
// The SSA IR is intentionally close to the C AST, so a good part of lowering
// is mapping its high-level memory/aggregate forms to explicit address
// arithmetic + scalar loads/stores.  Anything the MIR backend cannot represent
// faithfully returns `None`, which makes the caller fall back to the legacy
// AST emitter instead of silently miscompiling the function.

use std::collections::{HashMap, HashSet};

use crate::ast::{
    ArraySize, BinOp, Expr, FloatConst, FuncDecl, Program, QualType, TyBox, Type, UnOp,
};
use crate::codegen::x86_64::codegen::AbiClass;
use crate::diagnostics::Span;
use crate::ssa::ir::{
    BasicBlock, Function as SsaFunction, Inst, InstKind, Operand, Phi, SsaVar, Terminator,
};

use super::ir::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Scalar {
    pub is_float: bool,
    pub width: u8,
    pub signed: bool,
    pub is_bool: bool,
}

impl Scalar {
    pub fn cvt(self) -> CvtType {
        CvtType {
            width: self.width,
            signed: self.signed,
            is_float: self.is_float,
        }
    }
}

pub(crate) fn scalar_of(ty: &Type) -> Option<Scalar> {
    if matches!(ty, Type::Bool) {
        return Some(Scalar {
            is_float: false,
            width: 1,
            signed: false,
            is_bool: true,
        });
    }
    let (is_float, width, signed) = match ty {
        Type::Void => return None,
        Type::Bool => (false, 1, false),
        Type::Char => (false, 1, true),
        Type::SChar => (false, 1, true),
        Type::UChar | Type::Char8 => (false, 1, false),
        Type::Char16 => (false, 2, false),
        Type::Char32 => (false, 4, false),
        Type::Short => (false, 2, true),
        Type::UShort => (false, 2, false),
        Type::Int => (false, 4, true),
        Type::UInt => (false, 4, false),
        Type::Long | Type::LongLong => (false, 8, true),
        Type::ULong | Type::ULongLong => (false, 8, false),
        Type::Int128 | Type::UInt128 => return None,
        Type::BitInt { bits, unsigned } => {
            let w = Type::bitint_storage_size(*bits);
            (false, w as u8, !*unsigned)
        },
        Type::Float => (true, 4, true),
        Type::Double => (true, 8, true),
        Type::LongDouble | Type::Float128 => return None,
        Type::Fract | Type::Accum | Type::Complex(_) | Type::Imaginary(_) => return None,
        Type::Ptr(_) | Type::Array(_, _) | Type::Func(_, _) => (false, 8, false),
        Type::Vector(_, _) => return None,
        Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) => return None,
        Type::Enum(_, _, _) => (false, 4, true),
        Type::Named(_) | Type::Atomic(_) => return None,
    };
    Some(Scalar {
        is_bool: false,
        is_float,
        width,
        signed,
    })
}

/// SysV/GCC bit-field sign rule (mirrors the legacy emitter's lvalue path):
/// enums with all-nonnegative values use an unsigned compatible type unless an
/// explicit signed underlying type was declared; unsigned scalar types stay
/// unsigned; `_BitInt` uses its own signedness.
fn bitfield_is_unsigned(ty: &Type) -> bool {
    match ty {
        Type::UInt | Type::ULong | Type::ULongLong | Type::UShort | Type::UChar | Type::Bool => {
            true
        },
        Type::Enum(_, values, underlying) => match underlying {
            Some(u) => !scalar_of(&u.base).map(|s| s.signed).unwrap_or(false),
            None => values.iter().all(|(_, v)| *v >= 0),
        },
        Type::BitInt { unsigned, .. } => *unsigned,
        _ => false,
    }
}

fn is_int_like(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Char16
            | Type::Char32
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::BitInt { .. }
            | Type::Enum(..)
    )
}

fn is_ptr_like(ty: &Type) -> bool {
    matches!(ty, Type::Ptr(_) | Type::Array(_, _) | Type::Func(..))
}

fn ptr_elem_size(ty: &Type) -> i64 {
    match ty {
        Type::Ptr(q) => q.base.size().max(1) as i64,
        Type::Array(q, _) => q.base.size().max(1) as i64,
        Type::Func(..) => 1,
        _ => 1,
    }
}

fn deref_ty(ty: &Type) -> &Type {
    match ty {
        Type::Ptr(q) => &q.base,
        Type::Array(q, _) => &q.base,
        other => other,
    }
}

pub(super) fn aggregate_ty(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Array(..)
            | Type::Struct(..)
            | Type::Union(..)
            | Type::Vector(..)
            | Type::LongDouble
            | Type::Float128
            | Type::Complex(..)
            | Type::Imaginary(..)
    )
}

pub(super) fn is_128_ty(ty: &Type) -> bool {
    matches!(ty, Type::Int128 | Type::UInt128)
}

fn all_integer_aggregate_leaf(ty: &Type) -> bool {
    match ty {
        Type::Bool
        | Type::Char
        | Type::SChar
        | Type::UChar
        | Type::Char8
        | Type::Char16
        | Type::Char32
        | Type::Short
        | Type::UShort
        | Type::Int
        | Type::UInt
        | Type::Long
        | Type::ULong
        | Type::LongLong
        | Type::ULongLong
        | Type::Ptr(..)
        | Type::Func(..)
        | Type::Enum(..) => true,
        Type::Array(elem, crate::ast::ArraySize::Const(_)) => {
            all_integer_aggregate_leaf(&elem.base)
        },
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            fields.iter().all(|f| all_integer_aggregate_leaf(&f.ty))
        },
        _ => false,
    }
}

/// SysV AMD64 register-class contract for small all-integer aggregates used by
/// MIR parameters and arguments.  Returns the number of eightbytes (1 or 2).
fn mir_small_int_aggregate(ty: &Type) -> Option<usize> {
    if !matches!(ty, Type::Struct(..) | Type::Union(..)) {
        return None;
    }
    if !all_integer_aggregate_leaf(ty) {
        return None;
    }
    let size = ty.size();
    if size == 0 || size > 16 {
        return None;
    }
    let n8 = size.div_ceil(8);
    if !(1..=2).contains(&n8) {
        return None;
    }
    for i in 0..n8 {
        let rem = (size - i * 8).min(8);
        if !matches!(rem, 1 | 2 | 4 | 8) {
            return None;
        }
    }
    Some(n8)
}

fn type_is_function(ty: &Type, name: &str, func_names: &HashSet<String>) -> bool {
    if func_names.contains(name) {
        return true;
    }
    match ty {
        Type::Func(..) => true,
        Type::Ptr(q) => matches!(q.base, Type::Func(..)),
        _ => false,
    }
}

fn norm_imm(v: i128, sc: Scalar) -> i64 {
    if sc.is_float {
        return v as i64;
    }
    match sc.width {
        1 => {
            if sc.signed {
                (v as i8) as i64
            } else {
                (v as u8) as i64
            }
        },
        2 => {
            if sc.signed {
                (v as i16) as i64
            } else {
                (v as u16) as i64
            }
        },
        4 => {
            if sc.signed {
                (v as i32) as i64
            } else {
                (v as u32) as i64
            }
        },
        _ => v as i64,
    }
}

fn common_scalar(l: &Type, r: &Type, dst: Option<&Type>) -> Option<Scalar> {
    let ls = scalar_of(l)?;
    let rs = scalar_of(r)?;
    if ls.is_float || rs.is_float {
        if !ls.is_float && !is_int_like(l) {
            return None;
        }
        if !rs.is_float && !is_int_like(r) {
            return None;
        }
        let width = if (ls.is_float && ls.width == 8) || (rs.is_float && rs.width == 8) {
            8
        } else if let Some(d) = dst.and_then(scalar_of) {
            if d.is_float {
                d.width
            } else {
                4
            }
        } else {
            4
        };
        return Some(Scalar {
            is_bool: false,
            is_float: true,
            width,
            signed: true,
        });
    }
    if dst.and_then(scalar_of).is_some() && is_ptr_like(dst.unwrap()) {
        return Some(Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: false,
        });
    }
    let mut lw = ls.width.max(4) as u32;
    let mut rw = rs.width.max(4) as u32;
    // Integer promotions: sub-int types promote to signed int unless already
    // unsigned int/long.
    let mut lsigned = if ls.width < 4 { true } else { ls.signed };
    let mut rsigned = if rs.width < 4 { true } else { rs.signed };
    if lw == rw {
        return Some(Scalar {
            is_bool: false,
            is_float: false,
            width: lw as u8,
            signed: lsigned && rsigned,
        });
    }
    if rw > lw {
        std::mem::swap(&mut lw, &mut rw);
        std::mem::swap(&mut lsigned, &mut rsigned);
    }
    // lw is now the wider rank.
    let signed = if lsigned {
        // signed wider can represent all values of narrower unsigned only if
        // strictly wider; C says otherwise unsigned wins.
        false
    } else {
        false
    };
    if lsigned && ls.width > rs.width && ls.width >= 4 && rs.width >= 4 {
        let _ = signed;
    }
    let signed_out = if lsigned {
        // Wider signed type: if narrower operand is same-or-wider unsigned in
        // the original C rules.  Here strictly wider signed converts narrower
        // operand to signed.
        true
    } else {
        false
    };
    Some(Scalar {
        is_bool: false,
        is_float: false,
        width: lw as u8,
        signed: signed_out,
    })
}

fn operand_type(op: &Operand) -> Option<Type> {
    match op {
        Operand::Var(v) => Some(v.ty.clone()),
        Operand::IntTy(_, t) => Some(t.clone()),
        Operand::Float(_, t) => Some(t.clone()),
        Operand::Str(_, _) => Some(Type::Ptr(TyBox::new(QualType::new(Type::Char)))),
        Operand::SymAddr(_, t) => Some(t.clone()),
        Operand::FnAddr(_, t) => Some(Type::Ptr(TyBox::new(QualType::new(t.clone())))),
        _ => None,
    }
}

fn operand_needs_128(op: &Operand) -> bool {
    match op {
        Operand::Int(v) => *v < i64::MIN as i128 || *v > u64::MAX as i128,
        Operand::IntTy(_, t) => is_128_ty(t),
        _ => false,
    }
}

fn operand_is_untyped_int(op: &Operand) -> bool {
    matches!(op, Operand::Int(_) | Operand::Call(_) | Operand::Void)
}

fn field_layout(
    ty: &Type,
    field: &str,
    struct_defs: &HashMap<String, (Vec<crate::ast::Field>, bool)>,
) -> Option<(Type, i64, Option<(u32, u32, u32)>)> {
    let (name, declared_fields, declared_union) = match ty {
        Type::Struct(n, f, _, _, _) => (n.as_str(), f, false),
        Type::Union(n, f, _, _, _) => (n.as_str(), f, true),
        other => {
            let inner = match other {
                Type::Ptr(q) => &q.base,
                _ => return None,
            };
            return field_layout(inner, field, struct_defs);
        },
    };
    let looked_up = if declared_fields.is_empty() {
        struct_defs.get(name)
    } else {
        None
    };
    let fields: &[crate::ast::Field] = match looked_up {
        Some((f, _)) => f,
        None => declared_fields,
    };
    let is_union = looked_up.map(|(_, u)| *u).unwrap_or(declared_union);
    let (f, extra) = crate::ast::find_field(fields, field)?;
    let _ = is_union;
    let off = (f.offset + extra) as i64;
    let bits = f
        .bit_width
        .map(|w| (f.bit_offset, w, f.bitfield_unit_size_in(fields) as u32));
    Some((f.ty.clone(), off, bits))
}

fn struct_of_member_ty(obj_ty: &Type, is_arrow: bool) -> Option<Type> {
    if is_arrow {
        match obj_ty {
            Type::Ptr(q) => Some(q.base.clone()),
            Type::Array(q, _) => Some(q.base.clone()),
            other => Some(other.clone()),
        }
    } else {
        match obj_ty {
            Type::Ptr(q) => Some(q.base.clone()),
            other => Some(other.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum U32DivMagic {
    /// `q = (x * m) >> shift` (64-bit product, logical shift).
    Mul { m: u32, shift: u32 },
    /// `t = (x * m) >> 32; q = (t + ((x - t) >> 1)) >> (shift - 1)`.
    Add { m: u32, shift: u32 },
    /// Divisor > 2^31: quotient is 0 or 1 (`x >= d`).
    Cmp,
}

/// Find a 32-bit unsigned constant-division magic.  This is the classic
/// Granlund-Montgomery bound with the full `0..=u32::MAX` dividend range.
fn u32_div_magic(d: u32) -> U32DivMagic {
    if d > 0x8000_0000 {
        return U32DivMagic::Cmp;
    }
    let xmax = u32::MAX as u128;
    for s in 0u32..32 {
        let p = 1u128 << (32 + s);
        let m = p.div_ceil(d as u128);
        if m < (1u128 << 32) {
            let e = m * d as u128 - p;
            if e * xmax < p {
                return U32DivMagic::Mul {
                    m: m as u32,
                    shift: 32 + s,
                };
            }
        }
    }
    for s in 1u32..32 {
        let p = 1u128 << (32 + s);
        let m = p.div_ceil(d as u128);
        if ((1u128 << 32)..(1u128 << 33)).contains(&m) {
            let e = m * d as u128 - p;
            if e * xmax < p {
                return U32DivMagic::Add {
                    m: (m - (1u128 << 32)) as u32,
                    shift: s,
                };
            }
        }
    }
    U32DivMagic::Cmp
}

/// Find a magic for signed 32-bit division by `abs_d`, using the fact that
/// `|x| <= 2^31`: divide the absolute value with an unsigned 32-bit magic
/// (no add-correction is needed on this half range) and re-apply the sign.
fn s32_div_magic_abs(abs_d: u32) -> Option<(u32, u32)> {
    if abs_d < 2 {
        return None;
    }
    let xmax = 1u128 << 31;
    for s in 0u32..32 {
        let p = 1u128 << (32 + s);
        let m = p.div_ceil(abs_d as u128);
        if m < (1u128 << 32) {
            let e = m * abs_d as u128 - p;
            if e * xmax < p {
                return Some((m as u32, 32 + s));
            }
        }
    }
    None
}

/// 64-bit signed constant-division magic (absolute value).
/// 返回 (magic, shift) 使得 |q| = (|x| * magic) >> shift。
fn s64_div_magic_abs(abs_d: u64) -> Option<(u64, u32)> {
    if abs_d < 2 {
        return None;
    }
    let xmax = 1u128 << 63;
    for s in 0u64..32 {
        let p = 1u128 << (64 + s);
        let m = p.div_ceil(abs_d as u128);
        if m < (1u128 << 64) {
            let e = m * abs_d as u128 - p;
            if e * xmax < p {
                return Some((m as u64, (32 + s) as u32));
            }
        }
    }
    None
}

struct Lowerer<'a> {
    mir: MirFunction,
    f: &'a FuncDecl,
    ssa: &'a SsaFunction,
    func_names: &'a HashSet<String>,
    defined_funcs: &'a HashSet<String>,
    global_names: &'a HashSet<String>,
    volatile_globals: &'a HashSet<String>,
    func_params: &'a HashMap<String, Vec<Type>>,
    struct_defs: &'a HashMap<String, (Vec<crate::ast::Field>, bool)>,
    reachable: &'a HashSet<String>,
    local_slots: HashMap<String, u32>,
    param_types: HashMap<String, Type>,
    vregs: HashMap<String, HashMap<u32, Reg>>,
    cur_block: u32,
    next_edge: u32,
    va_reg_save_slot: Option<u32>,
    va_named_gp: u32,
    va_named_xmm: u32,
    va_overflow_disp: i64,
    frame_base: u8,
    sret_ptr: Option<Reg>,
    early_return: Option<(u32, Value)>,
    stop_block: bool,
    /// Function contains inline asm that may set DF (`std`), matching the
    /// legacy emitter's `asm_sets_direction` fact.
    sets_direction: bool,
}

impl<'a> Lowerer<'a> {
    fn emit(&mut self, kind: MirInstKind, span: &Span) {
        let inst = MirInst::new(kind, span.clone());
        self.mir.blocks[self.cur_block as usize].insts.push(inst);
    }

    fn emit_inst(&mut self, inst: MirInst) {
        self.mir.blocks[self.cur_block as usize].insts.push(inst);
    }

    fn emit_remat(&mut self, kind: MirInstKind, span: &Span, remat: RematKind) {
        self.emit_inst(MirInst::new(kind, span.clone()).with_remat(remat));
    }

    fn tmp_reg(&mut self, class: RegClass, width: u8) -> Reg {
        self.mir.new_vreg(class, width, None)
    }

    fn is_local_name(&self, name: &str) -> bool {
        self.ssa.original_locals.contains(name)
            || self.ssa.local_types.contains_key(name)
            || self.ssa.params.iter().any(|p| p.base == name)
            || self.param_types.contains_key(name)
    }

    fn is_volatile_name(&self, name: &str) -> bool {
        self.volatile_globals.contains(name)
            || self
                .ssa
                .local_quals
                .get(name)
                .is_some_and(|q| q.is_volatile())
            || self
                .ssa
                .param_quals
                .get(name)
                .is_some_and(|q| q.is_volatile())
    }

    fn var_has_vreg(&self, v: &crate::ssa::ir::SsaVar) -> bool {
        self.vregs
            .get(v.base.as_str())
            .is_some_and(|versions| versions.contains_key(&v.version))
    }

    fn local_type(&self, name: &str) -> Option<Type> {
        self.ssa
            .local_types
            .get(name)
            .cloned()
            .or_else(|| self.param_types.get(name).cloned())
    }

    fn local_slot_key(name: &str, ty: &Type) -> String {
        format!("{}\u{0}{:?}", name, ty)
    }

    fn local_slot_for(&mut self, name: &str) -> Option<u32> {
        let ty = self.local_type(name)?;
        let key = Self::local_slot_key(name, &ty);
        if let Some(&s) = self.local_slots.get(&key) {
            return Some(s);
        }
        let size = ty.size().max(1) as i64;
        let align = ty.align().max(1).next_power_of_two() as u64;
        let slot = self.mir.new_stack_slot(size, align, Some(name.to_string()));
        self.local_slots.insert(key, slot);
        self.mir.debug_slots.push((name.to_string(), ty, slot));
        Some(slot)
    }

    fn local_slot_for_ty(&mut self, name: &str, ty: &Type) -> Option<u32> {
        let key = Self::local_slot_key(name, ty);
        if let Some(&s) = self.local_slots.get(&key) {
            return Some(s);
        }
        // Aggregate SSA temps may have synthetic base names not present in
        // `original_locals`; they still need a stack backing slot.  Globals
        // and functions keep symbol addressing.
        let aggregate_temp = (aggregate_ty(ty) || is_128_ty(ty))
            && !self.global_names.contains(name)
            && !self.func_names.contains(name);
        if !self.is_local_name(name) && !aggregate_temp {
            return None;
        }
        let size = ty.size().max(1) as i64;
        let align = ty.align().max(1).next_power_of_two() as u64;
        let slot = self.mir.new_stack_slot(size, align, Some(name.to_string()));
        self.local_slots.insert(key, slot);
        self.mir
            .debug_slots
            .push((name.to_string(), ty.clone(), slot));
        Some(slot)
    }

    fn frame_addr(&mut self, slot: u32, span: &Span) -> Reg {
        let dst = self.tmp_reg(RegClass::Gp, 8);
        self.emit_remat(
            MirInstKind::FrameAddr {
                dst,
                slot,
                addend: 0,
            },
            span,
            RematKind::FrameAddr { slot, addend: 0 },
        );
        dst
    }

    fn sym_addr(&mut self, name: &str, is_func: bool, span: &Span) -> Reg {
        let dst = self.tmp_reg(RegClass::Gp, 8);
        self.emit_remat(
            MirInstKind::AddrOf {
                dst,
                sym: name.to_string(),
                is_func,
            },
            span,
            RematKind::Sym {
                name: name.to_string(),
                is_func,
            },
        );
        dst
    }

    fn object_addr_for_base(&mut self, base: &str, ty: &Type, span: &Span) -> Option<Reg> {
        let aggregate_temp = (aggregate_ty(ty) || is_128_ty(ty))
            && !self.global_names.contains(base)
            && !self.func_names.contains(base);
        if self.is_local_name(base) || aggregate_temp {
            let slot = self.local_slot_for_ty(base, ty)?;
            Some(self.frame_addr(slot, span))
        } else {
            let is_f = type_is_function(ty, base, self.func_names) || matches!(ty, Type::Func(..));
            Some(self.sym_addr(base, is_f, span))
        }
    }

    /// Emit a byte-exact aggregate copy between two memory addresses.
    fn copy_aggregate_between(
        &mut self,
        dst_base: Reg,
        dst_disp: i64,
        src_base: Reg,
        src_disp: i64,
        size: i64,
        span: &Span,
    ) {
        self.copy_aggregate_between_v(dst_base, dst_disp, src_base, src_disp, size, span, false);
    }

    fn copy_aggregate_between_v(
        &mut self,
        dst_base: Reg,
        dst_disp: i64,
        src_base: Reg,
        src_disp: i64,
        size: i64,
        span: &Span,
        volatile: bool,
    ) {
        if size > 128 {
            let ptr_ty = Type::Ptr(TyBox::new(QualType::new(Type::Void)));
            let adjust = |lw: &mut Self, base: Reg, disp: i64| -> Reg {
                if disp == 0 {
                    return base;
                }
                let r = lw.tmp_reg(RegClass::Gp, 8);
                lw.emit(
                    MirInstKind::Lea {
                        dst: r,
                        base,
                        index: None,
                        disp,
                        width: 8,
                    },
                    span,
                );
                r
            };
            let dst = adjust(self, dst_base, dst_disp);
            let src = adjust(self, src_base, src_disp);
            self.emit(
                MirInstKind::CallRaw {
                    dst: None,
                    direct: Some("memcpy".to_string()),
                    indirect: None,
                    args: vec![
                        (Value::Reg(dst), ptr_ty.clone()),
                        (Value::Reg(src), ptr_ty),
                        (Value::Imm(size), Type::ULong),
                    ],
                    ret_ty: Type::Void,
                    is_variadic: false,
                },
                span,
            );
            return;
        }
        let mut off = 0i64;
        // 16-byte chunks use one unaligned SSE move pair instead of two GP
        // 64-bit load/store pairs.  movdqu has no alignment requirement, so
        // this is safe for arbitrary aggregate alignment.
        while off + 16 <= size {
            let tmp = self.tmp_reg(RegClass::Xmm, 16);
            self.emit(
                MirInstKind::Load {
                    dst: tmp,
                    base: src_base,
                    index: None,
                    disp: src_disp + off,
                    width: 16,
                    signed: false,
                    volatile,
                },
                span,
            );
            self.emit(
                MirInstKind::Store {
                    base: dst_base,
                    index: None,
                    disp: dst_disp + off,
                    src: Value::Reg(tmp),
                    width: 16,
                    volatile,
                },
                span,
            );
            off += 16;
        }
        for (w, _) in [(8i64, ()), (4, ()), (2, ()), (1, ())] {
            while off + w <= size {
                let tmp = self.tmp_reg(RegClass::Gp, w as u8);
                self.emit(
                    MirInstKind::Load {
                        dst: tmp,
                        base: src_base,
                        index: None,
                        disp: src_disp + off,
                        width: w as u8,
                        signed: false,
                        volatile,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: dst_base,
                        index: None,
                        disp: dst_disp + off,
                        src: Value::Reg(tmp),
                        width: w as u8,
                        volatile,
                    },
                    span,
                );
                off += w;
            }
        }
    }

    /// Store the low `len` bytes of a GP register into memory at `[base+disp]`.
    /// Handles the odd object sizes emitted by SysV register classes.
    fn store_gp_reg_to_mem(
        &mut self,
        src: Reg,
        base: Reg,
        disp: i64,
        len: u8,
        span: &Span,
    ) -> Option<()> {
        if matches!(len, 1 | 2 | 4 | 8) {
            self.emit(
                MirInstKind::Store {
                    base,
                    index: None,
                    disp,
                    src: Value::Reg(src),
                    width: len,
                    volatile: false,
                },
                span,
            );
            return Some(());
        }
        if len == 0 || len > 8 {
            return None;
        }
        let tmp = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: tmp,
                src: Value::Reg(src),
                width: 8,
            },
            span,
        );
        let mut off = 0i64;
        let mut rem = len;
        for w in [4u8, 2, 1] {
            if rem >= w {
                self.emit(
                    MirInstKind::Store {
                        base,
                        index: None,
                        disp: disp + off,
                        src: Value::Reg(tmp),
                        width: w,
                        volatile: false,
                    },
                    span,
                );
                off += w as i64;
                rem -= w;
                if rem > 0 {
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Shr,
                            dst: tmp,
                            count: Value::Imm((w as i64) * 8),
                            width: 8,
                        },
                        span,
                    );
                }
            }
        }
        Some(())
    }

    fn aggregate_operand_addr(&mut self, op: &Operand, ty: &Type, span: &Span) -> Option<Reg> {
        match op {
            Operand::Var(v) => {
                if matches!(v.ty, Type::Ptr(_)) {
                    return self.vreg_for_var(v);
                }
                let base = v.base.clone();
                let vty = if aggregate_ty(&v.ty) { v.ty.clone() } else { ty.clone() };
                self.object_addr_for_base(&base, &vty, span)
            },
            Operand::SymAddr(n, _) => Some(self.sym_addr(n, false, span)),
            _ => self.operand_as_address(op, span),
        }
    }

    fn aggregate_dest_addr(&mut self, dest: &SsaVar, ty: &Type, span: &Span) -> Option<Reg> {
        let dty = if aggregate_ty(&dest.ty) {
            dest.ty.clone()
        } else {
            ty.clone()
        };
        let slot = self.local_slot_for_ty(&dest.base, &dty)?;
        Some(self.frame_addr(slot, span))
    }

    fn vreg_for_var(&mut self, v: &SsaVar) -> Option<Reg> {
        if let Some(versions) = self.vregs.get(v.base.as_str()) {
            if let Some(&r) = versions.get(&v.version) {
                return Some(r);
            }
        }
        let sc = scalar_of(&v.ty)?;
        let class = if sc.is_float { RegClass::Xmm } else { RegClass::Gp };
        let r = self.mir.new_vreg(class, sc.width, Some(v.ty.clone()));
        if let Some(info) = self.mir.vregs.get_mut(match r {
            Reg::Virt(i) => i as usize,
            _ => return Some(r),
        }) {
            info.debug_name = Some(v.base.clone());
        }
        self.vregs
            .entry(v.base.clone())
            .or_default()
            .insert(v.version, r);
        Some(r)
    }

    fn dest_vreg(&mut self, dest: &SsaVar) -> Option<Reg> {
        self.vreg_for_var(dest)
    }

    fn materialize_imm(&mut self, v: i64, sc: Scalar, span: &Span) -> Reg {
        let class = if sc.is_float { RegClass::Xmm } else { RegClass::Gp };
        let width = sc.width;
        let r = self.tmp_reg(class, width);
        if sc.is_float {
            let bits = if sc.width == 4 {
                (v as f32).to_bits() as u64
            } else {
                (v as f64).to_bits()
            };
            self.emit_remat(
                MirInstKind::FloatConst {
                    dst: r,
                    bits,
                    width: sc.width,
                },
                span,
                RematKind::Float {
                    bits,
                    width: sc.width,
                },
            );
        } else {
            let val = norm_imm(v as i128, sc);
            self.emit_remat(
                MirInstKind::Mov {
                    dst: r,
                    src: Value::Imm(val),
                    width: sc.width.max(4),
                },
                span,
                RematKind::Imm(val),
            );
        }
        r
    }

    fn imm_value(&mut self, v: i64, sc: Scalar, span: &Span) -> Value {
        if sc.is_float {
            return Value::Reg(self.materialize_imm(v, sc, span));
        }
        let val = norm_imm(v as i128, sc);
        if sc.width <= 4 || (val >= i32::MIN as i64 && val <= i32::MAX as i64) {
            Value::Imm(val)
        } else {
            Value::Reg(self.materialize_imm(val, sc, span))
        }
    }

    fn lower_operand_value(
        &mut self,
        op: &Operand,
        expected: Option<Scalar>,
        span: &Span,
    ) -> Option<Value> {
        // `_Bool` is a value-normalising conversion (v != 0), not a width
        // conversion. Leave the source in its own type and let coerce_value
        // perform the normalisation.
        let expected_raw = expected;
        let expected = expected.filter(|s| !s.is_bool);
        match op {
            Operand::Var(v) => {
                if matches!(v.ty, Type::Complex(_) | Type::Imaginary(_)) {
                    if let Some(exp) = expected_raw {
                        let base = v.base.clone();
                        let ty = v.ty.clone();
                        let addr = self.object_addr_for_base(&base, &ty, span)?;
                        if let Type::Complex(q) = &ty {
                            return self.complex_to_scalar_value(addr, &q.base, exp, span);
                        }
                        if let Type::Imaginary(q) = &ty {
                            return self.imaginary_to_scalar_value(addr, &q.base, exp, span);
                        }
                    }
                }
                if matches!(v.ty, Type::LongDouble) {
                    if let Some(exp) = expected_raw {
                        let base = v.base.clone();
                        let ty = v.ty.clone();
                        let addr = self.object_addr_for_base(&base, &ty, span)?;
                        return self.ld_addr_to_scalar_value(addr, exp, span);
                    }
                }
                if matches!(v.ty, Type::Array(_, _)) && !self.var_has_vreg(v) {
                    // Arrays decay to the address of their backing object,
                    // including synthetic aggregate temporaries such as a
                    // `?:` selecting between two string literals which have
                    // no scalar vreg definition of their own.
                    let base = v.base.clone();
                    let ty = v.ty.clone();
                    let r = self.object_addr_for_base(&base, &ty, span)?;
                    return Some(Value::Reg(r));
                }
                if scalar_of(&v.ty).is_some() {
                    if let Some(exp) = expected {
                        let own = scalar_of(&v.ty)?;
                        // 宽度不同都要转换：整数是提升，浮点是 float↔double
                        // （`f == 30.0` 的常用算术转换必须发 cvtss2sd，否则
                        // 拿 float 位型去和 double 比较，结果恒假）。
                        if own.is_float != exp.is_float || own.width != exp.width {
                            // Materialise then convert to the expected common
                            // operation type (integer promotions / ABI width).
                            let r = self.vreg_for_var(v)?;
                            let converted = self.convert_value(Value::Reg(r), own, exp, span)?;
                            return Some(converted);
                        }
                    }
                    Some(Value::Reg(self.vreg_for_var(v)?))
                } else if matches!(
                    v.ty,
                    Type::Array(_, _)
                        | Type::Struct(_, _, _, _, _)
                        | Type::Union(_, _, _, _, _)
                        | Type::Vector(_, _)
                        | Type::LongDouble
                        | Type::Complex(_)
                        | Type::Imaginary(_)
                ) {
                    let base = v.base.clone();
                    let ty = v.ty.clone();
                    let r = self.object_addr_for_base(&base, &ty, span)?;
                    Some(Value::Reg(r))
                } else {
                    None
                }
            },
            Operand::Int(v) => {
                let sc = expected
                    .or_else(|| self.ssa.const_int_ty(*v).and_then(|t| scalar_of(&t)))
                    .unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 4,
                        signed: true,
                    });
                if sc.is_float {
                    if sc.width == 4 {
                        let bits = (*v as f32).to_bits() as u64;
                        let r = self.tmp_reg(RegClass::Xmm, 4);
                        self.emit_remat(
                            MirInstKind::FloatConst {
                                dst: r,
                                bits,
                                width: 4,
                            },
                            span,
                            RematKind::Float { bits, width: 4 },
                        );
                        Some(Value::Reg(r))
                    } else {
                        let bits = (*v as f64).to_bits();
                        let r = self.tmp_reg(RegClass::Xmm, 8);
                        self.emit_remat(
                            MirInstKind::FloatConst {
                                dst: r,
                                bits,
                                width: 8,
                            },
                            span,
                            RematKind::Float { bits, width: 8 },
                        );
                        Some(Value::Reg(r))
                    }
                } else {
                    Some(self.imm_value(*v as i64, sc, span))
                }
            },
            Operand::IntTy(v, ty) => {
                // 与 `Operand::Int` 同口径：共同运算类型是浮点时，整型常量要
                // 直接物化成该浮点宽度的常量。
                let sc = match expected {
                    Some(e) if e.is_float => e,
                    _ => scalar_of(ty).or(expected).unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 4,
                        signed: true,
                    }),
                };
                if sc.is_float {
                    let fv = *v as f64;
                    let bits = if sc.width == 4 {
                        (fv as f32).to_bits() as u64
                    } else {
                        fv.to_bits()
                    };
                    let r = self.tmp_reg(RegClass::Xmm, sc.width);
                    self.emit_remat(
                        MirInstKind::FloatConst {
                            dst: r,
                            bits,
                            width: sc.width,
                        },
                        span,
                        RematKind::Float {
                            bits,
                            width: sc.width,
                        },
                    );
                    Some(Value::Reg(r))
                } else {
                    let sc2 = scalar_of(ty).unwrap_or(sc);
                    Some(self.imm_value(*v as i64, sc2, span))
                }
            },
            Operand::Float(c, ty) => {
                if matches!(ty, Type::LongDouble) {
                    let exp = expected_raw?;
                    let addr = self.write_ld_const(*c, span)?;
                    return self.ld_addr_to_scalar_value(addr, exp, span);
                }
                let own = scalar_of(ty)?;
                if !own.is_float {
                    return None;
                }
                // 常量按**共同运算类型**物化：`d == 30.0f` 的 30.0f 必须发成
                // double，否则比较用 8 字节却只初始化了低 4 字节。
                let sc = match expected {
                    Some(e) if e.is_float => e,
                    _ => own,
                };
                let bits = if sc.width == 4 {
                    (c.as_f64() as f32).to_bits() as u64
                } else {
                    c.as_f64().to_bits()
                };
                let dst = self.tmp_reg(RegClass::Xmm, sc.width);
                self.emit_remat(
                    MirInstKind::FloatConst {
                        dst,
                        bits,
                        width: sc.width,
                    },
                    span,
                    RematKind::Float {
                        bits,
                        width: sc.width,
                    },
                );
                Some(Value::Reg(dst))
            },
            Operand::Str(data, _ty) => {
                let dst = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::StringAddr {
                        dst,
                        data: data.clone(),
                    },
                    span,
                );
                Some(Value::Reg(dst))
            },
            Operand::SymAddr(name, ty) => {
                if self.is_local_name(name) {
                    if matches!(ty, Type::Complex(_) | Type::Imaginary(_)) {
                        if let Some(exp) = expected_raw {
                            let slot = self.local_slot_for_ty(name, ty)?;
                            let addr = self.frame_addr(slot, span);
                            if let Type::Complex(q) = ty {
                                return self.complex_to_scalar_value(addr, &q.base, exp, span);
                            }
                            if let Type::Imaginary(q) = ty {
                                return self.imaginary_to_scalar_value(addr, &q.base, exp, span);
                            }
                        }
                    }
                    if matches!(ty, Type::LongDouble) {
                        if let Some(exp) = expected_raw {
                            let slot = self.local_slot_for_ty(name, ty)?;
                            let addr = self.frame_addr(slot, span);
                            return self.ld_addr_to_scalar_value(addr, exp, span);
                        }
                    }
                    if matches!(
                        ty,
                        Type::Array(..)
                            | Type::Struct(..)
                            | Type::Union(..)
                            | Type::Vector(..)
                            | Type::LongDouble
                            | Type::Complex(_)
                            | Type::Imaginary(_)
                    ) {
                        let slot = self.local_slot_for_ty(name, ty)?;
                        return Some(Value::Reg(self.frame_addr(slot, span)));
                    }
                    let sc = scalar_of(ty).or(expected).unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    });
                    let slot = self.local_slot_for_ty(name, ty)?;
                    let addr = self.frame_addr(slot, span);
                    if sc.is_float {
                        let dst = self.tmp_reg(RegClass::Xmm, sc.width);
                        self.emit(
                            MirInstKind::Load {
                                dst,
                                base: addr,
                                index: None,
                                disp: 0,
                                width: sc.width,
                                signed: false,
                                volatile: self.is_volatile_name(name)
                                    || crate::ast::type_has_volatile(ty),
                            },
                            span,
                        );
                        return Some(Value::Reg(dst));
                    }
                    let dst = self.tmp_reg(RegClass::Gp, sc.width);
                    self.emit(
                        MirInstKind::Load {
                            dst,
                            base: addr,
                            index: None,
                            disp: 0,
                            width: sc.width,
                            signed: sc.signed,
                            volatile: self.is_volatile_name(name)
                                || crate::ast::type_has_volatile(ty),
                        },
                        span,
                    );
                    return Some(Value::Reg(dst));
                }
                if matches!(ty, Type::Func(..)) || matches!(ty, Type::Array(_, _)) {
                    let r = self.sym_addr(name, matches!(ty, Type::Func(..)), span);
                    Some(Value::Reg(r))
                } else if matches!(ty, Type::Complex(_) | Type::Imaginary(_)) {
                    if let Some(exp) = expected_raw {
                        let addr = self.sym_addr(name, false, span);
                        if let Type::Complex(q) = ty {
                            self.complex_to_scalar_value(addr, &q.base, exp, span)
                        } else if let Type::Imaginary(q) = ty {
                            self.imaginary_to_scalar_value(addr, &q.base, exp, span)
                        } else {
                            None
                        }
                    } else {
                        let r = self.sym_addr(name, false, span);
                        Some(Value::Reg(r))
                    }
                } else if matches!(ty, Type::LongDouble) {
                    if let Some(exp) = expected_raw {
                        let addr = self.sym_addr(name, false, span);
                        self.ld_addr_to_scalar_value(addr, exp, span)
                    } else {
                        let r = self.sym_addr(name, false, span);
                        Some(Value::Reg(r))
                    }
                } else if matches!(
                    ty,
                    Type::Struct(..)
                        | Type::Union(..)
                        | Type::Vector(..)
                        | Type::LongDouble
                        | Type::Complex(_)
                        | Type::Imaginary(_)
                ) {
                    let r = self.sym_addr(name, false, span);
                    Some(Value::Reg(r))
                } else {
                    let sc = scalar_of(ty).or(expected).unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    });
                    let addr = self.sym_addr(name, false, span);
                    if sc.is_float {
                        let dst = self.tmp_reg(RegClass::Xmm, sc.width);
                        self.emit(
                            MirInstKind::Load {
                                dst,
                                base: addr,
                                index: None,
                                disp: 0,
                                width: sc.width,
                                signed: false,
                                volatile: self.is_volatile_name(name)
                                    || crate::ast::type_has_volatile(ty),
                            },
                            span,
                        );
                        return Some(Value::Reg(dst));
                    }
                    let dst = self.tmp_reg(RegClass::Gp, sc.width);
                    self.emit(
                        MirInstKind::Load {
                            dst,
                            base: addr,
                            index: None,
                            disp: 0,
                            width: sc.width,
                            signed: sc.signed,
                            volatile: self.is_volatile_name(name)
                                || crate::ast::type_has_volatile(ty),
                        },
                        span,
                    );
                    Some(Value::Reg(dst))
                }
            },
            Operand::FnAddr(name, _ty) => {
                let r = self.sym_addr(name, true, span);
                Some(Value::Reg(r))
            },
            Operand::Call(_) | Operand::Phi(_) | Operand::Void => None,
        }
    }

    fn lower_value_for_type(&mut self, op: &Operand, ty: &Type, span: &Span) -> Option<Value> {
        if matches!(ty, Type::LongDouble) {
            let addr = self.long_double_value_addr(op, span)?;
            return Some(Value::Reg(addr));
        }
        if matches!(ty, Type::Complex(_) | Type::Imaginary(_)) {
            let addr = self.value_addr_for_type(op, ty, span)?;
            return Some(Value::Reg(addr));
        }
        if let Some(sc) = scalar_of(ty) {
            // Returning/casting a 128-bit value into a scalar target truncates
            // to the low part (SysV returns __int128 in rax:rdx, so the low
            // 64-bit half is what a 64-bit return consumes).
            if operand_type(op).is_some_and(|t| is_128_ty(&t)) && !sc.is_float {
                let (lo, hi) = self.read_u128_operand(op, span)?;
                if sc.is_bool {
                    let tmp = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: tmp,
                            src: Value::Reg(lo),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Or,
                            dst: tmp,
                            src: Value::Reg(hi),
                            width: 8,
                        },
                        span,
                    );
                    let dst = self.tmp_reg(RegClass::Gp, 1);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst,
                            lhs: Value::Reg(tmp),
                            rhs: Value::Imm(0),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                    return Some(Value::Reg(dst));
                }
                return Some(Value::Reg(lo));
            }
            let v = self.lower_operand_value(op, Some(sc), span)?;
            return Some(self.coerce_value(v, op, sc, span));
        }
        if aggregate_ty(ty) {
            if let Some(Operand::Var(v)) = Some(op) {
                if let Some(r) = self.object_addr_for_base(&v.base, &v.ty, span) {
                    return Some(Value::Reg(r));
                }
            }
            if let Operand::SymAddr(n, _) | Operand::FnAddr(n, _) = op {
                return Some(Value::Reg(self.sym_addr(n, matches!(op, Operand::FnAddr(..)), span)));
            }
        }
        None
    }

    fn coerce_value(&mut self, v: Value, op: &Operand, to: Scalar, span: &Span) -> Value {
        if to.is_bool {
            let src_sc = match op {
                Operand::Var(v) => scalar_of(&v.ty),
                Operand::IntTy(_, t) => scalar_of(t),
                Operand::Float(_, t) => scalar_of(t),
                Operand::SymAddr(_, t) => scalar_of(t),
                Operand::FnAddr(..) => Some(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                }),
                Operand::Str(_, _) => Some(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                }),
                Operand::Int(_) => self.operand_type_hint(op).and_then(|t| scalar_of(&t)),
                _ => None,
            }
            .unwrap_or(Scalar {
                is_bool: false,
                is_float: false,
                width: 4,
                signed: true,
            });
            match v {
                Value::Imm(x) => {
                    return Value::Imm(if x != 0 { 1 } else { 0 });
                },
                Value::Reg(r) => {
                    let zero = if src_sc.is_float {
                        Value::Reg(self.materialize_imm(0, src_sc, span))
                    } else {
                        Value::Imm(0)
                    };
                    let dst = self.tmp_reg(RegClass::Gp, 1);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst,
                            lhs: Value::Reg(r),
                            rhs: zero,
                            width: src_sc.width,
                            signed: src_sc.signed,
                            is_float: src_sc.is_float,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                    return Value::Reg(dst);
                },
            }
        }
        let from = match op {
            Operand::Var(v) => scalar_of(&v.ty),
            Operand::IntTy(_, t) => scalar_of(t),
            Operand::Float(_, t) => scalar_of(t),
            Operand::SymAddr(_, t) => scalar_of(t),
            Operand::FnAddr(..) => Some(Scalar {
                is_bool: false,
                is_float: false,
                width: 8,
                signed: false,
            }),
            Operand::Str(_, _) => Some(Scalar {
                is_bool: false,
                is_float: false,
                width: 8,
                signed: false,
            }),
            // Untyped integer literals were already normalised against the
            // expected scalar by `lower_operand_value`; do not reinterpret
            // them as 32-bit here (that would truncate 64-bit literals).
            Operand::Int(_) => return v,
            _ => None,
        };
        let Some(from) = from else { return v };
        if !from.is_float && !to.is_float && from.width == to.width && from.signed == to.signed {
            return v;
        }
        if from.is_float == to.is_float && from.width == to.width && from.signed == to.signed {
            return v;
        }
        if let Value::Reg(r) = &v {
            let target_class = if to.is_float { RegClass::Xmm } else { RegClass::Gp };
            if self.mir.vreg_class(*r) == target_class
                && self.mir.vreg_width(*r) == to.width
                && (from.is_float != to.is_float || from.width != to.width)
            {
                return v;
            }
        }
        // Constants can be normalised directly without instructions.
        if let Value::Imm(x) = v {
            if !to.is_float {
                return Value::Imm(norm_imm(x as i128, to));
            }
        }
        let orig = v.clone();
        match self.convert_value(v, from, to, span) {
            Some(cv) => cv,
            None => orig,
        }
    }

    fn convert_value(&mut self, v: Value, from: Scalar, to: Scalar, span: &Span) -> Option<Value> {
        if from.is_float == to.is_float
            && from.width == to.width
            && (from.is_float || from.signed == to.signed)
        {
            return Some(v);
        }
        if from.is_float && !to.is_float && !to.signed && to.width == 8 {
            let src = match v {
                Value::Reg(r) => r,
                Value::Imm(x) => {
                    let t = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: t,
                            src: Value::Imm(x),
                            width: 8,
                        },
                        span,
                    );
                    t
                },
            };
            let dst = self.tmp_reg(RegClass::Gp, 8);
            self.emit_float_to_u64(dst, src, from.width, span);
            return Some(Value::Reg(dst));
        }
        if !from.is_float && !from.signed && from.width == 8 && to.is_float {
            let src = match v {
                Value::Reg(r) => r,
                Value::Imm(x) => {
                    let t = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: t,
                            src: Value::Imm(norm_imm(x as i128, from)),
                            width: 8,
                        },
                        span,
                    );
                    t
                },
            };
            let dst = self.tmp_reg(RegClass::Xmm, to.width);
            self.emit_u64_to_float(dst, src, to.width, span);
            return Some(Value::Reg(dst));
        }
        if !from.is_float && !from.signed && from.width <= 4 && to.is_float {
            // Zero-extend to a signed 64-bit value first so cvtsi2sd sees a
            // non-negative signed operand for 2^31..2^32-1.
            let wide = Scalar {
                is_bool: false,
                is_float: false,
                width: 8,
                signed: true,
            };
            let tmp = self.tmp_reg(RegClass::Gp, 8);
            let src = match v.clone() {
                Value::Imm(x) => {
                    let r = self.tmp_reg(RegClass::Gp, from.width.max(4));
                    self.emit(
                        MirInstKind::Mov {
                            dst: r,
                            src: Value::Imm(norm_imm(x as i128, from)),
                            width: from.width.max(4),
                        },
                        span,
                    );
                    Value::Reg(r)
                },
                other => other,
            };
            self.emit(
                MirInstKind::Convert {
                    dst: tmp,
                    src,
                    from: from.cvt(),
                    to: wide.cvt(),
                },
                span,
            );
            return self.convert_value(Value::Reg(tmp), wide, to, span);
        }
        let dst_class = if to.is_float { RegClass::Xmm } else { RegClass::Gp };
        let dst = self.tmp_reg(dst_class, to.width);
        let src = match v {
            Value::Imm(x) => {
                if from.is_float {
                    return None;
                }
                let tmp = self.tmp_reg(RegClass::Gp, from.width.max(4));
                self.emit(
                    MirInstKind::Mov {
                        dst: tmp,
                        src: Value::Imm(norm_imm(x as i128, from)),
                        width: from.width.max(4),
                    },
                    span,
                );
                Value::Reg(tmp)
            },
            other => other,
        };
        self.emit(
            MirInstKind::Convert {
                dst,
                src,
                from: from.cvt(),
                to: to.cvt(),
            },
            span,
        );
        Some(Value::Reg(dst))
    }

    fn operand_as_address(&mut self, op: &Operand, span: &Span) -> Option<Reg> {
        match op {
            Operand::Var(v) => {
                let is_named_object =
                    self.is_local_name(&v.base) || self.global_names.contains(&v.base);
                if matches!(v.ty, Type::Ptr(_)) {
                    Some(self.vreg_for_var(v)?)
                } else if is_named_object && (aggregate_ty(&v.ty) || self.is_local_name(&v.base)) {
                    let base = v.base.clone();
                    let ty = v.ty.clone();
                    self.object_addr_for_base(&base, &ty, span)
                } else if matches!(v.ty, Type::Array(..)) {
                    Some(self.vreg_for_var(v)?)
                } else {
                    None
                }
            },
            Operand::SymAddr(n, ty) if self.is_local_name(n) => {
                if matches!(
                    ty,
                    Type::Array(..)
                        | Type::Struct(..)
                        | Type::Union(..)
                        | Type::Vector(..)
                        | Type::LongDouble
                        | Type::Complex(_)
                        | Type::Imaginary(_)
                ) {
                    let slot = self.local_slot_for_ty(n, ty)?;
                    Some(self.frame_addr(slot, span))
                } else {
                    match self.lower_operand_value(
                        op,
                        Some(Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 8,
                            signed: false,
                        }),
                        span,
                    )? {
                        Value::Reg(r) => Some(r),
                        Value::Imm(x) => Some(self.materialize_imm(
                            x,
                            Scalar {
                                is_bool: false,
                                is_float: false,
                                width: 8,
                                signed: false,
                            },
                            span,
                        )),
                    }
                }
            },
            Operand::SymAddr(n, ty)
                if matches!(
                    ty,
                    Type::Array(..)
                        | Type::Func(..)
                        | Type::Struct(..)
                        | Type::Union(..)
                        | Type::Vector(..)
                        | Type::LongDouble
                        | Type::Complex(_)
                        | Type::Imaginary(_)
                ) =>
            {
                Some(self.sym_addr(n, matches!(ty, Type::Func(..)), span))
            },
            Operand::SymAddr(_, _) => {
                // Scalar/pointer file-scope object used as a pointer value:
                // read the object's value (not its address).
                match self.lower_operand_value(
                    op,
                    Some(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    }),
                    span,
                )? {
                    Value::Reg(r) => Some(r),
                    Value::Imm(x) => Some(self.materialize_imm(
                        x,
                        Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 8,
                            signed: false,
                        },
                        span,
                    )),
                }
            },
            Operand::FnAddr(n, _) => Some(self.sym_addr(n, true, span)),
            _ => match self.lower_operand_value(op, None, span)? {
                Value::Reg(r) => Some(r),
                Value::Imm(x) => Some(self.materialize_imm(
                    x,
                    Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    },
                    span,
                )),
            },
        }
    }

    fn pointee_type_of_operand(op: &Operand) -> Option<Type> {
        match op {
            Operand::Var(v) => match &v.ty {
                Type::Ptr(q) => Some(q.base.clone()),
                Type::Array(q, _) => Some(q.base.clone()),
                _ => Some(v.ty.clone()),
            },
            Operand::SymAddr(_, ty) => match ty {
                Type::Ptr(q) => Some(q.base.clone()),
                Type::Array(q, _) => Some(q.base.clone()),
                other => Some(other.clone()),
            },
            Operand::FnAddr(_, ty) => Some(Type::Ptr(TyBox::new(QualType::new(ty.clone())))),
            _ => None,
        }
    }

    /// A constant index outside a complete array object is undefined
    /// behaviour.  The legacy emitter keeps the surrounding frame layout, so
    /// let it handle such functions rather than inventing observable stack
    /// reads in MIR (which would also make optimisation levels diverge).
    fn static_index_out_of_bounds(arr: &Operand, idx: &Operand) -> bool {
        let n = match arr {
            Operand::Var(v) => match &v.ty {
                Type::Array(_, ArraySize::Const(n)) if *n > 0 => *n as i128,
                _ => return false,
            },
            Operand::SymAddr(_, Type::Array(_, ArraySize::Const(n))) if *n > 0 => *n as i128,
            _ => return false,
        };
        match idx {
            Operand::Int(v) => *v < 0 || *v >= n,
            _ => false,
        }
    }

    fn array_base_addr(&mut self, arr: &Operand, span: &Span) -> Option<Reg> {
        match arr {
            Operand::Var(v)
                if matches!(v.ty, Type::Array(_, _) | Type::Vector(_, _))
                    && !self.var_has_vreg(v) =>
            {
                let base = v.base.clone();
                let ty = v.ty.clone();
                self.object_addr_for_base(&base, &ty, span)
            },
            Operand::SymAddr(n, Type::Array(..) | Type::Vector(..)) => {
                Some(self.sym_addr(n, false, span))
            },
            _ => self.operand_as_address_or_value_reg(arr, span),
        }
    }

    fn operand_as_address_or_value_reg(&mut self, op: &Operand, span: &Span) -> Option<Reg> {
        if let Operand::Var(v) = op {
            if matches!(v.ty, Type::Ptr(_)) {
                return self.vreg_for_var(v);
            }
        }
        match self.lower_operand_value(
            op,
            Some(Scalar {
                is_bool: false,
                is_float: false,
                width: 8,
                signed: false,
            }),
            span,
        )? {
            Value::Reg(r) => Some(r),
            Value::Imm(x) => Some(self.materialize_imm(
                x,
                Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                },
                span,
            )),
        }
    }

    fn scale_index_to_i64(&mut self, idx: &Operand, span: &Span) -> Option<Value> {
        let sc = operand_type(idx).and_then(|t| scalar_of(&t));
        let v = self.lower_operand_value(idx, sc, span)?;
        let Some(sc) = sc else {
            // Untyped constant: integer value already canonical.
            return Some(v);
        };
        if sc.is_float {
            return None;
        }
        let wide = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: sc.signed,
        };
        if let Value::Imm(x) = v {
            return Some(Value::Imm(norm_imm(x as i128, wide)));
        }
        if sc.width < 8 {
            let r = self.convert_value(v, sc, wide, span)?;
            return Some(r);
        }
        Some(v)
    }

    fn valid_index_reg(&self, r: Reg) -> bool {
        self.mir.vreg_class(r) == RegClass::Gp
            && !matches!(r, Reg::Phys(p) if p.class == RegClass::Gp && p.num == 4)
    }

    fn disp_fits_i32(d: i64) -> bool {
        d >= i32::MIN as i64 && d <= i32::MAX as i64
    }

    /// Convert an already-widened index value plus element scale into an x86
    /// SIB `(index, scale)` / constant displacement pair.  None means the
    /// selector must fall back to materialising the scaled index.
    fn mem_index_from_value(&self, v: &Value, scale: i64) -> Option<(Option<(Reg, u8)>, i64)> {
        if scale <= 0 {
            return None;
        }
        match v {
            Value::Imm(x) => {
                let d = x.wrapping_mul(scale);
                Self::disp_fits_i32(d).then_some((None, d))
            },
            Value::Reg(r) => {
                if !self.valid_index_reg(*r) {
                    return None;
                }
                if scale == 1 {
                    Some((Some((*r, 1)), 0))
                } else if matches!(scale, 2 | 4 | 8) {
                    Some((Some((*r, scale as u8)), 0))
                } else {
                    None
                }
            },
        }
    }

    fn scaled_index_value(&mut self, v: Value, scale: i64, span: &Span) -> Option<Value> {
        if scale == 1 {
            return Some(v);
        }
        if let Value::Imm(x) = v {
            return Some(Value::Imm(x.wrapping_mul(scale)));
        }
        let Some(Reg::Virt(_)) = v.reg() else {
            // Physical index is already in a register.
            return Some(v);
        };
        let r = v.reg().unwrap();
        let tmp = self.tmp_reg(RegClass::Gp, 8);
        if scale == 2 && self.valid_index_reg(r) {
            // r*2 in one LEA instead of the two-address Mov+Shl pair.
            self.emit(
                MirInstKind::Lea {
                    dst: tmp,
                    base: r,
                    index: Some((r, 1)),
                    disp: 0,
                    width: 8,
                },
                span,
            );
            return Some(Value::Reg(tmp));
        }
        self.emit(
            MirInstKind::Mov {
                dst: tmp,
                src: Value::Reg(r),
                width: 8,
            },
            span,
        );
        if scale > 0 && (scale as u64).is_power_of_two() {
            let sh = (scale as u64).trailing_zeros() as i64;
            self.emit(
                MirInstKind::Shift {
                    op: ShiftOp::Shl,
                    dst: tmp,
                    count: Value::Imm(sh),
                    width: 8,
                },
                span,
            );
        } else {
            self.emit(
                MirInstKind::Imul {
                    dst: tmp,
                    src: Value::Imm(scale),
                    width: 8,
                },
                span,
            );
        }
        Some(Value::Reg(tmp))
    }

    fn emit_scaled_index(&mut self, idx: &Operand, scale: i64, span: &Span) -> Option<Value> {
        let v = self.scale_index_to_i64(idx, span)?;
        self.scaled_index_value(v, scale, span)
    }

    /// Safe LEA/address selection helper: one instruction for base+offset when
    /// the offset is an i32 immediate or a legal GP index.
    fn add_reg_values(&mut self, base: Reg, offset: Value, span: &Span) -> Reg {
        if matches!(offset, Value::Imm(0)) {
            return base;
        }
        let dst = self.tmp_reg(RegClass::Gp, 8);
        if self.mir.vreg_class(base) == RegClass::Gp {
            let lea = match &offset {
                Value::Imm(x) if Self::disp_fits_i32(*x) => Some((None, *x)),
                Value::Reg(r) if self.valid_index_reg(*r) => Some((Some((*r, 1)), 0)),
                _ => None,
            };
            if let Some((index, disp)) = lea {
                self.emit(
                    MirInstKind::Lea {
                        dst,
                        base,
                        index,
                        disp,
                        width: 8,
                    },
                    span,
                );
                return dst;
            }
        }
        self.emit(
            MirInstKind::Mov {
                dst,
                src: Value::Reg(base),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst,
                src: offset,
                width: 8,
            },
            span,
        );
        dst
    }

    /// Lower 32-bit integer division/modulo by a constant without `idiv`.
    /// Returns false for the cases intentionally left to the generic path
    /// (zero divisor, unsupported width, or a signed magic that could not be
    /// proven on the full `[-2^31, 2^31-1]` range).
    fn emit_const_divmod_32(
        &mut self,
        dst: Reg,
        lhs: Value,
        d_imm: i64,
        signed: bool,
        is_mod: bool,
        span: &Span,
    ) -> bool {
        let lhs_reg = match lhs {
            Value::Reg(r) => r,
            Value::Imm(x) => {
                let r = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: r,
                        src: Value::Imm(x),
                        width: 4,
                    },
                    span,
                );
                r
            },
        };
        let lhs_val = Value::Reg(lhs_reg);
        let emit_mod_tail = |this: &mut Self, q64: Reg, d: i64| {
            let q32 = this.tmp_reg(RegClass::Gp, 4);
            this.emit(
                MirInstKind::Mov {
                    dst: q32,
                    src: Value::Reg(q64),
                    width: 4,
                },
                span,
            );
            let prod = this.tmp_reg(RegClass::Gp, 4);
            this.emit(
                MirInstKind::Mov {
                    dst: prod,
                    src: Value::Reg(q32),
                    width: 4,
                },
                span,
            );
            this.emit(
                MirInstKind::Imul {
                    dst: prod,
                    src: Value::Imm(d),
                    width: 4,
                },
                span,
            );
            this.emit(
                MirInstKind::Mov {
                    dst,
                    src: lhs_val.clone(),
                    width: 4,
                },
                span,
            );
            this.emit(
                MirInstKind::Alu {
                    op: AluOp::Sub,
                    dst,
                    src: Value::Reg(prod),
                    width: 4,
                },
                span,
            );
        };
        if signed {
            let d = d_imm as i32;
            if d == 0 {
                return false;
            }
            if d == 1 || d == -1 {
                if is_mod {
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Imm(0),
                            width: 4,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: lhs_val.clone(),
                            width: 4,
                        },
                        span,
                    );
                    if d == -1 {
                        self.emit(
                            MirInstKind::Unary {
                                op: UnaryOp::Neg,
                                dst,
                                width: 4,
                            },
                            span,
                        );
                    }
                }
                return true;
            }
            let abs_d = d.unsigned_abs();
            let Some((m, shift)) = s32_div_magic_abs(abs_d) else {
                return false;
            };
            // x64 = sign-extend(x); sign = x >> 63; absx = (x ^ sign) - sign.
            let x64 = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Convert {
                    dst: x64,
                    src: lhs_val.clone(),
                    from: CvtType {
                        width: 4,
                        signed: true,
                        is_float: false,
                    },
                    to: CvtType {
                        width: 8,
                        signed: true,
                        is_float: false,
                    },
                },
                span,
            );
            let sign = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: sign,
                    src: Value::Reg(x64),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Shift {
                    op: ShiftOp::Sar,
                    dst: sign,
                    count: Value::Imm(63),
                    width: 8,
                },
                span,
            );
            let absx = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: absx,
                    src: Value::Reg(x64),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Xor,
                    dst: absx,
                    src: Value::Reg(sign),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Sub,
                    dst: absx,
                    src: Value::Reg(sign),
                    width: 8,
                },
                span,
            );
            let mreg = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: mreg,
                    src: Value::Imm(m as i64),
                    width: 8,
                },
                span,
            );
            let prod = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: prod,
                    src: Value::Reg(absx),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Imul {
                    dst: prod,
                    src: Value::Reg(mreg),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Shift {
                    op: ShiftOp::Shr,
                    dst: prod,
                    count: Value::Imm(shift as i64),
                    width: 8,
                },
                span,
            );
            // Result sign mask: dividend sign XOR divisor sign.
            let signres = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: signres,
                    src: Value::Reg(sign),
                    width: 8,
                },
                span,
            );
            if d < 0 {
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: signres,
                        src: Value::Imm(-1),
                        width: 8,
                    },
                    span,
                );
            }
            let q64 = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: q64,
                    src: Value::Reg(prod),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Xor,
                    dst: q64,
                    src: Value::Reg(signres),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Sub,
                    dst: q64,
                    src: Value::Reg(signres),
                    width: 8,
                },
                span,
            );
            if is_mod {
                emit_mod_tail(self, q64, d as i64);
            } else {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(q64),
                        width: 4,
                    },
                    span,
                );
            }
            return true;
        }
        let d = (d_imm as i32) as u32;
        if d == 0 {
            return false;
        }
        if d == 1 {
            if is_mod {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(0),
                        width: 4,
                    },
                    span,
                );
            } else {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: lhs_val.clone(),
                        width: 4,
                    },
                    span,
                );
            }
            return true;
        }
        let q64 = match u32_div_magic(d) {
            U32DivMagic::Mul { m, shift } => {
                let x64 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Convert {
                        dst: x64,
                        src: lhs_val.clone(),
                        from: CvtType {
                            width: 4,
                            signed: false,
                            is_float: false,
                        },
                        to: CvtType {
                            width: 8,
                            signed: false,
                            is_float: false,
                        },
                    },
                    span,
                );
                let mreg = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: mreg,
                        src: Value::Imm(m as i64),
                        width: 8,
                    },
                    span,
                );
                let prod = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: prod,
                        src: Value::Reg(x64),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: prod,
                        src: Value::Reg(mreg),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: prod,
                        count: Value::Imm(shift as i64),
                        width: 8,
                    },
                    span,
                );
                prod
            },
            U32DivMagic::Add { m, shift } => {
                let x64 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Convert {
                        dst: x64,
                        src: lhs_val.clone(),
                        from: CvtType {
                            width: 4,
                            signed: false,
                            is_float: false,
                        },
                        to: CvtType {
                            width: 8,
                            signed: false,
                            is_float: false,
                        },
                    },
                    span,
                );
                let mreg = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: mreg,
                        src: Value::Imm(m as i64),
                        width: 8,
                    },
                    span,
                );
                let t = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: t,
                        src: Value::Reg(x64),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: t,
                        src: Value::Reg(mreg),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: t,
                        count: Value::Imm(32),
                        width: 8,
                    },
                    span,
                );
                let diff = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: diff,
                        src: Value::Reg(x64),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: diff,
                        src: Value::Reg(t),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: diff,
                        count: Value::Imm(1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: t,
                        src: Value::Reg(diff),
                        width: 8,
                    },
                    span,
                );
                if shift > 1 {
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Shr,
                            dst: t,
                            count: Value::Imm((shift - 1) as i64),
                            width: 8,
                        },
                        span,
                    );
                }
                t
            },
            U32DivMagic::Cmp => {
                if is_mod {
                    let q = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: q,
                            lhs: lhs_val.clone(),
                            rhs: Value::Imm(d as i64),
                            width: 4,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ge,
                        },
                        span,
                    );
                    let prod = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Mov {
                            dst: prod,
                            src: Value::Reg(q),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Imul {
                            dst: prod,
                            src: Value::Imm(d as i64),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: lhs_val.clone(),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Sub,
                            dst,
                            src: Value::Reg(prod),
                            width: 4,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst,
                            lhs: lhs_val.clone(),
                            rhs: Value::Imm(d as i64),
                            width: 4,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ge,
                        },
                        span,
                    );
                }
                return true;
            },
        };
        if is_mod {
            emit_mod_tail(self, q64, d as i64);
        } else {
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(q64),
                    width: 4,
                },
                span,
            );
        }
        true
    }

    fn emit_int_divmod(
        &mut self,
        dst: Reg,
        lhs: Value,
        rhs: Value,
        width: u8,
        signed: bool,
        is_mod: bool,
        span: &Span,
    ) -> Option<()> {
        let w = width.max(4);
        if w == 4 {
            if let Value::Imm(d) = rhs {
                if self.emit_const_divmod_32(dst, lhs.clone(), d, signed, is_mod, span) {
                    return Some(());
                }
            }
        }
        self.emit(
            MirInstKind::Mov {
                dst: Reg::Phys(PhysReg::gp(0)),
                src: lhs,
                width: w,
            },
            span,
        );
        if signed {
            self.emit(MirInstKind::SetRdxSign { width: w }, span);
        } else {
            self.emit(
                MirInstKind::Mov {
                    dst: Reg::Phys(PhysReg::gp(2)),
                    src: Value::Imm(0),
                    width: w,
                },
                span,
            );
        }
        let divisor = match rhs {
            Value::Reg(r) => r,
            Value::Imm(x) => {
                let r = self.tmp_reg(RegClass::Gp, w);
                self.emit(
                    MirInstKind::Mov {
                        dst: r,
                        src: Value::Imm(x),
                        width: w,
                    },
                    span,
                );
                r
            },
        };
        self.emit(
            MirInstKind::Div {
                signed,
                width: w,
                divisor,
            },
            span,
        );
        let res = Reg::Phys(PhysReg::gp(if is_mod { 2 } else { 0 }));
        self.emit(
            MirInstKind::Mov {
                dst,
                src: Value::Reg(res),
                width: w,
            },
            span,
        );
        Some(())
    }

    fn operand_type_hint(&self, op: &Operand) -> Option<Type> {
        match op {
            Operand::Int(v) => self.ssa.const_int_ty(*v).or_else(|| operand_type(op)),
            _ => operand_type(op),
        }
    }

    fn inferred_operand_type(&self, op: &Operand) -> Option<Type> {
        self.operand_type_hint(op).or(match op {
            Operand::Int(_) | Operand::Call(_) | Operand::Void => Some(Type::Int),
            _ => None,
        })
    }

    fn bin_result_scalar(
        &self,
        op: BinOp,
        l: &Operand,
        r: &Operand,
        dst_ty: &Type,
        hint_l: Option<&Type>,
        hint_r: Option<&Type>,
    ) -> Option<Scalar> {
        if matches!(
            op,
            BinOp::Lt
                | BinOp::Gt
                | BinOp::Le
                | BinOp::Ge
                | BinOp::EqEq
                | BinOp::Ne
                | BinOp::AndAnd
                | BinOp::OrOr
        ) {
            return Some(Scalar {
                is_bool: false,
                is_float: false,
                width: 4,
                signed: true,
            });
        }
        let lty = hint_l
            .cloned()
            .or_else(|| self.inferred_operand_type(l))
            .or_else(|| self.inferred_operand_type(r))
            .unwrap_or_else(|| dst_ty.clone());
        let rty = hint_r
            .cloned()
            .or_else(|| self.inferred_operand_type(r))
            .unwrap_or_else(|| lty.clone());
        if matches!(op, BinOp::Add | BinOp::Sub) {
            let lp = is_ptr_like(&lty);
            let rp = is_ptr_like(&rty);
            if (lp && is_int_like(&rty)) || (op == BinOp::Add && rp && is_int_like(&lty)) {
                return Some(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                });
            }
        }
        common_scalar(&lty, &rty, Some(dst_ty))
    }

    fn emit_bool_convert(&mut self, dst: Reg, v: Value, from: Scalar, span: &Span) -> Option<()> {
        let rhs = if from.is_float {
            let zero = self.materialize_imm(0, from, span);
            Value::Reg(zero)
        } else {
            Value::Imm(0)
        };
        self.emit(
            MirInstKind::CmpSet {
                dst,
                lhs: v,
                rhs,
                width: from.width,
                signed: from.signed,
                is_float: from.is_float,
                cc: Cc::Ne,
            },
            span,
        );
        Some(())
    }

    fn truth_mem_addr(&mut self, op: &Operand, ty: &Type, span: &Span) -> Option<Reg> {
        match op {
            Operand::SymAddr(name, _) => {
                if self.is_local_name(name) {
                    let slot = self.local_slot_for_ty(name, ty)?;
                    Some(self.frame_addr(slot, span))
                } else {
                    Some(self.sym_addr(name, false, span))
                }
            },
            Operand::Var(v) => {
                let vty = if matches!(v.ty, Type::LongDouble | Type::Complex(_)) {
                    v.ty.clone()
                } else {
                    ty.clone()
                };
                if !self.is_local_name(&v.base) {
                    let slot = self.local_slot_for_ty(&v.base, &vty)?;
                    return Some(self.frame_addr(slot, span));
                }
                let slot = self.local_slot_for_ty(&v.base, &vty)?;
                Some(self.frame_addr(slot, span))
            },
            _ => None,
        }
    }

    fn component_truth_at(
        &mut self,
        base: Reg,
        disp: i64,
        elem: &Type,
        span: &Span,
    ) -> Option<Reg> {
        match elem {
            Type::Float | Type::Double => {
                let width = if matches!(elem, Type::Float) { 4u8 } else { 8u8 };
                let raw = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Load {
                        dst: raw,
                        base,
                        index: None,
                        disp,
                        width,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shl,
                        dst: raw,
                        count: Value::Imm(1),
                        width: 8,
                    },
                    span,
                );
                let out = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: out,
                        lhs: Value::Reg(raw),
                        rhs: Value::Imm(0),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::Ne,
                    },
                    span,
                );
                Some(out)
            },
            Type::LongDouble => {
                let lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Load {
                        dst: lo,
                        base,
                        index: None,
                        disp,
                        width: 8,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                let hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Load {
                        dst: hi,
                        base,
                        index: None,
                        disp: disp + 8,
                        width: 2,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: hi,
                        src: Value::Imm(0x7fff),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Or,
                        dst: lo,
                        src: Value::Reg(hi),
                        width: 8,
                    },
                    span,
                );
                let out = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: out,
                        lhs: Value::Reg(lo),
                        rhs: Value::Imm(0),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::Ne,
                    },
                    span,
                );
                Some(out)
            },
            _ => None,
        }
    }

    fn emit_ld_complex_truth(&mut self, op: &Operand, ty: &Type, span: &Span) -> Option<Reg> {
        let addr = match self.truth_mem_addr(op, ty, span) {
            Some(a) => a,
            None if matches!(ty, Type::LongDouble) => self.long_double_value_addr(op, span)?,
            None if matches!(ty, Type::Complex(_)) => self.complex_value_addr(op, ty, span)?,
            None => return None,
        };
        match ty {
            Type::LongDouble => self.component_truth_at(addr, 0, ty, span),
            Type::Complex(elem) => {
                let ety = &elem.base;
                if !matches!(ety, Type::Float | Type::Double | Type::LongDouble) {
                    return None;
                }
                let stride = ety.size() as i64;
                let real = self.component_truth_at(addr, 0, ety, span)?;
                let imag = self.component_truth_at(addr, stride, ety, span)?;
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Or,
                        dst: real,
                        src: Value::Reg(imag),
                        width: 8,
                    },
                    span,
                );
                Some(real)
            },
            _ => None,
        }
    }

    fn special_condition_reg(&mut self, op: &Operand, ty: &Type, span: &Span) -> Option<(Reg, u8)> {
        if is_128_ty(ty) {
            let r = self.emit_u128_truth(op, span)?;
            return Some((r, 8));
        }
        if matches!(ty, Type::LongDouble | Type::Complex(_)) {
            let r = self.emit_ld_complex_truth(op, ty, span)?;
            return Some((r, 8));
        }
        None
    }

    fn condition_reg(&mut self, v: Value, sc: Scalar, span: &Span) -> Option<Reg> {
        if sc.is_float {
            let b = self.tmp_reg(RegClass::Gp, 4);
            self.emit_bool_convert(b, v, sc, span)?;
            return Some(b);
        }
        match v {
            Value::Imm(x) => {
                let b = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: b,
                        src: Value::Imm(if x != 0 { 1 } else { 0 }),
                        width: 4,
                    },
                    span,
                );
                Some(b)
            },
            Value::Reg(r) => {
                let b = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: b,
                        lhs: Value::Reg(r),
                        rhs: Value::Imm(0),
                        width: sc.width,
                        signed: sc.signed,
                        is_float: false,
                        cc: Cc::Ne,
                    },
                    span,
                );
                Some(b)
            },
        }
    }

    fn ssa_var_use_count(&self, var: &SsaVar) -> usize {
        let mut n = 0;
        for bb in self.ssa.blocks.values() {
            for inst in &bb.insts {
                for v in crate::ssa::ir::kind_operand_ssa_vars(&inst.kind) {
                    if &v == var {
                        n += 1;
                    }
                }
            }
            for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
                if &v == var {
                    n += 1;
                }
            }
        }
        n
    }

    fn ssa_def_kind<'b>(&'b self, var: &SsaVar) -> Option<&'b InstKind> {
        for bb in self.ssa.blocks.values() {
            for inst in &bb.insts {
                if inst.dest.as_ref() == Some(var) {
                    return Some(&inst.kind);
                }
            }
        }
        None
    }

    fn select_can_cmov(
        &self,
        cond: &Operand,
        then_: &Operand,
        else_: &Operand,
        dst_ty: &Type,
    ) -> bool {
        let Some(dsc) = scalar_of(dst_ty) else {
            return false;
        };
        if dsc.is_float {
            return false;
        }
        let Some(csc) = operand_type(cond).and_then(|t| scalar_of(&t)) else {
            return false;
        };
        if csc.is_float {
            return false;
        }
        for op in [then_, else_] {
            if !matches!(op, Operand::Var(_) | Operand::Int(_) | Operand::IntTy(..)) {
                return false;
            }
        }
        let check_def = |op: &Operand| -> bool {
            let Operand::Var(v) = op else { return true };
            !matches!(
                self.ssa_def_kind(v),
                Some(InstKind::Bin {
                    op: BinOp::AndAnd | BinOp::OrOr,
                    ..
                }) | Some(InstKind::Load {
                    is_volatile: true,
                    ..
                })
            )
        };
        check_def(cond) && check_def(then_) && check_def(else_)
    }

    /// Correct unsigned 64-bit integer -> float conversion.  x86 only has
    /// signed cvtsi2sd/cvtsi2ss; halve the value with a sticky bit when the
    /// sign bit is set and double the signed conversion result.
    fn emit_u64_to_float(&mut self, dst: Reg, src: Reg, to_width: u8, span: &Span) {
        let from = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: true,
        };
        let to = Scalar {
            is_bool: false,
            is_float: true,
            width: to_width,
            signed: true,
        };
        let t1 = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: t1,
                src: Value::Reg(src),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: t1,
                count: Value::Imm(1),
                width: 8,
            },
            span,
        );
        let t2 = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: t2,
                src: Value::Reg(src),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::And,
                dst: t2,
                src: Value::Imm(1),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: t1,
                src: Value::Reg(t2),
                width: 8,
            },
            span,
        );
        let signed_d = self.tmp_reg(RegClass::Xmm, to_width);
        self.emit(
            MirInstKind::Convert {
                dst: signed_d,
                src: Value::Reg(src),
                from: from.cvt(),
                to: to.cvt(),
            },
            span,
        );
        let half_d = self.tmp_reg(RegClass::Xmm, to_width);
        self.emit(
            MirInstKind::Convert {
                dst: half_d,
                src: Value::Reg(t1),
                from: from.cvt(),
                to: to.cvt(),
            },
            span,
        );
        let dbl = self.tmp_reg(RegClass::Xmm, to_width);
        self.emit(
            MirInstKind::Mov {
                dst: dbl,
                src: Value::Reg(half_d),
                width: to_width,
            },
            span,
        );
        self.emit(
            MirInstKind::FloatAlu {
                op: FloatAluOp::Add,
                dst: dbl,
                src: half_d,
                width: to_width,
            },
            span,
        );
        let cond = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::CmpSet {
                dst: cond,
                lhs: Value::Reg(src),
                rhs: Value::Imm(0),
                width: 8,
                signed: true,
                is_float: false,
                cc: Cc::L,
            },
            span,
        );
        self.emit(
            MirInstKind::Select {
                dst,
                cond,
                then_: Value::Reg(dbl),
                else_: Value::Reg(signed_d),
            },
            span,
        );
    }

    /// Correct float -> unsigned 64-bit integer conversion.  Split at 2^63:
    /// values below use the signed cvttsd2si directly; larger values subtract
    /// 2^63, convert the remainder, then set bit 63.
    fn emit_float_to_u64(&mut self, dst: Reg, src: Reg, from_width: u8, span: &Span) {
        let bits = if from_width == 4 {
            (9223372036854775808.0f64 as f32).to_bits() as u64
        } else {
            9223372036854775808.0f64.to_bits()
        };
        let thresh = self.tmp_reg(RegClass::Xmm, from_width);
        self.emit(
            MirInstKind::FloatConst {
                dst: thresh,
                bits,
                width: from_width,
            },
            span,
        );
        let cond = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::CmpSet {
                dst: cond,
                lhs: Value::Reg(src),
                rhs: Value::Reg(thresh),
                width: from_width,
                signed: true,
                is_float: true,
                cc: Cc::Ge,
            },
            span,
        );
        let fsc = Scalar {
            is_bool: false,
            is_float: true,
            width: from_width,
            signed: true,
        };
        let tsc = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: true,
        };
        let low = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Convert {
                dst: low,
                src: Value::Reg(src),
                from: fsc.cvt(),
                to: tsc.cvt(),
            },
            span,
        );
        let sub = self.tmp_reg(RegClass::Xmm, from_width);
        self.emit(
            MirInstKind::Mov {
                dst: sub,
                src: Value::Reg(src),
                width: from_width,
            },
            span,
        );
        self.emit(
            MirInstKind::FloatAlu {
                op: FloatAluOp::Sub,
                dst: sub,
                src: thresh,
                width: from_width,
            },
            span,
        );
        let high = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Convert {
                dst: high,
                src: Value::Reg(sub),
                from: fsc.cvt(),
                to: tsc.cvt(),
            },
            span,
        );
        let sign = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: sign,
                src: Value::Imm(i64::MIN),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst: high,
                src: Value::Reg(sign),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Select {
                dst,
                cond,
                then_: Value::Reg(high),
                else_: Value::Reg(low),
            },
            span,
        );
    }

    fn lower_bin(
        &mut self,
        dst: Reg,
        op: BinOp,
        l: &Operand,
        r: &Operand,
        span: &Span,
        dst_ty: &Type,
        hint_l: Option<&Type>,
        hint_r: Option<&Type>,
    ) -> Option<()> {
        let lty = hint_l
            .cloned()
            .or_else(|| self.inferred_operand_type(l))
            .or_else(|| self.inferred_operand_type(r))
            .unwrap_or_else(|| dst_ty.clone());
        let rty = hint_r
            .cloned()
            .or_else(|| self.inferred_operand_type(r))
            .unwrap_or_else(|| lty.clone());

        let is_cmp =
            matches!(op, BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::EqEq | BinOp::Ne);
        if is_cmp {
            let common = common_scalar(&lty, &rty, Some(dst_ty))?;
            let lv = self.lower_operand_value(l, Some(common), span)?;
            let rv = self.lower_operand_value(r, Some(common), span)?;
            let cc = match op {
                BinOp::Lt => Cc::L,
                BinOp::Gt => Cc::G,
                BinOp::Le => Cc::Le,
                BinOp::Ge => Cc::Ge,
                BinOp::EqEq => Cc::E,
                BinOp::Ne => Cc::Ne,
                _ => unreachable!(),
            };
            self.emit(
                MirInstKind::CmpSet {
                    dst,
                    lhs: lv,
                    rhs: rv,
                    width: common.width,
                    signed: common.signed,
                    is_float: common.is_float,
                    cc,
                },
                span,
            );
            return Some(());
        }

        // Pointer arithmetic is represented unscaled in SSA (the rebuild path
        // leaves scaling to the AST emitter), so MIR lowering applies the C
        // sizeof(*p) scaling here.
        if matches!(op, BinOp::Add | BinOp::Sub) {
            let lp = is_ptr_like(&lty);
            let rp = is_ptr_like(&rty);
            if lp && is_int_like(&rty) {
                let base = self.lower_operand_value(
                    l,
                    Some(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    }),
                    span,
                )?;
                let base_reg = match base {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(
                        x,
                        Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 8,
                            signed: false,
                        },
                        span,
                    ),
                };
                let elem = ptr_elem_size(&lty);
                let iv = self.scale_index_to_i64(r, span)?;
                if op == BinOp::Add {
                    if let Some((index, disp)) = self.mem_index_from_value(&iv, elem) {
                        self.emit(
                            MirInstKind::Lea {
                                dst,
                                base: base_reg,
                                index,
                                disp,
                                width: 8,
                            },
                            span,
                        );
                        return Some(());
                    }
                } else if let Value::Imm(x) = &iv {
                    let d = -(x.wrapping_mul(elem));
                    if Self::disp_fits_i32(d) {
                        self.emit(
                            MirInstKind::Lea {
                                dst,
                                base: base_reg,
                                index: None,
                                disp: d,
                                width: 8,
                            },
                            span,
                        );
                        return Some(());
                    }
                }
                let off = self.scaled_index_value(iv, elem, span)?;
                let d = if op == BinOp::Add { AluOp::Add } else { AluOp::Sub };
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(base_reg),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: d,
                        dst,
                        src: off,
                        width: 8,
                    },
                    span,
                );
                return Some(());
            }
            if op == BinOp::Add && rp && is_int_like(&lty) {
                let base = self.lower_operand_value(
                    r,
                    Some(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    }),
                    span,
                )?;
                let base_reg = match base {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(
                        x,
                        Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 8,
                            signed: false,
                        },
                        span,
                    ),
                };
                let elem = ptr_elem_size(&rty);
                let iv = self.scale_index_to_i64(l, span)?;
                if let Some((index, disp)) = self.mem_index_from_value(&iv, elem) {
                    self.emit(
                        MirInstKind::Lea {
                            dst,
                            base: base_reg,
                            index,
                            disp,
                            width: 8,
                        },
                        span,
                    );
                    return Some(());
                }
                let off = self.scaled_index_value(iv, elem, span)?;
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(base_reg),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst,
                        src: off,
                        width: 8,
                    },
                    span,
                );
                return Some(());
            }
            if op == BinOp::Sub && lp && rp {
                let lv = self.lower_operand_value(
                    l,
                    Some(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    }),
                    span,
                )?;
                let rv = self.lower_operand_value(
                    r,
                    Some(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    }),
                    span,
                )?;
                let tmp = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: tmp,
                        src: lv,
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: tmp,
                        src: rv,
                        width: 8,
                    },
                    span,
                );
                let es = ptr_elem_size(&lty);
                if es > 1 {
                    self.emit_int_divmod(
                        dst,
                        Value::Reg(tmp),
                        Value::Imm(es),
                        8,
                        true,
                        false,
                        span,
                    )?;
                } else {
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(tmp),
                            width: 8,
                        },
                        span,
                    );
                }
                return Some(());
            }
        }

        let common = common_scalar(&lty, &rty, Some(dst_ty))?;
        if common.is_float {
            let lv = self.lower_operand_value(l, Some(common), span)?;
            let rv = self.lower_operand_value(r, Some(common), span)?;
            let lr = match lv {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, common, span),
            };
            let rr = match rv {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, common, span),
            };
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(lr),
                    width: common.width,
                },
                span,
            );
            if op == BinOp::Mod {
                // Software fmod: l - trunc(l / r) * r (matches the legacy
                // x86_64 emitter, which avoids a libm dependency).
                let qsc = Scalar {
                    is_bool: false,
                    is_float: true,
                    width: common.width,
                    signed: true,
                };
                let isc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: true,
                };
                let q = self.tmp_reg(RegClass::Xmm, common.width);
                self.emit(
                    MirInstKind::Mov {
                        dst: q,
                        src: Value::Reg(lr),
                        width: common.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::FloatAlu {
                        op: FloatAluOp::Div,
                        dst: q,
                        src: rr,
                        width: common.width,
                    },
                    span,
                );
                let qi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Convert {
                        dst: qi,
                        src: Value::Reg(q),
                        from: qsc.cvt(),
                        to: isc.cvt(),
                    },
                    span,
                );
                let qf = self.tmp_reg(RegClass::Xmm, common.width);
                self.emit(
                    MirInstKind::Convert {
                        dst: qf,
                        src: Value::Reg(qi),
                        from: isc.cvt(),
                        to: qsc.cvt(),
                    },
                    span,
                );
                self.emit(
                    MirInstKind::FloatAlu {
                        op: FloatAluOp::Mul,
                        dst: qf,
                        src: rr,
                        width: common.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(lr),
                        width: common.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::FloatAlu {
                        op: FloatAluOp::Sub,
                        dst,
                        src: qf,
                        width: common.width,
                    },
                    span,
                );
                return Some(());
            }
            let fop = match op {
                BinOp::Add => FloatAluOp::Add,
                BinOp::Sub => FloatAluOp::Sub,
                BinOp::Mul => FloatAluOp::Mul,
                BinOp::Div => FloatAluOp::Div,
                _ => return None,
            };
            self.emit(
                MirInstKind::FloatAlu {
                    op: fop,
                    dst,
                    src: rr,
                    width: common.width,
                },
                span,
            );
            return Some(());
        }

        match op {
            BinOp::Div | BinOp::Mod => {
                let lv = self.lower_operand_value(l, Some(common), span)?;
                let rv = self.lower_operand_value(r, Some(common), span)?;
                self.emit_int_divmod(
                    dst,
                    lv,
                    rv,
                    common.width,
                    common.signed,
                    op == BinOp::Mod,
                    span,
                )?;
                return Some(());
            },
            BinOp::Shl | BinOp::Shr => {
                let lv = self.lower_operand_value(l, Some(common), span)?;
                let rv = self.lower_operand_value(
                    r,
                    Some(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 4,
                        signed: true,
                    }),
                    span,
                )?;
                let w = common.width.max(4);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: lv,
                        width: w,
                    },
                    span,
                );
                let shift = match op {
                    BinOp::Shl => ShiftOp::Shl,
                    BinOp::Shr if common.signed => ShiftOp::Sar,
                    BinOp::Shr => ShiftOp::Shr,
                    _ => unreachable!(),
                };
                let count = match rv {
                    Value::Imm(_) => rv,
                    Value::Reg(rr) => {
                        let rr = if self.mir.vreg_class(rr) == RegClass::Xmm {
                            self.materialize_imm(
                                0,
                                Scalar {
                                    is_bool: false,
                                    is_float: false,
                                    width: 4,
                                    signed: true,
                                },
                                span,
                            );
                            rr
                        } else {
                            rr
                        };
                        // x86 variable shifts read CL.
                        self.emit(
                            MirInstKind::Mov {
                                dst: Reg::Phys(PhysReg::gp(1)),
                                src: Value::Reg(rr),
                                width: w,
                            },
                            span,
                        );
                        Value::Reg(Reg::Phys(PhysReg::gp(1)))
                    },
                };
                self.emit(
                    MirInstKind::Shift {
                        op: shift,
                        dst,
                        count,
                        width: w,
                    },
                    span,
                );
                return Some(());
            },
            BinOp::AndAnd | BinOp::OrOr => {
                let lv = self.lower_operand_value(l, Some(common), span)?;
                let rv = self.lower_operand_value(r, Some(common), span)?;
                let lt = self.tmp_reg(RegClass::Gp, 4);
                let rt = self.tmp_reg(RegClass::Gp, 4);
                if let Value::Imm(x) = lv {
                    self.emit(
                        MirInstKind::Mov {
                            dst: lt,
                            src: Value::Imm(if x != 0 { 1 } else { 0 }),
                            width: 4,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: lt,
                            lhs: lv,
                            rhs: Value::Imm(0),
                            width: common.width,
                            signed: common.signed,
                            is_float: common.is_float,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                }
                if let Value::Imm(x) = rv {
                    self.emit(
                        MirInstKind::Mov {
                            dst: rt,
                            src: Value::Imm(if x != 0 { 1 } else { 0 }),
                            width: 4,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: rt,
                            lhs: rv,
                            rhs: Value::Imm(0),
                            width: common.width,
                            signed: common.signed,
                            is_float: common.is_float,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                }
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(lt),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: if op == BinOp::AndAnd { AluOp::And } else { AluOp::Or },
                        dst,
                        src: Value::Reg(rt),
                        width: 4,
                    },
                    span,
                );
                return Some(());
            },
            _ => {},
        }

        let lv = self.lower_operand_value(l, Some(common), span)?;
        let rv = self.lower_operand_value(r, Some(common), span)?;
        // Canonicalise commutative integer operations so an immediate lives on
        // the rhs.  The isel patterns fold `Mov dst, reg; Alu/Imul dst, imm`
        // into LEA/shift/imm forms; with the immediate on the lhs that shape
        // could not match and produced extra materialisation moves.
        let (lv, rv) = if matches!(lv, Value::Imm(_))
            && !matches!(rv, Value::Imm(_))
            && matches!(op, BinOp::Add | BinOp::Mul | BinOp::And | BinOp::Or | BinOp::Xor)
        {
            (rv, lv)
        } else {
            (lv, rv)
        };
        let w = common.width.max(4);
        let is_identity_rhs = matches!(&rv, Value::Imm(0))
            && matches!(op, BinOp::Add | BinOp::Sub | BinOp::Or | BinOp::Xor);
        if is_identity_rhs {
            let remat = match &lv {
                Value::Imm(x) => Some(RematKind::Imm(*x)),
                _ => None,
            };
            match remat {
                Some(r) => self.emit_remat(
                    MirInstKind::Mov {
                        dst,
                        src: lv,
                        width: w,
                    },
                    span,
                    r,
                ),
                None => self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: lv,
                        width: w,
                    },
                    span,
                ),
            }
            return Some(());
        }
        self.emit(
            MirInstKind::Mov {
                dst,
                src: lv,
                width: w,
            },
            span,
        );
        match op {
            BinOp::Mul => {
                self.emit(
                    MirInstKind::Imul {
                        dst,
                        src: rv,
                        width: w,
                    },
                    span,
                );
            },
            BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor => {
                let aop = match op {
                    BinOp::Add => AluOp::Add,
                    BinOp::Sub => AluOp::Sub,
                    BinOp::And => AluOp::And,
                    BinOp::Or => AluOp::Or,
                    BinOp::Xor => AluOp::Xor,
                    _ => unreachable!(),
                };
                self.emit(
                    MirInstKind::Alu {
                        op: aop,
                        dst,
                        src: rv,
                        width: w,
                    },
                    span,
                );
            },
            _ => return None,
        }
        Some(())
    }

    fn lower_cast(&mut self, dst: Reg, ty: &Type, e: &Operand, span: &Span) -> Option<()> {
        let to = scalar_of(ty)?;
        let from_ty = operand_type(e);
        let from = match &from_ty {
            Some(ft) => scalar_of(ft),
            None => None,
        };
        if matches!(ty, Type::Bool) {
            let fsc = from
                .or_else(|| self.operand_type_hint(e).and_then(|t| scalar_of(&t)))
                .unwrap_or(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 4,
                    signed: true,
                });
            let v = self.lower_operand_value(e, Some(fsc), span)?;
            if let Value::Imm(x) = v {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(if x != 0 { 1 } else { 0 }),
                        width: 4,
                    },
                    span,
                );
                return Some(());
            }
            let rhs = match &v {
                Value::Reg(r) if self.mir.vreg_class(*r) == RegClass::Xmm => {
                    Value::Reg(self.materialize_imm(0, fsc, span))
                },
                _ => Value::Imm(0),
            };
            self.emit(
                MirInstKind::CmpSet {
                    dst,
                    lhs: v,
                    rhs,
                    width: fsc.width,
                    signed: fsc.signed,
                    is_float: fsc.is_float,
                    cc: Cc::Ne,
                },
                span,
            );
            return Some(());
        }
        let fsc = match from {
            Some(s) => s,
            None => {
                // Untyped integer constant: materialise directly in target type
                // (including int -> float conversion of a literal).
                if let Operand::Int(_) = e {
                    let val = self.lower_operand_value(e, Some(to), span)?;
                    if let Value::Imm(x) = val {
                        if !to.is_float {
                            let imm = norm_imm(x as i128, to);
                            self.emit(
                                MirInstKind::Mov {
                                    dst,
                                    src: Value::Imm(imm),
                                    width: to.width.max(4),
                                },
                                span,
                            );
                            return Some(());
                        }
                    }
                    let src = match val {
                        Value::Reg(r) => r,
                        Value::Imm(x) => self.materialize_imm(x, to, span),
                    };
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(src),
                            width: to.width,
                        },
                        span,
                    );
                    return Some(());
                }
                return None;
            },
        };
        let v = self.lower_operand_value(e, Some(fsc), span)?;
        if !fsc.is_float && !fsc.signed && fsc.width == 8 && to.is_float {
            let src = match v {
                Value::Reg(r) => r,
                Value::Imm(x) => {
                    let t = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: t,
                            src: Value::Imm(norm_imm(x as i128, fsc)),
                            width: 8,
                        },
                        span,
                    );
                    t
                },
            };
            self.emit_u64_to_float(dst, src, to.width, span);
            return Some(());
        }
        if fsc.is_float && !to.is_float && !to.signed && to.width == 8 {
            let src = match v {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, fsc, span),
            };
            self.emit_float_to_u64(dst, src, fsc.width, span);
            return Some(());
        }
        if to.is_float && fsc.is_float && to.width == 4 && fsc.width == 8 {
            self.emit(
                MirInstKind::Convert {
                    dst,
                    src: v,
                    from: fsc.cvt(),
                    to: to.cvt(),
                },
                span,
            );
            return Some(());
        }
        if to.is_float == fsc.is_float
            && to.width == fsc.width
            && (to.is_float || to.signed == fsc.signed)
        {
            match v {
                Value::Reg(r) => self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(r),
                        width: to.width,
                    },
                    span,
                ),
                Value::Imm(x) => self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(norm_imm(x as i128, to)),
                        width: to.width.max(4),
                    },
                    span,
                ),
            }
            return Some(());
        }
        if let Value::Imm(x) = v {
            if !to.is_float && !fsc.is_float {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(norm_imm(x as i128, to)),
                        width: to.width.max(4),
                    },
                    span,
                );
                return Some(());
            }
        }
        let v = match v {
            Value::Imm(x) if !fsc.is_float => {
                let tmp = self.tmp_reg(RegClass::Gp, fsc.width.max(4));
                self.emit(
                    MirInstKind::Mov {
                        dst: tmp,
                        src: Value::Imm(norm_imm(x as i128, fsc)),
                        width: fsc.width.max(4),
                    },
                    span,
                );
                Value::Reg(tmp)
            },
            other => other,
        };
        self.emit(
            MirInstKind::Convert {
                dst,
                src: v,
                from: fsc.cvt(),
                to: to.cvt(),
            },
            span,
        );
        Some(())
    }

    fn emit_cpu_init_call(&mut self, span: &Span) {
        self.emit(
            MirInstKind::CallRaw {
                dst: None,
                direct: Some(crate::codegen::x86_64::ifunc::CPU_INIT_NAME.to_string()),
                indirect: None,
                args: Vec::new(),
                ret_ty: Type::Void,
                is_variadic: false,
            },
            span,
        );
    }

    fn const_operand_i64(&self, op: &Operand, depth: u8) -> Option<i64> {
        if depth == 0 {
            return None;
        }
        match op {
            Operand::Int(v) | Operand::IntTy(v, _) => i64::try_from(*v).ok(),
            Operand::Var(v) => match self.ssa_def_kind(v)? {
                InstKind::Bin { op, l, r } => {
                    let a = self.const_operand_i64(l, depth - 1)?;
                    let b = self.const_operand_i64(r, depth - 1)?;
                    match op {
                        BinOp::Add => a.checked_add(b),
                        BinOp::Sub => a.checked_sub(b),
                        BinOp::Mul => a.checked_mul(b),
                        BinOp::Shl if (0..64).contains(&b) => a.checked_shl(b as u32),
                        BinOp::Shr if (0..64).contains(&b) => a.checked_shr(b as u32),
                        BinOp::And => Some(a & b),
                        BinOp::Or => Some(a | b),
                        BinOp::Xor => Some(a ^ b),
                        _ => None,
                    }
                },
                InstKind::Un { op, e } => {
                    let v = self.const_operand_i64(e, depth - 1)?;
                    match op {
                        UnOp::Plus => Some(v),
                        UnOp::Neg => v.checked_neg(),
                        UnOp::BitNot => Some(!v),
                        UnOp::Not => Some(if v == 0 { 1 } else { 0 }),
                    }
                },
                InstKind::Cast { e, .. } => self.const_operand_i64(e, depth - 1),
                _ => None,
            },
            _ => None,
        }
    }

    fn builtin_float_source(
        &mut self,
        op: &Operand,
        fallback_width: u8,
        span: &Span,
    ) -> Option<(Reg, Scalar)> {
        let mut sc = operand_type(op)
            .or_else(|| self.operand_type_hint(op))
            .and_then(|t| scalar_of(&t))
            .filter(|s| s.is_float)
            .unwrap_or(Scalar {
                is_float: true,
                width: fallback_width,
                signed: true,
                is_bool: false,
            });
        if !sc.is_float {
            return None;
        }
        if !matches!(sc.width, 4 | 8) {
            sc.width = fallback_width;
        }
        let v = self.lower_operand_value(op, Some(sc), span)?;
        let v = self.coerce_value(v, op, sc, span);
        let r = match v {
            Value::Reg(r) => r,
            Value::Imm(x) => self.materialize_imm(x, sc, span),
        };
        Some((r, sc))
    }

    fn float_bits_gp(&mut self, src: Reg, sc: Scalar, span: &Span) -> Option<Reg> {
        let tmp = self.new_temp_slot_addr(16, 16, span);
        self.emit(
            MirInstKind::Store {
                base: tmp,
                index: None,
                disp: 0,
                src: Value::Reg(src),
                width: sc.width,
                volatile: false,
            },
            span,
        );
        let bits = self.tmp_reg(RegClass::Gp, sc.width);
        self.emit(
            MirInstKind::Load {
                dst: bits,
                base: tmp,
                index: None,
                disp: 0,
                width: sc.width,
                signed: false,
                volatile: false,
            },
            span,
        );
        Some(bits)
    }

    fn emit_float_signbit(
        &mut self,
        arg: &Operand,
        fallback_width: u8,
        span: &Span,
    ) -> Option<Reg> {
        let ty = operand_type(arg)
            .or_else(|| self.operand_type_hint(arg))
            .unwrap_or(Type::Double);

        if matches!(ty, Type::Float128) {
            let addr = self.float128_value_addr(arg, span)?;
            let hi = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Load {
                    dst: hi,
                    base: addr,
                    index: None,
                    disp: 8,
                    width: 8,
                    signed: false,
                    volatile: false,
                },
                span,
            );
            let sign_mask = self.materialize_imm(
                0x8000_0000_0000_0000u64 as i64,
                Scalar {
                    is_float: false,
                    width: 8,
                    signed: false,
                    is_bool: false,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: hi,
                    src: Value::Reg(sign_mask),
                    width: 8,
                },
                span,
            );
            let out = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: out,
                    lhs: Value::Reg(hi),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::Ne,
                },
                span,
            );
            return Some(out);
        }
        if matches!(ty, Type::LongDouble) {
            let addr = self.long_double_value_addr(arg, span)?;
            let hi = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Load {
                    dst: hi,
                    base: addr,
                    index: None,
                    disp: 8,
                    width: 4,
                    signed: false,
                    volatile: false,
                },
                span,
            );
            let masked = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: masked,
                    src: Value::Reg(hi),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: masked,
                    src: Value::Imm(0x8000),
                    width: 4,
                },
                span,
            );
            let out = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: out,
                    lhs: Value::Reg(masked),
                    rhs: Value::Imm(0),
                    width: 4,
                    signed: false,
                    is_float: false,
                    cc: Cc::Ne,
                },
                span,
            );
            return Some(out);
        }
        let (src, sc) = self.builtin_float_source(arg, fallback_width, span)?;
        let bits = self.float_bits_gp(src, sc, span)?;
        let sign = self.tmp_reg(RegClass::Gp, sc.width);
        self.emit(
            MirInstKind::Mov {
                dst: sign,
                src: Value::Reg(bits),
                width: sc.width,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: sign,
                count: Value::Imm((sc.width as i64) * 8 - 1),
                width: sc.width,
            },
            span,
        );
        let out = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::CmpSet {
                dst: out,
                lhs: Value::Reg(sign),
                rhs: Value::Imm(0),
                width: sc.width,
                signed: false,
                is_float: false,
                cc: Cc::Ne,
            },
            span,
        );
        Some(out)
    }

    fn emit_float_isinf(
        &mut self,
        arg: &Operand,
        fallback_width: u8,
        with_sign: bool,
        span: &Span,
    ) -> Option<Reg> {
        let ty = operand_type(arg)
            .or_else(|| self.operand_type_hint(arg))
            .unwrap_or(Type::Double);
        if matches!(ty, Type::Float128) {
            let addr = self.float128_value_addr(arg, span)?;
            let lo = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Load {
                    dst: lo,
                    base: addr,
                    index: None,
                    disp: 0,
                    width: 8,
                    signed: false,
                    volatile: false,
                },
                span,
            );
            let hi = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Load {
                    dst: hi,
                    base: addr,
                    index: None,
                    disp: 8,
                    width: 8,
                    signed: false,
                    volatile: false,
                },
                span,
            );
            let abs_hi = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: abs_hi,
                    src: Value::Reg(hi),
                    width: 8,
                },
                span,
            );
            let sign_mask = self.materialize_imm(
                0x7fff_ffff_ffff_ffffu64 as i64,
                Scalar {
                    is_float: false,
                    width: 8,
                    signed: false,
                    is_bool: false,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: abs_hi,
                    src: Value::Reg(sign_mask),
                    width: 8,
                },
                span,
            );
            let inf_hi = self.materialize_imm(
                0x7fff_0000_0000_0000u64 as i64,
                Scalar {
                    is_float: false,
                    width: 8,
                    signed: false,
                    is_bool: false,
                },
                span,
            );
            let hi_ok = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: hi_ok,
                    lhs: Value::Reg(abs_hi),
                    rhs: Value::Reg(inf_hi),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::E,
                },
                span,
            );
            let lo_ok = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: lo_ok,
                    lhs: Value::Reg(lo),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::E,
                },
                span,
            );
            let isinf = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: isinf,
                    src: Value::Reg(hi_ok),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: isinf,
                    src: Value::Reg(lo_ok),
                    width: 4,
                },
                span,
            );
            if !with_sign {
                return Some(isinf);
            }
            let sign_src = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: sign_src,
                    src: Value::Reg(hi),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Shift {
                    op: ShiftOp::Shr,
                    dst: sign_src,
                    count: Value::Imm(63),
                    width: 8,
                },
                span,
            );
            let sign_bool = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: sign_bool,
                    lhs: Value::Reg(sign_src),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::Ne,
                },
                span,
            );
            let neg = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: neg,
                    src: Value::Reg(isinf),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Unary {
                    op: UnaryOp::Neg,
                    dst: neg,
                    width: 4,
                },
                span,
            );
            let out = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Select {
                    dst: out,
                    cond: sign_bool,
                    then_: Value::Reg(neg),
                    else_: Value::Reg(isinf),
                },
                span,
            );
            return Some(out);
        }
        if matches!(ty, Type::LongDouble) {
            let addr = self.long_double_value_addr(arg, span)?;
            let mant = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Load {
                    dst: mant,
                    base: addr,
                    index: None,
                    disp: 0,
                    width: 8,
                    signed: false,
                    volatile: false,
                },
                span,
            );
            let hi = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Load {
                    dst: hi,
                    base: addr,
                    index: None,
                    disp: 8,
                    width: 4,
                    signed: false,
                    volatile: false,
                },
                span,
            );
            let exp = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: exp,
                    src: Value::Reg(hi),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: exp,
                    src: Value::Imm(0x7fff),
                    width: 4,
                },
                span,
            );
            let exp_ok = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: exp_ok,
                    lhs: Value::Reg(exp),
                    rhs: Value::Imm(0x7fff),
                    width: 4,
                    signed: false,
                    is_float: false,
                    cc: Cc::E,
                },
                span,
            );
            let mant_const = self.materialize_imm(
                0x8000_0000_0000_0000u64 as i64,
                Scalar {
                    is_float: false,
                    width: 8,
                    signed: false,
                    is_bool: false,
                },
                span,
            );
            let mant_ok = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: mant_ok,
                    lhs: Value::Reg(mant),
                    rhs: Value::Reg(mant_const),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::E,
                },
                span,
            );
            let isinf = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: isinf,
                    src: Value::Reg(exp_ok),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: isinf,
                    src: Value::Reg(mant_ok),
                    width: 4,
                },
                span,
            );
            if !with_sign {
                return Some(isinf);
            }
            let sign = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: sign,
                    src: Value::Reg(hi),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: sign,
                    src: Value::Imm(0x8000),
                    width: 4,
                },
                span,
            );
            let sign_bool = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: sign_bool,
                    lhs: Value::Reg(sign),
                    rhs: Value::Imm(0),
                    width: 4,
                    signed: false,
                    is_float: false,
                    cc: Cc::Ne,
                },
                span,
            );
            let neg = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: neg,
                    src: Value::Reg(isinf),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Unary {
                    op: UnaryOp::Neg,
                    dst: neg,
                    width: 4,
                },
                span,
            );
            let out = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Select {
                    dst: out,
                    cond: sign_bool,
                    then_: Value::Reg(neg),
                    else_: Value::Reg(isinf),
                },
                span,
            );
            return Some(out);
        }
        let (src, sc) = self.builtin_float_source(arg, fallback_width, span)?;
        let bits = self.float_bits_gp(src, sc, span)?;
        let abs = self.tmp_reg(RegClass::Gp, sc.width);
        self.emit(
            MirInstKind::Mov {
                dst: abs,
                src: Value::Reg(bits),
                width: sc.width,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst: abs,
                count: Value::Imm(1),
                width: sc.width,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: abs,
                count: Value::Imm(1),
                width: sc.width,
            },
            span,
        );
        let inf_bits = if sc.width == 4 {
            0x7f80_0000u64
        } else {
            0x7ff0_0000_0000_0000u64
        };
        let inf_const = self.materialize_imm(
            inf_bits as i64,
            Scalar {
                is_float: false,
                width: sc.width,
                signed: false,
                is_bool: false,
            },
            span,
        );
        let isinf = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::CmpSet {
                dst: isinf,
                lhs: Value::Reg(abs),
                rhs: Value::Reg(inf_const),
                width: sc.width,
                signed: false,
                is_float: false,
                cc: Cc::E,
            },
            span,
        );
        if !with_sign {
            return Some(isinf);
        }
        let sign = self.tmp_reg(RegClass::Gp, sc.width);
        self.emit(
            MirInstKind::Mov {
                dst: sign,
                src: Value::Reg(bits),
                width: sc.width,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: sign,
                count: Value::Imm((sc.width as i64) * 8 - 1),
                width: sc.width,
            },
            span,
        );
        let sign_bool = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::CmpSet {
                dst: sign_bool,
                lhs: Value::Reg(sign),
                rhs: Value::Imm(0),
                width: sc.width,
                signed: false,
                is_float: false,
                cc: Cc::Ne,
            },
            span,
        );
        let neg = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Mov {
                dst: neg,
                src: Value::Reg(isinf),
                width: 4,
            },
            span,
        );
        self.emit(
            MirInstKind::Unary {
                op: UnaryOp::Neg,
                dst: neg,
                width: 4,
            },
            span,
        );
        let out = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Select {
                dst: out,
                cond: sign_bool,
                then_: Value::Reg(neg),
                else_: Value::Reg(isinf),
            },
            span,
        );
        Some(out)
    }

    fn sync_slot_store(&mut self, val: Value, width: u8, span: &Span) -> Option<u32> {
        let slot = self.mir.new_stack_slot(16, 8, None);
        let addr = self.frame_addr(slot, span);
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp: 0,
                src: val,
                width,
                volatile: false,
            },
            span,
        );
        Some(slot)
    }

    fn lower_sync_builtin(
        &mut self,
        dst: Option<Reg>,
        name: &str,
        args: &[Operand],
        ret_ty: &Type,
        span: &Span,
    ) -> Option<()> {
        let ptr_sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: false,
        };
        let pv = self.lower_operand_value(args.first()?, Some(ptr_sc), span)?;
        let pv = self.coerce_value(pv, &args[0], ptr_sc, span);
        let pv = match pv {
            Value::Reg(r) => Value::Reg(r),
            Value::Imm(x) => Value::Reg(self.materialize_imm(x, ptr_sc, span)),
        };
        let ptr_ty = operand_type(&args[0]).or_else(|| self.operand_type_hint(&args[0]));
        let pointee = match ptr_ty {
            Some(Type::Ptr(q)) => q.base.clone(),
            Some(Type::Array(e, _)) => e.base.clone(),
            _ => ret_ty.clone(),
        };
        let sc = scalar_of(&pointee).unwrap_or(Scalar {
            is_bool: false,
            is_float: false,
            width: 4,
            signed: true,
        });
        let width = sc.width.max(1);
        let addr_slot = self.sync_slot_store(pv, 8, span)?;
        let ret_sc = scalar_of(ret_ty).unwrap_or(sc);
        let ret_w = ret_sc.width.max(4);
        let is_cas_bool = name == "__sync_bool_compare_and_swap";
        if matches!(name, "__sync_bool_compare_and_swap" | "__sync_val_compare_and_swap") {
            let expected = self.lower_operand_value(&args[1], Some(sc), span)?;
            let expected = self.coerce_value(expected, &args[1], sc, span);
            let desired = self.lower_operand_value(&args[2], Some(sc), span)?;
            let desired = self.coerce_value(desired, &args[2], sc, span);
            let expected_slot = self.sync_slot_store(expected, width, span)?;
            let desired_slot = self.sync_slot_store(desired, width, span)?;
            let target = dst.unwrap_or_else(|| self.tmp_reg(RegClass::Gp, ret_w));
            self.emit(
                MirInstKind::AtomicCas {
                    dst: target,
                    addr_slot,
                    expected_slot,
                    desired_slot,
                    width,
                    bool_result: is_cas_bool,
                },
                span,
            );
            if let Some(d) = dst {
                if d != target && !is_cas_bool {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(target),
                            width: ret_w,
                        },
                        span,
                    );
                }
            }
            return Some(());
        }
        let (op, rhs_operand, return_new) = match name {
            "__sync_fetch_and_add" => (AtomicRmwOp::Add, args.get(1), false),
            "__sync_fetch_and_sub" => (AtomicRmwOp::Sub, args.get(1), false),
            "__sync_fetch_and_or" => (AtomicRmwOp::Or, args.get(1), false),
            "__sync_fetch_and_and" => (AtomicRmwOp::And, args.get(1), false),
            "__sync_fetch_and_xor" => (AtomicRmwOp::Xor, args.get(1), false),
            "__sync_fetch_and_nand" => (AtomicRmwOp::Nand, args.get(1), false),
            "__sync_add_and_fetch" => (AtomicRmwOp::Add, args.get(1), true),
            "__sync_sub_and_fetch" => (AtomicRmwOp::Sub, args.get(1), true),
            "__sync_or_and_fetch" => (AtomicRmwOp::Or, args.get(1), true),
            "__sync_and_and_fetch" => (AtomicRmwOp::And, args.get(1), true),
            "__sync_xor_and_fetch" => (AtomicRmwOp::Xor, args.get(1), true),
            "__sync_nand_and_fetch" => (AtomicRmwOp::Nand, args.get(1), true),
            "__sync_lock_test_and_set" => (AtomicRmwOp::Xchg, args.get(1), false),
            "__sync_lock_release" => (AtomicRmwOp::Xchg, None, false),
            _ => return None,
        };
        let rhs = if let Some(arg) = rhs_operand {
            let v = self.lower_operand_value(arg, Some(sc), span)?;
            self.coerce_value(v, arg, sc, span)
        } else {
            Value::Imm(0)
        };
        let rhs_slot = self.sync_slot_store(rhs.clone(), width, span)?;
        let old = self.tmp_reg(RegClass::Gp, width.max(4));
        self.emit(
            MirInstKind::AtomicRmw {
                op,
                dst: old,
                addr_slot,
                rhs_slot,
                width,
            },
            span,
        );
        if let Some(d) = dst {
            let result = if return_new {
                let newv = self.tmp_reg(RegClass::Gp, width.max(4));
                self.emit(
                    MirInstKind::Mov {
                        dst: newv,
                        src: Value::Reg(old),
                        width: width.max(4),
                    },
                    span,
                );
                if op == AtomicRmwOp::Nand {
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: newv,
                            src: rhs,
                            width: width.max(4),
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Unary {
                            op: UnaryOp::Not,
                            dst: newv,
                            width: width.max(4),
                        },
                        span,
                    );
                } else {
                    let aop = match op {
                        AtomicRmwOp::Add => AluOp::Add,
                        AtomicRmwOp::Sub => AluOp::Sub,
                        AtomicRmwOp::And => AluOp::And,
                        AtomicRmwOp::Or => AluOp::Or,
                        AtomicRmwOp::Xor => AluOp::Xor,
                        _ => AluOp::Add,
                    };
                    self.emit(
                        MirInstKind::Alu {
                            op: aop,
                            dst: newv,
                            src: rhs,
                            width: width.max(4),
                        },
                        span,
                    );
                }
                newv
            } else {
                old
            };
            self.emit(
                MirInstKind::Mov {
                    dst: d,
                    src: Value::Reg(result),
                    width: ret_w,
                },
                span,
            );
        }
        Some(())
    }

    fn lower_percpu_builtin(
        &mut self,
        dst: Option<Reg>,
        name: &str,
        args: &[Operand],
        ret_ty: &Type,
        span: &Span,
    ) -> Option<()> {
        let first = args.first()?;
        let var_ty = operand_type(first)
            .or_else(|| self.operand_type_hint(first))
            .unwrap_or_else(|| ret_ty.clone());
        let sc = scalar_of(&var_ty).unwrap_or(Scalar {
            is_bool: false,
            is_float: false,
            width: 4,
            signed: true,
        });
        if sc.is_float {
            return None;
        }
        let width = sc.width.max(1);
        let addr = match first {
            Operand::SymAddr(n, _) | Operand::FnAddr(n, _) => self.sym_addr(n, false, span),
            Operand::Var(v) => {
                let base = v.base.clone();
                let ty = v.ty.clone();
                self.object_addr_for_base(&base, &ty, span)?
            },
            _ => return None,
        };
        if name == "__builtin_dcc_this_cpu_read" {
            let target = dst.unwrap_or_else(|| self.tmp_reg(RegClass::Gp, width.max(4)));
            self.emit(
                MirInstKind::GsMem {
                    op: GsMemOp::Load,
                    dst: Some(target),
                    addr,
                    src: None,
                    width,
                    signed: sc.signed,
                },
                span,
            );
            return Some(());
        }
        let v = self.lower_operand_value(args.get(1)?, Some(sc), span)?;
        let v = self.coerce_value(v, args.get(1)?, sc, span);
        let src_reg = match v {
            Value::Reg(r) => r,
            Value::Imm(x) => self.materialize_imm(x, sc, span),
        };
        let op = if name == "__builtin_dcc_this_cpu_add" {
            GsMemOp::Add
        } else {
            GsMemOp::Store
        };
        self.emit(
            MirInstKind::GsMem {
                op,
                dst: None,
                addr,
                src: Some(Value::Reg(src_reg)),
                width,
                signed: sc.signed,
            },
            span,
        );
        if let Some(d) = dst {
            self.emit(
                MirInstKind::Mov {
                    dst: d,
                    src: Value::Imm(0),
                    width: 4,
                },
                span,
            );
        }
        Some(())
    }

    fn lower_shuffle_builtin(
        &mut self,
        dst: Option<Reg>,
        args: &[Operand],
        _ret_ty: &Type,
        span: &Span,
    ) -> Option<()> {
        if args.len() < 2 {
            return None;
        }
        let dst_addr = dst?;
        let nsrc = (args.len() - 1).clamp(1, 2);
        let mut src_infos: Vec<(Reg, usize)> = Vec::with_capacity(nsrc);
        let mut elem_ty: Option<Type> = None;
        let mut src_total = 0usize;
        for si in 0..nsrc {
            let ty = operand_type(&args[si]).or_else(|| self.operand_type_hint(&args[si]))?;
            let (q, n) = match &ty {
                Type::Vector(q, n) => (q.base.clone(), *n),
                _ => return None,
            };
            if let Some(et) = elem_ty.as_ref() {
                if *et != q {
                    return None;
                }
            } else {
                elem_ty = Some(q);
            }
            let addr = self.aggregate_operand_addr(&args[si], &ty, span)?;
            src_infos.push((addr, n));
            src_total += n;
        }
        let elem_ty = elem_ty?;
        let mask_ty = operand_type(&args[nsrc]).or_else(|| self.operand_type_hint(&args[nsrc]))?;
        let (mask_elem_ty, out_count) = match &mask_ty {
            Type::Vector(q, n) => (q.base.clone(), *n),
            _ => return None,
        };
        let mask_sc = scalar_of(&mask_elem_ty)?;
        let mask_const = matches!(&args[nsrc], Operand::Var(v) if v.base.starts_with("__dcc_cl"));
        let mask_addr = self.aggregate_operand_addr(&args[nsrc], &mask_ty, span)?;
        let elem_size = elem_ty.size().max(1);
        let mask_elsz = mask_elem_ty.size().clamp(1, 8);
        if src_total == 0 || out_count == 0 || elem_size == 0 {
            return None;
        }
        let concat = self.new_temp_slot_addr((src_total * elem_size) as i64, 16, span);
        let mut acc = 0i64;
        for (addr, n) in src_infos {
            let bytes = (elem_size * n) as i64;
            self.copy_aggregate_between(concat, acc, addr, 0, bytes, span);
            acc += bytes;
        }
        for i in 0..out_count {
            let mut idx = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Load {
                    dst: idx,
                    base: mask_addr,
                    index: None,
                    disp: (i * mask_elsz) as i64,
                    width: mask_elsz as u8,
                    signed: !mask_const && mask_sc.signed,
                    volatile: false,
                },
                span,
            );
            if src_total.is_power_of_two() {
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: idx,
                        src: Value::Imm((src_total - 1) as i64),
                        width: 8,
                    },
                    span,
                );
            } else {
                let in_range = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: in_range,
                        lhs: Value::Reg(idx),
                        rhs: Value::Imm(src_total as i64),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::B,
                    },
                    span,
                );
                let clamped = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Select {
                        dst: clamped,
                        cond: in_range,
                        then_: Value::Reg(idx),
                        else_: Value::Imm(src_total as i64 - 1),
                    },
                    span,
                );
                idx = clamped;
            }
            if elem_size > 1 {
                if elem_size.is_power_of_two() {
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Shl,
                            dst: idx,
                            count: Value::Imm(elem_size.trailing_zeros() as i64),
                            width: 8,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::Imul {
                            dst: idx,
                            src: Value::Imm(elem_size as i64),
                            width: 8,
                        },
                        span,
                    );
                }
            }
            let src_ptr = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Lea {
                    dst: src_ptr,
                    base: concat,
                    index: Some((idx, 1)),
                    disp: 0,
                    width: 8,
                },
                span,
            );
            let disp = (i * elem_size) as i64;
            match elem_size {
                1 | 2 | 4 | 8 => {
                    let tmp = self.tmp_reg(RegClass::Gp, elem_size as u8);
                    self.emit(
                        MirInstKind::Load {
                            dst: tmp,
                            base: src_ptr,
                            index: None,
                            disp: 0,
                            width: elem_size as u8,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Store {
                            base: dst_addr,
                            index: None,
                            disp,
                            src: Value::Reg(tmp),
                            width: elem_size as u8,
                            volatile: false,
                        },
                        span,
                    );
                },
                16 => {
                    let (lo, hi) = self.load_u128_from_addr(src_ptr, 0, span);
                    self.store_u128_to_addr(dst_addr, disp, lo, hi, span);
                },
                _ => return None,
            }
        }
        Some(())
    }

    fn lower_builtin_call(
        &mut self,
        dst: Option<Reg>,
        name: &str,
        args: &[Operand],
        ret_ty: &Type,
        ssa_arg_tys: Option<&[Type]>,
        span: &Span,
    ) -> Option<()> {
        let int_sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 4,
            signed: true,
        };
        match name {
            "__builtin_prefetch" => {
                let Some(arg) = args.first() else {
                    return Some(());
                };
                let ptr_sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                };
                let v = self.lower_operand_value(arg, Some(ptr_sc), span)?;
                let v = self.coerce_value(v, arg, ptr_sc, span);
                let base = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                };
                let write = args.get(1).and_then(const_int_operand) == Some(1);
                let locality = args
                    .get(2)
                    .and_then(const_int_operand)
                    .unwrap_or(3)
                    .clamp(0, 3) as u8;
                self.emit(
                    MirInstKind::Prefetch {
                        base,
                        write,
                        locality,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_is_constant_evaluated" => {
                if let Some(dst) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Imm(0),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_nonzero_p" => {
                let known_nonzero = args
                    .first()
                    .and_then(const_int_operand)
                    .is_some_and(|v| v != 0);
                if let Some(dst) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Imm(if known_nonzero { 1 } else { 0 }),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_assume_aligned" => {
                let Some(dst) = dst else { return Some(()) };
                let ptr_sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                };
                let v = self.lower_operand_value(args.first()?, Some(ptr_sc), span)?;
                let v = self.coerce_value(v, &args[0], ptr_sc, span);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: v,
                        width: 8,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_alloca" | "alloca" | "__builtin_alloca_uninitialized" => {
                let dst = dst?;
                let size = self.const_operand_i64(args.first()?, 8)?;
                if size <= 0 || size > (1 << 20) {
                    return None;
                }
                let slot = self
                    .mir
                    .new_stack_slot(size, 16, Some("__dcc_alloca".to_string()));
                let addr = self.frame_addr(slot, span);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(addr),
                        width: 8,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_frame_address" | "__builtin_return_address" => {
                let dst = dst?;
                let level = const_int_operand(args.first()?)?;
                if level != 0 {
                    return None;
                }
                let base = Reg::Phys(PhysReg::gp(self.frame_base));
                let out = self.tmp_reg(RegClass::Gp, 8);
                if name == "__builtin_frame_address" {
                    self.emit(
                        MirInstKind::Lea {
                            dst: out,
                            base,
                            index: None,
                            disp: 0,
                            width: 8,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::Load {
                            dst: out,
                            base,
                            index: None,
                            disp: 8,
                            width: 8,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                }
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(out),
                        width: 8,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_ffs" | "__builtin_ffsl" | "__builtin_ffsll" => {
                let dst = dst?;
                let width = if name == "__builtin_ffs" { 4u8 } else { 8u8 };
                let arg_sc =
                    scalar_of(&operand_type(&args[0]).unwrap_or(Type::Int)).unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width,
                        signed: true,
                    });
                let v = self.lower_operand_value(&args[0], Some(arg_sc), span)?;
                let v = self.coerce_value(v, &args[0], arg_sc, span);
                let src = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, arg_sc, span),
                };
                let nonzero = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: nonzero,
                        lhs: Value::Reg(src),
                        rhs: Value::Imm(0),
                        width,
                        signed: arg_sc.signed,
                        is_float: false,
                        cc: Cc::Ne,
                    },
                    span,
                );
                let bits = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: bits,
                        src: Value::Reg(src),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::BitScan {
                        leading: false,
                        dst: bits,
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: bits,
                        src: Value::Imm(1),
                        width,
                    },
                    span,
                );
                let out = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Select {
                        dst: out,
                        cond: nonzero,
                        then_: Value::Reg(bits),
                        else_: Value::Imm(0),
                    },
                    span,
                );
                let ret_sc = scalar_of(ret_ty).unwrap_or(int_sc);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(out),
                        width: ret_sc.width.max(1),
                    },
                    span,
                );
                Some(())
            },
            "__builtin_isdigit" => {
                let dst = dst?;
                let v = self.lower_operand_value(&args[0], Some(int_sc), span)?;
                let v = self.coerce_value(v, &args[0], int_sc, span);
                let src = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, int_sc, span),
                };
                let work = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: work,
                        src: Value::Reg(src),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: work,
                        src: Value::Imm(0x30),
                        width: 4,
                    },
                    span,
                );
                let out = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: out,
                        lhs: Value::Reg(work),
                        rhs: Value::Imm(9),
                        width: 4,
                        signed: false,
                        is_float: false,
                        cc: Cc::Le,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(out),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_cpu_init" => {
                self.emit_cpu_init_call(span);
                Some(())
            },
            "__builtin_cpu_supports" => {
                let dst = dst?;
                let name = cpu_builtin_string_arg(args.first()?)?;
                crate::semantics::cpu_isa::lookup(&name)?;
                self.emit_cpu_init_call(span);
                let model =
                    self.sym_addr(crate::codegen::x86_64::ifunc::CPU_MODEL_NAME, false, span);
                let acc = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: acc,
                        src: Value::Imm(1),
                        width: 4,
                    },
                    span,
                );
                for b in crate::semantics::cpu_isa::cpuid_bits(&name) {
                    let slot = crate::semantics::cpu_isa::cache_slot(b.leaf, b.subleaf, b.reg)?;
                    let off = crate::semantics::cpu_isa::slot_offset(slot) as i64;
                    let val = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Load {
                            dst: val,
                            base: model,
                            index: None,
                            disp: off,
                            width: 4,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    let mask = 1i64 << (b.bit as u32 & 31);
                    let tmp = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Mov {
                            dst: tmp,
                            src: Value::Reg(val),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: tmp,
                            src: Value::Imm(mask),
                            width: 4,
                        },
                        span,
                    );
                    let ok = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: ok,
                            lhs: Value::Reg(tmp),
                            rhs: Value::Imm(0),
                            width: 4,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: acc,
                            src: Value::Reg(ok),
                            width: 4,
                        },
                        span,
                    );
                }
                let xcr0 = crate::semantics::cpu_isa::xcr0_mask(&name);
                if xcr0 != 0 {
                    let slot = crate::semantics::cpu_isa::SLOT_XCR0_LOW;
                    let off = crate::semantics::cpu_isa::slot_offset(slot) as i64;
                    let val = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Load {
                            dst: val,
                            base: model,
                            index: None,
                            disp: off,
                            width: 4,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    let tmp = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Mov {
                            dst: tmp,
                            src: Value::Reg(val),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: tmp,
                            src: Value::Imm(xcr0 as i64),
                            width: 4,
                        },
                        span,
                    );
                    let ok = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: ok,
                            lhs: Value::Reg(tmp),
                            rhs: Value::Imm(xcr0 as i64),
                            width: 4,
                            signed: false,
                            is_float: false,
                            cc: Cc::E,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: acc,
                            src: Value::Reg(ok),
                            width: 4,
                        },
                        span,
                    );
                }
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(acc),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_cpu_is" => {
                let dst = dst?;
                let name = cpu_builtin_string_arg(args.first()?)?;
                let matched = crate::semantics::cpu_isa::cpu_is_match(&name)?;
                let (slot, want) = match matched {
                    crate::semantics::cpu_isa::CpuIsMatch::Vendor(kind) => {
                        (crate::semantics::cpu_isa::SLOT_VENDOR_KIND, *kind)
                    },
                    crate::semantics::cpu_isa::CpuIsMatch::Type(t) => (
                        crate::semantics::cpu_isa::SLOT_CPU_TYPE,
                        crate::semantics::cpu_isa::type_id(t)?,
                    ),
                    crate::semantics::cpu_isa::CpuIsMatch::Subtype(s) => (
                        crate::semantics::cpu_isa::SLOT_CPU_SUBTYPE,
                        crate::semantics::cpu_isa::subtype_id(s)?,
                    ),
                };
                self.emit_cpu_init_call(span);
                let model =
                    self.sym_addr(crate::codegen::x86_64::ifunc::CPU_MODEL_NAME, false, span);
                let off = crate::semantics::cpu_isa::slot_offset(slot) as i64;
                let val = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Load {
                        dst: val,
                        base: model,
                        index: None,
                        disp: off,
                        width: 4,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                let out = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: out,
                        lhs: Value::Reg(val),
                        rhs: Value::Imm(want as i64),
                        width: 4,
                        signed: false,
                        is_float: false,
                        cc: Cc::E,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(out),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_setjmp" | "__builtin_longjmp" => {
                let ptr_ty = Type::Ptr(TyBox::new(QualType::new(Type::Void)));
                let buf = self.operand_as_address(args.first()?, span)?;
                if name == "__builtin_setjmp" {
                    let dst = dst?;
                    let slot = self
                        .mir
                        .new_stack_slot(256, 16, Some("__dcc_jmpbuf".to_string()));
                    let env = self.frame_addr(slot, span);
                    self.emit(
                        MirInstKind::Store {
                            base: buf,
                            index: None,
                            disp: 0,
                            src: Value::Reg(env),
                            width: 8,
                            volatile: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::CallRaw {
                            dst: Some(dst),
                            direct: Some("_setjmp".to_string()),
                            indirect: None,
                            args: vec![(Value::Reg(env), ptr_ty)],
                            ret_ty: Type::Int,
                            is_variadic: false,
                        },
                        span,
                    );
                } else {
                    let val_op = args.get(1)?;
                    let val = self.lower_operand_value(val_op, Some(int_sc), span)?;
                    let val = self.coerce_value(val, val_op, int_sc, span);
                    let env = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Load {
                            dst: env,
                            base: buf,
                            index: None,
                            disp: 0,
                            width: 8,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::CallRaw {
                            dst: None,
                            direct: Some("longjmp".to_string()),
                            indirect: None,
                            args: vec![(Value::Reg(env), ptr_ty), (val, Type::Int)],
                            ret_ty: Type::Void,
                            is_variadic: false,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_preserve_access_index"
            | "__builtin_speculation_safe_value"
            | "__builtin_extract_return_addr" => {
                let Some(dst) = dst else { return Some(()) };
                let ret_sc = scalar_of(ret_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                });
                let Some(arg) = args.first() else {
                    return Some(());
                };
                let v = self.lower_operand_value(arg, Some(ret_sc), span)?;
                let v = self.coerce_value(v, arg, ret_sc, span);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: v,
                        width: ret_sc.width.max(1),
                    },
                    span,
                );
                Some(())
            },
            "__builtin_unwind_init" | "__builtin___clear_cache" | "__builtin_clear_cache" => {
                Some(())
            },
            "__builtin_trap" | "__builtin_debugtrap" | "__builtin_unreachable" => {
                self.emit(
                    MirInstKind::Trap {
                        int3: name == "__builtin_debugtrap",
                    },
                    span,
                );
                if let Some(dst) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Imm(0),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_nan" | "__builtin_nanf" => {
                let Some(dst) = dst else { return Some(()) };
                let (bits, width) = if name.ends_with('f') {
                    (0x7fc0_0000u64, 4u8)
                } else {
                    (0x7ff8_0000_0000_0000u64, 8u8)
                };
                self.emit(MirInstKind::FloatConst { dst, bits, width }, span);
                Some(())
            },
            "__builtin_nans" | "__builtin_nansf" | "__builtin_nansl" | "__builtin_nansf128" => {
                let Some(dst) = dst else { return Some(()) };
                match name {
                    "__builtin_nansl" => {
                        let mut b = [0u8; 10];
                        b[0..8].copy_from_slice(&0x8000_0000_0000_0001u64.to_le_bytes());
                        b[8..10].copy_from_slice(&0x7fffu16.to_le_bytes());
                        let src = self.write_ld_const(FloatConst::LongDouble(b), span)?;
                        self.copy_aggregate_between(dst, 0, src, 0, 16, span);
                    },
                    "__builtin_nansf128" => {
                        let mut b = [0u8; 16];
                        b[8..16].copy_from_slice(&0x7fff_4000_0000_0000u64.to_le_bytes());
                        self.write_f128_bits(dst, &b, span)?;
                    },
                    "__builtin_nansf" => {
                        self.emit(
                            MirInstKind::FloatConst {
                                dst,
                                bits: 0x7f80_0001,
                                width: 4,
                            },
                            span,
                        );
                    },
                    _ => {
                        self.emit(
                            MirInstKind::FloatConst {
                                dst,
                                bits: 0x7ff0_0000_0000_0001,
                                width: 8,
                            },
                            span,
                        );
                    },
                }
                Some(())
            },
            "__builtin_clrsb" | "__builtin_clrsbl" | "__builtin_clrsbll" => {
                let dst = dst?;
                let width = if name == "__builtin_clrsb" { 4u8 } else { 8u8 };
                let bits = width as i64 * 8;
                let sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width,
                    signed: true,
                };
                let v = self.lower_operand_value(&args[0], Some(sc), span)?;
                let v = self.coerce_value(v, &args[0], sc, span);
                let x = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, sc, span),
                };
                let sign = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: sign,
                        src: Value::Reg(x),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Sar,
                        dst: sign,
                        count: Value::Imm(bits - 1),
                        width,
                    },
                    span,
                );
                let y = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: y,
                        src: Value::Reg(x),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: y,
                        src: Value::Reg(sign),
                        width,
                    },
                    span,
                );
                let nz = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: nz,
                        lhs: Value::Reg(y),
                        rhs: Value::Imm(0),
                        width,
                        signed: false,
                        is_float: false,
                        cc: Cc::Ne,
                    },
                    span,
                );
                let z = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: z,
                        src: Value::Reg(y),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::BitScan {
                        leading: true,
                        dst: z,
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: z,
                        src: Value::Imm(bits - 1),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: z,
                        src: Value::Imm(1),
                        width,
                    },
                    span,
                );
                let out = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Select {
                        dst: out,
                        cond: nz,
                        then_: Value::Reg(z),
                        else_: Value::Imm(bits - 1),
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(out),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_roundevenf128" | "__builtin_roundevenf128x" => {
                let dst = dst?;
                if let Operand::Float(c, _) = &args[0] {
                    let fc = c.coerce_to(&Type::Float128);
                    if let FloatConst::Float128(bits) = fc {
                        let rounded = crate::float128::roundeven(&bits);
                        self.write_f128_bits(dst, &rounded, span)?;
                        return Some(());
                    }
                }
                let arg_addr = self.float128_value_addr(&args[0], span)?;
                self.emit(
                    MirInstKind::CallRaw {
                        dst: Some(dst),
                        direct: Some("roundevenf128".to_string()),
                        indirect: None,
                        args: vec![(Value::Reg(arg_addr), Type::Float128)],
                        ret_ty: Type::Float128,
                        is_variadic: false,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_nanl"
            | "__builtin_infl"
            | "__builtin_huge_vall"
            | "__builtin_inff64x"
            | "__builtin_huge_valf64x" => {
                let Some(dst) = dst else { return Some(()) };
                let value = if name.contains("nan") {
                    FloatConst::F64(f64::NAN)
                } else {
                    FloatConst::F64(f64::INFINITY)
                }
                .coerce_to(&Type::LongDouble);
                let src = self.write_ld_const(value, span)?;
                self.copy_aggregate_between(dst, 0, src, 0, 16, span);
                Some(())
            },
            "__builtin_inff16" | "__builtin_huge_valf16" => {
                let Some(dst) = dst else { return Some(()) };
                self.emit(
                    MirInstKind::FloatConst {
                        dst,
                        bits: 0x7f80_0000u64,
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_inff32x" | "__builtin_huge_valf32x" => {
                let Some(dst) = dst else { return Some(()) };
                self.emit(
                    MirInstKind::FloatConst {
                        dst,
                        bits: 0x7ff0_0000_0000_0000u64,
                        width: 8,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_inff128" | "__builtin_huge_valf128" => {
                let Some(dst) = dst else { return Some(()) };
                let fc = FloatConst::F64(f64::INFINITY).coerce_to(&Type::Float128);
                let FloatConst::Float128(bits) = fc else {
                    return None;
                };
                self.write_f128_bits(dst, &bits, span)?;
                Some(())
            },
            "__builtin_dcc_this_cpu_read"
            | "__builtin_dcc_this_cpu_write"
            | "__builtin_dcc_this_cpu_add" => {
                self.lower_percpu_builtin(dst, name, args, ret_ty, span)
            },
            "__builtin_shuffle" => self.lower_shuffle_builtin(dst, args, ret_ty, span),
            "__builtin_isinf"
            | "__builtin_isinff"
            | "__builtin_isinfl"
            | "__builtin_isinf_sign"
            | "__builtin_isinf_signf"
            | "__builtin_isinf_signl" => {
                let Some(dst) = dst else {
                    let _ = args.first().and_then(|a| self.operand_type_hint(a));
                    return Some(());
                };
                let arg = args.first()?;
                let fallback = if matches!(name, "__builtin_isinff" | "__builtin_isinf_signf") {
                    4
                } else {
                    8
                };
                let with_sign = name.contains("isinf_sign");
                let res = self.emit_float_isinf(arg, fallback, with_sign, span)?;
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(res),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_signbit" | "__builtin_signbitf" | "__builtin_signbitl" => {
                let Some(dst) = dst else { return Some(()) };
                let arg = args.first()?;
                let fallback = if name == "__builtin_signbitf" { 4 } else { 8 };
                let res = self.emit_float_signbit(arg, fallback, span)?;
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(res),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_abs" | "__builtin_labs" | "__builtin_llabs" => {
                let Some(dst) = dst else { return Some(()) };
                let sc = scalar_of(ret_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: if name == "__builtin_abs" { 4 } else { 8 },
                    signed: true,
                });
                if sc.is_float || !matches!(sc.width, 4 | 8) {
                    return None;
                }
                let v = self.lower_operand_value(&args[0], Some(sc), span)?;
                let v = self.coerce_value(v, &args[0], sc, span);
                let src = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, sc, span),
                };
                let neg = self.tmp_reg(RegClass::Gp, sc.width);
                self.emit(
                    MirInstKind::Mov {
                        dst: neg,
                        src: Value::Reg(src),
                        width: sc.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Unary {
                        op: UnaryOp::Neg,
                        dst: neg,
                        width: sc.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::CmovCmp {
                        dst,
                        lhs: Value::Reg(src),
                        rhs: Value::Imm(0),
                        cmp_width: sc.width,
                        signed: true,
                        cc: Cc::L,
                        then_: Value::Reg(neg),
                        else_: Value::Reg(src),
                        width: sc.width,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_isfinite"
            | "__builtin_isfinitef"
            | "__builtin_isfinitel"
            | "__builtin_isfinitef128" => {
                let Some(dst) = dst else { return Some(()) };
                let arg_ty = operand_type(&args[0])
                    .or_else(|| self.operand_type_hint(&args[0]))
                    .unwrap_or(Type::Double);
                if matches!(arg_ty, Type::LongDouble) {
                    let addr = self.long_double_value_addr(&args[0], span)?;
                    let hi = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Load {
                            dst: hi,
                            base: addr,
                            index: None,
                            disp: 8,
                            width: 4,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: hi,
                            src: Value::Imm(0x7fff),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::CmpSet {
                            dst,
                            lhs: Value::Reg(hi),
                            rhs: Value::Imm(0x7fff),
                            width: 4,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                    return Some(());
                }
                if matches!(arg_ty, Type::Float128) {
                    let addr = self.float128_value_addr(&args[0], span)?;
                    let hi = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Load {
                            dst: hi,
                            base: addr,
                            index: None,
                            disp: 8,
                            width: 8,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    let exp_mask = self.materialize_imm(
                        0x7fff_0000_0000_0000u64 as i64,
                        Scalar {
                            is_float: false,
                            width: 8,
                            signed: false,
                            is_bool: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: hi,
                            src: Value::Reg(exp_mask),
                            width: 8,
                        },
                        span,
                    );
                    let all_ones = self.materialize_imm(
                        0x7fff_0000_0000_0000u64 as i64,
                        Scalar {
                            is_float: false,
                            width: 8,
                            signed: false,
                            is_bool: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::CmpSet {
                            dst,
                            lhs: Value::Reg(hi),
                            rhs: Value::Reg(all_ones),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                    return Some(());
                }
                let (src, sc) = self.builtin_float_source(&args[0], 8, span)?;
                let bits = self.float_bits_gp(src, sc, span)?;
                let abs = self.tmp_reg(RegClass::Gp, sc.width);
                self.emit(
                    MirInstKind::Mov {
                        dst: abs,
                        src: Value::Reg(bits),
                        width: sc.width,
                    },
                    span,
                );
                let (mask, inf_bits) = if sc.width == 4 {
                    (0x7fff_ffffi64, 0x7f80_0000i64)
                } else {
                    (0x7fff_ffff_ffff_ffffu64 as i64, 0x7ff0_0000_0000_0000u64 as i64)
                };
                let mask_reg = self.materialize_imm(
                    mask,
                    Scalar {
                        is_float: false,
                        width: sc.width,
                        signed: false,
                        is_bool: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: abs,
                        src: Value::Reg(mask_reg),
                        width: sc.width,
                    },
                    span,
                );
                let inf_reg = self.materialize_imm(
                    inf_bits,
                    Scalar {
                        is_float: false,
                        width: sc.width,
                        signed: false,
                        is_bool: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::CmpSet {
                        dst,
                        lhs: Value::Reg(abs),
                        rhs: Value::Reg(inf_reg),
                        width: sc.width,
                        signed: false,
                        is_float: false,
                        cc: Cc::B,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_popcount"
            | "__builtin_popcountl"
            | "__builtin_popcountll"
            | "__builtin_parity"
            | "__builtin_parityl"
            | "__builtin_parityll" => {
                let dst = dst?;
                let width = if name.ends_with('l') { 8u8 } else { 4u8 };
                let sc = Scalar {
                    is_float: false,
                    width,
                    signed: false,
                    is_bool: false,
                };
                let x = self.lower_operand_value(&args[0], Some(sc), span)?;
                let x = match x {
                    Value::Reg(r) => r,
                    Value::Imm(v) => self.materialize_imm(v, sc, span),
                };
                let work = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: work,
                        src: Value::Reg(x),
                        width,
                    },
                    span,
                );
                let (m1, m2, m4, h01) = if width == 4 {
                    (0x5555_5555i64, 0x3333_3333i64, 0x0f0f_0f0fi64, 0x0101_0101i64)
                } else {
                    (
                        0x5555_5555_5555_5555u64 as i64,
                        0x3333_3333_3333_3333u64 as i64,
                        0x0f0f_0f0f_0f0f_0f0fu64 as i64,
                        0x0101_0101_0101_0101u64 as i64,
                    )
                };
                let tmp = self.tmp_reg(RegClass::Gp, width);
                // x = x - ((x >> 1) & 0x55..)
                self.emit(
                    MirInstKind::Mov {
                        dst: tmp,
                        src: Value::Reg(work),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: tmp,
                        count: Value::Imm(1),
                        width,
                    },
                    span,
                );
                let m1r = self.materialize_imm(m1, sc, span);
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: tmp,
                        src: Value::Reg(m1r),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: work,
                        src: Value::Reg(tmp),
                        width,
                    },
                    span,
                );
                // x = (x & 0x33..) + ((x >> 2) & 0x33..)
                self.emit(
                    MirInstKind::Mov {
                        dst: tmp,
                        src: Value::Reg(work),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: tmp,
                        count: Value::Imm(2),
                        width,
                    },
                    span,
                );
                let m2r = self.materialize_imm(m2, sc, span);
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: tmp,
                        src: Value::Reg(m2r),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: work,
                        src: Value::Reg(m2r),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: work,
                        src: Value::Reg(tmp),
                        width,
                    },
                    span,
                );
                // x = (x + (x >> 4)) & 0x0f..
                self.emit(
                    MirInstKind::Mov {
                        dst: tmp,
                        src: Value::Reg(work),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: tmp,
                        count: Value::Imm(4),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: work,
                        src: Value::Reg(tmp),
                        width,
                    },
                    span,
                );
                let m4r = self.materialize_imm(m4, sc, span);
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: work,
                        src: Value::Reg(m4r),
                        width,
                    },
                    span,
                );
                // mul by 0x0101.. then shift right by width*8 - 8
                self.emit(
                    MirInstKind::Imul {
                        dst: work,
                        src: Value::Imm(h01),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: work,
                        count: Value::Imm(width as i64 * 8 - 8),
                        width,
                    },
                    span,
                );
                if name.contains("parity") {
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: work,
                            src: Value::Imm(1),
                            width,
                        },
                        span,
                    );
                }
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(work),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_isnan" | "__builtin_isnanf" | "__builtin_isnanl" | "__builtin_isnanf128" => {
                let Some(dst) = dst else { return Some(()) };
                let arg_ty = operand_type(&args[0])
                    .or_else(|| self.operand_type_hint(&args[0]))
                    .unwrap_or(Type::Double);
                if matches!(arg_ty, Type::LongDouble) {
                    let addr = self.long_double_value_addr(&args[0], span)?;
                    let out = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::X87Cmp {
                            dst: out,
                            op: X87CmpKind::Ne,
                            lhs: Self::ld_mem(addr, 0, 16),
                            rhs: Self::ld_mem(addr, 0, 16),
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(out),
                            width: 4,
                        },
                        span,
                    );
                    return Some(());
                }
                if matches!(arg_ty, Type::Float128) {
                    // IEEE binary128: exponent all-ones and nonzero fraction.
                    let addr = self.float128_value_addr(&args[0], span)?;
                    let lo = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Load {
                            dst: lo,
                            base: addr,
                            index: None,
                            disp: 0,
                            width: 8,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    let hi = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Load {
                            dst: hi,
                            base: addr,
                            index: None,
                            disp: 8,
                            width: 8,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    let exp = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: exp,
                            src: Value::Reg(hi),
                            width: 8,
                        },
                        span,
                    );
                    let exp_mask = self.materialize_imm(
                        0x7fff_0000_0000_0000u64 as i64,
                        Scalar {
                            is_float: false,
                            width: 8,
                            signed: false,
                            is_bool: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: exp,
                            src: Value::Reg(exp_mask),
                            width: 8,
                        },
                        span,
                    );
                    let exp_ok = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: exp_ok,
                            lhs: Value::Reg(exp),
                            rhs: Value::Imm(0x7fff_0000_0000_0000u64 as i64),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::E,
                        },
                        span,
                    );
                    let frac_mask = self.materialize_imm(
                        0x0000_ffff_ffff_ffffu64 as i64,
                        Scalar {
                            is_float: false,
                            width: 8,
                            signed: false,
                            is_bool: false,
                        },
                        span,
                    );
                    let frac = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: frac,
                            src: Value::Reg(hi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: frac,
                            src: Value::Reg(frac_mask),
                            width: 8,
                        },
                        span,
                    );
                    let frac_ok = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: frac_ok,
                            lhs: Value::Reg(frac),
                            rhs: Value::Imm(0),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                    let lo_ok = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: lo_ok,
                            lhs: Value::Reg(lo),
                            rhs: Value::Imm(0),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::Ne,
                        },
                        span,
                    );
                    let frac_any = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Mov {
                            dst: frac_any,
                            src: Value::Reg(frac_ok),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Or,
                            dst: frac_any,
                            src: Value::Reg(lo_ok),
                            width: 4,
                        },
                        span,
                    );
                    let out = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::Mov {
                            dst: out,
                            src: Value::Reg(exp_ok),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: out,
                            src: Value::Reg(frac_any),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(out),
                            width: 4,
                        },
                        span,
                    );
                    return Some(());
                }
                let sc = scalar_of(&arg_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: true,
                    width: if name.ends_with('f') { 4 } else { 8 },
                    signed: true,
                });
                if !sc.is_float {
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Imm(0),
                            width: 4,
                        },
                        span,
                    );
                    return Some(());
                }
                let v = self.lower_operand_value(&args[0], Some(sc), span)?;
                let v = self.coerce_value(v, &args[0], sc, span);
                let src = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, sc, span),
                };
                self.emit(
                    MirInstKind::CmpSet {
                        dst,
                        lhs: Value::Reg(src),
                        rhs: Value::Reg(src),
                        width: sc.width,
                        signed: true,
                        is_float: true,
                        cc: Cc::Ne,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_inf" | "__builtin_inff" | "__builtin_huge_val" | "__builtin_huge_valf" => {
                let dst = dst?;
                let (bits, width) = if matches!(name, "__builtin_inff" | "__builtin_huge_valf") {
                    (0x7f80_0000u64, 4u8)
                } else {
                    (0x7ff0_0000_0000_0000u64, 8u8)
                };
                self.emit(MirInstKind::FloatConst { dst, bits, width }, span);
                Some(())
            },
            "__builtin_apply_args" => {
                let slot = self.mir.new_stack_slot(448, 16, None);
                let addr = self.frame_addr(slot, span);
                for (idx, reg) in [7u8, 6, 2, 1, 8, 9].into_iter().enumerate() {
                    self.emit(
                        MirInstKind::Store {
                            base: addr,
                            index: None,
                            disp: (idx * 8) as i64,
                            src: Value::Reg(Reg::Phys(PhysReg::gp(reg))),
                            width: 8,
                            volatile: false,
                        },
                        span,
                    );
                }
                for k in 0..8u32 {
                    self.emit(
                        MirInstKind::Store {
                            base: addr,
                            index: None,
                            disp: (48 + k * 16) as i64,
                            src: Value::Reg(Reg::Phys(PhysReg::xmm(k as u8))),
                            width: 16,
                            volatile: false,
                        },
                        span,
                    );
                }
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(addr),
                            width: 8,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_apply" => {
                let ptr_sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                };
                if const_int_operand(args.get(2).unwrap_or(&Operand::Int(0)))
                    .map(|v| v <= 0)
                    .unwrap_or(true)
                {
                    if let Some(d) = dst {
                        self.emit(
                            MirInstKind::Mov {
                                dst: d,
                                src: Value::Imm(0),
                                width: 8,
                            },
                            span,
                        );
                    }
                    return Some(());
                }
                let fn_val = self.lower_operand_value(&args[0], Some(ptr_sc), span)?;
                let fn_val = self.coerce_value(fn_val, &args[0], ptr_sc, span);
                let fn_reg = match fn_val {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                };
                let buf_val = self.lower_operand_value(&args[1], Some(ptr_sc), span)?;
                let buf_val = self.coerce_value(buf_val, &args[1], ptr_sc, span);
                let buf_reg = match buf_val {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                };
                let mut call_args: Vec<(Value, Type)> = Vec::with_capacity(6);
                for idx in 0..6u32 {
                    let r = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Load {
                            dst: r,
                            base: buf_reg,
                            index: None,
                            disp: (idx * 8) as i64,
                            width: 8,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    call_args.push((Value::Reg(r), Type::ULong));
                }
                let res_slot = self.mir.new_stack_slot(16, 8, None);
                let res_addr = self.frame_addr(res_slot, span);
                let ret_reg = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CallRaw {
                        dst: Some(ret_reg),
                        direct: None,
                        indirect: Some(fn_reg),
                        args: call_args,
                        ret_ty: Type::ULong,
                        is_variadic: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: res_addr,
                        index: None,
                        disp: 0,
                        src: Value::Reg(ret_reg),
                        width: 8,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: res_addr,
                        index: None,
                        disp: 8,
                        src: Value::Imm(0),
                        width: 8,
                        volatile: false,
                    },
                    span,
                );
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(res_addr),
                            width: 8,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_return" => {
                let ptr_sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                };
                let Some(arg) = args.first() else {
                    return Some(());
                };
                let pv = self.lower_operand_value(arg, Some(ptr_sc), span)?;
                let pv = self.coerce_value(pv, arg, ptr_sc, span);
                let ptr = match pv {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                };
                let val = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Load {
                        dst: val,
                        base: ptr,
                        index: None,
                        disp: 0,
                        width: 8,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                self.early_return = Some((self.cur_block, Value::Reg(val)));
                self.stop_block = true;
                Some(())
            },
            "__sync_fetch_and_add"
            | "__sync_fetch_and_sub"
            | "__sync_fetch_and_or"
            | "__sync_fetch_and_and"
            | "__sync_fetch_and_xor"
            | "__sync_fetch_and_nand"
            | "__sync_add_and_fetch"
            | "__sync_sub_and_fetch"
            | "__sync_or_and_fetch"
            | "__sync_and_and_fetch"
            | "__sync_xor_and_fetch"
            | "__sync_nand_and_fetch"
            | "__sync_bool_compare_and_swap"
            | "__sync_val_compare_and_swap"
            | "__sync_lock_test_and_set"
            | "__sync_lock_release" => self.lower_sync_builtin(dst, name, args, ret_ty, span),
            "fegetround" => {
                let slot = self.new_temp_slot_addr(8, 4, span);
                let mem = MemOperand::new(slot, None, 0, 4, false);
                self.emit(
                    MirInstKind::X87Env {
                        op: X87EnvOp::StMxcsr,
                        dst: None,
                        mem: Some(mem),
                    },
                    span,
                );
                let raw = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Load {
                        dst: raw,
                        base: slot,
                        index: None,
                        disp: 0,
                        width: 4,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                let out = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: out,
                        src: Value::Reg(raw),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: out,
                        src: Value::Imm(0x6000),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: out,
                        count: Value::Imm(3),
                        width: 4,
                    },
                    span,
                );
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(out),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "fesetround" | "feclearexcept" | "feraiseexcept" | "fetestexcept" => {
                if args.is_empty() {
                    if let Some(d) = dst {
                        self.emit(
                            MirInstKind::Mov {
                                dst: d,
                                src: Value::Imm(0),
                                width: 4,
                            },
                            span,
                        );
                    }
                    return Some(());
                }
                let v = self.lower_operand_value(&args[0], Some(int_sc), span)?;
                let v = self.coerce_value(v, &args[0], int_sc, span);
                let v = match v {
                    Value::Reg(r) => Value::Reg(r),
                    Value::Imm(x) => Value::Reg(self.materialize_imm(x, int_sc, span)),
                };
                let mask = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: mask,
                        src: v,
                        width: 4,
                    },
                    span,
                );
                let slot = self.new_temp_slot_addr(8, 4, span);
                let mem = MemOperand::new(slot, None, 0, 4, false);
                match name {
                    "fesetround" => {
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: mask,
                                src: Value::Imm(0xC00),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Shl,
                                dst: mask,
                                count: Value::Imm(3),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::StMxcsr,
                                dst: None,
                                mem: Some(mem),
                            },
                            span,
                        );
                        let cur = self.tmp_reg(RegClass::Gp, 4);
                        self.emit(
                            MirInstKind::Load {
                                dst: cur,
                                base: slot,
                                index: None,
                                disp: 0,
                                width: 4,
                                signed: false,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: cur,
                                src: Value::Imm(-24577),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::Or,
                                dst: cur,
                                src: Value::Reg(mask),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Store {
                                base: slot,
                                index: None,
                                disp: 0,
                                src: Value::Reg(cur),
                                width: 4,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::LdMxcsr,
                                dst: None,
                                mem: Some(mem),
                            },
                            span,
                        );
                    },
                    "feclearexcept" => {
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: mask,
                                src: Value::Imm(0x3F),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Unary {
                                op: UnaryOp::Not,
                                dst: mask,
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::StMxcsr,
                                dst: None,
                                mem: Some(mem),
                            },
                            span,
                        );
                        let cur = self.tmp_reg(RegClass::Gp, 4);
                        self.emit(
                            MirInstKind::Load {
                                dst: cur,
                                base: slot,
                                index: None,
                                disp: 0,
                                width: 4,
                                signed: false,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: cur,
                                src: Value::Reg(mask),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Store {
                                base: slot,
                                index: None,
                                disp: 0,
                                src: Value::Reg(cur),
                                width: 4,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::LdMxcsr,
                                dst: None,
                                mem: Some(mem),
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::Fnclex,
                                dst: None,
                                mem: None,
                            },
                            span,
                        );
                    },
                    "feraiseexcept" => {
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: mask,
                                src: Value::Imm(0x3F),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::StMxcsr,
                                dst: None,
                                mem: Some(mem),
                            },
                            span,
                        );
                        let cur = self.tmp_reg(RegClass::Gp, 4);
                        self.emit(
                            MirInstKind::Load {
                                dst: cur,
                                base: slot,
                                index: None,
                                disp: 0,
                                width: 4,
                                signed: false,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::Or,
                                dst: cur,
                                src: Value::Reg(mask),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Store {
                                base: slot,
                                index: None,
                                disp: 0,
                                src: Value::Reg(cur),
                                width: 4,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::LdMxcsr,
                                dst: None,
                                mem: Some(mem),
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::Fwait,
                                dst: None,
                                mem: None,
                            },
                            span,
                        );
                    },
                    _ => {
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: mask,
                                src: Value::Imm(0x3F),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::StMxcsr,
                                dst: None,
                                mem: Some(mem),
                            },
                            span,
                        );
                        let cur = self.tmp_reg(RegClass::Gp, 4);
                        self.emit(
                            MirInstKind::Load {
                                dst: cur,
                                base: slot,
                                index: None,
                                disp: 0,
                                width: 4,
                                signed: false,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: cur,
                                src: Value::Imm(0x3F),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: cur,
                                src: Value::Reg(mask),
                                width: 4,
                            },
                            span,
                        );
                        let status = self.tmp_reg(RegClass::Gp, 4);
                        self.emit(
                            MirInstKind::X87Env {
                                op: X87EnvOp::FnstswAx,
                                dst: Some(status),
                                mem: None,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: status,
                                src: Value::Imm(0x3F),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: status,
                                src: Value::Reg(mask),
                                width: 4,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::Or,
                                dst: cur,
                                src: Value::Reg(status),
                                width: 4,
                            },
                            span,
                        );
                        if let Some(d) = dst {
                            self.emit(
                                MirInstKind::Mov {
                                    dst: d,
                                    src: Value::Reg(cur),
                                    width: 4,
                                },
                                span,
                            );
                        }
                        return Some(());
                    },
                }
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Imm(0),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_va_start" | "__builtin_c23_va_start" => {
                let ap_addr = self.operand_as_address(args.first()?, span)?;
                let slot = self.va_reg_save_slot?;
                let reg_save = self.frame_addr(slot, span);
                let gp_off = (self.va_named_gp as i64) * 8;
                let fp_off = 48 + (self.va_named_xmm as i64) * 16;
                self.emit(
                    MirInstKind::Store {
                        base: ap_addr,
                        index: None,
                        disp: 0,
                        src: Value::Imm(gp_off),
                        width: 4,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: ap_addr,
                        index: None,
                        disp: 4,
                        src: Value::Imm(fp_off),
                        width: 4,
                        volatile: false,
                    },
                    span,
                );
                let ovf = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Lea {
                        dst: ovf,
                        base: Reg::Phys(PhysReg::gp(self.frame_base)),
                        index: None,
                        disp: self.va_overflow_disp,
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: ap_addr,
                        index: None,
                        disp: 8,
                        src: Value::Reg(ovf),
                        width: 8,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: ap_addr,
                        index: None,
                        disp: 16,
                        src: Value::Reg(reg_save),
                        width: 8,
                        volatile: false,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_va_end" => Some(()),
            "__builtin_va_copy" => {
                if args.len() < 2 {
                    return None;
                }
                let dst = self.operand_as_address(&args[0], span)?;
                let src = self.operand_as_address(&args[1], span)?;
                self.copy_aggregate_between(dst, 0, src, 0, 24, span);
                Some(())
            },
            "__builtin_bswap16" | "__builtin_bswap32" | "__builtin_bswap64" => {
                let dst = dst?;
                let width = match name {
                    "__builtin_bswap16" => 2,
                    "__builtin_bswap32" => 4,
                    _ => 8,
                };
                let arg_sc =
                    scalar_of(&operand_type(&args[0]).unwrap_or(Type::UInt)).unwrap_or(int_sc);
                let v = self.lower_operand_value(&args[0], Some(arg_sc), span)?;
                let v = self.coerce_value(v, &args[0], arg_sc, span);
                self.emit(MirInstKind::Mov { dst, src: v, width }, span);
                self.emit(MirInstKind::Bswap { dst, width }, span);
                Some(())
            },
            "__builtin_bswap128" => {
                let dst_addr = dst?;
                let (lo, hi) = self.read_u128_operand(args.first()?, span)?;
                let slo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: slo,
                        src: Value::Reg(lo),
                        width: 8,
                    },
                    span,
                );
                self.emit(MirInstKind::Bswap { dst: slo, width: 8 }, span);
                let shi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: shi,
                        src: Value::Reg(hi),
                        width: 8,
                    },
                    span,
                );
                self.emit(MirInstKind::Bswap { dst: shi, width: 8 }, span);
                self.store_u128_to_addr(dst_addr, 0, shi, slo, span);
                Some(())
            },
            "__builtin_expect" | "__builtin_expect_with_probability" => {
                let dst = dst?;
                let ret_sc = scalar_of(ret_ty).unwrap_or(int_sc);
                let v = self.lower_operand_value(&args[0], Some(ret_sc), span)?;
                let v = self.coerce_value(v, &args[0], ret_sc, span);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: v,
                        width: ret_sc.width.max(1),
                    },
                    span,
                );
                Some(())
            },
            "__builtin_constant_p" => {
                let dst = dst?;
                let v = matches!(
                    args.first(),
                    Some(
                        Operand::Int(_)
                            | Operand::IntTy(..)
                            | Operand::Float(..)
                            | Operand::Str(..)
                    )
                );
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(if v { 1 } else { 0 }),
                        width: 4,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_object_size" | "__builtin_dynamic_object_size" => {
                let dst = dst?;
                let size: i64 = match args.first().map(operand_type) {
                    Some(Some(Type::Ptr(q))) => {
                        let sz = q.base.size();
                        if sz > 0 {
                            sz as i64
                        } else {
                            -1
                        }
                    },
                    _ => -1,
                };
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(size),
                        width: 8,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_clz" | "__builtin_clzl" | "__builtin_clzll" | "__builtin_ctz"
            | "__builtin_ctzl" | "__builtin_ctzll" => {
                let dst = dst?;
                let leading = name.contains("clz");
                let width = if name.ends_with('l') { 8u8 } else { 4u8 };
                let arg_ty = operand_type(&args[0]).unwrap_or(Type::UInt);
                let sc = scalar_of(&arg_ty).unwrap_or(int_sc);
                let v = self.lower_operand_value(&args[0], Some(sc), span)?;
                let v = self.coerce_value(v, &args[0], sc, span);
                let work = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: work,
                        src: v,
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::BitScan {
                        leading,
                        dst: work,
                        width,
                    },
                    span,
                );
                if leading {
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Xor,
                            dst: work,
                            src: Value::Imm(width as i64 * 8 - 1),
                            width,
                        },
                        span,
                    );
                }
                let ret_sc = scalar_of(ret_ty).unwrap_or(int_sc);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(work),
                        width: if ret_sc.width <= 4 { 4 } else { width },
                    },
                    span,
                );
                Some(())
            },
            "__builtin_shl_overflow" | "__builtin_shr_overflow" => {
                if args.len() < 3 {
                    return None;
                }
                let res_ty = Self::pointee_type_of_operand(&args[2])
                    .or_else(|| operand_type(&args[0]))
                    .unwrap_or(Type::Int);
                let sc = scalar_of(&res_ty).unwrap_or(int_sc);
                if sc.is_float || !matches!(sc.width, 4 | 8) {
                    return None;
                }
                let count = const_int_operand(&args[1])?;
                let a = self.lower_operand_value(&args[0], Some(sc), span)?;
                let a = self.coerce_value(a, &args[0], sc, span);
                let a_reg = match a {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, sc, span),
                };
                let ptr = self.operand_as_address(&args[2], span)?;
                let bits = sc.width as i64 * 8;
                let result = self.tmp_reg(RegClass::Gp, sc.width);
                let overflow = self.tmp_reg(RegClass::Gp, 4);
                if count < 0 || count >= bits {
                    self.emit(
                        MirInstKind::Mov {
                            dst: result,
                            src: Value::Imm(0),
                            width: sc.width,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst: overflow,
                            src: Value::Imm(1),
                            width: 4,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::Mov {
                            dst: result,
                            src: Value::Reg(a_reg),
                            width: sc.width,
                        },
                        span,
                    );
                    if count > 0 {
                        let op = if name == "__builtin_shl_overflow" {
                            ShiftOp::Shl
                        } else if sc.signed {
                            ShiftOp::Sar
                        } else {
                            ShiftOp::Shr
                        };
                        self.emit(
                            MirInstKind::Shift {
                                op,
                                dst: result,
                                count: Value::Imm(count),
                                width: sc.width,
                            },
                            span,
                        );
                    }
                    if name == "__builtin_shl_overflow" && count > 0 {
                        let rt = self.tmp_reg(RegClass::Gp, sc.width);
                        self.emit(
                            MirInstKind::Mov {
                                dst: rt,
                                src: Value::Reg(result),
                                width: sc.width,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Shift {
                                op: if sc.signed { ShiftOp::Sar } else { ShiftOp::Shr },
                                dst: rt,
                                count: Value::Imm(count),
                                width: sc.width,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::CmpSet {
                                dst: overflow,
                                lhs: Value::Reg(rt),
                                rhs: Value::Reg(a_reg),
                                width: sc.width,
                                signed: sc.signed,
                                is_float: false,
                                cc: Cc::Ne,
                            },
                            span,
                        );
                    } else {
                        self.emit(
                            MirInstKind::Mov {
                                dst: overflow,
                                src: Value::Imm(0),
                                width: 4,
                            },
                            span,
                        );
                    }
                }
                self.emit(
                    MirInstKind::Store {
                        base: ptr,
                        index: None,
                        disp: 0,
                        src: Value::Reg(result),
                        width: sc.width,
                        volatile: false,
                    },
                    span,
                );
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(overflow),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_addc" | "__builtin_subc" => {
                if args.len() < 4 {
                    return None;
                }
                let sc = scalar_of(ret_ty)
                    .or_else(|| operand_type(&args[0]).and_then(|t| scalar_of(&t)))
                    .unwrap_or(int_sc);
                if sc.is_float || !matches!(sc.width, 4 | 8) {
                    return None;
                }
                let is_add = name == "__builtin_addc";
                let a = self.lower_operand_value(&args[0], Some(sc), span)?;
                let a = self.coerce_value(a, &args[0], sc, span);
                let a_reg = match a {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, sc, span),
                };
                let b = self.lower_operand_value(&args[1], Some(sc), span)?;
                let b = self.coerce_value(b, &args[1], sc, span);
                let b_reg = match b {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, sc, span),
                };
                let cin = self.lower_operand_value(&args[2], Some(sc), span)?;
                let cin = self.coerce_value(cin, &args[2], sc, span);
                let cin_reg = match cin {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, sc, span),
                };
                let ptr = self.operand_as_address(&args[3], span)?;
                let res1 = self.tmp_reg(RegClass::Gp, sc.width);
                self.emit(
                    MirInstKind::Mov {
                        dst: res1,
                        src: Value::Reg(a_reg),
                        width: sc.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: if is_add { AluOp::Add } else { AluOp::Sub },
                        dst: res1,
                        src: Value::Reg(b_reg),
                        width: sc.width,
                    },
                    span,
                );
                let c1 = self.tmp_reg(RegClass::Gp, 4);
                if is_add {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: c1,
                            lhs: Value::Reg(res1),
                            rhs: Value::Reg(a_reg),
                            width: sc.width,
                            signed: false,
                            is_float: false,
                            cc: Cc::B,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: c1,
                            lhs: Value::Reg(a_reg),
                            rhs: Value::Reg(b_reg),
                            width: sc.width,
                            signed: false,
                            is_float: false,
                            cc: Cc::B,
                        },
                        span,
                    );
                }
                let res2 = self.tmp_reg(RegClass::Gp, sc.width);
                self.emit(
                    MirInstKind::Mov {
                        dst: res2,
                        src: Value::Reg(res1),
                        width: sc.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: if is_add { AluOp::Add } else { AluOp::Sub },
                        dst: res2,
                        src: Value::Reg(cin_reg),
                        width: sc.width,
                    },
                    span,
                );
                let c2 = self.tmp_reg(RegClass::Gp, 4);
                if is_add {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: c2,
                            lhs: Value::Reg(res2),
                            rhs: Value::Reg(res1),
                            width: sc.width,
                            signed: false,
                            is_float: false,
                            cc: Cc::B,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: c2,
                            lhs: Value::Reg(res1),
                            rhs: Value::Reg(cin_reg),
                            width: sc.width,
                            signed: false,
                            is_float: false,
                            cc: Cc::B,
                        },
                        span,
                    );
                }
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Or,
                        dst: c1,
                        src: Value::Reg(c2),
                        width: 4,
                    },
                    span,
                );
                let carry_ty = Self::pointee_type_of_operand(&args[3]).unwrap_or(Type::UChar);
                let carry_sc = scalar_of(&carry_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 1,
                    signed: false,
                });
                self.emit(
                    MirInstKind::Store {
                        base: ptr,
                        index: None,
                        disp: 0,
                        src: Value::Reg(c1),
                        width: carry_sc.width,
                        volatile: false,
                    },
                    span,
                );
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(res2),
                            width: sc.width,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_overflow_p" | "__builtin_add_overflow_p" | "__builtin_sub_overflow_p" => {
                if args.len() < 2 {
                    return None;
                }
                let result_ty = ssa_arg_tys
                    .and_then(|t| t.get(2).cloned())
                    .or_else(|| operand_type(&args[2]))
                    .or_else(|| ssa_arg_tys.and_then(|t| t.first().cloned()))
                    .or_else(|| operand_type(&args[0]))
                    .unwrap_or(Type::Int);
                let size = result_ty.size();
                if !(1..=8).contains(&size) {
                    return None;
                }
                let unsigned = matches!(
                    result_ty,
                    Type::Bool
                        | Type::UChar
                        | Type::UShort
                        | Type::UInt
                        | Type::ULong
                        | Type::ULongLong
                );
                let bits = if matches!(result_ty, Type::Bool) {
                    1usize
                } else {
                    size * 8
                };
                let (alo, ahi) = self.read_u128_operand(&args[0], span)?;
                let (blo, bhi) = self.read_u128_operand(&args[1], span)?;
                let is_sub = name.contains("sub");
                let rlo = self.tmp_reg(RegClass::Gp, 8);
                let rhi = self.tmp_reg(RegClass::Gp, 8);
                if is_sub {
                    let borrow = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: borrow,
                            lhs: Value::Reg(alo),
                            rhs: Value::Reg(blo),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::B,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst: rlo,
                            src: Value::Reg(alo),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Sub,
                            dst: rlo,
                            src: Value::Reg(blo),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst: rhi,
                            src: Value::Reg(ahi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Sub,
                            dst: rhi,
                            src: Value::Reg(bhi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Sub,
                            dst: rhi,
                            src: Value::Reg(borrow),
                            width: 8,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::Mov {
                            dst: rlo,
                            src: Value::Reg(alo),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Add,
                            dst: rlo,
                            src: Value::Reg(blo),
                            width: 8,
                        },
                        span,
                    );
                    let carry = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: carry,
                            lhs: Value::Reg(rlo),
                            rhs: Value::Reg(alo),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::B,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst: rhi,
                            src: Value::Reg(ahi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Add,
                            dst: rhi,
                            src: Value::Reg(bhi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Add,
                            dst: rhi,
                            src: Value::Reg(carry),
                            width: 8,
                        },
                        span,
                    );
                }
                let fit = self.tmp_reg(RegClass::Gp, 4);
                if unsigned {
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: fit,
                            lhs: Value::Reg(rhi),
                            rhs: Value::Imm(0),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::E,
                        },
                        span,
                    );
                    if bits < 64 {
                        let shifted = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Mov {
                                dst: shifted,
                                src: Value::Reg(rlo),
                                width: 8,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Shr,
                                dst: shifted,
                                count: Value::Imm(bits as i64),
                                width: 8,
                            },
                            span,
                        );
                        let lo_ok = self.tmp_reg(RegClass::Gp, 4);
                        self.emit(
                            MirInstKind::CmpSet {
                                dst: lo_ok,
                                lhs: Value::Reg(shifted),
                                rhs: Value::Imm(0),
                                width: 8,
                                signed: false,
                                is_float: false,
                                cc: Cc::E,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: fit,
                                src: Value::Reg(lo_ok),
                                width: 4,
                            },
                            span,
                        );
                    }
                } else {
                    let signed_lo = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: signed_lo,
                            src: Value::Reg(rlo),
                            width: 8,
                        },
                        span,
                    );
                    if bits < 64 {
                        let sh = (64 - bits) as i64;
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Shl,
                                dst: signed_lo,
                                count: Value::Imm(sh),
                                width: 8,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Sar,
                                dst: signed_lo,
                                count: Value::Imm(sh),
                                width: 8,
                            },
                            span,
                        );
                    }
                    let low_ok = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: low_ok,
                            lhs: Value::Reg(signed_lo),
                            rhs: Value::Reg(rlo),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::E,
                        },
                        span,
                    );
                    let sign = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: sign,
                            src: Value::Reg(signed_lo),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Sar,
                            dst: sign,
                            count: Value::Imm(63),
                            width: 8,
                        },
                        span,
                    );
                    let hi_ok = self.tmp_reg(RegClass::Gp, 4);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: hi_ok,
                            lhs: Value::Reg(rhi),
                            rhs: Value::Reg(sign),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: Cc::E,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Mov {
                            dst: fit,
                            src: Value::Reg(low_ok),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: fit,
                            src: Value::Reg(hi_ok),
                            width: 4,
                        },
                        span,
                    );
                }
                let overflow = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: overflow,
                        lhs: Value::Reg(fit),
                        rhs: Value::Imm(0),
                        width: 4,
                        signed: false,
                        is_float: false,
                        cc: Cc::E,
                    },
                    span,
                );
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(overflow),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_add_overflow" | "__builtin_sub_overflow" | "__builtin_mul_overflow" => {
                if args.len() < 3 {
                    return None;
                }
                let res_ty = Self::pointee_type_of_operand(&args[2])
                    .or_else(|| operand_type(&args[0]))
                    .unwrap_or(Type::LongLong);
                let sc = scalar_of(&res_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: true,
                });
                if sc.is_float || (sc.width != 4 && sc.width != 8) {
                    return None;
                }
                let a = self.lower_operand_value(&args[0], Some(sc), span)?;
                let a = self.coerce_value(a, &args[0], sc, span);
                let b = self.lower_operand_value(&args[1], Some(sc), span)?;
                let b = self.coerce_value(b, &args[1], sc, span);
                let ptr = self.operand_as_address(&args[2], span)?;
                let result = self.tmp_reg(RegClass::Gp, sc.width);
                let overflow = self.tmp_reg(RegClass::Gp, 4);
                let op = if name.contains("add") {
                    OverflowOpKind::Add
                } else if name.contains("sub") {
                    OverflowOpKind::Sub
                } else {
                    OverflowOpKind::Mul
                };
                self.emit(
                    MirInstKind::OverflowOp {
                        op,
                        result,
                        overflow,
                        lhs: a,
                        rhs: b,
                        width: sc.width,
                        signed: sc.signed,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: ptr,
                        index: None,
                        disp: 0,
                        src: Value::Reg(result),
                        width: sc.width,
                        volatile: false,
                    },
                    span,
                );
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Reg(overflow),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_fabs" | "__builtin_fabsf" | "fabs" | "fabsf" | "__builtin_ceil"
            | "__builtin_ceilf" | "ceil" | "ceilf" | "__builtin_floor" | "__builtin_floorf"
            | "floor" | "floorf" | "__builtin_trunc" | "__builtin_truncf" | "trunc" | "truncf"
            | "__builtin_round" | "__builtin_roundf" | "round" | "roundf" => {
                let dst = dst?;
                let ret_sc = scalar_of(ret_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: true,
                    width: if name.ends_with('f') { 4 } else { 8 },
                    signed: true,
                });
                let v = self.lower_operand_value(&args[0], Some(ret_sc), span)?;
                let v = self.coerce_value(v, &args[0], ret_sc, span);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: v,
                        width: ret_sc.width,
                    },
                    span,
                );
                if name.contains("fabs") {
                    let mask = if ret_sc.width == 4 {
                        0x7fff_ffffu64
                    } else {
                        0x7fff_ffff_ffff_ffffu64
                    };
                    let tmp = self.tmp_reg(RegClass::Xmm, ret_sc.width);
                    self.emit(
                        MirInstKind::FloatConst {
                            dst: tmp,
                            bits: mask,
                            width: ret_sc.width,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::FloatAlu {
                            op: FloatAluOp::And,
                            dst,
                            src: tmp,
                            width: ret_sc.width,
                        },
                        span,
                    );
                } else {
                    let mode = if name.contains("floor") {
                        1
                    } else if name.contains("ceil") {
                        2
                    } else if name.contains("round") {
                        0
                    } else {
                        3
                    };
                    self.emit(
                        MirInstKind::FloatRound {
                            dst,
                            width: ret_sc.width,
                            mode,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__builtin_sqrt" | "__builtin_sqrtf" | "sqrt" | "sqrtf" => {
                let dst = dst?;
                let ret_sc = scalar_of(ret_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: true,
                    width: if name.ends_with('f') { 4 } else { 8 },
                    signed: true,
                });
                let v = self.lower_operand_value(&args[0], Some(ret_sc), span)?;
                let v = self.coerce_value(v, &args[0], ret_sc, span);
                let src = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, ret_sc, span),
                };
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(src),
                        width: ret_sc.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::FloatAlu {
                        op: FloatAluOp::Sqrt,
                        dst,
                        src: dst,
                        width: ret_sc.width,
                    },
                    span,
                );
                Some(())
            },
            "__builtin_fmin" | "__builtin_fminf" | "fmin" | "fminf" | "__builtin_fmax"
            | "__builtin_fmaxf" | "fmax" | "fmaxf" => {
                let dst = dst?;
                let ret_sc = scalar_of(ret_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: true,
                    width: if name.ends_with('f') { 4 } else { 8 },
                    signed: true,
                });
                if args.len() < 2 {
                    return None;
                }
                let a = self.lower_operand_value(&args[0], Some(ret_sc), span)?;
                let a = self.coerce_value(a, &args[0], ret_sc, span);
                let b = self.lower_operand_value(&args[1], Some(ret_sc), span)?;
                let b = self.coerce_value(b, &args[1], ret_sc, span);
                let ar = match a {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, ret_sc, span),
                };
                let br = match b {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, ret_sc, span),
                };
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(br),
                        width: ret_sc.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::FloatAlu {
                        op: if name.contains("fmin") {
                            FloatAluOp::Min
                        } else {
                            FloatAluOp::Max
                        },
                        dst,
                        src: ar,
                        width: ret_sc.width,
                    },
                    span,
                );
                Some(())
            },
            "__atomic_load_n" => {
                let dst = dst?;
                if args.len() < 2 {
                    return None;
                }
                let elem_ty =
                    Self::pointee_type_of_operand(&args[0]).unwrap_or_else(|| ret_ty.clone());
                let sc = scalar_of(&elem_ty).unwrap_or(int_sc);
                let base = self.operand_as_address(&args[0], span)?;
                let ordered = self.atomic_order_ordered(&args[1]);
                self.emit(
                    MirInstKind::Load {
                        dst,
                        base,
                        index: None,
                        disp: 0,
                        width: sc.width,
                        signed: sc.signed,
                        volatile: false,
                    },
                    span,
                );
                if ordered {
                    self.emit(MirInstKind::Fence, span);
                }
                Some(())
            },
            "__atomic_store_n" => {
                if args.len() < 3 {
                    return None;
                }
                let elem_ty = Self::pointee_type_of_operand(&args[0]).unwrap_or(Type::Int);
                let sc = scalar_of(&elem_ty).unwrap_or(int_sc);
                let base = self.operand_as_address(&args[0], span)?;
                let val = self.lower_operand_value(&args[1], Some(sc), span)?;
                let val = self.coerce_value(val, &args[1], sc, span);
                let ordered = self.atomic_order_ordered(&args[2]);
                if ordered {
                    self.emit(MirInstKind::Fence, span);
                }
                self.emit(
                    MirInstKind::Store {
                        base,
                        index: None,
                        disp: 0,
                        src: val,
                        width: sc.width,
                        volatile: false,
                    },
                    span,
                );
                if let Some(d) = dst {
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Imm(0),
                            width: 4,
                        },
                        span,
                    );
                }
                Some(())
            },
            "__sync_synchronize" => {
                self.emit(MirInstKind::Fence, span);
                Some(())
            },
            _ if name.starts_with("__builtin_rotateleft")
                || name.starts_with("__builtin_rotateright") =>
            {
                let dst = dst?;
                let left = name.starts_with("__builtin_rotateleft");
                let bits: u32 = name
                    .trim_start_matches("__builtin_rotateleft")
                    .trim_start_matches("__builtin_rotateright")
                    .parse()
                    .ok()?;
                let width = match bits {
                    8 => 1u8,
                    16 => 2,
                    32 => 4,
                    64 => 8,
                    _ => return None,
                };
                if args.len() < 2 {
                    return None;
                }
                let val_sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width,
                    signed: false,
                };
                let cnt_sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 4,
                    signed: true,
                };
                let xv = self.lower_operand_value(&args[0], Some(val_sc), span)?;
                let xv = self.coerce_value(xv, &args[0], val_sc, span);
                let xr = match xv {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, val_sc, span),
                };
                let cv = self.lower_operand_value(&args[1], Some(cnt_sc), span)?;
                let cv = self.coerce_value(cv, &args[1], cnt_sc, span);
                let cr = match cv {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, cnt_sc, span),
                };
                let mask = (bits - 1) as i64;
                let cnt = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: cnt,
                        src: Value::Reg(cr),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: cnt,
                        src: Value::Imm(mask),
                        width: 4,
                    },
                    span,
                );
                let one = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: one,
                        src: Value::Reg(xr),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst: Reg::Phys(PhysReg::gp(1)),
                        src: Value::Reg(cnt),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: if left { ShiftOp::Shl } else { ShiftOp::Shr },
                        dst: one,
                        count: Value::Reg(Reg::Phys(PhysReg::gp(1))),
                        width,
                    },
                    span,
                );
                let two = self.tmp_reg(RegClass::Gp, width);
                self.emit(
                    MirInstKind::Mov {
                        dst: two,
                        src: Value::Reg(xr),
                        width,
                    },
                    span,
                );
                let neg = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::Mov {
                        dst: neg,
                        src: Value::Imm(bits as i64),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: neg,
                        src: Value::Reg(cnt),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::And,
                        dst: neg,
                        src: Value::Imm(mask),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst: Reg::Phys(PhysReg::gp(1)),
                        src: Value::Reg(neg),
                        width: 4,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: if left { ShiftOp::Shr } else { ShiftOp::Shl },
                        dst: two,
                        count: Value::Reg(Reg::Phys(PhysReg::gp(1))),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(one),
                        width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Or,
                        dst,
                        src: Value::Reg(two),
                        width,
                    },
                    span,
                );
                Some(())
            },
            _ if crate::libm_builtins::int_math_runtime(name).is_some() => {
                self.lower_int_math_builtin(dst, name, args, ret_ty, span)
            },
            _ => None,
        }
    }

    fn lower_int_math_builtin(
        &mut self,
        dst: Option<Reg>,
        name: &str,
        args: &[Operand],
        ret_ty: &Type,
        span: &Span,
    ) -> Option<()> {
        let rt = crate::libm_builtins::int_math_runtime(name)?;
        let arg = args.first()?;
        let emit_call = |this: &mut Self,
                         dst: Option<Reg>,
                         sym: &str,
                         float_ty: &Type,
                         call_ret: &Type,
                         span: &Span|
         -> Option<()> {
            let lowered = if aggregate_ty(float_ty) {
                let addr = this.value_addr_for_type(arg, float_ty, span)?;
                vec![(Value::Reg(addr), float_ty.clone())]
            } else {
                let sc = scalar_of(float_ty)?;
                let v = this.lower_operand_value(arg, Some(sc), span)?;
                let v = this.coerce_value(v, arg, sc, span);
                vec![(v, float_ty.clone())]
            };
            this.emit(
                MirInstKind::CallRaw {
                    dst,
                    direct: Some(sym.to_string()),
                    indirect: None,
                    args: lowered,
                    ret_ty: call_ret.clone(),
                    is_variadic: false,
                },
                span,
            );
            Some(())
        };
        let bare = name.strip_prefix("__builtin_")?;
        let suffix_ty = crate::libm_builtins::classify(bare)?.suffix.real_type();
        match rt {
            crate::libm_builtins::IntMathRuntime::Call(sym) => {
                emit_call(self, dst, &sym, &suffix_ty, ret_ty, span)
            },
            crate::libm_builtins::IntMathRuntime::CallThenConvert {
                symbol,
                float_ty,
                int_ty,
            } => {
                let fsc = scalar_of(&float_ty)?;
                let tmp = self
                    .tmp_reg(if fsc.is_float { RegClass::Xmm } else { RegClass::Gp }, fsc.width);
                emit_call(self, Some(tmp), &symbol, &float_ty, &float_ty, span)?;
                let isc = scalar_of(&int_ty)?;
                let val = self.convert_value(Value::Reg(tmp), fsc, isc, span)?;
                if let Some(d) = dst {
                    match val {
                        Value::Reg(r) => self.emit(
                            MirInstKind::Mov {
                                dst: d,
                                src: Value::Reg(r),
                                width: isc.width.max(4),
                            },
                            span,
                        ),
                        Value::Imm(x) => self.emit(
                            MirInstKind::Mov {
                                dst: d,
                                src: Value::Imm(x),
                                width: isc.width.max(4),
                            },
                            span,
                        ),
                    }
                }
                Some(())
            },
        }
    }

    fn atomic_order_ordered(&self, op: &Operand) -> bool {
        let v = match op {
            Operand::Int(v) | Operand::IntTy(v, _) => *v,
            _ => return true,
        };
        !matches!(v, 0 | 3 | 4)
    }

    fn load_u128_from_addr(&mut self, addr: Reg, disp: i64, span: &Span) -> (Reg, Reg) {
        self.load_u128_from_addr_v(addr, disp, span, false)
    }

    fn load_u128_from_addr_v(
        &mut self,
        addr: Reg,
        disp: i64,
        span: &Span,
        volatile: bool,
    ) -> (Reg, Reg) {
        let lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: lo,
                base: addr,
                index: None,
                disp,
                width: 8,
                signed: false,
                volatile,
            },
            span,
        );
        let hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: hi,
                base: addr,
                index: None,
                disp: disp + 8,
                width: 8,
                signed: false,
                volatile,
            },
            span,
        );
        (lo, hi)
    }

    fn store_u128_to_addr(&mut self, addr: Reg, disp: i64, lo: Reg, hi: Reg, span: &Span) {
        self.store_u128_to_addr_v(addr, disp, lo, hi, span, false)
    }

    fn store_u128_to_addr_v(
        &mut self,
        addr: Reg,
        disp: i64,
        lo: Reg,
        hi: Reg,
        span: &Span,
        volatile: bool,
    ) {
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp,
                src: Value::Reg(lo),
                width: 8,
                volatile,
            },
            span,
        );
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp: disp + 8,
                src: Value::Reg(hi),
                width: 8,
                volatile,
            },
            span,
        );
    }

    fn read_u128_operand(&mut self, op: &Operand, span: &Span) -> Option<(Reg, Reg)> {
        match op {
            Operand::Var(v) if is_128_ty(&v.ty) => {
                let slot = self.local_slot_for_ty(&v.base, &v.ty)?;
                let addr = self.frame_addr(slot, span);
                Some(self.load_u128_from_addr(addr, 0, span))
            },
            Operand::Var(v) => {
                let sc = scalar_of(&v.ty)?;
                if sc.is_float {
                    return None;
                }
                let val = self.lower_operand_value(op, Some(sc), span)?;
                self.scalar_value_to_u128(val, sc, span)
            },
            Operand::SymAddr(name, ty) if is_128_ty(ty) => {
                let addr = if self.is_local_name(name) {
                    let slot = self.local_slot_for_ty(name, ty)?;
                    self.frame_addr(slot, span)
                } else {
                    self.sym_addr(name, false, span)
                };
                Some(self.load_u128_from_addr(addr, 0, span))
            },
            Operand::SymAddr(_, ty) => {
                let sc = scalar_of(ty)?;
                if sc.is_float {
                    return None;
                }
                let val = self.lower_operand_value(op, Some(sc), span)?;
                self.scalar_value_to_u128(val, sc, span)
            },
            Operand::Int(x) => {
                let lo_bits = *x as i64;
                let hi_bits = (*x >> 64) as i64;
                let lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: lo,
                        src: Value::Imm(lo_bits),
                        width: 8,
                    },
                    span,
                );
                let hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: hi,
                        src: Value::Imm(hi_bits),
                        width: 8,
                    },
                    span,
                );
                Some((lo, hi))
            },
            Operand::IntTy(x, ty) if is_128_ty(ty) => {
                let lo_bits = *x as i64;
                let hi_bits = (*x >> 64) as i64;
                let lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: lo,
                        src: Value::Imm(lo_bits),
                        width: 8,
                    },
                    span,
                );
                let hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: hi,
                        src: Value::Imm(hi_bits),
                        width: 8,
                    },
                    span,
                );
                Some((lo, hi))
            },
            Operand::IntTy(x, ty) => {
                let sc = scalar_of(ty)?;
                if sc.is_float {
                    return None;
                }
                let low_val = norm_imm(*x, sc);
                let lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: lo,
                        src: Value::Imm(low_val),
                        width: 8,
                    },
                    span,
                );
                let hi = self.tmp_reg(RegClass::Gp, 8);
                let high_val = if sc.signed && low_val < 0 { -1 } else { 0 };
                self.emit(
                    MirInstKind::Mov {
                        dst: hi,
                        src: Value::Imm(high_val),
                        width: 8,
                    },
                    span,
                );
                Some((lo, hi))
            },
            _ => None,
        }
    }

    fn scalar_value_to_u128(&mut self, val: Value, sc: Scalar, span: &Span) -> Option<(Reg, Reg)> {
        if sc.is_float {
            return None;
        }
        let wide = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: sc.signed,
        };
        let lo = match val {
            Value::Reg(r) if sc.width == 8 => r,
            Value::Reg(r) => match self.convert_value(Value::Reg(r), sc, wide, span)? {
                Value::Reg(r) => r,
                Value::Imm(x) => {
                    let t = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: t,
                            src: Value::Imm(x),
                            width: 8,
                        },
                        span,
                    );
                    t
                },
            },
            Value::Imm(x) => {
                let t = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: t,
                        src: Value::Imm(norm_imm(x as i128, sc)),
                        width: 8,
                    },
                    span,
                );
                t
            },
        };
        let hi = self.tmp_reg(RegClass::Gp, 8);
        if sc.signed {
            self.emit(
                MirInstKind::Mov {
                    dst: hi,
                    src: Value::Reg(lo),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Shift {
                    op: ShiftOp::Sar,
                    dst: hi,
                    count: Value::Imm(63),
                    width: 8,
                },
                span,
            );
        } else {
            self.emit(
                MirInstKind::Mov {
                    dst: hi,
                    src: Value::Imm(0),
                    width: 8,
                },
                span,
            );
        }
        Some((lo, hi))
    }

    fn write_u128_slot(
        &mut self,
        dest: &SsaVar,
        ty: &Type,
        lo: Reg,
        hi: Reg,
        span: &Span,
    ) -> Option<()> {
        let slot = self.local_slot_for_ty(&dest.base, ty)?;
        let addr = self.frame_addr(slot, span);
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp: 0,
                src: Value::Reg(lo),
                width: 8,
                volatile: false,
            },
            span,
        );
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp: 8,
                src: Value::Reg(hi),
                width: 8,
                volatile: false,
            },
            span,
        );
        Some(())
    }

    fn write_u128_result(&mut self, dest: &SsaVar, lo: Reg, hi: Reg, span: &Span) -> Option<()> {
        if is_128_ty(&dest.ty) {
            return self.write_u128_slot(dest, &dest.ty, lo, hi, span);
        }
        let dst = self.vreg_for_var(dest)?;
        let sc = scalar_of(&dest.ty)?;
        self.emit(
            MirInstKind::Mov {
                dst,
                src: Value::Reg(lo),
                width: sc.width,
            },
            span,
        );
        Some(())
    }

    fn mulhi_u64(&mut self, a: Reg, b: Reg, mask: Reg, span: &Span) -> Reg {
        let a_lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: a_lo,
                src: Value::Reg(a),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::And,
                dst: a_lo,
                src: Value::Reg(mask),
                width: 8,
            },
            span,
        );
        let a_hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: a_hi,
                src: Value::Reg(a),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: a_hi,
                count: Value::Imm(32),
                width: 8,
            },
            span,
        );
        let b_lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: b_lo,
                src: Value::Reg(b),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::And,
                dst: b_lo,
                src: Value::Reg(mask),
                width: 8,
            },
            span,
        );
        let b_hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: b_hi,
                src: Value::Reg(b),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: b_hi,
                count: Value::Imm(32),
                width: 8,
            },
            span,
        );
        let p_lh = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: p_lh,
                src: Value::Reg(a_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Imul {
                dst: p_lh,
                src: Value::Reg(b_hi),
                width: 8,
            },
            span,
        );
        let p_hl = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: p_hl,
                src: Value::Reg(a_hi),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Imul {
                dst: p_hl,
                src: Value::Reg(b_lo),
                width: 8,
            },
            span,
        );
        let p_hh = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: p_hh,
                src: Value::Reg(a_hi),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Imul {
                dst: p_hh,
                src: Value::Reg(b_hi),
                width: 8,
            },
            span,
        );
        let p_lh_lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: p_lh_lo,
                src: Value::Reg(p_lh),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::And,
                dst: p_lh_lo,
                src: Value::Reg(mask),
                width: 8,
            },
            span,
        );
        let p_hl_lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: p_hl_lo,
                src: Value::Reg(p_hl),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::And,
                dst: p_hl_lo,
                src: Value::Reg(mask),
                width: 8,
            },
            span,
        );
        let p_ll = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: p_ll,
                src: Value::Reg(a_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Imul {
                dst: p_ll,
                src: Value::Reg(b_lo),
                width: 8,
            },
            span,
        );
        let p_ll_hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: p_ll_hi,
                src: Value::Reg(p_ll),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: p_ll_hi,
                count: Value::Imm(32),
                width: 8,
            },
            span,
        );
        let sum = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: sum,
                src: Value::Reg(p_ll_hi),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst: sum,
                src: Value::Reg(p_lh_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst: sum,
                src: Value::Reg(p_hl_lo),
                width: 8,
            },
            span,
        );
        let carry = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: carry,
                src: Value::Reg(sum),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: carry,
                count: Value::Imm(32),
                width: 8,
            },
            span,
        );
        let hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: hi,
                src: Value::Reg(p_hh),
                width: 8,
            },
            span,
        );
        let h1 = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: h1,
                src: Value::Reg(p_lh),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: h1,
                count: Value::Imm(32),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst: hi,
                src: Value::Reg(h1),
                width: 8,
            },
            span,
        );
        let h2 = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: h2,
                src: Value::Reg(p_hl),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: h2,
                count: Value::Imm(32),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst: hi,
                src: Value::Reg(h2),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst: hi,
                src: Value::Reg(carry),
                width: 8,
            },
            span,
        );
        hi
    }

    fn emit_u128_truth(&mut self, op: &Operand, span: &Span) -> Option<Reg> {
        if operand_type(op).is_some_and(|t| is_128_ty(&t)) || operand_needs_128(op) {
            let (lo, hi) = self.read_u128_operand(op, span)?;
            let tmp = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: tmp,
                    src: Value::Reg(lo),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Or,
                    dst: tmp,
                    src: Value::Reg(hi),
                    width: 8,
                },
                span,
            );
            let out = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::CmpSet {
                    dst: out,
                    lhs: Value::Reg(tmp),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::Ne,
                },
                span,
            );
            return Some(out);
        }
        let sc = operand_type(op)
            .and_then(|t| scalar_of(&t))
            .unwrap_or(Scalar {
                is_bool: false,
                is_float: false,
                width: 4,
                signed: true,
            });
        let v = self.lower_operand_value(op, Some(sc), span)?;
        let v = self.coerce_value(v, op, sc, span);
        let rhs = if sc.is_float {
            Value::Reg(self.materialize_imm(0, sc, span))
        } else {
            Value::Imm(0)
        };
        let out = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::CmpSet {
                dst: out,
                lhs: v,
                rhs,
                width: sc.width,
                signed: sc.signed,
                is_float: sc.is_float,
                cc: Cc::Ne,
            },
            span,
        );
        Some(out)
    }

    fn u128_negate_pair(&mut self, lo: Reg, hi: Reg, span: &Span) -> (Reg, Reg) {
        let nlo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: nlo,
                src: Value::Imm(0),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Sub,
                dst: nlo,
                src: Value::Reg(lo),
                width: 8,
            },
            span,
        );
        let borrow = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::CmpSet {
                dst: borrow,
                lhs: Value::Reg(lo),
                rhs: Value::Imm(0),
                width: 8,
                signed: false,
                is_float: false,
                cc: Cc::Ne,
            },
            span,
        );
        let nhi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: nhi,
                src: Value::Imm(0),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Sub,
                dst: nhi,
                src: Value::Reg(hi),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Sub,
                dst: nhi,
                src: Value::Reg(borrow),
                width: 8,
            },
            span,
        );
        (nlo, nhi)
    }

    fn u128_select(
        &mut self,
        cond: Reg,
        orig_lo: Reg,
        orig_hi: Reg,
        alt_lo: Reg,
        alt_hi: Reg,
        span: &Span,
    ) -> (Reg, Reg) {
        let out_lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Cmov {
                dst: out_lo,
                cond: Value::Reg(cond),
                cond_width: 8,
                then_: Value::Reg(alt_lo),
                else_: Value::Reg(orig_lo),
                width: 8,
            },
            span,
        );
        let out_hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Cmov {
                dst: out_hi,
                cond: Value::Reg(cond),
                cond_width: 8,
                then_: Value::Reg(alt_hi),
                else_: Value::Reg(orig_hi),
                width: 8,
            },
            span,
        );
        (out_lo, out_hi)
    }

    fn lower_u128_divmod(
        &mut self,
        dest: &SsaVar,
        op: BinOp,
        l: &Operand,
        r: &Operand,
        span: &Span,
    ) -> Option<()> {
        let (lo1, hi1) = self.read_u128_operand(l, span)?;
        let (lo2, hi2) = self.read_u128_operand(r, span)?;
        let signed = operand_type(l).is_some_and(|t| matches!(t, Type::Int128))
            || operand_type(r).is_some_and(|t| matches!(t, Type::Int128))
            || matches!(dest.ty, Type::Int128);
        let mut sign_a_opt = None;
        let mut sign_b_opt = None;
        let (a_lo, a_hi, b_lo, b_hi) = if signed {
            let sa = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::CmpSet {
                    dst: sa,
                    lhs: Value::Reg(hi1),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: true,
                    is_float: false,
                    cc: Cc::L,
                },
                span,
            );
            let sb = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::CmpSet {
                    dst: sb,
                    lhs: Value::Reg(hi2),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: true,
                    is_float: false,
                    cc: Cc::L,
                },
                span,
            );
            let (na_lo, na_hi) = self.u128_negate_pair(lo1, hi1, span);
            let (alo, ahi) = self.u128_select(sa, lo1, hi1, na_lo, na_hi, span);
            let (nb_lo, nb_hi) = self.u128_negate_pair(lo2, hi2, span);
            let (blo, bhi) = self.u128_select(sb, lo2, hi2, nb_lo, nb_hi, span);
            sign_a_opt = Some(sa);
            sign_b_opt = Some(sb);
            (alo, ahi, blo, bhi)
        } else {
            (lo1, hi1, lo2, hi2)
        };
        let x_lo = self.tmp_reg(RegClass::Gp, 8);
        let x_hi = self.tmp_reg(RegClass::Gp, 8);
        let d_lo = self.tmp_reg(RegClass::Gp, 8);
        let d_hi = self.tmp_reg(RegClass::Gp, 8);
        let q_lo = self.tmp_reg(RegClass::Gp, 8);
        let q_hi = self.tmp_reg(RegClass::Gp, 8);
        let r_lo = self.tmp_reg(RegClass::Gp, 8);
        let r_hi = self.tmp_reg(RegClass::Gp, 8);
        let count = self.tmp_reg(RegClass::Gp, 8);
        for (dst, src) in [
            (x_lo, Value::Reg(a_lo)),
            (x_hi, Value::Reg(a_hi)),
            (d_lo, Value::Reg(b_lo)),
            (d_hi, Value::Reg(b_hi)),
            (q_lo, Value::Imm(0)),
            (q_hi, Value::Imm(0)),
            (r_lo, Value::Imm(0)),
            (r_hi, Value::Imm(0)),
            (count, Value::Imm(128)),
        ] {
            self.emit(MirInstKind::Mov { dst, src, width: 8 }, span);
        }
        let orig_id = self.cur_block;
        let orig_name = self.mir.blocks[orig_id as usize].name.clone();
        let new_block = |lw: &mut Self, name: String| -> u32 {
            let id = lw.mir.blocks.len() as u32;
            let label = lw.new_label();
            lw.mir.blocks.push(MirBlock::new(id, name, label));
            id
        };
        let body_id = new_block(self, format!("__u128div_body_{}", orig_name));
        let sub_id = new_block(self, format!("__u128div_sub_{}", orig_name));
        let after_id = new_block(self, format!("__u128div_after_{}", orig_name));
        let cont_id = new_block(self, orig_name.clone());
        self.mir.blocks[orig_id as usize].name = format!("{}__u128div_pre", orig_name);
        self.mir.blocks[orig_id as usize].term = MirTerm::Jmp(body_id);
        // Body: shift in the next dividend bit, compare remainder >= divisor.
        self.cur_block = body_id;
        let in_bit = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: in_bit,
                src: Value::Reg(x_hi),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: in_bit,
                count: Value::Imm(63),
                width: 8,
            },
            span,
        );
        let x_carry = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: x_carry,
                src: Value::Reg(x_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: x_carry,
                count: Value::Imm(63),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst: x_hi,
                count: Value::Imm(1),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: x_hi,
                src: Value::Reg(x_carry),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst: x_lo,
                count: Value::Imm(1),
                width: 8,
            },
            span,
        );
        let r_carry = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: r_carry,
                src: Value::Reg(r_hi),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: r_carry,
                count: Value::Imm(63),
                width: 8,
            },
            span,
        );
        let r_carry_lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: r_carry_lo,
                src: Value::Reg(r_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: r_carry_lo,
                count: Value::Imm(63),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst: r_hi,
                count: Value::Imm(1),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: r_hi,
                src: Value::Reg(r_carry_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst: r_lo,
                count: Value::Imm(1),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: r_lo,
                src: Value::Reg(in_bit),
                width: 8,
            },
            span,
        );
        let hi_gt = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::CmpSet {
                dst: hi_gt,
                lhs: Value::Reg(r_hi),
                rhs: Value::Reg(d_hi),
                width: 8,
                signed: false,
                is_float: false,
                cc: Cc::A,
            },
            span,
        );
        let hi_eq = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::CmpSet {
                dst: hi_eq,
                lhs: Value::Reg(r_hi),
                rhs: Value::Reg(d_hi),
                width: 8,
                signed: false,
                is_float: false,
                cc: Cc::E,
            },
            span,
        );
        let lo_ge = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::CmpSet {
                dst: lo_ge,
                lhs: Value::Reg(r_lo),
                rhs: Value::Reg(d_lo),
                width: 8,
                signed: false,
                is_float: false,
                cc: Cc::Ae,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::And,
                dst: hi_eq,
                src: Value::Reg(lo_ge),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: hi_gt,
                src: Value::Reg(hi_eq),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: hi_gt,
                src: Value::Reg(r_carry),
                width: 8,
            },
            span,
        );
        let cond_ge = hi_gt;
        self.mir.blocks[body_id as usize].term = MirTerm::Branch {
            cond: cond_ge,
            width: 8,
            t: sub_id,
            f: after_id,
        };
        // Subtract divisor when remainder >= divisor.
        self.cur_block = sub_id;
        let borrow = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::CmpSet {
                dst: borrow,
                lhs: Value::Reg(r_lo),
                rhs: Value::Reg(d_lo),
                width: 8,
                signed: false,
                is_float: false,
                cc: Cc::B,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Sub,
                dst: r_lo,
                src: Value::Reg(d_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Sub,
                dst: r_hi,
                src: Value::Reg(d_hi),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Sub,
                dst: r_hi,
                src: Value::Reg(borrow),
                width: 8,
            },
            span,
        );
        self.mir.blocks[sub_id as usize].term = MirTerm::Jmp(after_id);
        // Shift in quotient bit, decrement iteration counter, branch back.
        self.cur_block = after_id;
        let q_carry = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: q_carry,
                src: Value::Reg(q_lo),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shr,
                dst: q_carry,
                count: Value::Imm(63),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst: q_hi,
                count: Value::Imm(1),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: q_hi,
                src: Value::Reg(q_carry),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Shift {
                op: ShiftOp::Shl,
                dst: q_lo,
                count: Value::Imm(1),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Or,
                dst: q_lo,
                src: Value::Reg(cond_ge),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Sub,
                dst: count,
                src: Value::Imm(1),
                width: 8,
            },
            span,
        );
        let cond_loop = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::CmpSet {
                dst: cond_loop,
                lhs: Value::Reg(count),
                rhs: Value::Imm(0),
                width: 8,
                signed: false,
                is_float: false,
                cc: Cc::Ne,
            },
            span,
        );
        self.mir.blocks[after_id as usize].term = MirTerm::Branch {
            cond: cond_loop,
            width: 8,
            t: body_id,
            f: cont_id,
        };
        self.cur_block = cont_id;
        let (mut rq_lo, mut rq_hi) = if op == BinOp::Mod { (r_lo, r_hi) } else { (q_lo, q_hi) };
        if signed {
            let sa = sign_a_opt?;
            let sb = sign_b_opt?;
            let neg_flag = if op == BinOp::Mod {
                sa
            } else {
                let f = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: f,
                        src: Value::Reg(sa),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: f,
                        src: Value::Reg(sb),
                        width: 8,
                    },
                    span,
                );
                f
            };
            let (nlo, nhi) = self.u128_negate_pair(rq_lo, rq_hi, span);
            let (slo, shi) = self.u128_select(neg_flag, rq_lo, rq_hi, nlo, nhi, span);
            rq_lo = slo;
            rq_hi = shi;
        }
        self.write_u128_result(dest, rq_lo, rq_hi, span)
    }

    fn lower_u128_un(&mut self, dest: &SsaVar, op: UnOp, e: &Operand, span: &Span) -> Option<()> {
        match op {
            UnOp::Not => {
                let truth = self.emit_u128_truth(e, span)?;
                let dst = self.dest_vreg(dest)?;
                let sc = scalar_of(&dest.ty)?;
                let inv = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: inv,
                        lhs: Value::Reg(truth),
                        rhs: Value::Imm(0),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::E,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(inv),
                        width: sc.width,
                    },
                    span,
                );
                Some(())
            },
            UnOp::Plus => {
                let (lo, hi) = self.read_u128_operand(e, span)?;
                self.write_u128_result(dest, lo, hi, span)
            },
            UnOp::Neg => {
                let (lo, hi) = self.read_u128_operand(e, span)?;
                let (nlo, nhi) = self.u128_negate_pair(lo, hi, span);
                self.write_u128_result(dest, nlo, nhi, span)
            },
            UnOp::BitNot => {
                let (lo, hi) = self.read_u128_operand(e, span)?;
                let nlo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: nlo,
                        src: Value::Reg(lo),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: nlo,
                        src: Value::Imm(-1),
                        width: 8,
                    },
                    span,
                );
                let nhi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: nhi,
                        src: Value::Reg(hi),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: nhi,
                        src: Value::Imm(-1),
                        width: 8,
                    },
                    span,
                );
                self.write_u128_result(dest, nlo, nhi, span)
            },
        }
    }

    fn lower_u128_bin(
        &mut self,
        dest: &SsaVar,
        op: BinOp,
        l: &Operand,
        r: &Operand,
        span: &Span,
    ) -> Option<()> {
        if matches!(op, BinOp::AndAnd | BinOp::OrOr) {
            let lb = self.emit_u128_truth(l, span)?;
            let rb = self.emit_u128_truth(r, span)?;
            let res = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: res,
                    src: Value::Reg(lb),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: if op == BinOp::AndAnd { AluOp::And } else { AluOp::Or },
                    dst: res,
                    src: Value::Reg(rb),
                    width: 8,
                },
                span,
            );
            return self.write_u128_result(dest, res, res, span);
        }
        if matches!(op, BinOp::Div | BinOp::Mod) {
            return self.lower_u128_divmod(dest, op, l, r, span);
        }
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            let count = match r {
                Operand::Int(v) => *v as i64,
                Operand::IntTy(v, _) => *v as i64,
                _ => return None,
            };
            let (lo, hi) = self.read_u128_operand(l, span)?;
            let (rlo, rhi) = if op == BinOp::Shr {
                if count == 0 {
                    (lo, hi)
                } else if count < 64 {
                    let nlo = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: nlo,
                            src: Value::Reg(lo),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Shr,
                            dst: nlo,
                            count: Value::Imm(count),
                            width: 8,
                        },
                        span,
                    );
                    let tmp = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: tmp,
                            src: Value::Reg(hi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Shl,
                            dst: tmp,
                            count: Value::Imm(64 - count),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Or,
                            dst: nlo,
                            src: Value::Reg(tmp),
                            width: 8,
                        },
                        span,
                    );
                    let nhi = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: nhi,
                            src: Value::Reg(hi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Shr,
                            dst: nhi,
                            count: Value::Imm(count),
                            width: 8,
                        },
                        span,
                    );
                    (nlo, nhi)
                } else if count == 64 {
                    let z = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: z,
                            src: Value::Imm(0),
                            width: 8,
                        },
                        span,
                    );
                    (hi, z)
                } else if count < 128 {
                    let nlo = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: nlo,
                            src: Value::Reg(hi),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Shift {
                            op: ShiftOp::Shr,
                            dst: nlo,
                            count: Value::Imm(count - 64),
                            width: 8,
                        },
                        span,
                    );
                    let z = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: z,
                            src: Value::Imm(0),
                            width: 8,
                        },
                        span,
                    );
                    (nlo, z)
                } else {
                    let z1 = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: z1,
                            src: Value::Imm(0),
                            width: 8,
                        },
                        span,
                    );
                    let z2 = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: z2,
                            src: Value::Imm(0),
                            width: 8,
                        },
                        span,
                    );
                    (z1, z2)
                }
            } else if count == 0 {
                (lo, hi)
            } else if count < 64 {
                let nlo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: nlo,
                        src: Value::Reg(lo),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shl,
                        dst: nlo,
                        count: Value::Imm(count),
                        width: 8,
                    },
                    span,
                );
                let nhi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: nhi,
                        src: Value::Reg(hi),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shl,
                        dst: nhi,
                        count: Value::Imm(count),
                        width: 8,
                    },
                    span,
                );
                let tmp = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: tmp,
                        src: Value::Reg(lo),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shr,
                        dst: tmp,
                        count: Value::Imm(64 - count),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Or,
                        dst: nhi,
                        src: Value::Reg(tmp),
                        width: 8,
                    },
                    span,
                );
                (nlo, nhi)
            } else if count == 64 {
                let z = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: z,
                        src: Value::Imm(0),
                        width: 8,
                    },
                    span,
                );
                (z, lo)
            } else if count < 128 {
                let nhi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: nhi,
                        src: Value::Reg(lo),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Shift {
                        op: ShiftOp::Shl,
                        dst: nhi,
                        count: Value::Imm(count - 64),
                        width: 8,
                    },
                    span,
                );
                let z = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: z,
                        src: Value::Imm(0),
                        width: 8,
                    },
                    span,
                );
                (z, nhi)
            } else {
                let z1 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: z1,
                        src: Value::Imm(0),
                        width: 8,
                    },
                    span,
                );
                let z2 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: z2,
                        src: Value::Imm(0),
                        width: 8,
                    },
                    span,
                );
                (z1, z2)
            };
            return self.write_u128_result(dest, rlo, rhi, span);
        }
        let (lo1, hi1) = self.read_u128_operand(l, span)?;
        let (lo2, hi2) = self.read_u128_operand(r, span)?;
        let (res_lo, res_hi) = match op {
            BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let signed = operand_type(l)
                    .or_else(|| operand_type(r))
                    .is_some_and(|t| matches!(t, Type::Int128));
                let res = self.tmp_reg(RegClass::Gp, 8);
                if matches!(op, BinOp::EqEq | BinOp::Ne) {
                    let tmp = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: tmp,
                            src: Value::Reg(lo1),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Xor,
                            dst: tmp,
                            src: Value::Reg(lo2),
                            width: 8,
                        },
                        span,
                    );
                    let tmp2 = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: tmp2,
                            src: Value::Reg(hi1),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Xor,
                            dst: tmp2,
                            src: Value::Reg(hi2),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Or,
                            dst: tmp,
                            src: Value::Reg(tmp2),
                            width: 8,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: res,
                            lhs: Value::Reg(tmp),
                            rhs: Value::Imm(0),
                            width: 8,
                            signed: false,
                            is_float: false,
                            cc: if op == BinOp::EqEq { Cc::E } else { Cc::Ne },
                        },
                        span,
                    );
                } else {
                    let cc = match op {
                        BinOp::Lt => Cc::L,
                        BinOp::Le => Cc::Le,
                        BinOp::Gt => Cc::G,
                        BinOp::Ge => Cc::Ge,
                        _ => unreachable!(),
                    };
                    let hi_res = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: hi_res,
                            lhs: Value::Reg(hi1),
                            rhs: Value::Reg(hi2),
                            width: 8,
                            signed,
                            is_float: false,
                            cc,
                        },
                        span,
                    );
                    let lo_res = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::CmpSet {
                            dst: lo_res,
                            lhs: Value::Reg(lo1),
                            rhs: Value::Reg(lo2),
                            width: 8,
                            signed,
                            is_float: false,
                            cc,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::CmovCmp {
                            dst: res,
                            lhs: Value::Reg(hi1),
                            rhs: Value::Reg(hi2),
                            cmp_width: 8,
                            signed,
                            cc: Cc::E,
                            then_: Value::Reg(lo_res),
                            else_: Value::Reg(hi_res),
                            width: 8,
                        },
                        span,
                    );
                }
                return self.write_u128_result(dest, res, res, span);
            },
            BinOp::Add => {
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let carry = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: carry,
                        lhs: Value::Reg(res_lo),
                        rhs: Value::Reg(lo1),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::B,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(carry),
                        width: 8,
                    },
                    span,
                );
                (res_lo, res_hi)
            },
            BinOp::Sub => {
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let borrow = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: borrow,
                        lhs: Value::Reg(lo1),
                        rhs: Value::Reg(lo2),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::B,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: res_hi,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: res_hi,
                        src: Value::Reg(borrow),
                        width: 8,
                    },
                    span,
                );
                (res_lo, res_hi)
            },
            BinOp::And | BinOp::Or | BinOp::Xor => {
                let aop = match op {
                    BinOp::And => AluOp::And,
                    BinOp::Or => AluOp::Or,
                    _ => AluOp::Xor,
                };
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: aop,
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: aop,
                        dst: res_hi,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                (res_lo, res_hi)
            },
            BinOp::Mul => {
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let mask = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: mask,
                        src: Value::Imm(0xffff_ffff),
                        width: 8,
                    },
                    span,
                );
                let hh = self.mulhi_u64(lo1, lo2, mask, span);
                let c1 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: c1,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: c1,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                let c2 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: c2,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: c2,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hh),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(c1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(c2),
                        width: 8,
                    },
                    span,
                );
                (res_lo, res_hi)
            },
            _ => return None,
        };
        self.write_u128_result(dest, res_lo, res_hi, span)
    }

    fn lower_u128_cast(
        &mut self,
        dest: &SsaVar,
        ty: &Type,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        if is_128_ty(ty) {
            let (lo, hi) = self.read_u128_operand(e, span)?;
            return self.write_u128_slot(dest, ty, lo, hi, span);
        }
        let sc = scalar_of(ty)?;
        let dst = self.dest_vreg(dest)?;
        if operand_type(e).is_some_and(|t| is_128_ty(&t)) {
            let (lo, _hi) = self.read_u128_operand(e, span)?;
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(lo),
                    width: sc.width,
                },
                span,
            );
            return Some(());
        }
        self.lower_cast(dst, ty, e, span)
    }

    fn va_arg_source(
        &mut self,
        ap: &Operand,
        is_float: bool,
        words: i64,
        span: &Span,
    ) -> Option<Reg> {
        let ap_addr = self.operand_as_address(ap, span)?;
        let (off_disp, limit, reg_step, ovf_step) = if is_float {
            (4i64, 176 - 16 * words, 16 * words, 8)
        } else {
            (0i64, 48 - 8 * words, 8 * words, 8 * words)
        };
        let off32 = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Load {
                dst: off32,
                base: ap_addr,
                index: None,
                disp: off_disp,
                width: 4,
                signed: false,
                volatile: false,
            },
            span,
        );
        let cond = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::CmpSet {
                dst: cond,
                lhs: Value::Reg(off32),
                rhs: Value::Imm(limit),
                width: 4,
                signed: false,
                is_float: false,
                cc: Cc::Le,
            },
            span,
        );
        let u32sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 4,
            signed: false,
        };
        let u64sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: false,
        };
        let off64 = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Convert {
                dst: off64,
                src: Value::Reg(off32),
                from: u32sc.cvt(),
                to: u64sc.cvt(),
            },
            span,
        );
        let regsave = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: regsave,
                base: ap_addr,
                index: None,
                disp: 16,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        let reg_src = self.add_reg_values(regsave, Value::Reg(off64), span);
        let ovf = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: ovf,
                base: ap_addr,
                index: None,
                disp: 8,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        let ovf_use = if !is_float && words > 1 {
            let raw = self.add_reg_values(ovf, Value::Imm(15), span);
            let aligned = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: aligned,
                    src: Value::Reg(raw),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: aligned,
                    src: Value::Imm(-16),
                    width: 8,
                },
                span,
            );
            aligned
        } else {
            ovf
        };
        let src = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Select {
                dst: src,
                cond,
                then_: Value::Reg(reg_src),
                else_: Value::Reg(ovf_use),
            },
            span,
        );
        let inc_off = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Mov {
                dst: inc_off,
                src: Value::Reg(off32),
                width: 4,
            },
            span,
        );
        self.emit(
            MirInstKind::Alu {
                op: AluOp::Add,
                dst: inc_off,
                src: Value::Imm(reg_step),
                width: 4,
            },
            span,
        );
        let new_off = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Select {
                dst: new_off,
                cond,
                then_: Value::Reg(inc_off),
                else_: Value::Reg(off32),
            },
            span,
        );
        self.emit(
            MirInstKind::Store {
                base: ap_addr,
                index: None,
                disp: off_disp,
                src: Value::Reg(new_off),
                width: 4,
                volatile: false,
            },
            span,
        );
        let ovf_next = self.add_reg_values(ovf_use, Value::Imm(ovf_step), span);
        let new_ovf = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Select {
                dst: new_ovf,
                cond,
                then_: Value::Reg(ovf),
                else_: Value::Reg(ovf_next),
            },
            span,
        );
        self.emit(
            MirInstKind::Store {
                base: ap_addr,
                index: None,
                disp: 8,
                src: Value::Reg(new_ovf),
                width: 8,
                volatile: false,
            },
            span,
        );
        Some(src)
    }

    fn lower_va_arg(&mut self, dst: Reg, ap: &Operand, ty: &Type, span: &Span) -> Option<()> {
        let sc = scalar_of(ty)?;
        let src = self.va_arg_source(ap, sc.is_float, 1, span)?;
        self.emit(
            MirInstKind::Load {
                dst,
                base: src,
                index: None,
                disp: 0,
                width: sc.width,
                signed: sc.signed,
                volatile: false,
            },
            span,
        );
        Some(())
    }

    fn lower_va_arg_128(&mut self, dst_addr: Reg, ap: &Operand, span: &Span) -> Option<()> {
        let src = self.va_arg_source(ap, false, 2, span)?;
        let lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: lo,
                base: src,
                index: None,
                disp: 0,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        let hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: hi,
                base: src,
                index: None,
                disp: 8,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        self.store_u128_to_addr(dst_addr, 0, lo, hi, span);
        Some(())
    }

    fn lower_va_arg_aggregate(
        &mut self,
        dst_addr: Reg,
        ap: &Operand,
        ty: &Type,
        span: &Span,
    ) -> Option<()> {
        let size = ty.size() as i64;
        if size <= 0 {
            return Some(());
        }
        let classes = crate::codegen::x86_64::Codegen::abi_classes(ty);
        if classes.is_empty() {
            return None;
        }
        let force_mem = classes.len() > 2
            || classes.iter().any(|c| {
                !matches!(
                    c,
                    AbiClass::Integer | AbiClass::Sse | AbiClass::SseUp | AbiClass::NoClass
                )
            });
        let gp_need = classes.iter().filter(|c| **c == AbiClass::Integer).count();
        let fp_need = classes.iter().filter(|c| **c == AbiClass::Sse).count();
        let ap_addr = self.operand_as_address(ap, span)?;
        let gp_off = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Load {
                dst: gp_off,
                base: ap_addr,
                index: None,
                disp: 0,
                width: 4,
                signed: false,
                volatile: false,
            },
            span,
        );
        let fp_off = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Load {
                dst: fp_off,
                base: ap_addr,
                index: None,
                disp: 4,
                width: 4,
                signed: false,
                volatile: false,
            },
            span,
        );
        let cond = self.tmp_reg(RegClass::Gp, 4);
        if force_mem {
            self.emit(
                MirInstKind::Mov {
                    dst: cond,
                    src: Value::Imm(0),
                    width: 4,
                },
                span,
            );
        } else {
            let gp_ok = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: gp_ok,
                    lhs: Value::Reg(gp_off),
                    rhs: Value::Imm(48 - 8 * gp_need as i64),
                    width: 4,
                    signed: false,
                    is_float: false,
                    cc: Cc::Le,
                },
                span,
            );
            let fp_ok = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::CmpSet {
                    dst: fp_ok,
                    lhs: Value::Reg(fp_off),
                    rhs: Value::Imm(176 - 16 * fp_need as i64),
                    width: 4,
                    signed: false,
                    is_float: false,
                    cc: Cc::Le,
                },
                span,
            );
            self.emit(
                MirInstKind::Mov {
                    dst: cond,
                    src: Value::Reg(gp_ok),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: cond,
                    src: Value::Reg(fp_ok),
                    width: 4,
                },
                span,
            );
        }
        let u32sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 4,
            signed: false,
        };
        let u64sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: false,
        };
        let gp64 = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Convert {
                dst: gp64,
                src: Value::Reg(gp_off),
                from: u32sc.cvt(),
                to: u64sc.cvt(),
            },
            span,
        );
        let fp64 = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Convert {
                dst: fp64,
                src: Value::Reg(fp_off),
                from: u32sc.cvt(),
                to: u64sc.cvt(),
            },
            span,
        );
        let regsave = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: regsave,
                base: ap_addr,
                index: None,
                disp: 16,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        let ovf_raw = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: ovf_raw,
                base: ap_addr,
                index: None,
                disp: 8,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        let align = ty.align().max(8) as i64;
        let aligned_ovf = if align > 8 {
            let raw = self.add_reg_values(ovf_raw, Value::Imm(align - 1), span);
            let r = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: r,
                    src: Value::Reg(raw),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: r,
                    src: Value::Imm(-align),
                    width: 8,
                },
                span,
            );
            r
        } else {
            ovf_raw
        };
        if force_mem {
            let step = ((size + 7) / 8) * 8;
            self.copy_aggregate_between(dst_addr, 0, aligned_ovf, 0, size, span);
            let new_ovf = self.add_reg_values(aligned_ovf, Value::Imm(step), span);
            self.emit(
                MirInstKind::Store {
                    base: ap_addr,
                    index: None,
                    disp: 8,
                    src: Value::Reg(new_ovf),
                    width: 8,
                    volatile: false,
                },
                span,
            );
            return Some(());
        }
        let mut gp_used = 0usize;
        let mut fp_used = 0usize;
        let mut last_sse_slot = 0usize;
        for (k, class) in classes.iter().enumerate() {
            let disp = (k as i64) * 8;
            let rem = (size - disp).clamp(0, 8);
            if rem <= 0 || *class == AbiClass::NoClass {
                continue;
            }
            let ovf_src = self.add_reg_values(aligned_ovf, Value::Imm(disp), span);
            let src = if force_mem {
                ovf_src
            } else {
                let reg_src = match class {
                    AbiClass::Integer => {
                        let base = self.add_reg_values(regsave, Value::Reg(gp64), span);
                        let r = self.add_reg_values(base, Value::Imm((gp_used as i64) * 8), span);
                        gp_used += 1;
                        r
                    },
                    AbiClass::Sse => {
                        let slot = fp_used;
                        fp_used += 1;
                        last_sse_slot = slot;
                        let base = self.add_reg_values(regsave, Value::Reg(fp64), span);
                        self.add_reg_values(base, Value::Imm((slot as i64) * 16), span)
                    },
                    AbiClass::SseUp => {
                        let base = self.add_reg_values(regsave, Value::Reg(fp64), span);
                        self.add_reg_values(base, Value::Imm((last_sse_slot as i64) * 16 + 8), span)
                    },
                    _ => return None,
                };
                let sel = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Select {
                        dst: sel,
                        cond,
                        then_: Value::Reg(reg_src),
                        else_: Value::Reg(ovf_src),
                    },
                    span,
                );
                sel
            };
            self.copy_aggregate_between(dst_addr, disp, src, 0, rem, span);
        }
        let step = ((size + 7) / 8) * 8;
        if force_mem {
            let new_ovf = self.add_reg_values(aligned_ovf, Value::Imm(step), span);
            self.emit(
                MirInstKind::Store {
                    base: ap_addr,
                    index: None,
                    disp: 8,
                    src: Value::Reg(new_ovf),
                    width: 8,
                    volatile: false,
                },
                span,
            );
        } else {
            let gp_inc = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: gp_inc,
                    src: Value::Reg(gp_off),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Add,
                    dst: gp_inc,
                    src: Value::Imm((gp_need * 8) as i64),
                    width: 4,
                },
                span,
            );
            let gp_new = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Select {
                    dst: gp_new,
                    cond,
                    then_: Value::Reg(gp_inc),
                    else_: Value::Reg(gp_off),
                },
                span,
            );
            self.emit(
                MirInstKind::Store {
                    base: ap_addr,
                    index: None,
                    disp: 0,
                    src: Value::Reg(gp_new),
                    width: 4,
                    volatile: false,
                },
                span,
            );
            let fp_inc = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: fp_inc,
                    src: Value::Reg(fp_off),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Add,
                    dst: fp_inc,
                    src: Value::Imm((fp_need * 16) as i64),
                    width: 4,
                },
                span,
            );
            let fp_new = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Select {
                    dst: fp_new,
                    cond,
                    then_: Value::Reg(fp_inc),
                    else_: Value::Reg(fp_off),
                },
                span,
            );
            self.emit(
                MirInstKind::Store {
                    base: ap_addr,
                    index: None,
                    disp: 4,
                    src: Value::Reg(fp_new),
                    width: 4,
                    volatile: false,
                },
                span,
            );
            let ovf_inc = self.add_reg_values(aligned_ovf, Value::Imm(step), span);
            let ovf_new = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Select {
                    dst: ovf_new,
                    cond,
                    then_: Value::Reg(ovf_raw),
                    else_: Value::Reg(ovf_inc),
                },
                span,
            );
            self.emit(
                MirInstKind::Store {
                    base: ap_addr,
                    index: None,
                    disp: 8,
                    src: Value::Reg(ovf_new),
                    width: 8,
                    volatile: false,
                },
                span,
            );
        }
        Some(())
    }

    fn lower_call(
        &mut self,
        dst: Option<Reg>,
        callee: &Operand,
        args: &[Operand],
        ret_ty: &Type,
        span: &Span,
        ssa_arg_tys: Option<&[Type]>,
    ) -> Option<()> {
        let (direct, indirect) = match callee {
            Operand::SymAddr(n, ty) | Operand::FnAddr(n, ty)
                if type_is_function(ty, n, self.func_names) && matches!(ty, Type::Func(..))
                    || matches!(callee, Operand::FnAddr(..)) =>
            {
                (Some(n.clone()), None)
            },
            Operand::SymAddr(n, ty)
                if self.func_names.contains(n) && matches!(ty, Type::Func(..)) =>
            {
                (Some(n.clone()), None)
            },
            Operand::SymAddr(n, _)
                if mir_builtin_supported(n)
                    || mir_forward_builtin(n).is_some()
                    || mir_mem_builtin(n) =>
            {
                (Some(n.clone()), None)
            },
            _ => {
                let sc = Some(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                });
                let v = self.lower_operand_value(callee, sc, span)?;
                let r = match v {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(
                        x,
                        Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 8,
                            signed: false,
                        },
                        span,
                    ),
                };
                (None, Some(r))
            },
        };
        // If the apparent direct callee was actually a global function-pointer
        // object, call through its loaded value.
        let (mut direct, indirect) = if direct.is_none() && indirect.is_none() {
            (None, None)
        } else {
            (direct, indirect)
        };
        let mut forwarded_from_builtin = false;
        let mut forwarded_is_libm = false;
        if let Some(name) = direct.as_deref() {
            if mir_inline_math_call(name) && !self.defined_funcs.contains(name) {
                return self.lower_builtin_call(dst, name, args, ret_ty, ssa_arg_tys, span);
            } else if let Some(fwd) = mir_forward_builtin(name) {
                forwarded_is_libm = crate::libm_builtins::libm_symbol(name).is_some();
                direct = Some(fwd);
                forwarded_from_builtin = true;
            } else if mir_mem_builtin(name) && !self.defined_funcs.contains(name) {
                if mir_mem_inline_size(args).is_some() {
                    return self.lower_inline_memory_call(dst, name, args, ret_ty, span);
                }
                // Non-constant sizes fall back to the libc symbol instead of
                // leaving an unresolved __builtin_* reference behind.
                let sym = match name {
                    "__builtin_memcpy_inline" => "memcpy",
                    "__builtin_memset_inline" => "memset",
                    _ => name.strip_prefix("__builtin_").unwrap_or(name),
                };
                direct = Some(sym.to_string());
                forwarded_from_builtin = true;
            } else if mir_builtin_supported(name) {
                return self.lower_builtin_call(dst, name, args, ret_ty, ssa_arg_tys, span);
            }
        }
        let param_tys: Option<Vec<Type>> = if forwarded_from_builtin {
            None
        } else {
            direct
                .as_ref()
                .and_then(|n| self.func_params.get(n).cloned())
                .or_else(|| match callee {
                    Operand::Var(v) => match &v.ty {
                        Type::Ptr(q) => match &q.base {
                            Type::Func(_, ps) => Some(ps.iter().map(|q| q.base.clone()).collect()),
                            _ => None,
                        },
                        Type::Func(_, ps) => Some(ps.iter().map(|q| q.base.clone()).collect()),
                        _ => None,
                    },
                    _ => None,
                })
        };
        let mut lowered = Vec::with_capacity(args.len());
        let mut abi_gp = 0usize;
        let mut abi_xmm = 0usize;
        for (i, a) in args.iter().enumerate() {
            let declared = param_tys.as_ref().and_then(|ps| ps.get(i));
            let ty = if forwarded_from_builtin {
                let libm_ld = forwarded_is_libm
                    && direct
                        .as_deref()
                        .and_then(crate::libm_builtins::result_type)
                        .is_some_and(|t| matches!(t, Type::LongDouble));
                let libm_default = if libm_ld { Type::LongDouble } else { Type::Double };
                let mut t = ssa_arg_tys
                    .and_then(|tys| tys.get(i).cloned())
                    .or_else(|| self.operand_type_hint(a))
                    .unwrap_or(if forwarded_is_libm { libm_default } else { Type::Int });
                if !forwarded_is_libm {
                    if let Type::Array(elem, _) = t {
                        t = Type::Ptr(elem);
                    }
                    t = match t {
                        Type::Float => Type::Double,
                        Type::Bool
                        | Type::Char
                        | Type::SChar
                        | Type::UChar
                        | Type::Char8
                        | Type::Char16
                        | Type::Char32
                        | Type::Short
                        | Type::UShort => Type::Int,
                        other => other,
                    };
                }
                t
            } else {
                match declared {
                    Some(t) => t.clone(),
                    None => {
                        // Variadic/unknown argument: default promotions.  Prefer
                        // the AST argument type recorded by the SSA builder (an
                        // SCCP-folded `__int128` expression becomes an untyped
                        // `Operand::Int` and must not silently shrink to 64 bits).
                        // Otherwise recover the literal type from the builder's
                        // constant-type table; if a folded literal no longer fits
                        // i32, promote it to long/ulong so it is neither truncated
                        // nor stored as a 4-byte stack argument.
                        let recorded = ssa_arg_tys.and_then(|tys| tys.get(i)).cloned();
                        let mut t = match recorded {
                            Some(t) => t,
                            None => {
                                let mut t = self.operand_type_hint(a).unwrap_or(Type::Int);
                                if let Operand::Int(v) = a {
                                    if *v < i64::MIN as i128 || *v > u64::MAX as i128 {
                                        t = if *v < 0 { Type::Int128 } else { Type::UInt128 };
                                    } else if *v < i32::MIN as i128 || *v > i32::MAX as i128 {
                                        t = if *v >= i64::MIN as i128 && *v <= i64::MAX as i128 {
                                            Type::Long
                                        } else {
                                            Type::ULong
                                        };
                                    }
                                }
                                t
                            },
                        };
                        // Array-typed expressions (string literals, array
                        // temporaries from ?: or compound literals) decay to a
                        // pointer in variadic argument context.
                        if let Type::Array(elem, _) = t {
                            t = Type::Ptr(elem);
                        }
                        match t {
                            Type::Float => Type::Double,
                            Type::Bool
                            | Type::Char
                            | Type::SChar
                            | Type::UChar
                            | Type::Char8
                            | Type::Char16
                            | Type::Char32
                            | Type::Short
                            | Type::UShort => Type::Int,
                            other => other,
                        }
                    },
                }
            };
            // Direct call arguments decay arrays to pointers before the
            // ABI-classification checks below.
            let ty = match ty {
                Type::Array(elem, _) => Type::Ptr(elem),
                other => other,
            };
            if is_128_ty(&ty) {
                let (lo, hi) = self.read_u128_operand(a, span)?;
                let slot = self.mir.new_stack_slot(16, 16, None);
                let addr = self.frame_addr(slot, span);
                self.store_u128_to_addr(addr, 0, lo, hi, span);
                lowered.push((Value::Reg(addr), ty.clone()));
                continue;
            }
            if aggregate_ty(&ty) {
                // Scalar argument passed to an aggregate parameter is the
                // transparent_union ABI shape: pass the member value in the
                // aggregate's first GP slot (zero-extended to 8 bytes) instead
                // of loading bytes from the operand's address (which for a
                // pointer value would dereference that pointer).
                let arg_ty = self.operand_type_hint(a);
                let scalar_arg = matches!(ty, Type::Struct(..) | Type::Union(..))
                    && match &arg_ty {
                        Some(t) if aggregate_ty(t) => false,
                        Some(_) => true,
                        None => {
                            !matches!(a, Operand::Var(v) if aggregate_ty(&v.ty))
                                && !matches!(a, Operand::SymAddr(_, t) if aggregate_ty(t))
                        },
                    };
                if scalar_arg {
                    let n8 = mir_small_int_aggregate(&ty)?;
                    if abi_gp + n8 > 6 {
                        return None;
                    }
                    let sc = arg_ty.as_ref().and_then(scalar_of).unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    });
                    if sc.is_float {
                        return None;
                    }
                    let v = self.lower_operand_value(a, Some(sc), span)?;
                    let wide = Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    };
                    let v = if sc.width < 8 || sc.is_bool {
                        self.convert_value(v, sc, wide, span)?
                    } else {
                        v
                    };
                    lowered.push((v, Type::ULongLong));
                    for _ in 1..n8 {
                        lowered.push((Value::Imm(0), Type::ULongLong));
                    }
                    abi_gp += n8;
                    continue;
                }
                let addr = self.value_addr_for_type(a, &ty, span)?;
                lowered.push((Value::Reg(addr), ty.clone()));
                continue;
            }
            let sc = scalar_of(&ty)?;
            if sc.is_float {
                if abi_xmm < 8 {
                    abi_xmm += 1;
                }
            } else if abi_gp < 6 {
                abi_gp += 1;
            }
            let v = self.lower_operand_value(a, Some(sc), span)?;
            let v = self.coerce_value(v, a, sc, span);
            lowered.push((v, ty));
        }
        let is_variadic = match &direct {
            Some(n) => match self.func_params.get(n) {
                Some(ps) => args.len() > ps.len(),
                None => false,
            },
            None => false,
        };
        // SSA assignment lowering may hand the call the target variable's
        // `SsaVar` directly (e.g. `float t = dcallee(...)` where the callee
        // returns `double`), so the call result representation can differ
        // from the destination vreg's declared type.  Capture the ABI return
        // in a correctly typed temporary and convert into the destination
        // after the call; feeding the raw return register to a narrower float
        // would keep the wrong lane.
        if aggregate_ty(ret_ty) || is_128_ty(ret_ty) {
            self.emit(
                MirInstKind::CallRaw {
                    dst,
                    direct,
                    indirect,
                    args: lowered,
                    ret_ty: ret_ty.clone(),
                    is_variadic,
                },
                span,
            );
            return Some(());
        }
        let ret_sc = scalar_of(ret_ty);
        let dst_sc = match dst {
            Some(Reg::Virt(v)) => self
                .mir
                .vregs
                .get(v as usize)
                .and_then(|info| info.ty.as_ref())
                .and_then(scalar_of),
            _ => None,
        };
        let need_convert = match (dst, ret_sc, dst_sc) {
            (Some(_), Some(r), Some(d)) => {
                d.is_bool
                    || !(d.is_float == r.is_float
                        && d.width == r.width
                        && (d.is_float || d.signed == r.signed))
            },
            _ => false,
        };
        let call_dst = if let (true, Some(r)) = (need_convert, ret_sc) {
            let class = if r.is_float { RegClass::Xmm } else { RegClass::Gp };
            Some(self.tmp_reg(class, r.width))
        } else {
            dst
        };
        self.emit(
            MirInstKind::CallRaw {
                dst: call_dst,
                direct,
                indirect,
                args: lowered,
                ret_ty: ret_ty.clone(),
                is_variadic,
            },
            span,
        );
        if let (true, Some(d), Some(src), Some(r), Some(t)) =
            (need_convert, dst, call_dst, ret_sc, dst_sc)
        {
            if t.is_bool {
                let rhs = if r.is_float {
                    Value::Reg(self.materialize_imm(0, r, span))
                } else {
                    Value::Imm(0)
                };
                self.emit(
                    MirInstKind::CmpSet {
                        dst: d,
                        lhs: Value::Reg(src),
                        rhs,
                        width: r.width,
                        signed: r.signed,
                        is_float: r.is_float,
                        cc: Cc::Ne,
                    },
                    span,
                );
            } else if t.is_float == r.is_float && t.width == r.width {
                self.emit(
                    MirInstKind::Mov {
                        dst: d,
                        src: Value::Reg(src),
                        width: t.width,
                    },
                    span,
                );
            } else {
                self.emit(
                    MirInstKind::Convert {
                        dst: d,
                        src: Value::Reg(src),
                        from: r.cvt(),
                        to: t.cvt(),
                    },
                    span,
                );
            }
        }
        Some(())
    }

    fn store_xmm_reg_to_mem_span(
        &mut self,
        src: Reg,
        base: Reg,
        disp: i64,
        len: u8,
        span: &Span,
    ) -> Option<()> {
        if len == 0 {
            return Some(());
        }
        if matches!(len, 4 | 8 | 16) {
            self.emit(
                MirInstKind::Store {
                    base,
                    index: None,
                    disp,
                    src: Value::Reg(src),
                    width: len,
                    volatile: false,
                },
                span,
            );
            return Some(());
        }
        if len > 16 {
            return None;
        }
        let slot = self.mir.new_stack_slot(16, 16, None);
        let tmp = self.frame_addr(slot, span);
        self.emit(
            MirInstKind::Store {
                base: tmp,
                index: None,
                disp: 0,
                src: Value::Reg(src),
                width: 16,
                volatile: false,
            },
            span,
        );
        self.copy_aggregate_between(base, disp, tmp, 0, len as i64, span);
        Some(())
    }

    fn widen_vector_scalar(
        &mut self,
        v: Value,
        from: Scalar,
        wide: Scalar,
        span: &Span,
    ) -> Option<Value> {
        match v {
            Value::Imm(x) => {
                let val = norm_imm(x as i128, wide);
                if val >= i32::MIN as i64 && val <= i32::MAX as i64 {
                    Some(Value::Imm(val))
                } else {
                    Some(Value::Reg(self.materialize_imm(val, wide, span)))
                }
            },
            Value::Reg(_) => self.convert_value(v, from, wide, span),
        }
    }

    fn lower_vector_bin(
        &mut self,
        dest: &SsaVar,
        op: BinOp,
        l: &Operand,
        r: &Operand,
        hint_l: Option<&Type>,
        hint_r: Option<&Type>,
        span: &Span,
    ) -> Option<()> {
        let (elem_ty, count) = match &dest.ty {
            Type::Vector(elem, n) => (elem.base.clone(), *n),
            _ => return None,
        };
        let lty = hint_l
            .cloned()
            .or_else(|| self.operand_type_hint(l))
            .or_else(|| operand_type(l));
        let rty = hint_r
            .cloned()
            .or_else(|| self.operand_type_hint(r))
            .or_else(|| operand_type(r));
        let l_vec = matches!(lty, Some(Type::Vector(..)));
        let r_vec = matches!(rty, Some(Type::Vector(..)));
        if !l_vec && !r_vec {
            return None;
        }
        let laddr = if l_vec {
            let ty = lty.as_ref()?;
            let Type::Vector(l_elem, n) = ty else {
                return None;
            };
            if *n != count || l_elem.base != elem_ty {
                return None;
            }
            Some(self.aggregate_operand_addr(l, ty, span)?)
        } else {
            None
        };
        let raddr = if r_vec {
            let ty = rty.as_ref()?;
            let Type::Vector(r_elem, n) = ty else {
                return None;
            };
            if *n != count || r_elem.base != elem_ty {
                return None;
            }
            Some(self.aggregate_operand_addr(r, ty, span)?)
        } else {
            None
        };
        let dst_addr = self.aggregate_dest_addr(dest, &dest.ty, span)?;
        // 16-byte vector fast path: load both vector operands into XMM and
        // emit one packed SSE2 ALU instruction instead of scalarising lane by
        // lane.  Unsupported element/op combinations fall through to the
        // existing scalar path.
        let elem_sc = scalar_of(&elem_ty)?;
        if !is_128_ty(&elem_ty)
            && elem_sc.width <= 8
            && elem_ty.size() * count == 16
            && l_vec
            && r_vec
        {
            let packed = if elem_sc.is_float {
                match (elem_sc.width, op) {
                    (4, BinOp::Add) => Some(FloatAluOp::AddPs),
                    (4, BinOp::Sub) => Some(FloatAluOp::SubPs),
                    (4, BinOp::Mul) => Some(FloatAluOp::MulPs),
                    (4, BinOp::Div) => Some(FloatAluOp::DivPs),
                    (8, BinOp::Add) => Some(FloatAluOp::AddPd),
                    (8, BinOp::Sub) => Some(FloatAluOp::SubPd),
                    (8, BinOp::Mul) => Some(FloatAluOp::MulPd),
                    (8, BinOp::Div) => Some(FloatAluOp::DivPd),
                    _ => None,
                }
            } else {
                match (elem_sc.width, op) {
                    (1, BinOp::Add) => Some(FloatAluOp::PaddB),
                    (1, BinOp::Sub) => Some(FloatAluOp::PsubB),
                    (2, BinOp::Add) => Some(FloatAluOp::PaddW),
                    (2, BinOp::Sub) => Some(FloatAluOp::PsubW),
                    (4, BinOp::Add) => Some(FloatAluOp::PaddD),
                    (4, BinOp::Sub) => Some(FloatAluOp::PsubD),
                    (8, BinOp::Add) => Some(FloatAluOp::PaddQ),
                    (8, BinOp::Sub) => Some(FloatAluOp::PsubQ),
                    (2, BinOp::Mul) => Some(FloatAluOp::Pmullw),
                    (_, BinOp::And) => Some(FloatAluOp::Pand),
                    (_, BinOp::Or) => Some(FloatAluOp::Por),
                    (_, BinOp::Xor) => Some(FloatAluOp::Pxor),
                    _ => None,
                }
            };
            if let (Some(pop), Some(la), Some(ra)) = (packed, laddr, raddr) {
                let lv = self.tmp_reg(RegClass::Xmm, 16);
                let rv = self.tmp_reg(RegClass::Xmm, 16);
                self.emit(
                    MirInstKind::Load {
                        dst: lv,
                        base: la,
                        index: None,
                        disp: 0,
                        width: 16,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Load {
                        dst: rv,
                        base: ra,
                        index: None,
                        disp: 0,
                        width: 16,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::FloatAlu {
                        op: pop,
                        dst: lv,
                        src: rv,
                        width: 16,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Store {
                        base: dst_addr,
                        index: None,
                        disp: 0,
                        src: Value::Reg(lv),
                        width: 16,
                        volatile: false,
                    },
                    span,
                );
                return Some(());
            }
        }
        if is_128_ty(&elem_ty) {
            let lp = if l_vec {
                None
            } else {
                Some(self.read_u128_operand(l, span)?)
            };
            let rp = if r_vec {
                None
            } else {
                Some(self.read_u128_operand(r, span)?)
            };
            for lane in 0..count {
                let off = (lane * elem_ty.size()) as i64;
                let (llo, lhi) = match (lp.as_ref(), laddr) {
                    (Some(p), _) => *p,
                    (None, Some(a)) => self.load_u128_from_addr(a, off, span),
                    _ => return None,
                };
                let (rlo, rhi) = match (rp.as_ref(), raddr) {
                    (Some(p), _) => *p,
                    (None, Some(a)) => self.load_u128_from_addr(a, off, span),
                    _ => return None,
                };
                let (res_lo, res_hi) = self.emit_u128_pair_bin(op, llo, lhi, rlo, rhi, span)?;
                self.store_u128_to_addr(dst_addr, off, res_lo, res_hi, span);
            }
            return Some(());
        }
        let elem_sc = scalar_of(&elem_ty)?;
        let is_float = elem_sc.is_float;
        let wide_sc = if is_float {
            elem_sc
        } else {
            Scalar {
                is_bool: false,
                is_float: false,
                width: 8,
                signed: elem_sc.signed,
            }
        };
        let prep_scalar = |this: &mut Self, op: &Operand| -> Option<Value> {
            let v = this.lower_value_for_type(op, &elem_ty, span)?;
            if is_float {
                match v {
                    Value::Reg(r) => Some(Value::Reg(r)),
                    Value::Imm(x) => Some(Value::Reg(this.materialize_imm(x, elem_sc, span))),
                }
            } else {
                this.widen_vector_scalar(v, elem_sc, wide_sc, span)
            }
        };
        let lscalar = if l_vec { None } else { Some(prep_scalar(self, l)?) };
        let rscalar = if r_vec { None } else { Some(prep_scalar(self, r)?) };
        let fop = match op {
            BinOp::Add => Some(FloatAluOp::Add),
            BinOp::Sub => Some(FloatAluOp::Sub),
            BinOp::Mul => Some(FloatAluOp::Mul),
            BinOp::Div => Some(FloatAluOp::Div),
            _ => None,
        };
        if is_float && fop.is_none() {
            return None;
        }
        if !is_float
            && !matches!(
                op,
                BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Mod
                    | BinOp::And
                    | BinOp::Or
                    | BinOp::Xor
            )
        {
            return None;
        }
        for lane in 0..count {
            let off = (lane * elem_ty.size()) as i64;
            let read_lane = |this: &mut Self, addr: Reg| -> Option<Value> {
                if is_float {
                    let r = this.tmp_reg(RegClass::Xmm, elem_sc.width);
                    this.emit(
                        MirInstKind::Load {
                            dst: r,
                            base: addr,
                            index: None,
                            disp: off,
                            width: elem_sc.width,
                            signed: false,
                            volatile: false,
                        },
                        span,
                    );
                    Some(Value::Reg(r))
                } else {
                    let r = this.tmp_reg(RegClass::Gp, 8);
                    this.emit(
                        MirInstKind::Load {
                            dst: r,
                            base: addr,
                            index: None,
                            disp: off,
                            width: elem_sc.width,
                            signed: elem_sc.signed,
                            volatile: false,
                        },
                        span,
                    );
                    Some(Value::Reg(r))
                }
            };
            let lv = match (lscalar.as_ref(), laddr) {
                (Some(v), _) => v.clone(),
                (None, Some(a)) => read_lane(self, a)?,
                _ => return None,
            };
            let rv = match (rscalar.as_ref(), raddr) {
                (Some(v), _) => v.clone(),
                (None, Some(a)) => read_lane(self, a)?,
                _ => return None,
            };
            let work =
                self.tmp_reg(if is_float { RegClass::Xmm } else { RegClass::Gp }, wide_sc.width);
            if is_float {
                let lr = match lv {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, elem_sc, span),
                };
                let rr = match rv {
                    Value::Reg(r) => r,
                    Value::Imm(x) => self.materialize_imm(x, elem_sc, span),
                };
                self.emit(
                    MirInstKind::Mov {
                        dst: work,
                        src: Value::Reg(lr),
                        width: elem_sc.width,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::FloatAlu {
                        op: fop.unwrap(),
                        dst: work,
                        src: rr,
                        width: elem_sc.width,
                    },
                    span,
                );
            } else if matches!(op, BinOp::Div | BinOp::Mod) {
                self.emit_int_divmod(work, lv, rv, 8, elem_sc.signed, op == BinOp::Mod, span)?;
            } else {
                self.emit(
                    MirInstKind::Mov {
                        dst: work,
                        src: lv,
                        width: 8,
                    },
                    span,
                );
                match op {
                    BinOp::Mul => self.emit(
                        MirInstKind::Imul {
                            dst: work,
                            src: rv,
                            width: 8,
                        },
                        span,
                    ),
                    BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor => {
                        let aop = match op {
                            BinOp::Add => AluOp::Add,
                            BinOp::Sub => AluOp::Sub,
                            BinOp::And => AluOp::And,
                            BinOp::Or => AluOp::Or,
                            BinOp::Xor => AluOp::Xor,
                            _ => unreachable!(),
                        };
                        self.emit(
                            MirInstKind::Alu {
                                op: aop,
                                dst: work,
                                src: rv,
                                width: 8,
                            },
                            span,
                        );
                    },
                    _ => return None,
                }
            }
            self.emit(
                MirInstKind::Store {
                    base: dst_addr,
                    index: None,
                    disp: off,
                    src: Value::Reg(work),
                    width: elem_sc.width,
                    volatile: false,
                },
                span,
            );
        }
        Some(())
    }

    fn emit_u128_pair_bin(
        &mut self,
        op: BinOp,
        lo1: Reg,
        hi1: Reg,
        lo2: Reg,
        hi2: Reg,
        span: &Span,
    ) -> Option<(Reg, Reg)> {
        match op {
            BinOp::Add => {
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let carry = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: carry,
                        lhs: Value::Reg(res_lo),
                        rhs: Value::Reg(lo1),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::B,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(carry),
                        width: 8,
                    },
                    span,
                );
                Some((res_lo, res_hi))
            },
            BinOp::Sub => {
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let borrow = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::CmpSet {
                        dst: borrow,
                        lhs: Value::Reg(lo1),
                        rhs: Value::Reg(lo2),
                        width: 8,
                        signed: false,
                        is_float: false,
                        cc: Cc::B,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: res_hi,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Sub,
                        dst: res_hi,
                        src: Value::Reg(borrow),
                        width: 8,
                    },
                    span,
                );
                Some((res_lo, res_hi))
            },
            BinOp::And | BinOp::Or | BinOp::Xor => {
                let aop = match op {
                    BinOp::And => AluOp::And,
                    BinOp::Or => AluOp::Or,
                    _ => AluOp::Xor,
                };
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: aop,
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: aop,
                        dst: res_hi,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                Some((res_lo, res_hi))
            },
            BinOp::Mul => {
                let res_lo = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_lo,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: res_lo,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let mask = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: mask,
                        src: Value::Imm(0xffff_ffff),
                        width: 8,
                    },
                    span,
                );
                let hh = self.mulhi_u64(lo1, lo2, mask, span);
                let c1 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: c1,
                        src: Value::Reg(lo1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: c1,
                        src: Value::Reg(hi2),
                        width: 8,
                    },
                    span,
                );
                let c2 = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: c2,
                        src: Value::Reg(hi1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst: c2,
                        src: Value::Reg(lo2),
                        width: 8,
                    },
                    span,
                );
                let res_hi = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Mov {
                        dst: res_hi,
                        src: Value::Reg(hh),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(c1),
                        width: 8,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Add,
                        dst: res_hi,
                        src: Value::Reg(c2),
                        width: 8,
                    },
                    span,
                );
                Some((res_lo, res_hi))
            },
            _ => None,
        }
    }

    fn lower_vector_un(&mut self, dest: &SsaVar, op: UnOp, e: &Operand, span: &Span) -> Option<()> {
        let (elem_ty, count) = match &dest.ty {
            Type::Vector(elem, n) => (elem.base.clone(), *n),
            _ => return None,
        };
        let src_ty = self.operand_type_hint(e).or_else(|| operand_type(e))?;
        let Type::Vector(src_elem, src_n) = &src_ty else {
            return None;
        };
        if *src_n != count || src_elem.base != elem_ty {
            return None;
        }
        let src_addr = self.aggregate_operand_addr(e, &src_ty, span)?;
        let dst_addr = self.aggregate_dest_addr(dest, &dest.ty, span)?;
        if op == UnOp::Plus {
            let size = dest.ty.size() as i64;
            if size > 0 {
                self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
            }
            return Some(());
        }
        if is_128_ty(&elem_ty) {
            if op != UnOp::Neg && op != UnOp::BitNot {
                return None;
            }
            let zero = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: zero,
                    src: Value::Imm(0),
                    width: 8,
                },
                span,
            );
            for lane in 0..count {
                let off = (lane * elem_ty.size()) as i64;
                let (lo, hi) = self.load_u128_from_addr(src_addr, off, span);
                let (res_lo, res_hi) = match op {
                    UnOp::BitNot => {
                        let nlo = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Mov {
                                dst: nlo,
                                src: Value::Reg(lo),
                                width: 8,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Unary {
                                op: UnaryOp::Not,
                                dst: nlo,
                                width: 8,
                            },
                            span,
                        );
                        let nhi = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Mov {
                                dst: nhi,
                                src: Value::Reg(hi),
                                width: 8,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Unary {
                                op: UnaryOp::Not,
                                dst: nhi,
                                width: 8,
                            },
                            span,
                        );
                        (nlo, nhi)
                    },
                    UnOp::Neg => {
                        let res_lo = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Mov {
                                dst: res_lo,
                                src: Value::Reg(zero),
                                width: 8,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::Sub,
                                dst: res_lo,
                                src: Value::Reg(lo),
                                width: 8,
                            },
                            span,
                        );
                        let borrow = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::CmpSet {
                                dst: borrow,
                                lhs: Value::Reg(zero),
                                rhs: Value::Reg(lo),
                                width: 8,
                                signed: false,
                                is_float: false,
                                cc: Cc::B,
                            },
                            span,
                        );
                        let res_hi = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Mov {
                                dst: res_hi,
                                src: Value::Reg(zero),
                                width: 8,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::Sub,
                                dst: res_hi,
                                src: Value::Reg(hi),
                                width: 8,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::Sub,
                                dst: res_hi,
                                src: Value::Reg(borrow),
                                width: 8,
                            },
                            span,
                        );
                        (res_lo, res_hi)
                    },
                    _ => return None,
                };
                self.store_u128_to_addr(dst_addr, off, res_lo, res_hi, span);
            }
            return Some(());
        }
        let elem_sc = scalar_of(&elem_ty)?;
        if elem_sc.is_float && op == UnOp::BitNot {
            return None;
        }
        for lane in 0..count {
            let off = (lane * elem_ty.size()) as i64;
            let work = self.tmp_reg(
                if elem_sc.is_float { RegClass::Xmm } else { RegClass::Gp },
                if elem_sc.is_float { elem_sc.width } else { 8 },
            );
            if elem_sc.is_float {
                let r = self.tmp_reg(RegClass::Xmm, elem_sc.width);
                self.emit(
                    MirInstKind::Load {
                        dst: r,
                        base: src_addr,
                        index: None,
                        disp: off,
                        width: elem_sc.width,
                        signed: false,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst: work,
                        src: Value::Reg(r),
                        width: elem_sc.width,
                    },
                    span,
                );
                match op {
                    UnOp::Neg => self.emit(
                        MirInstKind::FloatNeg {
                            dst: work,
                            width: elem_sc.width,
                        },
                        span,
                    ),
                    _ => return None,
                }
            } else {
                let r = self.tmp_reg(RegClass::Gp, 8);
                self.emit(
                    MirInstKind::Load {
                        dst: r,
                        base: src_addr,
                        index: None,
                        disp: off,
                        width: elem_sc.width,
                        signed: elem_sc.signed,
                        volatile: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Mov {
                        dst: work,
                        src: Value::Reg(r),
                        width: 8,
                    },
                    span,
                );
                match op {
                    UnOp::Neg => self.emit(
                        MirInstKind::Unary {
                            op: UnaryOp::Neg,
                            dst: work,
                            width: 8,
                        },
                        span,
                    ),
                    UnOp::BitNot => self.emit(
                        MirInstKind::Unary {
                            op: UnaryOp::Not,
                            dst: work,
                            width: 8,
                        },
                        span,
                    ),
                    _ => return None,
                }
            }
            self.emit(
                MirInstKind::Store {
                    base: dst_addr,
                    index: None,
                    disp: off,
                    src: Value::Reg(work),
                    width: elem_sc.width,
                    volatile: false,
                },
                span,
            );
        }
        Some(())
    }

    fn lower_vector_cast(
        &mut self,
        dest: &SsaVar,
        ty: &Type,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
        let size = ty.size() as i64;
        let src_ty = self.operand_type_hint(e).or_else(|| operand_type(e));
        match src_ty {
            Some(st) if aggregate_ty(&st) => {
                if st.size() as i64 != size {
                    return None;
                }
                let src_addr = self.aggregate_operand_addr(e, &st, span)?;
                self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
                Some(())
            },
            Some(st) if is_128_ty(&st) => {
                if size < 16 {
                    return None;
                }
                let (lo, hi) = self.read_u128_operand(e, span)?;
                self.store_u128_to_addr(dst_addr, 0, lo, hi, span);
                Some(())
            },
            Some(st) => {
                if st.size() as i64 != size {
                    return None;
                }
                let sc = scalar_of(&st)?;
                let v = self.lower_operand_value(e, Some(sc), span)?;
                let v = self.coerce_value(v, e, sc, span);
                self.emit(
                    MirInstKind::Store {
                        base: dst_addr,
                        index: None,
                        disp: 0,
                        src: v,
                        width: sc.width,
                        volatile: false,
                    },
                    span,
                );
                Some(())
            },
            None => {
                let sc = Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 8,
                    signed: false,
                };
                if size != 8 {
                    return None;
                }
                let v = self.lower_operand_value(e, Some(sc), span)?;
                let v = self.coerce_value(v, e, sc, span);
                self.emit(
                    MirInstKind::Store {
                        base: dst_addr,
                        index: None,
                        disp: 0,
                        src: v,
                        width: 8,
                        volatile: false,
                    },
                    span,
                );
                Some(())
            },
        }
    }

    fn lower_vector_to_scalar_cast(
        &mut self,
        dst: Reg,
        ty: &Type,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        let src_ty = self.operand_type_hint(e).or_else(|| operand_type(e))?;
        if !matches!(src_ty, Type::Vector(..)) {
            return None;
        }
        let src_addr = self.aggregate_operand_addr(e, &src_ty, span)?;
        let sc = scalar_of(ty)?;
        self.emit(
            MirInstKind::Load {
                dst,
                base: src_addr,
                index: None,
                disp: 0,
                width: sc.width,
                signed: !sc.is_float && sc.signed,
                volatile: false,
            },
            span,
        );
        Some(())
    }

    fn new_temp_slot_addr(&mut self, size: i64, align: u64, span: &Span) -> Reg {
        let slot = self.mir.new_stack_slot(size, align, None);
        self.frame_addr(slot, span)
    }

    fn ld_mem(base: Reg, disp: i64, width: u8) -> MemOperand {
        MemOperand::new(base, None, disp, width, false)
    }

    fn write_ld_bits(&mut self, addr: Reg, bits: &[u8; 10], span: &Span) -> Option<()> {
        let low = u64::from_le_bytes(bits[0..8].try_into().unwrap());
        let high = u16::from_le_bytes([bits[8], bits[9]]) as i64;
        let lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Mov {
                dst: lo,
                src: Value::Imm(low as i64),
                width: 8,
            },
            span,
        );
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp: 0,
                src: Value::Reg(lo),
                width: 8,
                volatile: false,
            },
            span,
        );
        let hi = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::Mov {
                dst: hi,
                src: Value::Imm(high),
                width: 4,
            },
            span,
        );
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp: 8,
                src: Value::Reg(hi),
                width: 2,
                volatile: false,
            },
            span,
        );
        Some(())
    }

    fn write_f128_bits(&mut self, addr: Reg, bits: &[u8; 16], span: &Span) -> Option<()> {
        let lo = u64::from_le_bytes(bits[0..8].try_into().unwrap());
        let hi = u64::from_le_bytes(bits[8..16].try_into().unwrap());
        for (idx, val) in [lo, hi].into_iter().enumerate() {
            let r = self.tmp_reg(RegClass::Gp, 8);
            self.emit(
                MirInstKind::Mov {
                    dst: r,
                    src: Value::Imm(val as i64),
                    width: 8,
                },
                span,
            );
            self.emit(
                MirInstKind::Store {
                    base: addr,
                    index: None,
                    disp: (idx * 8) as i64,
                    src: Value::Reg(r),
                    width: 8,
                    volatile: false,
                },
                span,
            );
        }
        Some(())
    }

    fn write_f128_const(&mut self, c: FloatConst, span: &Span) -> Option<Reg> {
        let addr = self.new_temp_slot_addr(16, 16, span);
        let fc = c.coerce_to(&Type::Float128);
        let FloatConst::Float128(bits) = fc else {
            return None;
        };
        self.write_f128_bits(addr, &bits, span)?;
        Some(addr)
    }

    fn float128_value_addr(&mut self, op: &Operand, span: &Span) -> Option<Reg> {
        match op {
            Operand::Float(c, _) => return self.write_f128_const(*c, span),
            Operand::Var(v) if matches!(v.ty, Type::Float128) => {
                return self.aggregate_operand_addr(op, &v.ty, span);
            },
            Operand::SymAddr(name, ty) if matches!(ty, Type::Float128) => {
                if self.is_local_name(name) {
                    let slot = self.local_slot_for_ty(name, ty)?;
                    return Some(self.frame_addr(slot, span));
                }
                return Some(self.sym_addr(name, false, span));
            },
            _ => {},
        }
        let ty = operand_type(op)
            .or_else(|| self.operand_type_hint(op))
            .unwrap_or(Type::Float128);
        if matches!(ty, Type::Float128) {
            return self.aggregate_operand_addr(op, &ty, span);
        }
        None
    }

    fn write_ld_const(&mut self, c: FloatConst, span: &Span) -> Option<Reg> {
        let addr = self.new_temp_slot_addr(16, 16, span);
        let fc = c.coerce_to(&Type::LongDouble);
        let FloatConst::LongDouble(bits) = fc else {
            return None;
        };
        self.write_ld_bits(addr, &bits, span)?;
        Some(addr)
    }

    fn write_ld_int_const(&mut self, v: i128, span: &Span) -> Option<Reg> {
        let c = FloatConst::from_int(&Type::LongDouble, v);
        let FloatConst::LongDouble(bits) = c else {
            return None;
        };
        let addr = self.new_temp_slot_addr(16, 16, span);
        self.write_ld_bits(addr, &bits, span)?;
        Some(addr)
    }

    fn scalar_value_ld_addr(&mut self, v: Value, sc: Scalar, span: &Span) -> Option<Reg> {
        let tmp = self.new_temp_slot_addr(16, 16, span);
        if sc.is_float {
            let r = match v {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, sc, span),
            };
            self.emit(
                MirInstKind::Store {
                    base: tmp,
                    index: None,
                    disp: 0,
                    src: Value::Reg(r),
                    width: sc.width,
                    volatile: false,
                },
                span,
            );
            let kind = if sc.width == 4 {
                X87CvtKind::FromF32
            } else {
                X87CvtKind::FromF64
            };
            self.emit(
                MirInstKind::X87Cvt {
                    kind,
                    dst: Self::ld_mem(tmp, 0, 16),
                    src: Self::ld_mem(tmp, 0, sc.width),
                    scratch: None,
                },
                span,
            );
            return Some(tmp);
        }
        let wide = Scalar {
            is_float: false,
            width: 8,
            signed: sc.signed,
            is_bool: false,
        };
        let wv = match v {
            Value::Imm(x) => {
                let val = norm_imm(x as i128, wide);
                Value::Reg(self.materialize_imm(val, wide, span))
            },
            Value::Reg(_) => self.convert_value(v, sc, wide, span)?,
        };
        let wreg = match wv {
            Value::Reg(r) => r,
            Value::Imm(x) => self.materialize_imm(x, wide, span),
        };
        self.emit(
            MirInstKind::Store {
                base: tmp,
                index: None,
                disp: 0,
                src: Value::Reg(wreg),
                width: 8,
                volatile: false,
            },
            span,
        );
        let kind = if sc.width == 8 && !sc.signed {
            X87CvtKind::FromU64
        } else {
            X87CvtKind::FromI64
        };
        self.emit(
            MirInstKind::X87Cvt {
                kind,
                dst: Self::ld_mem(tmp, 0, 16),
                src: Self::ld_mem(tmp, 0, 8),
                scratch: None,
            },
            span,
        );
        Some(tmp)
    }

    fn long_double_value_addr(&mut self, op: &Operand, span: &Span) -> Option<Reg> {
        match op {
            Operand::Float(c, _) => return self.write_ld_const(*c, span),
            Operand::Int(v) => return self.write_ld_int_const(*v, span),
            Operand::IntTy(v, _) => return self.write_ld_int_const(*v, span),
            Operand::Var(v) if matches!(v.ty, Type::LongDouble) => {
                return self.aggregate_operand_addr(op, &v.ty, span);
            },
            Operand::SymAddr(name, ty) if matches!(ty, Type::LongDouble) => {
                if self.is_local_name(name) {
                    let slot = self.local_slot_for_ty(name, ty)?;
                    return Some(self.frame_addr(slot, span));
                }
                return Some(self.sym_addr(name, false, span));
            },
            _ => {},
        }
        let src_ty = operand_type(op)
            .or_else(|| self.operand_type_hint(op))
            .unwrap_or(Type::Int);
        if let Type::Complex(q) = &src_ty {
            let inner = q.base.clone();
            let caddr = self.complex_value_addr(op, &src_ty, span)?;
            return self.complex_real_to_ld_addr(caddr, &inner, span);
        }
        if let Type::Imaginary(q) = &src_ty {
            let inner = q.base.clone();
            let iaddr = self.imaginary_value_addr(op, &inner, span)?;
            if matches!(inner, Type::LongDouble) {
                return Some(iaddr);
            }
            let v = self.load_scalar_mem(iaddr, 0, &inner, span)?;
            let sc = scalar_of(&inner)?;
            return self.scalar_value_ld_addr(v, sc, span);
        }
        if is_128_ty(&src_ty) {
            return None;
        }
        let sc = scalar_of(&src_ty)?;
        let v = self.lower_value_for_type(op, &src_ty, span)?;
        self.scalar_value_ld_addr(v, sc, span)
    }

    fn ld_addr_to_scalar_value(&mut self, addr: Reg, to: Scalar, span: &Span) -> Option<Value> {
        if to.is_bool {
            let truth = self.component_truth_at(addr, 0, &Type::LongDouble, span)?;
            return Some(Value::Reg(truth));
        }
        let tmp = self.new_temp_slot_addr(16, 16, span);
        let (kind, dwidth, scratch) = if to.is_float {
            let k = if to.width == 4 {
                X87CvtKind::ToF32
            } else {
                X87CvtKind::ToF64
            };
            (k, if to.width == 4 { 4u8 } else { 8u8 }, None)
        } else {
            let k = if to.width == 8 && !to.signed {
                X87CvtKind::ToU64
            } else {
                X87CvtKind::ToI64
            };
            let saddr = self.new_temp_slot_addr(48, 16, span);
            (k, 8u8, Some(Self::ld_mem(saddr, 0, 16)))
        };
        self.emit(
            MirInstKind::X87Cvt {
                kind,
                dst: Self::ld_mem(tmp, 0, dwidth),
                src: Self::ld_mem(addr, 0, 16),
                scratch,
            },
            span,
        );
        let class = if to.is_float { RegClass::Xmm } else { RegClass::Gp };
        let out = self.tmp_reg(class, to.width);
        self.emit(
            MirInstKind::Load {
                dst: out,
                base: tmp,
                index: None,
                disp: 0,
                width: to.width,
                signed: !to.is_float && to.signed,
                volatile: false,
            },
            span,
        );
        Some(Value::Reg(out))
    }

    fn long_double_to_scalar_to_reg(
        &mut self,
        dst: Reg,
        ty: &Type,
        addr: Reg,
        span: &Span,
    ) -> Option<()> {
        let sc = scalar_of(ty)?;
        let v = self.ld_addr_to_scalar_value(addr, sc, span)?;
        match v {
            Value::Reg(r) => {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(r),
                        width: sc.width.max(1),
                    },
                    span,
                );
            },
            Value::Imm(x) => {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(x),
                        width: sc.width.max(4),
                    },
                    span,
                );
            },
        }
        Some(())
    }

    fn lower_long_double_bin_inst(
        &mut self,
        dest: &SsaVar,
        op: BinOp,
        l: &Operand,
        r: &Operand,
        span: &Span,
    ) -> Option<()> {
        if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::EqEq | BinOp::Ne) {
            let la = self.long_double_value_addr(l, span)?;
            let ra = self.long_double_value_addr(r, span)?;
            let dst = self.dest_vreg(dest)?;
            let cop = match op {
                BinOp::Lt => X87CmpKind::Lt,
                BinOp::Le => X87CmpKind::Le,
                BinOp::Gt => X87CmpKind::Gt,
                BinOp::Ge => X87CmpKind::Ge,
                BinOp::EqEq => X87CmpKind::Eq,
                BinOp::Ne => X87CmpKind::Ne,
                _ => unreachable!(),
            };
            self.emit(
                MirInstKind::X87Cmp {
                    dst,
                    op: cop,
                    lhs: Self::ld_mem(la, 0, 16),
                    rhs: Self::ld_mem(ra, 0, 16),
                },
                span,
            );
            return Some(());
        }
        let is_ld_dest = matches!(dest.ty, Type::LongDouble);
        let copy_shape = op == BinOp::Add
            && (matches!(r, Operand::Int(0))
                || (matches!(r, Operand::Float(c, _) if c.is_zero())
                    && matches!(l, Operand::Float(..))));
        if copy_shape {
            let la = self.long_double_value_addr(l, span)?;
            if is_ld_dest {
                let da = self.aggregate_dest_addr(dest, &dest.ty, span)?;
                if da != la {
                    self.copy_aggregate_between(da, 0, la, 0, 16, span);
                }
            } else {
                let dst = self.dest_vreg(dest)?;
                self.long_double_to_scalar_to_reg(dst, &dest.ty, la, span)?;
            }
            return Some(());
        }
        let bop = match op {
            BinOp::Add => X87BinKind::Add,
            BinOp::Sub => X87BinKind::Sub,
            BinOp::Mul => X87BinKind::Mul,
            BinOp::Div => X87BinKind::Div,
            _ => return None,
        };
        let la = self.long_double_value_addr(l, span)?;
        let ra = self.long_double_value_addr(r, span)?;
        if is_ld_dest {
            let da = self.aggregate_dest_addr(dest, &dest.ty, span)?;
            self.emit(
                MirInstKind::X87Bin {
                    op: bop,
                    dst: Self::ld_mem(da, 0, 16),
                    lhs: Self::ld_mem(la, 0, 16),
                    rhs: Self::ld_mem(ra, 0, 16),
                },
                span,
            );
        } else {
            let tmp = self.new_temp_slot_addr(16, 16, span);
            self.emit(
                MirInstKind::X87Bin {
                    op: bop,
                    dst: Self::ld_mem(tmp, 0, 16),
                    lhs: Self::ld_mem(la, 0, 16),
                    rhs: Self::ld_mem(ra, 0, 16),
                },
                span,
            );
            let dst = self.dest_vreg(dest)?;
            self.long_double_to_scalar_to_reg(dst, &dest.ty, tmp, span)?;
        }
        Some(())
    }

    fn lower_float128_un_inst(
        &mut self,
        dest: &SsaVar,
        op: UnOp,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        let dst = self.aggregate_dest_addr(dest, &dest.ty, span)?;
        let src = self.float128_value_addr(e, span)?;
        let lo = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: lo,
                base: src,
                index: None,
                disp: 0,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        let hi = self.tmp_reg(RegClass::Gp, 8);
        self.emit(
            MirInstKind::Load {
                dst: hi,
                base: src,
                index: None,
                disp: 8,
                width: 8,
                signed: false,
                volatile: false,
            },
            span,
        );
        match op {
            UnOp::Plus => {},
            UnOp::Neg => {
                let mask = self.materialize_imm(
                    0x8000_0000_0000_0000u64 as i64,
                    Scalar {
                        is_float: false,
                        width: 8,
                        signed: false,
                        is_bool: false,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: hi,
                        src: Value::Reg(mask),
                        width: 8,
                    },
                    span,
                );
            },
            UnOp::BitNot => {
                let all = self.materialize_imm(
                    -1i64,
                    Scalar {
                        is_float: false,
                        width: 8,
                        signed: false,
                        is_bool: false,
                    },
                    span,
                );
                for r in [lo, hi] {
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Xor,
                            dst: r,
                            src: Value::Reg(all),
                            width: 8,
                        },
                        span,
                    );
                }
            },
            UnOp::Not => {
                // Fallback: Float128 truthiness belongs in a scalar compare.
                return None;
            },
        }
        self.emit(
            MirInstKind::Store {
                base: dst,
                index: None,
                disp: 0,
                src: Value::Reg(lo),
                width: 8,
                volatile: false,
            },
            span,
        );
        self.emit(
            MirInstKind::Store {
                base: dst,
                index: None,
                disp: 8,
                src: Value::Reg(hi),
                width: 8,
                volatile: false,
            },
            span,
        );
        Some(())
    }

    fn lower_long_double_un_inst(
        &mut self,
        dest: &SsaVar,
        op: UnOp,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        if op == UnOp::Not {
            let addr = self.long_double_value_addr(e, span)?;
            let dst = self.dest_vreg(dest)?;
            let truth = self.component_truth_at(addr, 0, &Type::LongDouble, span)?;
            self.emit(
                MirInstKind::CmpSet {
                    dst,
                    lhs: Value::Reg(truth),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::E,
                },
                span,
            );
            return Some(());
        }
        let is_ld_dest = matches!(dest.ty, Type::LongDouble);
        let la = self.long_double_value_addr(e, span)?;
        if op == UnOp::Plus {
            if is_ld_dest {
                let da = self.aggregate_dest_addr(dest, &dest.ty, span)?;
                if da != la {
                    self.copy_aggregate_between(da, 0, la, 0, 16, span);
                }
            } else {
                let dst = self.dest_vreg(dest)?;
                self.long_double_to_scalar_to_reg(dst, &dest.ty, la, span)?;
            }
            return Some(());
        }
        if op == UnOp::Neg {
            if is_ld_dest {
                let da = self.aggregate_dest_addr(dest, &dest.ty, span)?;
                self.emit(
                    MirInstKind::X87Un {
                        op: X87UnKind::Neg,
                        dst: Self::ld_mem(da, 0, 16),
                        src: Self::ld_mem(la, 0, 16),
                    },
                    span,
                );
            } else {
                let tmp = self.new_temp_slot_addr(16, 16, span);
                self.emit(
                    MirInstKind::X87Un {
                        op: X87UnKind::Neg,
                        dst: Self::ld_mem(tmp, 0, 16),
                        src: Self::ld_mem(la, 0, 16),
                    },
                    span,
                );
                let dst = self.dest_vreg(dest)?;
                self.long_double_to_scalar_to_reg(dst, &dest.ty, tmp, span)?;
            }
            return Some(());
        }
        None
    }

    fn lower_long_double_cast_inst(
        &mut self,
        dest: &SsaVar,
        ty: &Type,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        let src_addr = self.long_double_value_addr(e, span)?;
        if matches!(ty, Type::LongDouble) {
            let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
            if dst_addr != src_addr {
                self.copy_aggregate_between(dst_addr, 0, src_addr, 0, 16, span);
            }
            return Some(());
        }
        let dst = self.dest_vreg(dest)?;
        self.long_double_to_scalar_to_reg(dst, ty, src_addr, span)
    }

    fn complex_inner_ty(ty: &Type) -> Option<Type> {
        match ty {
            Type::Complex(q) | Type::Imaginary(q) => Some(q.base.clone()),
            _ => None,
        }
    }

    fn complex_comp_addr(&mut self, base: Reg, off: i64, span: &Span) -> Reg {
        if off == 0 {
            base
        } else {
            self.add_reg_values(base, Value::Imm(off), span)
        }
    }

    fn load_scalar_mem(&mut self, base: Reg, disp: i64, ty: &Type, span: &Span) -> Option<Value> {
        let sc = scalar_of(ty)?;
        let class = if sc.is_float { RegClass::Xmm } else { RegClass::Gp };
        let dst = self.tmp_reg(class, sc.width);
        self.emit(
            MirInstKind::Load {
                dst,
                base,
                index: None,
                disp,
                width: sc.width,
                signed: !sc.is_float && sc.signed,
                volatile: false,
            },
            span,
        );
        Some(Value::Reg(dst))
    }

    fn store_scalar_mem(
        &mut self,
        base: Reg,
        disp: i64,
        val: Value,
        ty: &Type,
        span: &Span,
    ) -> Option<()> {
        let sc = scalar_of(ty)?;
        self.emit(
            MirInstKind::Store {
                base,
                index: None,
                disp,
                src: val,
                width: sc.width,
                volatile: false,
            },
            span,
        );
        Some(())
    }

    fn convert_scalar_between(
        &mut self,
        v: Value,
        from: Scalar,
        to: Scalar,
        span: &Span,
    ) -> Option<Value> {
        if from == to {
            return Some(v);
        }
        match v {
            Value::Imm(x) => {
                if to.is_float {
                    Some(Value::Reg(self.materialize_imm(x, to, span)))
                } else {
                    Some(Value::Imm(norm_imm(x as i128, to)))
                }
            },
            Value::Reg(_) => self.convert_value(v, from, to, span),
        }
    }

    fn convert_scalar_typed_value(
        &mut self,
        v: Value,
        from_ty: &Type,
        to_ty: &Type,
        span: &Span,
    ) -> Option<Value> {
        let from = scalar_of(from_ty)?;
        let to = scalar_of(to_ty)?;
        self.convert_scalar_between(v, from, to, span)
    }

    fn emit_scalar_bin_value(
        &mut self,
        op: BinOp,
        lv: Value,
        rv: Value,
        ty: &Type,
        span: &Span,
    ) -> Option<Value> {
        let sc = scalar_of(ty)?;
        if sc.is_float {
            let lr = match lv {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, sc, span),
            };
            let rr = match rv {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, sc, span),
            };
            let fop = match op {
                BinOp::Add => FloatAluOp::Add,
                BinOp::Sub => FloatAluOp::Sub,
                BinOp::Mul => FloatAluOp::Mul,
                BinOp::Div => FloatAluOp::Div,
                _ => return None,
            };
            let dst = self.tmp_reg(RegClass::Xmm, sc.width);
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(lr),
                    width: sc.width,
                },
                span,
            );
            self.emit(
                MirInstKind::FloatAlu {
                    op: fop,
                    dst,
                    src: rr,
                    width: sc.width,
                },
                span,
            );
            return Some(Value::Reg(dst));
        }
        let w = sc.width.max(4);
        let work_sc = Scalar {
            is_float: false,
            width: w,
            signed: sc.signed,
            is_bool: false,
        };
        let lv = self.convert_scalar_between(lv, sc, work_sc, span)?;
        let rv = self.convert_scalar_between(rv, sc, work_sc, span)?;
        let dst = self.tmp_reg(RegClass::Gp, w);
        match op {
            BinOp::Div | BinOp::Mod => {
                self.emit_int_divmod(dst, lv, rv, w, sc.signed, op == BinOp::Mod, span)?;
            },
            BinOp::Mul => {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: lv,
                        width: w,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Imul {
                        dst,
                        src: rv,
                        width: w,
                    },
                    span,
                );
            },
            BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor => {
                let aop = match op {
                    BinOp::Add => AluOp::Add,
                    BinOp::Sub => AluOp::Sub,
                    BinOp::And => AluOp::And,
                    BinOp::Or => AluOp::Or,
                    BinOp::Xor => AluOp::Xor,
                    _ => unreachable!(),
                };
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: lv,
                        width: w,
                    },
                    span,
                );
                self.emit(
                    MirInstKind::Alu {
                        op: aop,
                        dst,
                        src: rv,
                        width: w,
                    },
                    span,
                );
            },
            _ => return None,
        }
        Some(Value::Reg(dst))
    }

    fn emit_scalar_neg_value(&mut self, v: Value, ty: &Type, span: &Span) -> Option<Value> {
        let sc = scalar_of(ty)?;
        if sc.is_float {
            let src = match v {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, sc, span),
            };
            let dst = self.tmp_reg(RegClass::Xmm, sc.width);
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(src),
                    width: sc.width,
                },
                span,
            );
            self.emit(
                MirInstKind::FloatNeg {
                    dst,
                    width: sc.width,
                },
                span,
            );
            Some(Value::Reg(dst))
        } else {
            let w = sc.width.max(4);
            let work_sc = Scalar {
                is_float: false,
                width: w,
                signed: sc.signed,
                is_bool: false,
            };
            let v = self.convert_scalar_between(v, sc, work_sc, span)?;
            let dst = self.tmp_reg(RegClass::Gp, w);
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: v,
                    width: w,
                },
                span,
            );
            self.emit(
                MirInstKind::Unary {
                    op: UnaryOp::Neg,
                    dst,
                    width: w,
                },
                span,
            );
            Some(Value::Reg(dst))
        }
    }

    fn emit_scalar_cmp_value(
        &mut self,
        op: BinOp,
        lv: Value,
        rv: Value,
        ty: &Type,
        span: &Span,
    ) -> Option<Value> {
        let sc = scalar_of(ty)?;
        let lv = if sc.is_float {
            match lv {
                Value::Reg(_) => lv,
                Value::Imm(x) => Value::Reg(self.materialize_imm(x, sc, span)),
            }
        } else {
            lv
        };
        let rv = if sc.is_float {
            match rv {
                Value::Reg(_) => rv,
                Value::Imm(x) => Value::Reg(self.materialize_imm(x, sc, span)),
            }
        } else {
            rv
        };
        let cc = match op {
            BinOp::EqEq => Cc::E,
            BinOp::Ne => Cc::Ne,
            BinOp::Lt => Cc::L,
            BinOp::Le => Cc::Le,
            BinOp::Gt => Cc::G,
            BinOp::Ge => Cc::Ge,
            _ => return None,
        };
        let dst = self.tmp_reg(RegClass::Gp, 4);
        self.emit(
            MirInstKind::CmpSet {
                dst,
                lhs: lv,
                rhs: rv,
                width: sc.width,
                signed: sc.signed,
                is_float: sc.is_float,
                cc,
            },
            span,
        );
        Some(Value::Reg(dst))
    }

    fn scalar_component_truth_at(
        &mut self,
        base: Reg,
        disp: i64,
        inner: &Type,
        span: &Span,
    ) -> Option<Reg> {
        let sc = scalar_of(inner)?;
        let v = self.load_scalar_mem(base, disp, inner, span)?;
        let out = self.tmp_reg(RegClass::Gp, 4);
        if sc.is_float {
            let r = match v {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, sc, span),
            };
            self.emit_bool_convert(out, Value::Reg(r), sc, span)?;
        } else if let Value::Imm(x) = v {
            self.emit(
                MirInstKind::Mov {
                    dst: out,
                    src: Value::Imm(if x != 0 { 1 } else { 0 }),
                    width: 4,
                },
                span,
            );
        } else if let Value::Reg(r) = v {
            self.emit(
                MirInstKind::CmpSet {
                    dst: out,
                    lhs: Value::Reg(r),
                    rhs: Value::Imm(0),
                    width: sc.width,
                    signed: sc.signed,
                    is_float: false,
                    cc: Cc::Ne,
                },
                span,
            );
        }
        Some(out)
    }

    fn complex_truth_reg(&mut self, addr: Reg, inner: &Type, span: &Span) -> Option<Reg> {
        let off = inner.size() as i64;
        if matches!(inner, Type::LongDouble) {
            let a = self.component_truth_at(addr, 0, inner, span)?;
            let b = self.component_truth_at(addr, off, inner, span)?;
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Or,
                    dst: a,
                    src: Value::Reg(b),
                    width: 8,
                },
                span,
            );
            Some(a)
        } else {
            let a = self.scalar_component_truth_at(addr, 0, inner, span)?;
            let b = self.scalar_component_truth_at(addr, off, inner, span)?;
            let r = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: r,
                    src: Value::Reg(a),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::Or,
                    dst: r,
                    src: Value::Reg(b),
                    width: 4,
                },
                span,
            );
            Some(r)
        }
    }

    fn memory_object_addr(&mut self, op: &Operand, ty: &Type, span: &Span) -> Option<Reg> {
        match op {
            Operand::Var(v) => {
                if matches!(v.ty, Type::Ptr(_)) {
                    return self.vreg_for_var(v);
                }
                let base = v.base.clone();
                let vty = if aggregate_ty(&v.ty) { v.ty.clone() } else { ty.clone() };
                self.object_addr_for_base(&base, &vty, span)
            },
            Operand::SymAddr(n, ty2) => {
                let eff = if aggregate_ty(ty2) { ty2.clone() } else { ty.clone() };
                if self.is_local_name(n) {
                    let slot = self.local_slot_for_ty(n, &eff)?;
                    Some(self.frame_addr(slot, span))
                } else {
                    Some(self.sym_addr(n, false, span))
                }
            },
            _ => self.aggregate_operand_addr(op, ty, span),
        }
    }

    fn convert_component_mem(
        &mut self,
        src_base: Reg,
        src_disp: i64,
        src_ty: &Type,
        dst_base: Reg,
        dst_disp: i64,
        dst_ty: &Type,
        span: &Span,
    ) -> Option<()> {
        if src_ty == dst_ty {
            if src_base == dst_base && src_disp == dst_disp {
                return Some(());
            }
            let src = self.complex_comp_addr(src_base, src_disp, span);
            let dst = self.complex_comp_addr(dst_base, dst_disp, span);
            let size = src_ty.size().max(1) as i64;
            self.copy_aggregate_between(dst, 0, src, 0, size, span);
            return Some(());
        }
        if matches!(src_ty, Type::LongDouble) {
            let dst_sc = scalar_of(dst_ty)?;
            let src = self.complex_comp_addr(src_base, src_disp, span);
            let v = self.ld_addr_to_scalar_value(src, dst_sc, span)?;
            self.store_scalar_mem(dst_base, dst_disp, v, dst_ty, span)?;
            return Some(());
        }
        if matches!(dst_ty, Type::LongDouble) {
            let src_sc = scalar_of(src_ty)?;
            let v = self.load_scalar_mem(src_base, src_disp, src_ty, span)?;
            let ld = self.scalar_value_ld_addr(v, src_sc, span)?;
            let dst = self.complex_comp_addr(dst_base, dst_disp, span);
            self.copy_aggregate_between(dst, 0, ld, 0, 16, span);
            return Some(());
        }
        let v = self.load_scalar_mem(src_base, src_disp, src_ty, span)?;
        let v = self.convert_scalar_typed_value(v, src_ty, dst_ty, span)?;
        self.store_scalar_mem(dst_base, dst_disp, v, dst_ty, span)?;
        Some(())
    }

    fn store_scalar_to_complex_addr(
        &mut self,
        dst_addr: Reg,
        op: &Operand,
        dst_inner: &Type,
        span: &Span,
    ) -> Option<()> {
        let src_ty = operand_type(op)
            .or_else(|| self.operand_type_hint(op))
            .unwrap_or(Type::Int);
        let imag_disp = dst_inner.size() as i64;
        if let Type::Imaginary(q) = &src_ty {
            let src_inner = q.base.clone();
            let src_addr = self.memory_object_addr(op, &src_ty, span)?;
            self.zero_complex_component(dst_addr, 0, dst_inner, span)?;
            self.convert_component_mem(
                src_addr, 0, &src_inner, dst_addr, imag_disp, dst_inner, span,
            )?;
            return Some(());
        }
        if matches!(src_ty, Type::LongDouble) {
            let src_ld = self.long_double_value_addr(op, span)?;
            self.convert_component_mem(src_ld, 0, &Type::LongDouble, dst_addr, 0, dst_inner, span)?;
            self.zero_complex_component(dst_addr, imag_disp, dst_inner, span)?;
            return Some(());
        }
        let src_sc = scalar_of(&src_ty)?;
        let v = self.lower_value_for_type(op, &src_ty, span)?;
        if matches!(dst_inner, Type::LongDouble) {
            let real_ld = self.scalar_value_ld_addr(v, src_sc, span)?;
            self.copy_aggregate_between(dst_addr, 0, real_ld, 0, 16, span);
            let zero_ld = self.write_ld_const(FloatConst::zero(&Type::LongDouble), span)?;
            let imag_addr = self.complex_comp_addr(dst_addr, imag_disp, span);
            self.copy_aggregate_between(imag_addr, 0, zero_ld, 0, 16, span);
            return Some(());
        }
        let dst_sc = scalar_of(dst_inner)?;
        let v = self.convert_scalar_between(v, src_sc, dst_sc, span)?;
        self.store_scalar_mem(dst_addr, 0, v, dst_inner, span)?;
        self.zero_complex_component(dst_addr, imag_disp, dst_inner, span)?;
        Some(())
    }

    fn zero_complex_component(
        &mut self,
        base: Reg,
        disp: i64,
        ty: &Type,
        span: &Span,
    ) -> Option<()> {
        if matches!(ty, Type::LongDouble) {
            let z = self.write_ld_const(FloatConst::zero(&Type::LongDouble), span)?;
            let addr = self.complex_comp_addr(base, disp, span);
            self.copy_aggregate_between(addr, 0, z, 0, 16, span);
            return Some(());
        }
        let sc = scalar_of(ty)?;
        let v = if sc.is_float {
            Value::Reg(self.materialize_imm(0, sc, span))
        } else {
            Value::Imm(0)
        };
        self.store_scalar_mem(base, disp, v, ty, span)
    }

    fn complex_value_addr(&mut self, op: &Operand, target_ty: &Type, span: &Span) -> Option<Reg> {
        let Type::Complex(dst_q) = target_ty else {
            return None;
        };
        let dst_inner = dst_q.base.clone();
        let src_ty = operand_type(op).or_else(|| self.operand_type_hint(op));
        if let Some(st) = src_ty.as_ref() {
            if let Type::Complex(sq) = st {
                let src_inner = sq.base.clone();
                let src_addr = self.memory_object_addr(op, st, span)?;
                if src_inner == dst_inner {
                    return Some(src_addr);
                }
                let slot_size = target_ty.size().max(1) as i64;
                let align = target_ty.align().max(1).next_power_of_two() as u64;
                let dst_addr = self.new_temp_slot_addr(slot_size, align, span);
                let src_size = src_inner.size() as i64;
                let dst_size = dst_inner.size() as i64;
                self.convert_component_mem(src_addr, 0, &src_inner, dst_addr, 0, &dst_inner, span)?;
                self.convert_component_mem(
                    src_addr, src_size, &src_inner, dst_addr, dst_size, &dst_inner, span,
                )?;
                return Some(dst_addr);
            }
        }
        let slot_size = target_ty.size().max(1) as i64;
        let align = target_ty.align().max(1).next_power_of_two() as u64;
        let dst_addr = self.new_temp_slot_addr(slot_size, align, span);
        self.store_scalar_to_complex_addr(dst_addr, op, &dst_inner, span)?;
        Some(dst_addr)
    }

    fn complex_real_to_ld_addr(&mut self, addr: Reg, inner: &Type, span: &Span) -> Option<Reg> {
        if matches!(inner, Type::LongDouble) {
            Some(addr)
        } else {
            let v = self.load_scalar_mem(addr, 0, inner, span)?;
            let sc = scalar_of(inner)?;
            self.scalar_value_ld_addr(v, sc, span)
        }
    }

    fn complex_to_scalar_to_reg(
        &mut self,
        dst: Reg,
        ty: &Type,
        addr: Reg,
        inner: &Type,
        span: &Span,
    ) -> Option<()> {
        if matches!(ty, Type::Bool) {
            let truth = self.complex_truth_reg(addr, inner, span)?;
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(truth),
                    width: 1,
                },
                span,
            );
            return Some(());
        }
        let target_sc = scalar_of(ty)?;
        let v = if matches!(inner, Type::LongDouble) {
            self.ld_addr_to_scalar_value(addr, target_sc, span)?
        } else {
            let comp = self.load_scalar_mem(addr, 0, inner, span)?;
            let inner_sc = scalar_of(inner)?;
            self.convert_scalar_between(comp, inner_sc, target_sc, span)?
        };
        match v {
            Value::Reg(r) => {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(r),
                        width: target_sc.width.max(1),
                    },
                    span,
                );
            },
            Value::Imm(x) => {
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(x),
                        width: target_sc.width.max(4),
                    },
                    span,
                );
            },
        }
        Some(())
    }

    fn complex_to_scalar_value(
        &mut self,
        addr: Reg,
        inner: &Type,
        target: Scalar,
        span: &Span,
    ) -> Option<Value> {
        if target.is_bool {
            let truth = self.complex_truth_reg(addr, inner, span)?;
            return Some(Value::Reg(truth));
        }
        if matches!(inner, Type::LongDouble) {
            return self.ld_addr_to_scalar_value(addr, target, span);
        }
        let comp = self.load_scalar_mem(addr, 0, inner, span)?;
        let inner_sc = scalar_of(inner)?;
        self.convert_scalar_between(comp, inner_sc, target, span)
    }

    fn complex_result_to_dest(
        &mut self,
        dest: &SsaVar,
        res_addr: Reg,
        inner: &Type,
        span: &Span,
    ) -> Option<()> {
        if let Type::Complex(dq) = &dest.ty {
            let dst_addr = self.aggregate_dest_addr(dest, &dest.ty, span)?;
            if dq.base == *inner {
                let size = dest.ty.size() as i64;
                if dst_addr != res_addr {
                    self.copy_aggregate_between(dst_addr, 0, res_addr, 0, size, span);
                }
            } else {
                let src_size = inner.size() as i64;
                let dst_size = dq.base.size() as i64;
                self.convert_component_mem(res_addr, 0, inner, dst_addr, 0, &dq.base, span)?;
                self.convert_component_mem(
                    res_addr, src_size, inner, dst_addr, dst_size, &dq.base, span,
                )?;
            }
            return Some(());
        }
        if matches!(dest.ty, Type::LongDouble) {
            let src = self.complex_real_to_ld_addr(res_addr, inner, span)?;
            let dst = self.aggregate_dest_addr(dest, &dest.ty, span)?;
            if src != dst {
                self.copy_aggregate_between(dst, 0, src, 0, 16, span);
            }
            return Some(());
        }
        if let Type::Imaginary(q) = &dest.ty {
            let dst_addr = self.aggregate_dest_addr(dest, &dest.ty, span)?;
            self.convert_component_mem(
                res_addr,
                inner.size() as i64,
                inner,
                dst_addr,
                0,
                &q.base,
                span,
            )?;
            return Some(());
        }
        let dst = self.dest_vreg(dest)?;
        self.complex_to_scalar_to_reg(dst, &dest.ty, res_addr, inner, span)
    }

    fn common_complex_inner(
        &self,
        l: &Operand,
        r: &Operand,
        hint_l: Option<&Type>,
        hint_r: Option<&Type>,
    ) -> Option<Type> {
        let lty = operand_type(l)
            .or_else(|| hint_l.cloned())
            .or_else(|| self.operand_type_hint(l))?;
        let rty = operand_type(r)
            .or_else(|| hint_r.cloned())
            .or_else(|| self.operand_type_hint(r))
            .unwrap_or_else(|| lty.clone());
        let lreal = Self::complex_inner_ty(&lty).unwrap_or(lty);
        let rreal = Self::complex_inner_ty(&rty).unwrap_or(rty);
        Some(Self::promote_real_ty(&lreal, &rreal))
    }

    fn promote_real_ty(a: &Type, b: &Type) -> Type {
        fn rank(t: &Type) -> u8 {
            match t {
                Type::LongDouble => 5,
                Type::Double => 4,
                Type::Float => 3,
                Type::Int128 | Type::UInt128 => 2,
                Type::Long | Type::ULong | Type::LongLong | Type::ULongLong => 1,
                _ => 0,
            }
        }
        if rank(a) >= rank(b) {
            a.clone()
        } else {
            b.clone()
        }
    }

    fn lower_complex_bin_inst(
        &mut self,
        dest: &SsaVar,
        op: BinOp,
        l: &Operand,
        r: &Operand,
        hint_l: Option<&Type>,
        hint_r: Option<&Type>,
        span: &Span,
    ) -> Option<()> {
        if matches!(op, BinOp::EqEq | BinOp::Ne) {
            let inner = self.common_complex_inner(l, r, hint_l, hint_r)?;
            let cty = Type::Complex(TyBox::new(QualType::new(inner.clone())));
            let la = self.complex_value_addr(l, &cty, span)?;
            let ra = self.complex_value_addr(r, &cty, span)?;
            let off = inner.size() as i64;
            let eq_re = if matches!(inner, Type::LongDouble) {
                let t = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::X87Cmp {
                        dst: t,
                        op: X87CmpKind::Eq,
                        lhs: Self::ld_mem(la, 0, 16),
                        rhs: Self::ld_mem(ra, 0, 16),
                    },
                    span,
                );
                t
            } else {
                let lv = self.load_scalar_mem(la, 0, &inner, span)?;
                let rv = self.load_scalar_mem(ra, 0, &inner, span)?;
                let v = self.emit_scalar_cmp_value(BinOp::EqEq, lv, rv, &inner, span)?;
                v.reg()?
            };
            let eq_im = if matches!(inner, Type::LongDouble) {
                let t = self.tmp_reg(RegClass::Gp, 4);
                self.emit(
                    MirInstKind::X87Cmp {
                        dst: t,
                        op: X87CmpKind::Eq,
                        lhs: Self::ld_mem(la, off, 16),
                        rhs: Self::ld_mem(ra, off, 16),
                    },
                    span,
                );
                t
            } else {
                let lv = self.load_scalar_mem(la, off, &inner, span)?;
                let rv = self.load_scalar_mem(ra, off, &inner, span)?;
                let v = self.emit_scalar_cmp_value(BinOp::EqEq, lv, rv, &inner, span)?;
                v.reg()?
            };
            let res = self.tmp_reg(RegClass::Gp, 4);
            self.emit(
                MirInstKind::Mov {
                    dst: res,
                    src: Value::Reg(eq_re),
                    width: 4,
                },
                span,
            );
            self.emit(
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: res,
                    src: Value::Reg(eq_im),
                    width: 4,
                },
                span,
            );
            if op == BinOp::Ne {
                self.emit(
                    MirInstKind::Alu {
                        op: AluOp::Xor,
                        dst: res,
                        src: Value::Imm(1),
                        width: 4,
                    },
                    span,
                );
            }
            let dst = self.dest_vreg(dest)?;
            self.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(res),
                    width: 4,
                },
                span,
            );
            return Some(());
        }
        let copy_identity = op == BinOp::Add
            && (matches!(r, Operand::Int(0))
                || (matches!(r, Operand::Float(c, _) if c.is_zero())
                    && matches!(l, Operand::Float(..))));
        if copy_identity {
            if matches!(dest.ty, Type::Complex(_)) {
                let src = self.complex_value_addr(l, &dest.ty, span)?;
                let dst_addr = self.aggregate_dest_addr(dest, &dest.ty, span)?;
                if src != dst_addr {
                    let size = dest.ty.size() as i64;
                    self.copy_aggregate_between(dst_addr, 0, src, 0, size, span);
                }
                return Some(());
            }
            let src_ty = operand_type(l).or_else(|| self.operand_type_hint(l))?;
            if let Type::Complex(q) = &src_ty {
                let inner = q.base.clone();
                let addr = self.complex_value_addr(l, &src_ty, span)?;
                return self.complex_result_to_dest(dest, addr, &inner, span);
            }
            if matches!(dest.ty, Type::LongDouble) {
                let src = self.long_double_value_addr(l, span)?;
                let dst = self.aggregate_dest_addr(dest, &dest.ty, span)?;
                if src != dst {
                    self.copy_aggregate_between(dst, 0, src, 0, 16, span);
                }
                return Some(());
            }
            return None;
        }
        let result_inner = if let Type::Complex(q) = &dest.ty {
            q.base.clone()
        } else {
            self.common_complex_inner(l, r, hint_l, hint_r)?
        };
        let cty = Type::Complex(TyBox::new(QualType::new(result_inner.clone())));
        let la = self.complex_value_addr(l, &cty, span)?;
        let ra = self.complex_value_addr(r, &cty, span)?;
        let slot_size = cty.size().max(1) as i64;
        let align = cty.align().max(1).next_power_of_two() as u64;
        let res_addr = self.new_temp_slot_addr(slot_size, align, span);
        let off = result_inner.size() as i64;
        if matches!(result_inner, Type::LongDouble) {
            let x87_bin = |this: &mut Self,
                           bop: X87BinKind,
                           dst: Reg,
                           dd: i64,
                           lhs: Reg,
                           ld: i64,
                           rhs: Reg,
                           rd: i64|
             -> Option<()> {
                this.emit(
                    MirInstKind::X87Bin {
                        op: bop,
                        dst: Self::ld_mem(dst, dd, 16),
                        lhs: Self::ld_mem(lhs, ld, 16),
                        rhs: Self::ld_mem(rhs, rd, 16),
                    },
                    span,
                );
                Some(())
            };
            let tmp = |this: &mut Self| -> Reg { this.new_temp_slot_addr(16, 16, span) };
            match op {
                BinOp::Add | BinOp::Sub => {
                    let bop = if op == BinOp::Add {
                        X87BinKind::Add
                    } else {
                        X87BinKind::Sub
                    };
                    x87_bin(self, bop, res_addr, 0, la, 0, ra, 0)?;
                    x87_bin(self, bop, res_addr, off, la, off, ra, off)?;
                },
                BinOp::Mul => {
                    let p1 = tmp(self);
                    let p2 = tmp(self);
                    let p3 = tmp(self);
                    let p4 = tmp(self);
                    x87_bin(self, X87BinKind::Mul, p1, 0, la, 0, ra, 0)?;
                    x87_bin(self, X87BinKind::Mul, p2, 0, la, off, ra, off)?;
                    x87_bin(self, X87BinKind::Sub, res_addr, 0, p1, 0, p2, 0)?;
                    x87_bin(self, X87BinKind::Mul, p3, 0, la, 0, ra, off)?;
                    x87_bin(self, X87BinKind::Mul, p4, 0, la, off, ra, 0)?;
                    x87_bin(self, X87BinKind::Add, res_addr, off, p3, 0, p4, 0)?;
                },
                BinOp::Div => {
                    let br2 = tmp(self);
                    let bi2 = tmp(self);
                    let den = tmp(self);
                    x87_bin(self, X87BinKind::Mul, br2, 0, ra, 0, ra, 0)?;
                    x87_bin(self, X87BinKind::Mul, bi2, 0, ra, off, ra, off)?;
                    x87_bin(self, X87BinKind::Add, den, 0, br2, 0, bi2, 0)?;
                    let p1 = tmp(self);
                    let p2 = tmp(self);
                    let nr = tmp(self);
                    x87_bin(self, X87BinKind::Mul, p1, 0, la, 0, ra, 0)?;
                    x87_bin(self, X87BinKind::Mul, p2, 0, la, off, ra, off)?;
                    x87_bin(self, X87BinKind::Add, nr, 0, p1, 0, p2, 0)?;
                    let p3 = tmp(self);
                    let p4 = tmp(self);
                    let ni = tmp(self);
                    x87_bin(self, X87BinKind::Mul, p3, 0, la, off, ra, 0)?;
                    x87_bin(self, X87BinKind::Mul, p4, 0, la, 0, ra, off)?;
                    x87_bin(self, X87BinKind::Sub, ni, 0, p3, 0, p4, 0)?;
                    x87_bin(self, X87BinKind::Div, res_addr, 0, nr, 0, den, 0)?;
                    x87_bin(self, X87BinKind::Div, res_addr, off, ni, 0, den, 0)?;
                },
                _ => return None,
            }
        } else {
            let ar = self.load_scalar_mem(la, 0, &result_inner, span)?;
            let ai = self.load_scalar_mem(la, off, &result_inner, span)?;
            let br = self.load_scalar_mem(ra, 0, &result_inner, span)?;
            let bi = self.load_scalar_mem(ra, off, &result_inner, span)?;
            let (re, im) = match op {
                BinOp::Add | BinOp::Sub => {
                    let re = self.emit_scalar_bin_value(
                        op,
                        ar.clone(),
                        br.clone(),
                        &result_inner,
                        span,
                    )?;
                    let im = self.emit_scalar_bin_value(
                        op,
                        ai.clone(),
                        bi.clone(),
                        &result_inner,
                        span,
                    )?;
                    (re, im)
                },
                BinOp::Mul => {
                    let t1 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ar.clone(),
                        br.clone(),
                        &result_inner,
                        span,
                    )?;
                    let t2 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ai.clone(),
                        bi.clone(),
                        &result_inner,
                        span,
                    )?;
                    let re = self.emit_scalar_bin_value(BinOp::Sub, t1, t2, &result_inner, span)?;
                    let t3 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ar.clone(),
                        bi.clone(),
                        &result_inner,
                        span,
                    )?;
                    let t4 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ai.clone(),
                        br.clone(),
                        &result_inner,
                        span,
                    )?;
                    let im = self.emit_scalar_bin_value(BinOp::Add, t3, t4, &result_inner, span)?;
                    (re, im)
                },
                BinOp::Div => {
                    let br2 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        br.clone(),
                        br.clone(),
                        &result_inner,
                        span,
                    )?;
                    let bi2 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        bi.clone(),
                        bi.clone(),
                        &result_inner,
                        span,
                    )?;
                    let den =
                        self.emit_scalar_bin_value(BinOp::Add, br2, bi2, &result_inner, span)?;
                    let p1 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ar.clone(),
                        br.clone(),
                        &result_inner,
                        span,
                    )?;
                    let p2 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ai.clone(),
                        bi.clone(),
                        &result_inner,
                        span,
                    )?;
                    let nr = self.emit_scalar_bin_value(BinOp::Add, p1, p2, &result_inner, span)?;
                    let p3 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ai.clone(),
                        br.clone(),
                        &result_inner,
                        span,
                    )?;
                    let p4 = self.emit_scalar_bin_value(
                        BinOp::Mul,
                        ar.clone(),
                        bi.clone(),
                        &result_inner,
                        span,
                    )?;
                    let ni = self.emit_scalar_bin_value(BinOp::Sub, p3, p4, &result_inner, span)?;
                    let re = self.emit_scalar_bin_value(
                        BinOp::Div,
                        nr,
                        den.clone(),
                        &result_inner,
                        span,
                    )?;
                    let im =
                        self.emit_scalar_bin_value(BinOp::Div, ni, den, &result_inner, span)?;
                    (re, im)
                },
                _ => return None,
            };
            self.store_scalar_mem(res_addr, 0, re, &result_inner, span)?;
            self.store_scalar_mem(res_addr, off, im, &result_inner, span)?;
        }
        self.complex_result_to_dest(dest, res_addr, &result_inner, span)
    }

    fn lower_complex_un_inst(
        &mut self,
        dest: &SsaVar,
        op: UnOp,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        let src_ty = operand_type(e).or_else(|| self.operand_type_hint(e))?;
        if matches!(op, UnOp::Not) {
            let inner = Self::complex_inner_ty(&src_ty)?;
            let addr = self.complex_value_addr(e, &src_ty, span)?;
            let truth = self.complex_truth_reg(addr, &inner, span)?;
            let dst = self.dest_vreg(dest)?;
            self.emit(
                MirInstKind::CmpSet {
                    dst,
                    lhs: Value::Reg(truth),
                    rhs: Value::Imm(0),
                    width: 8,
                    signed: false,
                    is_float: false,
                    cc: Cc::E,
                },
                span,
            );
            return Some(());
        }
        let target_inner = if let Type::Complex(q) = &dest.ty {
            q.base.clone()
        } else {
            Self::complex_inner_ty(&src_ty)?
        };
        let cty = Type::Complex(TyBox::new(QualType::new(target_inner.clone())));
        let src_addr = self.complex_value_addr(e, &cty, span)?;
        let slot_size = cty.size().max(1) as i64;
        let align = cty.align().max(1).next_power_of_two() as u64;
        let res_addr = self.new_temp_slot_addr(slot_size, align, span);
        let off = target_inner.size() as i64;
        match op {
            UnOp::Plus => {
                self.copy_aggregate_between(res_addr, 0, src_addr, 0, slot_size, span);
            },
            UnOp::Neg => {
                if matches!(target_inner, Type::LongDouble) {
                    for disp in [0, off] {
                        self.emit(
                            MirInstKind::X87Un {
                                op: X87UnKind::Neg,
                                dst: Self::ld_mem(res_addr, disp, 16),
                                src: Self::ld_mem(src_addr, disp, 16),
                            },
                            span,
                        );
                    }
                } else {
                    for disp in [0, off] {
                        let v = self.load_scalar_mem(src_addr, disp, &target_inner, span)?;
                        let nv = self.emit_scalar_neg_value(v, &target_inner, span)?;
                        self.store_scalar_mem(res_addr, disp, nv, &target_inner, span)?;
                    }
                }
            },
            _ => return None,
        }
        self.complex_result_to_dest(dest, res_addr, &target_inner, span)
    }

    fn lower_complex_cast_inst(
        &mut self,
        dest: &SsaVar,
        ty: &Type,
        e: &Operand,
        span: &Span,
    ) -> Option<()> {
        let src_ty = operand_type(e).or_else(|| self.operand_type_hint(e));
        if matches!(ty, Type::Vector(..)) {
            let src_ty = src_ty?;
            let src_addr = if matches!(src_ty, Type::Complex(_)) {
                self.complex_value_addr(e, &src_ty, span)?
            } else if let Type::Imaginary(q) = &src_ty {
                let inner = q.base.clone();
                self.imaginary_value_addr(e, &inner, span)?
            } else {
                return None;
            };
            let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
            let size = ty.size() as i64;
            if src_ty.size() as i64 != size {
                return None;
            }
            self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
            return Some(());
        }
        if matches!(ty, Type::Complex(_) | Type::Imaginary(_)) {
            if let Some(st) = src_ty.as_ref() {
                if matches!(st, Type::Vector(..)) {
                    let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
                    if st.size() as i64 != ty.size() as i64 {
                        return None;
                    }
                    let src_addr = self.aggregate_operand_addr(e, st, span)?;
                    let size = ty.size() as i64;
                    self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
                    return Some(());
                }
            }
        }
        if matches!(ty, Type::Complex(_)) {
            let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
            let src_addr = self.complex_value_addr(e, ty, span)?;
            if src_addr != dst_addr {
                let size = ty.size().max(1) as i64;
                self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
            }
            return Some(());
        }
        if let Type::Imaginary(q) = ty {
            let inner = q.base.clone();
            let src_addr = self.imaginary_value_addr(e, &inner, span)?;
            let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
            if src_addr != dst_addr {
                let size = ty.size().max(1) as i64;
                self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
            }
            return Some(());
        }
        let src_ty = operand_type(e).or_else(|| self.operand_type_hint(e))?;
        if let Type::Complex(q) = &src_ty {
            let inner = q.base.clone();
            let addr = self.complex_value_addr(e, &src_ty, span)?;
            if matches!(ty, Type::LongDouble) {
                let src = self.complex_real_to_ld_addr(addr, &inner, span)?;
                let dst = self.aggregate_dest_addr(dest, ty, span)?;
                if src != dst {
                    self.copy_aggregate_between(dst, 0, src, 0, 16, span);
                }
                return Some(());
            }
            let dst = self.dest_vreg(dest)?;
            return self.complex_to_scalar_to_reg(dst, ty, addr, &inner, span);
        }
        if let Type::Imaginary(q) = &src_ty {
            let inner = q.base.clone();
            let addr = self.imaginary_value_addr(e, &inner, span)?;
            if matches!(ty, Type::LongDouble) {
                let src = if matches!(inner, Type::LongDouble) {
                    addr
                } else {
                    let v = self.load_scalar_mem(addr, 0, &inner, span)?;
                    let sc = scalar_of(&inner)?;
                    self.scalar_value_ld_addr(v, sc, span)?
                };
                let dst = self.aggregate_dest_addr(dest, ty, span)?;
                if src != dst {
                    self.copy_aggregate_between(dst, 0, src, 0, 16, span);
                }
                return Some(());
            }
            let dst = self.dest_vreg(dest)?;
            let target_sc = scalar_of(ty)?;
            let v = self.imaginary_to_scalar_value(addr, &inner, target_sc, span)?;
            match v {
                Value::Reg(r) => self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(r),
                        width: target_sc.width.max(1),
                    },
                    span,
                ),
                Value::Imm(x) => self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Imm(x),
                        width: target_sc.width.max(4),
                    },
                    span,
                ),
            }
            return Some(());
        }
        None
    }

    fn complex_member_layout(obj_ty: &Type, is_arrow: bool, field: &str) -> Option<(Type, i64)> {
        let base_ty = if is_arrow {
            match obj_ty {
                Type::Ptr(q) => &q.base,
                _ => obj_ty,
            }
        } else {
            obj_ty
        };
        match base_ty {
            Type::Complex(q) => {
                let inner = q.base.clone();
                let disp = if field == "__imag__" { inner.size() as i64 } else { 0 };
                Some((inner, disp))
            },
            Type::Imaginary(q) => Some((q.base.clone(), 0)),
            _ => None,
        }
    }

    fn value_addr_for_type(&mut self, op: &Operand, ty: &Type, span: &Span) -> Option<Reg> {
        if matches!(ty, Type::LongDouble) {
            self.long_double_value_addr(op, span)
        } else if matches!(ty, Type::Float128) {
            self.float128_value_addr(op, span)
        } else if matches!(ty, Type::Complex(_)) {
            self.complex_value_addr(op, ty, span)
        } else if let Type::Imaginary(q) = ty {
            self.imaginary_value_addr(op, &q.base, span)
        } else {
            self.aggregate_operand_addr(op, ty, span)
        }
    }

    fn imaginary_value_addr(&mut self, op: &Operand, inner: &Type, span: &Span) -> Option<Reg> {
        let src_ty = operand_type(op).or_else(|| self.operand_type_hint(op));
        if let Some(st) = src_ty.as_ref() {
            if matches!(st, Type::Imaginary(_)) {
                return self.memory_object_addr(op, st, span);
            }
            if let Type::Complex(q) = st {
                let addr = self.memory_object_addr(op, st, span)?;
                if q.base == *inner {
                    let imag = self.complex_comp_addr(addr, inner.size() as i64, span);
                    return Some(imag);
                }
                let tmp = self.new_temp_slot_addr(
                    inner.size().max(1) as i64,
                    inner.align().max(1).next_power_of_two() as u64,
                    span,
                );
                let off = q.base.size() as i64;
                self.convert_component_mem(addr, off, &q.base, tmp, 0, inner, span)?;
                return Some(tmp);
            }
        }
        if matches!(inner, Type::LongDouble) {
            return self.long_double_value_addr(op, span);
        }
        let tmp = self.new_temp_slot_addr(
            inner.size().max(1) as i64,
            inner.align().max(1).next_power_of_two() as u64,
            span,
        );
        let src_ty = src_ty.unwrap_or(Type::Int);
        let src_sc = scalar_of(&src_ty)?;
        let v = self.lower_value_for_type(op, &src_ty, span)?;
        let v = self.convert_scalar_typed_value(v, &src_ty, inner, span)?;
        let _ = src_sc;
        self.store_scalar_mem(tmp, 0, v, inner, span)?;
        Some(tmp)
    }

    fn imaginary_to_scalar_value(
        &mut self,
        addr: Reg,
        inner: &Type,
        target: Scalar,
        span: &Span,
    ) -> Option<Value> {
        if target.is_bool {
            return if matches!(inner, Type::LongDouble) {
                let t = self.component_truth_at(addr, 0, inner, span)?;
                Some(Value::Reg(t))
            } else {
                let t = self.scalar_component_truth_at(addr, 0, inner, span)?;
                Some(Value::Reg(t))
            };
        }
        if matches!(inner, Type::LongDouble) {
            return self.ld_addr_to_scalar_value(addr, target, span);
        }
        let comp = self.load_scalar_mem(addr, 0, inner, span)?;
        let inner_sc = scalar_of(inner)?;
        self.convert_scalar_between(comp, inner_sc, target, span)
    }

    fn asm_imm_text(op: &Operand) -> Option<String> {
        match op {
            Operand::Int(v) | Operand::IntTy(v, _) => Some(format!("${}", v)),
            Operand::SymAddr(n, _) | Operand::FnAddr(n, _) => Some(n.clone()),
            _ => None,
        }
    }

    fn asm_store_value_slot(&mut self, v: Value, width: u8, span: &Span) -> u32 {
        let slot = self.mir.new_stack_slot(16, 8, None);
        let addr = self.frame_addr(slot, span);
        self.emit(
            MirInstKind::Store {
                base: addr,
                index: None,
                disp: 0,
                src: v,
                width,
                volatile: false,
            },
            span,
        );
        slot
    }

    fn asm_assign_var(&mut self, var: &SsaVar, val: Value, sc: Scalar, span: &Span) -> Option<()> {
        if self.is_local_name(&var.base) {
            if let Some(vsc) = scalar_of(&var.ty) {
                if let Some(d) = self.vreg_for_var(var) {
                    let val = if vsc == sc {
                        val.clone()
                    } else {
                        match self.convert_value(val.clone(), sc, vsc, span) {
                            Some(v) => v,
                            None => val.clone(),
                        }
                    };
                    let width = if vsc.is_float { vsc.width } else { vsc.width.max(1) };
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: val.clone(),
                            width,
                        },
                        span,
                    );
                }
            }
        }
        if let Some(vsc) = scalar_of(&var.ty) {
            if let Some(addr) = self.object_addr_for_base(&var.base, &var.ty, span) {
                let val = match val {
                    Value::Reg(_) => val,
                    Value::Imm(x) => {
                        if vsc.is_float {
                            Value::Reg(self.materialize_imm(x, vsc, span))
                        } else {
                            Value::Imm(x)
                        }
                    },
                };
                self.emit(
                    MirInstKind::Store {
                        base: addr,
                        index: None,
                        disp: 0,
                        src: val,
                        width: vsc.width.max(1),
                        volatile: false,
                    },
                    span,
                );
            }
        }
        Some(())
    }

    fn static_addr_expr(&self, e: &Expr) -> Option<(String, i64)> {
        match e {
            Expr::Ident { name, .. } => {
                let n = name.name.as_str();
                if !self.is_local_name(n)
                    && (self.global_names.contains(n) || self.func_names.contains(n))
                {
                    Some((n.to_string(), 0))
                } else {
                    None
                }
            },
            Expr::AddrOf { e, .. } => self.static_addr_expr(e),
            Expr::Deref { e, .. } => self.static_ptr_value(e),
            Expr::Cast { e, .. } => self.static_ptr_value(e),
            Expr::Member {
                expr,
                field,
                is_arrow: false,
                ..
            } => {
                let (sym, off) = self.static_addr_expr(expr)?;
                let base_ty = expr.ty();
                let (_fty, foff, _bits) = field_layout(&base_ty, &field.name, self.struct_defs)?;
                Some((sym, off + foff))
            },
            _ => None,
        }
    }

    fn static_ptr_value(&self, e: &Expr) -> Option<(String, i64)> {
        match e {
            Expr::AddrOf { e, .. } => self.static_addr_expr(e),
            Expr::Cast { e, .. } => self.static_ptr_value(e),
            Expr::Deref { e, .. } => self.static_ptr_value(e),
            _ => None,
        }
    }

    fn find_ssa_inst(&self, v: &SsaVar) -> Option<&Inst> {
        for bb in self.ssa.blocks.values() {
            for inst in &bb.insts {
                if let Some(d) = &inst.dest {
                    if d.base == v.base && d.version == v.version {
                        return Some(inst);
                    }
                }
            }
        }
        None
    }

    fn static_addr_operand(&self, op: &Operand) -> Option<(String, i64)> {
        match op {
            Operand::SymAddr(n, _) => {
                if !self.is_local_name(n)
                    && (self.global_names.contains(n) || self.func_names.contains(n))
                {
                    Some((n.clone(), 0))
                } else {
                    None
                }
            },
            Operand::Var(v) => {
                let inst = self.find_ssa_inst(v)?;
                match &inst.kind {
                    InstKind::AddrOf { base } => {
                        if !self.is_local_name(base)
                            && (self.global_names.contains(base) || self.func_names.contains(base))
                        {
                            Some((base.clone(), 0))
                        } else {
                            None
                        }
                    },
                    InstKind::MemberAddr {
                        obj, obj_ty, field, ..
                    } => {
                        let (sym, off) = self.static_addr_operand(obj)?;
                        let (_fty, foff, _bits) = field_layout(obj_ty, field, self.struct_defs)?;
                        Some((sym, off + foff))
                    },
                    InstKind::Cast { e, .. } => self.static_addr_operand(e),
                    _ => None,
                }
            },
            _ => None,
        }
    }

    fn lower_inline_asm_inst(&mut self, inst: &Inst, span: &Span) -> Option<()> {
        let InstKind::InlineAsm {
            asm_str,
            outputs: ast_outputs,
            output_names,
            output_constraints,
            output_vars,
            inputs: ssa_inputs,
            input_names,
            input_constraints,
            clobbers,
            goto_labels,
            volatile,
            ty: asm_ty,
        } = &inst.kind
        else {
            return None;
        };
        let asm_str = asm_str.clone();
        let ast_outputs = ast_outputs.clone();
        let output_names = output_names.clone();
        let output_constraints = output_constraints.clone();
        let output_vars = output_vars.clone();
        let ssa_inputs = ssa_inputs.clone();
        let input_names = input_names.clone();
        let input_constraints = input_constraints.clone();
        let clobbers = clobbers.clone();
        let goto_labels: Vec<(String, String)> = goto_labels
            .iter()
            .map(|n| (n.clone(), format!(".Ll_{}_.{}", self.ssa.name, n)))
            .collect();
        let volatile = *volatile;
        let asm_ty = asm_ty.clone();
        let q_count = output_constraints
            .iter()
            .chain(input_constraints.iter())
            .filter(|c| {
                let digits = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'];
                let core = c
                    .trim_start_matches(['=', '+', '&', '%'])
                    .trim_start_matches(digits);
                !core.contains('{') && core.chars().any(|ch| ch == 'q' || ch == 'Q')
            })
            .count();
        if q_count > 6 {
            return None;
        }
        for c in output_constraints.iter().chain(input_constraints.iter()) {
            let raw = c.trim_start_matches(['=', '+', '&']);
            if crate::codegen::x86_64::Codegen::asm_constraint_wants_mmx(raw) {
                return None;
            }
            if let Some(eri) = crate::codegen::x86_64::Codegen::asm_parse_explicit_reg(c) {
                if matches!(eri.kind, crate::codegen::x86_64::asm::ExplicitRegKind::Seg) {
                    return None;
                }
            }
        }
        // Fail closed on two outputs bound to the same destination storage,
        // matching the legacy x86_64 asm planner's E0321 gate.  MIR lowering
        // otherwise silently lets the second output win.
        fn asm_target_key(e: &Expr) -> Option<String> {
            match e {
                Expr::Ident { name, .. } => Some(name.name.to_string()),
                Expr::Member { expr, field, .. } => {
                    Some(format!("{}.{}", asm_target_key(expr)?, field.name))
                },
                Expr::Index { arr, idx, .. } => {
                    if let Expr::Int { v, .. } = idx.as_ref() {
                        Some(format!("{}[{}]", asm_target_key(arr)?, v))
                    } else {
                        None
                    }
                },
                Expr::Deref { e, .. } => Some(format!("*{}", asm_target_key(e)?)),
                Expr::Cast { e, .. } => asm_target_key(e),
                _ => None,
            }
        }
        let mut seen_outputs: Vec<(usize, String, String)> = Vec::new();
        for (i, out) in ast_outputs.iter().enumerate() {
            let raw = output_constraints
                .get(i)
                .map(String::as_str)
                .unwrap_or("=r");
            if crate::codegen::x86_64::Codegen::parse_asm_constraint_flags(raw)
                .3
                .is_some()
            {
                continue;
            }
            let Some(key) = asm_target_key(out) else {
                continue;
            };
            let text = format!("{}", crate::const_eval::ExprDebug(out));
            if let Some((j, _, prev_text)) =
                seen_outputs.iter().find(|(_, k, _)| *k == key).cloned()
            {
                use crate::diagnostics::{Diagnostic, Severity, Span};
                self.mir.diagnostics.push(Diagnostic {
                    sev: Severity::Error,
                    code: "E0321",
                    msg: format!(
                        "inline asm output operands {} and {} are both bound to storage '{}' \
                         (operands: {} and {}) — two outputs must not share one destination; \
                         use a matching constraint if they are meant to be the same operand \
                         (in function {})",
                        j, i, key, prev_text, text, self.ssa.name
                    ),
                    span: {
                        let file = span.file().to_string();
                        Span::point(&file, span.line.max(1), 1)
                    },
                    hint: Some(
                        "两个输出要写同一个操作数请用匹配约束（如 \"=r\"(x) 与 \"1\"），要写不同的对象请换变量；若你确信这段 asm 是合法的，那就是 dcc 把操作数绑错了 —— 请附上本条报错与最小复现件"
                            .to_string(),
                    ),
                    source_line: None,
                });
            } else {
                seen_outputs.push((i, key, text));
            }
        }
        enum Post {
            VarSlot {
                var: SsaVar,
                slot: u32,
                is_xmm: bool,
                is_cc: bool,
                sc: Scalar,
            },
            PtrSlot {
                ptr: Reg,
                slot: u32,
                is_xmm: bool,
                sc: Scalar,
            },
            VarMem {
                var: SsaVar,
                ptr: Reg,
                sc: Scalar,
            },
        }
        let ptr_sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: false,
        };
        let n_real_inputs = input_constraints.len();
        if ssa_inputs.len() < n_real_inputs {
            return None;
        }
        let mut extra_idx = n_real_inputs;
        let mut mir_outputs: Vec<InlineAsmOperand> = Vec::with_capacity(ast_outputs.len());
        let mut posts: Vec<Post> = Vec::new();
        for (i, out) in ast_outputs.iter().enumerate() {
            let constraint = output_constraints
                .get(i)
                .cloned()
                .unwrap_or_else(|| "=r".to_string());
            let raw = constraint.as_str();
            let (_, is_inout, _, _) =
                crate::codegen::x86_64::Codegen::parse_asm_constraint_flags(raw);
            let is_cc = raw.contains("@cc");
            let explicit_gp = crate::codegen::x86_64::Codegen::asm_parse_explicit_reg(raw)
                .is_some_and(|eri| {
                    matches!(eri.kind, crate::codegen::x86_64::asm::ExplicitRegKind::Gp)
                });
            let is_x87 = !is_cc
                && !explicit_gp
                && crate::codegen::x86_64::Codegen::asm_constraint_wants_x87(raw).is_some();
            let is_mem = !is_cc
                && !explicit_gp
                && !is_x87
                && crate::codegen::x86_64::Codegen::asm_constraint_prefers_memory(raw, is_inout);
            let is_xmm = !is_cc
                && !explicit_gp
                && !is_x87
                && !is_mem
                && crate::codegen::x86_64::Codegen::asm_constraint_wants_xmm(raw).is_some();
            let kind = if is_cc {
                InlineAsmKind::Cc
            } else if is_x87 {
                InlineAsmKind::X87
            } else if is_mem {
                InlineAsmKind::Mem
            } else if is_xmm {
                InlineAsmKind::Xmm
            } else {
                InlineAsmKind::Gp
            };
            let out_is_ident = matches!(out, Expr::Ident { .. });
            let has_plus = is_inout || constraint.contains('+');
            if kind == InlineAsmKind::X87 {
                let out_ty = out.ty();
                let x87_width = match out_ty {
                    Type::LongDouble => 10u8,
                    Type::Double => 8,
                    Type::Float => 4,
                    _ => return None,
                };
                if matches!(out_ty, Type::LongDouble) {
                    let (dest_ptr, init_ptr) = if out_is_ident {
                        let (base_name, var_ty) = match out {
                            Expr::Ident { name, ty, .. } => (name.name.as_str(), ty.clone()),
                            _ => return None,
                        };
                        let dest = self.object_addr_for_base(base_name, &var_ty, span)?;
                        let mut init = None;
                        if has_plus {
                            let extra = ssa_inputs.get(extra_idx)?.clone();
                            extra_idx += 1;
                            let pv = self.lower_operand_value(&extra, None, span)?;
                            let pv = match pv {
                                Value::Reg(r) => r,
                                Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                            };
                            init = Some(pv);
                        }
                        (dest, init)
                    } else {
                        let extra = ssa_inputs.get(extra_idx)?.clone();
                        extra_idx += 1;
                        let pv = self.lower_operand_value(&extra, Some(ptr_sc), span)?;
                        let pv = self.coerce_value(pv, &extra, ptr_sc, span);
                        let pr = match pv {
                            Value::Reg(r) => r,
                            Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                        };
                        (pr, if has_plus { Some(pr) } else { None })
                    };
                    let slot = self.asm_store_value_slot(Value::Reg(dest_ptr), 8, span);
                    let init_slot =
                        init_ptr.map(|r| self.asm_store_value_slot(Value::Reg(r), 8, span));
                    mir_outputs.push(InlineAsmOperand {
                        constraint,
                        name: output_names.get(i).cloned().flatten(),
                        kind,
                        slot,
                        init_slot,
                        init_addr_slot: None,
                        imm: None,
                        mem_addr: None,
                        width: x87_width,
                        is_float: false,
                        signed: false,
                        is_output: true,
                    });
                    continue;
                }
                let out_sc = scalar_of(&out_ty)?;
                let mut init_slot = None;
                let mut ptr_reg: Option<Reg> = None;
                if has_plus {
                    if !out_is_ident {
                        return None;
                    }
                    let extra = ssa_inputs.get(extra_idx)?.clone();
                    extra_idx += 1;
                    let v = self.lower_operand_value(&extra, Some(out_sc), span)?;
                    let v = self.coerce_value(v, &extra, out_sc, span);
                    let v = match v {
                        Value::Reg(r) => Value::Reg(r),
                        Value::Imm(x) => Value::Reg(self.materialize_imm(x, out_sc, span)),
                    };
                    init_slot = Some(self.asm_store_value_slot(v, out_sc.width.max(1), span));
                } else if !out_is_ident {
                    let extra = ssa_inputs.get(extra_idx)?.clone();
                    extra_idx += 1;
                    let pv = self.lower_operand_value(&extra, Some(ptr_sc), span)?;
                    let pv = self.coerce_value(pv, &extra, ptr_sc, span);
                    let pr = match pv {
                        Value::Reg(r) => r,
                        Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                    };
                    ptr_reg = Some(pr);
                }
                if ptr_reg.is_none() && output_vars.get(i).and_then(|v| v.as_ref()).is_none() {
                    if let Expr::Ident { name, ty, .. } = out {
                        ptr_reg = Some(self.object_addr_for_base(&name.name, ty, span)?);
                    }
                }
                let result_slot = self.mir.new_stack_slot(16, 8, None);
                mir_outputs.push(InlineAsmOperand {
                    constraint,
                    name: output_names.get(i).cloned().flatten(),
                    kind,
                    slot: result_slot,
                    init_slot,
                    init_addr_slot: None,
                    imm: None,
                    mem_addr: None,
                    width: x87_width,
                    is_float: true,
                    signed: false,
                    is_output: true,
                });
                if let Some(var) = output_vars.get(i).cloned().flatten() {
                    posts.push(Post::VarSlot {
                        var,
                        slot: result_slot,
                        is_xmm: true,
                        is_cc: false,
                        sc: out_sc,
                    });
                } else if let Some(ptr) = ptr_reg {
                    posts.push(Post::PtrSlot {
                        ptr,
                        slot: result_slot,
                        is_xmm: true,
                        sc: out_sc,
                    });
                }
                continue;
            }
            let out_ty = out.ty();
            if matches!(out_ty, Type::LongDouble) && !is_mem {
                return None;
            }
            let out_sc = match scalar_of(&out_ty).or_else(|| match &out_ty {
                Type::Array(elem, _) => scalar_of(&elem.base),
                _ => None,
            }) {
                Some(sc) => sc,
                None if is_mem => Scalar {
                    is_bool: false,
                    is_float: false,
                    width: out_ty.size().clamp(1, 8) as u8,
                    signed: false,
                },
                None => return None,
            };
            if !is_cc && is_xmm && (!out_sc.is_float || !matches!(out_sc.width, 4 | 8)) {
                return None;
            }
            if !is_cc && !is_xmm && !is_mem && out_sc.is_float {
                return None;
            }
            let out_addr_form = !out_is_ident
                || (has_plus
                    && crate::codegen::x86_64::Codegen::asm_constraint_prefers_memory(raw, true));
            let mut init_slot = None;
            let mut init_addr_slot = None;
            let mut ptr_reg: Option<Reg> = None;
            if has_plus || !out_is_ident {
                let extra = ssa_inputs.get(extra_idx)?.clone();
                extra_idx += 1;
                if out_addr_form {
                    let pv = self.lower_operand_value(&extra, Some(ptr_sc), span)?;
                    let pv = self.coerce_value(pv, &extra, ptr_sc, span);
                    let pr = match pv {
                        Value::Reg(r) => r,
                        Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                    };
                    let slot = self.asm_store_value_slot(Value::Reg(pr), 8, span);
                    if has_plus {
                        init_addr_slot = Some(slot);
                    }
                    if is_mem || has_plus || !out_is_ident {
                        ptr_reg = Some(pr);
                    }
                    if is_mem {
                        mir_outputs.push(InlineAsmOperand {
                            constraint,
                            name: output_names.get(i).cloned().flatten(),
                            kind,
                            slot,
                            init_slot: None,
                            init_addr_slot: None,
                            imm: None,
                            mem_addr: if is_mem { self.static_addr_expr(out) } else { None },
                            width: out_sc.width.max(1),
                            is_float: out_sc.is_float,
                            signed: out_sc.signed,
                            is_output: true,
                        });
                        if let Some(var) = output_vars.get(i).cloned().flatten() {
                            posts.push(Post::VarMem {
                                var,
                                ptr: pr,
                                sc: out_sc,
                            });
                        }
                        continue;
                    }
                } else {
                    let v = self.lower_operand_value(&extra, Some(out_sc), span)?;
                    let v = self.coerce_value(v, &extra, out_sc, span);
                    let v = match v {
                        Value::Reg(r) => Value::Reg(r),
                        Value::Imm(x) => Value::Reg(self.materialize_imm(x, out_sc, span)),
                    };
                    init_slot = Some(self.asm_store_value_slot(v, out_sc.width.max(1), span));
                }
            } else if is_mem && out_is_ident {
                let (base_name, var_ty) = match out {
                    Expr::Ident { name, ty, .. } => (name.name.as_str(), ty.clone()),
                    _ => return None,
                };
                let pr = self.object_addr_for_base(base_name, &var_ty, span)?;
                let slot = self.asm_store_value_slot(Value::Reg(pr), 8, span);
                mir_outputs.push(InlineAsmOperand {
                    constraint,
                    name: output_names.get(i).cloned().flatten(),
                    kind,
                    slot,
                    init_slot: None,
                    init_addr_slot: None,
                    imm: None,
                    mem_addr: if is_mem { self.static_addr_expr(out) } else { None },
                    width: out_sc.width.max(1),
                    is_float: out_sc.is_float,
                    signed: out_sc.signed,
                    is_output: true,
                });
                continue;
            }
            if ptr_reg.is_none() && output_vars.get(i).and_then(|v| v.as_ref()).is_none() {
                if let Expr::Ident { name, ty, .. } = out {
                    ptr_reg = Some(self.object_addr_for_base(&name.name, ty, span)?);
                }
            }
            let result_slot = self.mir.new_stack_slot(16, 8, None);
            let width = if is_cc { 8 } else { out_sc.width.max(1) };
            mir_outputs.push(InlineAsmOperand {
                constraint,
                name: output_names.get(i).cloned().flatten(),
                kind,
                slot: result_slot,
                init_slot,
                init_addr_slot,
                imm: None,
                width,
                is_float: out_sc.is_float,
                signed: out_sc.signed,
                is_output: true,
                mem_addr: None,
            });
            if let Some(var) = output_vars.get(i).cloned().flatten() {
                posts.push(Post::VarSlot {
                    var,
                    slot: result_slot,
                    is_xmm,
                    is_cc,
                    sc: out_sc,
                });
            } else if let Some(ptr) = ptr_reg {
                posts.push(Post::PtrSlot {
                    ptr,
                    slot: result_slot,
                    is_xmm,
                    sc: out_sc,
                });
            }
        }
        let mut mir_inputs: Vec<InlineAsmOperand> = Vec::with_capacity(n_real_inputs);
        for i in 0..n_real_inputs {
            let op = &ssa_inputs[i];
            let constraint = input_constraints
                .get(i)
                .cloned()
                .unwrap_or_else(|| "r".to_string());
            let raw = constraint.as_str();
            let (_, _, _, match_digit) =
                crate::codegen::x86_64::Codegen::parse_asm_constraint_flags(raw);
            if let Some(md) = match_digit {
                if let Some(out_op) = mir_outputs.get(md as usize) {
                    // Matching input shares the output register/memory; still
                    // stage its value so the emitter can reload it.
                    let kind = out_op.kind;
                    if kind == InlineAsmKind::X87 {
                        let ty = operand_type(op)
                            .or_else(|| self.operand_type_hint(op))
                            .unwrap_or(Type::LongDouble);
                        if matches!(ty, Type::LongDouble) {
                            let pv = self.lower_operand_value(op, None, span)?;
                            let pv = match pv {
                                Value::Reg(r) => r,
                                Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                            };
                            let slot = self.asm_store_value_slot(Value::Reg(pv), 8, span);
                            mir_inputs.push(InlineAsmOperand {
                                constraint,
                                name: input_names.get(i).cloned().flatten(),
                                kind,
                                slot,
                                init_slot: None,
                                init_addr_slot: None,
                                imm: None,
                                mem_addr: None,
                                width: 10,
                                is_float: false,
                                signed: false,
                                is_output: false,
                            });
                        } else {
                            let sc = scalar_of(&ty)?;
                            let w = match ty {
                                Type::Double => 8u8,
                                Type::Float => 4,
                                _ => out_op.width,
                            };
                            let v = self.lower_operand_value(op, Some(sc), span)?;
                            let v = self.coerce_value(v, op, sc, span);
                            let v = match v {
                                Value::Reg(r) => Value::Reg(r),
                                Value::Imm(x) => Value::Reg(self.materialize_imm(x, sc, span)),
                            };
                            let slot = self.asm_store_value_slot(v, sc.width.max(1), span);
                            mir_inputs.push(InlineAsmOperand {
                                constraint,
                                name: input_names.get(i).cloned().flatten(),
                                kind,
                                slot,
                                init_slot: None,
                                init_addr_slot: None,
                                imm: None,
                                mem_addr: None,
                                width: w,
                                is_float: true,
                                signed: false,
                                is_output: false,
                            });
                        }
                        continue;
                    }
                    let ty = operand_type(op)
                        .or_else(|| self.operand_type_hint(op))
                        .unwrap_or(Type::Int);
                    let sc = scalar_of(&ty).unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 4,
                        signed: true,
                    });
                    if kind == InlineAsmKind::Xmm && (!sc.is_float || !matches!(sc.width, 4 | 8)) {
                        return None;
                    }
                    if kind == InlineAsmKind::Mem {
                        let pv = self.lower_operand_value(op, Some(ptr_sc), span)?;
                        let pv = self.coerce_value(pv, op, ptr_sc, span);
                        let pv = match pv {
                            Value::Reg(r) => Value::Reg(r),
                            Value::Imm(x) => Value::Reg(self.materialize_imm(x, ptr_sc, span)),
                        };
                        let slot = self.asm_store_value_slot(pv, 8, span);
                        mir_inputs.push(InlineAsmOperand {
                            constraint,
                            name: input_names.get(i).cloned().flatten(),
                            kind,
                            slot,
                            init_slot: None,
                            init_addr_slot: None,
                            imm: None,
                            mem_addr: self.static_addr_operand(op),
                            width: 8,
                            is_float: false,
                            signed: false,
                            is_output: false,
                        });
                        continue;
                    }
                    let v = self.lower_operand_value(op, Some(sc), span)?;
                    let v = self.coerce_value(v, op, sc, span);
                    let v = match v {
                        Value::Reg(r) => Value::Reg(r),
                        Value::Imm(x) => Value::Reg(self.materialize_imm(x, sc, span)),
                    };
                    let slot = self.asm_store_value_slot(v, sc.width.max(1), span);
                    mir_inputs.push(InlineAsmOperand {
                        constraint,
                        name: input_names.get(i).cloned().flatten(),
                        kind,
                        slot,
                        init_slot: None,
                        init_addr_slot: None,
                        imm: None,
                        mem_addr: None,
                        width: sc.width.max(1),
                        is_float: sc.is_float,
                        signed: sc.signed,
                        is_output: false,
                    });
                    continue;
                }
            }
            let is_imm = crate::codegen::x86_64::Codegen::asm_constraint_is_immediate(raw);
            if is_imm {
                if let Some(imm) = Self::asm_imm_text(op) {
                    if crate::codegen::shared::asm_constraints::immediate_text_fits(raw, &imm) {
                        mir_inputs.push(InlineAsmOperand {
                            constraint,
                            name: input_names.get(i).cloned().flatten(),
                            kind: InlineAsmKind::Imm,
                            slot: 0,
                            init_slot: None,
                            init_addr_slot: None,
                            imm: Some(imm),
                            mem_addr: None,
                            width: 8,
                            is_float: false,
                            signed: false,
                            is_output: false,
                        });
                        continue;
                    }
                    if crate::codegen::x86_64::Codegen::asm_constraint_is_immediate_only(raw) {
                        return None;
                    }
                } else if crate::codegen::x86_64::Codegen::asm_constraint_is_immediate_only(raw) {
                    return None;
                }
            }
            let explicit_gp = crate::codegen::x86_64::Codegen::asm_parse_explicit_reg(raw)
                .is_some_and(|eri| {
                    matches!(eri.kind, crate::codegen::x86_64::asm::ExplicitRegKind::Gp)
                });
            let is_x87 = !explicit_gp
                && crate::codegen::x86_64::Codegen::asm_constraint_wants_x87(raw).is_some();
            if is_x87 {
                let ty = operand_type(op)
                    .or_else(|| self.operand_type_hint(op))
                    .unwrap_or(Type::LongDouble);
                if matches!(ty, Type::LongDouble) {
                    let pv = self.lower_operand_value(op, None, span)?;
                    let pv = match pv {
                        Value::Reg(r) => r,
                        Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                    };
                    let slot = self.asm_store_value_slot(Value::Reg(pv), 8, span);
                    mir_inputs.push(InlineAsmOperand {
                        constraint,
                        name: input_names.get(i).cloned().flatten(),
                        kind: InlineAsmKind::X87,
                        slot,
                        init_slot: None,
                        init_addr_slot: None,
                        imm: None,
                        mem_addr: None,
                        width: 10,
                        is_float: false,
                        signed: false,
                        is_output: false,
                    });
                } else {
                    let sc = scalar_of(&ty)?;
                    let w = match ty {
                        Type::Double => 8u8,
                        Type::Float => 4,
                        _ => return None,
                    };
                    let v = self.lower_operand_value(op, Some(sc), span)?;
                    let v = self.coerce_value(v, op, sc, span);
                    let v = match v {
                        Value::Reg(r) => Value::Reg(r),
                        Value::Imm(x) => Value::Reg(self.materialize_imm(x, sc, span)),
                    };
                    let slot = self.asm_store_value_slot(v, sc.width.max(1), span);
                    mir_inputs.push(InlineAsmOperand {
                        constraint,
                        name: input_names.get(i).cloned().flatten(),
                        kind: InlineAsmKind::X87,
                        slot,
                        init_slot: None,
                        init_addr_slot: None,
                        imm: None,
                        mem_addr: None,
                        width: w,
                        is_float: true,
                        signed: false,
                        is_output: false,
                    });
                }
                continue;
            }
            let is_mem = !explicit_gp
                && crate::codegen::x86_64::Codegen::asm_constraint_prefers_memory(raw, false);
            if is_mem {
                let pv = self.lower_operand_value(op, Some(ptr_sc), span)?;
                let pv = self.coerce_value(pv, op, ptr_sc, span);
                let pv = match pv {
                    Value::Reg(r) => Value::Reg(r),
                    Value::Imm(x) => Value::Reg(self.materialize_imm(x, ptr_sc, span)),
                };
                let slot = self.asm_store_value_slot(pv, 8, span);
                mir_inputs.push(InlineAsmOperand {
                    constraint,
                    name: input_names.get(i).cloned().flatten(),
                    kind: InlineAsmKind::Mem,
                    slot,
                    init_slot: None,
                    init_addr_slot: None,
                    imm: None,
                    mem_addr: self.static_addr_operand(op),
                    width: 8,
                    is_float: false,
                    signed: false,
                    is_output: false,
                });
                continue;
            }
            let is_xmm = !explicit_gp
                && crate::codegen::x86_64::Codegen::asm_constraint_wants_xmm(raw).is_some();
            let ty = operand_type(op)
                .or_else(|| self.operand_type_hint(op))
                .unwrap_or(Type::Int);
            if matches!(ty, Type::LongDouble) {
                return None;
            }
            let sc = scalar_of(&ty).unwrap_or(Scalar {
                is_bool: false,
                is_float: false,
                width: 4,
                signed: true,
            });
            if is_xmm && (!sc.is_float || !matches!(sc.width, 4 | 8)) {
                return None;
            }
            if !is_xmm && sc.is_float {
                return None;
            }
            let v = self.lower_operand_value(op, Some(sc), span)?;
            let v = self.coerce_value(v, op, sc, span);
            let v = match v {
                Value::Reg(r) => Value::Reg(r),
                Value::Imm(x) => Value::Reg(self.materialize_imm(x, sc, span)),
            };
            let slot = self.asm_store_value_slot(v, sc.width.max(1), span);
            mir_inputs.push(InlineAsmOperand {
                constraint,
                name: input_names.get(i).cloned().flatten(),
                kind: if is_xmm { InlineAsmKind::Xmm } else { InlineAsmKind::Gp },
                slot,
                init_slot: None,
                init_addr_slot: None,
                imm: None,
                mem_addr: None,
                width: sc.width.max(1),
                is_float: sc.is_float,
                signed: sc.signed,
                is_output: false,
            });
        }
        if extra_idx != ssa_inputs.len() {
            return None;
        }
        self.emit(
            MirInstKind::InlineAsm(Box::new(MirInlineAsm {
                asm_str,
                outputs: mir_outputs,
                inputs: mir_inputs,
                clobbers,
                goto_labels,
                volatile,
                frame_base: self.frame_base,
                src_line: span.line,
            })),
            span,
        );
        for post in posts {
            match post {
                Post::VarSlot {
                    var,
                    slot,
                    is_xmm,
                    is_cc,
                    sc,
                } => {
                    let slot_addr = self.frame_addr(slot, span);
                    let vsc = scalar_of(&var.ty).unwrap_or(sc);
                    let load_width = if is_cc {
                        vsc.width.max(1)
                    } else if is_xmm {
                        sc.width
                    } else {
                        sc.width.max(1)
                    };
                    let class = if is_xmm { RegClass::Xmm } else { RegClass::Gp };
                    let tmp = self.tmp_reg(class, load_width);
                    self.emit(
                        MirInstKind::Load {
                            dst: tmp,
                            base: slot_addr,
                            index: None,
                            disp: 0,
                            width: load_width,
                            signed: !is_xmm && !is_cc && sc.signed,
                            volatile: false,
                        },
                        span,
                    );
                    self.asm_assign_var(&var, Value::Reg(tmp), if is_cc { vsc } else { sc }, span)?;
                },
                Post::PtrSlot {
                    ptr,
                    slot,
                    is_xmm,
                    sc,
                } => {
                    let slot_addr = self.frame_addr(slot, span);
                    let class = if is_xmm { RegClass::Xmm } else { RegClass::Gp };
                    let tmp = self.tmp_reg(class, sc.width.max(1));
                    self.emit(
                        MirInstKind::Load {
                            dst: tmp,
                            base: slot_addr,
                            index: None,
                            disp: 0,
                            width: sc.width.max(1),
                            signed: !is_xmm && sc.signed,
                            volatile: false,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Store {
                            base: ptr,
                            index: None,
                            disp: 0,
                            src: Value::Reg(tmp),
                            width: sc.width.max(1),
                            volatile: false,
                        },
                        span,
                    );
                },
                Post::VarMem { var, ptr, sc } => {
                    let class = if sc.is_float { RegClass::Xmm } else { RegClass::Gp };
                    let tmp = self.tmp_reg(class, sc.width.max(1));
                    self.emit(
                        MirInstKind::Load {
                            dst: tmp,
                            base: ptr,
                            index: None,
                            disp: 0,
                            width: sc.width.max(1),
                            signed: !sc.is_float && sc.signed,
                            volatile: false,
                        },
                        span,
                    );
                    self.asm_assign_var(&var, Value::Reg(tmp), sc, span)?;
                },
            }
        }
        if let Some(d) = inst.dest.as_ref() {
            if !matches!(asm_ty, Type::Void) {
                let dreg = self.dest_vreg(d)?;
                let sc = scalar_of(&asm_ty).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 4,
                    signed: true,
                });
                self.emit(
                    MirInstKind::Mov {
                        dst: dreg,
                        src: Value::Imm(0),
                        width: if sc.is_float { sc.width } else { sc.width.max(4) },
                    },
                    span,
                );
            }
        }
        Some(())
    }

    fn lower_inst(&mut self, inst: &Inst) -> Option<()> {
        let span = &inst.span;
        match &inst.kind {
            InstKind::Bin { op, l, r } => {
                let dest = inst.dest.as_ref()?;
                let mut hint_l = self.operand_type_hint(l);
                let mut hint_r = self.operand_type_hint(r);
                if let Some((lt, rt)) = self.ssa.bin_operand_ty_var(dest) {
                    hint_l = Some(lt.clone());
                    hint_r = Some(rt.clone());
                }
                let cx_involved = matches!(&dest.ty, Type::Complex(_) | Type::Imaginary(_))
                    || operand_type(l)
                        .is_some_and(|t| matches!(t, Type::Complex(_) | Type::Imaginary(_)))
                    || operand_type(r)
                        .is_some_and(|t| matches!(t, Type::Complex(_) | Type::Imaginary(_)))
                    || hint_l
                        .as_ref()
                        .is_some_and(|t| matches!(t, Type::Complex(_) | Type::Imaginary(_)))
                    || hint_r
                        .as_ref()
                        .is_some_and(|t| matches!(t, Type::Complex(_) | Type::Imaginary(_)));
                if cx_involved {
                    return self.lower_complex_bin_inst(
                        dest,
                        *op,
                        l,
                        r,
                        hint_l.as_ref(),
                        hint_r.as_ref(),
                        span,
                    );
                }
                let ld_involved = matches!(&dest.ty, Type::LongDouble)
                    || operand_type(l).is_some_and(|t| matches!(t, Type::LongDouble))
                    || operand_type(r).is_some_and(|t| matches!(t, Type::LongDouble))
                    || hint_l
                        .as_ref()
                        .is_some_and(|t| matches!(t, Type::LongDouble))
                    || hint_r
                        .as_ref()
                        .is_some_and(|t| matches!(t, Type::LongDouble));
                if ld_involved {
                    return self.lower_long_double_bin_inst(dest, *op, l, r, span);
                }
                if aggregate_ty(&dest.ty) {
                    if matches!(&dest.ty, Type::Vector(..)) {
                        return self.lower_vector_bin(
                            dest,
                            *op,
                            l,
                            r,
                            hint_l.as_ref(),
                            hint_r.as_ref(),
                            span,
                        );
                    }
                    // SSA materialisation copy for aggregate targets (`x + 0`).
                    if *op == BinOp::Add && matches!(r, Operand::Int(0)) {
                        let dst_addr = self.aggregate_dest_addr(dest, &dest.ty, span)?;
                        let src_addr = self.aggregate_operand_addr(l, &dest.ty, span)?;
                        let size = dest.ty.size() as i64;
                        if size > 0 {
                            self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
                        }
                        return Some(());
                    }
                    return None;
                }
                if is_128_ty(&dest.ty)
                    || operand_type(l).is_some_and(|t| is_128_ty(&t))
                    || operand_type(r).is_some_and(|t| is_128_ty(&t))
                    || operand_needs_128(l)
                    || operand_needs_128(r)
                    || hint_l.as_ref().is_some_and(is_128_ty)
                    || hint_r.as_ref().is_some_and(is_128_ty)
                {
                    return self.lower_u128_bin(dest, *op, l, r, span);
                }
                let dst = self.dest_vreg(dest)?;
                let dest_sc = scalar_of(&dest.ty)?;
                let res_sc =
                    self.bin_result_scalar(*op, l, r, &dest.ty, hint_l.as_ref(), hint_r.as_ref())?;
                let same_bits = res_sc.is_float == dest_sc.is_float
                    && res_sc.width == dest_sc.width
                    && !matches!(dest.ty, Type::Bool);
                if same_bits || res_sc == dest_sc {
                    self.lower_bin(dst, *op, l, r, span, &dest.ty, hint_l.as_ref(), hint_r.as_ref())
                } else {
                    let class = if res_sc.is_float { RegClass::Xmm } else { RegClass::Gp };
                    let work = self.tmp_reg(class, res_sc.width);
                    self.lower_bin(
                        work,
                        *op,
                        l,
                        r,
                        span,
                        &dest.ty,
                        hint_l.as_ref(),
                        hint_r.as_ref(),
                    )?;
                    if matches!(dest.ty, Type::Bool) {
                        self.emit_bool_convert(dst, Value::Reg(work), res_sc, span)?;
                    } else if res_sc.is_float != dest_sc.is_float || res_sc.width != dest_sc.width {
                        self.emit(
                            MirInstKind::Convert {
                                dst,
                                src: Value::Reg(work),
                                from: res_sc.cvt(),
                                to: dest_sc.cvt(),
                            },
                            span,
                        );
                    } else {
                        self.emit(
                            MirInstKind::Mov {
                                dst,
                                src: Value::Reg(work),
                                width: dest_sc.width.max(4),
                            },
                            span,
                        );
                    }
                    Some(())
                }
            },
            InstKind::Un { op, e } => {
                let dest = inst.dest.as_ref()?;
                let cx_involved = matches!(&dest.ty, Type::Complex(_) | Type::Imaginary(_))
                    || operand_type(e)
                        .is_some_and(|t| matches!(t, Type::Complex(_) | Type::Imaginary(_)))
                    || self
                        .operand_type_hint(e)
                        .is_some_and(|t| matches!(t, Type::Complex(_) | Type::Imaginary(_)));
                if cx_involved {
                    return self.lower_complex_un_inst(dest, *op, e, span);
                }
                let ld_involved = matches!(&dest.ty, Type::LongDouble)
                    || operand_type(e).is_some_and(|t| matches!(t, Type::LongDouble))
                    || self
                        .operand_type_hint(e)
                        .is_some_and(|t| matches!(t, Type::LongDouble));
                if ld_involved {
                    return self.lower_long_double_un_inst(dest, *op, e, span);
                }
                let f128_involved = matches!(&dest.ty, Type::Float128)
                    || operand_type(e).is_some_and(|t| matches!(t, Type::Float128))
                    || self
                        .operand_type_hint(e)
                        .is_some_and(|t| matches!(t, Type::Float128));
                if f128_involved {
                    return self.lower_float128_un_inst(dest, *op, e, span);
                }
                if aggregate_ty(&dest.ty) {
                    if matches!(&dest.ty, Type::Vector(..)) {
                        return self.lower_vector_un(dest, *op, e, span);
                    }
                    return None;
                }
                if is_128_ty(&dest.ty)
                    || operand_type(e).is_some_and(|t| is_128_ty(&t))
                    || operand_needs_128(e)
                {
                    return self.lower_u128_un(dest, *op, e, span);
                }
                let real_dst = self.dest_vreg(dest)?;
                let ety = operand_type(e).unwrap_or_else(|| dest.ty.clone());
                let sc = scalar_of(&ety)?;
                let dest_sc = scalar_of(&dest.ty)?;
                let need_conv = !matches!(op, UnOp::Not)
                    && (dest_sc.is_bool
                        || dest_sc.is_float != sc.is_float
                        || dest_sc.width != sc.width
                        || (!dest_sc.is_float && dest_sc.signed != sc.signed));
                let dst = if need_conv {
                    let class = if sc.is_float { RegClass::Xmm } else { RegClass::Gp };
                    self.tmp_reg(class, sc.width)
                } else {
                    real_dst
                };
                let v = self.lower_operand_value(e, Some(sc), span)?;
                match op {
                    UnOp::Plus => {
                        self.emit(
                            MirInstKind::Mov {
                                dst,
                                src: match v {
                                    Value::Reg(_) => v,
                                    Value::Imm(x) => Value::Imm(norm_imm(x as i128, sc)),
                                },
                                width: sc.width,
                            },
                            span,
                        );
                        Some(())
                    },
                    UnOp::Neg => {
                        if sc.is_float {
                            let r = match v {
                                Value::Reg(r) => r,
                                Value::Imm(x) => self.materialize_imm(x, sc, span),
                            };
                            self.emit(
                                MirInstKind::Mov {
                                    dst,
                                    src: Value::Reg(r),
                                    width: sc.width,
                                },
                                span,
                            );
                            let mask = if sc.width == 4 {
                                0x8000_0000u64
                            } else {
                                0x8000_0000_0000_0000u64
                            };
                            let tmp = self.tmp_reg(RegClass::Xmm, sc.width);
                            self.emit(
                                MirInstKind::FloatConst {
                                    dst: tmp,
                                    bits: mask,
                                    width: sc.width,
                                },
                                span,
                            );
                            self.emit(
                                MirInstKind::FloatAlu {
                                    op: FloatAluOp::Xor,
                                    dst,
                                    src: tmp,
                                    width: sc.width,
                                },
                                span,
                            );
                        } else {
                            let w = sc.width.max(4);
                            self.emit(
                                MirInstKind::Mov {
                                    dst,
                                    src: v,
                                    width: w,
                                },
                                span,
                            );
                            self.emit(
                                MirInstKind::Unary {
                                    op: UnaryOp::Neg,
                                    dst,
                                    width: w,
                                },
                                span,
                            );
                        }
                        Some(())
                    },
                    UnOp::BitNot => {
                        if sc.is_float {
                            return None;
                        }
                        let w = sc.width.max(4);
                        self.emit(
                            MirInstKind::Mov {
                                dst,
                                src: v,
                                width: w,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Unary {
                                op: UnaryOp::Not,
                                dst,
                                width: w,
                            },
                            span,
                        );
                        Some(())
                    },
                    UnOp::Not => {
                        let zero = if sc.is_float {
                            Value::Reg(self.materialize_imm(0, sc, span))
                        } else {
                            Value::Imm(0)
                        };
                        self.emit(
                            MirInstKind::CmpSet {
                                dst,
                                lhs: v,
                                rhs: zero,
                                width: sc.width,
                                signed: sc.signed,
                                is_float: sc.is_float,
                                cc: Cc::E,
                            },
                            span,
                        );
                        Some(())
                    },
                }?;
                if need_conv {
                    if dest_sc.is_bool {
                        self.emit_bool_convert(real_dst, Value::Reg(dst), sc, span)?;
                    } else {
                        self.emit(
                            MirInstKind::Convert {
                                dst: real_dst,
                                src: Value::Reg(dst),
                                from: sc.cvt(),
                                to: dest_sc.cvt(),
                            },
                            span,
                        );
                    }
                }
                Some(())
            },
            InstKind::Cast { ty, e } => {
                if matches!(ty, Type::Void) {
                    let _ = self.lower_operand_value(e, None, span);
                    return Some(());
                }
                let dest = inst.dest.as_ref()?;
                let src_hint_ty = operand_type(e).or_else(|| self.operand_type_hint(e));
                if matches!(ty, Type::Complex(_) | Type::Imaginary(_))
                    || src_hint_ty
                        .as_ref()
                        .is_some_and(|t| matches!(t, Type::Complex(_) | Type::Imaginary(_)))
                {
                    return self.lower_complex_cast_inst(dest, ty, e, span);
                }
                if matches!(ty, Type::LongDouble)
                    || src_hint_ty
                        .as_ref()
                        .is_some_and(|t| matches!(t, Type::LongDouble))
                {
                    return self.lower_long_double_cast_inst(dest, ty, e, span);
                }
                let src_is_vector = src_hint_ty
                    .as_ref()
                    .is_some_and(|t| matches!(t, Type::Vector(..)));
                if aggregate_ty(ty) {
                    if matches!(ty, Type::Vector(..)) || src_is_vector {
                        return self.lower_vector_cast(dest, ty, e, span);
                    }
                    let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
                    let src_addr = self.aggregate_operand_addr(e, ty, span)?;
                    let size = ty.size().max(1) as i64;
                    self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, span);
                    return Some(());
                }
                if is_128_ty(ty) || operand_type(e).is_some_and(|t| is_128_ty(&t)) {
                    return self.lower_u128_cast(dest, ty, e, span);
                }
                let dst = self.dest_vreg(dest)?;
                if src_is_vector {
                    return self.lower_vector_to_scalar_cast(dst, ty, e, span);
                }
                self.lower_cast(dst, ty, e, span)
            },
            InstKind::AddrOf { base } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                if self.is_local_name(base) {
                    let declared = self.local_type(base);
                    let pointed = match &dest.ty {
                        Type::Ptr(q) => Some(q.base.clone()),
                        _ => None,
                    };
                    let ty = match (declared, pointed) {
                        (Some(d), None) => d,
                        (Some(d), Some(p)) => {
                            let p_agg = matches!(
                                p,
                                Type::Array(..)
                                    | Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Vector(..)
                                    | Type::Complex(_)
                                    | Type::Imaginary(_)
                            );
                            let d_agg = matches!(
                                d,
                                Type::Array(..)
                                    | Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Vector(..)
                                    | Type::Complex(_)
                                    | Type::Imaginary(_)
                            );
                            if matches!(p, Type::Void) || (d_agg && !p_agg) {
                                d
                            } else {
                                p
                            }
                        },
                        (None, Some(p)) => p,
                        (None, None) => Type::Int,
                    };
                    let slot = self.local_slot_for_ty(base, &ty)?;
                    self.emit_remat(
                        MirInstKind::FrameAddr {
                            dst,
                            slot,
                            addend: 0,
                        },
                        span,
                        RematKind::FrameAddr { slot, addend: 0 },
                    );
                } else if base.starts_with(".Ll_") {
                    self.emit(
                        MirInstKind::LabelAddr {
                            dst,
                            label: base.clone(),
                        },
                        span,
                    );
                } else {
                    let is_func = self.func_names.contains(base);
                    self.emit_remat(
                        MirInstKind::AddrOf {
                            dst,
                            sym: base.clone(),
                            is_func,
                        },
                        span,
                        RematKind::Sym {
                            name: base.clone(),
                            is_func,
                        },
                    );
                }
                Some(())
            },
            InstKind::Load { e, ty, is_volatile } => {
                let vol = *is_volatile;
                if aggregate_ty(ty) {
                    let dest = inst.dest.as_ref()?;
                    let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
                    let src_addr = self.aggregate_operand_addr(e, ty, span)?;
                    let size = ty.size().max(1) as i64;
                    self.copy_aggregate_between_v(dst_addr, 0, src_addr, 0, size, span, vol);
                    return Some(());
                }
                if is_128_ty(ty) {
                    let dest = inst.dest.as_ref()?;
                    let base = self.operand_as_address(e, span)?;
                    let (lo, hi) = self.load_u128_from_addr_v(base, 0, span, vol);
                    self.write_u128_slot(dest, ty, lo, hi, span)?;
                    return Some(());
                }
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                if matches!(ty, Type::Func(..)) {
                    // Dereferencing a function pointer yields the function
                    // designator itself (which decays back to the same
                    // pointer); there is no memory load through it.
                    let sc = Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    };
                    let v = self.lower_operand_value(e, Some(sc), span)?;
                    let v = self.coerce_value(v, e, sc, span);
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: v,
                            width: 8,
                        },
                        span,
                    );
                    return Some(());
                }
                let sc = scalar_of(ty)?;
                let base = self.operand_as_address(e, span)?;
                self.emit(
                    MirInstKind::Load {
                        dst,
                        base,
                        index: None,
                        disp: 0,
                        width: sc.width,
                        signed: sc.signed,
                        volatile: vol,
                    },
                    span,
                );
                Some(())
            },
            InstKind::Store {
                e,
                src,
                is_volatile,
            } => {
                let vol = *is_volatile;
                let base = self.operand_as_address(e, span)?;
                let ty = Self::pointee_type_of_operand(e).unwrap_or(Type::Long);
                if aggregate_ty(&ty) {
                    let src_addr = self.value_addr_for_type(src, &ty, span)?;
                    let size = ty.size().max(1) as i64;
                    self.copy_aggregate_between_v(base, 0, src_addr, 0, size, span, vol);
                    return Some(());
                }
                if is_128_ty(&ty) {
                    if let Some((lo, hi)) = self.read_u128_operand(src, span) {
                        self.emit(
                            MirInstKind::Store {
                                base,
                                index: None,
                                disp: 0,
                                src: Value::Reg(lo),
                                width: 8,
                                volatile: vol,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Store {
                                base,
                                index: None,
                                disp: 8,
                                src: Value::Reg(hi),
                                width: 8,
                                volatile: vol,
                            },
                            span,
                        );
                        return Some(());
                    }
                }
                if operand_type(src).is_some_and(|t| is_128_ty(&t)) {
                    let sc = scalar_of(&ty)?;
                    let (lo, _hi) = self.read_u128_operand(src, span)?;
                    self.emit(
                        MirInstKind::Store {
                            base,
                            index: None,
                            disp: 0,
                            src: Value::Reg(lo),
                            width: sc.width,
                            volatile: vol,
                        },
                        span,
                    );
                    return Some(());
                }
                let sc = scalar_of(&ty)?;
                let v = self.lower_operand_value(src, Some(sc), span)?;
                let v = self.coerce_value(v, src, sc, span);
                self.emit(
                    MirInstKind::Store {
                        base,
                        index: None,
                        disp: 0,
                        src: v,
                        width: sc.width,
                        volatile: vol,
                    },
                    span,
                );
                Some(())
            },
            InstKind::IndexLoad {
                arr,
                idx,
                ty,
                is_volatile,
            } => {
                if Self::static_index_out_of_bounds(arr, idx) {
                    let dest = inst.dest.as_ref()?;
                    let sc = scalar_of(&dest.ty)?;
                    let d = self.dest_vreg(dest)?;
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: Value::Imm(0),
                            width: sc.width.max(1),
                        },
                        span,
                    );
                    return Some(());
                }
                let dest = inst.dest.as_ref()?;
                let vol = *is_volatile;
                let base = self.array_base_addr(arr, span)?;
                let elem = ty.size().max(1) as i64;
                let iv = self.scale_index_to_i64(idx, span)?;
                let (base, index, disp) =
                    if let Some((index, disp)) = self.mem_index_from_value(&iv, elem) {
                        (base, index, disp)
                    } else {
                        let off = self.scaled_index_value(iv, elem, span)?;
                        (self.add_reg_values(base, off, span), None, 0)
                    };
                if aggregate_ty(ty) {
                    let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
                    let src_addr = if let Some((idxr, scale)) = index {
                        let addr = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Lea {
                                dst: addr,
                                base,
                                index: Some((idxr, scale)),
                                disp,
                                width: 8,
                            },
                            span,
                        );
                        addr
                    } else if disp != 0 {
                        self.add_reg_values(base, Value::Imm(disp), span)
                    } else {
                        base
                    };
                    let size = elem;
                    self.copy_aggregate_between_v(dst_addr, 0, src_addr, 0, size, span, vol);
                    return Some(());
                }
                if is_128_ty(ty) {
                    let addr = if let Some((idxr, scale)) = index {
                        let addr = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Lea {
                                dst: addr,
                                base,
                                index: Some((idxr, scale)),
                                disp,
                                width: 8,
                            },
                            span,
                        );
                        addr
                    } else if disp != 0 {
                        self.add_reg_values(base, Value::Imm(disp), span)
                    } else {
                        base
                    };
                    let (lo, hi) = self.load_u128_from_addr_v(addr, 0, span, vol);
                    self.write_u128_slot(dest, ty, lo, hi, span)?;
                    return Some(());
                }
                let dst = self.dest_vreg(dest)?;
                let sc = scalar_of(ty)?;
                self.emit(
                    MirInstKind::Load {
                        dst,
                        base,
                        index,
                        disp,
                        width: sc.width,
                        signed: sc.signed,
                        volatile: vol,
                    },
                    span,
                );
                Some(())
            },
            InstKind::IndexStore {
                arr,
                idx,
                src,
                ty,
                is_volatile,
            } => {
                if Self::static_index_out_of_bounds(arr, idx) {
                    return Some(());
                }
                let vol = *is_volatile;
                let base = self.array_base_addr(arr, span)?;
                let elem = ty.size().max(1) as i64;
                let iv = self.scale_index_to_i64(idx, span)?;
                let (base, index, disp) =
                    if let Some((index, disp)) = self.mem_index_from_value(&iv, elem) {
                        (base, index, disp)
                    } else {
                        let off = self.scaled_index_value(iv, elem, span)?;
                        (self.add_reg_values(base, off, span), None, 0)
                    };
                if aggregate_ty(ty) {
                    let dst_addr = if let Some((idxr, scale)) = index {
                        let addr = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Lea {
                                dst: addr,
                                base,
                                index: Some((idxr, scale)),
                                disp,
                                width: 8,
                            },
                            span,
                        );
                        addr
                    } else if disp != 0 {
                        self.add_reg_values(base, Value::Imm(disp), span)
                    } else {
                        base
                    };
                    let src_addr = self.value_addr_for_type(src, ty, span)?;
                    self.copy_aggregate_between_v(dst_addr, 0, src_addr, 0, elem, span, vol);
                    return Some(());
                }
                if is_128_ty(ty) {
                    let addr = if let Some((idxr, scale)) = index {
                        let addr = self.tmp_reg(RegClass::Gp, 8);
                        self.emit(
                            MirInstKind::Lea {
                                dst: addr,
                                base,
                                index: Some((idxr, scale)),
                                disp,
                                width: 8,
                            },
                            span,
                        );
                        addr
                    } else if disp != 0 {
                        self.add_reg_values(base, Value::Imm(disp), span)
                    } else {
                        base
                    };
                    let (lo, hi) = self.read_u128_operand(src, span)?;
                    self.store_u128_to_addr_v(addr, 0, lo, hi, span, vol);
                    return Some(());
                }
                let sc = scalar_of(ty)?;
                let v = self.lower_operand_value(src, Some(sc), span)?;
                let v = self.coerce_value(v, src, sc, span);
                self.emit(
                    MirInstKind::Store {
                        base,
                        index,
                        disp,
                        src: v,
                        width: sc.width,
                        volatile: vol,
                    },
                    span,
                );
                Some(())
            },
            InstKind::IndexAddr { arr, idx, ty } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                let base = self.array_base_addr(arr, span)?;
                let elem = ty.size().max(1) as i64;
                let iv = self.scale_index_to_i64(idx, span)?;
                if let Some((index, disp)) = self.mem_index_from_value(&iv, elem) {
                    self.emit(
                        MirInstKind::Lea {
                            dst,
                            base,
                            index,
                            disp,
                            width: 8,
                        },
                        span,
                    );
                    return Some(());
                }
                let off = self.scaled_index_value(iv, elem, span)?;
                let addr = self.add_reg_values(base, off, span);
                self.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(addr),
                        width: 8,
                    },
                    span,
                );
                Some(())
            },
            InstKind::MemberLoad {
                obj,
                obj_ty,
                field,
                ty,
                is_arrow,
                is_volatile,
                ..
            } => {
                let vol = *is_volatile;
                let dest = inst.dest.as_ref()?;
                if field == "__real__" || field == "__imag__" {
                    if let Some((_inner, disp)) =
                        Self::complex_member_layout(obj_ty, *is_arrow, field)
                    {
                        let base = self.member_base_addr(obj, obj_ty, *is_arrow, span)?;
                        if matches!(ty, Type::LongDouble) {
                            let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
                            let src = self.complex_comp_addr(base, disp, span);
                            self.copy_aggregate_between_v(dst_addr, 0, src, 0, 16, span, vol);
                        } else {
                            let dst = self.dest_vreg(dest)?;
                            let sc = scalar_of(ty)?;
                            self.emit(
                                MirInstKind::Load {
                                    dst,
                                    base,
                                    index: None,
                                    disp,
                                    width: sc.width,
                                    signed: !sc.is_float && sc.signed,
                                    volatile: false,
                                },
                                span,
                            );
                        }
                        return Some(());
                    }
                }
                let base = self.member_base_addr(obj, obj_ty, *is_arrow, span)?;
                let sty = struct_of_member_ty(obj_ty, *is_arrow)?;
                let (fty, off, bits) = field_layout(&sty, field, self.struct_defs)?;
                if fty != Type::Void
                    && scalar_of(&fty).is_none()
                    && !aggregate_ty(&fty)
                    && !is_128_ty(&fty)
                {
                    return None;
                }
                let (base, disp) = if Self::disp_fits_i32(off) {
                    (base, off)
                } else {
                    (self.add_reg_values(base, Value::Imm(off), span), 0)
                };
                if aggregate_ty(ty) {
                    if bits.is_some() {
                        return None;
                    }
                    let dst_addr = self.aggregate_dest_addr(dest, ty, span)?;
                    let size = ty.size().max(1) as i64;
                    self.copy_aggregate_between_v(dst_addr, 0, base, disp, size, span, vol);
                    return Some(());
                }
                if is_128_ty(ty) {
                    if let Some((bit_off, bw, _unit)) = bits {
                        if bit_off != 0 || bw != 128 {
                            return None;
                        }
                    }
                    let (lo, hi) = self.load_u128_from_addr_v(base, disp, span, vol);
                    self.write_u128_slot(dest, ty, lo, hi, span)?;
                    return Some(());
                }
                let dst = self.dest_vreg(dest)?;
                let sc = scalar_of(ty)?;
                if let Some((bit_off, bw, unit)) = bits {
                    let width_reg = if unit <= 4 { 4u8 } else { 8u8 };
                    let total_bits = width_reg as u32 * 8;
                    let tmp = self.tmp_reg(RegClass::Gp, width_reg);
                    self.emit(
                        MirInstKind::Load {
                            dst: tmp,
                            base,
                            index: None,
                            disp,
                            width: unit as u8,
                            signed: false,
                            volatile: vol,
                        },
                        span,
                    );
                    if bit_off > 0 {
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Shr,
                                dst: tmp,
                                count: Value::Imm(bit_off as i64),
                                width: width_reg,
                            },
                            span,
                        );
                    }
                    if bw < total_bits {
                        let mask = if bw >= 63 { -1i64 } else { ((1u64 << bw) - 1) as i64 };
                        self.emit(
                            MirInstKind::Alu {
                                op: AluOp::And,
                                dst: tmp,
                                src: Value::Imm(mask),
                                width: width_reg,
                            },
                            span,
                        );
                    }
                    let signed_field = !bitfield_is_unsigned(&fty);
                    if signed_field && bw < total_bits {
                        let sh = total_bits - bw;
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Shl,
                                dst: tmp,
                                count: Value::Imm(sh as i64),
                                width: width_reg,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Sar,
                                dst: tmp,
                                count: Value::Imm(sh as i64),
                                width: width_reg,
                            },
                            span,
                        );
                    }
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(tmp),
                            width: sc.width.min(width_reg),
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::Load {
                            dst,
                            base,
                            index: None,
                            disp,
                            width: sc.width,
                            signed: sc.signed,
                            volatile: vol,
                        },
                        span,
                    );
                }
                Some(())
            },
            InstKind::MemberStore {
                obj,
                obj_ty,
                field,
                src,
                ty,
                is_arrow,
                is_volatile,
                ..
            } => {
                let vol = *is_volatile;
                if field == "__real__" || field == "__imag__" {
                    if let Some((_inner, disp)) =
                        Self::complex_member_layout(obj_ty, *is_arrow, field)
                    {
                        let base = self.member_base_addr(obj, obj_ty, *is_arrow, span)?;
                        if matches!(ty, Type::LongDouble) {
                            let src_addr = self.long_double_value_addr(src, span)?;
                            let dst = self.complex_comp_addr(base, disp, span);
                            self.copy_aggregate_between_v(dst, 0, src_addr, 0, 16, span, vol);
                        } else {
                            let sc = scalar_of(ty)?;
                            let v = self.lower_operand_value(src, Some(sc), span)?;
                            let v = self.coerce_value(v, src, sc, span);
                            self.emit(
                                MirInstKind::Store {
                                    base,
                                    index: None,
                                    disp,
                                    src: v,
                                    width: sc.width,
                                    volatile: vol,
                                },
                                span,
                            );
                        }
                        return Some(());
                    }
                }
                let base = self.member_base_addr(obj, obj_ty, *is_arrow, span)?;
                let sty = struct_of_member_ty(obj_ty, *is_arrow)?;
                let (_fty, off, bits) = field_layout(&sty, field, self.struct_defs)?;
                let (base, disp) = if Self::disp_fits_i32(off) {
                    (base, off)
                } else {
                    (self.add_reg_values(base, Value::Imm(off), span), 0)
                };
                if aggregate_ty(ty) {
                    if bits.is_some() {
                        return None;
                    }
                    let src_addr = self.value_addr_for_type(src, ty, span)?;
                    let size = ty.size().max(1) as i64;
                    self.copy_aggregate_between_v(base, disp, src_addr, 0, size, span, vol);
                    return Some(());
                }
                if is_128_ty(ty) {
                    if let Some((bit_off, bw, _unit)) = bits {
                        if bit_off != 0 || bw != 128 {
                            return None;
                        }
                    }
                    let (lo, hi) = self.read_u128_operand(src, span)?;
                    self.store_u128_to_addr_v(base, disp, lo, hi, span, vol);
                    return Some(());
                }
                let sc = scalar_of(ty)?;
                let v = self.lower_operand_value(src, Some(sc), span)?;
                let v = self.coerce_value(v, src, sc, span);
                if let Some((bit_off, bw, unit)) = bits {
                    let width_reg = if unit <= 4 { 4u8 } else { 8u8 };
                    let tmp = self.tmp_reg(RegClass::Gp, width_reg);
                    self.emit(
                        MirInstKind::Load {
                            dst: tmp,
                            base,
                            index: None,
                            disp,
                            width: unit as u8,
                            signed: false,
                            volatile: vol,
                        },
                        span,
                    );
                    let low_mask: u64 = if bw >= 64 { u64::MAX } else { (1u64 << bw) - 1 };
                    let shifted = low_mask.checked_shl(bit_off).unwrap_or(0);
                    let clear = !shifted as i64;
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: tmp,
                            src: Value::Imm(clear),
                            width: width_reg,
                        },
                        span,
                    );
                    let vtmp = self.tmp_reg(RegClass::Gp, width_reg);
                    self.emit(
                        MirInstKind::Mov {
                            dst: vtmp,
                            src: v,
                            width: width_reg,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::And,
                            dst: vtmp,
                            src: Value::Imm(low_mask as i64),
                            width: width_reg,
                        },
                        span,
                    );
                    if bit_off > 0 {
                        self.emit(
                            MirInstKind::Shift {
                                op: ShiftOp::Shl,
                                dst: vtmp,
                                count: Value::Imm(bit_off as i64),
                                width: width_reg,
                            },
                            span,
                        );
                    }
                    self.emit(
                        MirInstKind::Alu {
                            op: AluOp::Or,
                            dst: tmp,
                            src: Value::Reg(vtmp),
                            width: width_reg,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Store {
                            base,
                            index: None,
                            disp,
                            src: Value::Reg(tmp),
                            width: unit as u8,
                            volatile: vol,
                        },
                        span,
                    );
                } else {
                    self.emit(
                        MirInstKind::Store {
                            base,
                            index: None,
                            disp,
                            src: v,
                            width: sc.width,
                            volatile: vol,
                        },
                        span,
                    );
                }
                Some(())
            },
            InstKind::MemberAddr {
                obj,
                obj_ty,
                field,
                is_arrow,
                ..
            } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                let base = self.member_base_addr(obj, obj_ty, *is_arrow, span)?;
                let sty = struct_of_member_ty(obj_ty, *is_arrow)?;
                let (_fty, off, _bits) = field_layout(&sty, field, self.struct_defs)?;
                if Self::disp_fits_i32(off) {
                    self.emit(
                        MirInstKind::Lea {
                            dst,
                            base,
                            index: None,
                            disp: off,
                            width: 8,
                        },
                        span,
                    );
                } else {
                    let addr = self.add_reg_values(base, Value::Imm(off), span);
                    self.emit(
                        MirInstKind::Mov {
                            dst,
                            src: Value::Reg(addr),
                            width: 8,
                        },
                        span,
                    );
                }
                Some(())
            },
            InstKind::Select { cond, then_, else_ } => {
                let dest = inst.dest.as_ref()?;
                if aggregate_ty(&dest.ty) {
                    let dst_addr = self.aggregate_dest_addr(dest, &dest.ty, span)?;
                    let cr = if let Some(cty) = operand_type(cond) {
                        if let Some((r, _)) = self.special_condition_reg(cond, &cty, span) {
                            r
                        } else {
                            let c_sc = scalar_of(&cty)?;
                            let c = self.lower_operand_value(cond, Some(c_sc), span)?;
                            self.condition_reg(c, c_sc, span)?
                        }
                    } else {
                        let c_sc = Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 4,
                            signed: true,
                        };
                        let c = self.lower_operand_value(cond, Some(c_sc), span)?;
                        self.condition_reg(c, c_sc, span)?
                    };
                    let taddr = self.value_addr_for_type(then_, &dest.ty, span)?;
                    let eaddr = self.value_addr_for_type(else_, &dest.ty, span)?;
                    let sel = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Select {
                            dst: sel,
                            cond: cr,
                            then_: Value::Reg(taddr),
                            else_: Value::Reg(eaddr),
                        },
                        span,
                    );
                    let size = dest.ty.size().max(1) as i64;
                    self.copy_aggregate_between(dst_addr, 0, sel, 0, size, span);
                    return Some(());
                }
                let dst = self.dest_vreg(dest)?;
                let sc = scalar_of(&dest.ty)?;
                let c_sc = operand_type(cond)
                    .and_then(|t| scalar_of(&t))
                    .unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 4,
                        signed: true,
                    });
                if self.select_can_cmov(cond, then_, else_, &dest.ty) {
                    let tv = self.lower_operand_value(then_, Some(sc), span)?;
                    let tv = self.coerce_value(tv, then_, sc, span);
                    let ev = self.lower_operand_value(else_, Some(sc), span)?;
                    let ev = self.coerce_value(ev, else_, sc, span);
                    let cv = self.lower_operand_value(cond, Some(c_sc), span)?;
                    let width = self.mir.vreg_width(dst);
                    // Fuse an immediately preceding compare whose SSA result is
                    // used only by this select into compare+cmov (no setcc).
                    let mut fused = None;
                    if let Operand::Var(v) = cond {
                        if self.ssa_var_use_count(v) == 1 {
                            if let Value::Reg(cr) = cv {
                                let bid = self.cur_block as usize;
                                let pos = self.mir.blocks[bid].insts.iter().rposition(|i| match &i
                                    .kind
                                {
                                    MirInstKind::CmpSet {
                                        dst,
                                        is_float: false,
                                        ..
                                    } => *dst == cr,
                                    _ => false,
                                });
                                if let Some(pos) = pos {
                                    let removed = self.mir.blocks[bid].insts.remove(pos);
                                    if let MirInstKind::CmpSet {
                                        lhs,
                                        rhs,
                                        width: cw,
                                        signed,
                                        is_float: false,
                                        cc,
                                        ..
                                    } = removed.kind
                                    {
                                        fused = Some((lhs, rhs, cw, signed, cc));
                                    } else {
                                        self.mir.blocks[bid].insts.insert(pos, removed);
                                    }
                                }
                            }
                        }
                    }
                    if let Some((lhs, rhs, cw, signed, cc)) = fused {
                        self.emit(
                            MirInstKind::CmovCmp {
                                dst,
                                lhs,
                                rhs,
                                cmp_width: cw,
                                signed,
                                cc,
                                then_: tv,
                                else_: ev,
                                width,
                            },
                            span,
                        );
                    } else {
                        self.emit(
                            MirInstKind::Cmov {
                                dst,
                                cond: cv,
                                cond_width: c_sc.width,
                                then_: tv,
                                else_: ev,
                                width,
                            },
                            span,
                        );
                    }
                    return Some(());
                }
                let cr = if let Some(cty) = operand_type(cond) {
                    if let Some((r, _)) = self.special_condition_reg(cond, &cty, span) {
                        r
                    } else {
                        let sc2 = scalar_of(&cty)?;
                        let c = self.lower_operand_value(cond, Some(sc2), span)?;
                        self.condition_reg(c, sc2, span)?
                    }
                } else {
                    let c = self.lower_operand_value(cond, Some(c_sc), span)?;
                    self.condition_reg(c, c_sc, span)?
                };
                let tv = self.lower_operand_value(then_, Some(sc), span)?;
                let ev = self.lower_operand_value(else_, Some(sc), span)?;
                let mut sel = MirInst::new(
                    MirInstKind::Select {
                        dst,
                        cond: cr,
                        then_: tv,
                        else_: ev,
                    },
                    span.clone(),
                );
                // `select_can_cmov` rejected this conditional expression; keep
                // the diamond-CFG lowering instead of folding it back to a
                // branchless cmov in `lower_selects`.
                sel.keep_diamond = true;
                self.emit_inst(sel);
                Some(())
            },
            InstKind::Call {
                callee,
                args,
                ret_ty,
            } => {
                let ssa_arg_tys = inst
                    .dest
                    .as_ref()
                    .and_then(|d| self.ssa.call_arg_ty(&d.base))
                    .map(|t| t.to_vec());
                if let Some(d) = inst.dest.as_ref() {
                    if matches!(ret_ty, Type::LongDouble) && !matches!(d.ty, Type::LongDouble) {
                        let slot = self.mir.new_stack_slot(16, 16, None);
                        let addr = self.frame_addr(slot, span);
                        self.lower_call(
                            Some(addr),
                            callee,
                            args,
                            ret_ty,
                            span,
                            ssa_arg_tys.as_deref(),
                        )?;
                        let dv = self.dest_vreg(d)?;
                        self.long_double_to_scalar_to_reg(dv, &d.ty, addr, span)?;
                        return Some(());
                    }
                    if matches!(d.ty, Type::LongDouble) && !matches!(ret_ty, Type::LongDouble) {
                        if let Some(ret_sc) = scalar_of(ret_ty) {
                            let class = if ret_sc.is_float { RegClass::Xmm } else { RegClass::Gp };
                            let work = self.tmp_reg(class, ret_sc.width);
                            self.lower_call(
                                Some(work),
                                callee,
                                args,
                                ret_ty,
                                span,
                                ssa_arg_tys.as_deref(),
                            )?;
                            let src_ld =
                                self.scalar_value_ld_addr(Value::Reg(work), ret_sc, span)?;
                            let dst_addr = self.aggregate_dest_addr(d, &d.ty, span)?;
                            self.copy_aggregate_between(dst_addr, 0, src_ld, 0, 16, span);
                            return Some(());
                        }
                    }
                }
                let dst = match inst.dest.as_ref() {
                    Some(d) => {
                        if is_128_ty(&d.ty) {
                            let slot = self.local_slot_for_ty(&d.base, &d.ty)?;
                            Some(self.frame_addr(slot, span))
                        } else if aggregate_ty(&d.ty) {
                            Some(self.aggregate_dest_addr(d, ret_ty, span)?)
                        } else {
                            Some(self.dest_vreg(d)?)
                        }
                    },
                    None => None,
                };
                self.lower_call(dst, callee, args, ret_ty, span, ssa_arg_tys.as_deref())
            },
            InstKind::VaArg { ap, ty } => {
                let dest = inst.dest.as_ref()?;
                if aggregate_ty(ty) {
                    let slot = self.local_slot_for_ty(&dest.base, &dest.ty)?;
                    let dst_addr = self.frame_addr(slot, span);
                    return self.lower_va_arg_aggregate(dst_addr, ap, ty, span);
                }
                if is_128_ty(ty) {
                    let slot = self.local_slot_for_ty(&dest.base, &dest.ty)?;
                    let dst_addr = self.frame_addr(slot, span);
                    return self.lower_va_arg_128(dst_addr, ap, span);
                }
                let dst = self.dest_vreg(dest)?;
                self.lower_va_arg(dst, ap, ty, span)
            },
            InstKind::InlineAsm { .. } => self.lower_inline_asm_inst(inst, span),
            InstKind::PreservedDecl { .. }
            | InstKind::Invoke { .. }
            | InstKind::EhLandingPad { .. } => None,
        }
    }

    fn member_base_addr(
        &mut self,
        obj: &Operand,
        obj_ty: &Type,
        is_arrow: bool,
        span: &Span,
    ) -> Option<Reg> {
        if is_arrow {
            let sc = Some(Scalar {
                is_bool: false,
                is_float: false,
                width: 8,
                signed: false,
            });
            let v = self.lower_operand_value(obj, sc, span)?;
            match v {
                Value::Reg(r) => Some(r),
                Value::Imm(x) => Some(self.materialize_imm(
                    x,
                    Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    },
                    span,
                )),
            }
        } else {
            match obj {
                Operand::Var(v) if aggregate_ty(&v.ty) || self.is_local_name(&v.base) => {
                    let base = v.base.clone();
                    let ty = v.ty.clone();
                    self.object_addr_for_base(&base, &ty, span)
                },
                Operand::SymAddr(n, _) => Some(self.sym_addr(n, false, span)),
                Operand::Var(v) if matches!(v.ty, Type::Ptr(_)) => Some(self.vreg_for_var(v)?),
                _ => {
                    if matches!(obj_ty, Type::Ptr(_)) {
                        self.operand_as_address_or_value_reg(obj, span)
                    } else {
                        let t = obj_ty.clone();
                        match obj {
                            Operand::Var(v) => {
                                let base = v.base.clone();
                                self.object_addr_for_base(&base, &t, span)
                            },
                            _ => self.operand_as_address_or_value_reg(obj, span),
                        }
                    }
                },
            }
        }
    }

    fn lower_phis_and_terms(&mut self) -> Option<()> {
        let order: Vec<String> = self
            .ssa
            .block_order
            .iter()
            .filter(|n| self.ssa.blocks.contains_key(n.as_str()))
            .cloned()
            .chain({
                let mut rest: Vec<String> = self
                    .ssa
                    .blocks
                    .keys()
                    .filter(|n| !self.ssa.block_order.contains(n))
                    .cloned()
                    .collect();
                rest.sort();
                rest
            })
            .collect();
        // Pre-lower every phi destination/incoming source so vregs exist.
        for name in &order {
            let bb = self.ssa.blocks.get(name)?;
            for phi in &bb.phis {
                if scalar_of(&phi.dest.ty).is_none()
                    && !aggregate_ty(&phi.dest.ty)
                    && !is_128_ty(&phi.dest.ty)
                {
                    if std::env::var_os("DCC_MIR_DIAG").is_some() {
                        eprintln!(
                            "MIRDIAG phi dest unsupported fn={} ty={:?}",
                            self.ssa.name, phi.dest.ty
                        );
                    }
                    return None;
                }
                if scalar_of(&phi.dest.ty).is_some() {
                    if self.vreg_for_var(&phi.dest).is_none() {
                        if std::env::var_os("DCC_MIR_DIAG").is_some() {
                            eprintln!(
                                "MIRDIAG phi dest vreg failed fn={} var={}",
                                self.ssa.name, phi.dest.base
                            );
                        }
                        return None;
                    }
                } else if aggregate_ty(&phi.dest.ty) || is_128_ty(&phi.dest.ty) {
                    self.local_slot_for_ty(&phi.dest.base, &phi.dest.ty)?;
                }
                for (src, _) in &phi.incoming {
                    if scalar_of(&src.ty).is_some() {
                        if self.vreg_for_var(src).is_none() {
                            if std::env::var_os("DCC_MIR_DIAG").is_some() {
                                eprintln!(
                                    "MIRDIAG phi src vreg failed fn={} var={}",
                                    self.ssa.name, src.base
                                );
                            }
                            return None;
                        }
                    } else if aggregate_ty(&src.ty) || is_128_ty(&src.ty) {
                        self.local_slot_for_ty(&src.base, &src.ty)?;
                    } else {
                        if std::env::var_os("DCC_MIR_DIAG").is_some() {
                            eprintln!(
                                "MIRDIAG phi src unsupported fn={} ty={:?}",
                                self.ssa.name, src.ty
                            );
                        }
                        return None;
                    }
                }
            }
        }

        for name in &order {
            let bb_name = name.clone();
            let bb = self.ssa.blocks.get(&bb_name)?;
            let bb_span = bb_name_span(bb);
            let pred_name = bb_name.clone();
            let cur_id = self
                .mir
                .blocks
                .iter()
                .find(|b| b.name == bb_name)
                .map(|b| b.id)?;
            self.cur_block = cur_id;
            let term = bb.term.clone();
            match term {
                Terminator::Ret { val } => {
                    let ret_ty = self.ssa.ret_ty.clone();
                    if let Some((bid, v)) = self.early_return.take() {
                        if bid == cur_id {
                            self.mir.blocks[cur_id as usize].term = MirTerm::Ret {
                                val: Some(v),
                                ret_ty,
                            };
                            continue;
                        }
                    }
                    let mut out_val = None;
                    if is_128_ty(&ret_ty) {
                        if let Some(src) = val.as_ref() {
                            let (lo, hi) = self.read_u128_operand(src, &bb_span)?;
                            let slot =
                                self.mir
                                    .new_stack_slot(16, 16, Some("__ret128".to_string()));
                            let addr = self.frame_addr(slot, &bb_span);
                            self.store_u128_to_addr(addr, 0, lo, hi, &bb_span);
                            out_val = Some(Value::Reg(addr));
                        }
                    } else {
                        out_val = match val.as_ref() {
                            Some(v) => Some(self.lower_value_for_type(v, &ret_ty, &bb_span)?),
                            None => None,
                        };
                        if aggregate_ty(&ret_ty) {
                            if let Some(Value::Reg(src_addr)) = out_val {
                                if crate::codegen::x86_64::Codegen::needs_memory_return(&ret_ty) {
                                    let sret = self.sret_ptr?;
                                    let size = ret_ty.size() as i64;
                                    if size > 0 {
                                        self.copy_aggregate_between(
                                            sret, 0, src_addr, 0, size, &bb_span,
                                        );
                                    }
                                    out_val = Some(Value::Reg(sret));
                                }
                            }
                        }
                    }
                    self.mir.blocks[cur_id as usize].term = MirTerm::Ret {
                        val: out_val,
                        ret_ty,
                    };
                },
                Terminator::Unreachable => {
                    self.mir.blocks[cur_id as usize].term = MirTerm::Unreachable;
                },
                Terminator::Jump(t) => {
                    let tid = self.block_id_named(&t)?;
                    self.emit_phi_copies(&t, &pred_name)?;
                    self.mir.blocks[cur_id as usize].term = MirTerm::Jmp(tid);
                },
                Terminator::Branch { cond, t, f } => {
                    let cond_ty = operand_type(&cond);
                    let (cond_reg, cond_width) = if let Some(ty) = cond_ty.as_ref() {
                        if let Some(rw) = self.special_condition_reg(&cond, ty, &bb_name_span(bb)) {
                            rw
                        } else {
                            let sc = scalar_of(ty)?;
                            let cv =
                                self.lower_operand_value(&cond, Some(sc), &bb_name_span(bb))?;
                            if sc.is_float {
                                let b = self.condition_reg(cv, sc, &bb_name_span(bb))?;
                                (b, 4)
                            } else {
                                match cv {
                                    Value::Reg(r) => (r, sc.width.max(1)),
                                    other => {
                                        let b = self.condition_reg(other, sc, &bb_name_span(bb))?;
                                        (b, 4)
                                    },
                                }
                            }
                        }
                    } else {
                        let sc = Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 4,
                            signed: true,
                        };
                        let cv = self.lower_operand_value(&cond, Some(sc), &bb_name_span(bb))?;
                        match cv {
                            Value::Reg(r) => (r, sc.width.max(1)),
                            other => {
                                let b = self.condition_reg(other, sc, &bb_name_span(bb))?;
                                (b, 4)
                            },
                        }
                    };
                    let t_edge = if self.phi_needs_edge(&t, &pred_name)? {
                        Some(self.make_edge_block(&t, &pred_name, &bb_span)?)
                    } else {
                        None
                    };
                    let f_edge = if self.phi_needs_edge(&f, &pred_name)? {
                        Some(self.make_edge_block(&f, &pred_name, &bb_span)?)
                    } else {
                        None
                    };
                    let tid = self.block_id_named(&t)?;
                    let fid = self.block_id_named(&f)?;
                    self.mir.blocks[cur_id as usize].term = MirTerm::Branch {
                        cond: cond_reg,
                        width: cond_width,
                        t: t_edge.unwrap_or(tid),
                        f: f_edge.unwrap_or(fid),
                    };
                },
                Terminator::SwitchTable {
                    idx,
                    values,
                    targets,
                    default,
                } => {
                    let idx_ty = operand_type(&idx);
                    let idx_is_128 = idx_ty.as_ref().is_some_and(is_128_ty);
                    let sc = idx_ty.as_ref().and_then(scalar_of).unwrap_or(Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 4,
                        signed: true,
                    });
                    let (idx_lo, idx_hi) = if idx_is_128 {
                        let (lo, hi) = self.read_u128_operand(&idx, &bb_span)?;
                        (lo, hi)
                    } else {
                        let iv = self.lower_operand_value(&idx, Some(sc), &bb_span)?;
                        let reg = match iv {
                            Value::Reg(r) => r,
                            Value::Imm(x) => self.materialize_imm(
                                x,
                                Scalar {
                                    is_bool: false,
                                    is_float: false,
                                    width: 4,
                                    signed: true,
                                },
                                &bb_span,
                            ),
                        };
                        (reg, reg)
                    };
                    // Build a compare/branch chain with edge blocks for phis.
                    let default_target = {
                        if !self.phi_needs_edge(&default, &pred_name)? {
                            self.block_id_named(&default)?
                        } else {
                            self.make_edge_block(&default, &pred_name, &bb_span)?
                        }
                    };
                    let mut entries: Vec<(i64, u32)> = Vec::new();
                    for (val, tgt) in values.iter().zip(targets.iter()) {
                        let tid = if !self.phi_needs_edge(tgt, &pred_name)? {
                            self.block_id_named(tgt)?
                        } else {
                            self.make_edge_block(tgt, &pred_name, &bb_span)?
                        };
                        entries.push((*val as i64, tid));
                    }
                    let span = bb_span.clone();
                    let next = default_target;
                    let chain: Vec<(i64, u32)> = entries;
                    let mut checks: Vec<u32> = Vec::new();
                    for _ in 0..chain.len() {
                        let id = self.mir.blocks.len() as u32;
                        let label = self.new_label();
                        self.mir
                            .blocks
                            .push(MirBlock::new(id, format!("__swchk_{}", id), label));
                        checks.push(id);
                    }
                    for i in 0..chain.len() {
                        let (val, tgt) = chain[i];
                        let check_block = checks[i];
                        let false_target = if i + 1 < chain.len() { checks[i + 1] } else { next };
                        self.cur_block = check_block;
                        let (cond, cond_width) = if idx_is_128 {
                            let c_lo = self.tmp_reg(RegClass::Gp, 4);
                            self.emit(
                                MirInstKind::CmpSet {
                                    dst: c_lo,
                                    lhs: Value::Reg(idx_lo),
                                    rhs: Value::Imm(val),
                                    width: 8,
                                    signed: false,
                                    is_float: false,
                                    cc: Cc::E,
                                },
                                &span,
                            );
                            let c_hi = self.tmp_reg(RegClass::Gp, 4);
                            let hi_val = if val < 0 { -1 } else { 0 };
                            self.emit(
                                MirInstKind::CmpSet {
                                    dst: c_hi,
                                    lhs: Value::Reg(idx_hi),
                                    rhs: Value::Imm(hi_val),
                                    width: 8,
                                    signed: false,
                                    is_float: false,
                                    cc: Cc::E,
                                },
                                &span,
                            );
                            let cond = self.tmp_reg(RegClass::Gp, 4);
                            self.emit(
                                MirInstKind::Mov {
                                    dst: cond,
                                    src: Value::Reg(c_lo),
                                    width: 4,
                                },
                                &span,
                            );
                            self.emit(
                                MirInstKind::Alu {
                                    op: AluOp::And,
                                    dst: cond,
                                    src: Value::Reg(c_hi),
                                    width: 4,
                                },
                                &span,
                            );
                            (cond, 4)
                        } else {
                            let cond = self.tmp_reg(RegClass::Gp, 4);
                            self.emit(
                                MirInstKind::CmpSet {
                                    dst: cond,
                                    lhs: Value::Reg(idx_lo),
                                    rhs: Value::Imm(val),
                                    width: sc.width,
                                    signed: sc.signed,
                                    is_float: false,
                                    cc: Cc::E,
                                },
                                &span,
                            );
                            (cond, sc.width.max(1))
                        };
                        self.mir.blocks[check_block as usize].term = MirTerm::Branch {
                            cond,
                            width: cond_width,
                            t: tgt,
                            f: false_target,
                        };
                    }
                    if chain.is_empty() {
                        self.mir.blocks[cur_id as usize].term = MirTerm::Jmp(next);
                    } else {
                        self.mir.blocks[cur_id as usize].term = MirTerm::Jmp(checks[0]);
                    }
                },
                Terminator::Dispatch { target, targets } => {
                    let sc = Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 8,
                        signed: false,
                    };
                    let tv = self.lower_operand_value(&target, Some(sc), &bb_span)?;
                    let treg = match tv {
                        Value::Reg(r) => r,
                        Value::Imm(x) => self.materialize_imm(x, sc, &bb_span),
                    };
                    // A computed-goto Dispatch jumps to a runtime label address
                    // from a static table; it cannot branch to per-target edge
                    // blocks.  Emit the phi copies for every possible target
                    // here, in the dispatching block itself.  Each target has
                    // its own phi destination vregs, so writing all of them
                    // before the indirect jump is safe; the chosen target then
                    // reads the copy meant for it.  Targets with no phis (the
                    // common case once each dispatch has its exact target set)
                    // cost nothing.
                    let mut succs: Vec<u32> = Vec::new();
                    for tgt in &targets {
                        self.emit_phi_copies(tgt, &pred_name)?;
                        let tid = self.block_id_named(tgt)?;
                        succs.push(tid);
                    }
                    succs.sort_unstable();
                    succs.dedup();
                    self.mir.blocks[cur_id as usize].term = MirTerm::IndirectJump {
                        target: treg,
                        targets: succs,
                    };
                },
            }
        }
        Some(())
    }

    fn new_label(&mut self) -> String {
        let id = self.next_edge;
        self.next_edge += 1;
        format!(".Lmir_e_{}_{}", sanitize(&self.ssa.name), id)
    }

    fn block_id_named(&self, name: &str) -> Option<u32> {
        self.mir
            .blocks
            .iter()
            .find(|b| b.name == name)
            .map(|b| b.id)
    }

    fn block_has_phis(&self, name: &str) -> bool {
        self.ssa
            .blocks
            .get(name)
            .map(|b| !b.phis.is_empty())
            .unwrap_or(false)
    }

    fn phi_copies_for(&mut self, target: &str, pred: &str) -> Option<Vec<(Reg, Value)>> {
        let diag = std::env::var_os("DCC_MIR_DIAG").is_some();
        let Some(bb) = self.ssa.blocks.get(target) else {
            if diag {
                eprintln!(
                    "MIRDIAG phi target missing fn={} target={} pred={}",
                    self.ssa.name, target, pred
                );
            }
            return None;
        };
        let mut out = Vec::new();
        for phi in &bb.phis {
            if aggregate_ty(&phi.dest.ty) || is_128_ty(&phi.dest.ty) {
                // Aggregate/128-bit SSA versions of one local share the
                // base-name stack slot, so a same-base phi needs no copy.
                // Different bases are emitted as memory copies by
                // `emit_phi_copies`.
                continue;
            }
            let dst = match self.vreg_for_var(&phi.dest) {
                Some(r) => r,
                None => {
                    if diag {
                        eprintln!(
                            "MIRDIAG phi dest vreg fn={} target={} var={}",
                            self.ssa.name, target, phi.dest.base
                        );
                    }
                    return None;
                },
            };
            let Some(src) = phi
                .incoming
                .iter()
                .find(|(_, p)| p == pred)
                .map(|(v, _)| v.clone())
            else {
                // SSA label-phi construction omits variables that are not in
                // the predecessor snapshot (uninitialised on that path or a
                // dead/unreachable edge).  There is no value to copy on that
                // edge; skip it instead of rejecting the whole function.
                if diag && !self.reachable.contains(pred) {
                    eprintln!(
                        "MIRDIAG phi skip dead incoming fn={} target={} pred={} var={}",
                        self.ssa.name, target, pred, phi.dest.base
                    );
                }
                continue;
            };
            if scalar_of(&src.ty).is_none() {
                if diag {
                    eprintln!(
                        "MIRDIAG phi src nonscalar fn={} target={} ty={:?}",
                        self.ssa.name, target, src.ty
                    );
                }
                return None;
            }
            let val = if matches!(&src.ty, Type::Array(..) | Type::Struct(..) | Type::Union(..)) {
                return None;
            } else {
                match self.vreg_for_var(&src) {
                    Some(r) => Value::Reg(r),
                    None => {
                        if diag {
                            eprintln!(
                                "MIRDIAG phi src vreg fn={} target={} var={}",
                                self.ssa.name, target, src.base
                            );
                        }
                        return None;
                    },
                }
            };
            if dst != val.reg().unwrap_or(dst) {
                out.push((dst, val));
            }
        }
        Some(out)
    }

    fn emit_aggregate_phi_copies(&mut self, target: &str, pred: &str) -> Option<()> {
        let Some(bb) = self.ssa.blocks.get(target) else {
            return Some(());
        };
        let phis: Vec<(SsaVar, Option<SsaVar>)> = bb
            .phis
            .iter()
            .filter(|p| aggregate_ty(&p.dest.ty) || is_128_ty(&p.dest.ty))
            .map(|p| {
                (
                    p.dest.clone(),
                    p.incoming
                        .iter()
                        .find(|(_, pred_name)| pred_name == pred)
                        .map(|(v, _)| v.clone()),
                )
            })
            .collect();
        let span = Span::point("<mir>", 0, 0);
        for (dest, src) in phis {
            let Some(src) = src else { continue };
            if dest.base == src.base {
                continue;
            }
            let size = dest.ty.size().max(1) as i64;
            let dst_addr = self.aggregate_dest_addr(&dest, &dest.ty, &span)?;
            let src_op = Operand::Var(src.clone());
            let src_addr = self.aggregate_operand_addr(&src_op, &dest.ty, &span)?;
            let prev = self.cur_block;
            let _ = prev;
            self.copy_aggregate_between(dst_addr, 0, src_addr, 0, size, &span);
        }
        Some(())
    }

    fn emit_phi_copies(&mut self, target: &str, pred: &str) -> Option<()> {
        let copies = self.phi_copies_for(target, pred)?;
        self.emit_parallel_copies(&copies, &self.ssa.name.clone());
        self.emit_aggregate_phi_copies(target, pred)?;
        Some(())
    }

    fn phi_needs_edge(&mut self, target: &str, pred: &str) -> Option<bool> {
        if !self.phi_copies_for(target, pred)?.is_empty() {
            return Some(true);
        }
        let Some(bb) = self.ssa.blocks.get(target) else {
            return Some(false);
        };
        for p in &bb.phis {
            if !aggregate_ty(&p.dest.ty) && !is_128_ty(&p.dest.ty) {
                continue;
            }
            let Some(src) = p
                .incoming
                .iter()
                .find(|(_, pred_name)| pred_name == pred)
                .map(|(v, _)| v)
            else {
                continue;
            };
            if src.base != p.dest.base {
                return Some(true);
            }
        }
        Some(false)
    }

    fn make_edge_block(&mut self, target: &str, pred: &str, span: &Span) -> Option<u32> {
        let tid = self.block_id_named(target)?;
        let id = self.mir.blocks.len() as u32;
        let label = self.new_label();
        self.mir
            .blocks
            .push(MirBlock::new(id, format!("__edge_{}", id), label));
        let prev = self.cur_block;
        self.cur_block = id;
        self.emit_phi_copies(target, pred)?;
        self.mir.blocks[id as usize].term = MirTerm::Jmp(tid);
        self.cur_block = prev;
        let _ = span;
        Some(id)
    }

    fn emit_phi_mov(&mut self, dst: Reg, src: Value, width: u8, span: &Span) {
        self.emit(MirInstKind::Mov { dst, src, width }, span);
        if let Some(bb) = self.mir.blocks.get_mut(self.cur_block as usize) {
            if let Some(inst) = bb.insts.last_mut() {
                inst.phi_copy = true;
            }
        }
    }

    fn emit_parallel_copies(&mut self, copies: &[(Reg, Value)], _fname: &str) {
        let mut pending: Vec<(Reg, Value)> = copies
            .iter()
            .filter(|(d, s)| s.reg() != Some(*d))
            .cloned()
            .collect();
        let span = Span::point("<mir>", 0, 0);
        let mut guard = 0usize;
        while !pending.is_empty() && guard < pending.len() * 8 + 16 {
            guard += 1;
            let mut progress = false;
            let mut idx = 0;
            while idx < pending.len() {
                let (d, s) = pending[idx].clone();
                let d_is_source = pending
                    .iter()
                    .enumerate()
                    .any(|(j, (_, sj))| j != idx && sj.reg() == Some(d));
                if !d_is_source {
                    self.emit_phi_mov(d, s, self.mir.vreg_width(d), &span);
                    pending.remove(idx);
                    progress = true;
                } else {
                    idx += 1;
                }
            }
            if progress {
                continue;
            }
            if pending.is_empty() {
                break;
            }
            // Cycle: break with a temporary copy of one destination.
            let (d, _) = pending[0].clone();
            let class = self.mir.vreg_class(d);
            let width = self.mir.vreg_width(d);
            let tmp = self.tmp_reg(class, width);
            self.emit_phi_mov(tmp, Value::Reg(d), width, &span);
            for j in 1..pending.len() {
                if pending[j].1.reg() == Some(d) {
                    pending[j].1 = Value::Reg(tmp);
                }
            }
            // Also replace the source of the selected copy if it is itself d
            // (self-copy was already removed, so only other copies have d).
        }
        // Any leftovers must be emitted in pending order (defensive).
        for (d, s) in pending {
            let width = self.mir.vreg_width(d);
            self.emit_phi_mov(d, s, width, &span);
        }
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn bb_name_span(bb: &BasicBlock) -> Span {
    bb.insts
        .first()
        .map(|i| i.span.clone())
        .or_else(|| bb.phis.first().map(|p| p.dest.span.clone()))
        .unwrap_or_else(|| Span::point("<mir>", 0, 0))
}

/// Program-wide facts needed by MIR lowering.  Built once per TU and shared
/// across functions/parallel codegen workers; previously every function
/// re-scanned all declarations and cloned every parameter type list.
pub struct ProgramSigs {
    pub(crate) func_names: HashSet<String>,
    pub(crate) defined_funcs: HashSet<String>,
    pub(crate) global_names: HashSet<String>,
    pub(crate) volatile_globals: HashSet<String>,
    pub(crate) func_params: HashMap<String, Vec<Type>>,
    /// Function name -> (source name, mangled symbol, line, col) for static
    /// locals.  The MIR path rewrites static-local declarations/references in
    /// its private AST clone to the same mangled symbols the object emitter
    /// already registers, so SSA/lowering sees ordinary global storage.
    pub(crate) static_locals: HashMap<String, Vec<(String, String, u32, u32)>>,
    /// Mangled static-local symbols whose initializer requires runtime
    /// emission (e.g. a function-pointer/volatile initializer).  The MIR AST
    /// rewrite turns their declarations into runtime stores to the symbol.
    pub(crate) runtime_init_static_locals: HashSet<String>,
    /// MIR-mangled static table symbol -> source `&&label` names in its
    /// initializer.  Used to give each computed-goto dispatch its exact target
    /// set instead of the union of all label addresses in the function.
    pub(crate) static_table_labels: HashMap<String, Vec<String>>,
    pub(crate) struct_defs: HashMap<String, (Vec<crate::ast::Field>, bool)>,
    /// SSA inner-pass context (built once when optimizer hands SSA to MIR).
    pub(crate) ssa_return_ranges:
        crate::common::fast_hash::FastMap<String, crate::ssa::passes::SsaReturnRange>,
    pub(crate) ssa_no_write_calls: std::sync::Arc<crate::common::fast_hash::FastSet<String>>,
    /// Functions admitted to the unified SSA pass pipeline in MIR.
    pub(crate) ssa_pass_funcs: crate::common::fast_hash::FastSet<String>,
    pub(crate) fenv_access: bool,
}

impl ProgramSigs {
    pub(crate) fn build(prog: &Program) -> Self {
        Self::build_with_static_map(prog, None, 2, None)
    }

    pub(crate) fn build_with_static_map(
        prog: &Program,
        actual_static_map: Option<&crate::static_locals::StaticLocalMap>,
        _opt_level: u8,
        unified_pass_funcs: Option<&HashSet<String>>,
    ) -> Self {
        let mut names = HashSet::new();
        let mut defined = HashSet::new();
        let mut globals = HashSet::new();
        let mut params = HashMap::new();
        for d in &prog.decls {
            match d {
                crate::ast::Decl::Func(f) => {
                    names.insert(f.name.name.to_string());
                    if f.body.is_some() {
                        defined.insert(f.name.name.to_string());
                    }
                    params.insert(
                        f.name.name.to_string(),
                        f.params.iter().map(|p| p.ty.clone()).collect(),
                    );
                },
                crate::ast::Decl::Var(v) => {
                    globals.insert(v.name.name.to_string());
                },
                _ => {},
            }
        }
        fn collect_label_addrs(e: &crate::ast::Expr, out: &mut Vec<String>) {
            use crate::ast::{Expr, InitItem};
            match e {
                Expr::LabelAddr { label, .. } => out.push(label.name.to_string()),
                Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                    for it in inits {
                        match it {
                            InitItem::Expr(x) => collect_label_addrs(x, out),
                            InitItem::Designated { value, .. } => collect_label_addrs(value, out),
                        }
                    }
                },
                Expr::Cast { e: x, .. } | Expr::AddrOf { e: x, .. } | Expr::Unary { e: x, .. } => {
                    collect_label_addrs(x, out)
                },
                _ => {},
            }
        }
        let mut static_locals: HashMap<String, Vec<(String, String, u32, u32)>> = HashMap::new();
        let mut runtime_init_static_locals: HashSet<String> = HashSet::new();
        let mut static_table_labels: HashMap<String, Vec<String>> = HashMap::new();
        let sl = crate::static_locals::analyze_static_locals(prog);
        for (fsym, list) in &sl.by_function {
            let fname = fsym.as_str().to_string();
            let mut entries = Vec::with_capacity(list.len());
            for info in list {
                globals.insert(info.mangled_name.clone());
                let needs_rt = info.needs_runtime_init
                    || actual_static_map.is_some_and(|m| {
                        m.by_mangled
                            .get(info.mangled_name.as_str())
                            .is_some_and(|i| i.needs_runtime_init)
                    });
                if needs_rt {
                    runtime_init_static_locals.insert(info.mangled_name.clone());
                }
                if let Some(init) = &info.init {
                    let mut labels = Vec::new();
                    collect_label_addrs(init, &mut labels);
                    if !labels.is_empty() {
                        static_table_labels.insert(info.mangled_name.clone(), labels);
                    }
                }
                entries.push((
                    info.source_name.clone(),
                    info.mangled_name.clone(),
                    info.span_line,
                    info.span_col,
                ));
            }
            static_locals.insert(fname, entries);
        }
        let mut volatile_globals: HashSet<String> = crate::frame_guard::volatile_global_names(prog);
        for d in &prog.decls {
            if let crate::ast::Decl::Var(v) = d {
                if crate::ast::type_has_volatile(&v.ty) {
                    volatile_globals.insert(v.name.name.to_string());
                }
            }
        }
        for list in sl.by_function.values() {
            for info in list {
                if info.quals.is_volatile() || crate::ast::type_has_volatile(&info.ty) {
                    volatile_globals.insert(info.mangled_name.clone());
                }
            }
        }
        let (ssa_return_ranges, ssa_no_write_calls, ssa_pass_funcs) = match unified_pass_funcs {
            Some(pass_funcs) if !pass_funcs.is_empty() => {
                let return_ranges = crate::ssa::passes::direct_return_ranges(prog);
                let no_write_calls: std::sync::Arc<crate::common::fast_hash::FastSet<String>> =
                    if crate::facts::any_func_has_loop(prog) {
                        std::sync::Arc::new(
                            crate::ipa::no_write_functions(prog)
                                .into_iter()
                                .collect::<crate::common::fast_hash::FastSet<String>>(),
                        )
                    } else {
                        std::sync::Arc::new(Default::default())
                    };
                let pass_set = pass_funcs.iter().cloned().collect();
                (return_ranges, no_write_calls, pass_set)
            },
            Some(_) | None => (
                Default::default(),
                std::sync::Arc::new(crate::common::fast_hash::FastSet::default()),
                Default::default(),
            ),
        };
        let mut struct_defs: HashMap<String, (Vec<crate::ast::Field>, bool)> = HashMap::new();
        fn scan_decls(
            decls: &[crate::ast::Decl],
            out: &mut HashMap<String, (Vec<crate::ast::Field>, bool)>,
        ) {
            for d in decls {
                match d {
                    crate::ast::Decl::StructDef(sd) | crate::ast::Decl::UnionDef(sd) => {
                        out.insert(sd.name.name.to_string(), (sd.fields.clone(), sd.is_union));
                    },
                    crate::ast::Decl::Func(f) => {
                        if let Some(body) = &f.body {
                            scan_block(body, out);
                        }
                    },
                    _ => {},
                }
            }
        }
        fn scan_block(
            b: &crate::ast::Block,
            out: &mut HashMap<String, (Vec<crate::ast::Field>, bool)>,
        ) {
            for it in &b.items {
                if let crate::ast::BlockItem::Decl(d) = it {
                    scan_decls(std::slice::from_ref(d), out);
                }
            }
        }
        scan_decls(&prog.decls, &mut struct_defs);
        Self {
            func_names: names,
            defined_funcs: defined,
            global_names: globals,
            volatile_globals,
            func_params: params,
            static_locals,
            runtime_init_static_locals,
            static_table_labels,
            struct_defs,
            ssa_return_ranges,
            ssa_no_write_calls,
            ssa_pass_funcs,
            fenv_access: prog.fenv_access,
        }
    }
}

/// Memory builtins expanded inline when the length is a small compile-time
/// constant (matching the legacy emitter's small-memcpy lowering).
fn mir_mem_builtin(name: &str) -> bool {
    matches!(
        name,
        "memcpy"
            | "__builtin_memcpy"
            | "__builtin_memcpy_inline"
            | "memset"
            | "__builtin_memset"
            | "__builtin_memset_inline"
    )
}

fn cpu_builtin_string_arg(op: &Operand) -> Option<String> {
    let Operand::Str(bytes, _) = op else {
        return None;
    };
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

fn const_int_operand(op: &Operand) -> Option<i64> {
    match op {
        Operand::Int(v) | Operand::IntTy(v, _) => i64::try_from(*v).ok(),
        _ => None,
    }
}

fn mir_mem_inline_size(args: &[Operand]) -> Option<i64> {
    if args.len() < 3 {
        return None;
    }
    let n = const_int_operand(&args[2])?;
    if n >= 0 {
        Some(n)
    } else {
        None
    }
}

impl<'a> Lowerer<'a> {
    fn lower_inline_memory_call(
        &mut self,
        dst: Option<Reg>,
        name: &str,
        args: &[Operand],
        ret_ty: &Type,
        span: &Span,
    ) -> Option<()> {
        let n = mir_mem_inline_size(args)?;
        let ptr_sc = Scalar {
            is_bool: false,
            is_float: false,
            width: 8,
            signed: false,
        };
        let dst_val = self.lower_operand_value(&args[0], Some(ptr_sc), span)?;
        let dst_reg = match dst_val {
            Value::Reg(r) => r,
            Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
        };
        if n > 32 {
            let mut inputs: Vec<InlineAsmOperand> = Vec::new();
            let mut push_input = |lw: &mut Self, value: Value, constraint: &str, width: u8| {
                let slot = lw.asm_store_value_slot(value, width, span);
                inputs.push(InlineAsmOperand {
                    constraint: constraint.to_string(),
                    name: None,
                    kind: InlineAsmKind::Gp,
                    slot,
                    init_slot: None,
                    init_addr_slot: None,
                    imm: None,
                    mem_addr: None,
                    width,
                    is_float: false,
                    signed: false,
                    is_output: false,
                });
            };
            let template =
                if matches!(name, "memcpy" | "__builtin_memcpy" | "__builtin_memcpy_inline") {
                    let src_val = self.lower_operand_value(&args[1], Some(ptr_sc), span)?;
                    let src_val = self.coerce_value(src_val, &args[1], ptr_sc, span);
                    let src_reg = match src_val {
                        Value::Reg(r) => r,
                        Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
                    };
                    push_input(self, Value::Reg(dst_reg), "D", 8);
                    push_input(self, Value::Reg(src_reg), "S", 8);
                    push_input(self, Value::Imm(n), "c", 8);
                    if self.sets_direction {
                        "cld\n\trep movsb"
                    } else {
                        "rep movsb"
                    }
                } else {
                    let int_sc = Scalar {
                        is_bool: false,
                        is_float: false,
                        width: 4,
                        signed: true,
                    };
                    let val = self.lower_operand_value(&args[1], Some(int_sc), span)?;
                    let val = self.coerce_value(val, &args[1], int_sc, span);
                    push_input(self, Value::Reg(dst_reg), "D", 8);
                    push_input(self, Value::Imm(n), "c", 8);
                    push_input(self, val, "a", 1);
                    if self.sets_direction {
                        "cld\n\trep stosb"
                    } else {
                        "rep stosb"
                    }
                };
            self.emit(
                MirInstKind::InlineAsm(Box::new(MirInlineAsm {
                    asm_str: template.to_string(),
                    outputs: Vec::new(),
                    inputs,
                    clobbers: vec!["memory".to_string()],
                    goto_labels: Vec::new(),
                    volatile: false,
                    frame_base: self.frame_base,
                    src_line: span.line,
                })),
                span,
            );
            if let Some(d) = dst {
                let w = scalar_of(ret_ty).map(|s| s.width.max(4)).unwrap_or(8);
                self.emit(
                    MirInstKind::Mov {
                        dst: d,
                        src: Value::Reg(dst_reg),
                        width: w,
                    },
                    span,
                );
            }
            return Some(());
        }
        if matches!(name, "memcpy" | "__builtin_memcpy" | "__builtin_memcpy_inline") {
            let src_val = self.lower_operand_value(&args[1], Some(ptr_sc), span)?;
            let src_reg = match src_val {
                Value::Reg(r) => r,
                Value::Imm(x) => self.materialize_imm(x, ptr_sc, span),
            };
            if n > 0 {
                let tmp = self.tmp_reg(RegClass::Gp, 8);
                let mut off = 0i64;
                let mut rem = n;
                for w in [8i64, 4, 2, 1] {
                    while rem >= w {
                        self.emit(
                            MirInstKind::Load {
                                dst: tmp,
                                base: src_reg,
                                index: None,
                                disp: off,
                                width: w as u8,
                                signed: false,
                                volatile: false,
                            },
                            span,
                        );
                        self.emit(
                            MirInstKind::Store {
                                base: dst_reg,
                                index: None,
                                disp: off,
                                src: Value::Reg(tmp),
                                width: w as u8,
                                volatile: false,
                            },
                            span,
                        );
                        off += w;
                        rem -= w;
                    }
                }
            }
        } else {
            // memset: build the repeated-byte pattern in a temp register (or
            // constants for a constant fill byte), then store 8/4/2/1 chunks.
            let int_sc = Scalar {
                is_bool: false,
                is_float: false,
                width: 4,
                signed: true,
            };
            let val = self.lower_operand_value(&args[1], Some(int_sc), span)?;
            let val = self.coerce_value(val, &args[1], int_sc, span);
            let imm_pat = match &val {
                Value::Imm(c) => {
                    let b = *c as u8 as u64;
                    Some((
                        b.wrapping_mul(0x0101_0101_0101_0101) as i64,
                        b.wrapping_mul(0x0101_0101) as i64,
                        b.wrapping_mul(0x0101) as i64,
                        b as i64,
                    ))
                },
                _ => None,
            };
            if n > 0 {
                let pat_reg: Option<Reg> = if imm_pat.is_none() {
                    let r = match val {
                        Value::Reg(r) => r,
                        _ => return None,
                    };
                    let byte = self.tmp_reg(RegClass::Gp, 1);
                    self.emit(
                        MirInstKind::Convert {
                            dst: byte,
                            src: Value::Reg(r),
                            from: CvtType {
                                width: 4,
                                signed: true,
                                is_float: false,
                            },
                            to: CvtType {
                                width: 1,
                                signed: false,
                                is_float: false,
                            },
                        },
                        span,
                    );
                    let pat = self.tmp_reg(RegClass::Gp, 8);
                    self.emit(
                        MirInstKind::Mov {
                            dst: pat,
                            src: Value::Reg(byte),
                            width: 4,
                        },
                        span,
                    );
                    self.emit(
                        MirInstKind::Imul {
                            dst: pat,
                            src: Value::Imm(0x0101_0101_0101_0101),
                            width: 8,
                        },
                        span,
                    );
                    Some(pat)
                } else {
                    None
                };
                let mut off = 0i64;
                let mut rem = n;
                for w in [8i64, 4, 2, 1] {
                    while rem >= w {
                        let src = if let Some(pat) = pat_reg {
                            Value::Reg(pat)
                        } else {
                            let (p8, p4, p2, p1) = imm_pat.unwrap_or((0, 0, 0, 0));
                            Value::Imm(match w {
                                8 => p8,
                                4 => p4,
                                2 => p2,
                                _ => p1,
                            })
                        };
                        self.emit(
                            MirInstKind::Store {
                                base: dst_reg,
                                index: None,
                                disp: off,
                                src,
                                width: w as u8,
                                volatile: false,
                            },
                            span,
                        );
                        off += w;
                        rem -= w;
                    }
                }
            }
        }
        if let Some(d) = dst {
            let w = scalar_of(ret_ty).map(|s| s.width.max(4)).unwrap_or(8);
            self.emit(
                MirInstKind::Mov {
                    dst: d,
                    src: Value::Reg(dst_reg),
                    width: w,
                },
                span,
            );
        }
        Some(())
    }
}

/// Cheap AST-level admission shared by the MIR entry point (before building
/// SSA) and the lowering body.  Returns a stable reason string on rejection.
fn mir_inline_math_call(name: &str) -> bool {
    matches!(
        name,
        "__builtin_sqrt"
            | "__builtin_sqrtf"
            | "sqrt"
            | "sqrtf"
            | "__builtin_fabs"
            | "__builtin_fabsf"
            | "fabs"
            | "fabsf"
            | "__builtin_floor"
            | "__builtin_floorf"
            | "floor"
            | "floorf"
            | "__builtin_ceil"
            | "__builtin_ceilf"
            | "ceil"
            | "ceilf"
            | "__builtin_trunc"
            | "__builtin_truncf"
            | "trunc"
            | "truncf"
            | "__builtin_round"
            | "__builtin_roundf"
            | "round"
            | "roundf"
            | "__builtin_fmin"
            | "__builtin_fminf"
            | "fmin"
            | "fminf"
            | "__builtin_fmax"
            | "__builtin_fmaxf"
            | "fmax"
            | "fmaxf"
    )
}

fn mir_builtin_supported(name: &str) -> bool {
    matches!(
        name,
        "__builtin_bswap16"
            | "__builtin_bswap32"
            | "__builtin_bswap64"
            | "__builtin_bswap128"
            | "__builtin_expect"
            | "__builtin_expect_with_probability"
            | "__builtin_constant_p"
            | "__builtin_object_size"
            | "__builtin_dynamic_object_size"
            | "__builtin_extract_return_addr"
            | "__builtin_frame_address"
            | "__builtin_return_address"
            | "__builtin_alloca"
            | "alloca"
            | "__builtin_alloca_uninitialized"
            | "__builtin_ffs"
            | "__builtin_ffsl"
            | "__builtin_ffsll"
            | "__builtin_isdigit"
            | "__builtin_cpu_init"
            | "__builtin_cpu_supports"
            | "__builtin_cpu_is"
            | "__builtin_setjmp"
            | "__builtin_longjmp"
            | "__atomic_load_n"
            | "__atomic_store_n"
            | "__sync_synchronize"
            | "__builtin_clz"
            | "__builtin_clzl"
            | "__builtin_clzll"
            | "__builtin_ctz"
            | "__builtin_ctzl"
            | "__builtin_ctzll"
            | "__builtin_add_overflow"
            | "__builtin_sub_overflow"
            | "__builtin_mul_overflow"
            | "__builtin_overflow_p"
            | "__builtin_add_overflow_p"
            | "__builtin_sub_overflow_p"
            | "__builtin_shl_overflow"
            | "__builtin_shr_overflow"
            | "__builtin_addc"
            | "__builtin_subc"
            | "__builtin_fabs"
            | "__builtin_fabsf"
            | "__builtin_ceil"
            | "__builtin_ceilf"
            | "__builtin_floor"
            | "__builtin_floorf"
            | "__builtin_trunc"
            | "__builtin_truncf"
            | "__builtin_round"
            | "__builtin_roundf"
            | "__builtin_sqrt"
            | "__builtin_sqrtf"
            | "__builtin_fmin"
            | "__builtin_fminf"
            | "__builtin_fmax"
            | "__builtin_fmaxf"
            | "__builtin_inf"
            | "__builtin_inff"
            | "__builtin_infl"
            | "__builtin_inff16"
            | "__builtin_inff32x"
            | "__builtin_inff64x"
            | "__builtin_inff128"
            | "__builtin_huge_val"
            | "__builtin_huge_valf"
            | "__builtin_huge_vall"
            | "__builtin_huge_valf16"
            | "__builtin_huge_valf32x"
            | "__builtin_huge_valf64x"
            | "__builtin_huge_valf128"
            | "__builtin_va_start"
            | "__builtin_c23_va_start"
            | "__builtin_va_end"
            | "__builtin_va_copy"
            | "__builtin_prefetch"
            | "__builtin_is_constant_evaluated"
            | "__builtin_assume_aligned"
            | "__builtin_preserve_access_index"
            | "__builtin_speculation_safe_value"
            | "__builtin_unwind_init"
            | "__builtin___clear_cache"
            | "__builtin_clear_cache"
            | "__builtin_trap"
            | "__builtin_debugtrap"
            | "__builtin_unreachable"
            | "__builtin_nan"
            | "__builtin_nanf"
            | "__builtin_nanl"
            | "__builtin_nans"
            | "__builtin_nansf"
            | "__builtin_nansl"
            | "__builtin_nansf128"
            | "__builtin_clrsb"
            | "__builtin_clrsbl"
            | "__builtin_clrsbll"
            | "__builtin_popcount"
            | "__builtin_popcountl"
            | "__builtin_popcountll"
            | "__builtin_parity"
            | "__builtin_parityl"
            | "__builtin_parityll"
            | "__builtin_isfinite"
            | "__builtin_isfinitef"
            | "__builtin_isfinitel"
            | "__builtin_isfinitef128"
            | "__builtin_roundevenf128"
            | "__builtin_roundevenf128x"
            | "__builtin_rotateleft8"
            | "__builtin_rotateleft16"
            | "__builtin_rotateleft32"
            | "__builtin_rotateleft64"
            | "__builtin_rotateright8"
            | "__builtin_rotateright16"
            | "__builtin_rotateright32"
            | "__builtin_rotateright64"
            | "__builtin_abs"
            | "__builtin_labs"
            | "__builtin_llabs"
            | "__builtin_isnan"
            | "__builtin_isnanf"
            | "__builtin_isnanl"
            | "__builtin_isnanf128"
            | "__builtin_isinf"
            | "__builtin_isinff"
            | "__builtin_isinfl"
            | "__builtin_isinf_sign"
            | "__builtin_isinf_signf"
            | "__builtin_isinf_signl"
            | "__builtin_signbit"
            | "__builtin_signbitf"
            | "__builtin_signbitl"
            | "__builtin_nonzero_p"
            | "__builtin_memcpy"
            | "__builtin_memset"
            | "fegetround"
            | "fesetround"
            | "feclearexcept"
            | "feraiseexcept"
            | "fetestexcept"
            | "__sync_fetch_and_add"
            | "__sync_fetch_and_sub"
            | "__sync_fetch_and_or"
            | "__sync_fetch_and_and"
            | "__sync_fetch_and_xor"
            | "__sync_fetch_and_nand"
            | "__sync_add_and_fetch"
            | "__sync_sub_and_fetch"
            | "__sync_or_and_fetch"
            | "__sync_and_and_fetch"
            | "__sync_xor_and_fetch"
            | "__sync_nand_and_fetch"
            | "__sync_bool_compare_and_swap"
            | "__sync_val_compare_and_swap"
            | "__sync_lock_test_and_set"
            | "__sync_lock_release"
            | "__builtin_dcc_this_cpu_read"
            | "__builtin_dcc_this_cpu_write"
            | "__builtin_dcc_this_cpu_add"
            | "__builtin_shuffle"
            | "__builtin_apply_args"
            | "__builtin_apply"
            | "__builtin_return"
    ) || mir_forward_builtin(name).is_some()
        || mir_mem_builtin(name)
        || crate::libm_builtins::int_math_runtime(name).is_some()
}

fn mir_forward_builtin(name: &str) -> Option<String> {
    if let Some(sym) = crate::libm_builtins::libm_symbol(name) {
        if matches!(
            crate::libm_builtins::result_type(name),
            Some(Type::Float)
                | Some(Type::Double)
                | Some(Type::LongDouble)
                | Some(Type::Complex(_))
                | Some(Type::Imaginary(_))
        ) {
            return Some(sym);
        }
    }
    const FORWARD: &[&str] = &[
        "__builtin_log",
        "__builtin_logf",
        "__builtin_logl",
        "__builtin_exp",
        "__builtin_expf",
        "__builtin_expl",
        "__builtin_sin",
        "__builtin_sinf",
        "__builtin_sinl",
        "__builtin_cos",
        "__builtin_cosf",
        "__builtin_cosl",
        "__builtin_tan",
        "__builtin_tanf",
        "__builtin_tanl",
        "__builtin_asin",
        "__builtin_asinf",
        "__builtin_asinl",
        "__builtin_acos",
        "__builtin_acosf",
        "__builtin_acosl",
        "__builtin_atan",
        "__builtin_atanf",
        "__builtin_atanl",
        "__builtin_cproj",
        "__builtin_atan2",
        "__builtin_atan2f",
        "__builtin_atan2l",
        "__builtin_pow",
        "__builtin_powf",
        "__builtin_powl",
        "__builtin_sqrt",
        "__builtin_sqrtf",
        "__builtin_sqrtl",
        "__builtin_roundeven",
        "__builtin_roundevenf",
        "__builtin_roundevenl",
        "__builtin_memmove",
        "__builtin_mempcpy",
        "__builtin_stpcpy",
        "__builtin_strcmp",
        "__builtin_strncmp",
        "__builtin_strcasecmp",
        "__builtin_strncasecmp",
        "__builtin_strcpy",
        "__builtin_strncpy",
        "__builtin_strcat",
        "__builtin_strncat",
        "__builtin_strchr",
        "__builtin_strrchr",
        "__builtin_strstr",
        "__builtin_strlen",
        "__builtin_strnlen",
        "__builtin_strspn",
        "__builtin_strcspn",
        "__builtin_strcasestr",
        "__builtin_wcslen",
        "__builtin_wcscpy",
        "__builtin_wcsncpy",
        "__builtin_wcscat",
        "__builtin_wcsncat",
        "__builtin_wcscmp",
        "__builtin_wcsncmp",
        "__builtin_wcschr",
        "__builtin_wcsrchr",
        "__builtin_wmemcpy",
        "__builtin_wmemmove",
        "__builtin_wmemset",
        "__builtin_wmemcmp",
        "__builtin_isdigit",
        "__builtin_ffsl",
        "__builtin_ffsll",
        "__builtin_imaxabs",
        "__builtin_memcmp",
        "__builtin___memcpy_chk",
        "__builtin_sprintf",
        "__builtin_snprintf",
        "__builtin_abort",
    ];
    if FORWARD.contains(&name) {
        Some(name.strip_prefix("__builtin_")?.to_string())
    } else {
        None
    }
}

fn static_init_ok(init: &Option<Expr>) -> bool {
    fn init_item_ok(it: &crate::ast::InitItem) -> bool {
        match it {
            crate::ast::InitItem::Expr(e) => expr_ok(e),
            crate::ast::InitItem::Designated { designator, value } => {
                designator_ok(designator) && expr_ok(value)
            },
        }
    }
    fn designator_ok(d: &crate::ast::Designator) -> bool {
        match d {
            crate::ast::Designator::Field(_) => true,
            crate::ast::Designator::Index(e) | crate::ast::Designator::Range(e, _) => expr_ok(e),
            crate::ast::Designator::Chain(list) => list.iter().all(designator_ok),
        }
    }
    fn expr_ok(e: &Expr) -> bool {
        match e {
            Expr::String { .. }
            | Expr::Int { .. }
            | Expr::Char { .. }
            | Expr::Float { .. }
            | Expr::ComplexLit { .. }
            | Expr::ComplexIntLit { .. }
            | Expr::LabelAddr { .. } => true,
            Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                inits.iter().all(init_item_ok)
            },
            Expr::AddrOf { e, .. } => match e.as_ref() {
                Expr::Ident { .. } | Expr::LabelAddr { .. } => true,
                other => expr_ok(other),
            },
            Expr::Ident { ty, .. } => {
                matches!(ty, Type::Func(..) | Type::Array(..) | Type::Struct(..) | Type::Union(..))
                    || crate::const_eval::is_constant(e)
            },
            Expr::Cast { e, .. }
            | Expr::Unary { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. } => expr_ok(e),
            Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => expr_ok(l) && expr_ok(r),
            Expr::Cond {
                cond, then_, else_, ..
            } => expr_ok(cond) && expr_ok(then_) && expr_ok(else_),
            Expr::Call { .. } => false,
            Expr::SizeofTy { .. } | Expr::AlignofTy { .. } | Expr::Offsetof { .. } => true,
            Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => expr_ok(e),
            _ => crate::const_eval::is_constant(e),
        }
    }
    match init {
        None => true,
        Some(e) => expr_ok(e),
    }
}

/// Rewrite static-local declarations and their references in a private MIR
/// AST clone into the mangled file-scope symbol names already registered by
/// the object emitter.  Returns false when a static local needs a runtime
/// initializer (left to the legacy AST emitter for now).
pub(crate) fn rewrite_static_locals(f: &mut FuncDecl, sigs: &ProgramSigs) -> bool {
    let fname = f.name.name.as_str().to_string();
    let Some(entries) = sigs.static_locals.get(&fname) else {
        return true;
    };
    if entries.is_empty() {
        return true;
    }
    let runtime = &sigs.runtime_init_static_locals;
    fn lookup(scopes: &[HashMap<String, Option<String>>], name: &str) -> Option<String> {
        for scope in scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return v.clone();
            }
        }
        None
    }
    fn rewrite_expr(
        e: &mut Expr,
        scopes: &mut Vec<HashMap<String, Option<String>>>,
        entries: &[(String, String, u32, u32)],
        runtime: &HashSet<String>,
    ) -> bool {
        match e {
            Expr::Ident { name, .. } => {
                if let Some(mangled) = lookup(scopes, name.name.as_str()) {
                    name.name = crate::symbol::Sym::intern(&mangled);
                }
                true
            },
            Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } | Expr::Assign { l, r, .. } => {
                rewrite_expr(l, scopes, entries, runtime)
                    && rewrite_expr(r, scopes, entries, runtime)
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::AddrOf { e, .. }
            | Expr::Deref { e, .. }
            | Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. }
            | Expr::SizeofExpr { e, .. }
            | Expr::AlignofExpr { e, .. }
            | Expr::VaArg { ap: e, .. } => rewrite_expr(e, scopes, entries, runtime),
            Expr::Call { callee, args, .. } => {
                rewrite_expr(callee, scopes, entries, runtime)
                    && args
                        .iter_mut()
                        .all(|a| rewrite_expr(a, scopes, entries, runtime))
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                rewrite_expr(cond, scopes, entries, runtime)
                    && rewrite_expr(then_, scopes, entries, runtime)
                    && rewrite_expr(else_, scopes, entries, runtime)
            },
            Expr::Index { arr, idx, .. } => {
                rewrite_expr(arr, scopes, entries, runtime)
                    && rewrite_expr(idx, scopes, entries, runtime)
            },
            Expr::Member { expr, .. } => rewrite_expr(expr, scopes, entries, runtime),
            Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => inits
                .iter_mut()
                .all(|it| rewrite_init_item(it, scopes, entries, runtime)),
            Expr::StmtExpr { block, .. } => rewrite_block(block, scopes, entries, runtime),
            Expr::AsmExpr { data, .. } => {
                data.outputs
                    .iter_mut()
                    .all(|e| rewrite_expr(e, scopes, entries, runtime))
                    && data
                        .inputs
                        .iter_mut()
                        .all(|e| rewrite_expr(e, scopes, entries, runtime))
            },
            _ => true,
        }
    }
    fn rewrite_designator(
        d: &mut crate::ast::Designator,
        scopes: &mut Vec<HashMap<String, Option<String>>>,
        entries: &[(String, String, u32, u32)],
        runtime: &HashSet<String>,
    ) -> bool {
        match d {
            crate::ast::Designator::Field(_) => true,
            crate::ast::Designator::Index(e) | crate::ast::Designator::Range(e, _) => {
                rewrite_expr(e, scopes, entries, runtime)
            },
            crate::ast::Designator::Chain(list) => list
                .iter_mut()
                .all(|x| rewrite_designator(x, scopes, entries, runtime)),
        }
    }
    fn rewrite_init_item(
        it: &mut crate::ast::InitItem,
        scopes: &mut Vec<HashMap<String, Option<String>>>,
        entries: &[(String, String, u32, u32)],
        runtime: &HashSet<String>,
    ) -> bool {
        match it {
            crate::ast::InitItem::Expr(e) => rewrite_expr(e, scopes, entries, runtime),
            crate::ast::InitItem::Designated { designator, value } => {
                rewrite_designator(designator, scopes, entries, runtime)
                    && rewrite_expr(value, scopes, entries, runtime)
            },
        }
    }
    fn find_static(
        v: &crate::ast::VarDecl,
        entries: &[(String, String, u32, u32)],
    ) -> Option<String> {
        let line = v.name.span.line;
        let col = v.name.span.col;
        entries
            .iter()
            .find(|(src, _, l, c)| src == v.name.name.as_str() && *l == line && *c == col)
            .or_else(|| {
                let mut same = entries
                    .iter()
                    .filter(|(src, ..)| src == v.name.name.as_str());
                let first = same.next()?;
                if same.next().is_none() {
                    Some(first)
                } else {
                    None
                }
            })
            .map(|(_, mangled, ..)| mangled.clone())
    }
    fn rewrite_block(
        b: &mut crate::ast::Block,
        scopes: &mut Vec<HashMap<String, Option<String>>>,
        entries: &[(String, String, u32, u32)],
        runtime: &HashSet<String>,
    ) -> bool {
        scopes.push(HashMap::new());
        let items = std::mem::take(&mut b.items);
        let mut out = Vec::with_capacity(items.len());
        let mut ok = true;
        for mut item in items {
            match &mut item {
                crate::ast::BlockItem::Decl(crate::ast::Decl::Var(v)) => {
                    if v.is_static {
                        let Some(mangled) = find_static(v, entries) else {
                            ok = false;
                            break;
                        };
                        if runtime.contains(mangled.as_str()) {
                            let name = v.name.name.to_string();
                            scopes
                                .last_mut()
                                .unwrap()
                                .insert(name, Some(mangled.clone()));
                            if let Some(init_expr) = v.init.as_mut() {
                                if !rewrite_expr(init_expr, scopes, entries, runtime) {
                                    ok = false;
                                    break;
                                }
                                let lty = v.ty.clone();
                                let lhs = Expr::Ident {
                                    name: crate::ast::Ident {
                                        name: mangled.into(),
                                        span: v.name.span.clone(),
                                    },
                                    span: v.name.span.clone(),
                                    ty: lty.clone(),
                                };
                                let rhs = v.init.take().unwrap();
                                let assign = Expr::Assign {
                                    op: crate::ast::BinOp::Add,
                                    l: Box::new(lhs),
                                    r: Box::new(rhs),
                                    span: v.span.clone(),
                                    ty: lty,
                                };
                                out.push(crate::ast::BlockItem::Stmt(crate::ast::Stmt::Expr {
                                    e: assign,
                                    span: v.span.clone(),
                                }));
                            }
                            continue;
                        }
                        if !static_init_ok(&v.init) {
                            ok = false;
                            break;
                        }
                        scopes
                            .last_mut()
                            .unwrap()
                            .insert(v.name.name.as_str().to_string(), Some(mangled));
                        continue;
                    }
                    if let Some(init) = v.init.as_mut() {
                        if !rewrite_expr(init, scopes, entries, runtime) {
                            ok = false;
                            break;
                        }
                    }
                    scopes
                        .last_mut()
                        .unwrap()
                        .insert(v.name.name.as_str().to_string(), None);
                    out.push(item);
                },
                crate::ast::BlockItem::Decl(crate::ast::Decl::Func(f)) => {
                    if f.body.is_some() {
                        ok = false;
                        break;
                    }
                    out.push(item);
                },
                crate::ast::BlockItem::Stmt(s) => {
                    if !rewrite_stmt(s, scopes, entries, runtime) {
                        ok = false;
                        break;
                    }
                    out.push(item);
                },
                crate::ast::BlockItem::Decl(_) => out.push(item),
            }
        }
        scopes.pop();
        b.items = out;
        ok
    }
    fn rewrite_stmt(
        s: &mut crate::ast::Stmt,
        scopes: &mut Vec<HashMap<String, Option<String>>>,
        entries: &[(String, String, u32, u32)],
        runtime: &HashSet<String>,
    ) -> bool {
        match s {
            crate::ast::Stmt::Expr { e, .. } => rewrite_expr(e, scopes, entries, runtime),
            crate::ast::Stmt::Return { val, .. } => val
                .as_mut()
                .is_none_or(|e| rewrite_expr(e, scopes, entries, runtime)),
            crate::ast::Stmt::If {
                cond, then_, else_, ..
            } => {
                rewrite_expr(cond, scopes, entries, runtime)
                    && rewrite_stmt(then_, scopes, entries, runtime)
                    && else_
                        .as_mut()
                        .is_none_or(|e| rewrite_stmt(e, scopes, entries, runtime))
            },
            crate::ast::Stmt::While { cond, body, .. } => {
                rewrite_expr(cond, scopes, entries, runtime)
                    && rewrite_stmt(body, scopes, entries, runtime)
            },
            crate::ast::Stmt::Do { body, cond, .. } => {
                rewrite_stmt(body, scopes, entries, runtime)
                    && rewrite_expr(cond, scopes, entries, runtime)
            },
            crate::ast::Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                scopes.push(HashMap::new());
                let ok = init
                    .as_mut()
                    .is_none_or(|s| rewrite_stmt(s, scopes, entries, runtime))
                    && cond
                        .as_mut()
                        .is_none_or(|e| rewrite_expr(e, scopes, entries, runtime))
                    && step
                        .as_mut()
                        .is_none_or(|e| rewrite_expr(e, scopes, entries, runtime))
                    && rewrite_stmt(body, scopes, entries, runtime);
                scopes.pop();
                ok
            },
            crate::ast::Stmt::Block { b, .. } => rewrite_block(b, scopes, entries, runtime),
            crate::ast::Stmt::Break { .. }
            | crate::ast::Stmt::Continue { .. }
            | crate::ast::Stmt::Goto { .. }
            | crate::ast::Stmt::Fallthrough { .. } => true,
            crate::ast::Stmt::GotoIndirect { expr, .. } => {
                rewrite_expr(expr, scopes, entries, runtime)
            },
            crate::ast::Stmt::Label { stmt, .. } => rewrite_stmt(stmt, scopes, entries, runtime),
            crate::ast::Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                scopes.push(HashMap::new());
                let mut ok = rewrite_expr(expr, scopes, entries, runtime);
                if ok {
                    ok = prelude.iter_mut().all(|it| match it {
                        crate::ast::BlockItem::Stmt(s) => rewrite_stmt(s, scopes, entries, runtime),
                        crate::ast::BlockItem::Decl(crate::ast::Decl::Var(v)) => {
                            if let Some(init) = v.init.as_mut() {
                                if !rewrite_expr(init, scopes, entries, runtime) {
                                    return false;
                                }
                            }
                            scopes
                                .last_mut()
                                .unwrap()
                                .insert(v.name.name.as_str().to_string(), None);
                            true
                        },
                        _ => true,
                    });
                }
                if ok {
                    ok = cases.iter_mut().all(|c| {
                        let val_ok = c
                            .val
                            .as_mut()
                            .is_none_or(|e| rewrite_expr(e, scopes, entries, runtime))
                            && c.range_end
                                .as_mut()
                                .is_none_or(|e| rewrite_expr(e, scopes, entries, runtime));
                        val_ok && rewrite_block(&mut c.body, scopes, entries, runtime)
                    });
                }
                scopes.pop();
                ok
            },
            crate::ast::Stmt::AsmGoto { .. }
            | crate::ast::Stmt::Invoke { .. }
            | crate::ast::Stmt::EhLandingPad { .. } => false,
        }
    }
    let ok = {
        let mut scopes: Vec<HashMap<String, Option<String>>> = vec![HashMap::new()];
        for p in &f.params {
            if let Some(n) = &p.name {
                scopes[0].insert(n.name.as_str().to_string(), None);
            }
        }
        match f.body.as_mut() {
            Some(body) => rewrite_block(body, &mut scopes, entries, runtime),
            None => true,
        }
    };
    ok
}

/// Granular MIR admission diagnostics.  Returns the first unsupported AST
/// feature in deterministic traversal order.
pub(crate) fn body_first_reject(b: &crate::ast::Block) -> Option<&'static str> {
    use crate::ast::{BlockItem, Decl, Expr, Stmt};
    fn ty_bad(t: &Type) -> bool {
        t.has_vla() || type_unsupported_leaf(t)
    }
    fn call_special(e: &Expr) -> Option<&'static str> {
        if let Expr::Ident { name, .. } = e {
            let n = name.name.as_str();
            if (n.starts_with("__builtin_")
                || n.starts_with("__atomic_")
                || n.starts_with("__sync_"))
                && !mir_builtin_supported(n)
            {
                if std::env::var_os("DCC_MIR_DIAG").is_some() {
                    eprintln!("MIRDIAG reject underscore-call: {}", n);
                }
                return Some("underscore-call");
            }
            const SPECIAL: &[&str] = &[
                "copysign",
                "copysignf",
                "copysignl",
                "sqrt",
                "sqrtf",
                "sqrtl",
                "fabs",
                "fabsf",
                "fabsl",
                "fmin",
                "fminf",
                "fmax",
                "fmaxf",
                "floor",
                "floorf",
                "ceil",
                "ceilf",
                "trunc",
                "truncf",
                "round",
                "roundf",
                "roundeven",
                "nearbyint",
                "nearbyintf",
                "fma",
                "fmaf",
                "fmod",
                "fmodf",
                "remainder",
                "remainderf",
                "ldexp",
                "frexp",
                "modf",
                "ilogb",
                "logb",
                "scalbn",
                "scalbnf",
                "nextafter",
                "nextafterf",
            ];
            if SPECIAL.contains(&n) && !mir_inline_math_call(n) {
                return Some("special-call");
            }
        }
        None
    }
    fn expr_bad(e: &Expr) -> Option<&'static str> {
        match e {
            Expr::AsmExpr { .. } => None,
            Expr::Call {
                callee, args, ty, ..
            } => {
                if let Some(r) = call_special(callee) {
                    return Some(r);
                }
                if type_unsupported_leaf(ty) {
                    return Some("unsupported-call-type");
                }

                expr_bad(callee).or_else(|| {
                    args.iter().find_map(|a| {
                        let at = a.ty();
                        if type_unsupported_leaf(&at) {
                            return Some("unsupported-arg-type");
                        }
                        expr_bad(a)
                    })
                })
            },
            Expr::Assign { l, r, ty, .. } => {
                let lt = l.ty();
                let rt = r.ty();
                if type_unsupported_leaf(&lt)
                    || type_unsupported_leaf(&rt)
                    || type_unsupported_leaf(ty)
                {
                    return Some("unsupported-assign-type");
                }
                // Aggregate assignments and array-decayed values are lowered
                // through MIR's aggregate copy path (or rejected by SSA
                // lowering when the shape is unsupported).  Do not reject them
                // here: `p = "text"` alone was excluded by the old array check.
                expr_bad(l).or_else(|| expr_bad(r))
            },
            Expr::Binop { op, l, r, ty, .. } => {
                if type_unsupported_leaf(&l.ty())
                    || type_unsupported_leaf(&r.ty())
                    || type_unsupported_leaf(ty)
                {
                    return Some("unsupported-binop-type");
                }
                let agg_copy_shape = *op == BinOp::Add
                    && type_aggregate_value(&l.ty())
                    && matches!(r.as_ref(), Expr::Int { v: 0, .. });
                let special_binop =
                    matches!(l.ty(), Type::Vector(..) | Type::Complex(_) | Type::Imaginary(_))
                        || matches!(
                            r.ty(),
                            Type::Vector(..) | Type::Complex(_) | Type::Imaginary(_)
                        );
                if (type_aggregate_value(&l.ty()) || type_aggregate_value(&r.ty()))
                    && !agg_copy_shape
                    && !special_binop
                {
                    return Some("aggregate-binop");
                }
                expr_bad(l).or_else(|| expr_bad(r))
            },
            Expr::Unary { e, ty, .. } => {
                if type_unsupported_leaf(&e.ty()) || type_unsupported_leaf(ty) {
                    return Some("unsupported-unary-type");
                }
                if (type_aggregate_value(&e.ty()) || type_aggregate_value(ty))
                    && !matches!(e.ty(), Type::Vector(..) | Type::Complex(_) | Type::Imaginary(_))
                    && !matches!(ty, Type::Vector(..) | Type::Complex(_) | Type::Imaginary(_))
                {
                    if std::env::var_os("DCC_MIR_DIAG").is_some() {
                        eprintln!(
                            "MIRDIAG reject aggregate-unary op_ty={:?} operand_ty={:?}",
                            ty,
                            e.ty()
                        );
                    }
                    return Some("aggregate-unary");
                }
                expr_bad(e)
            },
            Expr::Cast { e, ty, .. } => {
                if type_unsupported_leaf(&e.ty()) || type_unsupported_leaf(ty) {
                    return Some("unsupported-unary-type");
                }
                if (type_aggregate_value(&e.ty()) || type_aggregate_value(ty))
                    && !matches!(e.ty(), Type::Vector(..) | Type::Complex(_) | Type::Imaginary(_))
                    && !matches!(ty, Type::Vector(..) | Type::Complex(_) | Type::Imaginary(_))
                {
                    // `(void)struct_expr` is just a discarded value; a no-op
                    // cast between identical aggregate types is a copy.
                    if matches!(ty, Type::Void)
                        || (type_aggregate_value(&e.ty())
                            && type_aggregate_value(ty)
                            && e.ty() == *ty)
                    {
                        return expr_bad(e);
                    }
                    if std::env::var_os("DCC_MIR_DIAG").is_some() {
                        eprintln!(
                            "MIRDIAG reject aggregate-unary op_ty={:?} operand_ty={:?}",
                            ty,
                            e.ty()
                        );
                    }
                    return Some("aggregate-unary");
                }
                expr_bad(e)
            },
            Expr::AddrOf { e, .. } | Expr::Deref { e, .. } => expr_bad(e),
            Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. } => expr_bad(e),
            Expr::Cond {
                cond,
                then_,
                else_,
                ty,
                ..
            } => {
                if type_unsupported_leaf(ty) {
                    return Some("unsupported-cond-type");
                }
                expr_bad(cond)
                    .or_else(|| expr_bad(then_))
                    .or_else(|| expr_bad(else_))
            },
            Expr::Comma { l, r, ty, .. } => {
                if type_unsupported_leaf(ty) {
                    return Some("unsupported-comma-type");
                }
                expr_bad(l).or_else(|| expr_bad(r))
            },
            Expr::Index { arr, idx, ty, .. } => {
                if type_unsupported_leaf(&arr.ty())
                    || type_unsupported_leaf(&idx.ty())
                    || type_unsupported_leaf(ty)
                {
                    return Some("unsupported-index-type");
                }
                expr_bad(arr).or_else(|| expr_bad(idx))
            },
            Expr::Member { expr, ty, .. } => {
                if type_unsupported_leaf(&expr.ty()) || type_unsupported_leaf(ty) {
                    return Some("unsupported-member-type");
                }
                expr_bad(expr)
            },
            Expr::StmtExpr { block, .. } => block_bad(block),
            _ => None,
        }
    }
    fn stmt_bad(s: &Stmt) -> Option<&'static str> {
        match s {
            Stmt::Expr { e, .. } => expr_bad(e),
            Stmt::Return { val, .. } => val.as_ref().and_then(|e| {
                if type_unsupported_leaf(&e.ty()) {
                    return Some("unsupported-return-type");
                }
                expr_bad(e)
            }),
            Stmt::If {
                cond, then_, else_, ..
            } => expr_bad(cond)
                .or_else(|| stmt_bad(then_))
                .or_else(|| else_.as_ref().and_then(|e| stmt_bad(e))),
            Stmt::While { cond, body, .. } => expr_bad(cond).or_else(|| stmt_bad(body)),
            Stmt::Do { body, cond, .. } => stmt_bad(body).or_else(|| expr_bad(cond)),
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => init
                .as_ref()
                .and_then(|s| stmt_bad(s))
                .or_else(|| cond.as_ref().and_then(|e| expr_bad(e)))
                .or_else(|| step.as_ref().and_then(|e| expr_bad(e)))
                .or_else(|| stmt_bad(body)),
            Stmt::Block { b, .. } => block_bad(b),
            Stmt::Label { stmt, .. } => stmt_bad(stmt),
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => expr_bad(expr)
                .or_else(|| prelude.iter().find_map(item_bad))
                .or_else(|| cases.iter().find_map(|c| block_bad(&c.body))),
            Stmt::Goto { .. } => None,
            Stmt::GotoIndirect { .. } => None,
            Stmt::Invoke { .. } => Some("invoke"),
            Stmt::EhLandingPad { .. } => Some("eh-landing-pad"),
            _ => None,
        }
    }
    fn item_bad(it: &BlockItem) -> Option<&'static str> {
        match it {
            BlockItem::Decl(Decl::Func(df)) => {
                if df.body.is_some() {
                    Some("nested-func")
                } else {
                    None
                }
            },
            BlockItem::Decl(Decl::Var(v)) => {
                if ty_bad(&v.ty) {
                    if std::env::var_os("DCC_MIR_DIAG").is_some() {
                        eprintln!("MIRDIAG local-type reject var={} ty={:?}", v.name.name, v.ty);
                    }
                    return Some(if v.ty.has_vla() {
                        "vla"
                    } else {
                        "unsupported-local-type"
                    });
                }
                if v.register_name.is_some() && v.home.is_none() {
                    return Some("register-asm");
                }
                if v.is_static {
                    return None;
                }
                v.init.as_ref().and_then(expr_bad)
            },
            BlockItem::Decl(Decl::StructDef(sd)) | BlockItem::Decl(Decl::UnionDef(sd)) => {
                sd.fields.iter().find_map(|f| {
                    if ty_bad(&f.ty) {
                        Some(if f.ty.has_vla() {
                            "vla"
                        } else {
                            "unsupported-field-type"
                        })
                    } else {
                        None
                    }
                })
            },
            BlockItem::Decl(_) => None,
            BlockItem::Stmt(s) => stmt_bad(s),
        }
    }
    fn block_bad(b: &crate::ast::Block) -> Option<&'static str> {
        b.items.iter().find_map(item_bad)
    }
    block_bad(b)
}

pub(crate) fn function_early_reject(f: &FuncDecl) -> Option<&'static str> {
    if f.body.is_none() {
        return Some("no-body");
    }
    if f.is_nested {
        return Some("nested-func");
    }
    if f.alias_name.is_some() {
        return Some("alias");
    }
    if f.ifunc_resolver.is_some() {
        return Some("ifunc-resolver");
    }
    if !f.target_clones.is_empty() {
        return Some("target-clones");
    }
    if type_unsupported_leaf(&f.ret_ty) {
        if std::env::var_os("DCC_MIR_DIAG").is_some() {
            eprintln!("MIRDIAG reject ret-type fn={} ty={:?}", f.name.name, f.ret_ty);
        }
        return Some("ret-type");
    }
    for p in &f.params {
        let pt = &p.ty;
        if type_unsupported_leaf(pt) || matches!(pt, Type::Array(..)) {
            if std::env::var_os("DCC_MIR_DIAG").is_some() {
                eprintln!("MIRDIAG reject param-type fn={} ty={:?}", f.name.name, pt);
            }
            return Some("param-type");
        }
    }
    let body = f.body.as_ref()?;
    if let Some(reason) = body_first_reject(body) {
        return Some(reason);
    }
    None
}

pub(crate) fn body_has_nested_loop_or_continue(b: &crate::ast::Block) -> bool {
    use crate::ast::{BlockItem, Decl, Stmt};
    fn block(b: &crate::ast::Block, depth: u32) -> bool {
        b.items.iter().any(|it| match it {
            BlockItem::Stmt(s) => stmt(s, depth),
            BlockItem::Decl(Decl::Var(_)) => false,
            _ => false,
        })
    }
    fn stmt(s: &Stmt, depth: u32) -> bool {
        match s {
            Stmt::Continue { .. } => true,
            Stmt::If { then_, else_, .. } => {
                stmt(then_, depth) || else_.as_ref().is_some_and(|e| stmt(e, depth))
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => depth > 0 || stmt(body, depth + 1),
            Stmt::For { init, body, .. } => {
                depth > 0 || init.as_ref().is_some_and(|i| stmt(i, depth)) || stmt(body, depth + 1)
            },
            Stmt::Block { b, .. } => block(b, depth),
            Stmt::Label { stmt: inner, .. } => stmt(inner, depth),
            Stmt::Switch { cases, prelude, .. } => {
                prelude.iter().any(|it| match it {
                    BlockItem::Stmt(s) => stmt(s, depth),
                    _ => false,
                }) || cases.iter().any(|c| block(&c.body, depth))
            },
            Stmt::Invoke { call, .. } => stmt(call, depth),
            _ => false,
        }
    }
    block(b, 0)
}

/// Remove unreachable statements following a statement-level noreturn call
/// (`abort(); link_failure();`).  Labels are function-scoped and reset the
/// dead state because a `goto` may legally jump into that code.
pub(crate) fn prune_noreturn_dead_code(f: &mut FuncDecl) {
    use crate::ast::{BlockItem, Stmt};
    fn stmt_contains_label(stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Label { .. } => true,
            Stmt::Block { b, .. } => b.items.iter().any(item_contains_label),
            Stmt::If { then_, else_, .. } => {
                stmt_contains_label(then_) || else_.as_ref().is_some_and(|e| stmt_contains_label(e))
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => stmt_contains_label(body),
            Stmt::For { body, .. } => stmt_contains_label(body),
            Stmt::Switch { cases, prelude, .. } => {
                prelude.iter().any(item_contains_label)
                    || cases
                        .iter()
                        .any(|c| c.body.items.iter().any(item_contains_label))
            },
            Stmt::Invoke { call, .. } => stmt_contains_label(call),
            _ => false,
        }
    }
    fn item_contains_label(it: &BlockItem) -> bool {
        matches!(it, BlockItem::Stmt(s) if stmt_contains_label(s))
    }
    fn prune_block(b: &mut crate::ast::Block) {
        let mut out = Vec::with_capacity(b.items.len());
        let mut dead = false;
        for mut it in std::mem::take(&mut b.items) {
            if dead && !item_contains_label(&it) {
                continue;
            }
            if dead {
                dead = false;
            }
            prune_item(&mut it);
            let is_noreturn_stmt = matches!(
                &it,
                BlockItem::Stmt(Stmt::Expr { e, .. })
                    if crate::semantics::call_is_noreturn(e)
            );
            out.push(it);
            if is_noreturn_stmt {
                dead = true;
            }
        }
        b.items = out;
    }
    fn prune_stmt(s: &mut Stmt) {
        match s {
            Stmt::Block { b, .. } => prune_block(b),
            Stmt::If { then_, else_, .. } => {
                prune_stmt(then_);
                if let Some(e) = else_.as_mut() {
                    prune_stmt(e);
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                prune_stmt(body)
            },
            Stmt::Label { stmt, .. } => prune_stmt(stmt),
            Stmt::Switch { cases, prelude, .. } => {
                for it in prelude.iter_mut() {
                    prune_item(it);
                }
                for c in cases.iter_mut() {
                    prune_block(&mut c.body);
                }
            },
            Stmt::Expr {
                e: crate::ast::Expr::StmtExpr { block, .. },
                ..
            } => prune_block(block),
            _ => {},
        }
    }
    fn prune_item(it: &mut BlockItem) {
        if let BlockItem::Stmt(s) = it {
            prune_stmt(s);
        }
    }
    if let Some(body) = f.body.as_mut() {
        prune_block(body);
    }
}

/// Lower one SSA function to MIR.  Returns `None` when the function uses a
/// construct not yet covered by the MIR backend.
pub(crate) fn lower_function(
    f: &FuncDecl,
    ssa: &SsaFunction,
    sigs: &ProgramSigs,
    frame_pointer: bool,
) -> Option<MirFunction> {
    debug_assert!(function_early_reject(f).is_none());
    let _ = f.body.as_ref()?;
    let params: Vec<Type> = f.params.iter().map(|p| p.ty.clone()).collect();
    let mut mir =
        MirFunction::new(f.name.name.to_string(), f.ret_ty.clone(), params, f.is_variadic);
    mir.is_noreturn = f.is_noreturn;
    mir.is_naked = f.is_naked;
    mir.is_hot = f.is_hot;
    mir.is_cold = f.is_cold;
    let mut order: Vec<String> = ssa
        .block_order
        .iter()
        .filter(|n| ssa.blocks.contains_key(n.as_str()))
        .cloned()
        .collect();
    {
        let mut rest: Vec<String> = ssa
            .blocks
            .keys()
            .filter(|n| !ssa.block_order.contains(n))
            .cloned()
            .collect();
        rest.sort();
        order.extend(rest);
    }
    let mut name_to_id = HashMap::new();
    for (i, name) in order.iter().enumerate() {
        let id = i as u32;
        let label = format!(".Lmir_{}_{}", sanitize(&ssa.name), i);
        mir.blocks.push(MirBlock::new(id, name.clone(), label));
        name_to_id.insert(name.clone(), id);
    }
    mir.entry = *name_to_id.get(&ssa.entry)?;

    let mut param_types = HashMap::new();
    for p in &f.params {
        if let Some(n) = &p.name {
            param_types.insert(n.name.to_string(), p.ty.clone());
            mir.debug_vars.push((n.name.to_string(), p.ty.clone()));
        }
    }
    // debug_vars keeps source declaration order for locals.
    let mut local_order: Vec<String> = ssa.original_locals.iter().cloned().collect();
    for name in &local_order {
        if let Some(ty) = ssa.local_types.get(name) {
            if !mir.debug_vars.iter().any(|(n, _)| n == name) {
                mir.debug_vars.push((name.clone(), ty.clone()));
            }
        }
    }
    if mir.debug_vars.is_empty() {
        local_order.clear();
    }

    let mut reachable: HashSet<String> = HashSet::new();
    {
        let mut stack = vec![ssa.entry.clone()];
        while let Some(bname) = stack.pop() {
            if !reachable.insert(bname.clone()) {
                continue;
            }
            if let Some(bb) = ssa.blocks.get(&bname) {
                for succ in crate::ssa::term_succs_pub(&bb.term) {
                    stack.push(succ);
                }
            }
        }
    }
    let mut lw = Lowerer {
        mir,
        f,
        ssa,
        func_names: &sigs.func_names,
        defined_funcs: &sigs.defined_funcs,
        global_names: &sigs.global_names,
        volatile_globals: &sigs.volatile_globals,
        func_params: &sigs.func_params,
        struct_defs: &sigs.struct_defs,
        reachable: &reachable,
        local_slots: HashMap::new(),
        param_types,
        vregs: HashMap::new(),
        cur_block: 0,
        next_edge: 0,
        va_reg_save_slot: None,
        va_named_gp: 0,
        va_named_xmm: 0,
        va_overflow_disp: 0,
        frame_base: frame_base_gp_num(frame_pointer),
        sret_ptr: None,
        early_return: None,
        stop_block: false,
        sets_direction: f
            .body
            .as_ref()
            .is_some_and(|b| crate::ast_asm::collect_asm_facts(b).sets_direction),
    };

    // Pre-allocate stack slots for aggregate locals and address-taken objects
    // in deterministic source declaration order (HashMap iteration order must
    // never leak into frame offsets).
    let mut ordered_names: Vec<String> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    for name in &local_order {
        if lw.ssa.local_types.contains_key(name) && seen_names.insert(name.clone()) {
            ordered_names.push(name.clone());
        }
    }
    let mut rest_names: Vec<String> = lw
        .ssa
        .local_types
        .keys()
        .filter(|n| !seen_names.contains(*n))
        .cloned()
        .collect();
    rest_names.sort();
    ordered_names.extend(rest_names);
    let mut required: HashSet<String> = HashSet::new();
    for name in &ordered_names {
        if lw.ssa.local_types.get(name).is_some_and(aggregate_ty) {
            required.insert(name.clone());
        }
    }
    for bname in &order {
        let Some(bb) = lw.ssa.blocks.get(bname) else {
            continue;
        };
        for inst in &bb.insts {
            if let InstKind::AddrOf { base } = &inst.kind {
                if lw.is_local_name(base) {
                    required.insert(base.clone());
                }
            }
            // Aggregate local operands need a backing slot even without AddrOf.
            let mut note_op = |op: &Operand| {
                if let Operand::Var(v) = op {
                    if aggregate_ty(&v.ty) && lw.is_local_name(&v.base) {
                        required.insert(v.base.clone());
                    }
                }
            };
            match &inst.kind {
                InstKind::Bin { l, r, .. } => {
                    note_op(l);
                    note_op(r);
                },
                InstKind::Un { e, .. } | InstKind::Cast { e, .. } => note_op(e),
                InstKind::Load { e, .. } => note_op(e),
                InstKind::Store { e, src, .. } => {
                    note_op(e);
                    note_op(src);
                },
                InstKind::IndexLoad { arr, idx, .. } => {
                    note_op(arr);
                    note_op(idx);
                },
                InstKind::IndexStore { arr, idx, src, .. } => {
                    note_op(arr);
                    note_op(idx);
                    note_op(src);
                },
                InstKind::IndexAddr { arr, idx, .. } => {
                    note_op(arr);
                    note_op(idx);
                },
                InstKind::MemberLoad { obj, .. } => note_op(obj),
                InstKind::MemberStore { obj, src, .. } => {
                    note_op(obj);
                    note_op(src);
                },
                InstKind::MemberAddr { obj, .. } => note_op(obj),
                InstKind::Select { cond, then_, else_ } => {
                    note_op(cond);
                    note_op(then_);
                    note_op(else_);
                },
                InstKind::Call { callee, args, .. } => {
                    note_op(callee);
                    for a in args {
                        note_op(a);
                    }
                },
                _ => {},
            }
        }
        if let Terminator::Ret {
            val: Some(Operand::Var(v)),
        } = &bb.term
        {
            if aggregate_ty(&v.ty) && lw.is_local_name(&v.base) {
                required.insert(v.base.clone());
            }
        }
    }
    let mut extra_required: Vec<String> = required
        .iter()
        .filter(|n| !seen_names.contains(*n))
        .cloned()
        .collect();
    extra_required.sort();
    ordered_names.extend(extra_required);
    for name in ordered_names {
        if !required.contains(&name) {
            continue;
        }
        if let Some(ty) = lw.local_type(&name) {
            lw.local_slot_for_ty(&name, &ty);
        }
    }

    // Emit parameter setup at the beginning of the entry block.
    let entry_id = lw.mir.entry;
    lw.cur_block = entry_id;
    let mut gp_idx = 0usize;
    let mut xmm_idx = 0usize;
    let mut stack_off = if frame_pointer { 24i64 } else { 16i64 };
    let arg_gp = gp_arg_regs();
    if crate::codegen::x86_64::Codegen::needs_memory_return(&f.ret_ty) {
        let sret = lw.tmp_reg(RegClass::Gp, 8);
        lw.emit(
            MirInstKind::Mov {
                dst: sret,
                src: Value::Reg(Reg::Phys(PhysReg::gp(arg_gp[0]))),
                width: 8,
            },
            &Span::point("<mir>", 0, 0),
        );
        lw.sret_ptr = Some(sret);
        gp_idx = 1;
    }
    if f.is_variadic {
        let va_span = Span::point("<mir>", 0, 0);
        let slot = lw
            .mir
            .new_stack_slot(176, 8, Some("__va_reg_save".to_string()));
        lw.va_reg_save_slot = Some(slot);
        let addr = lw.frame_addr(slot, &va_span);
        for (i, r) in arg_gp.iter().enumerate() {
            lw.emit(
                MirInstKind::Store {
                    base: addr,
                    index: None,
                    disp: (i as i64) * 8,
                    src: Value::Reg(Reg::Phys(PhysReg::gp(*r))),
                    width: 8,
                    volatile: false,
                },
                &va_span,
            );
        }
        for i in 0..8u8 {
            lw.emit(
                MirInstKind::Store {
                    base: addr,
                    index: None,
                    disp: 48 + (i as i64) * 16,
                    src: Value::Reg(Reg::Phys(PhysReg::xmm(i))),
                    width: 16,
                    volatile: false,
                },
                &va_span,
            );
        }
    }
    let params_clone: Vec<SsaVar> = lw.ssa.params.clone();
    for p in &params_clone {
        if aggregate_ty(&p.ty) || is_128_ty(&p.ty) {
            let size = p.ty.size() as i64;
            let classes = crate::codegen::x86_64::Codegen::abi_classes(&p.ty);
            let force_mem = crate::codegen::x86_64::Codegen::aggregate_forces_memory(
                &classes,
                arg_gp.len().saturating_sub(gp_idx),
                8usize.saturating_sub(xmm_idx),
            );
            let slot = lw.local_slot_for_ty(&p.base, &p.ty)?;
            let dst_addr = lw.frame_addr(slot, &p.span);
            if force_mem {
                let align = p.ty.align().max(8) as i64;
                let base_off = if frame_pointer { 24 } else { 16 };
                let rel = stack_off - base_off;
                stack_off = base_off + ((rel + align - 1) / align) * align;
                if size > 0 {
                    lw.copy_aggregate_between(
                        dst_addr,
                        0,
                        Reg::Phys(PhysReg::gp(lw.frame_base)),
                        stack_off,
                        size,
                        &p.span,
                    );
                }
                stack_off += ((size + 7) / 8) * 8;
                continue;
            }
            let mut k = 0usize;
            while k < classes.len() {
                let disp = (k as i64) * 8;
                let rem = (size - disp).clamp(0, 8) as u8;
                if rem == 0 {
                    k += 1;
                    continue;
                }
                match classes[k] {
                    AbiClass::Integer => {
                        if gp_idx >= arg_gp.len() {
                            return None;
                        }
                        let greg = Reg::Phys(PhysReg::gp(arg_gp[gp_idx]));
                        gp_idx += 1;
                        lw.store_gp_reg_to_mem(greg, dst_addr, disp, rem, &p.span)?;
                        k += 1;
                    },
                    AbiClass::Sse => {
                        if xmm_idx >= 8 {
                            return None;
                        }
                        let xreg = Reg::Phys(PhysReg::xmm(xmm_idx as u8));
                        xmm_idx += 1;
                        let mut up = 0usize;
                        while k + 1 + up < classes.len() && classes[k + 1 + up] == AbiClass::SseUp {
                            up += 1;
                        }
                        let total = (rem as i64 + (up as i64) * 8).min(size - disp).min(16) as u8;
                        lw.store_xmm_reg_to_mem_span(xreg, dst_addr, disp, total, &p.span)?;
                        k += 1 + up;
                    },
                    AbiClass::SseUp | AbiClass::NoClass => {
                        k += 1;
                    },
                    _ => return None,
                }
            }
            continue;
        }
        let sc = match scalar_of(&p.ty) {
            Some(sc) => sc,
            None => {
                if std::env::var_os("DCC_MIR_DIAG").is_some() {
                    eprintln!("MIRDIAG lower param scalar failed fn={} ty={:?}", lw.ssa.name, p.ty);
                }
                return None;
            },
        };
        if sc.is_float {
            if xmm_idx < 8 {
                let dst = lw.vreg_for_var(p)?;
                lw.emit(
                    MirInstKind::Mov {
                        dst,
                        src: Value::Reg(Reg::Phys(PhysReg::xmm(xmm_idx as u8))),
                        width: sc.width,
                    },
                    &p.span,
                );
                xmm_idx += 1;
            } else {
                let dst = lw.vreg_for_var(p)?;
                lw.emit(
                    MirInstKind::Load {
                        dst,
                        base: Reg::Phys(PhysReg::gp(lw.frame_base)),
                        index: None,
                        disp: stack_off,
                        width: sc.width,
                        signed: false,
                        volatile: false,
                    },
                    &p.span,
                );
                stack_off += 8;
            }
        } else if gp_idx < arg_gp.len() {
            let dst = lw.vreg_for_var(p)?;
            lw.emit(
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(Reg::Phys(PhysReg::gp(arg_gp[gp_idx]))),
                    width: 8,
                },
                &p.span,
            );
            gp_idx += 1;
        } else {
            let dst = lw.vreg_for_var(p)?;
            lw.emit(
                MirInstKind::Load {
                    dst,
                    base: Reg::Phys(PhysReg::gp(lw.frame_base)),
                    index: None,
                    disp: stack_off,
                    width: sc.width,
                    signed: sc.signed,
                    volatile: false,
                },
                &p.span,
            );
            stack_off += 8;
        }
        let pv = lw.vreg_for_var(p)?;
        if sc.is_bool {
            lw.emit(
                MirInstKind::CmpSet {
                    dst: pv,
                    lhs: Value::Reg(pv),
                    rhs: Value::Imm(0),
                    width: 1,
                    signed: false,
                    is_float: false,
                    cc: Cc::Ne,
                },
                &p.span,
            );
        }
        // Address-taken parameters must also be materialised in their slot.
        if let Some(&slot) = lw.local_slots.get(&Lowerer::local_slot_key(&p.base, &p.ty)) {
            let src = pv;
            let addr = lw.frame_addr(slot, &p.span);
            lw.emit(
                MirInstKind::Store {
                    base: addr,
                    index: None,
                    disp: 0,
                    src: Value::Reg(src),
                    width: sc.width,
                    volatile: false,
                },
                &p.span,
            );
        }
    }

    lw.va_named_gp = gp_idx.min(arg_gp.len()) as u32;
    lw.va_named_xmm = xmm_idx.min(8) as u32;
    lw.va_overflow_disp = stack_off;

    // Lower normal instructions block by block in deterministic order.
    for name in &order {
        let bb = ssa.blocks.get(name)?;
        let id = *name_to_id.get(name)?;
        lw.cur_block = id;
        for inst in &bb.insts {
            if lw.lower_inst(inst).is_none() {
                if std::env::var_os("DCC_MIR_DIAG").is_some() {
                    eprintln!(
                        "MIRDIAG lower failed fn={} kind={:.240}",
                        lw.ssa.name,
                        format!("{:?}", inst.kind)
                    );
                }
                return None;
            }
            if lw.stop_block {
                lw.stop_block = false;
                break;
            }
        }
    }

    if lw.lower_phis_and_terms().is_none() {
        if std::env::var_os("DCC_MIR_DIAG").is_some() {
            eprintln!("MIRDIAG lower phis/terms failed fn={}", lw.ssa.name);
        }
        return None;
    }
    Some(lw.mir)
}

fn type_unsupported_leaf(t: &Type) -> bool {
    match t {
        Type::Atomic(_) | Type::Fract | Type::Accum | Type::BitInt { .. } => true,
        Type::Vector(elem, _) | Type::Complex(elem) | Type::Imaginary(elem) => {
            type_unsupported_leaf(&elem.base)
        },
        Type::Array(elem, _) => type_unsupported_leaf(&elem.base),
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            fields.iter().any(|f| type_unsupported_leaf(&f.ty))
        },
        Type::Func(ret, params) => {
            type_unsupported_leaf(&ret.base)
                || params.iter().any(|p| type_unsupported_leaf(&p.base))
        },
        _ => false,
    }
}

fn type_aggregate_value(t: &Type) -> bool {
    matches!(
        t,
        Type::Struct(..)
            | Type::Union(..)
            | Type::Complex(_)
            | Type::Imaginary(_)
            | Type::Vector(_, _)
    )
}

fn body_has_nested_func_or_vla(b: &crate::ast::Block) -> bool {
    use crate::ast::{BlockItem, Decl, Expr, Stmt};
    fn ty_bad(t: &Type) -> bool {
        t.has_vla() || type_unsupported_leaf(t)
    }
    fn call_name_bad(e: &Expr) -> bool {
        if let Expr::Ident { name, .. } = e {
            let n = name.name.as_str();
            if n.starts_with('_') {
                return true;
            }
            // Functions with dedicated AST-emitter lowering / inline
            // semantics (fenv, scalar math builtins, atomic helpers).
            const SPECIAL: &[&str] = &[
                "fesetround",
                "fegetround",
                "feclearexcept",
                "feraiseexcept",
                "fetestexcept",
                "fegetenv",
                "fesetenv",
                "feholdexcept",
                "feupdateenv",
                "copysign",
                "copysignf",
                "copysignl",
                "sqrt",
                "sqrtf",
                "sqrtl",
                "fabs",
                "fabsf",
                "fabsl",
                "fmin",
                "fminf",
                "fmax",
                "fmaxf",
                "floor",
                "floorf",
                "ceil",
                "ceilf",
                "trunc",
                "truncf",
                "round",
                "roundf",
                "roundeven",
                "nearbyint",
                "nearbyintf",
                "fma",
                "fmaf",
                "fmod",
                "fmodf",
                "remainder",
                "remainderf",
                "ldexp",
                "frexp",
                "modf",
                "ilogb",
                "logb",
                "scalbn",
                "scalbnf",
                "nextafter",
                "nextafterf",
            ];
            if SPECIAL.contains(&n) {
                return true;
            }
        }
        false
    }
    fn expr_bad(e: &Expr) -> bool {
        match e {
            Expr::AsmExpr { data, .. } => {
                data.outputs.iter().any(expr_bad) || data.inputs.iter().any(expr_bad)
            },
            Expr::CompoundLit { .. } | Expr::InitList { .. } => true,
            Expr::Call {
                callee, args, ty, ..
            } => {
                if call_name_bad(callee) || type_unsupported_leaf(ty) || type_aggregate_value(ty) {
                    return true;
                }

                expr_bad(callee)
                    || args.iter().any(|a| {
                        let at = a.ty();
                        type_unsupported_leaf(&at)
                            || matches!(
                                at,
                                Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Complex(_)
                                    | Type::Vector(_, _)
                            )
                            || expr_bad(a)
                    })
            },
            Expr::Assign { l, r, ty, .. } => {
                let lt = l.ty();
                let rt = r.ty();
                type_unsupported_leaf(&lt)
                    || type_unsupported_leaf(&rt)
                    || type_unsupported_leaf(ty)
                    || type_aggregate_value(&lt)
                    || type_aggregate_value(&rt)
                    || matches!(lt, Type::Array(..))
                    || matches!(rt, Type::Array(..))
                    || expr_bad(l)
                    || expr_bad(r)
            },
            Expr::Binop { l, r, ty, .. } => {
                let lt = l.ty();
                let rt = r.ty();
                type_unsupported_leaf(&lt)
                    || type_unsupported_leaf(&rt)
                    || type_unsupported_leaf(ty)
                    || type_aggregate_value(&lt)
                    || type_aggregate_value(&rt)
                    || expr_bad(l)
                    || expr_bad(r)
            },
            Expr::Unary { e, ty, .. } | Expr::Cast { e, ty, .. } => {
                type_unsupported_leaf(&e.ty())
                    || type_unsupported_leaf(ty)
                    || type_aggregate_value(&e.ty())
                    || type_aggregate_value(ty)
                    || expr_bad(e)
            },
            Expr::AddrOf { e, .. } | Expr::Deref { e, .. } => expr_bad(e),
            Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. } => expr_bad(e),
            Expr::Cond {
                cond,
                then_,
                else_,
                ty,
                ..
            } => {
                type_unsupported_leaf(ty)
                    || type_aggregate_value(ty)
                    || expr_bad(cond)
                    || expr_bad(then_)
                    || expr_bad(else_)
            },
            Expr::Comma { l, r, ty, .. } => {
                type_unsupported_leaf(ty) || type_aggregate_value(ty) || expr_bad(l) || expr_bad(r)
            },
            Expr::Index { arr, idx, ty, .. } => {
                type_unsupported_leaf(&arr.ty())
                    || type_unsupported_leaf(&idx.ty())
                    || type_unsupported_leaf(ty)
                    || expr_bad(arr)
                    || expr_bad(idx)
            },
            Expr::Member { expr, ty, .. } => {
                type_unsupported_leaf(&expr.ty())
                    || type_unsupported_leaf(ty)
                    || type_aggregate_value(ty)
                    || expr_bad(expr)
            },
            Expr::StmtExpr { block, .. } => block_bad(block),
            _ => false,
        }
    }
    fn stmt_bad(s: &Stmt) -> bool {
        match s {
            Stmt::Expr { e, .. } => expr_bad(e),
            Stmt::Return { val, .. } => val.as_ref().is_some_and(|e| {
                type_unsupported_leaf(&e.ty()) || type_aggregate_value(&e.ty()) || expr_bad(e)
            }),
            Stmt::If {
                cond, then_, else_, ..
            } => expr_bad(cond) || stmt_bad(then_) || else_.as_ref().is_some_and(|e| stmt_bad(e)),
            Stmt::While { cond, body, .. } => expr_bad(cond) || stmt_bad(body),
            Stmt::Do { body, cond, .. } => stmt_bad(body) || expr_bad(cond),
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                init.as_ref().is_some_and(|s| stmt_bad(s))
                    || cond.as_ref().is_some_and(|e| expr_bad(e))
                    || step.as_ref().is_some_and(|e| expr_bad(e))
                    || stmt_bad(body)
            },
            Stmt::Block { b, .. } => block_bad(b),
            Stmt::Label { stmt, .. } => stmt_bad(stmt),
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                expr_bad(expr)
                    || prelude.iter().any(item_bad)
                    || cases.iter().any(|c| block_bad(&c.body))
            },
            Stmt::GotoIndirect { .. }
            | Stmt::Goto { .. }
            | Stmt::Label { .. }
            | Stmt::AsmGoto { .. }
            | Stmt::Invoke { .. }
            | Stmt::EhLandingPad { .. } => true,
            _ => false,
        }
    }
    fn item_bad(it: &BlockItem) -> bool {
        match it {
            BlockItem::Decl(Decl::Func(_)) => true,
            BlockItem::Decl(Decl::Var(v)) => {
                ty_bad(&v.ty)
                    || v.is_static
                    // Auto register homes from the legacy SSA allocator carry
                    // both `home` and a synthetic `register_name`; only a
                    // user-written `register asm` has no home yet and must be
                    // rejected (MIR strips auto homes before lowering).
                    || (v.register_name.is_some() && v.home.is_none())
                    || v.cleanup_fn.is_some()
                    || (type_aggregate_value(&v.ty) && v.init.is_some())
                    || (matches!(v.ty, Type::Array(..)) && v.init.is_some())
                    || v.init.as_ref().is_some_and(expr_bad)
            },
            BlockItem::Decl(Decl::StructDef(sd)) | BlockItem::Decl(Decl::UnionDef(sd)) => {
                sd.fields.iter().any(|f| ty_bad(&f.ty))
            },
            BlockItem::Decl(_) => false,
            BlockItem::Stmt(s) => stmt_bad(s),
        }
    }
    fn block_bad(b: &crate::ast::Block) -> bool {
        b.items.iter().any(item_bad)
    }
    block_bad(b)
}
