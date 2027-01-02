// src/codegen/x86_64/mir/gvn.rs - domination-scoped value numbering and facts.
//
// MIR produced by instruction selection is mostly SSA (one virtual definition
// per source version), but the lowering also emits two-address move/op pairs,
// copy chains and repeated address formation.  This pass runs before register
// allocation and does three related things on the machine CFG:
//
//   1. Dominator tree construction (Cooper-Harvey-Kennedy over the MIR CFG).
//   2. Global value numbering along the dominator tree: pure expressions
//      (integer/float arithmetic, addresses, conversions, compares, loads)
//      are interned by operation + operand value numbers.  A dominated
//      duplicate is replaced by the earlier value when that value is held in
//      an immutable (single-definition) virtual register.
//   3. Dominating facts: known constants, known zero/nonzero low bits,
//      boolean (0/1) facts and comparison predicates are propagated down the
//      dominator tree, including facts implied by a dominating conditional
//      branch edge.  These drive constant folding, branch folding, cmov/cmpset
//      simplification and predicate elimination.
//
// Correctness rules:
//   * Values flow down the dominator tree only: a sibling branch never sees
//     a definition from another branch.  At merge blocks physical registers
//     and multi-definition (phi) virtual registers are reset to fresh
//     symbols, while single-definition SSA values remain valid.
//   * Memory reads are numbered within one block and one memory generation;
//     every store / call / fence / unknown side effect starts a new
//     generation.  They are deliberately not reused across blocks: blocks are
//     visited in dominator-tree order, which is not a memory-execution order
//     (loop bodies and exits are siblings in the dominator tree).
//     Floating-point expressions are block-local and invalidated at calls
//     and side effects (rounding mode can be changed externally).
//   * A duplicate definition can only be deleted when its destination is a
//     virtual register whose definition dominates every use and whose value
//     can be rebuilt from an immutable virtual holder (or the mov+op pair
//     that forms one logical two-address definition).
//   * R10 (emitter scratch) and RSP (implicit stack adjustments) are never
//     trusted as value holders.

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet};

use super::ir::*;
use super::regalloc::{
    inst_uses_defs_kind, inst_uses_defs_raw, term_uses, visit_inst_uses_defs, visit_term_uses,
};

type Vid = u32;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum Opnd {
    Val(Vid),
    Imm(u64),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct MemKey {
    base: Opnd,
    index: Option<(Opnd, u8)>,
    disp: i64,
    width: u8,
    signed: bool,
    mem_gen: u64,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct ExprKey {
    /// 0 = GP, 1 = XMM.
    class: u8,
    /// Destination register width in bytes.
    dst_width: u8,
    op: OpKind,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum OpKind {
    Const {
        width: u8,
        value: u64,
    },
    FloatConst {
        width: u8,
        bits: u64,
    },
    AddrOf {
        sym: String,
        is_func: bool,
    },
    StringAddr {
        data: Vec<u8>,
    },
    FrameAddr {
        slot: u32,
        addend: i64,
    },
    Mov {
        width: u8,
        src: Opnd,
    },
    Lea {
        base: Opnd,
        index: Option<(Opnd, u8)>,
        disp: i64,
        width: u8,
    },
    Alu {
        op: u8,
        lhs: Opnd,
        rhs: Opnd,
        width: u8,
    },
    Unary {
        op: u8,
        src: Opnd,
        width: u8,
    },
    Imul {
        lhs: Opnd,
        rhs: Opnd,
        width: u8,
    },
    Shift {
        op: u8,
        lhs: Opnd,
        count: Opnd,
        width: u8,
    },
    Bswap {
        src: Opnd,
        width: u8,
    },
    Convert {
        src: Opnd,
        from: (u8, bool, bool),
        to: (u8, bool, bool),
        fp_epoch: Option<u64>,
    },
    CmpSet {
        lhs: Opnd,
        rhs: Opnd,
        width: u8,
        is_float: bool,
        cc: u8,
        signed: bool,
    },
    Cmov {
        cond: Opnd,
        cond_width: u8,
        then_: Opnd,
        else_: Opnd,
        width: u8,
    },
    CmovCmp {
        lhs: Opnd,
        rhs: Opnd,
        cmp_width: u8,
        cc: u8,
        then_: Opnd,
        else_: Opnd,
        width: u8,
    },
    FloatAlu {
        op: u8,
        lhs: Opnd,
        rhs: Opnd,
        width: u8,
        epoch: u64,
    },
    FloatUnary {
        op: u8,
        src: Opnd,
        width: u8,
        epoch: u64,
        mode: u8,
    },
    Load {
        base: Opnd,
        index: Option<(Opnd, u8)>,
        disp: i64,
        width: u8,
        signed: bool,
        mem_gen: u64,
        block: u32,
    },
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct IntPred {
    lhs: Opnd,
    rhs: Opnd,
    width: u8,
    cc: Cc,
}

#[derive(Clone, Debug, Default)]
struct Props {
    /// Known full 64-bit register value (GP only).
    gp_const: Option<u64>,
    /// Result is known to be 0 or 1 in the full register.
    bool01: bool,
    /// Integer comparison predicate that produces this value.
    cmp: Option<IntPred>,
    /// A 32-bit register write leaves the upper 32 bits zero.  This is true
    /// for canonical width-4 definitions and lets a 32-bit copy alias its
    /// source when the source has the same full-register representation.
    zext32: bool,
    /// Known-zero and known-one bits in the full 64-bit register image.
    known_zero: u64,
    known_one: u64,
    /// Nontrivial sign-extension property: bits above `sext_width * 8 - 1`
    /// all equal the sign bit of that width.  Zero means not tracked.
    sext_width: u8,
}

struct ValueTable {
    intern: HashMap<ExprKey, Vid>,
    props: Vec<Props>,
    next: Vid,
}

impl ValueTable {
    fn new() -> Self {
        Self {
            intern: HashMap::default(),
            props: Vec::new(),
            next: 0,
        }
    }

    fn fresh(&mut self) -> Vid {
        let id = self.next;
        self.next += 1;
        self.props.push(Props::default());
        id
    }

    fn intern(&mut self, key: ExprKey, props: Props) -> Vid {
        if let Some(&id) = self.intern.get(&key) {
            return id;
        }
        let id = self.fresh();
        self.intern.insert(key, id);
        self.props[id as usize] = props;
        id
    }

    fn props(&self, id: Vid) -> &Props {
        &self.props[id as usize]
    }
}

#[derive(Clone, Debug, Default)]
struct Facts {
    /// Current abstract value number of each modeled register.
    regs: HashMap<Reg, Vid>,
    /// Full 64-bit value known on this path (from boolean branch facts).
    path_const: HashMap<Vid, u64>,
    /// Low `w` bits are known to be zero.
    zero_width: HashMap<Vid, u8>,
    /// Low `w` bits are known to be nonzero.
    nonzero_width: HashMap<Vid, u8>,
    /// True integer comparison predicates on this path.
    predicates: HashSet<IntPred>,
    /// Counter bumped at every call window on this path.  A value computed
    /// before a call is not reused as a value-number holder after that call:
    /// doing so extends its live range across the call and makes regalloc
    /// spill it or save/restore it around every call (measured +50%
    /// FRAME_LOAD in SQLite VdbeExec), which costs more than recomputing the
    /// cheap expression.  Sibling dominator children clone this counter.
    call_epoch: u64,
}

impl Facts {
    fn merge_max(map: &mut HashMap<Vid, u8>, vid: Vid, width: u8) {
        let slot = map.entry(vid).or_insert(0);
        if width > *slot {
            *slot = width;
        }
    }
}

struct DomTree {
    reachable: Vec<bool>,
    idom: Vec<Option<u32>>,
    children: Vec<Vec<u32>>,
    tin: Vec<u32>,
    tout: Vec<u32>,
}

impl DomTree {
    fn dominates(&self, a: u32, b: u32) -> bool {
        let (ai, bi) = (a as usize, b as usize);
        ai < self.tin.len()
            && bi < self.tin.len()
            && self.reachable[ai]
            && self.reachable[bi]
            && self.tin[ai] <= self.tin[bi]
            && self.tout[bi] <= self.tout[ai]
    }

    /// Nearest common dominator: deepest dominator of `a` that also
    /// dominates `b` (both reachable).  `None` if either is unreachable or
    /// they share no reachable ancestor (impossible for one CFG, defensive).
    fn nearest_common_dominator(&self, a: u32, b: u32) -> Option<u32> {
        if !self.reachable.get(a as usize).copied().unwrap_or(false)
            || !self.reachable.get(b as usize).copied().unwrap_or(false)
        {
            return None;
        }
        let mut x = a;
        for _ in 0..self.idom.len().saturating_add(1) {
            if self.dominates(x, b) {
                return Some(x);
            }
            match self.idom.get(x as usize).copied().flatten() {
                Some(p) if p != x => x = p,
                _ => return None,
            }
        }
        None
    }
}

fn term_succs(term: &MirTerm, out: &mut Vec<u32>) {
    out.clear();
    match term {
        MirTerm::Jmp(t) => out.push(*t),
        MirTerm::Branch { t, f, .. } => {
            out.push(*t);
            if *f != *t {
                out.push(*f);
            }
        },
        MirTerm::IndirectJump { targets, .. } => out.extend(targets.iter().copied()),
        MirTerm::Ret { .. } | MirTerm::Unreachable => {},
    }
}

fn compute_dom_tree(mir: &MirFunction, succs: &[Vec<u32>], preds: &[Vec<u32>]) -> DomTree {
    let n = mir.blocks.len();
    let mut reachable = vec![false; n];
    let mut post: Vec<u32> = Vec::with_capacity(n);
    if (mir.entry as usize) < n && n > 0 {
        let entry = mir.entry;
        reachable[entry as usize] = true;
        let mut stack: Vec<(u32, usize)> = vec![(entry, 0)];
        while let Some((b, idx)) = stack.last_mut() {
            let list = &succs[*b as usize];
            if *idx < list.len() {
                let s = list[*idx];
                *idx += 1;
                if (s as usize) < n && !reachable[s as usize] {
                    reachable[s as usize] = true;
                    stack.push((s, 0));
                }
            } else {
                let done = *b;
                post.push(done);
                stack.pop();
            }
        }
    }
    let rpo: Vec<u32> = post.into_iter().rev().collect();
    let mut rpo_num = vec![usize::MAX; n];
    for (i, &b) in rpo.iter().enumerate() {
        rpo_num[b as usize] = i;
    }
    let mut idom: Vec<Option<u32>> = vec![None; n];
    if (mir.entry as usize) < n && n > 0 {
        idom[mir.entry as usize] = Some(mir.entry);
    }
    fn intersect(mut a: u32, mut b: u32, idom: &[Option<u32>], rpo_num: &[usize]) -> u32 {
        loop {
            if a == b {
                return a;
            }
            while rpo_num[a as usize] > rpo_num[b as usize] {
                let Some(p) = idom[a as usize] else {
                    return b;
                };
                a = p;
            }
            while rpo_num[b as usize] > rpo_num[a as usize] {
                let Some(p) = idom[b as usize] else {
                    return a;
                };
                b = p;
            }
        }
    }
    loop {
        let mut changed = false;
        for &b in rpo.iter().skip(1) {
            let mut new_idom: Option<u32> = None;
            for &p in &preds[b as usize] {
                if !reachable[p as usize] || idom[p as usize].is_none() {
                    continue;
                }
                new_idom = Some(match new_idom {
                    None => p,
                    Some(cur) => intersect(cur, p, &idom, &rpo_num),
                });
            }
            if let Some(ni) = new_idom {
                if idom[b as usize] != Some(ni) {
                    idom[b as usize] = Some(ni);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut children = vec![Vec::new(); n];
    if (mir.entry as usize) < n && n > 0 {
        for &b in rpo.iter().skip(1) {
            if let Some(p) = idom[b as usize] {
                children[p as usize].push(b);
            }
        }
    }
    for c in &mut children {
        c.sort_unstable();
    }
    let mut tin = vec![0u32; n];
    let mut tout = vec![0u32; n];
    if (mir.entry as usize) < n && n > 0 {
        let mut timer = 0u32;
        let entry = mir.entry;
        let mut stack: Vec<(u32, bool)> = vec![(entry, false)];
        while let Some((b, exit)) = stack.pop() {
            if exit {
                tout[b as usize] = timer;
            } else {
                tin[b as usize] = timer;
                timer = timer.wrapping_add(1);
                stack.push((b, true));
                for &c in children[b as usize].iter().rev() {
                    stack.push((c, false));
                }
            }
        }
    }
    DomTree {
        reachable,
        idom,
        children,
        tin,
        tout,
    }
}

fn mask_width(width: u8) -> u64 {
    if width >= 8 {
        u64::MAX
    } else if width == 0 {
        0
    } else {
        (1u64 << (width * 8)) - 1
    }
}

/// Canonicalise known-bit masks for a width-4/8 GP result: width-4 x86
/// writes zero the upper 32 bits of the full register image.
fn canon_known_bits(width: u8, zero: u64, one: u64) -> (u64, u64) {
    let lane = mask_width(width);
    let mut z = zero & lane & !one;
    let o = one & lane & !zero;
    if width <= 4 {
        z |= !mask_width(4);
    }
    z &= !o;
    (z, o)
}

fn known_add_bits(az: u64, ao: u64, bz: u64, bo: u64, width: u8, initial_carry: u64) -> (u64, u64) {
    let bits = width as u32 * 8;
    let mut z = 0u64;
    let mut o = 0u64;
    let mut carry: Option<bool> = Some(initial_carry != 0);
    for i in 0..bits {
        let bit = 1u64 << i;
        let abit = if ao & bit != 0 {
            Some(true)
        } else if az & bit != 0 {
            Some(false)
        } else {
            None
        };
        let bbit = if bo & bit != 0 {
            Some(true)
        } else if bz & bit != 0 {
            Some(false)
        } else {
            None
        };
        match (abit, bbit, carry) {
            (Some(a), Some(b), Some(c)) => {
                let sum = a as u32 + b as u32 + c as u32;
                if sum & 1 != 0 {
                    o |= bit;
                } else {
                    z |= bit;
                }
                carry = Some(sum >= 2);
            },
            _ => {
                // Even with an unknown carry, equal known operand bits pin
                // the carry-out (0+0+c -> 0, 1+1+c -> 1).
                carry = match (abit, bbit) {
                    (Some(false), Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                };
            },
        }
    }
    canon_known_bits(width, z, o)
}

fn known_shift_bits(op: ShiftOp, lz: u64, lo: u64, count: u64, width: u8) -> (u64, u64) {
    let bits = width as u32 * 8;
    let lane = mask_width(width);
    let c = (count & if bits == 64 { 63 } else { 31 }) as u32;
    if c == 0 {
        return canon_known_bits(width, lz & lane, lo & lane);
    }
    let top_mask = if c >= bits {
        lane
    } else {
        lane & !((1u64 << (bits - c)) - 1)
    };
    match op {
        ShiftOp::Shl => {
            let low_zeros = (1u64 << c) - 1;
            let z = ((lz << c) | low_zeros) & lane;
            let o = (lo << c) & lane;
            canon_known_bits(width, z, o)
        },
        ShiftOp::Shr => {
            let z = ((lz >> c) | top_mask) & lane;
            let o = (lo >> c) & lane;
            canon_known_bits(width, z, o)
        },
        ShiftOp::Sar => {
            let keep = lane & !top_mask;
            let mut z = (lz >> c) & keep;
            let mut o = (lo >> c) & keep;
            let sign_bit = 1u64 << (bits - 1);
            if lo & sign_bit != 0 {
                o |= top_mask;
            } else if lz & sign_bit != 0 {
                z |= top_mask;
            }
            canon_known_bits(width, z, o)
        },
    }
}

/// Immediate bits as consumed by integer ALU/compare instructions.  A 64-bit
/// MIR immediate is a full 64-bit value (the frame pass materialises values
/// outside imm32 with movabs), so it must not be truncated to 32 bits here.
fn imm_bits(x: i64, width: u8) -> u64 {
    match width {
        1 => x as u8 as u64,
        2 => x as u16 as u64,
        4 => x as u32 as u64,
        8 => x as u64,
        _ => x as u64,
    }
}

/// Immediate bits as written by `Mov` (64-bit moves materialise the full
/// immediate with movabs when it does not fit in imm32).
fn mov_imm_bits(x: i64, width: u8) -> u64 {
    match width {
        1 => x as u8 as u64,
        2 => x as u16 as u64,
        4 => x as u32 as u64,
        8 => x as u64,
        _ => x as u64,
    }
}

fn class_tag(c: RegClass) -> u8 {
    match c {
        RegClass::Gp => 0,
        RegClass::Xmm => 1,
    }
}

fn alu_tag(op: AluOp) -> u8 {
    match op {
        AluOp::Add => 0,
        AluOp::Sub => 1,
        AluOp::And => 2,
        AluOp::Or => 3,
        AluOp::Xor => 4,
    }
}

fn unary_tag(op: UnaryOp) -> u8 {
    match op {
        UnaryOp::Neg => 0,
        UnaryOp::Not => 1,
        UnaryOp::BitNot => 2,
    }
}

fn shift_tag(op: ShiftOp) -> u8 {
    match op {
        ShiftOp::Shl => 0,
        ShiftOp::Shr => 1,
        ShiftOp::Sar => 2,
    }
}

fn float_alu_tag(op: FloatAluOp) -> u8 {
    match op {
        FloatAluOp::Add => 0,
        FloatAluOp::Sub => 1,
        FloatAluOp::Mul => 2,
        FloatAluOp::Div => 3,
        FloatAluOp::And => 4,
        FloatAluOp::Xor => 5,
        FloatAluOp::Sqrt => 6,
        FloatAluOp::Min => 7,
        FloatAluOp::Max => 8,
        FloatAluOp::PaddB => 9,
        FloatAluOp::PaddW => 10,
        FloatAluOp::PaddD => 11,
        FloatAluOp::PaddQ => 12,
        FloatAluOp::PsubB => 13,
        FloatAluOp::PsubW => 14,
        FloatAluOp::PsubD => 15,
        FloatAluOp::PsubQ => 16,
        FloatAluOp::Pand => 17,
        FloatAluOp::Por => 18,
        FloatAluOp::Pxor => 19,
        FloatAluOp::AddPs => 20,
        FloatAluOp::SubPs => 21,
        FloatAluOp::MulPs => 22,
        FloatAluOp::DivPs => 23,
        FloatAluOp::AddPd => 24,
        FloatAluOp::SubPd => 25,
        FloatAluOp::MulPd => 26,
        FloatAluOp::DivPd => 27,
        FloatAluOp::Pmullw => 28,
    }
}

fn cc_tag(cc: Cc) -> u8 {
    match cc {
        Cc::E => 0,
        Cc::Ne => 1,
        Cc::L => 2,
        Cc::Le => 3,
        Cc::G => 4,
        Cc::Ge => 5,
        Cc::B => 6,
        Cc::Ae => 7,
        Cc::A => 8,
        Cc::Be => 9,
        Cc::S => 10,
        Cc::Ns => 11,
        Cc::O => 12,
        Cc::No => 13,
        Cc::P => 14,
        Cc::Np => 15,
    }
}

fn normalize_cc(cc: Cc, signed: bool) -> Cc {
    if signed {
        return cc;
    }
    match cc {
        Cc::L => Cc::B,
        Cc::Le => Cc::Be,
        Cc::G => Cc::A,
        Cc::Ge => Cc::Ae,
        other => other,
    }
}

fn invert_cc(cc: Cc) -> Cc {
    match cc {
        Cc::E => Cc::Ne,
        Cc::Ne => Cc::E,
        Cc::L => Cc::Ge,
        Cc::Le => Cc::G,
        Cc::G => Cc::Le,
        Cc::Ge => Cc::L,
        Cc::B => Cc::Ae,
        Cc::Ae => Cc::B,
        Cc::A => Cc::Be,
        Cc::Be => Cc::A,
        Cc::S => Cc::Ns,
        Cc::Ns => Cc::S,
        Cc::O => Cc::No,
        Cc::No => Cc::O,
        Cc::P => Cc::Np,
        Cc::Np => Cc::P,
    }
}

fn normalize_compare(cc: Cc, signed: bool, lhs: Opnd, rhs: Opnd) -> (Cc, Opnd, Opnd) {
    let eff = normalize_cc(cc, signed);
    let (mut l, mut r) = (lhs, rhs);
    if matches!(eff, Cc::E | Cc::Ne) && r < l {
        std::mem::swap(&mut l, &mut r);
    }
    (eff, l, r)
}

fn sign_extend_bits(v: u64, width: u8) -> i64 {
    let bits = width.saturating_mul(8).min(64);
    if bits == 0 || bits == 64 {
        return v as i64;
    }
    let shift = 64 - bits;
    ((v << shift) as i64) >> shift
}

fn eval_cc(cc: Cc, width: u8, l: u64, r: u64) -> bool {
    if width == 0 || width > 8 {
        return false;
    }
    let mask = mask_width(width);
    let l = l & mask;
    let r = r & mask;
    let diff = l.wrapping_sub(r) & mask;
    let sign_bit = 1u64 << (width * 8 - 1);
    let zf = l == r;
    let cf = l < r;
    let sf = diff & sign_bit != 0;
    let of = ((l ^ r) & (l ^ diff) & sign_bit) != 0;
    let pf = (diff as u8).count_ones().is_multiple_of(2);
    let sl = sign_extend_bits(l, width);
    let sr = sign_extend_bits(r, width);
    match cc {
        Cc::E => zf,
        Cc::Ne => !zf,
        Cc::B => cf,
        Cc::Ae => !cf,
        Cc::A => !cf && !zf,
        Cc::Be => cf || zf,
        Cc::L => sl < sr,
        Cc::Le => sl <= sr,
        Cc::G => sl > sr,
        Cc::Ge => sl >= sr,
        Cc::S => sf,
        Cc::Ns => !sf,
        Cc::O => of,
        Cc::No => !of,
        Cc::P => pf,
        Cc::Np => !pf,
    }
}

fn eval_alu_bits(op: AluOp, l: u64, r: u64, width: u8) -> u64 {
    let mask = mask_width(width);
    let v = match op {
        AluOp::Add => l.wrapping_add(r),
        AluOp::Sub => l.wrapping_sub(r),
        AluOp::And => l & r,
        AluOp::Or => l | r,
        AluOp::Xor => l ^ r,
    };
    v & mask
}

fn eval_shift_bits(op: ShiftOp, l: u64, count: u64, width: u8) -> u64 {
    let mask = mask_width(width);
    let l = l & mask;
    let count_mask = if width == 8 { 0x3f } else { 0x1f };
    let c = (count & count_mask) as u32;
    let v = match op {
        ShiftOp::Shl => l.wrapping_shl(c),
        ShiftOp::Shr => {
            if width == 4 {
                ((l as u32) >> c) as u64
            } else if c < 64 {
                l >> c
            } else {
                0
            }
        },
        ShiftOp::Sar => {
            if width == 4 {
                (((l as u32 as i32) >> c) as u32) as u64
            } else {
                ((l as i64) >> c) as u64
            }
        },
    };
    v & mask
}

fn two_addr_width(kind: &MirInstKind) -> Option<u8> {
    match kind {
        MirInstKind::Alu { width, .. }
        | MirInstKind::Imul { width, .. }
        | MirInstKind::Shift { width, .. }
        | MirInstKind::Unary { width, .. }
        | MirInstKind::FloatAlu { width, .. }
        | MirInstKind::FloatNeg { width, .. }
        | MirInstKind::FloatAbs { width, .. }
        | MirInstKind::FloatRound { width, .. }
        | MirInstKind::Bswap { width, .. } => Some(*width),
        _ => None,
    }
}

fn two_addr_dst(kind: &MirInstKind) -> Option<Reg> {
    match kind {
        MirInstKind::Alu { dst, .. }
        | MirInstKind::Imul { dst, .. }
        | MirInstKind::Shift { dst, .. }
        | MirInstKind::Unary { dst, .. }
        | MirInstKind::FloatAlu { dst, .. }
        | MirInstKind::FloatNeg { dst, .. }
        | MirInstKind::FloatAbs { dst, .. }
        | MirInstKind::FloatRound { dst, .. }
        | MirInstKind::Bswap { dst, .. } => Some(*dst),
        _ => None,
    }
}

/// Rename every register *use* in an instruction, including operands in
/// instruction kinds that the narrow-width copy propagation helper skips
/// (shift counts, floating operands, select arms, call arguments).
fn rename_uses_in_kind(kind: &mut MirInstKind, map: &mut dyn FnMut(&mut Reg)) {
    fn r(x: &mut Reg, map: &mut dyn FnMut(&mut Reg)) {
        map(x);
    }
    fn v(x: &mut Value, map: &mut dyn FnMut(&mut Reg)) {
        if let Value::Reg(reg) = x {
            map(reg);
        }
    }
    fn addr_core(base: &mut Reg, index: &mut Option<(Reg, u8)>, map: &mut dyn FnMut(&mut Reg)) {
        r(base, map);
        if let Some((i, _)) = index.as_mut() {
            r(i, map);
        }
    }
    use MirInstKind::*;
    match kind {
        Mov { src, .. } => v(src, map),
        AddrOf { .. }
        | StringAddr { .. }
        | FrameAddr { .. }
        | FloatConst { .. }
        | Nop
        | Fence
        | Trap { .. }
        | SetRdxSign { .. } => {},
        Prefetch { base, .. } => r(base, map),
        Lea { base, index, .. } | Load { base, index, .. } => addr_core(base, index, map),
        Store {
            base, index, src, ..
        } => {
            addr_core(base, index, map);
            v(src, map);
        },
        LoadSym { index, .. } => {
            if let Some((i, _)) = index.as_mut() {
                r(i, map);
            }
        },
        StoreSym { index, src, .. } => {
            if let Some((i, _)) = index.as_mut() {
                r(i, map);
            }
            v(src, map);
        },
        LeaSym { index, .. } => {
            if let Some((i, _)) = index.as_mut() {
                r(i, map);
            }
        },
        AluMem { mem, .. } => {
            addr_core(&mut mem.base, &mut mem.index, map);
        },
        MemAlu { mem, src, .. } => {
            addr_core(&mut mem.base, &mut mem.index, map);
            v(src, map);
        },
        CmpSetMem { lhs, mem, .. } => {
            addr_core(&mut mem.base, &mut mem.index, map);
            v(lhs, map);
        },
        CmovMem {
            cond, mem, else_, ..
        } => {
            addr_core(&mut mem.base, &mut mem.index, map);
            v(cond, map);
            v(else_, map);
        },
        Alu { src, .. } | Imul { src, .. } | StoreOutgoing { src, .. } | SpillStore { src, .. } => {
            v(src, map)
        },
        Unary { .. }
        | FloatNeg { .. }
        | Bswap { .. }
        | FloatAbs { .. }
        | FloatRound { .. }
        | BitScan { .. }
        | SpillLoad { .. } => {},
        Shift { count, .. } => v(count, map),
        Div { divisor, .. } => r(divisor, map),
        MulWide { b } => r(b, map),
        OverflowOp { lhs, rhs, .. } => {
            v(lhs, map);
            v(rhs, map);
        },
        CmpSet { lhs, rhs, .. } => {
            v(lhs, map);
            v(rhs, map);
        },
        FloatAlu { src, .. } => r(src, map),
        Convert { src, .. } => v(src, map),
        Cmov {
            cond, then_, else_, ..
        } => {
            v(cond, map);
            v(then_, map);
            v(else_, map);
        },
        CmovCmp {
            lhs,
            rhs,
            then_,
            else_,
            ..
        } => {
            v(lhs, map);
            v(rhs, map);
            v(then_, map);
            v(else_, map);
        },
        Select {
            cond, then_, else_, ..
        } => {
            r(cond, map);
            v(then_, map);
            v(else_, map);
        },
        CallRaw { indirect, args, .. } => {
            if let Some(i) = indirect.as_mut() {
                r(i, map);
            }
            for (a, _) in args {
                v(a, map);
            }
        },
        Call { indirect, .. } => {
            if let Some(i) = indirect.as_mut() {
                r(i, map);
            }
        },
        X87Bin { dst, lhs, rhs, .. } => {
            addr_core(&mut dst.base, &mut dst.index, map);
            addr_core(&mut lhs.base, &mut lhs.index, map);
            addr_core(&mut rhs.base, &mut rhs.index, map);
        },
        X87Un { dst, src, .. } => {
            addr_core(&mut dst.base, &mut dst.index, map);
            addr_core(&mut src.base, &mut src.index, map);
        },
        X87Cmp { lhs, rhs, .. } => {
            addr_core(&mut lhs.base, &mut lhs.index, map);
            addr_core(&mut rhs.base, &mut rhs.index, map);
        },
        X87Cvt {
            dst, src, scratch, ..
        } => {
            addr_core(&mut dst.base, &mut dst.index, map);
            addr_core(&mut src.base, &mut src.index, map);
            if let Some(sc) = scratch.as_mut() {
                addr_core(&mut sc.base, &mut sc.index, map);
            }
        },
        X87StoreSt0 { dst } => addr_core(&mut dst.base, &mut dst.index, map),
        X87Env { mem, .. } => {
            if let Some(m) = mem.as_mut() {
                addr_core(&mut m.base, &mut m.index, map);
            }
        },
        AtomicRmw { .. } | AtomicCas { .. } => {},
        LabelAddr { .. } | InlineAsm(_) => {},
        GsMem { addr, src, .. } => {
            r(addr, map);
            if let Some(sv) = src {
                v(sv, map);
            }
        },
    }
}

struct Optimizer {
    vn: ValueTable,
    vreg_class: Vec<RegClass>,
    vreg_width: Vec<u8>,
    def_counts: HashMap<Reg, usize>,
    logical_single: HashSet<Reg>,
    use_sites: HashMap<Reg, Vec<(u32, usize)>>,
    dom: DomTree,
    preds: Vec<Vec<u32>>,
    holders: HashMap<Vid, Vec<(Reg, u64)>>,
    /// Definition block of each held virtual register, used to stop cheap
    /// rematerialisable values (addresses/constants) from leaking across
    /// multi-way control flow and inflating live ranges into frame spills.
    holder_block: HashMap<Reg, u32>,
    /// Virtual registers whose definition is cheap to recompute (LEA /
    /// immediate materialisation / integer extension).
    cheap_remat: HashSet<Reg>,
    /// Number of outgoing CFG edges per block.
    block_succs: Vec<usize>,
    /// TU-wide direct callees proven not to write memory.
    no_write_calls: std::sync::Arc<crate::common::fast_hash::FastSet<String>>,
    renames: HashMap<Reg, Reg>,
    term_folds: Vec<(u32, u32)>,
    mem_gen: u64,
    fp_epoch: u64,
    cur_block: u32,
    changed: bool,
}

impl Optimizer {
    fn reg_meta(&self, r: Reg) -> (RegClass, u8) {
        match r {
            Reg::Virt(v) => (
                self.vreg_class
                    .get(v as usize)
                    .copied()
                    .unwrap_or(RegClass::Gp),
                self.vreg_width.get(v as usize).copied().unwrap_or(8),
            ),
            Reg::Phys(p) => (p.class, p.class_width()),
        }
    }

    fn props_atom(&self, o: Opnd) -> Option<&Props> {
        match o {
            Opnd::Val(v) => Some(self.vn.props(v)),
            Opnd::Imm(_) => None,
        }
    }

    fn bits_opnd(&self, o: Opnd, width: u8) -> (u64, u64) {
        let mask = mask_width(width);
        match o {
            Opnd::Imm(v) => {
                let bits = v & mask;
                (mask & !bits, bits)
            },
            Opnd::Val(v) => {
                let p = self.vn.props(v);
                (p.known_zero & mask & !p.known_one, p.known_one & mask & !p.known_zero)
            },
        }
    }

    fn bits_state(&self, state: &Facts, o: Opnd, width: u8) -> (u64, u64) {
        let mask = mask_width(width);
        let (mut z, mut one) = self.bits_opnd(o, width);
        if let Opnd::Val(v) = o {
            if let Some(c) = state.path_const.get(&v) {
                let bits = c & mask;
                one = bits;
                z = mask & !bits;
            } else if state.zero_width.get(&v).is_some_and(|w| *w >= width) {
                z = mask;
                one = 0;
            }
        }
        (z & mask & !one, one & mask & !z)
    }

    fn is_immutable_vreg(&self, r: Reg) -> bool {
        matches!(r, Reg::Virt(_))
            && (self.def_counts.get(&r).copied() == Some(1) || self.logical_single.contains(&r))
    }

    fn ensure_vid(&mut self, state: &mut Facts, r: Reg) -> Option<Vid> {
        if let Reg::Phys(p) = r {
            if is_encoder_scratch_phys(p) || (p.class == RegClass::Gp && p.num == 4) {
                return None;
            }
        }
        if let Some(&v) = state.regs.get(&r) {
            return Some(v);
        }
        let v = self.vn.fresh();
        state.regs.insert(r, v);
        Some(v)
    }

    fn value_opnd(&mut self, state: &mut Facts, val: &Value, width: u8) -> Option<Opnd> {
        match val {
            Value::Imm(x) => Some(Opnd::Imm(imm_bits(*x, width))),
            Value::Reg(r) => Some(Opnd::Val(self.ensure_vid(state, *r)?)),
        }
    }

    fn reg_opnd(&mut self, state: &mut Facts, r: Reg) -> Option<Opnd> {
        Some(Opnd::Val(self.ensure_vid(state, r)?))
    }

    fn known_const(&self, state: &Facts, vid: Vid, width: u8) -> Option<u64> {
        if width == 0 || width > 8 {
            return None;
        }
        let mask = mask_width(width);
        let props = self.vn.props(vid);
        if let Some(c) = props.gp_const {
            return Some(c & mask);
        }
        if let Some(c) = state.path_const.get(&vid) {
            return Some(*c & mask);
        }
        if state.zero_width.get(&vid).is_some_and(|w| *w >= width) {
            return Some(0);
        }
        if props.bool01 {
            if state.zero_width.get(&vid).is_some_and(|w| *w >= 1) {
                return Some(0);
            }
            if state.nonzero_width.get(&vid).is_some_and(|w| *w >= 1) {
                return Some(1);
            }
        }
        let (z, o) = self.bits_state(state, Opnd::Val(vid), width);
        if z & mask == mask {
            return Some(0);
        }
        if o & mask == mask {
            return Some(mask);
        }
        None
    }

    fn cond_truth_vid(&self, state: &Facts, vid: Vid, width: u8) -> Option<bool> {
        if let Some(c) = self.known_const(state, vid, width) {
            return Some((c & mask_width(width)) != 0);
        }
        if state.nonzero_width.get(&vid).is_some_and(|w| *w >= width) {
            return Some(true);
        }
        if state.zero_width.get(&vid).is_some_and(|w| *w >= width) {
            return Some(false);
        }
        None
    }

    fn cond_truth_value(&mut self, state: &mut Facts, val: &Value, width: u8) -> Option<bool> {
        match val {
            Value::Imm(x) => Some(*x != 0),
            Value::Reg(r) => {
                let vid = self.ensure_vid(state, *r)?;
                self.cond_truth_vid(state, vid, width)
            },
        }
    }

    fn value_const_for_width(&mut self, state: &mut Facts, val: &Value, width: u8) -> Option<u64> {
        match val {
            Value::Imm(x) => Some(imm_bits(*x, width)),
            Value::Reg(r) => {
                let vid = self.ensure_vid(state, *r)?;
                self.known_const(state, vid, width)
            },
        }
    }

    fn predicate_for(
        &mut self,
        state: &mut Facts,
        lhs: &Value,
        rhs: &Value,
        width: u8,
        signed: bool,
        cc: Cc,
    ) -> Option<IntPred> {
        let l = self.value_opnd(state, lhs, width)?;
        let r = self.value_opnd(state, rhs, width)?;
        let (cc, lhs, rhs) = normalize_compare(cc, signed, l, r);
        Some(IntPred {
            lhs,
            rhs,
            width,
            cc,
        })
    }

    fn predicate_truth(
        &mut self,
        state: &mut Facts,
        lhs: &Value,
        rhs: &Value,
        width: u8,
        signed: bool,
        cc: Cc,
    ) -> Option<bool> {
        if !(1..=8).contains(&width) {
            return None;
        }
        if let (Some(l), Some(r)) = (
            self.value_const_for_width(state, lhs, width),
            self.value_const_for_width(state, rhs, width),
        ) {
            return Some(eval_cc(normalize_cc(cc, signed), width, l, r));
        }
        let ncc = normalize_cc(cc, signed);
        if let (Some(lop), Some(rop)) =
            (self.value_opnd(state, lhs, width), self.value_opnd(state, rhs, width))
        {
            let mask = mask_width(width);
            let (lz, lo) = self.bits_state(state, lop, width);
            let (rz, ro) = self.bits_state(state, rop, width);
            let eq_bits = ((lz & rz) | (lo & ro)) & mask;
            let ne_bits = ((lz & ro) | (lo & rz)) & mask;
            match ncc {
                Cc::E if ne_bits != 0 => return Some(false),
                Cc::Ne if ne_bits != 0 => return Some(true),
                Cc::E if eq_bits == mask => return Some(true),
                Cc::Ne if eq_bits == mask => return Some(false),
                _ => {},
            }
            if !signed {
                let l_unknown = !(lz | lo) & mask;
                let r_unknown = !(rz | ro) & mask;
                let lmin = lo & mask;
                let lmax = (lo | l_unknown) & mask;
                let rmin = ro & mask;
                let rmax = (ro | r_unknown) & mask;
                match ncc {
                    Cc::B => {
                        if lmax < rmin {
                            return Some(true);
                        }
                        if lmin >= rmax {
                            return Some(false);
                        }
                    },
                    Cc::Ae => {
                        if lmin >= rmax {
                            return Some(true);
                        }
                        if lmax < rmin {
                            return Some(false);
                        }
                    },
                    Cc::A => {
                        if lmin > rmax {
                            return Some(true);
                        }
                        if lmax <= rmin {
                            return Some(false);
                        }
                    },
                    Cc::Be => {
                        if lmax <= rmin {
                            return Some(true);
                        }
                        if lmin > rmax {
                            return Some(false);
                        }
                    },
                    _ => {},
                }
            }
        }
        let pred = self.predicate_for(state, lhs, rhs, width, signed, cc)?;
        if state.predicates.contains(&pred) {
            return Some(true);
        }
        let inv = IntPred {
            cc: invert_cc(pred.cc),
            ..pred
        };
        if state.predicates.contains(&inv) {
            return Some(false);
        }
        // Equality/inequality against zero can be decided from the
        // dominating branch's zero/nonzero low-bit facts.
        if matches!(pred.cc, Cc::E | Cc::Ne) {
            let other = match (pred.lhs, pred.rhs) {
                (Opnd::Val(v), Opnd::Imm(0)) => Some(v),
                (Opnd::Imm(0), Opnd::Val(v)) => Some(v),
                _ => None,
            };
            if let Some(v) = other {
                let is_zero = if state.zero_width.get(&v).is_some_and(|w| *w >= width) {
                    Some(true)
                } else if state.nonzero_width.get(&v).is_some_and(|w| *w >= width) {
                    Some(false)
                } else {
                    None
                };
                if let Some(z) = is_zero {
                    return Some(if pred.cc == Cc::E { z } else { !z });
                }
            }
        }
        None
    }

    fn opnd_bool01(&self, o: Opnd) -> bool {
        match o {
            Opnd::Val(v) => self.vn.props(v).bool01,
            Opnd::Imm(x) => x <= 1,
        }
    }

    fn simplify(&mut self, mut kind: MirInstKind, state: &mut Facts) -> (MirInstKind, bool) {
        let mut changed = false;
        for _ in 0..4 {
            let next: Option<MirInstKind> = match &kind {
                MirInstKind::Mov {
                    dst,
                    src: Value::Reg(s),
                    width,
                } if matches!(*width, 4 | 8) => {
                    let (dc, _) = self.reg_meta(*dst);
                    let (sc, _) = self.reg_meta(*s);
                    if dc == RegClass::Gp && sc == RegClass::Gp {
                        if let Some(vid) = self.ensure_vid(state, *s) {
                            if let Some(c) = self.known_const(state, vid, *width) {
                                let imm = if *width == 4 {
                                    (c as u32 as i32) as i64
                                } else {
                                    c as i64
                                };
                                Some(MirInstKind::Mov {
                                    dst: *dst,
                                    src: Value::Imm(imm),
                                    width: *width,
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                },
                MirInstKind::Convert {
                    dst,
                    src: Value::Reg(s),
                    from,
                    to,
                } if !from.is_float && !to.is_float && *dst != *s => {
                    let props = self.ensure_vid(state, *s).map(|v| self.vn.props(v).clone());
                    let fb = from.width.max(1);
                    let tb = to.width.max(1);
                    let can_mov = match (props, fb, tb) {
                        (Some(_), _fb, 8) if from.width == 8 && to.width == 8 => true,
                        (Some(p), fb, 8) if !from.signed && fb < 8 => {
                            let need = !mask_width(fb);
                            (p.known_zero & need) == need
                        },
                        (Some(p), fb, 8) if from.signed && fb < 8 => {
                            if p.sext_width != 0 && p.sext_width <= fb {
                                true
                            } else {
                                let sign = 1u64 << (fb * 8 - 1);
                                let need = !mask_width(fb);
                                if p.known_zero & sign != 0 {
                                    (p.known_zero & need) == need
                                } else if p.known_one & sign != 0 {
                                    // All upper bits must also be known one.
                                    (p.known_one & need) == need
                                } else {
                                    false
                                }
                            }
                        },
                        (Some(_), fb, 4) if fb > 4 && !to.signed => true,
                        (Some(_), fb, tb) if fb == tb && tb == 4 && !to.signed => true,
                        _ => false,
                    };
                    if can_mov {
                        let width = if to.width >= 8 { 8 } else { 4 };
                        Some(MirInstKind::Mov {
                            dst: *dst,
                            src: Value::Reg(*s),
                            width,
                        })
                    } else {
                        None
                    }
                },
                MirInstKind::Cmov {
                    dst,
                    cond,
                    cond_width,
                    then_,
                    else_,
                    width,
                } if matches!(*width, 4 | 8) => {
                    let truth = self.cond_truth_value(state, cond, *cond_width);
                    if let Some(t) = truth {
                        Some(MirInstKind::Mov {
                            dst: *dst,
                            src: if t { then_.clone() } else { else_.clone() },
                            width: *width,
                        })
                    } else if then_ == else_ {
                        Some(MirInstKind::Mov {
                            dst: *dst,
                            src: then_.clone(),
                            width: *width,
                        })
                    } else {
                        None
                    }
                },
                MirInstKind::CmovCmp {
                    dst,
                    lhs,
                    rhs,
                    cmp_width,
                    signed,
                    cc,
                    then_,
                    else_,
                    width,
                } if matches!(*width, 4 | 8) => {
                    let truth = self.predicate_truth(state, lhs, rhs, *cmp_width, *signed, *cc);
                    truth.map(|t| MirInstKind::Mov {
                        dst: *dst,
                        src: if t { then_.clone() } else { else_.clone() },
                        width: *width,
                    })
                },
                MirInstKind::CmpSet {
                    dst,
                    lhs,
                    rhs,
                    width,
                    signed,
                    is_float,
                    cc,
                } if !*is_float => {
                    let truth = self.predicate_truth(state, lhs, rhs, *width, *signed, *cc);
                    truth.map(|t| MirInstKind::Mov {
                        dst: *dst,
                        src: Value::Imm(if t { 1 } else { 0 }),
                        width: 4,
                    })
                },
                MirInstKind::Alu {
                    op,
                    dst,
                    src,
                    width,
                } if matches!(*width, 4 | 8)
                    && self.reg_meta(*dst).0 == RegClass::Gp
                    && self.reg_meta(*dst).1 >= 4 =>
                {
                    let old_vid = self.ensure_vid(state, *dst);
                    let l = old_vid.and_then(|v| self.known_const(state, v, *width));
                    let r = self.value_const_for_width(state, src, *width);
                    match (l, r) {
                        (Some(l), Some(r)) => {
                            let res = eval_alu_bits(*op, l, r, *width);
                            let imm = if *width == 4 {
                                (res as u32 as i32) as i64
                            } else {
                                res as i64
                            };
                            Some(MirInstKind::Mov {
                                dst: *dst,
                                src: Value::Imm(imm),
                                width: *width,
                            })
                        },
                        _ => {
                            let lane = mask_width(*width);
                            let old_bits =
                                old_vid.map(|v| self.bits_state(state, Opnd::Val(v), *width));
                            let rhs_bits = match src {
                                Value::Reg(reg) => self
                                    .ensure_vid(state, *reg)
                                    .map(|v| self.bits_state(state, Opnd::Val(v), *width)),
                                Value::Imm(x) => {
                                    let bits = imm_bits(*x, *width) & lane;
                                    Some((lane & !bits, bits))
                                },
                            };
                            match (old_bits, rhs_bits) {
                                (Some((lz, lo)), Some((rz, ro))) => match op {
                                    AluOp::And => {
                                        if ((lz | rz) & lane) == lane {
                                            Some(MirInstKind::Mov {
                                                dst: *dst,
                                                src: Value::Imm(0),
                                                width: *width,
                                            })
                                        } else if *width == 8 && ((ro | lz) & lane) == lane {
                                            Some(MirInstKind::Mov {
                                                dst: *dst,
                                                src: Value::Reg(*dst),
                                                width: *width,
                                            })
                                        } else {
                                            None
                                        }
                                    },
                                    AluOp::Or => {
                                        if ((lo | ro) & lane) == lane {
                                            let imm = if *width == 4 {
                                                lane as u32 as i32 as i64
                                            } else {
                                                lane as i64
                                            };
                                            Some(MirInstKind::Mov {
                                                dst: *dst,
                                                src: Value::Imm(imm),
                                                width: *width,
                                            })
                                        } else if *width == 8 && ((rz | lo) & lane) == lane {
                                            Some(MirInstKind::Mov {
                                                dst: *dst,
                                                src: Value::Reg(*dst),
                                                width: *width,
                                            })
                                        } else {
                                            None
                                        }
                                    },
                                    AluOp::Xor => {
                                        if ((lz & rz) | (lo & ro)) & lane == lane {
                                            Some(MirInstKind::Mov {
                                                dst: *dst,
                                                src: Value::Imm(0),
                                                width: *width,
                                            })
                                        } else if *width == 8 && (rz & lane) == lane {
                                            Some(MirInstKind::Mov {
                                                dst: *dst,
                                                src: Value::Reg(*dst),
                                                width: *width,
                                            })
                                        } else {
                                            None
                                        }
                                    },
                                    AluOp::Add | AluOp::Sub => {
                                        if *width == 8 && (rz & lane) == lane {
                                            Some(MirInstKind::Mov {
                                                dst: *dst,
                                                src: Value::Reg(*dst),
                                                width: *width,
                                            })
                                        } else {
                                            None
                                        }
                                    },
                                },
                                _ => None,
                            }
                        },
                    }
                },
                MirInstKind::Imul { dst, src, width }
                    if matches!(*width, 4 | 8)
                        && self.reg_meta(*dst).0 == RegClass::Gp
                        && self.reg_meta(*dst).1 >= 4 =>
                {
                    let l = self
                        .ensure_vid(state, *dst)
                        .and_then(|v| self.known_const(state, v, *width));
                    let r = self.value_const_for_width(state, src, *width);
                    match (l, r) {
                        (Some(l), Some(r)) => {
                            let res = l.wrapping_mul(r) & mask_width(*width);
                            let imm = if *width == 4 {
                                (res as u32 as i32) as i64
                            } else {
                                res as i64
                            };
                            Some(MirInstKind::Mov {
                                dst: *dst,
                                src: Value::Imm(imm),
                                width: *width,
                            })
                        },
                        _ => None,
                    }
                },
                MirInstKind::Shift {
                    op,
                    dst,
                    count,
                    width,
                } if matches!(*width, 4 | 8)
                    && self.reg_meta(*dst).0 == RegClass::Gp
                    && self.reg_meta(*dst).1 >= 4 =>
                {
                    let l = self
                        .ensure_vid(state, *dst)
                        .and_then(|v| self.known_const(state, v, *width));
                    let c = match count {
                        Value::Imm(x) => Some(*x as u64),
                        Value::Reg(r) => self
                            .ensure_vid(state, *r)
                            .and_then(|v| self.known_const(state, v, 8)),
                    };
                    match (l, c) {
                        (Some(l), Some(c)) => {
                            let res = eval_shift_bits(*op, l, c, *width);
                            let imm = if *width == 4 {
                                (res as u32 as i32) as i64
                            } else {
                                res as i64
                            };
                            Some(MirInstKind::Mov {
                                dst: *dst,
                                src: Value::Imm(imm),
                                width: *width,
                            })
                        },
                        _ => {
                            let bit_mask = (*width as u64) * 8 - 1;
                            let noop = match count {
                                Value::Imm(x) => ((*x as u64) & bit_mask) == 0,
                                Value::Reg(r) => self
                                    .ensure_vid(state, *r)
                                    .and_then(|v| self.known_const(state, v, 8))
                                    .is_some_and(|c| (c & bit_mask) == 0),
                            };
                            (noop && *width == 8).then_some(MirInstKind::Mov {
                                dst: *dst,
                                src: Value::Reg(*dst),
                                width: *width,
                            })
                        },
                    }
                },
                MirInstKind::Unary { op, dst, width }
                    if matches!(*width, 4 | 8)
                        && self.reg_meta(*dst).0 == RegClass::Gp
                        && self.reg_meta(*dst).1 >= 4 =>
                {
                    let l = self
                        .ensure_vid(state, *dst)
                        .and_then(|v| self.known_const(state, v, *width));
                    l.map(|l| {
                        let mask = mask_width(*width);
                        let res = match op {
                            UnaryOp::Neg => (0u64.wrapping_sub(l)) & mask,
                            UnaryOp::Not | UnaryOp::BitNot => (!l) & mask,
                        };
                        let imm = if *width == 4 {
                            (res as u32 as i32) as i64
                        } else {
                            res as i64
                        };
                        MirInstKind::Mov {
                            dst: *dst,
                            src: Value::Imm(imm),
                            width: *width,
                        }
                    })
                },
                MirInstKind::Lea {
                    dst,
                    base,
                    index,
                    disp,
                    width,
                } if matches!(*width, 4 | 8)
                    && self.reg_meta(*dst).0 == RegClass::Gp
                    && self.reg_meta(*dst).1 >= 4 =>
                {
                    let b = self
                        .ensure_vid(state, *base)
                        .and_then(|v| self.known_const(state, v, *width));
                    let idx = match index {
                        None => Some(None),
                        Some((r, scale)) => self
                            .ensure_vid(state, *r)
                            .and_then(|v| self.known_const(state, v, *width))
                            .map(|v| Some((v, *scale))),
                    };
                    match (b, idx) {
                        (Some(b), Some(idx)) => {
                            let mut addr = b;
                            if let Some((iv, scale)) = idx {
                                addr = addr.wrapping_add(iv.wrapping_mul(scale as u64));
                            }
                            addr = addr.wrapping_add(*disp as u64);
                            let res = addr & mask_width(*width);
                            let imm = if *width == 4 {
                                (res as u32 as i32) as i64
                            } else {
                                res as i64
                            };
                            Some(MirInstKind::Mov {
                                dst: *dst,
                                src: Value::Imm(imm),
                                width: *width,
                            })
                        },
                        _ => None,
                    }
                },
                _ => None,
            };
            match next {
                Some(k) => {
                    kind = k;
                    changed = true;
                },
                None => break,
            }
        }
        (kind, changed)
    }

    fn note_side_effects(&mut self, kind: &MirInstKind) {
        let fe = kind.flag_effect();
        // A volatile load is an observable read and a memory barrier: it is not
        // read-only for CSE purposes (it starts a new memory generation).
        let read_only = matches!(
            kind,
            MirInstKind::Load {
                volatile: false,
                ..
            } | MirInstKind::SpillLoad { .. }
        );
        let read_only_call = match kind {
            MirInstKind::Call {
                direct: Some(n), ..
            }
            | MirInstKind::CallRaw {
                direct: Some(n), ..
            } => self.no_write_calls.contains(n),
            _ => false,
        };
        let mem_write =
            matches!(
                kind,
                MirInstKind::Store { .. }
                    | MirInstKind::StoreOutgoing { .. }
                    | MirInstKind::SpillStore { .. }
                    | MirInstKind::Fence
            ) || (matches!(kind, MirInstKind::Call { .. } | MirInstKind::CallRaw { .. })
                && !read_only_call)
                || (fe.side_effect && !read_only);
        if mem_write {
            self.mem_gen = self.mem_gen.wrapping_add(1);
        }
        let fp_barrier = matches!(
            kind,
            MirInstKind::Call { .. } | MirInstKind::CallRaw { .. } | MirInstKind::Fence
        ) || (fe.side_effect && !read_only);
        if fp_barrier {
            self.fp_epoch = self.fp_epoch.wrapping_add(1);
        }
    }

    fn opaque(&mut self, kind: &MirInstKind, state: &mut Facts) {
        visit_inst_uses_defs(
            kind,
            |_| {},
            |d| {
                let v = self.vn.fresh();
                state.regs.insert(d, v);
            },
        );
    }

    fn eval(&mut self, kind: &MirInstKind, state: &mut Facts) -> Option<(Reg, Vid)> {
        if kind.is_volatile_mem() {
            // Never intern/CSE a volatile load; the caller records it as opaque.
            return None;
        }
        match kind {
            MirInstKind::Mov { dst, src, width } => {
                let (dc, dw) = self.reg_meta(*dst);
                let dtag = class_tag(dc);
                match src {
                    Value::Imm(x) if dc == RegClass::Gp && matches!(*width, 4 | 8) => {
                        let value = mov_imm_bits(*x, *width);
                        let key = ExprKey {
                            class: dtag,
                            dst_width: dw,
                            op: OpKind::Const {
                                width: *width,
                                value,
                            },
                        };
                        let props = Props {
                            gp_const: Some(value),
                            bool01: value <= 1,
                            cmp: None,
                            zext32: *width == 4 || value <= u32::MAX as u64,
                            known_zero: !value,
                            known_one: value,
                            sext_width: 0,
                        };
                        let vid = self.vn.intern(key, props);
                        state.regs.insert(*dst, vid);
                        Some((*dst, vid))
                    },
                    Value::Reg(s) => {
                        let (sc, sw) = self.reg_meta(*s);
                        let same =
                            dc == sc && *width == dw && *width == sw && matches!(*width, 4 | 8);
                        if same {
                            // A 32-bit write zero-extends the upper half; it is
                            // only identical to the source when the source's
                            // upper half is already known zero.
                            let svid = self.ensure_vid(state, *s)?;
                            if *width == 8 || self.vn.props(svid).zext32 {
                                state.regs.insert(*dst, svid);
                                return Some((*dst, svid));
                            }
                        }
                        let src_op = self.value_opnd(state, src, *width)?;
                        let key = ExprKey {
                            class: dtag,
                            dst_width: dw,
                            op: OpKind::Mov {
                                width: *width,
                                src: src_op,
                            },
                        };
                        let src_props = self.props_atom(src_op).cloned();
                        let mut props = Props::default();
                        if dc == RegClass::Gp && matches!(*width, 4 | 8) {
                            let (sz, so) = self.bits_opnd(src_op, *width);
                            let (z, o) = canon_known_bits(*width, sz, so);
                            props.known_zero = z;
                            props.known_one = o;
                            props.zext32 =
                                *width == 4 || src_props.as_ref().is_some_and(|sp| sp.zext32);
                            if let Some(sp) = &src_props {
                                if let Some(c) = sp.gp_const {
                                    props.gp_const =
                                        Some(if *width == 4 { (c as u32) as u64 } else { c });
                                }
                                if sp.bool01 {
                                    props.bool01 = true;
                                }
                                if *width == 8 {
                                    props.sext_width = sp.sext_width;
                                }
                            }
                        }
                        let vid = self.vn.intern(key, props);
                        state.regs.insert(*dst, vid);
                        Some((*dst, vid))
                    },
                    _ => None,
                }
            },
            MirInstKind::AddrOf { dst, sym, is_func } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || dw < 4 {
                    return None;
                }
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::AddrOf {
                        sym: sym.clone(),
                        is_func: *is_func,
                    },
                };
                let vid = self.vn.intern(key, Props::default());
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::StringAddr { dst, data } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || dw < 4 {
                    return None;
                }
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::StringAddr { data: data.clone() },
                };
                let vid = self.vn.intern(key, Props::default());
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::FrameAddr { dst, slot, addend } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || dw < 4 {
                    return None;
                }
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::FrameAddr {
                        slot: *slot,
                        addend: *addend,
                    },
                };
                let vid = self.vn.intern(key, Props::default());
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::FloatConst { dst, bits, width } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Xmm || !matches!(*width, 4 | 8) {
                    return None;
                }
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::FloatConst {
                        width: *width,
                        bits: *bits,
                    },
                };
                let vid = self.vn.intern(key, Props::default());
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Lea {
                dst,
                base,
                index,
                disp,
                width,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let base_op = self.reg_opnd(state, *base)?;
                let idx_op = match index {
                    None => None,
                    Some((r, scale)) => Some((self.reg_opnd(state, *r)?, *scale)),
                };
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Lea {
                        base: base_op,
                        index: idx_op,
                        disp: *disp,
                        width: *width,
                    },
                };
                let (z, o) = canon_known_bits(*width, 0, 0);
                let props = Props {
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Load {
                dst,
                base,
                index,
                disp,
                width,
                signed,
                volatile: _,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                if !matches!(dw, 4 | 8) {
                    return None;
                }
                let base_op = self.reg_opnd(state, *base)?;
                let idx_op = match index {
                    None => None,
                    Some((r, scale)) => Some((self.reg_opnd(state, *r)?, *scale)),
                };
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Load {
                        base: base_op,
                        index: idx_op,
                        disp: *disp,
                        width: *width,
                        signed: *signed,
                        mem_gen: self.mem_gen,
                        block: self.cur_block,
                    },
                };
                let (z, o, sext) = if *width >= 8 {
                    (0, 0, 0)
                } else if *signed {
                    (0, 0, if dw >= 8 { *width } else { 0 })
                } else {
                    (!mask_width(*width), 0, 0)
                };
                let props = Props {
                    zext32: !*signed && *width <= 4,
                    known_zero: z,
                    known_one: o,
                    sext_width: sext,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Alu {
                op,
                dst,
                src,
                width,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let rhs = self.value_opnd(state, src, *width)?;
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Alu {
                        op: alu_tag(*op),
                        lhs: old,
                        rhs,
                        width: *width,
                    },
                };
                let lane = mask_width(*width);
                let (lz, lo) = self.bits_opnd(old, *width);
                let (rz, ro) = self.bits_opnd(rhs, *width);
                let (raw_z, raw_o) = match op {
                    AluOp::And => (lz | rz, lo & ro),
                    AluOp::Or => (lz & rz, lo | ro),
                    AluOp::Xor => ((lz & rz) | (lo & ro), (lo & rz) | (ro & lz)),
                    AluOp::Add => known_add_bits(lz, lo, rz, ro, *width, 0),
                    AluOp::Sub => known_add_bits(lz, lo, ro & lane, rz & lane, *width, 1),
                };
                let (z, o) = canon_known_bits(*width, raw_z & lane, raw_o & lane);
                let props = Props {
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Unary { op, dst, width } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Unary {
                        op: unary_tag(*op),
                        src: old,
                        width: *width,
                    },
                };
                let lane = mask_width(*width);
                let (lz, lo) = self.bits_opnd(old, *width);
                let (raw_z, raw_o) = match op {
                    UnaryOp::Not | UnaryOp::BitNot => (lo, lz),
                    UnaryOp::Neg => known_add_bits(lane, 0, lo, lz, *width, 1),
                };
                let (z, o) = canon_known_bits(*width, raw_z & lane, raw_o & lane);
                let props = Props {
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Imul { dst, src, width } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let rhs = self.value_opnd(state, src, *width)?;
                let (lhs, rhs) = if rhs < old { (rhs, old) } else { (old, rhs) };
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Imul {
                        lhs,
                        rhs,
                        width: *width,
                    },
                };
                let (z, o) = canon_known_bits(*width, 0, 0);
                let props = Props {
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Shift {
                op,
                dst,
                count,
                width,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let cnt = match count {
                    Value::Imm(x) => Opnd::Imm((*x as u64) & 0xff),
                    Value::Reg(r) => self.reg_opnd(state, *r)?,
                };
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Shift {
                        op: shift_tag(*op),
                        lhs: old,
                        count: cnt,
                        width: *width,
                    },
                };
                let count_opt = match cnt {
                    Opnd::Imm(v) => Some(v & 0xff),
                    Opnd::Val(v) => {
                        let p = self.vn.props(v);
                        let known = (p.known_zero | p.known_one) & 0xff;
                        if known == 0xff {
                            Some(p.known_one & 0xff)
                        } else {
                            None
                        }
                    },
                };
                let (z, o) = if let Some(c) = count_opt {
                    let (lz, lo) = self.bits_opnd(old, *width);
                    known_shift_bits(*op, lz, lo, c, *width)
                } else {
                    canon_known_bits(*width, 0, 0)
                };
                let props = Props {
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Bswap { dst, width } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Bswap {
                        src: old,
                        width: *width,
                    },
                };
                let (z, o) = canon_known_bits(*width, 0, 0);
                let props = Props {
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Convert { dst, src, from, to } => {
                let (dc, dw) = self.reg_meta(*dst);
                if !matches!(dw, 4 | 8) && dc == RegClass::Gp {
                    return None;
                }
                let src_op = self.value_opnd(state, src, from.width.max(1))?;
                let epoch = if from.is_float || to.is_float {
                    Some(self.fp_epoch)
                } else {
                    None
                };
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Convert {
                        src: src_op,
                        from: (from.width, from.signed, from.is_float),
                        to: (to.width, to.signed, to.is_float),
                        fp_epoch: epoch,
                    },
                };
                let (z, o, sext) = if from.is_float || to.is_float {
                    (0, 0, 0)
                } else {
                    let fbits = from.width.max(1);
                    let tbits = to.width.max(1);
                    let (sz, so) = self.bits_opnd(src_op, fbits);
                    if tbits <= fbits {
                        let mask = mask_width(tbits);
                        let (cz, co) = canon_known_bits(tbits, sz & mask, so & mask);
                        (cz, co, 0)
                    } else if from.signed {
                        let ext = mask_width(tbits) & !mask_width(fbits);
                        let sign_bit = 1u64 << (fbits * 8 - 1);
                        let mut z = sz;
                        let mut o = so;
                        if so & sign_bit != 0 {
                            o |= ext;
                        } else if sz & sign_bit != 0 {
                            z |= ext;
                        }
                        let (cz, co) = canon_known_bits(tbits, z, o);
                        (cz, co, if tbits >= 8 { fbits } else { 0 })
                    } else {
                        let ext = mask_width(tbits) & !mask_width(fbits);
                        let (cz, co) = canon_known_bits(tbits, sz | ext, so);
                        (cz, co, 0)
                    }
                };
                let props = Props {
                    zext32: dc == RegClass::Gp && to.width <= 4,
                    known_zero: z,
                    known_one: o,
                    sext_width: sext,
                    ..Props::default()
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::CmpSet {
                dst,
                lhs,
                rhs,
                width,
                signed,
                is_float,
                cc,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || dw < 1 {
                    return None;
                }
                let l_raw = self.value_opnd(state, lhs, *width)?;
                let r_raw = self.value_opnd(state, rhs, *width)?;
                let (key_cc, key_l, key_r, pred) = if !*is_float {
                    let (ncc, nl, nr) = normalize_compare(*cc, *signed, l_raw, r_raw);
                    (
                        ncc,
                        nl,
                        nr,
                        Some(IntPred {
                            lhs: nl,
                            rhs: nr,
                            width: *width,
                            cc: ncc,
                        }),
                    )
                } else {
                    (*cc, l_raw, r_raw, None)
                };
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::CmpSet {
                        lhs: key_l,
                        rhs: key_r,
                        width: *width,
                        is_float: *is_float,
                        cc: cc_tag(key_cc),
                        signed: if *is_float { *signed } else { false },
                    },
                };
                let props = Props {
                    gp_const: None,
                    bool01: true,
                    cmp: pred,
                    zext32: true,
                    known_zero: !1u64,
                    known_one: 0,
                    sext_width: 0,
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::Cmov {
                dst,
                cond,
                cond_width,
                then_,
                else_,
                width,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let cond_op = self.value_opnd(state, cond, *cond_width)?;
                let then_op = self.value_opnd(state, then_, *width)?;
                let else_op = self.value_opnd(state, else_, *width)?;
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::Cmov {
                        cond: cond_op,
                        cond_width: *cond_width,
                        then_: then_op,
                        else_: else_op,
                        width: *width,
                    },
                };
                let (tz, to) = self.bits_opnd(then_op, *width);
                let (ez, eo) = self.bits_opnd(else_op, *width);
                let (z, o) = canon_known_bits(*width, tz & ez, to & eo);
                let props = Props {
                    gp_const: None,
                    bool01: self.opnd_bool01(then_op) && self.opnd_bool01(else_op),
                    cmp: None,
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    sext_width: 0,
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::CmovCmp {
                dst,
                lhs,
                rhs,
                cmp_width,
                signed,
                cc,
                then_,
                else_,
                width,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Gp || !matches!(*width, 4 | 8) || dw < 4 {
                    return None;
                }
                let l_raw = self.value_opnd(state, lhs, *cmp_width)?;
                let r_raw = self.value_opnd(state, rhs, *cmp_width)?;
                let (ncc, nl, nr) = normalize_compare(*cc, *signed, l_raw, r_raw);
                let then_op = self.value_opnd(state, then_, *width)?;
                let else_op = self.value_opnd(state, else_, *width)?;
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::CmovCmp {
                        lhs: nl,
                        rhs: nr,
                        cmp_width: *cmp_width,
                        cc: cc_tag(ncc),
                        then_: then_op,
                        else_: else_op,
                        width: *width,
                    },
                };
                let (tz, to) = self.bits_opnd(then_op, *width);
                let (ez, eo) = self.bits_opnd(else_op, *width);
                let (z, o) = canon_known_bits(*width, tz & ez, to & eo);
                let props = Props {
                    gp_const: None,
                    bool01: self.opnd_bool01(then_op) && self.opnd_bool01(else_op),
                    cmp: None,
                    zext32: *width == 4,
                    known_zero: z,
                    known_one: o,
                    sext_width: 0,
                };
                let vid = self.vn.intern(key, props);
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::FloatAlu {
                op,
                dst,
                src,
                width,
            } => {
                let (dc, dw) = self.reg_meta(*dst);
                let (sc, _) = self.reg_meta(*src);
                if dc != RegClass::Xmm || sc != RegClass::Xmm || !matches!(*width, 4 | 8) {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let rhs = self.reg_opnd(state, *src)?;
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::FloatAlu {
                        op: float_alu_tag(*op),
                        lhs: old,
                        rhs,
                        width: *width,
                        epoch: self.fp_epoch,
                    },
                };
                let vid = self.vn.intern(key, Props::default());
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::FloatNeg { dst, width } | MirInstKind::FloatAbs { dst, width } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Xmm || !matches!(*width, 4 | 8) {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let op = if matches!(kind, MirInstKind::FloatNeg { .. }) {
                    0
                } else {
                    1
                };
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::FloatUnary {
                        op,
                        src: old,
                        width: *width,
                        epoch: self.fp_epoch,
                        mode: 0,
                    },
                };
                let vid = self.vn.intern(key, Props::default());
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            MirInstKind::FloatRound { dst, width, mode } => {
                let (dc, dw) = self.reg_meta(*dst);
                if dc != RegClass::Xmm || !matches!(*width, 4 | 8) {
                    return None;
                }
                let old = self.reg_opnd(state, *dst)?;
                let key = ExprKey {
                    class: class_tag(dc),
                    dst_width: dw,
                    op: OpKind::FloatUnary {
                        op: 2,
                        src: old,
                        width: *width,
                        epoch: self.fp_epoch,
                        mode: *mode,
                    },
                };
                let vid = self.vn.intern(key, Props::default());
                state.regs.insert(*dst, vid);
                Some((*dst, vid))
            },
            _ => None,
        }
    }

    fn uses_ok(&self, dst: Reg, def_bid: u32, def_idx: usize) -> bool {
        let Some(sites) = self.use_sites.get(&dst) else {
            return true;
        };
        for &(b, idx) in sites {
            if b == def_bid {
                if idx == usize::MAX || idx >= def_idx {
                    continue;
                }
                return false;
            }
            if !self.dom.reachable.get(b as usize).copied().unwrap_or(false) {
                continue;
            }
            if !self.dom.dominates(def_bid, b) {
                return false;
            }
        }
        true
    }

    fn find_holder(&self, state: &Facts, vid: Vid, exclude: Reg, cur_block: u32) -> Option<Reg> {
        let list = self.holders.get(&vid)?;
        list.iter().copied().find_map(|(h, epoch)| {
            if epoch != state.call_epoch
                || h == exclude
                || !self.is_immutable_vreg(h)
                || state.regs.get(&h).copied() != Some(vid)
            {
                return None;
            }
            // A cheap rematerialisable value (LEA address / immediate) is
            // only reused across blocks when its def block falls straight
            // through into this one.  Propagating it out of a multi-way
            // dispatch block keeps it live across every case and forces RA
            // to spill it to the frame; recomputing the single LEA is cheaper.
            if self.cheap_remat.contains(&h) {
                let hb = self.holder_block.get(&h).copied().unwrap_or(cur_block);
                if hb != cur_block && self.block_succs.get(hb as usize).copied().unwrap_or(0) > 1 {
                    return None;
                }
            }
            Some(h)
        })
    }

    fn add_holder(&mut self, state: &Facts, dst: Reg, vid: Vid) {
        if !self.is_immutable_vreg(dst) {
            return;
        }
        if state.regs.get(&dst).copied() != Some(vid) {
            return;
        }
        self.holder_block.insert(dst, self.cur_block);
        let list = self.holders.entry(vid).or_default();
        if !list.iter().any(|(h, _)| *h == dst) {
            list.push((dst, state.call_epoch));
        }
    }
}

fn is_call_window_barrier(kind: &MirInstKind) -> bool {
    matches!(
        kind,
        MirInstKind::Call { .. } | MirInstKind::CallRaw { .. } | MirInstKind::Fence
    )
}

fn gvn_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_MIR_GVN").as_deref() != Ok("0"))
}

pub(crate) fn optimize(mir: &mut MirFunction) -> bool {
    if !gvn_enabled() {
        return false;
    }
    if mir.blocks.is_empty() {
        return false;
    }
    let nblocks = mir.blocks.len();
    let succs: Vec<Vec<u32>> = mir
        .blocks
        .iter()
        .map(|b| {
            let mut out = Vec::new();
            term_succs(&b.term, &mut out);
            out
        })
        .collect();
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); nblocks];
    for bb in &mir.blocks {
        for &s in &succs[bb.id as usize] {
            if let Some(list) = preds.get_mut(s as usize) {
                list.push(bb.id);
            }
        }
    }
    let dom = compute_dom_tree(mir, &succs, &preds);
    let mut def_counts: HashMap<Reg, usize> = HashMap::default();
    let mut use_sites: HashMap<Reg, Vec<(u32, usize)>> = HashMap::default();
    for bb in &mir.blocks {
        for (idx, inst) in bb.insts.iter().enumerate() {
            visit_inst_uses_defs(
                &inst.kind,
                |u| use_sites.entry(u).or_default().push((bb.id, idx)),
                |d| *def_counts.entry(d).or_insert(0) += 1,
            );
        }
        visit_term_uses(&bb.term, |u| {
            use_sites.entry(u).or_default().push((bb.id, usize::MAX));
        });
    }
    // A virtual register written by an adjacent Mov+two-address pair has one
    // logical definition even though it has two static instruction defs.  It
    // can serve as an immutable value holder and be eliminated as a pair.
    let mut logical_single: HashSet<Reg> = HashSet::default();
    for bb in &mir.blocks {
        for idx in 0..bb.insts.len().saturating_sub(1) {
            if bb.insts[idx].call_group.is_some() || bb.insts[idx + 1].call_group.is_some() {
                continue;
            }
            let MirInstKind::Mov { dst, width, .. } = &bb.insts[idx].kind else {
                continue;
            };
            if !matches!(dst, Reg::Virt(_)) {
                continue;
            }
            let next = &bb.insts[idx + 1].kind;
            if two_addr_dst(next) == Some(*dst)
                && two_addr_width(next) == Some(*width)
                && def_counts.get(dst).copied() == Some(2)
            {
                logical_single.insert(*dst);
            }
        }
    }
    let vreg_class: Vec<RegClass> = mir.vregs.iter().map(|v| v.class).collect();
    let vreg_width: Vec<u8> = mir.vregs.iter().map(|v| v.width).collect();
    let mut cheap_remat: HashSet<Reg> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::Lea { dst, .. } = &inst.kind {
                if matches!(dst, Reg::Virt(_)) && def_counts.get(dst).copied() == Some(1) {
                    cheap_remat.insert(*dst);
                }
            } else if let MirInstKind::Mov {
                dst,
                src: Value::Imm(_),
                ..
            } = &inst.kind
            {
                if matches!(dst, Reg::Virt(_)) && def_counts.get(dst).copied() == Some(1) {
                    cheap_remat.insert(*dst);
                }
            }
        }
    }
    let block_succs: Vec<usize> = succs.iter().map(|s| s.len()).collect();
    let mut opt = Optimizer {
        vn: ValueTable::new(),
        vreg_class,
        vreg_width,
        def_counts,
        logical_single,
        use_sites,
        dom,
        preds,
        holders: HashMap::default(),
        holder_block: HashMap::default(),
        cheap_remat,
        block_succs,
        no_write_calls: mir.no_write_calls.clone(),
        renames: HashMap::default(),
        term_folds: Vec::new(),
        mem_gen: 0,
        fp_epoch: 0,
        cur_block: 0,
        changed: false,
    };

    let mut stack: Vec<(u32, Facts)> = Vec::new();
    if (mir.entry as usize) < nblocks {
        stack.push((mir.entry, Facts::default()));
    }
    while let Some((bid, mut state)) = stack.pop() {
        if bid as usize >= nblocks {
            continue;
        }
        opt.fp_epoch = opt.fp_epoch.wrapping_add(1);
        opt.cur_block = bid;
        let mut branch_info: Option<(Reg, u32, u8, u32, u32)> = None;
        {
            let bb = &mut mir.blocks[bid as usize];
            let len = bb.insts.len();
            for idx in 0..len {
                let call_group = bb.insts[idx].call_group.is_some();
                if call_group {
                    opt.note_side_effects(&bb.insts[idx].kind);
                    opt.opaque(&bb.insts[idx].kind, &mut state);
                    if is_call_window_barrier(&bb.insts[idx].kind) {
                        state.call_epoch = state.call_epoch.wrapping_add(1);
                    }
                    continue;
                }
                let old_kind = std::mem::replace(&mut bb.insts[idx].kind, MirInstKind::Nop);
                let (kind, simplified) = opt.simplify(old_kind, &mut state);
                if simplified {
                    bb.insts[idx].remat = None;
                    opt.changed = true;
                }
                opt.note_side_effects(&kind);
                let op_width = two_addr_width(&kind);
                // The Mov that feeds an adjacent two-address operation is the
                // first half of one logical definition.  Its value is only
                // consumed by the tied destination use of the following op,
                // which cannot be renamed independently; eliminate the pair
                // together at the op, never this Mov alone.
                let is_pair_start = matches!(
                    &kind,
                    MirInstKind::Mov {
                        dst: Reg::Virt(d),
                        width,
                        ..
                    } if idx + 1 < len
                        && opt.def_counts.get(&Reg::Virt(*d)).copied() == Some(2)
                        && bb.insts[idx + 1].call_group.is_none()
                        && two_addr_dst(&bb.insts[idx + 1].kind) == Some(Reg::Virt(*d))
                        && two_addr_width(&bb.insts[idx + 1].kind) == Some(*width)
                );
                let call_barrier = is_call_window_barrier(&kind);
                let modeled = opt.eval(&kind, &mut state);
                let mut eliminated = false;
                let mut final_kind = Some(kind);
                if let Some((dst, vid)) = modeled {
                    let pair_eligible = matches!(dst, Reg::Virt(_))
                        && op_width.is_some_and(|w| matches!(w, 4 | 8))
                        && idx > 0
                        && opt.def_counts.get(&dst).copied() == Some(2)
                        && matches!(
                            &bb.insts[idx - 1].kind,
                            MirInstKind::Mov { dst: pd, width: pw, .. }
                                if *pd == dst
                                    && Some(*pw) == op_width
                        )
                        && bb.insts[idx - 1].call_group.is_none()
                        && opt.uses_ok(dst, bid, idx);
                    let single_eligible =
                        !is_pair_start && opt.is_immutable_vreg(dst) && opt.uses_ok(dst, bid, idx);
                    if pair_eligible || single_eligible {
                        if let Some(prev) = opt.find_holder(&state, vid, dst, bid) {
                            if pair_eligible {
                                bb.insts[idx - 1].kind = MirInstKind::Nop;
                                bb.insts[idx - 1].remat = None;
                            }
                            final_kind = None;
                            opt.renames.insert(dst, prev);
                            opt.changed = true;
                            eliminated = true;
                        }
                    }
                    if !eliminated && !is_pair_start {
                        opt.add_holder(&state, dst, vid);
                    }
                } else if let Some(fk) = final_kind.as_ref() {
                    opt.opaque(fk, &mut state);
                }
                if call_barrier {
                    state.call_epoch = state.call_epoch.wrapping_add(1);
                }
                bb.insts[idx].kind = final_kind.unwrap_or(MirInstKind::Nop);
                if eliminated {
                    bb.insts[idx].remat = None;
                }
            }
            // Terminator analysis: fold constant branches and prepare edge facts.
            match &bb.term {
                MirTerm::Branch { cond, width, t, f } if t != f => {
                    if let Some(cvid) = opt.ensure_vid(&mut state, *cond) {
                        let truth = opt.cond_truth_vid(&state, cvid, *width);
                        if let Some(v) = truth {
                            opt.term_folds.push((bid, if v { *t } else { *f }));
                            opt.changed = true;
                        } else {
                            branch_info = Some((*cond, cvid, *width, *t, *f));
                        }
                    }
                },
                _ => {},
            }
        }
        let children = opt.dom.children[bid as usize].clone();
        for pos in (0..children.len()).rev() {
            let child = children[pos];
            // The last child pushed can take ownership of the parent state
            // instead of cloning it; single-successor chains dominate real CFGs.
            let mut cstate = if pos == 0 {
                std::mem::take(&mut state)
            } else {
                state.clone()
            };
            let multi_pred = opt.preds.get(child as usize).is_some_and(|p| p.len() > 1);
            if multi_pred {
                cstate.regs.retain(|r, _| opt.is_immutable_vreg(*r));
            }
            if let Some((_cond, cvid, width, t, f)) = branch_info {
                let only_pred = opt
                    .preds
                    .get(child as usize)
                    .is_some_and(|p| p.len() == 1 && p[0] == bid);
                if only_pred && (child == t || child == f) {
                    let info = opt.vn.props(cvid).clone();
                    let taken_true = child == t;
                    if info.bool01 {
                        cstate
                            .path_const
                            .insert(cvid, if taken_true { 1 } else { 0 });
                    } else if taken_true {
                        Facts::merge_max(&mut cstate.nonzero_width, cvid, width);
                    } else {
                        Facts::merge_max(&mut cstate.zero_width, cvid, width);
                    }
                    if let Some(p) = info.cmp {
                        if taken_true {
                            cstate.predicates.insert(p);
                        } else {
                            cstate.predicates.insert(IntPred {
                                cc: invert_cc(p.cc),
                                ..p
                            });
                        }
                    }
                }
            }
            stack.push((child, cstate));
        }
    }

    if !opt.term_folds.is_empty() {
        for (bid, target) in opt.term_folds.clone() {
            if let Some(bb) = mir.blocks.get_mut(bid as usize) {
                bb.term = MirTerm::Jmp(target);
            }
        }
    }
    if !opt.renames.is_empty() {
        let mut map = opt.renames.clone();
        // Resolve harmless chains defensively; renames are normally direct.
        let keys: Vec<Reg> = map.keys().copied().collect();
        for k in keys {
            let mut cur = k;
            for _ in 0..8 {
                let Some(&next) = map.get(&cur) else {
                    break;
                };
                if next == k {
                    break;
                }
                cur = next;
            }
            if cur != k {
                map.insert(k, cur);
            }
        }
        let remap = |r: &mut Reg| {
            if let Some(&to) = map.get(r) {
                *r = to;
            }
        };
        for bb in &mut mir.blocks {
            for inst in &mut bb.insts {
                rename_uses_in_kind(&mut inst.kind, &mut |r| remap(r));
            }
            match &mut bb.term {
                MirTerm::Branch { cond, .. } => remap(cond),
                MirTerm::Ret {
                    val: Some(Value::Reg(r)),
                    ..
                } => remap(r),
                MirTerm::IndirectJump { target, .. } => remap(target),
                _ => {},
            }
        }
    }
    if forward_memory_ops(mir) {
        opt.changed = true;
    }
    for bb in &mut mir.blocks {
        bb.insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
    }
    if cross_dom_numbering(mir) {
        opt.changed = true;
    }
    opt.changed
}

// ---------------------------------------------------------------------------
// Cross-block memory forwarding
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct MemReadKey {
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
    width: u8,
    signed: bool,
    dst_class: u8,
    dst_width: u8,
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum AvailVal {
    Reg(Reg),
    /// Value resident in a register via a narrow store; the holder is exact
    /// only for the low bytes, so a same-register load must not be removed.
    StoredReg(Reg),
    Imm(i64),
}

type MemState = HashMap<MemReadKey, AvailVal>;

fn mem_class_tag(c: RegClass) -> u8 {
    match c {
        RegClass::Gp => 0,
        RegClass::Xmm => 1,
    }
}

fn mem_reg_meta(vmeta: &[(RegClass, u8)], r: Reg) -> (RegClass, u8) {
    match r {
        Reg::Virt(v) => vmeta.get(v as usize).copied().unwrap_or((RegClass::Gp, 8)),
        Reg::Phys(p) => (p.class, p.class_width()),
    }
}

fn mem_key(
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
    width: u8,
    signed: bool,
    dst_class: RegClass,
    dst_width: u8,
) -> MemReadKey {
    MemReadKey {
        base,
        index,
        disp,
        width,
        signed: if width == 8 { false } else { signed },
        dst_class: mem_class_tag(dst_class),
        dst_width,
    }
}

fn mem_kill_reg(state: &mut MemState, reg: Reg) {
    state.retain(|k, v| {
        k.base != reg && !k.index.is_some_and(|(r, _)| r == reg) && *v != AvailVal::Reg(reg)
    });
}

fn mem_store_invalidate(
    state: &mut MemState,
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
    width: u8,
    frame_slots: &HashMap<Reg, u32>,
) {
    let store_slot = if index.is_none() {
        frame_slots.get(&base).copied()
    } else {
        None
    };
    let mut different_location = false;
    for k in state.keys() {
        if k.base == base && k.index == index {
            continue;
        }
        // Two distinct non-escaping local stack slots are independent
        // objects: a store to one must not invalidate a forwarded load from
        // another (field-disjoint forwarding across SROA frame slots).
        let key_slot = if store_slot.is_some() && k.index.is_none() {
            frame_slots.get(&k.base).copied()
        } else {
            None
        };
        if !(store_slot.is_some() && key_slot.is_some() && store_slot != key_slot) {
            different_location = true;
            break;
        }
    }
    if different_location {
        state.clear();
        return;
    }
    let lo = disp;
    let hi = disp + width as i64;
    state.retain(|k, _| {
        if k.base != base || k.index != index {
            return true;
        }
        let klo = k.disp;
        let khi = k.disp + k.width as i64;
        !(klo < hi && lo < khi)
    });
}

fn mem_sign_extend_bits(value: i64, width: u8) -> i64 {
    match width {
        1 => value as i8 as i64,
        2 => value as i16 as i64,
        4 => value as i32 as i64,
        _ => value,
    }
}

fn truncate_bits(value: i64, width: u8) -> i64 {
    match width {
        1 => (value & 0xff) as i8 as i64,
        2 => (value & 0xffff) as i16 as i64,
        4 => (value & 0xffff_ffff) as i32 as i64,
        _ => value,
    }
}

fn mem_insert_store_facts(
    vmeta: &[(RegClass, u8)],
    state: &mut MemState,
    base: Reg,
    index: Option<(Reg, u8)>,
    disp: i64,
    width: u8,
    src: &Value,
) {
    match (width, src) {
        (8, Value::Imm(x)) => {
            state.insert(mem_key(base, index, disp, 8, false, RegClass::Gp, 8), AvailVal::Imm(*x));
        },
        (8, Value::Reg(r)) => {
            let (class, rw) = mem_reg_meta(vmeta, *r);
            if class == RegClass::Gp && rw >= 8 {
                state.insert(
                    mem_key(base, index, disp, 8, false, RegClass::Gp, 8),
                    AvailVal::Reg(*r),
                );
            }
        },
        (4, Value::Reg(r)) => {
            let (class, rw) = mem_reg_meta(vmeta, *r);
            if class == RegClass::Gp && rw == 4 {
                for dw in [4u8, 8u8] {
                    state.insert(
                        mem_key(base, index, disp, 4, false, RegClass::Gp, dw),
                        AvailVal::StoredReg(*r),
                    );
                }
            }
        },
        (w @ (1 | 2), Value::Imm(x)) => {
            let u = truncate_bits(*x, w) as u32 as i64;
            let s = mem_sign_extend_bits(*x, w);
            for dw in [4u8, 8u8] {
                state.insert(
                    mem_key(base, index, disp, w, false, RegClass::Gp, dw),
                    AvailVal::Imm(u),
                );
                state.insert(
                    mem_key(base, index, disp, w, true, RegClass::Gp, dw),
                    AvailVal::Imm(s),
                );
            }
        },
        (4, Value::Imm(x)) => {
            let u = (*x as u32) as i64;
            let s = (*x as i32) as i64;
            for dw in [4u8, 8u8] {
                state.insert(
                    mem_key(base, index, disp, 4, false, RegClass::Gp, dw),
                    AvailVal::Imm(u),
                );
                state.insert(
                    mem_key(base, index, disp, 4, true, RegClass::Gp, dw),
                    AvailVal::Imm(s),
                );
            }
        },
        _ => {},
    }
}

fn mem_step(
    vmeta: &[(RegClass, u8)],
    kind: &MirInstKind,
    state: &mut MemState,
    no_write_calls: &crate::common::fast_hash::FastSet<String>,
    frame_slots: &HashMap<Reg, u32>,
) {
    use MirInstKind::*;
    match kind {
        Call {
            direct: Some(name), ..
        }
        | CallRaw {
            direct: Some(name), ..
        } if no_write_calls.contains(name) => {
            // A proven read-only call cannot invalidate memory facts; only
            // kill facts that reference registers the call may define/clobber.
            visit_inst_uses_defs(kind, |_| {}, |d| mem_kill_reg(state, d));
        },
        Load {
            dst,
            base,
            index,
            disp,
            width,
            signed,
            volatile,
        } => {
            if *volatile {
                state.clear();
                return;
            }
            mem_kill_reg(state, *dst);
            let (dc, dw) = mem_reg_meta(vmeta, *dst);
            if !index.is_some_and(|(r, _)| r == *dst) && *base != *dst {
                state.insert(
                    mem_key(*base, *index, *disp, *width, *signed, dc, dw),
                    AvailVal::Reg(*dst),
                );
            }
        },
        Store {
            base,
            index,
            disp,
            src,
            width,
            volatile,
        } => {
            if *volatile {
                state.clear();
                return;
            }
            mem_store_invalidate(state, *base, *index, *disp, *width, frame_slots);
            mem_insert_store_facts(vmeta, state, *base, *index, *disp, *width, src);
        },
        MemAlu { mem, .. } => {
            mem_store_invalidate(state, mem.base, mem.index, mem.disp, mem.width, frame_slots);
        },
        Call { .. }
        | CallRaw { .. }
        | Fence
        | InlineAsm(_)
        | AtomicRmw { .. }
        | AtomicCas { .. }
        | GsMem { .. }
        | StoreOutgoing { .. }
        | SpillLoad { .. }
        | SpillStore { .. }
        | X87Bin { .. }
        | X87Un { .. }
        | X87Cmp { .. }
        | X87Cvt { .. }
        | X87StoreSt0 { .. }
        | X87Env { .. } => {
            state.clear();
        },
        _ => visit_inst_uses_defs(kind, |_| {}, |d| mem_kill_reg(state, d)),
    }
}

fn mem_replace_width(key: &MemReadKey) -> u8 {
    if (key.width == 4 && !key.signed) || key.dst_width == 4 {
        4
    } else {
        8
    }
}

/// Cross-block store-to-load forwarding and redundant load elimination for
/// non-volatile scalar memory accesses.
///
/// A forward must-availability analysis tracks the latest load (or stored
/// value) for each `[base + index*scale + disp]` shape.  Stores with the same
/// base/index only invalidate overlapping ranges; any other store, call,
/// fence, inline asm or volatile access clears the state conservatively.  A
/// register definition kills facts that reference or hold it.  At merge points
/// only facts identical on every incoming edge survive.
fn forward_memory_ops(mir: &mut MirFunction) -> bool {
    let nblocks = mir.blocks.len();
    if nblocks == 0 || mir.vregs.is_empty() && mir.blocks.iter().all(|b| b.insts.is_empty()) {
        return false;
    }
    let vmeta: Vec<(RegClass, u8)> = mir.vregs.iter().map(|i| (i.class, i.width)).collect();
    // Single-definition FrameAddr virtual registers identify independent
    // local stack slots.  Two different slots cannot alias even though their
    // register bases differ, so field-disjoint stores stay independent.
    let mut frame_slots: HashMap<Reg, u32> = HashMap::default();
    let mut multi_def: HashSet<Reg> = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (_u, defs) = inst_uses_defs_raw(inst);
            for d in defs {
                if let MirInstKind::FrameAddr { slot, .. } = &inst.kind {
                    if matches!(d, Reg::Virt(_))
                        && !multi_def.contains(&d)
                        && !frame_slots.contains_key(&d)
                    {
                        frame_slots.insert(d, *slot);
                    } else {
                        multi_def.insert(d);
                        frame_slots.remove(&d);
                    }
                } else if frame_slots.contains_key(&d) || multi_def.contains(&d) {
                    multi_def.insert(d);
                    frame_slots.remove(&d);
                }
            }
        }
    }
    frame_slots.retain(|r, _| !multi_def.contains(r));
    let mut block_in: Vec<Option<MemState>> = vec![None; nblocks];
    if (mir.entry as usize) < nblocks {
        block_in[mir.entry as usize] = Some(MemState::default());
    }
    let mut rounds = 0usize;
    loop {
        let mut changed = false;
        for bid in 0..nblocks {
            let Some(entry) = block_in[bid].clone() else {
                continue;
            };
            let mut out = entry;
            for inst in &mir.blocks[bid].insts {
                mem_step(&vmeta, &inst.kind, &mut out, &mir.no_write_calls, &frame_slots);
            }
            for succ in mir.succs(bid as u32) {
                let si = succ as usize;
                let merged = match block_in.get(si) {
                    Some(Some(cur)) => {
                        let mut m = cur.clone();
                        m.retain(|k, v| out.get(k) == Some(v));
                        m
                    },
                    _ => out.clone(),
                };
                if block_in.get(si) != Some(&Some(merged.clone())) {
                    if let Some(slot) = block_in.get_mut(si) {
                        *slot = Some(merged);
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
        rounds += 1;
        if rounds >= 64 {
            return false;
        }
    }

    let mut changed = false;
    for bid in 0..nblocks {
        let Some(mut state) = block_in[bid].clone() else {
            continue;
        };
        for inst in &mut mir.blocks[bid].insts {
            let orig = inst.kind.clone();
            if let MirInstKind::Load {
                dst,
                base,
                index,
                disp,
                width,
                signed,
                volatile: false,
            } = &orig
            {
                let (dc, dw) = mem_reg_meta(&vmeta, *dst);
                let key = mem_key(*base, *index, *disp, *width, *signed, dc, dw);
                if let Some(val) = state.get(&key).cloned() {
                    let replacement = match val {
                        AvailVal::Reg(h) if h == *dst => Some(MirInstKind::Nop),
                        AvailVal::Reg(h) => Some(MirInstKind::Mov {
                            dst: *dst,
                            src: Value::Reg(h),
                            width: 8,
                        }),
                        AvailVal::StoredReg(h) if h == *dst => None,
                        AvailVal::StoredReg(h) => Some(MirInstKind::Mov {
                            dst: *dst,
                            src: Value::Reg(h),
                            width: 4,
                        }),
                        AvailVal::Imm(v) => Some(MirInstKind::Mov {
                            dst: *dst,
                            src: Value::Imm(v),
                            width: mem_replace_width(&key),
                        }),
                    };
                    if let Some(replacement) = replacement {
                        inst.kind = replacement;
                        inst.remat = None;
                        changed = true;
                    }
                }
            }
            mem_step(&vmeta, &orig, &mut state, &mir.no_write_calls, &frame_slots);
        }
    }
    changed
}

/// Cross-dominator-tree value numbering.
///
/// The dominator-scoped GVN in [`optimize`] only eliminates a value when one
/// instruction dominates the other.  Identical pure computations in sibling
/// branches (neither dominates the other) survive.  This pass collects
/// identical GP value computations across blocks and hoists one computation
/// into the nearest common dominator of all candidate blocks when:
///
///   * the candidates are identical `Mov` / `Lea` / integer `Convert`
///     instructions with a GP 4/8-byte virtual destination;
///   * every register operand has one definition dominating the nearest
///     common dominator (the value is materialised there);
///   * the nearest common dominator is strictly above every candidate block
///     (the true cross-path case; dominated duplicates are GVN's job).
///
/// The hoisted instruction writes a fresh virtual register and each candidate
/// becomes a `Mov` from it.  Pure non-trapping value computations are safe to
/// execute earlier at the dominator.
fn cross_dom_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_MIR_CROSS_GVN").as_deref() != Ok("0"))
}

fn cross_dom_numbering(mir: &mut MirFunction) -> bool {
    if !cross_dom_enabled() {
        return false;
    }
    if mir.blocks.is_empty() {
        return false;
    }
    let n = mir.blocks.len();
    let mut succs: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); n];
    for bb in &mir.blocks {
        let i = bb.id as usize;
        if i >= n {
            continue;
        }
        let mut out = Vec::new();
        term_succs(&bb.term, &mut out);
        out.retain(|&s| (s as usize) < n);
        out.sort_unstable();
        out.dedup();
        for &s in &out {
            if (s as usize) < n {
                preds[s as usize].push(bb.id);
            }
        }
        succs[i] = out;
    }
    let dom = compute_dom_tree(mir, &succs, &preds);
    // Natural-loop membership: cheap address formation / constants must not be
    // hoisted into a loop body's nearest common dominator.  Extending an
    // address's live range across a large loop forces RA to spill it to the
    // frame; recomputing the single LEA per use is cheaper.  This is the
    // root cause behind the sqlite3VdbeExec dispatch-loop regression.
    let mut in_loop = vec![false; n];
    for u in 0..n {
        for &v in &succs[u] {
            let vi = v as usize;
            if vi < n && dom.dominates(v, u as u32) {
                in_loop[vi] = true;
                let mut work: Vec<u32> = vec![u as u32];
                while let Some(x) = work.pop() {
                    let xi = x as usize;
                    if xi >= n || x == v || in_loop[xi] {
                        continue;
                    }
                    in_loop[xi] = true;
                    for &p in &preds[xi] {
                        work.push(p);
                    }
                }
            }
        }
    }
    // A block that is not itself in a natural loop can still be a loop
    // preheader/entry dominator (the common dominator of many switch cases in
    // a VM dispatch loop that contains an inner/outer back edge).  Hoisting
    // cheap constants/addresses there makes them live across the whole loop
    // and forces RA to spill them into prologue frame slots.  Treat all
    // dominators of loop blocks like loop bodies for cheap remat hoists.
    let mut dominates_loop = vec![false; n];
    for v in 0..n {
        if !in_loop[v] {
            continue;
        }
        let mut x = v as u32;
        for _ in 0..n {
            if !dominates_loop[x as usize] {
                dominates_loop[x as usize] = true;
            }
            match dom.idom.get(x as usize).copied().flatten() {
                Some(p) if p != x => x = p,
                _ => break,
            }
        }
    }

    #[derive(Clone, Copy)]
    enum DefLoc {
        One(u32),
        Many,
    }
    let mut defs: HashMap<Reg, DefLoc> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            visit_inst_uses_defs(
                &inst.kind,
                |_| {},
                |d| {
                    if !matches!(d, Reg::Virt(_)) {
                        return;
                    }
                    match defs.get(&d) {
                        None => {
                            defs.insert(d, DefLoc::One(bb.id));
                        },
                        Some(DefLoc::One(_)) => {
                            defs.insert(d, DefLoc::Many);
                        },
                        Some(DefLoc::Many) => {},
                    }
                },
            );
        }
    }
    let operand_ready = |r: Reg, ncd: u32| -> bool {
        matches!(r, Reg::Virt(_))
            && matches!(defs.get(&r), Some(DefLoc::One(db)) if dom.dominates(*db, ncd))
    };

    #[derive(Clone, PartialEq, Eq, Hash)]
    enum CrossKey {
        Mov {
            src: Value,
            width: u8,
        },
        Lea {
            base: Reg,
            index: Option<(Reg, u8)>,
            disp: i64,
            width: u8,
        },
        Convert {
            src: Value,
            from: CvtType,
            to: CvtType,
        },
    }
    struct Cand {
        bid: u32,
        idx: usize,
        dst: Reg,
        width: u8,
    }
    // Deterministic collection order: block id / instruction index.
    let mut groups: Vec<(CrossKey, Vec<Cand>)> = Vec::new();
    let mut key_index: HashMap<CrossKey, usize> = HashMap::default();
    for bb in &mir.blocks {
        for (idx, inst) in bb.insts.iter().enumerate() {
            if inst.branch_only || inst.call_group.is_some() {
                continue;
            }
            let key = match &inst.kind {
                MirInstKind::Mov { dst, src, width } => {
                    if !matches!(dst, Reg::Virt(_))
                        || mir.vreg_class(*dst) != RegClass::Gp
                        || !matches!(*width, 4 | 8)
                        || mir.vreg_width(*dst) != *width
                    {
                        continue;
                    }
                    let ok_src = match src {
                        Value::Imm(_) => true,
                        Value::Reg(r) => {
                            matches!(r, Reg::Virt(_)) && mir.vreg_class(*r) == RegClass::Gp
                        },
                    };
                    if !ok_src {
                        continue;
                    }
                    CrossKey::Mov {
                        src: src.clone(),
                        width: *width,
                    }
                },
                MirInstKind::Lea {
                    dst,
                    base,
                    index,
                    disp,
                    width,
                } => {
                    if !matches!(dst, Reg::Virt(_))
                        || mir.vreg_class(*dst) != RegClass::Gp
                        || !matches!(*width, 4 | 8)
                        || !matches!(base, Reg::Virt(_))
                        || mir.vreg_class(*base) != RegClass::Gp
                    {
                        continue;
                    }
                    if let Some((idx_reg, _)) = index {
                        if !matches!(idx_reg, Reg::Virt(_))
                            || mir.vreg_class(*idx_reg) != RegClass::Gp
                        {
                            continue;
                        }
                    }
                    CrossKey::Lea {
                        base: *base,
                        index: *index,
                        disp: *disp,
                        width: *width,
                    }
                },
                MirInstKind::Convert { dst, src, from, to } => {
                    if from.is_float
                        || to.is_float
                        || !matches!(dst, Reg::Virt(_))
                        || mir.vreg_class(*dst) != RegClass::Gp
                        || !matches!(mir.vreg_width(*dst), 4 | 8)
                    {
                        continue;
                    }
                    let Value::Reg(sr) = src else { continue };
                    if !matches!(sr, Reg::Virt(_)) || mir.vreg_class(*sr) != RegClass::Gp {
                        continue;
                    }
                    CrossKey::Convert {
                        src: src.clone(),
                        from: *from,
                        to: *to,
                    }
                },
                _ => continue,
            };
            let dst = match &inst.kind {
                MirInstKind::Mov { dst, .. }
                | MirInstKind::Lea { dst, .. }
                | MirInstKind::Convert { dst, .. } => *dst,
                _ => unreachable!(),
            };
            let width = mir.vreg_width(dst);
            let gi = match key_index.get(&key) {
                Some(&i) => i,
                None => {
                    let i = groups.len();
                    key_index.insert(key.clone(), i);
                    groups.push((key, Vec::new()));
                    i
                },
            };
            groups[gi].1.push(Cand {
                bid: bb.id,
                idx,
                dst,
                width,
            });
        }
    }
    if groups.is_empty() {
        return false;
    }

    struct Plan {
        ncd: u32,
        kind: MirInstKind,
        template: MirInst,
        members: Vec<(u32, usize, Reg, u8)>,
    }
    let mut plans: Vec<Plan> = Vec::new();
    for (key, cands) in groups {
        let mut blocks: Vec<u32> = cands.iter().map(|c| c.bid).collect();
        blocks.sort_unstable();
        blocks.dedup();
        if blocks.len() < 2 {
            continue;
        }
        let mut ncd = blocks[0];
        let mut ok = true;
        for &b in &blocks[1..] {
            match dom.nearest_common_dominator(ncd, b) {
                Some(x) => ncd = x,
                None => {
                    ok = false;
                    break;
                },
            }
        }
        if !ok || blocks.contains(&ncd) {
            // Same block or dominated duplicate: handled by the main GVN.
            continue;
        }
        // Address formation and materialised constants are rematerialisable:
        // hoisting them into a loop-body dominator inflates live ranges and
        // causes frame spills (see sqlite3VdbeExec dispatch loop).  Keep them
        // local to their original blocks when the common dominator is in a
        // natural loop.
        let cheap_remat = matches!(
            &key,
            CrossKey::Lea { .. }
                | CrossKey::Mov {
                    src: Value::Imm(_),
                    ..
                }
                | CrossKey::Convert { .. }
        );
        if cheap_remat
            && (in_loop.get(ncd as usize).copied().unwrap_or(false)
                || dominates_loop.get(ncd as usize).copied().unwrap_or(false))
        {
            continue;
        }
        let operands_ok = match &key {
            CrossKey::Mov { src, .. } => match src {
                Value::Imm(_) => true,
                Value::Reg(r) => operand_ready(*r, ncd),
            },
            CrossKey::Lea { base, index, .. } => {
                operand_ready(*base, ncd) && index.is_none_or(|(r, _)| operand_ready(r, ncd))
            },
            CrossKey::Convert { src, .. } => match src {
                Value::Reg(r) => operand_ready(*r, ncd),
                Value::Imm(_) => true,
            },
        };
        if !operands_ok {
            continue;
        }
        let width = cands[0].width;
        if cands.iter().any(|c| c.width != width) {
            continue;
        }
        let template = mir.blocks[cands[0].bid as usize].insts[cands[0].idx].clone();
        let placeholder = Reg::Virt(0);
        let kind = match key {
            CrossKey::Mov { src, width } => MirInstKind::Mov {
                dst: placeholder,
                src,
                width,
            },
            CrossKey::Lea {
                base,
                index,
                disp,
                width,
            } => MirInstKind::Lea {
                dst: placeholder,
                base,
                index,
                disp,
                width,
            },
            CrossKey::Convert { src, from, to } => MirInstKind::Convert {
                dst: placeholder,
                src,
                from,
                to,
            },
        };
        plans.push(Plan {
            ncd,
            kind,
            template,
            members: cands
                .into_iter()
                .map(|c| (c.bid, c.idx, c.dst, c.width))
                .collect(),
        });
    }
    if plans.is_empty() {
        return false;
    }
    // Limit address/constant hoists at any one dominator.  A handful are
    // profitable, but hoisting a whole family of field addresses out of
    // sibling branches creates long live ranges that RA spills in every
    // successor.  Drop the cheap-remat plans when a dominator would receive
    // more than two of them; the individual block still computes its LEA.
    let mut cheap_per_ncd: HashMap<u32, usize> = HashMap::default();
    for p in &plans {
        if matches!(
            &p.kind,
            MirInstKind::Lea { .. }
                | MirInstKind::Mov {
                    src: Value::Imm(_),
                    ..
                }
                | MirInstKind::Convert { .. }
        ) {
            *cheap_per_ncd.entry(p.ncd).or_insert(0) += 1;
        }
    }
    plans.retain(|p| {
        !matches!(
            &p.kind,
            MirInstKind::Lea { .. }
                | MirInstKind::Mov {
                    src: Value::Imm(_),
                    ..
                }
                | MirInstKind::Convert { .. }
        ) || cheap_per_ncd.get(&p.ncd).copied().unwrap_or(0) <= 2
    });
    if plans.is_empty() {
        return false;
    }
    fn set_cross_dst(kind: &mut MirInstKind, new_dst: Reg) {
        match kind {
            MirInstKind::Mov { dst, .. }
            | MirInstKind::Lea { dst, .. }
            | MirInstKind::Convert { dst, .. } => *dst = new_dst,
            _ => {},
        }
    }
    // Deterministic application order.
    plans.sort_by_key(|p| {
        let m = p
            .members
            .iter()
            .map(|&(b, i, _, _)| (b, i))
            .min()
            .unwrap_or((0, 0));
        (p.ncd, m)
    });
    let mut changed = false;
    for mut plan in plans {
        let old_vreg = match &plan.template.kind {
            MirInstKind::Mov { dst, .. }
            | MirInstKind::Lea { dst, .. }
            | MirInstKind::Convert { dst, .. } => *dst,
            _ => unreachable!(),
        };
        let class = mir.vreg_class(old_vreg);
        let vw = mir.vreg_width(old_vreg);
        let ty = match old_vreg {
            Reg::Virt(v) => mir.vregs.get(v as usize).and_then(|i| i.ty.clone()),
            _ => None,
        };
        let new_dst = mir.new_vreg(class, vw, ty);
        set_cross_dst(&mut plan.kind, new_dst);
        for &(bid, idx, dst, w) in &plan.members {
            let inst = &mut mir.blocks[bid as usize].insts[idx];
            inst.kind = MirInstKind::Mov {
                dst,
                src: Value::Reg(new_dst),
                width: w,
            };
            inst.remat = None;
        }
        let mut new_inst = plan.template;
        new_inst.kind = plan.kind;
        // Keep rematerialization metadata for cheap constants moved out of
        // sibling branches; if RA still spills the merged value it can be
        // recreated at uses instead of occupying a frame slot.
        mir.blocks[plan.ncd as usize].insts.push(new_inst);
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Type;
    use crate::diagnostics::Span;

    fn sp() -> Span {
        Span::point("gvn_test.c", 1, 1)
    }

    fn function(widths: &[u8]) -> (MirFunction, Vec<Reg>) {
        let mut f = MirFunction::new("t".to_string(), Type::Int, Vec::new(), false);
        let mut regs = Vec::new();
        for &w in widths {
            regs.push(f.new_vreg(RegClass::Gp, w, None));
        }
        (f, regs)
    }

    fn block(id: u32, kinds: Vec<MirInstKind>, term: MirTerm) -> MirBlock {
        let mut b = MirBlock::new(id, format!("bb{id}"), format!(".L{id}"));
        b.insts = kinds.into_iter().map(|k| MirInst::new(k, sp())).collect();
        b.term = term;
        b
    }

    fn mov(dst: Reg, src: Value, width: u8) -> MirInstKind {
        MirInstKind::Mov { dst, src, width }
    }

    fn lea(dst: Reg, base: Reg, index: Reg) -> MirInstKind {
        MirInstKind::Lea {
            dst,
            base,
            index: Some((index, 1)),
            disp: 0,
            width: 4,
        }
    }

    fn ret_reg(r: Reg) -> MirTerm {
        MirTerm::Ret {
            val: Some(Value::Reg(r)),
            ret_ty: Type::Int,
        }
    }

    fn ret_imm(v: i64) -> MirTerm {
        MirTerm::Ret {
            val: Some(Value::Imm(v)),
            ret_ty: Type::Int,
        }
    }

    fn count_leas(f: &MirFunction) -> usize {
        f.blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Lea { .. }))
            .count()
    }

    #[test]
    fn call_window_does_not_extend_holder_live_range() {
        let (mut f, r) = function(&[4, 4, 4, 4]);
        let call = MirInst::new(
            MirInstKind::Call {
                direct: Some("callee".into()),
                indirect: None,
                args: Vec::new(),
                stack_bytes: 0,
                ret: None,
                clobbers: Vec::new(),
                sse_vararg_count: 0,
            },
            sp(),
        )
        .with_call_group(0);
        let mut entry = MirBlock::new(0, "entry".into(), ".L0".into());
        entry.insts = vec![
            MirInst::new(lea(r[2], r[0], r[1]), sp()),
            call,
            MirInst::new(lea(r[3], r[0], r[1]), sp()),
        ];
        entry.term = ret_reg(r[3]);
        f.blocks = vec![entry];
        f.entry = 0;
        optimize(&mut f);
        assert_eq!(
            count_leas(&f),
            2,
            "a holder defined before a call must not be reused after the call"
        );
    }

    #[test]
    fn dominated_duplicate_expression_is_eliminated() {
        let (mut f, r) = function(&[4, 4, 4, 4]);
        f.blocks = vec![
            block(0, vec![lea(r[2], r[0], r[1])], MirTerm::Jmp(1)),
            block(1, vec![lea(r[3], r[0], r[1])], ret_reg(r[3])),
        ];
        f.entry = 0;
        assert!(optimize(&mut f));
        assert_eq!(count_leas(&f), 1);
        match &f.blocks[1].term {
            MirTerm::Ret {
                val: Some(Value::Reg(x)),
                ..
            } => assert_eq!(*x, r[2]),
            other => panic!("unexpected return: {other:?}"),
        }
    }

    #[test]
    fn sibling_branch_expressions_are_not_merged() {
        let (mut f, r) = function(&[4, 4, 4, 4, 4]);
        let cond = MirInstKind::CmpSet {
            dst: r[2],
            lhs: Value::Reg(r[0]),
            rhs: Value::Imm(0),
            width: 4,
            signed: false,
            is_float: false,
            cc: Cc::Ne,
        };
        f.blocks = vec![
            block(
                0,
                vec![cond],
                MirTerm::Branch {
                    cond: r[2],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![lea(r[3], r[0], r[1])], ret_reg(r[3])),
            block(2, vec![lea(r[4], r[0], r[1])], ret_reg(r[4])),
        ];
        f.entry = 0;
        optimize(&mut f);
        assert_eq!(count_leas(&f), 2, "sibling expressions must remain distinct");
    }

    #[test]
    fn branch_predicate_facts_fold_dominated_compares() {
        let (mut f, r) = function(&[4, 4, 4, 4]);
        let cmp_e = |dst: Reg| MirInstKind::CmpSet {
            dst,
            lhs: Value::Reg(r[0]),
            rhs: Value::Imm(0),
            width: 4,
            signed: true,
            is_float: false,
            cc: Cc::E,
        };
        f.blocks = vec![
            block(
                0,
                vec![cmp_e(r[1])],
                MirTerm::Branch {
                    cond: r[1],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![cmp_e(r[2])], ret_reg(r[2])),
            block(2, vec![cmp_e(r[3])], ret_reg(r[3])),
        ];
        f.entry = 0;
        optimize(&mut f);
        assert_eq!(
            f.blocks[0]
                .insts
                .iter()
                .filter(|i| matches!(i.kind, MirInstKind::CmpSet { .. }))
                .count(),
            1
        );
        match &f.blocks[1].insts[0].kind {
            MirInstKind::Mov {
                src: Value::Imm(1), ..
            } => {},
            other => panic!("true edge compare not folded to 1: {other:?}"),
        }
        match &f.blocks[2].insts[0].kind {
            MirInstKind::Mov {
                src: Value::Imm(0), ..
            } => {},
            other => panic!("false edge compare not folded to 0: {other:?}"),
        }
    }

    #[test]
    fn constant_branch_is_folded_to_jump() {
        let (mut f, r) = function(&[4]);
        f.blocks = vec![
            block(
                0,
                vec![mov(r[0], Value::Imm(0), 4)],
                MirTerm::Branch {
                    cond: r[0],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![], ret_imm(1)),
            block(2, vec![], ret_imm(2)),
        ];
        f.entry = 0;
        assert!(optimize(&mut f));
        assert!(matches!(f.blocks[0].term, MirTerm::Jmp(2)));
    }

    #[test]
    fn load_cse_respects_memory_generation() {
        let (mut f, r) = function(&[8, 4, 4]);
        let load = |dst: Reg| MirInstKind::Load {
            dst,
            base: r[0],
            index: None,
            disp: 0,
            width: 4,
            signed: true,
            volatile: false,
        };
        f.blocks = vec![block(0, vec![load(r[1]), load(r[2])], ret_reg(r[2]))];
        f.entry = 0;
        optimize(&mut f);
        let loads = f
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Load { .. }))
            .count();
        assert_eq!(loads, 1);

        let (mut f2, r2) = function(&[8, 4, 4]);
        let load2 = |dst: Reg| MirInstKind::Load {
            dst,
            base: r2[0],
            index: None,
            disp: 0,
            width: 4,
            signed: true,
            volatile: false,
        };
        f2.blocks = vec![block(
            0,
            vec![
                load2(r2[1]),
                MirInstKind::Store {
                    base: r2[0],
                    index: None,
                    disp: 0,
                    src: Value::Imm(7),
                    width: 4,
                    volatile: false,
                },
                load2(r2[2]),
            ],
            ret_reg(r2[2]),
        )];
        f2.entry = 0;
        optimize(&mut f2);
        let loads2 = f2
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Load { .. }))
            .count();
        let forwarded = f2.blocks[0].insts.iter().any(|i| {
            matches!(
                i.kind,
                MirInstKind::Mov {
                    dst,
                    src: Value::Imm(7),
                    ..
                } if dst == r2[2]
            )
        });
        assert_eq!(loads2, 1, "store must invalidate the earlier load");
        assert!(forwarded, "post-store load should be forwarded from the store value");
    }

    #[test]
    fn load_cse_stays_block_local_across_sibling_dom_children() {
        // entry: v1 = *p; if (cond) goto body(2) else exit(1)
        // body: *p = 7; goto exit
        // exit: v3 = *p; return v3
        // The exit block may be visited before the body in dominator-tree
        // order; its load must not reuse the entry load because the body can
        // store to the same memory.
        let (mut f, r) = function(&[8, 4, 4, 4]);
        let load = |dst: Reg| MirInstKind::Load {
            dst,
            base: r[0],
            index: None,
            disp: 0,
            width: 4,
            signed: true,
            volatile: false,
        };
        f.blocks = vec![
            block(
                0,
                vec![load(r[1])],
                MirTerm::Branch {
                    cond: r[2],
                    width: 4,
                    t: 2,
                    f: 1,
                },
            ),
            block(1, vec![load(r[3])], ret_reg(r[3])),
            block(
                2,
                vec![MirInstKind::Store {
                    base: r[0],
                    index: None,
                    disp: 0,
                    src: Value::Imm(7),
                    width: 4,
                    volatile: false,
                }],
                MirTerm::Jmp(1),
            ),
        ];
        f.entry = 0;
        optimize(&mut f);
        let loads = f
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Load { .. }))
            .count();
        assert_eq!(loads, 2, "load crossed a sibling block that writes memory");
    }

    #[test]
    fn merge_resets_physical_register_facts() {
        let (mut f, r) = function(&[4, 4]);
        let rax = Reg::Phys(PhysReg::gp(0));
        f.blocks = vec![
            block(
                0,
                vec![mov(rax, Value::Imm(1), 8)],
                MirTerm::Branch {
                    cond: r[0],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![mov(rax, Value::Imm(2), 8)], MirTerm::Jmp(3)),
            block(2, vec![], MirTerm::Jmp(3)),
            block(
                3,
                vec![MirInstKind::CmpSet {
                    dst: r[1],
                    lhs: Value::Reg(rax),
                    rhs: Value::Imm(2),
                    width: 4,
                    signed: true,
                    is_float: false,
                    cc: Cc::E,
                }],
                ret_reg(r[1]),
            ),
        ];
        f.entry = 0;
        optimize(&mut f);
        assert!(
            matches!(f.blocks[3].insts[0].kind, MirInstKind::CmpSet { .. }),
            "physical value from one predecessor leaked into merge: {:?}",
            f.blocks[3].insts
        );
    }

    #[test]
    fn narrow_copy_does_not_alias_unknown_upper_bits() {
        let (mut f, r) = function(&[4, 4]);
        let rdi = Reg::Phys(PhysReg::gp(7));
        f.blocks = vec![block(
            0,
            vec![
                mov(r[0], Value::Reg(rdi), 8),
                mov(r[1], Value::Reg(r[0]), 4),
            ],
            ret_reg(r[1]),
        )];
        f.entry = 0;
        optimize(&mut f);
        let movs = f.blocks[0]
            .insts
            .iter()
            .filter(|i| matches!(i.kind, MirInstKind::Mov { .. }))
            .count();
        assert_eq!(movs, 2, "32-bit copy whose source upper half is unknown must not alias");
    }

    #[test]
    fn branch_zero_nonzero_facts_fold_rechecks() {
        let (mut f, r) = function(&[4]);
        f.blocks = vec![
            block(
                0,
                vec![],
                MirTerm::Branch {
                    cond: r[0],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(
                1,
                vec![],
                MirTerm::Branch {
                    cond: r[0],
                    width: 4,
                    t: 3,
                    f: 4,
                },
            ),
            block(
                2,
                vec![],
                MirTerm::Branch {
                    cond: r[0],
                    width: 4,
                    t: 5,
                    f: 6,
                },
            ),
            block(3, vec![], ret_imm(1)),
            block(4, vec![], ret_imm(2)),
            block(5, vec![], ret_imm(3)),
            block(6, vec![], ret_imm(4)),
        ];
        f.entry = 0;
        assert!(optimize(&mut f));
        assert!(matches!(f.blocks[1].term, MirTerm::Jmp(3)));
        assert!(matches!(f.blocks[2].term, MirTerm::Jmp(6)));
    }

    #[test]
    fn wide_immediates_keep_distinct_value_numbers() {
        let (mut f, r) = function(&[8, 8, 8]);
        let add = |dst: Reg, imm: i64| MirInstKind::Alu {
            op: AluOp::Add,
            dst,
            src: Value::Imm(imm),
            width: 8,
        };
        f.blocks = vec![block(
            0,
            vec![
                mov(r[1], Value::Reg(r[0]), 8),
                add(r[1], 0x1_0000_0000),
                mov(r[2], Value::Reg(r[0]), 8),
                add(r[2], 0x2_0000_0000),
            ],
            ret_reg(r[2]),
        )];
        f.entry = 0;
        optimize(&mut f);
        let adds = f.blocks[0]
            .insts
            .iter()
            .filter(|i| matches!(i.kind, MirInstKind::Alu { .. }))
            .count();
        assert_eq!(adds, 2, "wide immediates were truncated in value numbering");
        match &f.blocks[0].term {
            MirTerm::Ret {
                val: Some(Value::Reg(x)),
                ..
            } => assert_eq!(*x, r[2]),
            other => panic!("unexpected return: {other:?}"),
        }
    }

    #[test]
    fn two_address_pair_is_value_numbered() {
        let (mut f, r) = function(&[4, 4, 4, 4]);
        let add = |dst: Reg| MirInstKind::Alu {
            op: AluOp::Add,
            dst,
            src: Value::Reg(r[1]),
            width: 4,
        };
        f.blocks = vec![
            block(0, vec![mov(r[2], Value::Reg(r[0]), 4), add(r[2])], MirTerm::Jmp(1)),
            block(1, vec![mov(r[3], Value::Reg(r[0]), 4), add(r[3])], ret_reg(r[3])),
        ];
        f.entry = 0;
        assert!(optimize(&mut f));
        assert_eq!(f.blocks[1].insts.len(), 0);
        match &f.blocks[1].term {
            MirTerm::Ret {
                val: Some(Value::Reg(x)),
                ..
            } => assert_eq!(*x, r[2]),
            other => panic!("unexpected return: {other:?}"),
        }
    }
    #[test]
    fn cross_block_memory_forwarding_and_aliasing() {
        let load = |dst: Reg, base: Reg, disp: i64, width: u8| MirInstKind::Load {
            dst,
            base,
            index: None,
            disp,
            width,
            signed: false,
            volatile: false,
        };
        // Dominated duplicate load across a block boundary.
        let (mut f, r) = function(&[8, 4, 4]);
        f.blocks = vec![
            block(0, vec![load(r[1], r[0], 0, 4)], MirTerm::Jmp(1)),
            block(1, vec![load(r[2], r[0], 0, 4)], ret_reg(r[2])),
        ];
        f.entry = 0;
        assert!(optimize(&mut f));
        let loads = f
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Load { .. }))
            .count();
        assert_eq!(loads, 1, "dominated duplicate load should be forwarded");

        // Store-to-load forwarding of a full 64-bit immediate.
        let (mut f2, r2) = function(&[8, 8]);
        f2.blocks = vec![
            block(
                0,
                vec![MirInstKind::Store {
                    base: r2[0],
                    index: None,
                    disp: 0,
                    src: Value::Imm(7),
                    width: 8,
                    volatile: false,
                }],
                MirTerm::Jmp(1),
            ),
            block(1, vec![load(r2[1], r2[0], 0, 8)], ret_reg(r2[1])),
        ];
        f2.entry = 0;
        optimize(&mut f2);
        let loads2 = f2
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Load { .. }))
            .count();
        assert_eq!(loads2, 0, "load should be forwarded from the store");
        assert!(f2.blocks[1].insts.iter().any(|i| matches!(
            i.kind,
            MirInstKind::Mov {
                dst,
                src: Value::Imm(7),
                width: 8,
            } if dst == r2[1]
        )));

        // A non-overlapping same-base store preserves the availability fact.
        let (mut f3, r3) = function(&[8, 8, 8]);
        f3.blocks = vec![
            block(
                0,
                vec![
                    load(r3[1], r3[0], 0, 4),
                    MirInstKind::Store {
                        base: r3[0],
                        index: None,
                        disp: 4,
                        src: Value::Imm(1),
                        width: 4,
                        volatile: false,
                    },
                ],
                MirTerm::Jmp(1),
            ),
            block(1, vec![load(r3[2], r3[0], 0, 4)], ret_reg(r3[2])),
        ];
        f3.entry = 0;
        optimize(&mut f3);
        let loads3 = f3
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Load { .. }))
            .count();
        assert_eq!(loads3, 1, "non-overlapping field store must not kill load");

        // An overlapping store does invalidate it.
        let (mut f4, r4) = function(&[8, 8, 8]);
        f4.blocks = vec![
            block(
                0,
                vec![
                    load(r4[1], r4[0], 0, 4),
                    MirInstKind::Store {
                        base: r4[0],
                        index: None,
                        disp: 2,
                        src: Value::Imm(1),
                        width: 4,
                        volatile: false,
                    },
                ],
                MirTerm::Jmp(1),
            ),
            block(1, vec![load(r4[2], r4[0], 0, 4)], ret_reg(r4[2])),
        ];
        f4.entry = 0;
        optimize(&mut f4);
        let loads4 = f4
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| matches!(i.kind, MirInstKind::Load { .. }))
            .count();
        assert_eq!(loads4, 2, "overlapping partial store must kill load");
    }

    #[test]
    fn known_bits_removes_redundant_mask() {
        let (mut f, r) = function(&[8, 8]);
        let and = |dst: Reg, imm: i64| MirInstKind::Alu {
            op: AluOp::And,
            dst,
            src: Value::Imm(imm),
            width: 8,
        };
        f.blocks = vec![block(
            0,
            vec![
                mov(r[1], Value::Reg(r[0]), 8),
                and(r[1], 0xff),
                and(r[1], 0x1ff),
            ],
            ret_reg(r[1]),
        )];
        f.entry = 0;
        optimize(&mut f);
        let ands = f.blocks[0]
            .insts
            .iter()
            .filter(|i| matches!(i.kind, MirInstKind::Alu { op: AluOp::And, .. }))
            .count();
        assert_eq!(ands, 1, "wide mask implied by known zero bits is redundant");
    }

    #[test]
    fn known_bits_folds_impossible_compare_branch() {
        let (mut f, r) = function(&[8, 8, 8]);
        let and = MirInstKind::Alu {
            op: AluOp::And,
            dst: r[1],
            src: Value::Imm(0xff),
            width: 8,
        };
        let cmp = MirInstKind::CmpSet {
            dst: r[2],
            lhs: Value::Reg(r[1]),
            rhs: Value::Imm(0x100),
            width: 8,
            signed: false,
            is_float: false,
            cc: Cc::Ne,
        };
        f.blocks = vec![
            block(
                0,
                vec![mov(r[1], Value::Reg(r[0]), 8), and, cmp],
                MirTerm::Branch {
                    cond: r[2],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![], ret_imm(1)),
            block(2, vec![], ret_imm(0)),
        ];
        f.entry = 0;
        optimize(&mut f);
        assert!(
            matches!(f.blocks[0].term, MirTerm::Jmp(1)),
            "masked value cannot equal 0x100, so branch must fold to true"
        );
    }

    #[test]
    fn cross_dom_hoists_identical_lea_from_sibling_branches() {
        let (mut f, r) = function(&[4, 4, 4, 4, 4]);
        f.blocks = vec![
            block(
                0,
                vec![mov(r[0], Value::Imm(7), 4), mov(r[1], Value::Imm(9), 4)],
                MirTerm::Branch {
                    cond: r[2],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![lea(r[3], r[0], r[1])], MirTerm::Jmp(3)),
            block(2, vec![lea(r[4], r[0], r[1])], MirTerm::Jmp(3)),
            block(3, vec![], ret_reg(r[3])),
        ];
        f.entry = 0;
        assert!(cross_dom_numbering(&mut f));
        assert_eq!(count_leas(&f), 1, "identical sibling-branch lea hoisted");
        assert_eq!(f.vregs.len(), 6, "one fresh vreg for the hoisted result");
        assert!(f.blocks[0]
            .insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Lea { .. })));
        assert!(f.blocks[1]
            .insts
            .iter()
            .all(|i| matches!(i.kind, MirInstKind::Mov { .. })));
        assert!(f.blocks[2]
            .insts
            .iter()
            .all(|i| matches!(i.kind, MirInstKind::Mov { .. })));
    }

    #[test]
    fn cross_dom_skips_operand_with_multiple_defs() {
        let (mut f, r) = function(&[4, 4, 4, 4, 4]);
        f.blocks = vec![
            block(
                0,
                vec![mov(r[1], Value::Imm(5), 4)],
                MirTerm::Branch {
                    cond: r[2],
                    width: 4,
                    t: 1,
                    f: 2,
                },
            ),
            block(1, vec![mov(r[0], Value::Imm(1), 4), lea(r[3], r[0], r[1])], MirTerm::Jmp(3)),
            block(2, vec![mov(r[0], Value::Imm(2), 4), lea(r[4], r[0], r[1])], MirTerm::Jmp(3)),
            block(3, vec![], ret_reg(r[3])),
        ];
        f.entry = 0;
        assert!(!cross_dom_numbering(&mut f));
        assert_eq!(count_leas(&f), 2, "multi-def operand must not hoist");
    }
}
