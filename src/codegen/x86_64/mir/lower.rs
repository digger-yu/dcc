// src/codegen/x86_64/mir/lower.rs - Lower SSA Function (and AST metadata) to MIR.
//
// The SSA IR is intentionally close to the C AST, so a good part of lowering
// is mapping its high-level memory/aggregate forms to explicit address
// arithmetic + scalar loads/stores.  Anything the MIR backend cannot represent
// faithfully returns `None`, which makes the caller fall back to the legacy
// AST emitter instead of silently miscompiling the function.

use std::collections::{HashMap, HashSet};

use crate::ast::{ArraySize, BinOp, FuncDecl, Program, QualType, TyBox, Type, UnOp};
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

fn aggregate_ty(ty: &Type) -> bool {
    matches!(ty, Type::Array(..) | Type::Struct(..) | Type::Union(..))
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

fn operand_is_untyped_int(op: &Operand) -> bool {
    matches!(op, Operand::Int(_) | Operand::Call(_) | Operand::Void)
}

fn field_layout(ty: &Type, field: &str) -> Option<(Type, i64, Option<u32>)> {
    let (fields, is_union) = match ty {
        Type::Struct(_, f, _, _, _) => (f, false),
        Type::Union(_, f, _, _, _) => (f, true),
        other => {
            let inner = match other {
                Type::Ptr(q) => &q.base,
                _ => return None,
            };
            return field_layout(inner, field);
        },
    };
    let (f, extra) = crate::ast::find_field(fields, field)?;
    let off = if is_union {
        extra as i64
    } else {
        (f.offset + extra) as i64
    };
    Some((f.ty.clone(), off, f.bit_width))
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

struct Lowerer<'a> {
    mir: MirFunction,
    f: &'a FuncDecl,
    ssa: &'a SsaFunction,
    func_names: &'a HashSet<String>,
    global_names: &'a HashSet<String>,
    func_params: &'a HashMap<String, Vec<Type>>,
    local_slots: HashMap<String, u32>,
    param_types: HashMap<String, Type>,
    vregs: HashMap<String, HashMap<u32, Reg>>,
    cur_block: u32,
    next_edge: u32,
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

    fn local_type(&self, name: &str) -> Option<Type> {
        self.ssa
            .local_types
            .get(name)
            .cloned()
            .or_else(|| self.param_types.get(name).cloned())
    }

    fn local_slot_for(&mut self, name: &str) -> Option<u32> {
        if let Some(&s) = self.local_slots.get(name) {
            return Some(s);
        }
        let ty = self.local_type(name)?;
        let size = ty.size().max(1) as i64;
        let align = ty.align().max(1).next_power_of_two() as u64;
        let slot = self.mir.new_stack_slot(size, align, Some(name.to_string()));
        self.local_slots.insert(name.to_string(), slot);
        self.mir.debug_slots.push((name.to_string(), ty, slot));
        Some(slot)
    }

    fn local_slot_for_ty(&mut self, name: &str, ty: &Type) -> Option<u32> {
        if let Some(&s) = self.local_slots.get(name) {
            return Some(s);
        }
        if !self.is_local_name(name) {
            return None;
        }
        let size = ty.size().max(1) as i64;
        let align = ty.align().max(1).next_power_of_two() as u64;
        let slot = self.mir.new_stack_slot(size, align, Some(name.to_string()));
        self.local_slots.insert(name.to_string(), slot);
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
        if self.is_local_name(base) {
            let slot = self.local_slot_for_ty(base, ty)?;
            Some(self.frame_addr(slot, span))
        } else {
            let is_f = type_is_function(ty, base, self.func_names) || matches!(ty, Type::Func(..));
            Some(self.sym_addr(base, is_f, span))
        }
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
        let expected = expected.filter(|s| !s.is_bool);
        match op {
            Operand::Var(v) => {
                if matches!(v.ty, Type::Array(_, _))
                    && (self.is_local_name(&v.base) || self.global_names.contains(&v.base))
                {
                    let base = v.base.clone();
                    let ty = v.ty.clone();
                    let r = self.object_addr_for_base(&base, &ty, span)?;
                    return Some(Value::Reg(r));
                }
                if scalar_of(&v.ty).is_some() {
                    if let Some(exp) = expected {
                        let own = scalar_of(&v.ty)?;
                        if own.is_float != exp.is_float
                            || (!own.is_float && !exp.is_float && own.width != exp.width)
                        {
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
                    Type::Array(_, _) | Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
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
                    .or_else(|| {
                        self.ssa
                            .const_int_tys
                            .get(v)
                            .and_then(|o| o.as_ref())
                            .and_then(scalar_of)
                    })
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
                let sc = scalar_of(ty).or(expected).unwrap_or(Scalar {
                    is_bool: false,
                    is_float: false,
                    width: 4,
                    signed: true,
                });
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
                let sc = scalar_of(ty)?;
                if !sc.is_float {
                    return None;
                }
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
                if matches!(ty, Type::Func(..)) || matches!(ty, Type::Array(_, _)) {
                    let r = self.sym_addr(name, matches!(ty, Type::Func(..)), span);
                    Some(Value::Reg(r))
                } else if matches!(ty, Type::Struct(..) | Type::Union(..)) {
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
                        return None;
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
        if let Some(sc) = scalar_of(ty) {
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
            return None;
        }
        if !from.is_float && !from.signed && from.width == 8 && to.is_float {
            return None;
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
            Operand::SymAddr(n, ty)
                if matches!(
                    ty,
                    Type::Array(..) | Type::Func(..) | Type::Struct(..) | Type::Union(..)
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
            Operand::SymAddr(_, ty) => Some(ty.clone()),
            Operand::FnAddr(_, ty) => Some(Type::Ptr(TyBox::new(QualType::new(ty.clone())))),
            _ => None,
        }
    }

    fn array_base_addr(&mut self, arr: &Operand, span: &Span) -> Option<Reg> {
        match arr {
            Operand::Var(v) if matches!(v.ty, Type::Array(_, _)) => {
                let base = v.base.clone();
                let ty = v.ty.clone();
                self.object_addr_for_base(&base, &ty, span)
            },
            Operand::SymAddr(n, Type::Array(..)) => Some(self.sym_addr(n, false, span)),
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
            Operand::Int(v) => self
                .ssa
                .const_int_tys
                .get(v)
                .and_then(|o| o.clone())
                .or_else(|| operand_type(op)),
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
        if let Some(fsc) = from {
            if (!fsc.is_float && !fsc.signed && fsc.width == 8 && to.is_float)
                || (fsc.is_float && !to.is_float && !to.signed && to.width == 8)
            {
                return None;
            }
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

    fn lower_call(
        &mut self,
        dst: Option<Reg>,
        callee: &Operand,
        args: &[Operand],
        ret_ty: &Type,
        span: &Span,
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
        let (direct, indirect) = if direct.is_none() && indirect.is_none() {
            (None, None)
        } else {
            (direct, indirect)
        };
        let param_tys: Option<Vec<Type>> = direct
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
            });
        let mut lowered = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            let declared = param_tys.as_ref().and_then(|ps| ps.get(i));
            let ty = match declared {
                Some(t) => t.clone(),
                None => {
                    // Variadic/unknown argument: default promotions.  For an
                    // untyped SSA integer literal recover its original type
                    // from the builder's constant-type table; if a folded
                    // literal no longer fits i32, promote it to long/ulong so
                    // it is neither truncated nor stored as a 4-byte stack
                    // argument.
                    let mut t = self.operand_type_hint(a).unwrap_or(Type::Int);
                    if let Operand::Int(v) = a {
                        if *v < i32::MIN as i128 || *v > i32::MAX as i128 {
                            t = if *v >= i64::MIN as i128 && *v <= i64::MAX as i128 {
                                Type::Long
                            } else {
                                Type::ULong
                            };
                        }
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
            };
            if aggregate_ty(&ty) {
                return None;
            }
            let sc = scalar_of(&ty)?;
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

    fn lower_inst(&mut self, inst: &Inst) -> Option<()> {
        let span = &inst.span;
        match &inst.kind {
            InstKind::Bin { op, l, r } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                let dest_sc = scalar_of(&dest.ty)?;
                let mut hint_l = self.operand_type_hint(l);
                let mut hint_r = self.operand_type_hint(r);
                if let Some((lt, rt)) = self.ssa.bin_operand_ty_var(dest) {
                    hint_l = Some(lt.clone());
                    hint_r = Some(rt.clone());
                }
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
                    } else if (!res_sc.is_float
                        && !dest_sc.is_float
                        && dest_sc.width < res_sc.width)
                        || res_sc.is_float != dest_sc.is_float
                        || (res_sc.is_float && dest_sc.is_float && res_sc.width != dest_sc.width)
                    {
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
                let dst = self.dest_vreg(dest)?;
                let ety = operand_type(e).unwrap_or_else(|| dest.ty.clone());
                let sc = scalar_of(&ety)?;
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
                            self.emit(
                                MirInstKind::FloatNeg {
                                    dst,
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
                }
            },
            InstKind::Cast { ty, e } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                self.lower_cast(dst, ty, e, span)
            },
            InstKind::AddrOf { base } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                if self.is_local_name(base) {
                    let ty = self.local_type(base).unwrap_or(Type::Int);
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
            InstKind::Load { e, ty, .. } => {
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
                    },
                    span,
                );
                Some(())
            },
            InstKind::Store { e, src, .. } => {
                let base = self.operand_as_address(e, span)?;
                let ty = Self::pointee_type_of_operand(e).unwrap_or(Type::Long);
                if aggregate_ty(&ty) {
                    return None;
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
                    },
                    span,
                );
                Some(())
            },
            InstKind::IndexLoad { arr, idx, ty, .. } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                if aggregate_ty(ty) {
                    return None;
                }
                let sc = scalar_of(ty)?;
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
                self.emit(
                    MirInstKind::Load {
                        dst,
                        base,
                        index,
                        disp,
                        width: sc.width,
                        signed: sc.signed,
                    },
                    span,
                );
                Some(())
            },
            InstKind::IndexStore {
                arr, idx, src, ty, ..
            } => {
                if aggregate_ty(ty) {
                    return None;
                }
                let sc = scalar_of(ty)?;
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
                let v = self.lower_operand_value(src, Some(sc), span)?;
                let v = self.coerce_value(v, src, sc, span);
                self.emit(
                    MirInstKind::Store {
                        base,
                        index,
                        disp,
                        src: v,
                        width: sc.width,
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
                ..
            } => {
                let dest = inst.dest.as_ref()?;
                let dst = self.dest_vreg(dest)?;
                if aggregate_ty(ty) {
                    return None;
                }
                let sc = scalar_of(ty)?;
                let base = self.member_base_addr(obj, obj_ty, *is_arrow, span)?;
                let sty = struct_of_member_ty(obj_ty, *is_arrow)?;
                let (fty, off, bits) = field_layout(&sty, field)?;
                if fty != Type::Void && scalar_of(&fty).is_none() && !aggregate_ty(&fty) {
                    return None;
                }
                if bits.is_some() {
                    return None;
                }
                if Self::disp_fits_i32(off) {
                    self.emit(
                        MirInstKind::Load {
                            dst,
                            base,
                            index: None,
                            disp: off,
                            width: sc.width,
                            signed: sc.signed,
                        },
                        span,
                    );
                } else {
                    let addr = self.add_reg_values(base, Value::Imm(off), span);
                    self.emit(
                        MirInstKind::Load {
                            dst,
                            base: addr,
                            index: None,
                            disp: 0,
                            width: sc.width,
                            signed: sc.signed,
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
                ..
            } => {
                if aggregate_ty(ty) {
                    return None;
                }
                let sc = scalar_of(ty)?;
                let base = self.member_base_addr(obj, obj_ty, *is_arrow, span)?;
                let sty = struct_of_member_ty(obj_ty, *is_arrow)?;
                let (_fty, off, bits) = field_layout(&sty, field)?;
                if bits.is_some() {
                    return None;
                }
                let (base, disp) = if Self::disp_fits_i32(off) {
                    (base, off)
                } else {
                    (self.add_reg_values(base, Value::Imm(off), span), 0)
                };
                let v = self.lower_operand_value(src, Some(sc), span)?;
                let v = self.coerce_value(v, src, sc, span);
                self.emit(
                    MirInstKind::Store {
                        base,
                        index: None,
                        disp,
                        src: v,
                        width: sc.width,
                    },
                    span,
                );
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
                let (_fty, off, bits) = field_layout(&sty, field)?;
                if bits.is_some() {
                    return None;
                }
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
                let c = self.lower_operand_value(cond, Some(c_sc), span)?;
                let cr = self.condition_reg(c, c_sc, span)?;
                let tv = self.lower_operand_value(then_, Some(sc), span)?;
                let ev = self.lower_operand_value(else_, Some(sc), span)?;
                self.emit(
                    MirInstKind::Select {
                        dst,
                        cond: cr,
                        then_: tv,
                        else_: ev,
                    },
                    span,
                );
                Some(())
            },
            InstKind::Call {
                callee,
                args,
                ret_ty,
            } => {
                let dst = match inst.dest.as_ref() {
                    Some(d) => Some(self.dest_vreg(d)?),
                    None => None,
                };
                self.lower_call(dst, callee, args, ret_ty, span)
            },
            InstKind::InlineAsm { .. }
            | InstKind::PreservedDecl { .. }
            | InstKind::VaArg { .. }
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
                if scalar_of(&phi.dest.ty).is_none() && !aggregate_ty(&phi.dest.ty) {
                    return None;
                }
                if scalar_of(&phi.dest.ty).is_some() {
                    self.vreg_for_var(&phi.dest)?;
                }
                for (src, _) in &phi.incoming {
                    if scalar_of(&src.ty).is_some() {
                        self.vreg_for_var(src)?;
                    } else {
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
                    let val = match val {
                        Some(v) => Some(self.lower_value_for_type(
                            &v,
                            &self.ssa.ret_ty.clone(),
                            &bb_span,
                        )?),
                        None => None,
                    };
                    self.mir.blocks[cur_id as usize].term = MirTerm::Ret {
                        val,
                        ret_ty: self.ssa.ret_ty.clone(),
                    };
                },
                Terminator::Unreachable => {
                    self.mir.blocks[cur_id as usize].term = MirTerm::Unreachable;
                },
                Terminator::Jump(t) => {
                    let tid = self.block_id_named(&t)?;
                    let copies = self.phi_copies_for(&t, &pred_name)?;
                    self.emit_parallel_copies(&copies, &bb_name);
                    self.mir.blocks[cur_id as usize].term = MirTerm::Jmp(tid);
                },
                Terminator::Branch { cond, t, f } => {
                    let sc = operand_type(&cond)
                        .and_then(|ty| scalar_of(&ty))
                        .unwrap_or(Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 4,
                            signed: true,
                        });
                    let cv = self.lower_operand_value(&cond, Some(sc), &bb_name_span(bb))?;
                    let (cond_reg, cond_width) = if sc.is_float {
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
                    };
                    let t_edge = if !self.phi_copies_for(&t, &pred_name)?.is_empty() {
                        Some(self.make_edge_block(&t, &pred_name, &bb_span)?)
                    } else {
                        None
                    };
                    let f_edge = if !self.phi_copies_for(&f, &pred_name)?.is_empty() {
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
                    let sc = operand_type(&idx)
                        .and_then(|ty| scalar_of(&ty))
                        .unwrap_or(Scalar {
                            is_bool: false,
                            is_float: false,
                            width: 4,
                            signed: true,
                        });
                    let iv = self.lower_operand_value(&idx, Some(sc), &bb_span)?;
                    let idx_reg = match iv {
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
                    // Build a compare/branch chain with edge blocks for phis.
                    let default_target = {
                        let copies = self.phi_copies_for(&default, &pred_name)?;
                        if copies.is_empty() {
                            self.block_id_named(&default)?
                        } else {
                            self.make_edge_block(&default, &pred_name, &bb_span)?
                        }
                    };
                    let mut entries: Vec<(i64, u32)> = Vec::new();
                    for (val, tgt) in values.iter().zip(targets.iter()) {
                        let copies = self.phi_copies_for(tgt, &pred_name)?;
                        let tid = if copies.is_empty() {
                            self.block_id_named(tgt)?
                        } else {
                            self.make_edge_block(tgt, &pred_name, &bb_span)?
                        };
                        entries.push((*val as i64, tid));
                    }
                    // Chain of fresh blocks ending in default.
                    let span = bb_span.clone();
                    let next = default_target;
                    // Build from end so earlier compares fall through to next.
                    let mut chain: Vec<(i64, u32)> = Vec::new();
                    for ent in entries.into_iter().rev() {
                        chain.push(ent);
                    }
                    chain.reverse();
                    // We need one continuation block for each check except the
                    // last fallthrough.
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
                        let cond = self.tmp_reg(RegClass::Gp, 4);
                        self.emit(
                            MirInstKind::CmpSet {
                                dst: cond,
                                lhs: Value::Reg(idx_reg),
                                rhs: Value::Imm(val),
                                width: sc.width,
                                signed: sc.signed,
                                is_float: false,
                                cc: Cc::E,
                            },
                            &span,
                        );
                        self.mir.blocks[check_block as usize].term = MirTerm::Branch {
                            cond,
                            width: sc.width.max(1),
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
                Terminator::Dispatch { .. } => return None,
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
        let bb = self.ssa.blocks.get(target)?;
        let mut out = Vec::new();
        for phi in &bb.phis {
            if aggregate_ty(&phi.dest.ty) {
                return None;
            }
            let dst = self.vreg_for_var(&phi.dest)?;
            let src = phi
                .incoming
                .iter()
                .find(|(_, p)| p == pred)
                .map(|(v, _)| v.clone())?;
            let sc = scalar_of(&src.ty)?;
            let val = if matches!(&src.ty, Type::Array(..) | Type::Struct(..) | Type::Union(..)) {
                return None;
            } else {
                Value::Reg(self.vreg_for_var(&src)?)
            };
            if dst != val.reg().unwrap_or(dst) {
                out.push((dst, val));
            }
            let _ = sc;
        }
        Some(out)
    }

    fn make_edge_block(&mut self, target: &str, pred: &str, span: &Span) -> Option<u32> {
        let copies = self.phi_copies_for(target, pred)?;
        let tid = self.block_id_named(target)?;
        let id = self.mir.blocks.len() as u32;
        let label = self.new_label();
        self.mir
            .blocks
            .push(MirBlock::new(id, format!("__edge_{}", id), label));
        let prev = self.cur_block;
        self.cur_block = id;
        self.emit_parallel_copies(&copies, &self.ssa.name.clone());
        self.mir.blocks[id as usize].term = MirTerm::Jmp(tid);
        self.cur_block = prev;
        let _ = span;
        Some(id)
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
                    self.emit(
                        MirInstKind::Mov {
                            dst: d,
                            src: s,
                            width: self.mir.vreg_width(d),
                        },
                        &span,
                    );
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
            self.emit(
                MirInstKind::Mov {
                    dst: tmp,
                    src: Value::Reg(d),
                    width,
                },
                &span,
            );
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
            self.emit(
                MirInstKind::Mov {
                    dst: d,
                    src: s,
                    width,
                },
                &span,
            );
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
    pub(crate) global_names: HashSet<String>,
    pub(crate) func_params: HashMap<String, Vec<Type>>,
}

impl ProgramSigs {
    pub(crate) fn build(prog: &Program) -> Self {
        let mut names = HashSet::new();
        let mut globals = HashSet::new();
        let mut params = HashMap::new();
        for d in &prog.decls {
            match d {
                crate::ast::Decl::Func(f) => {
                    names.insert(f.name.name.to_string());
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
        Self {
            func_names: names,
            global_names: globals,
            func_params: params,
        }
    }
}

/// Cheap AST-level admission shared by the MIR entry point (before building
/// SSA) and the lowering body.  Returns a stable reason string on rejection.
pub(crate) fn function_early_reject(f: &FuncDecl) -> Option<&'static str> {
    if f.body.is_none() {
        return Some("no-body");
    }
    if f.is_nested {
        return Some("nested-func");
    }
    if f.is_variadic {
        return Some("variadic");
    }
    if f.is_naked {
        return Some("naked");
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
    if f.returns_twice {
        return Some("returns-twice");
    }
    if type_unsupported_leaf(&f.ret_ty) || type_aggregate_value(&f.ret_ty) {
        return Some("ret-type");
    }
    for p in &f.params {
        let pt = &p.ty;
        if type_unsupported_leaf(pt) || type_aggregate_value(pt) || matches!(pt, Type::Array(..)) {
            return Some("param-type");
        }
    }
    let body = f.body.as_ref()?;
    if body_has_nested_func_or_vla(body) {
        return Some("nested-func-or-vla");
    }
    if body_has_nested_loop_or_continue(body) {
        return Some("nested-loop-or-continue");
    }
    if body_has_noreturn_call_stmt(body) {
        return Some("noreturn-call-stmt");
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

fn body_has_noreturn_call_stmt(b: &crate::ast::Block) -> bool {
    use crate::ast::{BlockItem, Decl, Stmt};
    fn block(b: &crate::ast::Block) -> bool {
        b.items.iter().any(|it| match it {
            BlockItem::Stmt(s) => stmt(s),
            BlockItem::Decl(Decl::Var(v)) => v.init.as_ref().is_some_and(expr),
            _ => false,
        })
    }
    fn expr(e: &crate::ast::Expr) -> bool {
        use crate::ast::Expr;
        if crate::semantics::call_is_noreturn(e) {
            return true;
        }
        match e {
            Expr::Call { callee, args, .. } => expr(callee) || args.iter().any(expr),
            Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } | Expr::Assign { l, r, .. } => {
                expr(l) || expr(r)
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::Deref { e, .. }
            | Expr::AddrOf { e, .. }
            | Expr::Member { expr: e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. } => expr(e),
            Expr::Index { arr, idx, .. } => expr(arr) || expr(idx),
            Expr::Cond {
                cond, then_, else_, ..
            } => expr(cond) || expr(then_) || expr(else_),
            _ => false,
        }
    }
    fn stmt(s: &Stmt) -> bool {
        match s {
            Stmt::Expr { e, .. } => expr(e),
            Stmt::Return { val: Some(e), .. } => expr(e),
            Stmt::If {
                cond, then_, else_, ..
            } => expr(cond) || stmt(then_) || else_.as_ref().is_some_and(|e| stmt(e)),
            Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
                expr(cond) || stmt(body)
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                init.as_ref().is_some_and(|i| stmt(i))
                    || cond.as_ref().is_some_and(|e| expr(e))
                    || step.as_ref().is_some_and(|e| expr(e))
                    || stmt(body)
            },
            Stmt::Block { b, .. } => block(b),
            Stmt::Label { stmt: inner, .. } => stmt(inner),
            Stmt::Switch {
                expr: cond,
                cases,
                prelude,
                ..
            } => {
                expr(cond)
                    || prelude.iter().any(|it| match it {
                        BlockItem::Stmt(s) => stmt(s),
                        _ => false,
                    })
                    || cases.iter().any(|c| block(&c.body))
            },
            Stmt::Invoke { call, .. } => stmt(call),
            _ => false,
        }
    }
    block(b)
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

    let mut lw = Lowerer {
        mir,
        f,
        ssa,
        func_names: &sigs.func_names,
        global_names: &sigs.global_names,
        func_params: &sigs.func_params,
        local_slots: HashMap::new(),
        param_types,
        vregs: HashMap::new(),
        cur_block: 0,
        next_edge: 0,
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
    let params_clone: Vec<SsaVar> = lw.ssa.params.clone();
    for p in &params_clone {
        let sc = scalar_of(&p.ty)?;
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
                        base: Reg::Phys(PhysReg::gp(13)),
                        index: None,
                        disp: stack_off,
                        width: sc.width,
                        signed: false,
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
                    base: Reg::Phys(PhysReg::gp(13)),
                    index: None,
                    disp: stack_off,
                    width: sc.width,
                    signed: sc.signed,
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
        if let Some(&slot) = lw.local_slots.get(&p.base) {
            let src = pv;
            let addr = lw.frame_addr(slot, &p.span);
            lw.emit(
                MirInstKind::Store {
                    base: addr,
                    index: None,
                    disp: 0,
                    src: Value::Reg(src),
                    width: sc.width,
                },
                &p.span,
            );
        }
    }

    // Lower normal instructions block by block in deterministic order.
    for name in &order {
        let bb = ssa.blocks.get(name)?;
        let id = *name_to_id.get(name)?;
        lw.cur_block = id;
        for inst in &bb.insts {
            lw.lower_inst(inst)?;
        }
    }

    lw.lower_phis_and_terms()?;
    if std::env::var("DCC_MIR_DUMP")
        .ok()
        .as_deref()
        .map(|v| v == "1" || v == f.name.name.as_str())
        .unwrap_or(false)
    {
        eprintln!("==== MIR {} ====\n{:#?}", f.name.name, lw.mir);
    }
    Some(lw.mir)
}

fn type_unsupported_leaf(t: &Type) -> bool {
    match t {
        Type::LongDouble
        | Type::Float128
        | Type::Complex(_)
        | Type::Imaginary(_)
        | Type::Vector(_, _)
        | Type::Int128
        | Type::UInt128
        | Type::Atomic(_)
        | Type::Fract
        | Type::Accum
        | Type::BitInt { .. } => true,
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
    matches!(t, Type::Struct(..) | Type::Union(..) | Type::Complex(_) | Type::Vector(_, _))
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
            Expr::AsmExpr { .. } | Expr::CompoundLit { .. } | Expr::InitList { .. } => true,
            Expr::Call {
                callee, args, ty, ..
            } => {
                if call_name_bad(callee) || type_unsupported_leaf(ty) || type_aggregate_value(ty) {
                    return true;
                }
                if let Expr::Ident { name, .. } = callee.as_ref() {
                    let n = name.name.as_str();
                    if n == "__builtin_alloca" || n == "alloca" {
                        return true;
                    }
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
