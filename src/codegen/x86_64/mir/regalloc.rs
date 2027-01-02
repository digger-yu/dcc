// src/codegen/x86_64/mir/regalloc.rs - Global graph-coloring register allocator.
//
// This is the MIR register allocator, not the legacy per-base-name home
// allocator in `ssa/regalloc.rs`.  It works on the whole CFG:
//
//   1. CFG liveness over virtual and physical registers;
//   2. interference graph, including pre-coloured physical registers and call
//      clobber definitions (this is the per-call caller-saved live window);
//   3. iterated register coalescing (conservative Briggs/George) of moves;
//   4. Chaitin-Briggs simplify/select graph colouring;
//   5. spill-slot colouring (non-overlapping spills share a stack slot);
//   6. rematerialization of constants/symbol addresses/cheap FP constants.

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};

use super::ir::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AllocLoc {
    Phys(PhysReg),
    Spill(u32),
    Remat(RematKind),
}

#[derive(Clone, Debug)]
pub struct CallWindow {
    pub block: u32,
    pub inst: usize,
    /// Registers live immediately after this call.
    pub live: Vec<Reg>,
}

/// A caller-saved physical register that holds a value live across a call
/// window and therefore has to be saved before the window and restored after
/// it.  `group` is the `call_group` id assigned by instruction selection.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WindowSave {
    pub group: u32,
    pub reg: PhysReg,
}

#[derive(Clone, Debug, Default)]
pub struct AllocStats {
    pub vregs: usize,
    pub coalesced_moves: usize,
    pub spilled: usize,
    pub rematerialized: usize,
    pub spill_slots: usize,
    pub calls: usize,
}

/// Linear live-interval summary for a virtual register.  Positions are
/// (block id in layout order, instruction index) and `weight` accumulates
/// static loop/block hotness for spill decisions and diagnostics.
#[derive(Clone, Debug)]
pub struct LiveInterval {
    pub vreg: u32,
    pub start: (u32, usize),
    pub end: (u32, usize),
    pub weight: f64,
    /// Hotness derived from `weight` (block weights); preserved separately so
    /// that profile-guided data can replace it later without changing the struct.
    pub hotness: f64,
}

#[derive(Clone, Debug)]
pub struct RegAllocResult {
    pub locs: Vec<AllocLoc>,
    pub spill_slot_count: u32,
    pub call_windows: Vec<CallWindow>,
    /// Per-call caller-saved live-window save/restore requirements.
    pub window_saves: Vec<WindowSave>,
    /// Registers live at the exit of each basic block.  The frame rewriter
    /// reconstructs per-instruction live sets block by block instead of
    /// retaining a full-function set per instruction.
    pub block_live_out: Vec<BTreeSet<Reg>>,
    pub stats: AllocStats,
    /// Physical registers actually written by the function (including fixed
    /// ABI uses), used by frame layout to save callee-saved registers.
    pub used_phys: HashSet<PhysReg>,
    pub live_intervals: Vec<LiveInterval>,
    pub block_weights: Vec<f64>,
    pub call_masks: BTreeMap<u32, CallRegMask>,
}

fn reg_class(mir: &MirFunction, r: Reg) -> RegClass {
    mir.vreg_class(r)
}

/// Dense bitset for CFG liveness.  Virtual registers occupy `0..nvregs`;
/// physical registers occupy a fixed 32-bit tail (16 GP + 16 XMM).  Liveness
/// unions/intersections become word-wise OR/AND instead of per-block BTreeSet
/// allocations, which dominates register allocation on large functions.
#[derive(Clone, Debug)]
struct LiveSet {
    bits: Vec<u64>,
    nv: usize,
}

impl LiveSet {
    fn new(nv: usize) -> Self {
        let total = nv + 32;
        Self {
            bits: vec![0u64; total.div_ceil(64)],
            nv,
        }
    }

    fn index(&self, r: Reg) -> usize {
        match r {
            Reg::Virt(v) => v as usize,
            Reg::Phys(p) => {
                self.nv
                    + match p.class {
                        RegClass::Gp => p.num as usize,
                        RegClass::Xmm => 16 + p.num as usize,
                    }
            },
        }
    }

    fn reg_at(&self, idx: usize) -> Reg {
        if idx < self.nv {
            Reg::Virt(idx as u32)
        } else {
            let off = idx - self.nv;
            if off < 16 {
                Reg::Phys(PhysReg::gp(off as u8))
            } else {
                Reg::Phys(PhysReg {
                    class: RegClass::Xmm,
                    num: (off - 16) as u8,
                })
            }
        }
    }

    fn insert(&mut self, r: Reg) {
        let i = self.index(r);
        if let Some(w) = self.bits.get_mut(i >> 6) {
            *w |= 1u64 << (i & 63);
        }
    }

    fn remove(&mut self, r: Reg) {
        let i = self.index(r);
        if let Some(w) = self.bits.get_mut(i >> 6) {
            *w &= !(1u64 << (i & 63));
        }
    }

    fn contains(&self, r: Reg) -> bool {
        let i = self.index(r);
        self.bits
            .get(i >> 6)
            .is_some_and(|w| *w & (1u64 << (i & 63)) != 0)
    }

    fn iter(&self) -> impl Iterator<Item = Reg> + '_ {
        let nv = self.nv;
        self.bits.iter().enumerate().flat_map(move |(wi, word)| {
            let mut w = *word;
            std::iter::from_fn(move || {
                if w == 0 {
                    None
                } else {
                    let bit = w.trailing_zeros() as usize;
                    w &= w - 1;
                    let idx = wi * 64 + bit;
                    if idx < nv {
                        Some(Reg::Virt(idx as u32))
                    } else {
                        let off = idx - nv;
                        if off < 16 {
                            Some(Reg::Phys(PhysReg::gp(off as u8)))
                        } else {
                            Some(Reg::Phys(PhysReg {
                                class: RegClass::Xmm,
                                num: (off - 16) as u8,
                            }))
                        }
                    }
                }
            })
        })
    }

    fn len(&self) -> usize {
        self.bits.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// `self |= other`; returns whether any bit changed.
    fn union_with(&mut self, other: &LiveSet) -> bool {
        let mut changed = false;
        for (dst, src) in self.bits.iter_mut().zip(other.bits.iter()) {
            let next = *dst | *src;
            if next != *dst {
                *dst = next;
                changed = true;
            }
        }
        changed
    }
}

const MAX_EFFECT_REGS: usize = 48;

/// Fixed-capacity register list used by the instruction effect descriptor.
/// Most instructions have at most four operands and even inline asm is capped
/// at 31 clobbers, so this avoids a heap allocation on every use/def query.
#[derive(Clone, Copy)]
pub(crate) struct RegBuf {
    regs: [Reg; MAX_EFFECT_REGS],
    len: usize,
}
impl std::ops::Deref for RegBuf {
    type Target = [Reg];
    fn deref(&self) -> &[Reg] {
        &self.regs[..self.len]
    }
}
impl<'a> IntoIterator for &'a RegBuf {
    type Item = &'a Reg;
    type IntoIter = std::slice::Iter<'a, Reg>;
    fn into_iter(self) -> Self::IntoIter {
        self.regs[..self.len].iter()
    }
}
impl IntoIterator for RegBuf {
    type Item = Reg;
    type IntoIter = std::iter::Take<std::array::IntoIter<Reg, MAX_EFFECT_REGS>>;
    fn into_iter(self) -> Self::IntoIter {
        self.regs.into_iter().take(self.len)
    }
}

impl RegBuf {
    fn new() -> Self {
        Self {
            regs: [Reg::Virt(0); MAX_EFFECT_REGS],
            len: 0,
        }
    }

    fn push(&mut self, r: Reg) {
        if self.len < MAX_EFFECT_REGS {
            self.regs[self.len] = r;
            self.len += 1;
        }
    }

    fn contains(&self, r: &Reg) -> bool {
        self.regs[..self.len].contains(r)
    }

    fn extend_mem(&mut self, m: &MemOperand) {
        if m.sym.is_none() {
            self.push(m.base);
        }
        if let Some((idx, _)) = m.index {
            self.push(idx);
        }
    }

    pub(crate) fn as_slice(&self) -> &[Reg] {
        &self.regs[..self.len]
    }
}

fn push_value_reg(v: &Value, out: &mut RegBuf) {
    if let Value::Reg(r) = v {
        out.push(*r);
    }
}

/// Returns (uses, defs) for one instruction in fixed-capacity stack buffers
/// (no heap allocation per instruction).
pub(crate) fn inst_uses_defs(_mir: &MirFunction, inst: &MirInst) -> (RegBuf, RegBuf) {
    inst_uses_defs_raw(inst)
}

/// Pure instruction use/def accessor that does not need a `MirFunction`.
pub(crate) fn inst_uses_defs_raw(inst: &MirInst) -> (RegBuf, RegBuf) {
    inst_uses_defs_kind(&inst.kind)
}

/// Visit all uses and definitions of an instruction without allocating.
/// This is the canonical operand descriptor; the `Vec` returning helpers are
/// thin wrappers for callers that need to own the lists.
pub(crate) fn visit_inst_uses_defs(
    kind: &MirInstKind,
    mut on_use: impl FnMut(Reg),
    mut on_def: impl FnMut(Reg),
) {
    let (uses, defs) = collect_uses_defs(kind);
    for &r in uses.as_slice() {
        on_use(r);
    }
    for &r in defs.as_slice() {
        on_def(r);
    }
}

pub(crate) fn visit_inst_uses(kind: &MirInstKind, mut on_use: impl FnMut(Reg)) {
    let (uses, _) = collect_uses_defs(kind);
    for &r in uses.as_slice() {
        on_use(r);
    }
}

pub(crate) fn visit_inst_defs(kind: &MirInstKind, mut on_def: impl FnMut(Reg)) {
    let (_, defs) = collect_uses_defs(kind);
    for &r in defs.as_slice() {
        on_def(r);
    }
}

fn collect_uses_defs(kind: &MirInstKind) -> (RegBuf, RegBuf) {
    use MirInstKind::*;
    let mut uses = RegBuf::new();
    let mut defs = RegBuf::new();
    match kind {
        Mov { dst, src, .. } => {
            push_value_reg(src, &mut uses);
            defs.push(*dst);
        },
        AddrOf { dst, .. }
        | StringAddr { dst, .. }
        | FrameAddr { dst, .. }
        | FloatConst { dst, .. } => {
            defs.push(*dst);
        },
        Lea {
            dst, base, index, ..
        } => {
            uses.push(*base);
            if let Some((idx, _)) = index {
                uses.push(*idx);
            }
            defs.push(*dst);
        },
        Load {
            dst, base, index, ..
        } => {
            uses.push(*base);
            if let Some((idx, _)) = index {
                uses.push(*idx);
            }
            defs.push(*dst);
        },
        Store {
            base, index, src, ..
        } => {
            uses.push(*base);
            if let Some((idx, _)) = index {
                uses.push(*idx);
            }
            push_value_reg(src, &mut uses);
        },
        LoadSym { dst, index, .. } => {
            if let Some((idx, _)) = index {
                uses.push(*idx);
            }
            defs.push(*dst);
        },
        StoreSym { index, src, .. } => {
            if let Some((idx, _)) = index {
                uses.push(*idx);
            }
            push_value_reg(src, &mut uses);
        },
        LeaSym { dst, index, .. } => {
            if let Some((idx, _)) = index {
                uses.push(*idx);
            }
            defs.push(*dst);
        },
        AluMem { dst, mem, .. } => {
            uses.push(*dst);
            uses.extend_mem(mem);
            defs.push(*dst);
        },
        MemAlu { mem, src, .. } => {
            uses.extend_mem(mem);
            push_value_reg(src, &mut uses);
        },
        CmpSetMem { dst, lhs, mem, .. } => {
            push_value_reg(lhs, &mut uses);
            uses.extend_mem(mem);
            defs.push(*dst);
        },
        CmovMem {
            dst,
            cond,
            mem,
            else_,
            ..
        } => {
            push_value_reg(cond, &mut uses);
            uses.extend_mem(mem);
            push_value_reg(else_, &mut uses);
            defs.push(*dst);
        },
        Alu { dst, src, .. } | Imul { dst, src, .. } => {
            uses.push(*dst);
            push_value_reg(src, &mut uses);
            defs.push(*dst);
        },
        Unary { dst, .. }
        | FloatNeg { dst, .. }
        | Bswap { dst, .. }
        | FloatAbs { dst, .. }
        | FloatRound { dst, .. }
        | BitScan { dst, .. } => {
            uses.push(*dst);
            defs.push(*dst);
        },
        OverflowOp {
            result,
            overflow,
            lhs,
            rhs,
            ..
        } => {
            push_value_reg(lhs, &mut uses);
            push_value_reg(rhs, &mut uses);
            defs.push(*result);
            defs.push(*overflow);
        },
        Fence | Trap { .. } => {},
        Prefetch { base, .. } => uses.push(*base),
        Shift { dst, count, .. } => {
            uses.push(*dst);
            push_value_reg(count, &mut uses);
            defs.push(*dst);
        },
        Div { divisor, .. } => {
            uses.push(*divisor);
            // The fixed rax:rdx pair is read and written.
            uses.push(Reg::Phys(PhysReg::gp(0)));
            uses.push(Reg::Phys(PhysReg::gp(2)));
            defs.push(Reg::Phys(PhysReg::gp(0)));
            defs.push(Reg::Phys(PhysReg::gp(2)));
        },
        MulWide { b } => {
            uses.push(*b);
            // `mul` reads the accumulator it also writes: %rax holds `a` (the
            // lowering moves it there) and both %rax and %rdx are defined.
            uses.push(Reg::Phys(PhysReg::gp(0)));
            defs.push(Reg::Phys(PhysReg::gp(0)));
            defs.push(Reg::Phys(PhysReg::gp(2)));
        },
        SetRdxSign { .. } => {
            uses.push(Reg::Phys(PhysReg::gp(0)));
            defs.push(Reg::Phys(PhysReg::gp(2)));
        },
        CmpSet { dst, lhs, rhs, .. } => {
            push_value_reg(lhs, &mut uses);
            push_value_reg(rhs, &mut uses);
            defs.push(*dst);
        },
        FloatAlu { dst, src, .. } => {
            uses.push(*dst);
            uses.push(*src);
            defs.push(*dst);
        },
        Convert { dst, src, .. } => {
            push_value_reg(src, &mut uses);
            defs.push(*dst);
        },
        Select {
            dst,
            cond,
            then_,
            else_,
        } => {
            uses.push(*cond);
            push_value_reg(then_, &mut uses);
            push_value_reg(else_, &mut uses);
            defs.push(*dst);
        },
        Cmov {
            dst,
            cond,
            then_,
            else_,
            ..
        } => {
            push_value_reg(cond, &mut uses);
            push_value_reg(then_, &mut uses);
            push_value_reg(else_, &mut uses);
            defs.push(*dst);
        },
        CmovCmp {
            dst,
            lhs,
            rhs,
            then_,
            else_,
            ..
        } => {
            push_value_reg(lhs, &mut uses);
            push_value_reg(rhs, &mut uses);
            push_value_reg(then_, &mut uses);
            push_value_reg(else_, &mut uses);
            defs.push(*dst);
        },
        CallRaw {
            dst,
            indirect,
            args,
            ..
        } => {
            if let Some(r) = indirect {
                uses.push(*r);
            }
            for (v, _) in args {
                push_value_reg(v, &mut uses);
            }
            if let Some(d) = dst {
                defs.push(*d);
            }
        },
        Call {
            indirect,
            args,
            ret,
            clobbers,
            ..
        } => {
            if let Some(r) = indirect {
                uses.push(*r);
            }
            for a in args {
                uses.push(Reg::Phys(*a));
            }
            for c in clobbers {
                defs.push(Reg::Phys(*c));
            }
            if let Some(r) = ret {
                let rr = Reg::Phys(*r);
                if !defs.contains(&rr) {
                    defs.push(rr);
                }
            }
        },
        StoreOutgoing { src, .. } => {
            push_value_reg(src, &mut uses);
        },
        X87Bin { dst, lhs, rhs, .. } => {
            uses.extend_mem(dst);
            uses.extend_mem(lhs);
            uses.extend_mem(rhs);
        },
        X87Un { dst, src, .. } => {
            uses.extend_mem(dst);
            uses.extend_mem(src);
        },
        X87Cmp { dst, lhs, rhs, .. } => {
            uses.extend_mem(lhs);
            uses.extend_mem(rhs);
            defs.push(*dst);
        },
        X87Cvt {
            dst, src, scratch, ..
        } => {
            uses.extend_mem(dst);
            uses.extend_mem(src);
            if let Some(sc) = scratch {
                uses.extend_mem(sc);
            }
        },
        X87StoreSt0 { dst } => uses.extend_mem(dst),
        X87Env { op, dst, mem } => {
            if let Some(m) = mem {
                uses.extend_mem(m);
            }
            if let Some(d) = dst {
                defs.push(*d);
                if matches!(op, X87EnvOp::FnstswAx) {
                    defs.push(Reg::Phys(PhysReg::gp(0)));
                }
            }
        },
        AtomicRmw { dst, .. } => {
            defs.push(*dst);
            for n in [0u8, 1, 2, 6] {
                defs.push(Reg::Phys(PhysReg::gp(n)));
            }
        },
        AtomicCas { dst, .. } => {
            defs.push(*dst);
            for n in [0u8, 1, 2] {
                defs.push(Reg::Phys(PhysReg::gp(n)));
            }
        },
        LabelAddr { dst, .. } => defs.push(*dst),
        InlineAsm(ia) => {
            for p in inline_asm_clobbers(ia) {
                defs.push(Reg::Phys(p));
            }
        },
        GsMem {
            op, dst, addr, src, ..
        } => {
            uses.push(*addr);
            if let Some(v) = src {
                push_value_reg(v, &mut uses);
            }
            if matches!(op, GsMemOp::Load) {
                if let Some(d) = dst {
                    defs.push(*d);
                }
            }
        },
        SpillLoad { dst, .. } => defs.push(*dst),
        SpillStore { src, .. } => push_value_reg(src, &mut uses),
        Nop => {},
    }
    (uses, defs)
}

/// Same as `inst_uses_defs_raw`, but for an instruction kind without
/// constructing a full `MirInst`.
pub(crate) fn inst_uses_defs_kind(kind: &MirInstKind) -> (RegBuf, RegBuf) {
    collect_uses_defs(kind)
}

pub(crate) fn visit_term_uses(term: &MirTerm, mut on_use: impl FnMut(Reg)) {
    match term {
        MirTerm::Branch { cond, .. } => on_use(*cond),
        MirTerm::Ret {
            val: Some(Value::Reg(r)),
            ..
        } => on_use(*r),
        MirTerm::IndirectJump { target, .. } => on_use(*target),
        MirTerm::Jmp(_) | MirTerm::Ret { .. } | MirTerm::Unreachable => {},
    }
}

pub(crate) fn term_uses(term: &MirTerm, out: &mut Vec<Reg>) {
    visit_term_uses(term, |r| out.push(r));
}

/// Max-heap key ordered as "lowest spill score first, then lowest Reg".
/// Keeps the exact selection order of the old linear scan while making degree
/// updates O(log V) instead of rescanning every remaining node per pick.
#[derive(Clone, Copy, Debug)]
struct SpillKey {
    score: f64,
    deg: usize,
    r: Reg,
}

impl PartialEq for SpillKey {
    fn eq(&self, other: &Self) -> bool {
        self.r == other.r && self.deg == other.deg && self.score == other.score
    }
}

impl Eq for SpillKey {}

impl PartialOrd for SpillKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SpillKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Smaller score is greater (popped first from BinaryHeap).
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| other.r.cmp(&self.r))
            .then_with(|| other.deg.cmp(&self.deg))
    }
}

#[derive(Clone, Copy)]
struct MoveEdge {
    a: Reg,
    b: Reg,
    weight: f64,
    phi: bool,
}

struct Graph {
    nodes: HashSet<Reg>,
    adj: HashMap<Reg, HashSet<Reg>>,
    moves: Vec<MoveEdge>,
    alias: HashMap<Reg, Reg>,
}

impl Graph {
    fn new() -> Self {
        Self {
            nodes: HashSet::default(),
            adj: HashMap::default(),
            moves: Vec::new(),
            alias: HashMap::default(),
        }
    }

    fn add_node(&mut self, r: Reg) {
        if self.nodes.insert(r) {
            self.adj.entry(r).or_default();
        }
    }

    fn add_edge(&mut self, a: Reg, b: Reg) {
        if a == b {
            return;
        }
        if self.nodes.insert(a) {
            self.adj.entry(a).or_default();
        }
        if self.nodes.insert(b) {
            self.adj.entry(b).or_default();
        }
        if let Some(s) = self.adj.get_mut(&a) {
            s.insert(b);
        }
        if let Some(s) = self.adj.get_mut(&b) {
            s.insert(a);
        }
    }

    fn resolve(&self, mut r: Reg) -> Reg {
        let mut guard = 0;
        while let Some(&n) = self.alias.get(&r) {
            if n == r || guard > 100000 {
                break;
            }
            r = n;
            guard += 1;
        }
        r
    }

    fn degree(&self, r: Reg) -> usize {
        self.adj.get(&r).map(|s| s.len()).unwrap_or(0)
    }

    fn merge(&mut self, keep: Reg, drop: Reg) {
        if keep == drop {
            return;
        }
        self.alias.insert(drop, keep);
        self.add_node(keep);
        let neighbors: Vec<Reg> = self
            .adj
            .remove(&drop)
            .map(|s| s.into_iter().collect())
            .unwrap_or_default();
        self.adj.remove(&drop);
        self.nodes.remove(&drop);
        for n in neighbors {
            if let Some(set) = self.adj.get_mut(&n) {
                set.remove(&drop);
                if n != keep {
                    set.insert(keep);
                }
            }
            if n != keep {
                self.adj.entry(keep).or_default().insert(n);
            } else {
                if let Some(set) = self.adj.get_mut(&keep) {
                    set.remove(&drop);
                    set.remove(&keep);
                }
            }
        }
    }

    fn coalesce(
        &mut self,
        mir: &MirFunction,
        k_gp: usize,
        k_xmm: usize,
        window_nodes: &mut HashSet<Reg>,
    ) {
        // Iterated coalescing without cloning/sorting the move list after
        // every merge.  Raw move endpoints stay in place and are resolved
        // through the alias map, which keeps large functions linear in the
        // number of passes rather than quadratic in merges.
        loop {
            let mut changed = false;
            let mut idx = 0usize;
            while idx < self.moves.len() {
                let edge = self.moves[idx];
                let a = self.resolve(edge.a);
                let b = self.resolve(edge.b);
                if a == b {
                    idx += 1;
                    continue;
                }
                let ca = reg_class(mir, a);
                let cb = reg_class(mir, b);
                if ca != cb {
                    idx += 1;
                    continue;
                }
                let k = if ca == RegClass::Xmm { k_xmm } else { k_gp };
                if self.adj.get(&a).is_some_and(|s| s.contains(&b)) {
                    idx += 1;
                    continue;
                }
                let a_phys = a.is_phys();
                let b_phys = b.is_phys();
                if a_phys && b_phys {
                    idx += 1;
                    continue;
                }
                let ok = if a_phys || b_phys {
                    let (pnode, vnode) = if a_phys { (a, b) } else { (b, a) };
                    // Never coalesce a virtual value with the stack pointer:
                    // %rsp is not an allocatable colour, and turning a copy of
                    // it into the value itself would make subsequent arithmetic
                    // clobber the live stack frame.
                    if matches!(pnode, Reg::Phys(p) if p.class == RegClass::Gp && p.num == 4) {
                        idx += 1;
                        continue;
                    }
                    // A value live across a call window must not be coalesced
                    // into a caller-saved physical register: its color would be
                    // pinned to a register the callee clobbers, forcing a
                    // spill/reload pair or a per-call save/restore window.  Keep
                    // the copy so the coloring phase can place it in a
                    // callee-saved register (or spill it deliberately).
                    if window_nodes.contains(&vnode)
                        && matches!(pnode, Reg::Phys(p)
                            if p.class == RegClass::Gp && is_caller_saved_phys(p))
                    {
                        idx += 1;
                        continue;
                    }
                    // George: every neighbor of v is precoloured or low-degree
                    // or already adjacent to the precoloured node.
                    let mut ok = true;
                    if let Some(ns) = self.adj.get(&vnode) {
                        for n in ns {
                            if n.is_phys() {
                                continue;
                            }
                            if self.adj.get(&pnode).is_some_and(|s| s.contains(n)) {
                                continue;
                            }
                            if self.degree(*n) >= k {
                                ok = false;
                                break;
                            }
                        }
                    }
                    ok
                } else {
                    // Briggs: combined significant-degree neighbors < K.
                    // Allow a tunable slack for copy-related loop/phi values
                    // whose coalescing saves hot register copies even if their
                    // combined degree is slightly above K.
                    static EXTRA: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
                    let extra = EXTRA
                        .get_or_init(|| {
                            std::env::var("DCC_MIR_RA_COALESCE_EXTRA")
                                .ok()
                                .and_then(|v| v.parse::<usize>().ok())
                        })
                        .unwrap_or(if mir.blocks.len() >= 256 { 64 } else { 0 });
                    let mut sig: HashSet<Reg> = HashSet::default();
                    if let Some(ns) = self.adj.get(&a) {
                        for n in ns {
                            if *n != b && self.degree(*n) >= k {
                                sig.insert(*n);
                            }
                        }
                    }
                    if let Some(ns) = self.adj.get(&b) {
                        for n in ns {
                            if *n != a && self.degree(*n) >= k {
                                sig.insert(*n);
                            }
                        }
                    }
                    sig.len() < k + extra
                };
                if !ok {
                    idx += 1;
                    continue;
                }
                let (keep, drop) = if a_phys {
                    (a, b)
                } else if b_phys {
                    (b, a)
                } else {
                    if a <= b {
                        (a, b)
                    } else {
                        (b, a)
                    }
                };
                if window_nodes.contains(&drop) {
                    window_nodes.insert(keep);
                }
                self.merge(keep, drop);
                changed = true;
                // Re-examine the same move slot; it may now resolve to keep
                // and collapse to a self-move, or its rewritten endpoint may
                // enable further coalescing.
            }
            if !changed {
                break;
            }
        }
    }
}

fn collect_remat_candidates(mir: &MirFunction) -> HashMap<Reg, RematKind> {
    let mut defs: HashMap<Reg, usize> = HashMap::default();
    let mut cand: HashMap<Reg, RematKind> = HashMap::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (_uses, defs_r) = inst_uses_defs(mir, inst);
            for &d in &defs_r {
                *defs.entry(d).or_insert(0) += 1;
            }
            // Infer rematerialization for cheap constant/address definitions
            // even when a pass created them without carrying the lower's remat
            // tag (e.g. constants selected late in isel or folded copies).
            let inferred = inst.remat.clone().or_else(|| match &inst.kind {
                MirInstKind::Mov {
                    dst: Reg::Virt(v),
                    src: Value::Imm(x),
                    width,
                } if matches!(*width, 4 | 8)
                    && mir
                        .vregs
                        .get(*v as usize)
                        .is_some_and(|i| i.class == RegClass::Gp) =>
                {
                    Some(RematKind::Imm(*x))
                },
                MirInstKind::FloatConst {
                    dst: Reg::Virt(_),
                    bits,
                    width,
                } => Some(RematKind::Float {
                    bits: *bits,
                    width: *width,
                }),
                MirInstKind::AddrOf {
                    dst: Reg::Virt(_),
                    sym,
                    is_func,
                } => Some(RematKind::Sym {
                    name: sym.clone(),
                    is_func: *is_func,
                }),
                MirInstKind::FrameAddr {
                    dst: Reg::Virt(_),
                    slot,
                    addend,
                } => Some(RematKind::FrameAddr {
                    slot: *slot,
                    addend: *addend,
                }),
                _ => None,
            });
            if let Some(r) = &inferred {
                if defs_r.len() == 1 {
                    if let Reg::Virt(v) = defs_r[0] {
                        cand.insert(Reg::Virt(v), r.clone());
                    }
                }
            }
        }
    }
    cand.retain(|r, _| defs.get(r).copied() == Some(1));
    cand
}

/// Static loop/block hotness: back edges discovered by DFS add a weight bonus
/// to every block in the natural loop.  Deterministic and linear in CFG size.
pub(crate) fn compute_block_weights(mir: &MirFunction) -> Vec<f64> {
    let n = mir.blocks.len();
    let mut weights = vec![1.0f64; n];
    if n == 0 || (mir.entry as usize) >= n {
        return weights;
    }
    let mut color = vec![0u8; n];
    let mut back_edges: Vec<(u32, u32)> = Vec::new();
    fn dfs(u: u32, mir: &MirFunction, color: &mut [u8], back_edges: &mut Vec<(u32, u32)>) {
        color[u as usize] = 1;
        for v in mir.succs(u) {
            if (v as usize) >= color.len() {
                continue;
            }
            match color[v as usize] {
                0 => dfs(v, mir, color, back_edges),
                1 => back_edges.push((u, v)),
                _ => {},
            }
        }
        color[u as usize] = 2;
    }
    dfs(mir.entry, mir, &mut color, &mut back_edges);
    back_edges.sort_unstable();
    back_edges.dedup();
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); n];
    for b in 0..n {
        for s in mir.succs(b as u32) {
            if (s as usize) < n {
                preds[s as usize].push(b as u32);
            }
        }
    }
    // PGO can mark the whole function hot/cold; use it to strengthen/weaken
    // the loop-body spill/layout bias while keeping the average-relative
    // hotness factor meaningful.  Defaults match the previous static 8.0.
    let loop_bonus = if mir.is_hot {
        16.0
    } else if mir.is_cold {
        4.0
    } else {
        8.0
    };
    for &(latch, header) in &back_edges {
        let mut seen = vec![false; n];
        let mut stack = vec![latch];
        let mut body_count = 0usize;
        while let Some(b) = stack.pop() {
            if (b as usize) >= n || seen[b as usize] || b == header {
                continue;
            }
            seen[b as usize] = true;
            body_count += 1;
            weights[b as usize] += loop_bonus;
            for &p in &preds[b as usize] {
                if !seen[p as usize] && p != header {
                    stack.push(p);
                }
            }
        }
        if (header as usize) < n {
            // The loop header and latch execute once per iteration; body
            // blocks (especially huge switch cases) only execute when their
            // path is taken.  Give the control blocks extra weight so
            // loop-carried dispatch state (pc/pOp/counters) is protected
            // ahead of case-local values during register allocation.
            static HEADER_FACTOR: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
            let factor = *HEADER_FACTOR.get_or_init(|| {
                std::env::var("DCC_MIR_RA_LOOP_WEIGHT")
                    .ok()
                    .and_then(|v| v.parse::<f64>().ok())
                    .unwrap_or(8.0)
            });
            // A huge switch dispatch loop has hundreds of mutually exclusive
            // case blocks; static additive body weights make a value used in
            // many cases look hotter than a loop-carried value updated once
            // per dispatch.  Scale the header weight by the natural-loop size
            // so control state (nVmStep/pc/pOp) outranks case-local values.
            weights[header as usize] += loop_bonus * (factor + body_count as f64);
            if (latch as usize) < n && latch != header {
                weights[latch as usize] += loop_bonus * (factor * 0.5 + body_count as f64 * 0.25);
            }
        }
    }
    weights
}

/// Blocks that are headers or latches of natural loops discovered by DFS
/// back edges.  Used as a targeted bonus for loop-carried values: a value
/// touched on every loop-control edge is far more valuable in a callee-saved
/// register than its static use count across many mutually exclusive switch
/// cases suggests, without perturbing the general block layout weights.
fn loop_control_blocks(mir: &MirFunction) -> Vec<bool> {
    let n = mir.blocks.len();
    let mut control = vec![false; n];
    if n == 0 || (mir.entry as usize) >= n {
        return control;
    }
    let mut color = vec![0u8; n];
    let mut back_edges: Vec<(u32, u32)> = Vec::new();
    fn dfs(u: u32, mir: &MirFunction, color: &mut [u8], back_edges: &mut Vec<(u32, u32)>) {
        color[u as usize] = 1;
        for v in mir.succs(u) {
            if (v as usize) >= color.len() {
                continue;
            }
            match color[v as usize] {
                0 => dfs(v, mir, color, back_edges),
                1 => back_edges.push((u, v)),
                _ => {},
            }
        }
        color[u as usize] = 2;
    }
    dfs(mir.entry, mir, &mut color, &mut back_edges);
    for (latch, header) in back_edges {
        if (header as usize) < n {
            control[header as usize] = true;
        }
        if latch != header && (latch as usize) < n {
            control[latch as usize] = true;
        }
    }
    control
}

/// Hotness-based spill-score multiplier.
///
/// `spill_score` is popped smallest-first (spilled first), so hot values get
/// a larger factor (protected) and cold values a smaller factor (spilled
/// first).  Thresholds are relative to the function's average vreg hotness.
fn hotness_spill_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_MIR_RA_HOTNESS").as_deref() != Ok("0"))
}

fn hotness_spill_factor(hotness: f64, avg: f64) -> f64 {
    if avg <= 0.0 {
        return 1.0;
    }
    if hotness > 1.25 * avg {
        1.5
    } else if hotness < 0.5 * avg {
        0.6
    } else {
        1.0
    }
}

pub(crate) fn allocate(mir: &MirFunction, frame_pointer: bool) -> RegAllocResult {
    let nblocks = mir.blocks.len();
    let block_weights = compute_block_weights(mir);
    let control_blocks = loop_control_blocks(mir);
    let nv = mir.vregs.len();
    let mut block_use: Vec<LiveSet> = (0..nblocks).map(|_| LiveSet::new(nv)).collect();
    let mut block_def: Vec<LiveSet> = (0..nblocks).map(|_| LiveSet::new(nv)).collect();

    // 1. Per-block use/def for liveness.  Recompute instruction effects with
    // the fixed-capacity descriptor instead of storing two heap Vecs for every
    // instruction in the function.
    for (bid, bb) in mir.blocks.iter().enumerate() {
        let mut defined = LiveSet::new(nv);
        let mut uses_set = LiveSet::new(nv);
        for inst in &bb.insts {
            let (uses, defs) = collect_uses_defs(&inst.kind);
            for &u in uses.as_slice() {
                if !defined.contains(u) {
                    uses_set.insert(u);
                }
            }
            for &d in defs.as_slice() {
                defined.insert(d);
            }
        }
        visit_term_uses(&bb.term, |u| {
            if !defined.contains(u) {
                uses_set.insert(u);
            }
        });
        block_use[bid] = uses_set;
        block_def[bid] = defined;
    }

    // 2. Backward dataflow to fixed point (worklist: only re-visit predecessors
    // of blocks whose live-in changed; dense large functions converge much
    // faster than repeated whole-CFG sweeps).
    let mut live_in: Vec<LiveSet> = (0..nblocks).map(|_| LiveSet::new(nv)).collect();
    let mut live_out: Vec<LiveSet> = (0..nblocks).map(|_| LiveSet::new(nv)).collect();
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); nblocks];
    for bid in 0..nblocks {
        for s in mir.succs(bid as u32) {
            if let Some(list) = preds.get_mut(s as usize) {
                list.push(bid as u32);
            }
        }
    }
    let mut out_buf = LiveSet::new(nv);
    let mut in_buf = LiveSet::new(nv);
    let mut queue: VecDeque<u32> = (0..nblocks as u32).rev().collect();
    let mut queued = vec![true; nblocks];
    while let Some(bid_u) = queue.pop_front() {
        let bid = bid_u as usize;
        queued[bid] = false;
        out_buf.bits.fill(0);
        for s in mir.succs(bid_u) {
            if let Some(si) = live_in.get(s as usize) {
                out_buf.union_with(si);
            }
        }
        // in = use | (out & !def)
        for w in 0..in_buf.bits.len() {
            in_buf.bits[w] = block_use[bid].bits[w] | (out_buf.bits[w] & !block_def[bid].bits[w]);
        }
        let mut changed = false;
        if out_buf.bits != live_out[bid].bits {
            live_out[bid].bits.copy_from_slice(&out_buf.bits);
            changed = true;
        }
        if in_buf.bits != live_in[bid].bits {
            live_in[bid].bits.copy_from_slice(&in_buf.bits);
            changed = true;
        }
        if changed {
            for &p in &preds[bid] {
                let pi = p as usize;
                if !queued[pi] {
                    queued[pi] = true;
                    queue.push_back(p);
                }
            }
        }
    }

    // Collect the instruction ranges of every lowered call group, plus the
    // virtual registers it uses/defines, so caller-saved live windows can be
    // recognised during interference construction.
    let mut group_ranges: BTreeMap<u32, (usize, usize, usize)> = BTreeMap::new();
    let mut group_call_masks: BTreeMap<u32, CallRegMask> = BTreeMap::new();
    let mut used_in_group: HashMap<u32, HashSet<Reg>> = HashMap::default();
    let mut defined_in_group: HashMap<u32, HashSet<Reg>> = HashMap::default();
    for (bid, bb) in mir.blocks.iter().enumerate() {
        for (idx, inst) in bb.insts.iter().enumerate() {
            let Some(g) = inst.call_group else { continue };
            if let Some(mask) = inst.kind.call_regmask() {
                let e = group_call_masks.entry(g).or_default();
                e.gp |= mask.gp;
                e.xmm |= mask.xmm;
            }
            let e = group_ranges.entry(g).or_insert((bid, idx, idx));
            e.1 = e.1.min(idx);
            e.2 = e.2.max(idx);
            let (uses, defs) = collect_uses_defs(&inst.kind);
            for &r in uses.as_slice() {
                if r.virt().is_some() {
                    used_in_group.entry(g).or_default().insert(r);
                }
            }
            for &r in defs.as_slice() {
                if r.virt().is_some() {
                    defined_in_group.entry(g).or_default().insert(r);
                }
            }
        }
    }
    // 3. Per-call live windows.  We only need liveness at group start/end
    // boundaries, not a cloned set for every instruction in the function.
    let mut start_at: HashMap<(usize, usize), u32> = HashMap::default();
    let mut end_at: HashMap<(usize, usize), u32> = HashMap::default();
    for (&g, &(bid, start, end)) in &group_ranges {
        start_at.insert((bid, start), g);
        end_at.insert((bid, end), g);
    }
    let mut group_before: HashMap<u32, HashSet<Reg>> = HashMap::default();
    let mut group_after: HashMap<u32, HashSet<Reg>> = HashMap::default();
    if !group_ranges.is_empty() {
        for bid in 0..nblocks {
            let bb = &mir.blocks[bid];
            let mut live = live_out[bid].clone();
            visit_term_uses(&bb.term, |u| {
                live.insert(u);
            });
            for idx in (0..bb.insts.len()).rev() {
                if let Some(&g) = end_at.get(&(bid, idx)) {
                    group_after.insert(g, live.iter().collect());
                }
                let inst = &bb.insts[idx];
                let (uses_s, defs_s) = collect_uses_defs(&inst.kind);
                if let Some(&g) = start_at.get(&(bid, idx)) {
                    let mut before: HashSet<Reg> = uses_s.as_slice().iter().copied().collect();
                    for r in live.iter() {
                        if !defs_s.as_slice().contains(&r) {
                            before.insert(r);
                        }
                    }
                    group_before.insert(g, before);
                }
                for &d in defs_s.as_slice() {
                    live.remove(d);
                }
                for &u in uses_s.as_slice() {
                    live.insert(u);
                }
            }
        }
    }
    let mut window_vregs: HashMap<u32, HashSet<Reg>> = HashMap::default();
    for (&g, &(bid, _start, _end)) in &group_ranges {
        let _ = bid;
        let before = group_before.remove(&g).unwrap_or_default();
        let after = group_after.remove(&g).unwrap_or_default();
        let defs_in = defined_in_group.get(&g);
        let mut across = HashSet::default();
        for r in before {
            if r.virt().is_none() {
                continue;
            }
            if defs_in.is_some_and(|s| s.contains(&r)) {
                continue;
            }
            if after.contains(&r) {
                across.insert(r);
            }
        }
        window_vregs.insert(g, across);
    }

    // 4. Build interference graph.
    let mut graph = Graph::new();
    for id in 0..mir.vregs.len() {
        graph.add_node(Reg::Virt(id as u32));
    }
    let mut spill_cost: HashMap<Reg, f64> = HashMap::default();
    let mut def_count: HashMap<Reg, usize> = HashMap::default();
    // Logical defs treat an initializing move followed by two-address updates
    // (`Mov d, x; Alu d, ...` / `Shift` / `FloatAlu` / self-LEA) as one SSA
    // definition.  Coalescing `Mov d, x` with `x` is then allowed when the
    // interference graph proves x is dead afterwards; the two-address op writes
    // x's register in place instead of leaving an extra mov.
    let mut used_phys: HashSet<PhysReg> = HashSet::default();
    let mut call_windows: Vec<CallWindow> = Vec::new();
    // Per-vreg static hotness (block weights summed over uses/defs).  Used as
    // a spill-cost multiplier below: hot values are protected from spilling,
    // cold values are spilled first.
    let mut vreg_hotness: HashMap<Reg, f64> = HashMap::default();
    // Maximum single-block weight touching a vreg.  Loop headers/latches get
    // extra weight, so this identifies values touched by loop control blocks
    // even when their total static use count across huge switch cases is low.
    let mut vreg_max_weight: HashMap<Reg, f64> = HashMap::default();
    // Weight of touches on natural-loop control blocks (header/latch).  A
    // separate map lets the callee-saved precolor pass prioritise values
    // touched on every iteration without changing spill costs or block layout
    // for unrelated switch-case values.
    let mut vreg_control_weight: HashMap<Reg, f64> = HashMap::default();
    for bid in (0..nblocks).rev() {
        let bb = &mir.blocks[bid];
        let mut live = live_out[bid].clone();
        // Terminator operands are live after the last instruction of the
        // block; seed the backward walk with them so definitions in the block
        // interfere with values consumed by branch/ret.
        let bw = block_weights[bid];
        let ctrl = control_blocks[bid];
        visit_term_uses(&bb.term, |u| {
            live.insert(u);
            if matches!(u, Reg::Virt(_)) {
                *vreg_hotness.entry(u).or_insert(0.0) += bw;
                let e = vreg_max_weight.entry(u).or_insert(0.0);
                if bw > *e {
                    *e = bw;
                }
                if ctrl {
                    *vreg_control_weight.entry(u).or_insert(0.0) += bw;
                }
            }
        });
        for idx in (0..bb.insts.len()).rev() {
            let inst = &bb.insts[idx];
            let (uses_buf, defs_buf) = collect_uses_defs(&inst.kind);
            let uses = uses_buf.as_slice();
            let defs = defs_buf.as_slice();
            for u in uses {
                if let Reg::Phys(p) = u {
                    let _ = p;
                }
                if matches!(*u, Reg::Virt(_)) {
                    *vreg_hotness.entry(*u).or_insert(0.0) += bw;
                    let e = vreg_max_weight.entry(*u).or_insert(0.0);
                    if bw > *e {
                        *e = bw;
                    }
                    if ctrl {
                        *vreg_control_weight.entry(*u).or_insert(0.0) += bw;
                    }
                }
                *spill_cost.entry(*u).or_insert(0.0) += bw;
            }
            for d in defs {
                if matches!(*d, Reg::Virt(_)) {
                    *vreg_hotness.entry(*d).or_insert(0.0) += bw;
                    let e = vreg_max_weight.entry(*d).or_insert(0.0);
                    if bw > *e {
                        *e = bw;
                    }
                    if ctrl {
                        *vreg_control_weight.entry(*d).or_insert(0.0) += bw;
                    }
                }
                *spill_cost.entry(*d).or_insert(0.0) += bw;
                *def_count.entry(*d).or_insert(0) += 1;
                if let Reg::Phys(p) = d {
                    used_phys.insert(*p);
                }
            }
            // A def interferes with everything live after this instruction.
            // Values live across a call window are saved/restored around the
            // whole window, so they may share a caller-saved register with the
            // physical defs inside that window.  A value that is read inside
            // the window keeps its setup-def edges so its register still holds
            // the value until the actual use.
            let group = inst.call_group;
            for d in defs {
                for l in live.iter() {
                    if l == *d {
                        continue;
                    }
                    if let (Some(g), Reg::Phys(dp), Reg::Virt(_)) = (group, *d, l) {
                        let is_window = window_vregs.get(&g).is_some_and(|s| s.contains(&l));
                        if is_window && is_caller_saved_phys(dp) {
                            let is_call = matches!(inst.kind, MirInstKind::Call { .. });
                            let used = used_in_group.get(&g).is_some_and(|s| s.contains(&l));
                            if is_call || !used {
                                continue;
                            }
                        }
                    }
                    graph.add_edge(*d, l);
                }
            }
            // Multiple defs in one instruction also interfere.
            for a in 0..defs.len() {
                for b in (a + 1)..defs.len() {
                    if defs[a] != defs[b] {
                        graph.add_edge(defs[a], defs[b]);
                    }
                }
            }
            if let MirInstKind::Mov {
                dst,
                src: Value::Reg(s),
                ..
            } = &inst.kind
            {
                let d = *dst;
                let s = *s;
                if d != s {
                    graph.moves.push(MoveEdge {
                        a: d,
                        b: s,
                        weight: bw,
                        phi: inst.phi_copy,
                    });
                }
            }
            // Record per-call live window before updating liveness.
            if matches!(inst.kind, MirInstKind::Call { .. }) {
                let live_vec: Vec<Reg> = live.iter().collect();
                call_windows.push(CallWindow {
                    block: bid as u32,
                    inst: idx,
                    live: live_vec,
                });
            }
            for &d in defs {
                live.remove(d);
            }
            for &u in uses {
                live.insert(u);
            }
        }
        visit_term_uses(&bb.term, |u| {
            *spill_cost.entry(u).or_insert(0.0) += bw;
            live.insert(u);
        });
        // A live-in register naturally belongs to the predecessor edge; the
        // interference graph is complete because every def point adds edges
        // against the live-after set, and a value live-in to a block conflicts
        // with every def inside that block.
        let _ = live_in[bid].len();
    }
    // SSA phi-edge copies execute on every loop/edge traversal and are the
    // highest-value coalescing targets.  Sort them ahead of ordinary copies
    // and within each group by block hotness so early merges protect the hot
    // backedge copies instead of spending coalescing slack on cold moves.
    graph.moves.sort_by(|x, y| {
        y.phi.cmp(&x.phi).then_with(|| {
            if x.phi {
                y.weight.total_cmp(&x.weight)
            } else {
                std::cmp::Ordering::Equal
            }
        })
    });
    // Cost of keeping a value in a caller-saved register across each call
    // window: two memory operations (save and restore) per crossed call,
    // weighted like the spill cost.  The colour selection below compares this
    // against the spill cost so long-lived values crossing many calls are
    // spilled once instead of being saved/restored at every call.
    let mut call_cross_cost: HashMap<Reg, f64> = HashMap::default();
    for (&g, set) in &window_vregs {
        let Some(&(bid, _, _)) = group_ranges.get(&g) else {
            continue;
        };
        let w = block_weights.get(bid).copied().unwrap_or(1.0) * 2.0;
        for r in set {
            if matches!(r, Reg::Virt(_)) {
                *call_cross_cost.entry(*r).or_insert(0.0) += w;
            }
        }
    }
    // Keep the highest-priority copy when the same undirected pair appears
    // more than once, preserving the phi/hot-first ordering above.
    let mut seen_moves: HashSet<(Reg, Reg)> = HashSet::default();
    graph.moves.retain(|e| {
        let key = if e.a <= e.b { (e.a, e.b) } else { (e.b, e.a) };
        seen_moves.insert(key)
    });
    // Multi-definition virtual registers (phi copies) are allowed to take
    // part in coalescing: the interference graph already adds an edge between
    // every definition point and the values live across it, so a merged node
    // only loses a move when no live range can collide.

    let remat_all = collect_remat_candidates(mir);
    // Remat candidates are effectively free to spill: give them a low cost so
    // a later spill decision picks them first when pressure demands.
    for r in remat_all.keys() {
        spill_cost.insert(*r, 0.01);
    }

    let gp_pool = gp_alloc_pool(frame_pointer);
    let xmm_pool = xmm_alloc_pool();
    let k_gp = gp_pool.len();
    let k_xmm = xmm_pool.len();

    // 4. Iterated conservative coalescing.  Values live across call windows
    // are excluded from coalescing into caller-saved physical registers; the
    // window membership follows coalesced virtual representatives below.
    let mut coalesce_window_nodes: HashSet<Reg> = window_vregs
        .values()
        .flat_map(|s| s.iter().copied())
        .collect();
    graph.coalesce(mir, k_gp, k_xmm, &mut coalesce_window_nodes);

    // Representatives whose live range crosses a call window: at colour
    // selection time they prefer callee-saved registers so most functions do
    // not need per-call save/restore traffic.
    let mut cross_call_reps: HashSet<Reg> = HashSet::default();
    for set in window_vregs.values() {
        for r in set {
            cross_call_reps.insert(graph.resolve(*r));
        }
    }

    // Return-value register hints: returning a value already in %rax/%xmm0
    // removes the final move; only used when the hinted color is free and the
    // value is not live across a call window (where callee-saved wins).
    let mut ret_hint: HashMap<Reg, PhysReg> = HashMap::default();
    for bb in &mir.blocks {
        if let MirTerm::Ret {
            val: Some(Value::Reg(r)),
            ..
        } = &bb.term
        {
            let rep = graph.resolve(*r);
            match reg_class(mir, rep) {
                RegClass::Gp => {
                    ret_hint.insert(rep, PhysReg::gp(0));
                },
                RegClass::Xmm => {
                    ret_hint.insert(rep, PhysReg::xmm(0));
                },
            }
        }
    }
    // Compute representative sets and final costs.
    let mut rep_of: HashMap<Reg, Reg> = HashMap::default();
    let mut reps: BTreeSet<Reg> = BTreeSet::new();
    for &node in &graph.nodes {
        let rep = graph.resolve(node);
        rep_of.insert(node, rep);
        reps.insert(rep);
    }
    let mut rep_cost: HashMap<Reg, f64> = HashMap::default();
    for (&r, &c) in &spill_cost {
        let rep = graph.resolve(r);
        *rep_cost.entry(rep).or_insert(0.0) += c;
    }
    let mut rep_hotness: HashMap<Reg, f64> = HashMap::default();
    for (&r, &h) in &vreg_hotness {
        let rep = graph.resolve(r);
        *rep_hotness.entry(rep).or_insert(0.0) += h;
    }
    let _hot_avg = {
        let total: f64 = rep_hotness.values().sum();
        let cnt = rep_hotness.len().max(1) as f64;
        if total > 0.0 {
            total / cnt
        } else {
            0.0
        }
    };
    let mut rep_cross_cost: HashMap<Reg, f64> = HashMap::default();
    for (&r, &c) in &call_cross_cost {
        let rep = graph.resolve(r);
        *rep_cross_cost.entry(rep).or_insert(0.0) += c;
    }
    let mut rep_max_weight: HashMap<Reg, f64> = HashMap::default();
    for (&r, &w) in &vreg_max_weight {
        let rep = graph.resolve(r);
        let e = rep_max_weight.entry(rep).or_insert(0.0);
        if w > *e {
            *e = w;
        }
    }
    let mut rep_control_weight: HashMap<Reg, f64> = HashMap::default();
    for (&r, &w) in &vreg_control_weight {
        let rep = graph.resolve(r);
        *rep_control_weight.entry(rep).or_insert(0.0) += w;
    }

    // Move-related nodes: biased colouring gives them the partner's colour
    // when it is available and non-interfering, eliminating phi/copy moves
    // even when conservative coalescing refused to merge high-degree nodes.
    let mut move_partners: HashMap<Reg, Vec<Reg>> = HashMap::default();
    for edge in &graph.moves {
        let ra = graph.resolve(edge.a);
        let rb = graph.resolve(edge.b);
        if ra != rb {
            move_partners.entry(ra).or_default().push(rb);
            move_partners.entry(rb).or_default().push(ra);
        }
    }

    // 5. Chaitin-Briggs simplify with optimistic coloring.
    let mut remaining: BTreeSet<Reg> = reps.clone();
    let mut remaining_set: HashSet<Reg> = reps.iter().copied().collect();
    let mut remaining_virt = reps.iter().filter(|r| matches!(r, Reg::Virt(_))).count();
    let mut stack: Vec<Reg> = Vec::new();
    let mut is_spilled: HashSet<Reg> = HashSet::default();
    let mut degrees: HashMap<Reg, usize> = remaining
        .iter()
        .map(|&r| {
            (
                r,
                graph
                    .adj
                    .get(&r)
                    .map(|s| s.iter().filter(|n| remaining_set.contains(n)).count())
                    .unwrap_or(0),
            )
        })
        .collect();
    // 估计每个 block 的动态执行频率：基于循环深度 + 静态分支概率
    // 使用现有的 block_weights 作为基础，再乘以循环权重惯性系数
    let loop_depth: HashMap<u32, u32> = {
        let mut ld = HashMap::default();
        // 简单启发：判断是否为循环回头块/ latch
        for (bid, _) in mir.blocks.iter().enumerate() {
            let bb_name = mir
                .blocks
                .get(bid)
                .map(|b| b.name.clone())
                .unwrap_or_default();
            let is_loop = bb_name.contains("backheader")
                || bb_name.contains("latch")
                || bb_name.contains(".L");
            ld.insert(bid as u32, if is_loop { 3 } else { 1 });
        }
        ld
    };
    // 动态热度：块权重 × 循环惯性系数
    let dyn_hotness: HashMap<u32, f64> = mir
        .blocks
        .iter()
        .enumerate()
        .map(|(bid, _bb)| {
            let static_w = block_weights.get(bid).copied().unwrap_or(1.0);
            let ld = loop_depth.get(&(bid as u32)).copied().unwrap_or(1);
            (bid as u32, static_w * (ld as f64))
        })
        .collect();
    let dyn_hot_avg: f64 = dyn_hotness.values().sum::<f64>() / dyn_hotness.len().max(1) as f64;

    let spill_score = |r: Reg, deg: usize| {
        let d = deg.max(1) as f64;
        let base = rep_cost.get(&r).copied().unwrap_or(1.0) / d;
        // 动态热度修正：使用动态热度而非仅静态 rep_hotness
        // 让 spill 决策考虑循环内的热度而非仅静态使用计数
        let r_v = if let Reg::Virt(v) = r { v } else { return base };
        let dyn_h = dyn_hotness.get(&r_v).copied().unwrap_or(0.0);
        let static_h = rep_hotness.get(&r).copied().unwrap_or(0.0);
        // 综合热度：动态 70% + 静态 30%
        let hot = 0.7 * dyn_h + 0.3 * static_h;
        // 相对于函数平均热度的比率
        let ratio = hot / dyn_hot_avg;
        // 分数越大（hot / avg > 1.25）， 越不易被早期溢出（保护热值）
        // 分数越小（hot / avg < 0.5）， 越早被选中溢出
        if ratio > 1.25 {
            // 热值：保护，score 变大
            base * 1.5
        } else if ratio < 0.5 {
            // 冷值：优先溢出，score 变小
            base * 0.6
        } else {
            base * 1.0
        }
    };
    // Low-degree set is ordered exactly like `remaining`; spill heap entries
    // are updated lazily whenever a neighbour removal changes their degree.
    let mut low_virt: BTreeSet<Reg> = BTreeSet::new();
    let mut spill_heap: BinaryHeap<SpillKey> = BinaryHeap::new();
    for &r in &remaining {
        if r.is_phys() {
            continue;
        }
        let deg = degrees.get(&r).copied().unwrap_or(0);
        let k = if reg_class(mir, r) == RegClass::Xmm {
            k_xmm
        } else {
            k_gp
        };
        if deg < k {
            low_virt.insert(r);
        }
        spill_heap.push(SpillKey {
            score: spill_score(r, deg),
            deg,
            r,
        });
    }
    while remaining_virt > 0 {
        let pick = if let Some(&r) = low_virt.first() {
            r
        } else {
            // Spill candidate: lowest cost/degree (tie break deterministic).
            let mut chosen: Option<Reg> = None;
            while let Some(key) = spill_heap.pop() {
                if !remaining.contains(&key.r) || key.r.is_phys() {
                    continue;
                }
                let cur_deg = degrees.get(&key.r).copied().unwrap_or(0);
                if cur_deg != key.deg {
                    continue; // stale heap entry; a fresh one is already queued
                }
                chosen = Some(key.r);
                break;
            }
            let r = match chosen {
                Some(r) => r,
                None => {
                    // Defensive fallback (should be unreachable: every remaining
                    // virtual node has a current entry in the heap).
                    let mut best: Option<(f64, Reg)> = None;
                    for &r in &remaining {
                        if r.is_phys() {
                            continue;
                        }
                        let deg = degrees.get(&r).copied().unwrap_or(0);
                        let score = spill_score(r, deg);
                        let better = match best {
                            None => true,
                            Some((bs, br)) => {
                                score.total_cmp(&bs).is_lt() || (score == bs && r < br)
                            },
                        };
                        if better {
                            best = Some((score, r));
                        }
                    }
                    match best {
                        Some((_, r)) => r,
                        None => break,
                    }
                },
            };
            is_spilled.insert(r);
            r
        };
        stack.push(pick);
        remaining.remove(&pick);
        remaining_set.remove(&pick);
        if matches!(pick, Reg::Virt(_)) {
            remaining_virt -= 1;
        }
        low_virt.remove(&pick);
        // Degrees are maintained incrementally: removing `pick` lowers every
        // still-remaining neighbour by exactly one edge.  Re-scanning the whole
        // adjacency set of a high-degree node on every step made the simplify
        // loop quadratic on functions with many parameters (100k-param perf
        // fixture: a star graph around the first parameter).
        for &n in graph.adj.get(&pick).into_iter().flatten() {
            if remaining_set.contains(&n) {
                if let Some(d) = degrees.get_mut(&n) {
                    let old = *d;
                    *d = old.saturating_sub(1);
                    if n.is_phys() {
                        continue;
                    }
                    let new = *d;
                    let k = if reg_class(mir, n) == RegClass::Xmm {
                        k_xmm
                    } else {
                        k_gp
                    };
                    if old >= k && new < k {
                        low_virt.insert(n);
                    }
                    spill_heap.push(SpillKey {
                        score: spill_score(n, new),
                        deg: new,
                        r: n,
                    });
                }
            }
        }
    }

    // Select phase.
    let mut colors: HashMap<Reg, PhysReg> = HashMap::default();
    // Precolour physical nodes that survived coalescing.
    for &r in &reps {
        if let Reg::Phys(p) = r {
            colors.insert(r, p);
        }
    }
    // Reserve the scarce callee-saved registers for the values that benefit
    // most from never needing spill/reload or per-call save/restore traffic.
    // Without this, a short-lived helper value crossing one call can grab a
    // callee-saved colour first, forcing loop-carried state (e.g. the Vdbe
    // dispatch pointer/pc in sqlite3VdbeExec) into frame spill slots.
    static PRECOLOR_ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *PRECOLOR_ON.get_or_init(|| std::env::var("DCC_MIR_RA_PRECOLOR").as_deref() != Ok("0")) {
        let callee_saved_order: [u8; 6] = [3, 5, 12, 13, 14, 15];
        let mut candidates: Vec<(f64, Reg)> = reps
            .iter()
            .copied()
            .filter(|r| {
                matches!(r, Reg::Virt(_))
                    && !colors.contains_key(r)
                    && reg_class(mir, *r) == RegClass::Gp
                    && rep_cross_cost.get(r).copied().unwrap_or(0.0) > 0.0
            })
            .map(|r| {
                let spill = rep_cost.get(&r).copied().unwrap_or(1.0);
                let cross = rep_cross_cost.get(&r).copied().unwrap_or(0.0);
                static HDR: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
                let hdr = *HDR.get_or_init(|| {
                    std::env::var("DCC_MIR_RA_PRECOLOR_HDR")
                        .ok()
                        .and_then(|v| v.parse::<f64>().ok())
                        .unwrap_or(4.0)
                });
                let maxw = rep_max_weight.get(&r).copied().unwrap_or(0.0);
                let ctrl = rep_control_weight.get(&r).copied().unwrap_or(0.0);
                static CTRL_MULT: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
                let ctrl_mult = CTRL_MULT
                    .get_or_init(|| {
                        std::env::var("DCC_MIR_RA_CTRL_BONUS")
                            .ok()
                            .and_then(|v| v.parse::<f64>().ok())
                    })
                    .unwrap_or(if nblocks >= 256 { 8.0 } else { 0.0 });
                // Benefit of having a callee-saved colour = cost of the best
                // alternative (spill/reload vs save/restore around calls),
                // plus a bonus for loop-header/latch-carried values whose
                // static use count across switch cases under-represents their
                // dynamic dispatch frequency.  The control bonus is reserved
                // for very large dispatch CFGs: on small functions the regular
                // hotness/weight model already ranks loop-carried values and
                // extra churn can evict a hotter field value.
                (spill.min(cross) + maxw * hdr + ctrl * ctrl_mult, r)
            })
            .collect();
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        if std::env::var_os("DCC_MIR_RA_PRECOLOR_STATS").is_some() {
            for (benefit, r) in candidates.iter().take(24) {
                eprintln!(
                    "PRECOLOR fn={} r={:?} benefit={:.1} spill={:.1} cross={:.1} hot={:.1}",
                    mir.name,
                    r,
                    benefit,
                    rep_cost.get(r).copied().unwrap_or(0.0),
                    rep_cross_cost.get(r).copied().unwrap_or(0.0),
                    rep_hotness.get(r).copied().unwrap_or(0.0)
                );
            }
        }
        for (benefit, r) in candidates {
            if benefit <= 0.0 {
                continue;
            }
            let mut forbidden: HashSet<u8> = HashSet::default();
            if let Some(ns) = graph.adj.get(&r) {
                for n in ns {
                    let nrep = graph.resolve(*n);
                    if let Some(p) = colors.get(&nrep) {
                        if p.class == RegClass::Gp {
                            forbidden.insert(p.num);
                        }
                    } else if let Reg::Phys(p) = *n {
                        if p.class == RegClass::Gp {
                            forbidden.insert(p.num);
                        }
                    }
                }
            }
            for &c in &callee_saved_order {
                if gp_pool.contains(&c) && !forbidden.contains(&c) {
                    colors.insert(r, PhysReg::gp(c));
                    break;
                }
            }
        }
    }
    let mut spilled: Vec<Reg> = Vec::new();
    while let Some(r) = stack.pop() {
        if colors.contains_key(&graph.resolve(r)) && matches!(r, Reg::Virt(_)) {
            // Already assigned by the callee-saved priority pass.
            continue;
        }
        let class = reg_class(mir, r);
        let pool = if class == RegClass::Xmm { &xmm_pool } else { &gp_pool };
        let mut forbidden: HashSet<u8> = HashSet::default();
        if let Some(ns) = graph.adj.get(&r) {
            for n in ns {
                let nrep = graph.resolve(*n);
                if let Some(p) = colors.get(&nrep) {
                    if p.class == class {
                        forbidden.insert(p.num);
                    }
                }
            }
        }
        // Prefer callee-saved registers for values live across a call window
        // (no per-call save/restore), and caller-saved registers for everyone
        // else (no prologue save/restore).  Then choose the lowest remaining
        // color deterministically.
        let caller_saved_order: [u8; 9] = [0, 1, 2, 6, 7, 8, 9, 10, 11];
        let callee_saved_order: [u8; 6] = [3, 5, 12, 13, 14, 15];
        static HINTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let hints_on =
            *HINTS.get_or_init(|| std::env::var("DCC_MIR_MOVE_HINT").as_deref() != Ok("0"));
        let move_hint = |r: Reg, require_callee: bool| -> Option<PhysReg> {
            if !hints_on {
                return None;
            }
            let partners = move_partners.get(&r)?;
            for &p in partners {
                let prep = graph.resolve(p);
                if let Some(c) = colors.get(&prep) {
                    if c.class == class
                        && pool.contains(&c.num)
                        && !forbidden.contains(&c.num)
                        && (!require_callee
                            || c.class == RegClass::Xmm
                            || is_callee_saved_gp(c.num))
                    {
                        return Some(*c);
                    }
                }
            }
            None
        };
        let mut chosen: Option<u8> = None;
        if class == RegClass::Gp {
            if cross_call_reps.contains(&r) {
                for &c in &callee_saved_order {
                    if pool.contains(&c) && !forbidden.contains(&c) {
                        chosen = Some(c);
                        break;
                    }
                }
                if chosen.is_none() {
                    if let Some(h) = move_hint(r, true) {
                        chosen = Some(h.num);
                    }
                }
            } else if let Some(h) = move_hint(r, false) {
                chosen = Some(h.num);
            }
            if chosen.is_none()
                && cross_call_reps.contains(&r)
                && rep_cross_cost.get(&r).copied().unwrap_or(0.0)
                    > rep_cost.get(&r).copied().unwrap_or(1.0)
            {
                // Saving and restoring this value around every call it spans
                // costs more than spilling it once at its definitions/uses.
                spilled.push(r);
                continue;
            }
            if chosen.is_none() {
                if let Some(h) = ret_hint.get(&r) {
                    if h.class == class && pool.contains(&h.num) && !forbidden.contains(&h.num) {
                        chosen = Some(h.num);
                    }
                }
            }
            if chosen.is_none() {
                for &c in &caller_saved_order {
                    if pool.contains(&c) && !forbidden.contains(&c) {
                        chosen = Some(c);
                        break;
                    }
                }
            }
            if chosen.is_none() {
                for &c in pool {
                    if !forbidden.contains(&c) {
                        chosen = Some(c);
                        break;
                    }
                }
            }
        } else {
            // Every XMM register is caller-saved by the SysV ABI.  Keeping a
            // long-lived value (especially a rematerialisable float constant)
            // in XMM across call windows forces save/restore traffic around
            // every call.  When that window cost exceeds the spill/remat
            // cost, spill the value instead; rematerialisable constants then
            // become Remat locations and are recreated locally at each use.
            static XMM_SPILL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *XMM_SPILL.get_or_init(|| std::env::var("DCC_MIR_XMM_SPILL").as_deref() != Ok("0"))
                && cross_call_reps.contains(&r)
                && rep_cross_cost.get(&r).copied().unwrap_or(0.0)
                    > rep_cost.get(&r).copied().unwrap_or(1.0)
            {
                spilled.push(r);
                continue;
            }
            if let Some(h) = move_hint(r, false) {
                chosen = Some(h.num);
            }
            if chosen.is_none() {
                if let Some(h) = ret_hint.get(&r) {
                    if pool.contains(&h.num) && !forbidden.contains(&h.num) {
                        chosen = Some(h.num);
                    }
                }
            }
            if chosen.is_none() {
                for &c in pool {
                    if !forbidden.contains(&c) {
                        chosen = Some(c);
                        break;
                    }
                }
            }
        }
        if let Some(c) = chosen {
            colors.insert(r, PhysReg { class, num: c });
            is_spilled.remove(&r);
        } else {
            spilled.push(r);
        }
    }

    // 6. Spill slot colouring.  Build interference among spilled reps and
    // greedily recycle 8-byte slots for non-overlapping spills.
    spilled.sort();
    spilled.dedup();
    let mut spill_adj: HashMap<Reg, BTreeSet<Reg>> = HashMap::default();
    let spilled_set: HashSet<Reg> = spilled.iter().copied().collect();
    for &r in &spilled {
        let mut set = BTreeSet::new();
        if let Some(ns) = graph.adj.get(&r) {
            for n in ns {
                let nr = graph.resolve(*n);
                if spilled_set.contains(&nr) {
                    set.insert(nr);
                }
            }
        }
        spill_adj.insert(r, set);
    }
    let mut spill_order = spilled.clone();
    spill_order.sort_by(|a, b| {
        let da = spill_adj.get(a).map(|s| s.len()).unwrap_or(0);
        let db = spill_adj.get(b).map(|s| s.len()).unwrap_or(0);
        db.cmp(&da).then_with(|| a.cmp(b))
    });
    let mut spill_color: HashMap<Reg, u32> = HashMap::default();
    for r in spill_order {
        let mut used: HashSet<u32> = HashSet::default();
        for n in spill_adj.get(&r).cloned().unwrap_or_default() {
            if let Some(&c) = spill_color.get(&n) {
                used.insert(c);
            }
        }
        let mut c = 0u32;
        while used.contains(&c) {
            c += 1;
        }
        spill_color.insert(r, c);
    }
    let spill_slot_count = spill_color
        .values()
        .copied()
        .max()
        .map(|m| m + 1)
        .unwrap_or(0);

    // Rematerializable representatives do not consume spill slots; they are
    // recreated at each use by the post-RA rewriter.  A coalesced group is
    // only rematerializable when *every* defining member is the same cheap
    // remat definition.  Checking only the representative's definition count
    // would let a load or other real value that was coalesced into a constant
    // group (on disjoint live ranges) be replaced by that constant.
    let mut group_remat: HashMap<Reg, Option<RematKind>> = HashMap::default();
    for id in 0..mir.vregs.len() {
        let r = Reg::Virt(id as u32);
        if def_count.get(&r).copied().unwrap_or(0) == 0 {
            continue;
        }
        let rep = graph.resolve(r);
        let cand = remat_all.get(&r).cloned();
        match group_remat.entry(rep) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(cand);
            },
            std::collections::hash_map::Entry::Occupied(mut e) => {
                if *e.get() != cand {
                    e.insert(None);
                }
            },
        }
    }
    let mut remat_rep: HashMap<Reg, RematKind> = HashMap::default();
    for (rep, kind) in &group_remat {
        if !colors.contains_key(rep) {
            if let Some(kind) = kind {
                remat_rep.insert(*rep, kind.clone());
            }
        }
    }

    if std::env::var_os("DCC_MIR_RA_DEBUG").is_some() {
        eprintln!("RA-DEBUG fn={} nodes={:?} alias={:?} colors={:?} spilled={:?} spill_color={:?} remat={:?}", mir.name, graph.nodes, graph.alias, colors, spilled, spill_color, remat_rep);
    }
    // 7. Map every original vreg to its final location.
    let mut locs: Vec<AllocLoc> = Vec::with_capacity(mir.vregs.len());
    for id in 0..mir.vregs.len() as u32 {
        let r = Reg::Virt(id);
        let rep = graph.resolve(r);
        if let Some(p) = colors.get(&rep) {
            locs.push(AllocLoc::Phys(*p));
        } else if let Some(rem) = remat_rep.get(&rep) {
            locs.push(AllocLoc::Remat(rem.clone()));
        } else if let Some(&slot) = spill_color.get(&rep) {
            locs.push(AllocLoc::Spill(slot));
        } else {
            // Defensive fallback: give a fresh slot.
            locs.push(AllocLoc::Spill(spill_slot_count));
        }
    }
    // If a fallback slot was needed, recompute count.
    let mut max_slot = spill_slot_count;
    for loc in &locs {
        if let AllocLoc::Spill(s) = loc {
            max_slot = max_slot.max(s + 1);
        }
    }

    // 8. Determine which caller-saved registers carry values across each call
    // window and therefore need a save before / restore after that window.
    let mut save_set: BTreeSet<(u32, PhysReg)> = BTreeSet::new();
    for (&g, set) in &window_vregs {
        let clobber_mask = group_call_masks.get(&g).copied();
        for r in set {
            let Some(v) = r.virt() else { continue };
            if let Some(AllocLoc::Phys(p)) = locs.get(v as usize) {
                let clobbered = match clobber_mask {
                    Some(m) => m.contains(*p),
                    None => is_caller_saved_phys(*p),
                };
                if clobbered {
                    save_set.insert((g, *p));
                }
            }
        }
    }
    let window_saves: Vec<WindowSave> = save_set
        .into_iter()
        .map(|(group, reg)| WindowSave { group, reg })
        .collect();

    if std::env::var_os("DCC_MIR_RA_DEBUG").is_some() {
        eprintln!("RA-LOCS fn={} locs={:?} window_saves={:?}", mir.name, locs, window_saves);
    }
    let spilled_count = locs
        .iter()
        .filter(|l| matches!(l, AllocLoc::Spill(_) | AllocLoc::Remat(_)))
        .count();
    let remat_count = locs
        .iter()
        .filter(|l| matches!(l, AllocLoc::Remat(_)))
        .count();
    let mut coalesced = 0usize;
    for &m in graph.alias.keys() {
        let _ = m;
        coalesced += 1;
    }
    // Build compact live intervals from def/use positions and block weights.
    let mut interval_ranges: Vec<Option<(u32, usize, u32, usize, f64)>> =
        vec![None; mir.vregs.len()];
    let nn = mir.vregs.len();
    let mut touch = |r: Reg, bid: u32, idx: usize, bw: f64| {
        if let Reg::Virt(v) = r {
            if v as usize >= nn {
                return;
            }
            let e = interval_ranges[v as usize].get_or_insert((bid, idx, bid, idx, 0.0));
            if (bid, idx) < (e.0, e.1) {
                e.0 = bid;
                e.1 = idx;
            }
            if (bid, idx) > (e.2, e.3) {
                e.2 = bid;
                e.3 = idx;
            }
            e.4 += bw;
        }
    };
    for bid in 0..nblocks {
        let bw = block_weights[bid];
        for (idx, inst) in mir.blocks[bid].insts.iter().enumerate() {
            let (u, d) = collect_uses_defs(&inst.kind);
            for &r in u.as_slice().iter().chain(d.as_slice().iter()) {
                touch(r, bid as u32, idx, bw);
            }
        }
        let term_len = mir.blocks[bid].insts.len();
        let mut term_regs = Vec::new();
        visit_term_uses(&mir.blocks[bid].term, |r| term_regs.push(r));
        for r in term_regs {
            touch(r, bid as u32, term_len, bw);
        }
    }
    let live_intervals: Vec<LiveInterval> = interval_ranges
        .into_iter()
        .enumerate()
        .filter_map(|(v, opt)| {
            let (sb, si, eb, ei, w) = opt?;
            Some(LiveInterval {
                vreg: v as u32,
                start: (sb, si),
                end: (eb, ei),
                weight: w,
                hotness: w,
            })
        })
        .collect();
    // The rest of the pipeline consumes live-out as an ordered set; convert
    // once here rather than carrying BTreeSet through every dataflow step.
    let live_out_sets: Vec<BTreeSet<Reg>> =
        live_out.iter().map(|set| set.iter().collect()).collect();
    let stats = AllocStats {
        vregs: mir.vregs.len(),
        coalesced_moves: coalesced,
        spilled: spilled_count,
        rematerialized: remat_count,
        spill_slots: max_slot as usize,
        calls: call_windows.len(),
    };
    if std::env::var_os("DCC_MIR_RA_STATS").is_some() {
        let hotness_vals: Vec<f64> = live_intervals.iter().map(|li| li.hotness).collect();
        let avg_hotness: f64 = hotness_vals.iter().sum::<f64>() / hotness_vals.len() as f64;
        let min_hotness = hotness_vals.iter().cloned().fold(f64::INFINITY, f64::min);
        let max_hotness = hotness_vals
            .iter()
            .cloned()
            .fold(f64::NEG_INFINITY, f64::max);
        eprintln!(
            "mir-ra fn={} vregs={} coalesced={} spilled={} remat={} spill_slots={} calls={} avg_hotness={:.2} min_hotness={:.2} max_hotness={:.2}",
            mir.name,
            stats.vregs,
            stats.coalesced_moves,
            stats.spilled,
            stats.rematerialized,
            stats.spill_slots,
            stats.calls,
            avg_hotness,
            min_hotness,
            max_hotness
        );
    }
    RegAllocResult {
        locs,
        spill_slot_count: max_slot,
        call_windows,
        window_saves,
        block_live_out: live_out_sets,
        stats,
        used_phys,
        live_intervals,
        block_weights,
        call_masks: group_call_masks,
    }
}

#[cfg(test)]
mod tests {
    use super::hotness_spill_factor;

    #[test]
    fn hotness_spill_factor_protects_hot_values() {
        assert_eq!(hotness_spill_factor(0.0, 0.0), 1.0);
        assert_eq!(hotness_spill_factor(2.0, 2.0), 1.0);
        assert!(hotness_spill_factor(10.0, 2.0) > 1.0);
        assert!(hotness_spill_factor(0.5, 2.0) < 1.0);
    }
}
