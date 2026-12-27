// src/codegen/x86_64/mir/endian.rs - fold big-endian byte assembly into load + bswap.
//
// C code that decodes a big-endian integer byte by byte (SQLite's FOUR_BYTE_UINT,
// TWO_BYTE_INT, record serialisation and cell parsing helpers) lowers to a long
// chain of load8u + shift + or instructions.  On little-endian x86_64 the same
// bits are a single unaligned load followed by `bswap`.  Recognising the chain
// at the MIR level is both safer and more general than an AST macro match: the
// shape is already canonical after isel/GVN and every contributing instruction
// is a pure value operation or a non-volatile byte load.
//
// Safety rules:
//   * every removed instruction must be a non-volatile width-1 load or a pure
//     Mov/Convert/Shift/Imul/Or/Add; the whole chain must be contiguous in one
//     basic block, so no intervening store or call can change the bytes;
//   * every byte load must use the same base/index and consecutive byte offsets
//     covering exactly the bytes of the wide load (no over-read);
//   * intermediate registers must have exactly one definition and no uses
//     outside the removed slice; the load base/index must not be redefined;
//   * the result width is restricted to 2/4/8 bytes (the widths with a native
//     little-endian x86 load and bswap).

use std::collections::HashMap;

use super::ir::*;
use super::regalloc::{visit_inst_uses_defs, visit_term_uses};

#[derive(Clone, Debug)]
struct ByteRef {
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
}

#[derive(Clone, Debug)]
struct Tracked {
    val: Sym,
    /// Instruction indices that contributed to this value, in increasing order.
    origins: Vec<usize>,
}

#[derive(Clone, Debug)]
struct Sym {
    width: u8,
    signed: bool,
    kind: SymKind,
}

#[derive(Clone, Debug)]
enum SymKind {
    Unknown,
    Imm(i64),
    /// A width-1 load from memory (raw 8-bit value).
    Byte(ByteRef),
    Or(Box<Sym>, Box<Sym>),
    Add(Box<Sym>, Box<Sym>),
    Shift(Box<Sym>, u8, ShiftOp),
    Mul(Box<Sym>, i64),
    /// Width-changing conversion that keeps the same low bits.
    Extend {
        inner: Box<Sym>,
        from_width: u8,
        from_signed: bool,
    },
    Truncate {
        inner: Box<Sym>,
        to_width: u8,
    },
    /// Same-width Mov/Bitcast/Convert that only changes the signedness view.
    Bits(Box<Sym>),
}

#[derive(Clone, Debug)]
struct Term {
    bit: u8,
    byte: ByteRef,
    signed_byte: bool,
}

#[derive(Clone, Debug)]
enum Rewrite {
    Be { width: u8, byte: ByteRef },
    Be2Signed { byte: ByteRef },
}

#[derive(Clone, Debug)]
struct Candidate {
    block: usize,
    start: usize,
    end: usize,
    dst: Reg,
    rewrite: Rewrite,
}

fn max_origins() -> usize {
    64
}

fn raw_byte_ref(sym: &Sym) -> Option<ByteRef> {
    match &sym.kind {
        SymKind::Byte(b) => Some(b.clone()),
        SymKind::Bits(inner) => raw_byte_ref(inner),
        _ => None,
    }
}

/// Flatten a symbolic expression into bit-shifted byte terms for an output of
/// `out_bits` bits.  `bit` is the bit position the value occupies in the result.
fn collect_terms(sym: &Sym, bit: u16, out_bits: u16, out: &mut Vec<Term>) -> bool {
    if bit >= out_bits {
        return false;
    }
    match &sym.kind {
        SymKind::Byte(b) => {
            if sym.width != 1 || bit + 8 > out_bits {
                return false;
            }
            // A direct signed byte is only valid at the top slot; widening
            // conversions are handled by `Extend` below where the source
            // signedness is explicit.
            if sym.signed && bit + 8 != out_bits {
                return false;
            }
            out.push(Term {
                bit: bit as u8,
                byte: b.clone(),
                signed_byte: sym.signed,
            });
            true
        },
        SymKind::Bits(inner) => collect_terms(inner, bit, out_bits, out),
        SymKind::Extend {
            inner,
            from_width,
            from_signed,
        } => {
            if *from_width == 1 {
                let Some(b) = raw_byte_ref(inner) else {
                    return false;
                };
                if bit + 8 > out_bits {
                    return false;
                }
                if *from_signed && bit + 8 != out_bits {
                    // Sign extension into bits below the top of the final
                    // assembly is handled by the specialised 2/3-byte matchers.
                    return false;
                }
                if !*from_signed && bit + 8 > out_bits {
                    return false;
                }
                out.push(Term {
                    bit: bit as u8,
                    byte: b,
                    signed_byte: *from_signed,
                });
                return true;
            }
            // Zero/sign extension of a wider sub-assembly (e.g. a 32-bit half
            // of a 64-bit big-endian value).
            if *from_signed {
                return false;
            }
            collect_terms(inner, bit, out_bits, out)
        },
        SymKind::Truncate { inner, to_width } => {
            // Only low bits survive; reject if the assembly uses bits above.
            let limit = bit + (*to_width as u16) * 8;
            let mut tmp = Vec::new();
            if !collect_terms(inner, bit, limit.min(out_bits), &mut tmp) {
                return false;
            }
            if tmp.iter().any(|t| t.bit as u16 + 8 > limit) {
                return false;
            }
            out.extend(tmp);
            true
        },
        SymKind::Shift(inner, count, op) => {
            if *op != ShiftOp::Shl || count % 8 != 0 {
                return false;
            }
            let Some(nb) = bit.checked_add(*count as u16) else {
                return false;
            };
            if nb >= out_bits {
                return false;
            }
            collect_terms(inner, nb, out_bits, out)
        },
        SymKind::Mul(inner, factor) => {
            let f = *factor;
            if f <= 0 || (f & (f - 1)) != 0 {
                return false;
            }
            let shift = f.trailing_zeros() as u16;
            if !shift.is_multiple_of(8) {
                return false;
            }
            let Some(nb) = bit.checked_add(shift) else {
                return false;
            };
            if nb >= out_bits {
                return false;
            }
            collect_terms(inner, nb, out_bits, out)
        },
        SymKind::Or(l, r) | SymKind::Add(l, r) => {
            collect_terms(l, bit, out_bits, out) && collect_terms(r, bit, out_bits, out)
        },
        SymKind::Imm(_) | SymKind::Unknown => false,
    }
}

fn same_loc(a: &ByteRef, b: &ByteRef) -> bool {
    a.base == b.base && a.index == b.index
}

/// Match a big-endian assembly of width 2/4/8 into `out_terms`.
fn match_be_terms(terms: &[Term], bytes: u8) -> Option<ByteRef> {
    let out_bits = bytes as u16 * 8;
    if terms.len() != bytes as usize {
        return None;
    }
    // The most significant byte (bit offset out_bits-8) anchors the base
    // address; traversal order of an OR tree is not memory order.
    let base = terms
        .iter()
        .find(|t| t.bit as u16 == out_bits - 8)?
        .byte
        .clone();
    let mut seen = [false; 8];
    for t in terms {
        if t.bit % 8 != 0 {
            return None;
        }
        let slot = (out_bits - 8 - t.bit as u16) / 8;
        if slot >= bytes as u16 || seen[slot as usize] {
            return None;
        }
        seen[slot as usize] = true;
        if !same_loc(&t.byte, &base) {
            return None;
        }
        // Slot 0 is the first (most significant) byte in memory.
        if t.byte.disp != base.disp + slot as i64 {
            return None;
        }
        // A signed byte is only allowed in the most significant slot, where
        // its sign-extension bits fall outside the assembled width.
        if t.signed_byte && slot != 0 {
            return None;
        }
    }
    if seen[..bytes as usize].iter().any(|x| !x) {
        return None;
    }
    Some(base)
}

/// Recognise `((signed char)p[0] << 8) | p[1]` promoted to 32 bits.  This is a
/// sign-extended 16-bit big-endian value, not a plain 16-bit assembly.
fn match_be2_signed(sym: &Sym) -> Option<ByteRef> {
    if sym.width != 4 {
        return None;
    }
    let (SymKind::Or(l, r) | SymKind::Add(l, r)) = &sym.kind else {
        return None;
    };
    let try_high = |s: &Sym| -> Option<ByteRef> {
        match &s.kind {
            SymKind::Shift(inner, 8, ShiftOp::Shl) => match_signed_byte(inner),
            SymKind::Mul(inner, 256) => match_signed_byte(inner),
            _ => None,
        }
    };
    let try_low = |s: &Sym| -> Option<ByteRef> { match_unsigned_byte(s) };
    let (hi, lo) = match (try_high(l), try_low(r)) {
        (Some(h), Some(low)) => (h, low),
        _ => match (try_high(r), try_low(l)) {
            (Some(h), Some(low)) => (h, low),
            _ => return None,
        },
    };
    if !same_loc(&hi, &lo) || lo.disp != hi.disp + 1 {
        return None;
    }
    Some(hi)
}

fn match_signed_byte(sym: &Sym) -> Option<ByteRef> {
    let SymKind::Extend {
        inner,
        from_width: 1,
        from_signed: true,
    } = &sym.kind
    else {
        return None;
    };
    raw_byte_ref(inner)
}

fn match_unsigned_byte(sym: &Sym) -> Option<ByteRef> {
    match &sym.kind {
        SymKind::Byte(_) => raw_byte_ref(sym),
        SymKind::Bits(inner) => match_unsigned_byte(inner),
        SymKind::Extend {
            inner,
            from_width: 1,
            from_signed: false,
        } => raw_byte_ref(inner),
        _ => None,
    }
}

fn unknown(width: u8) -> Sym {
    Sym {
        width,
        signed: false,
        kind: SymKind::Unknown,
    }
}

fn imm_sym(value: i64, width: u8) -> Sym {
    Sym {
        width,
        signed: true,
        kind: SymKind::Imm(value),
    }
}

fn operand_sym(v: &Value, vals: &HashMap<Reg, Tracked>, width: u8) -> Sym {
    match v {
        Value::Imm(k) => imm_sym(*k, width),
        Value::Reg(r) => vals
            .get(r)
            .map(|t| t.val.clone())
            .unwrap_or_else(|| unknown(width)),
    }
}

fn operand_imm(v: &Value, vals: &HashMap<Reg, Tracked>) -> Option<i64> {
    match v {
        Value::Imm(k) => Some(*k),
        Value::Reg(r) => match vals.get(r).map(|t| &t.val.kind) {
            Some(SymKind::Imm(k)) => Some(*k),
            _ => None,
        },
    }
}

fn push_origin(origins: &mut Vec<usize>, idx: usize) -> bool {
    if origins.len() >= max_origins() {
        return false;
    }
    origins.push(idx);
    true
}

fn merge_origins(a: &[usize], b: &[usize], idx: usize) -> Option<Vec<usize>> {
    let mut out = Vec::with_capacity(a.len() + b.len() + 1);
    out.extend_from_slice(a);
    out.extend_from_slice(b);
    out.push(idx);
    if out.len() > max_origins() {
        return None;
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

fn is_trackable_kind(kind: &MirInstKind) -> bool {
    matches!(
        kind,
        MirInstKind::Mov { .. }
            | MirInstKind::Load { .. }
            | MirInstKind::Alu { .. }
            | MirInstKind::Unary { .. }
            | MirInstKind::Imul { .. }
            | MirInstKind::Shift { .. }
            | MirInstKind::Convert { .. }
            | MirInstKind::Bswap { .. }
            | MirInstKind::Lea { .. }
            | MirInstKind::FrameAddr { .. }
            | MirInstKind::AddrOf { .. }
            | MirInstKind::StringAddr { .. }
            | MirInstKind::FloatConst { .. }
    )
}

/// One forward symbolic pass over a block, returning candidates found.
fn scan_block(mir: &MirFunction, block_idx: usize, out: &mut Vec<Candidate>) {
    let block = &mir.blocks[block_idx];
    let mut vals: HashMap<Reg, Tracked> = HashMap::new();
    for (idx, inst) in block.insts.iter().enumerate() {
        if inst.call_group.is_some() || inst.branch_only {
            let (_u, defs) = super::regalloc::inst_uses_defs_raw(inst);
            for d in defs {
                vals.remove(&d);
            }
            continue;
        }
        let (uses, defs) = super::regalloc::inst_uses_defs_raw(inst);
        let dst_reg = defs.first().copied();
        let mut next: Option<Tracked> = None;

        match &inst.kind {
            MirInstKind::Nop => {},
            MirInstKind::Load {
                dst,
                base,
                index,
                disp,
                width: 1,
                signed,
                volatile: false,
            } => {
                next = Some(Tracked {
                    val: Sym {
                        width: 1,
                        signed: *signed,
                        kind: SymKind::Byte(ByteRef {
                            base: *base,
                            index: *index,
                            disp: *disp,
                        }),
                    },
                    origins: vec![idx],
                });
                let _ = dst;
            },
            MirInstKind::Mov { dst, src, width } => {
                let mw = *width;
                let src_sym = match src {
                    Value::Imm(k) => imm_sym(*k, mw),
                    Value::Reg(r) => {
                        let sw = mir.vreg_width(*r);
                        let base = vals
                            .get(r)
                            .map(|t| t.val.clone())
                            .unwrap_or_else(|| unknown(sw));
                        if sw < mw {
                            Sym {
                                width: mw,
                                signed: base.signed,
                                kind: SymKind::Extend {
                                    inner: Box::new(base.clone()),
                                    from_width: sw,
                                    from_signed: base.signed,
                                },
                            }
                        } else if sw > mw {
                            Sym {
                                width: mw,
                                signed: base.signed,
                                kind: SymKind::Truncate {
                                    inner: Box::new(base),
                                    to_width: mw,
                                },
                            }
                        } else {
                            Sym {
                                width: mw,
                                signed: base.signed,
                                kind: SymKind::Bits(Box::new(base)),
                            }
                        }
                    },
                };
                let origins = match src {
                    Value::Reg(r) => match vals.get(r) {
                        Some(t) => {
                            let mut o = t.origins.clone();
                            if !push_origin(&mut o, idx) {
                                vals.remove(dst);
                                continue;
                            }
                            o
                        },
                        None => vec![idx],
                    },
                    Value::Imm(_) => vec![idx],
                };
                next = Some(Tracked {
                    val: src_sym,
                    origins,
                });
            },
            MirInstKind::Convert { dst, src, from, to } => {
                if !from.is_float && !to.is_float {
                    let src_val = match src {
                        Value::Reg(r) => vals.get(r).map(|t| t.val.clone()),
                        Value::Imm(k) => Some(imm_sym(*k, from.width)),
                    };
                    if let Some(sv) = src_val {
                        let kind = if from.width == to.width {
                            SymKind::Bits(Box::new(sv.clone()))
                        } else if to.width > from.width {
                            SymKind::Extend {
                                inner: Box::new(sv.clone()),
                                from_width: from.width,
                                from_signed: from.signed,
                            }
                        } else {
                            SymKind::Truncate {
                                inner: Box::new(sv.clone()),
                                to_width: to.width,
                            }
                        };
                        let val = Sym {
                            width: to.width,
                            signed: to.signed,
                            kind,
                        };
                        let origins = match src {
                            Value::Reg(r) => match vals.get(r) {
                                Some(t) => {
                                    let mut o = t.origins.clone();
                                    if !push_origin(&mut o, idx) {
                                        vals.remove(dst);
                                        continue;
                                    }
                                    o
                                },
                                None => vec![idx],
                            },
                            Value::Imm(_) => vec![idx],
                        };
                        next = Some(Tracked { val, origins });
                    }
                }
            },
            MirInstKind::Shift {
                op,
                dst,
                count,
                width,
            } => {
                if let (Some(lhs), Some(c)) = (vals.get(dst).cloned(), operand_imm(count, &vals)) {
                    if c >= 0 && c < (*width as i64) * 8 && *op == ShiftOp::Shl {
                        let val = Sym {
                            width: *width,
                            signed: lhs.val.signed,
                            kind: SymKind::Shift(Box::new(lhs.val), c as u8, *op),
                        };
                        let mut o = lhs.origins;
                        if push_origin(&mut o, idx) {
                            next = Some(Tracked { val, origins: o });
                        }
                    }
                }
            },
            MirInstKind::Imul { dst, src, width } => {
                if let (Some(lhs), Some(k)) = (vals.get(dst).cloned(), operand_imm(src, &vals)) {
                    let val = Sym {
                        width: *width,
                        signed: lhs.val.signed,
                        kind: SymKind::Mul(Box::new(lhs.val), k),
                    };
                    let mut o = lhs.origins;
                    if push_origin(&mut o, idx) {
                        next = Some(Tracked { val, origins: o });
                    }
                }
            },
            MirInstKind::Alu {
                op,
                dst,
                src,
                width,
            } if matches!(op, AluOp::Or | AluOp::Add) => {
                let lhs = vals.get(dst).cloned();
                let rhs_val = operand_sym(src, &vals, *width);
                if let Some(lhs) = lhs {
                    let origins = match src {
                        Value::Reg(r) => match vals.get(r) {
                            Some(rt) => merge_origins(&lhs.origins, &rt.origins, idx),
                            None => {
                                let mut o = lhs.origins.clone();
                                if push_origin(&mut o, idx) {
                                    Some(o)
                                } else {
                                    None
                                }
                            },
                        },
                        Value::Imm(_) => {
                            let mut o = lhs.origins.clone();
                            if push_origin(&mut o, idx) {
                                Some(o)
                            } else {
                                None
                            }
                        },
                    };
                    if let Some(origins) = origins {
                        let kind = if matches!(op, AluOp::Or) {
                            SymKind::Or(Box::new(lhs.val.clone()), Box::new(rhs_val))
                        } else {
                            SymKind::Add(Box::new(lhs.val.clone()), Box::new(rhs_val))
                        };
                        let val = Sym {
                            width: *width,
                            signed: lhs.val.signed,
                            kind,
                        };
                        next = Some(Tracked { val, origins });
                    }
                }
            },
            _ => {
                let _ = uses;
            },
        }

        if let Some(dst) = dst_reg {
            match &next {
                Some(t) => {
                    vals.insert(dst, t.clone());
                },
                None => {
                    vals.remove(&dst);
                },
            }
        }
        // Any other defined registers lose tracked values.
        for d in defs.iter().skip(1) {
            vals.remove(d);
        }
        let Some(t) = next else {
            continue;
        };
        if !is_trackable_kind(&inst.kind) {
            continue;
        }
        // Only root at arithmetic operations, not Mov/Convert wrappers, so
        // outer width conversions keep their original sign-extension code.
        if !matches!(
            inst.kind,
            MirInstKind::Alu {
                op: AluOp::Or | AluOp::Add,
                ..
            } | MirInstKind::Imul { .. }
                | MirInstKind::Shift { .. }
        ) {
            continue;
        }
        let Some(dst) = dst_reg else {
            continue;
        };
        if !matches!(dst, Reg::Virt(_)) {
            continue;
        }
        // Try 4-byte / 8-byte generic assemblies.
        let mut matched: Option<Rewrite> = None;
        for bytes in [8u8, 4u8] {
            if t.val.width == bytes {
                let mut terms = Vec::new();
                if collect_terms(&t.val, 0, bytes as u16 * 8, &mut terms) {
                    if let Some(byte) = match_be_terms(&terms, bytes) {
                        matched = Some(Rewrite::Be { width: bytes, byte });
                        break;
                    }
                }
            }
        }
        if matched.is_none() {
            if let Some(byte) = match_be2_signed(&t.val) {
                matched = Some(Rewrite::Be2Signed { byte });
            }
        }
        let Some(rewrite) = matched else {
            continue;
        };
        if t.origins.is_empty() {
            continue;
        }
        let mut origins = t.origins.clone();
        origins.sort_unstable();
        origins.dedup();
        let start = origins[0];
        let end = *origins.last().unwrap();
        if end != idx || end - start + 1 != origins.len() {
            continue;
        }
        out.push(Candidate {
            block: block_idx,
            start,
            end,
            dst,
            rewrite,
        });
    }
}

fn mode_allows(kind: &Rewrite, byte: &ByteRef) -> bool {
    static MODE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let m = MODE.get_or_init(|| std::env::var("DCC_ENDIAN_MODE").ok());
    let Some(m) = m.as_deref() else { return true };
    let _ = byte;
    match m {
        "none" => false,
        "be2" => matches!(kind, Rewrite::Be2Signed { .. }),
        "be4" => matches!(kind, Rewrite::Be { width: 4, .. }),
        "be8" => matches!(kind, Rewrite::Be { width: 8, .. }),
        "be48" => matches!(kind, Rewrite::Be { width: 4 | 8, .. }),
        "be42" => matches!(kind, Rewrite::Be { width: 4, .. } | Rewrite::Be2Signed { .. }),
        "be82" => matches!(kind, Rewrite::Be { width: 8, .. } | Rewrite::Be2Signed { .. }),
        _ => true,
    }
}

pub(crate) fn fold(mir: &mut MirFunction) -> bool {
    let nblocks = mir.blocks.len();
    if nblocks == 0 {
        return false;
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    for bid in 0..nblocks {
        scan_block(mir, bid, &mut candidates);
    }
    if candidates.is_empty() {
        return false;
    }

    // Global use/def counts, used to prove removed intermediates are private
    // to the chain.
    let mut uses: HashMap<Reg, usize> = HashMap::new();
    let mut defs: HashMap<Reg, usize> = HashMap::new();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            visit_inst_uses_defs(
                &inst.kind,
                |u| *uses.entry(u).or_insert(0) += 1,
                |d| *defs.entry(d).or_insert(0) += 1,
            );
        }
        visit_term_uses(&bb.term, |u| *uses.entry(u).or_insert(0) += 1);
    }

    // Validate candidates and select non-overlapping ones, preferring wider
    // assemblies (a 64-bit match contains two 32-bit sub-chains).
    let mut valid: Vec<Candidate> = Vec::new();
    for cand in candidates {
        let block = &mir.blocks[cand.block];
        if cand.end >= block.insts.len() {
            continue;
        }
        let slice = &block.insts[cand.start..=cand.end];
        let mut slice_uses: HashMap<Reg, usize> = HashMap::new();
        let mut slice_defs: Vec<Reg> = Vec::new();
        let mut slice_def_set: std::collections::HashSet<Reg> = std::collections::HashSet::new();
        let mut ok = true;
        for inst in slice {
            if inst.call_group.is_some() || inst.branch_only {
                ok = false;
                break;
            }
            let (u, d) = super::regalloc::inst_uses_defs_raw(inst);
            for r in &u {
                *slice_uses.entry(*r).or_insert(0) += 1;
            }
            for r in &d {
                slice_defs.push(*r);
                slice_def_set.insert(*r);
                if !matches!(r, Reg::Virt(_)) {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            match &inst.kind {
                MirInstKind::Load {
                    width: 1,
                    volatile: false,
                    ..
                }
                | MirInstKind::Mov { .. }
                | MirInstKind::Convert { .. }
                | MirInstKind::Shift { .. }
                | MirInstKind::Imul { .. }
                | MirInstKind::Alu {
                    op: AluOp::Or | AluOp::Add,
                    ..
                } => {},
                _ => {
                    ok = false;
                    break;
                },
            }
        }
        if !ok {
            continue;
        }
        // Two-address isel reuses destination vregs, so a chain register may
        // have several definitions within the slice.  What matters is that no
        // use inside the slice reads a value defined before the slice starts:
        // the whole expression must be constructed from scratch.
        let mut defined_so_far: std::collections::HashSet<Reg> = std::collections::HashSet::new();
        for inst in slice {
            let (u, d) = super::regalloc::inst_uses_defs_raw(inst);
            for r in &u {
                if slice_def_set.contains(r) && !defined_so_far.contains(r) {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            for r in d {
                defined_so_far.insert(r);
            }
        }
        if !ok {
            continue;
        }
        for r in &slice_def_set {
            if *r == cand.dst {
                continue;
            }
            if uses.get(r).copied().unwrap_or(0) != slice_uses.get(r).copied().unwrap_or(0) {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        // The destination is written by the replacement at the slice start;
        // make sure no earlier instruction in the slice reads its old value
        // before the chain first defines it (covered by the ordering check
        // above), and no definition lives outside the slice between a use and
        // its internal definition (the contiguous slice excludes outsiders).
        let _ = &defs;
        let byte = match &cand.rewrite {
            Rewrite::Be { byte, .. } | Rewrite::Be2Signed { byte } => byte,
        };
        if slice_defs.contains(&byte.base)
            || byte.index.is_some_and(|(r, _)| slice_defs.contains(&r))
        {
            continue;
        }
        if !mode_allows(&cand.rewrite, byte) {
            continue;
        }
        valid.push(cand);
    }
    if valid.is_empty() {
        return false;
    }
    valid.sort_by(|a, b| {
        let aw = match a.rewrite {
            Rewrite::Be { width, .. } => width,
            Rewrite::Be2Signed { .. } => 2,
        };
        let bw = match b.rewrite {
            Rewrite::Be { width, .. } => width,
            Rewrite::Be2Signed { .. } => 2,
        };
        bw.cmp(&aw)
            .then_with(|| (b.end - b.start).cmp(&(a.end - a.start)))
            .then_with(|| a.start.cmp(&b.start))
    });
    let mut chosen_by_block: Vec<Vec<Candidate>> = vec![Vec::new(); nblocks];
    for cand in valid {
        let list = &chosen_by_block[cand.block];
        if list
            .iter()
            .any(|c| !(cand.end < c.start || cand.start > c.end))
        {
            continue;
        }
        chosen_by_block[cand.block].push(cand);
    }

    let mut changed = false;
    for bid in 0..nblocks {
        let mut list = std::mem::take(&mut chosen_by_block[bid]);
        if list.is_empty() {
            continue;
        }
        list.sort_by_key(|c| c.start);
        // Build replacements first (may allocate temp vregs).
        let mut repl: Vec<(usize, usize, Vec<MirInst>)> = Vec::new();
        for cand in list {
            let span = mir.blocks[bid].insts[cand.start].span.clone();
            let mut insts: Vec<MirInst> = Vec::new();
            match cand.rewrite {
                Rewrite::Be { width, byte } => {
                    insts.push(MirInst::new(
                        MirInstKind::Load {
                            dst: cand.dst,
                            base: byte.base,
                            index: byte.index,
                            disp: byte.disp,
                            width,
                            signed: false,
                            volatile: false,
                        },
                        span.clone(),
                    ));
                    insts.push(MirInst::new(
                        MirInstKind::Bswap {
                            dst: cand.dst,
                            width,
                        },
                        span,
                    ));
                },
                Rewrite::Be2Signed { byte } => {
                    let tmp = mir.new_vreg(RegClass::Gp, 2, None);
                    insts.push(MirInst::new(
                        MirInstKind::Load {
                            dst: tmp,
                            base: byte.base,
                            index: byte.index,
                            disp: byte.disp,
                            width: 2,
                            signed: false,
                            volatile: false,
                        },
                        span.clone(),
                    ));
                    insts.push(MirInst::new(
                        MirInstKind::Bswap { dst: tmp, width: 2 },
                        span.clone(),
                    ));
                    insts.push(MirInst::new(
                        MirInstKind::Convert {
                            dst: cand.dst,
                            src: Value::Reg(tmp),
                            from: CvtType {
                                width: 2,
                                signed: true,
                                is_float: false,
                            },
                            to: CvtType {
                                width: 4,
                                signed: true,
                                is_float: false,
                            },
                        },
                        span,
                    ));
                },
            }
            repl.push((cand.start, cand.end, insts));
        }
        let old = std::mem::take(&mut mir.blocks[bid].insts);
        let mut new_insts = Vec::with_capacity(old.len());
        let mut ri = 0usize;
        let mut i = 0usize;
        while i < old.len() {
            if ri < repl.len() && i == repl[ri].0 {
                new_insts.extend(repl[ri].2.iter().cloned());
                i = repl[ri].1 + 1;
                ri += 1;
            } else {
                new_insts.push(old[i].clone());
                i += 1;
            }
        }
        mir.blocks[bid].insts = new_insts;
        changed = true;
    }
    changed
}
