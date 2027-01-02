// src/codegen/x86_64/mir/frame.rs - Spill rewriting, unified frame layout and
// shrink-wrapping for the x86_64 MIR backend.
//
// The pass order is:
//   RA -> rewrite spilled/rematerialized vregs (SpillLoad/SpillStore/remat)
//      -> compute used callee-saved registers from the rewritten body
//      -> assign stack-slot / spill-slot / save-area offsets
//      -> choose a single shrink-wrapped prologue point (if possible)
//      -> emit prologue/epilogue at the selected blocks.
//
// Keeping this in one place means frame geometry, callee-save set, CFI and
// prologue/epilogue are all driven by the same MIR + RA facts.

use crate::common::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use std::collections::VecDeque;
use std::collections::{BTreeMap, BTreeSet};

use super::ir::*;
use super::lower::scalar_of;
use super::regalloc::{
    inst_uses_defs, inst_uses_defs_kind, inst_uses_defs_raw, term_uses, visit_inst_defs,
    visit_inst_uses, visit_inst_uses_defs, visit_term_uses, AllocLoc, RegAllocResult,
};
use crate::diagnostics::Span;

#[derive(Clone, Debug)]
pub struct FrameLayout {
    pub base: PhysReg,
    pub frame_pointer: bool,
    pub cfa_offset: u64,
    pub frame_size: i64,
    /// (physical register, offset relative to %r13) for each memory-saved
    /// callee-saved register.
    pub saved_regs: Vec<(PhysReg, i64)>,
    pub slot_offsets: Vec<i64>,
    pub spill_offsets: Vec<i64>,
    /// Block where the prologue is emitted.  `None` means the function needs
    /// no prologue at all (leaf, no frame/saves/spills/calls).
    pub prologue_block: Option<u32>,
    /// Blocks whose terminator is preceded by the epilogue restore sequence.
    pub restore_blocks: HashSet<u32>,
    /// Linear emission order, arranged so all pre-prologue (fast-path) blocks
    /// are emitted before the prologue point and all framed blocks after it.
    pub emit_order: Vec<u32>,
    /// True when some instruction forms an address into the local frame
    /// (e.g. passes `&local` to a callee).  Tail calls are then unsafe because
    /// the epilogue would release that frame before the jump.
    pub escaped_frame_addr: bool,
}

fn align_up(v: i64, a: i64) -> i64 {
    let a = a.max(1);
    ((v + a - 1) / a) * a
}

fn vreg_loc(locs: &[AllocLoc], r: Reg) -> Option<&AllocLoc> {
    match r {
        Reg::Virt(v) => locs.get(v as usize),
        Reg::Phys(_) => None,
    }
}

fn remap_reg(r: Reg, locs: &[AllocLoc], scratch: &HashMap<u32, Reg>) -> Reg {
    match r {
        Reg::Phys(p) => Reg::Phys(p),
        Reg::Virt(v) => match locs.get(v as usize) {
            Some(AllocLoc::Phys(p)) => Reg::Phys(*p),
            Some(AllocLoc::Spill(_)) | Some(AllocLoc::Remat(_)) => {
                scratch.get(&v).copied().unwrap_or(r)
            },
            _ => r,
        },
    }
}

fn remap_value(v: &Value, locs: &[AllocLoc], scratch: &HashMap<u32, Reg>) -> Value {
    match v {
        Value::Reg(r) => Value::Reg(remap_reg(*r, locs, scratch)),
        Value::Imm(x) => Value::Imm(*x),
    }
}

fn remat_inst(rem: &RematKind, dst: Reg, width: u8, span: &Span) -> MirInst {
    let kind = match rem {
        RematKind::Imm(x) => MirInstKind::Mov {
            dst,
            src: Value::Imm(*x),
            width: width.max(4),
        },
        RematKind::Sym { name, is_func } => MirInstKind::AddrOf {
            dst,
            sym: name.clone(),
            is_func: *is_func,
        },
        RematKind::FrameAddr { slot, addend } => MirInstKind::FrameAddr {
            dst,
            slot: *slot,
            addend: *addend,
        },
        RematKind::Float { bits, width: w } => MirInstKind::FloatConst {
            dst,
            bits: *bits,
            width: *w,
        },
    };
    MirInst::new(kind, span.clone())
}

struct Occupied {
    gp: u16,
    xmm: u16,
    live_gp: u16,
    live_xmm: u16,
    extra_gp: u16,
    extra_xmm: u16,
    stolen_gp: u16,
    stolen_xmm: u16,
    frame_pointer: bool,
}

#[inline]
fn bit(num: u8) -> u16 {
    1u16 << (num & 15)
}

impl Occupied {
    fn from_live(
        mir: &MirFunction,
        locs: &[AllocLoc],
        live: &BTreeSet<Reg>,
        extra: &[Reg],
        frame_pointer: bool,
    ) -> Self {
        let mut gp = bit(4) | bit(13) | bit(ENCODER_SCRATCH_GP);
        let mut xmm = 0u16;
        let mut live_gp = 0u16;
        let mut live_xmm = 0u16;
        let mut extra_gp = 0u16;
        let mut extra_xmm = 0u16;
        if frame_pointer {
            gp |= bit(5);
        }
        let phys_of = |r: Reg| -> Option<PhysReg> {
            match r {
                Reg::Phys(p) => Some(p),
                Reg::Virt(v) => match locs.get(v as usize) {
                    Some(AllocLoc::Phys(p)) => Some(*p),
                    _ => None,
                },
            }
        };
        for r in live {
            if let Some(p) = phys_of(*r) {
                match p.class {
                    RegClass::Gp => {
                        gp |= bit(p.num);
                        if p.num != 10 {
                            live_gp |= bit(p.num);
                        }
                    },
                    RegClass::Xmm => {
                        xmm |= bit(p.num);
                        live_xmm |= bit(p.num);
                    },
                }
            }
        }
        for r in extra {
            if let Some(p) = phys_of(*r) {
                match p.class {
                    RegClass::Gp => {
                        gp |= bit(p.num);
                        extra_gp |= bit(p.num);
                    },
                    RegClass::Xmm => {
                        xmm |= bit(p.num);
                        extra_xmm |= bit(p.num);
                    },
                }
            }
        }
        let _ = mir;
        Self {
            gp,
            xmm,
            live_gp,
            live_xmm,
            extra_gp,
            extra_xmm,
            stolen_gp: 0,
            stolen_xmm: 0,
            frame_pointer,
        }
    }

    /// Same as `from_live` but reads a dense bitset over `0..nv` virtual
    /// registers followed by the fixed 16 GP + 16 XMM physical tail.  This
    /// avoids materialising a BTreeSet per instruction in `rewrite_spills`.
    fn from_live_bits(
        locs: &[AllocLoc],
        bits: &[u64],
        nv: usize,
        extra: &[Reg],
        frame_pointer: bool,
    ) -> Self {
        let mut gp = bit(4) | bit(13) | bit(ENCODER_SCRATCH_GP);
        let mut xmm = 0u16;
        let mut live_gp = 0u16;
        let mut live_xmm = 0u16;
        let mut extra_gp = 0u16;
        let mut extra_xmm = 0u16;
        if frame_pointer {
            gp |= bit(5);
        }
        for (wi, word) in bits.iter().enumerate() {
            let mut w = *word;
            while w != 0 {
                let b = w.trailing_zeros() as usize;
                w &= w - 1;
                let idx = wi * 64 + b;
                let p = if idx < nv {
                    match locs.get(idx) {
                        Some(AllocLoc::Phys(p)) => Some(*p),
                        _ => None,
                    }
                } else {
                    let off = idx - nv;
                    if off < 16 {
                        Some(PhysReg::gp(off as u8))
                    } else if off < 32 {
                        Some(PhysReg::xmm((off - 16) as u8))
                    } else {
                        None
                    }
                };
                if let Some(p) = p {
                    match p.class {
                        RegClass::Gp => {
                            gp |= bit(p.num);
                            if p.num != 10 {
                                live_gp |= bit(p.num);
                            }
                        },
                        RegClass::Xmm => {
                            xmm |= bit(p.num);
                            live_xmm |= bit(p.num);
                        },
                    }
                }
            }
        }
        let phys_of = |r: Reg| -> Option<PhysReg> {
            match r {
                Reg::Phys(p) => Some(p),
                Reg::Virt(v) => match locs.get(v as usize) {
                    Some(AllocLoc::Phys(p)) => Some(*p),
                    _ => None,
                },
            }
        };
        for r in extra {
            if let Some(p) = phys_of(*r) {
                match p.class {
                    RegClass::Gp => {
                        gp |= bit(p.num);
                        extra_gp |= bit(p.num);
                    },
                    RegClass::Xmm => {
                        xmm |= bit(p.num);
                        extra_xmm |= bit(p.num);
                    },
                }
            }
        }
        Self {
            gp,
            xmm,
            live_gp,
            live_xmm,
            extra_gp,
            extra_xmm,
            stolen_gp: 0,
            stolen_xmm: 0,
            frame_pointer,
        }
    }

    fn take(&mut self, class: RegClass) -> Option<Reg> {
        match class {
            RegClass::Gp => {
                const ORDER: [u8; 13] = [11, 0, 1, 2, 6, 7, 8, 9, 3, 14, 15, 12, 5];
                for n in ORDER {
                    if n == 4 || n == 13 || (n == 5 && self.frame_pointer) {
                        continue;
                    }
                    if self.gp & bit(n) == 0 {
                        self.gp |= bit(n);
                        return Some(Reg::Phys(PhysReg::gp(n)));
                    }
                }
                if std::env::var_os("DCC_MIR_DEBUG").is_some() {
                    eprintln!("MIR scratch exhausted gp={:#06x}", self.gp);
                }
                None
            },
            RegClass::Xmm => {
                const ORDER: [u8; 8] = [6, 7, 0, 1, 2, 3, 4, 5];
                for n in ORDER {
                    if self.xmm & bit(n) == 0 {
                        self.xmm |= bit(n);
                        return Some(Reg::Phys(PhysReg::xmm(n)));
                    }
                }
                if std::env::var_os("DCC_MIR_DEBUG").is_some() {
                    eprintln!("MIR scratch exhausted xmm={:#06x}", self.xmm);
                }
                None
            },
        }
    }

    fn take_with_steal(
        &mut self,
        class: RegClass,
        pre: &mut Vec<MirInst>,
        post: &mut Vec<MirInst>,
        next_slot: &mut u32,
        span: &Span,
    ) -> Option<Reg> {
        if let Some(r) = self.take(class) {
            return Some(r);
        }
        let order: &[u8] = match class {
            RegClass::Gp => {
                // Prefer callee-saved registers; they are cheap to preserve
                // and not implicit call-clobber operands.
                const GP_STEAL_ORDER: [u8; 13] = [3, 5, 12, 14, 15, 0, 1, 2, 6, 7, 8, 9, 11];
                &GP_STEAL_ORDER
            },
            RegClass::Xmm => &[0, 1, 2, 3, 4, 5, 6, 7],
        };
        let mut n = None;
        for &cand in order {
            let allowed = match class {
                RegClass::Gp => {
                    matches!(cand, 0 | 1 | 2 | 3 | 5 | 6 | 7 | 8 | 9 | 11 | 12 | 14 | 15)
                        && !(cand == 5 && self.frame_pointer)
                },
                RegClass::Xmm => true,
            };
            if !allowed {
                continue;
            }
            let b = bit(cand);
            let (live, extra, stolen) = match class {
                RegClass::Gp => (self.live_gp, self.extra_gp, self.stolen_gp),
                RegClass::Xmm => (self.live_xmm, self.extra_xmm, self.stolen_xmm),
            };
            if live & b != 0 && extra & b == 0 && stolen & b == 0 {
                n = Some(cand);
                break;
            }
        }
        let n = n?;
        match class {
            RegClass::Gp => {
                self.stolen_gp |= bit(n);
                self.gp |= bit(n);
            },
            RegClass::Xmm => {
                self.stolen_xmm |= bit(n);
                self.xmm |= bit(n);
            },
        }
        let p = match class {
            RegClass::Gp => PhysReg::gp(n),
            RegClass::Xmm => PhysReg::xmm(n),
        };
        let slot = *next_slot;
        *next_slot += 1;
        pre.push(MirInst::new(
            MirInstKind::SpillStore {
                slot,
                src: Value::Reg(Reg::Phys(p)),
                width: 8,
            },
            span.clone(),
        ));
        // The restore is emitted after the rewritten instruction AND after any
        // spill stores of its results.  Those stores may read the stolen
        // register as their scratch source, so restoring it earlier would
        // write the old value back before it is saved to the destination slot.
        post.push(MirInst::new(
            MirInstKind::SpillLoad {
                dst: Reg::Phys(p),
                slot,
                width: 8,
                signed: false,
            },
            span.clone(),
        ));
        Some(Reg::Phys(p))
    }
}

fn materialize_large_imm(
    val: &mut Value,
    width: u8,
    occ: &mut Occupied,
    pre: &mut Vec<MirInst>,
    post: &mut Vec<MirInst>,
    next_slot: &mut u32,
    span: &Span,
) -> Option<()> {
    if width != 8 {
        return Some(());
    }
    if let Value::Imm(x) = *val {
        if x < i32::MIN as i64 || x > i32::MAX as i64 {
            let sc = occ.take_with_steal(RegClass::Gp, pre, post, next_slot, span)?;
            pre.push(MirInst::new(
                MirInstKind::Mov {
                    dst: sc,
                    src: Value::Imm(x),
                    width: 8,
                },
                span.clone(),
            ));
            *val = Value::Reg(sc);
        }
    }
    Some(())
}

/// The x86 narrow loads and 32-bit ALU writes already extend their results
/// into the full register (movsx/movzx or a 32-bit zeroing write).  Track that
/// fact per block so redundant widening integer converts disappear, including
/// chains produced by inlining and after register allocation.
fn strip_redundant_converts(mir: &mut MirFunction) {
    fn gp_slot(r: Reg) -> Option<usize> {
        match r {
            Reg::Phys(p) if p.class == RegClass::Gp && p.num < 16 => Some(p.num as usize),
            _ => None,
        }
    }
    fn gp_slot_reg(r: Reg) -> Option<usize> {
        gp_slot(r)
    }
    for bb in &mut mir.blocks {
        let old = std::mem::take(&mut bb.insts);
        let mut out: Vec<MirInst> = Vec::with_capacity(old.len());
        let mut ext: [Option<(u8, bool)>; 16] = [None; 16];
        for mut inst in old {
            // Check whether this widening integer conversion is already
            // implied by the source register's known extension state.
            if let MirInstKind::Convert {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                from,
                to,
            } = &inst.kind
            {
                if !from.is_float && !to.is_float {
                    if let (Some(di), Some(si)) =
                        (gp_slot_reg(Reg::Phys(*d)), gp_slot_reg(Reg::Phys(*s)))
                    {
                        let same_value = if to.width >= 8 && from.width >= 8 {
                            true
                        } else if let Some((kw, ks)) = ext[si] {
                            let (target_w, target_signed) = if to.width > from.width {
                                (from.width, from.signed)
                            } else {
                                (to.width, to.signed)
                            };
                            kw <= target_w && ks == target_signed
                        } else {
                            false
                        };
                        if same_value {
                            if di == si {
                                continue;
                            }
                            inst.kind = MirInstKind::Mov {
                                dst: Reg::Phys(*d),
                                src: Value::Reg(Reg::Phys(*s)),
                                width: 8,
                            };
                            inst.remat = None;
                        }
                    }
                }
            }
            let source_ext_before = match &inst.kind {
                MirInstKind::Mov {
                    src: Value::Reg(r),
                    width: 8,
                    ..
                }
                | MirInstKind::Convert {
                    src: Value::Reg(r), ..
                } => gp_slot_reg(*r).and_then(|i| ext[i]),
                _ => None,
            };
            if matches!(inst.kind, MirInstKind::Call { .. }) {
                for n in [0usize, 1, 2, 6, 7, 8, 9, 10, 11] {
                    ext[n] = None;
                }
            }
            let (_uses, defs) = super::regalloc::inst_uses_defs_raw(&inst);
            for r in &defs {
                if let Some(i) = gp_slot_reg(*r) {
                    ext[i] = None;
                }
            }
            match &inst.kind {
                MirInstKind::Load {
                    dst, width, signed, ..
                }
                | MirInstKind::SpillLoad {
                    dst, width, signed, ..
                } => {
                    if *width < 8 {
                        if let Some(i) = gp_slot_reg(*dst) {
                            ext[i] = Some((*width, *signed));
                        }
                    }
                },
                MirInstKind::Mov {
                    dst: Reg::Phys(dp),
                    src,
                    width,
                } if dp.class == RegClass::Gp && dp.num < 16 => {
                    let di = dp.num as usize;
                    match (src, *width) {
                        (Value::Reg(_), 8) => ext[di] = source_ext_before,
                        (_, 4) => ext[di] = Some((4, false)),
                        _ => {},
                    }
                },
                MirInstKind::Lea {
                    dst: Reg::Phys(dp),
                    width: 4,
                    ..
                } if dp.class == RegClass::Gp && dp.num < 16 => {
                    ext[dp.num as usize] = Some((4, false));
                },
                MirInstKind::Alu { dst, width: 4, .. }
                | MirInstKind::Imul { dst, width: 4, .. }
                | MirInstKind::Shift { dst, width: 4, .. }
                | MirInstKind::Unary { dst, width: 4, .. } => {
                    if let Some(i) = gp_slot_reg(*dst) {
                        ext[i] = Some((4, false));
                    }
                },
                MirInstKind::AluMem { dst, mem, .. } if mem.width == 4 => {
                    if let Some(i) = gp_slot_reg(*dst) {
                        ext[i] = Some((4, false));
                    }
                },
                MirInstKind::Convert {
                    dst: Reg::Phys(dp),
                    src: Value::Reg(Reg::Phys(sp)),
                    from,
                    to,
                } if !from.is_float
                    && !to.is_float
                    && dp.class == RegClass::Gp
                    && dp.num < 16
                    && sp.class == RegClass::Gp
                    && sp.num < 16 =>
                {
                    let di = dp.num as usize;
                    if to.width > from.width {
                        ext[di] = Some((from.width, from.signed));
                    } else if to.width < 8 {
                        ext[di] = Some((to.width, to.signed));
                    } else {
                        ext[di] = source_ext_before;
                    }
                },
                _ => {},
            }
            out.push(inst);
        }
        bb.insts = out;
    }
}

/// Reload signedness for narrow GP vregs.  A spilled sub-register value must
/// be re-extended exactly as its producer left it: `load8s`/`load32s` and
/// signed narrow converts leave the full register sign-extended, and later
/// copies can rely on those upper bits.  SSA-named vregs carry a type, but
/// lowering temporaries (notably global/local scalar loads and converts) have
/// `ty == None`; recover their extension from the defining instruction so a
/// spill reload does not silently zero-extend (for example `movzx` where the
/// value was `movsx`).
fn compute_spill_reload_signed(mir: &MirFunction) -> Vec<bool> {
    let n = mir.vregs.len();
    let mut inferred: Vec<Option<bool>> = vec![None; n];
    let mut conflict = vec![false; n];
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let ext = match &inst.kind {
                MirInstKind::Load { signed, .. } => *signed,
                MirInstKind::Convert { from, to, .. } if !from.is_float && !to.is_float => {
                    if to.width > from.width {
                        from.signed
                    } else {
                        to.signed
                    }
                },
                _ => false,
            };
            let (_, defs) = inst_uses_defs_kind(&inst.kind);
            for r in defs {
                let Reg::Virt(v) = r else { continue };
                let idx = v as usize;
                if idx >= n {
                    continue;
                }
                let info = &mir.vregs[idx];
                if info.class != RegClass::Gp
                    || info.width >= 8
                    || info.ty.as_ref().and_then(scalar_of).is_some()
                {
                    continue;
                }
                match inferred[idx] {
                    None => inferred[idx] = Some(ext),
                    Some(old) if old != ext => conflict[idx] = true,
                    _ => {},
                }
            }
        }
    }
    (0..n)
        .map(|v| {
            if let Some(sc) = mir.vregs[v].ty.as_ref().and_then(scalar_of) {
                sc.signed
            } else if conflict[v] {
                false
            } else {
                inferred[v].unwrap_or(false)
            }
        })
        .collect()
}

fn spill_load_shape(mir: &MirFunction, v: u32, reload_signed: &[bool]) -> (u8, bool) {
    let info = &mir.vregs[v as usize];
    if info.class == RegClass::Gp {
        (info.width, reload_signed.get(v as usize).copied().unwrap_or(false))
    } else {
        let signed = info
            .ty
            .as_ref()
            .and_then(scalar_of)
            .map(|s| s.signed)
            .unwrap_or(false);
        (info.width, signed)
    }
}

fn spill_store_width(mir: &MirFunction, v: u32) -> u8 {
    mir.vregs[v as usize].width
}

fn rewrite_spills(
    mir: &mut MirFunction,
    alloc: &RegAllocResult,
    frame_pointer: bool,
    save_slots: &BTreeMap<PhysReg, u32>,
    next_slot: &mut u32,
) -> Option<()> {
    let reload_signed = compute_spill_reload_signed(mir);
    let nblocks = mir.blocks.len();
    let nv = mir.vregs.len();
    let words = (nv + 32).div_ceil(64);
    for bid in 0..nblocks {
        // Reconstruct per-instruction live-after sets for this block only,
        // from the block's live-out set, as dense bitsets.  This keeps the
        // rewrite allocation-free compared to cloning a BTreeSet per
        // instruction while retaining the same liveness facts.
        let mut live = vec![0u64; words];
        if let Some(out) = alloc.block_live_out.get(bid) {
            for r in out {
                let idx = match *r {
                    Reg::Virt(v) => v as usize,
                    Reg::Phys(p) => {
                        nv + match p.class {
                            RegClass::Gp => p.num as usize,
                            RegClass::Xmm => 16 + p.num as usize,
                        }
                    },
                };
                if let Some(w) = live.get_mut(idx >> 6) {
                    *w |= 1u64 << (idx & 63);
                }
            }
        }
        let mut tu = Vec::new();
        term_uses(&mir.blocks[bid].term, &mut tu);
        for u in tu {
            let idx = match u {
                Reg::Virt(v) => v as usize,
                Reg::Phys(p) => {
                    nv + match p.class {
                        RegClass::Gp => p.num as usize,
                        RegClass::Xmm => 16 + p.num as usize,
                    }
                },
            };
            if let Some(w) = live.get_mut(idx >> 6) {
                *w |= 1u64 << (idx & 63);
            }
        }
        let old_insts = std::mem::take(&mut mir.blocks[bid].insts);
        let mut live_after_flat = vec![0u64; old_insts.len() * words];
        for idx in (0..old_insts.len()).rev() {
            live_after_flat[idx * words..(idx + 1) * words].copy_from_slice(&live);
            let (uses, defs) = inst_uses_defs_raw(&old_insts[idx]);
            for d in defs {
                let i = match d {
                    Reg::Virt(v) => v as usize,
                    Reg::Phys(p) => {
                        nv + match p.class {
                            RegClass::Gp => p.num as usize,
                            RegClass::Xmm => 16 + p.num as usize,
                        }
                    },
                };
                if let Some(w) = live.get_mut(i >> 6) {
                    *w &= !(1u64 << (i & 63));
                }
            }
            for u in uses {
                let i = match u {
                    Reg::Virt(v) => v as usize,
                    Reg::Phys(p) => {
                        nv + match p.class {
                            RegClass::Gp => p.num as usize,
                            RegClass::Xmm => 16 + p.num as usize,
                        }
                    },
                };
                if let Some(w) = live.get_mut(i >> 6) {
                    *w |= 1u64 << (i & 63);
                }
            }
        }
        let mut group_range: HashMap<u32, (usize, usize)> = HashMap::default();
        for (idx, inst) in old_insts.iter().enumerate() {
            if let Some(g) = inst.call_group {
                let e = group_range.entry(g).or_insert((idx, idx));
                e.0 = e.0.min(idx);
                e.1 = e.1.max(idx);
            }
        }
        let mut new_insts: Vec<MirInst> = Vec::with_capacity(old_insts.len());
        for (idx, orig) in old_insts.into_iter().enumerate() {
            // Around each call window, save and restore the caller-saved
            // registers that the allocator assigned to values live across it.
            let group_start = orig
                .call_group
                .filter(|g| group_range.get(g).is_some_and(|&(first, _)| first == idx));
            let group_end = orig
                .call_group
                .filter(|g| group_range.get(g).is_some_and(|&(_, last)| last == idx));
            if let Some(g) = group_start {
                for save in alloc.window_saves.iter().filter(|s| s.group == g) {
                    let Some(&slot) = save_slots.get(&save.reg) else {
                        continue;
                    };
                    new_insts.push(MirInst::new(
                        MirInstKind::SpillStore {
                            slot,
                            src: Value::Reg(Reg::Phys(save.reg)),
                            width: 8,
                        },
                        orig.span.clone(),
                    ));
                }
            }
            let emit_window_restores =
                |new_insts: &mut Vec<MirInst>, group_end: Option<u32>, span: &Span| {
                    if let Some(g) = group_end {
                        for save in alloc.window_saves.iter().filter(|s| s.group == g) {
                            let Some(&slot) = save_slots.get(&save.reg) else {
                                continue;
                            };
                            new_insts.push(MirInst::new(
                                MirInstKind::SpillLoad {
                                    dst: Reg::Phys(save.reg),
                                    slot,
                                    width: 8,
                                    signed: false,
                                },
                                span.clone(),
                            ));
                        }
                    }
                };
            let (uses, defs) = inst_uses_defs(mir, &orig);
            let all_regs: Vec<Reg> = uses.iter().chain(defs.iter()).copied().collect();
            let live = &live_after_flat[idx * words..(idx + 1) * words];
            let mut occ = Occupied::from_live_bits(&alloc.locs, live, nv, &all_regs, frame_pointer);
            let mut use_scratch: HashMap<u32, Reg> = HashMap::default();
            let mut def_scratch: HashMap<u32, Reg> = HashMap::default();
            let mut pre: Vec<MirInst> = Vec::new();
            let mut post: Vec<MirInst> = Vec::new();
            let mut restores: Vec<MirInst> = Vec::new();

            // Determine whether this instruction is a pure remat definition
            // whose result is never stored; in that case it can be dropped.
            let def_vregs: Vec<u32> = defs.iter().filter_map(|r| r.virt()).collect();
            let use_vregs: Vec<u32> = uses.iter().filter_map(|r| r.virt()).collect();
            let all_remat_defs = !def_vregs.is_empty()
                && def_vregs
                    .iter()
                    .all(|v| matches!(alloc.locs.get(*v as usize), Some(AllocLoc::Remat(_))))
                && use_vregs.is_empty();
            if all_remat_defs {
                emit_window_restores(&mut new_insts, group_end, &orig.span);
                continue;
            }

            // A move between two spilled virtual registers assigned the same
            // spill slot is a no-op.  Emitting it produces a hot
            // `mov slot,%tmp; mov %tmp,slot` pair (common on switch/loop phi
            // copies); drop it before spill rewriting.
            if let MirInstKind::Mov {
                dst: Reg::Virt(dv),
                src: Value::Reg(Reg::Virt(sv)),
                width: mw,
            } = &orig.kind
            {
                let dv_meta = &mir.vregs[*dv as usize];
                let sv_meta = &mir.vregs[*sv as usize];
                if dv_meta.class == sv_meta.class
                    && dv_meta.width == sv_meta.width
                    && *mw == dv_meta.width
                {
                    if let (Some(AllocLoc::Spill(ds)), Some(AllocLoc::Spill(ss))) =
                        (alloc.locs.get(*dv as usize), alloc.locs.get(*sv as usize))
                    {
                        if ds == ss {
                            emit_window_restores(&mut new_insts, group_end, &orig.span);
                            continue;
                        }
                    }
                }
            }
            // A plain move into a physical destination can materialise a
            // spilled/rematerialised source directly into that destination
            // instead of loading into a scratch register and moving again.
            if let MirInstKind::Mov {
                dst,
                src: Value::Reg(Reg::Virt(sv)),
                width: mw,
            } = &orig.kind
            {
                let dst_phys = match *dst {
                    Reg::Phys(p) => Some(p),
                    Reg::Virt(dv) => match alloc.locs.get(dv as usize) {
                        Some(AllocLoc::Phys(p)) => Some(*p),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(dp) = dst_phys {
                    let vi = &mir.vregs[*sv as usize];
                    if vi.class == dp.class && *mw == vi.width {
                        match alloc.locs.get(*sv as usize) {
                            Some(AllocLoc::Spill(slot)) => {
                                let (width, signed) = spill_load_shape(mir, *sv, &reload_signed);
                                new_insts.push(MirInst::new(
                                    MirInstKind::SpillLoad {
                                        dst: Reg::Phys(dp),
                                        slot: *slot,
                                        width,
                                        signed,
                                    },
                                    orig.span.clone(),
                                ));
                                emit_window_restores(&mut new_insts, group_end, &orig.span);
                                continue;
                            },
                            Some(AllocLoc::Remat(rem)) => {
                                new_insts.push(remat_inst(
                                    rem,
                                    Reg::Phys(dp),
                                    vi.width,
                                    &orig.span,
                                ));
                                emit_window_restores(&mut new_insts, group_end, &orig.span);
                                continue;
                            },
                            _ => {},
                        }
                    }
                }
            }

            // Scratch for spilled/remat uses.  RMW destinations reuse the same
            // scratch for their old-value use.
            let mut use_set: BTreeSet<u32> = BTreeSet::new();
            let mut def_set: BTreeSet<u32> = BTreeSet::new();
            for v in &use_vregs {
                use_set.insert(*v);
            }
            for v in &def_vregs {
                def_set.insert(*v);
            }
            for &v in &use_set {
                let width = mir.vregs[v as usize].width;
                let class = mir.vregs[v as usize].class;
                match alloc.locs.get(v as usize) {
                    Some(AllocLoc::Remat(rem)) => {
                        let sc = occ.take_with_steal(
                            class,
                            &mut pre,
                            &mut restores,
                            next_slot,
                            &orig.span,
                        )?;
                        pre.push(remat_inst(rem, sc, width, &orig.span));
                        use_scratch.insert(v, sc);
                        if def_set.contains(&v) {
                            def_scratch.insert(v, sc);
                        }
                    },
                    Some(AllocLoc::Spill(slot)) => {
                        let sc = occ.take_with_steal(
                            class,
                            &mut pre,
                            &mut restores,
                            next_slot,
                            &orig.span,
                        )?;
                        let (load_width, signed) = spill_load_shape(mir, v, &reload_signed);
                        pre.push(MirInst::new(
                            MirInstKind::SpillLoad {
                                dst: sc,
                                slot: *slot,
                                width: load_width,
                                signed,
                            },
                            orig.span.clone(),
                        ));
                        use_scratch.insert(v, sc);
                        if def_set.contains(&v) {
                            def_scratch.insert(v, sc);
                        }
                    },
                    _ => {},
                }
            }
            // Scratch for spilled pure defs (not already an RMW use), and
            // store-back for every spilled definition (including RMW).
            for &v in &def_set {
                let class = mir.vregs[v as usize].class;
                if let Some(AllocLoc::Spill(slot)) = alloc.locs.get(v as usize) {
                    let sc = if let Some(sc) = def_scratch.get(&v).copied() {
                        sc
                    } else {
                        let sc = occ.take_with_steal(
                            class,
                            &mut pre,
                            &mut restores,
                            next_slot,
                            &orig.span,
                        )?;
                        def_scratch.insert(v, sc);
                        sc
                    };
                    let store_width = spill_store_width(mir, v);
                    post.push(MirInst::new(
                        MirInstKind::SpillStore {
                            slot: *slot,
                            src: Value::Reg(sc),
                            width: store_width,
                        },
                        orig.span.clone(),
                    ));
                }
            }

            let mut rewritten = orig.clone();
            // Materialise 64-bit immediates that do not fit an x86 imm32 into
            // a scratch register before rewriting operands.
            match &mut rewritten.kind {
                MemAlu { src, mem, .. } => {
                    let width = mem.width;
                    materialize_large_imm(
                        src,
                        width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                Store { src, width, .. } => {
                    materialize_large_imm(
                        src,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                StoreOutgoing { src, width, .. } => {
                    materialize_large_imm(
                        src,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                Alu { src, width, .. } | Imul { src, width, .. } => {
                    materialize_large_imm(
                        src,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                OverflowOp {
                    lhs, rhs, width, ..
                } => {
                    materialize_large_imm(
                        lhs,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                    materialize_large_imm(
                        rhs,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                CmpSet {
                    lhs, rhs, width, ..
                } => {
                    materialize_large_imm(
                        lhs,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                    materialize_large_imm(
                        rhs,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                Cmov {
                    cond,
                    cond_width,
                    then_,
                    else_,
                    width,
                    ..
                } => {
                    materialize_large_imm(
                        cond,
                        *cond_width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                    materialize_large_imm(
                        then_,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                    materialize_large_imm(
                        else_,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                CmovCmp {
                    lhs,
                    rhs,
                    cmp_width,
                    then_,
                    else_,
                    width,
                    ..
                } => {
                    materialize_large_imm(
                        lhs,
                        *cmp_width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                    materialize_large_imm(
                        rhs,
                        *cmp_width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                    materialize_large_imm(
                        then_,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                    materialize_large_imm(
                        else_,
                        *width,
                        &mut occ,
                        &mut pre,
                        &mut restores,
                        next_slot,
                        &orig.span,
                    )?;
                },
                _ => {},
            }
            // Rewrite every register operand according to its use/def role.
            use MirInstKind::*;
            match &mut rewritten.kind {
                Mov { dst, src, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                AddrOf { dst, .. }
                | StringAddr { dst, .. }
                | FrameAddr { dst, .. }
                | FloatConst { dst, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                },
                Lea {
                    dst, base, index, ..
                } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *base = remap_reg(*base, &alloc.locs, &use_scratch);
                    if let Some((i, _)) = index {
                        *i = remap_reg(*i, &alloc.locs, &use_scratch);
                    }
                },
                Load {
                    dst, base, index, ..
                } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *base = remap_reg(*base, &alloc.locs, &use_scratch);
                    if let Some((i, _)) = index {
                        *i = remap_reg(*i, &alloc.locs, &use_scratch);
                    }
                },
                Store {
                    base, index, src, ..
                } => {
                    *base = remap_reg(*base, &alloc.locs, &use_scratch);
                    if let Some((i, _)) = index {
                        *i = remap_reg(*i, &alloc.locs, &use_scratch);
                    }
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                LoadSym { dst, index, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    if let Some((i, _)) = index {
                        *i = remap_reg(*i, &alloc.locs, &use_scratch);
                    }
                },
                StoreSym { index, src, .. } => {
                    if let Some((i, _)) = index {
                        *i = remap_reg(*i, &alloc.locs, &use_scratch);
                    }
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                LeaSym { dst, index, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    if let Some((i, _)) = index {
                        *i = remap_reg(*i, &alloc.locs, &use_scratch);
                    }
                },
                Alu { dst, src, .. } | Imul { dst, src, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                AluMem { dst, mem, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    mem.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                },
                MemAlu { mem, src, .. } => {
                    mem.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                CmpSetMem { dst, lhs, mem, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *lhs = remap_value(lhs, &alloc.locs, &use_scratch);
                    mem.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                },
                CmovMem {
                    dst,
                    cond,
                    mem,
                    else_,
                    ..
                } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *cond = remap_value(cond, &alloc.locs, &use_scratch);
                    mem.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    *else_ = remap_value(else_, &alloc.locs, &use_scratch);
                },
                FloatAlu { dst, src, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *src = remap_reg(*src, &alloc.locs, &use_scratch);
                },
                Unary { dst, .. }
                | FloatNeg { dst, .. }
                | Bswap { dst, .. }
                | FloatAbs { dst, .. }
                | FloatRound { dst, .. }
                | BitScan { dst, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                },
                OverflowOp {
                    result,
                    overflow,
                    lhs,
                    rhs,
                    ..
                } => {
                    *result = remap_def(*result, &alloc.locs, &def_scratch, &use_scratch);
                    *overflow = remap_def(*overflow, &alloc.locs, &def_scratch, &use_scratch);
                    *lhs = remap_value(lhs, &alloc.locs, &use_scratch);
                    *rhs = remap_value(rhs, &alloc.locs, &use_scratch);
                },
                Fence | Trap { .. } => {},
                Prefetch { base, .. } => {
                    *base = remap_reg(*base, &alloc.locs, &use_scratch);
                },
                Shift { dst, count, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *count = remap_value(count, &alloc.locs, &use_scratch);
                },
                Div { divisor, .. } => {
                    *divisor = remap_reg(*divisor, &alloc.locs, &use_scratch);
                },
                MulWide { b } => {
                    *b = remap_reg(*b, &alloc.locs, &use_scratch);
                },
                SetRdxSign { .. } => {},
                CmpSet { dst, lhs, rhs, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *lhs = remap_value(lhs, &alloc.locs, &use_scratch);
                    *rhs = remap_value(rhs, &alloc.locs, &use_scratch);
                },
                Convert { dst, src, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                Select {
                    dst,
                    cond,
                    then_,
                    else_,
                } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *cond = remap_reg(*cond, &alloc.locs, &use_scratch);
                    *then_ = remap_value(then_, &alloc.locs, &use_scratch);
                    *else_ = remap_value(else_, &alloc.locs, &use_scratch);
                },
                Cmov {
                    dst,
                    cond,
                    then_,
                    else_,
                    ..
                } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *cond = remap_value(cond, &alloc.locs, &use_scratch);
                    *then_ = remap_value(then_, &alloc.locs, &use_scratch);
                    *else_ = remap_value(else_, &alloc.locs, &use_scratch);
                },
                CmovCmp {
                    dst,
                    lhs,
                    rhs,
                    then_,
                    else_,
                    ..
                } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    *lhs = remap_value(lhs, &alloc.locs, &use_scratch);
                    *rhs = remap_value(rhs, &alloc.locs, &use_scratch);
                    *then_ = remap_value(then_, &alloc.locs, &use_scratch);
                    *else_ = remap_value(else_, &alloc.locs, &use_scratch);
                },
                CallRaw {
                    dst,
                    indirect,
                    args,
                    ..
                } => {
                    if let Some(d) = dst {
                        *d = remap_def(*d, &alloc.locs, &def_scratch, &use_scratch);
                    }
                    if let Some(r) = indirect {
                        *r = remap_reg(*r, &alloc.locs, &use_scratch);
                    }
                    for (v, _) in args.iter_mut() {
                        *v = remap_value(v, &alloc.locs, &use_scratch);
                    }
                },
                Call { indirect, .. } => {
                    if let Some(r) = indirect {
                        *r = remap_reg(*r, &alloc.locs, &use_scratch);
                    }
                },
                StoreOutgoing { src, .. } => {
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                SpillLoad { dst, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                },
                SpillStore { src, .. } => {
                    *src = remap_value(src, &alloc.locs, &use_scratch);
                },
                X87Bin { dst, lhs, rhs, .. } => {
                    dst.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    lhs.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    rhs.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                },
                X87Un { dst, src, .. } => {
                    dst.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    src.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                },
                X87Cmp { dst, lhs, rhs, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                    lhs.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    rhs.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                },
                X87Cvt {
                    dst, src, scratch, ..
                } => {
                    dst.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    src.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    if let Some(sc) = scratch.as_mut() {
                        sc.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    }
                },
                X87StoreSt0 { dst } => {
                    dst.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                },
                X87Env { dst, mem, .. } => {
                    if let Some(d) = dst.as_mut() {
                        *d = remap_def(*d, &alloc.locs, &def_scratch, &use_scratch);
                    }
                    if let Some(m) = mem.as_mut() {
                        m.map_regs(&mut |r| *r = remap_reg(*r, &alloc.locs, &use_scratch));
                    }
                },
                AtomicRmw { dst, .. } | AtomicCas { dst, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                },
                LabelAddr { dst, .. } => {
                    *dst = remap_def(*dst, &alloc.locs, &def_scratch, &use_scratch);
                },
                InlineAsm(_) => {},
                GsMem { dst, addr, src, .. } => {
                    *addr = remap_reg(*addr, &alloc.locs, &use_scratch);
                    if let Some(d) = dst.as_mut() {
                        *d = remap_def(*d, &alloc.locs, &def_scratch, &use_scratch);
                    }
                    if let Some(sv) = src.as_mut() {
                        *sv = remap_value(sv, &alloc.locs, &use_scratch);
                    }
                },
                Nop => {},
            }
            new_insts.extend(pre);
            new_insts.push(rewritten);
            // Spill stores of the rewritten instruction's results first, then
            // restore any registers borrowed as emergency scratch.
            new_insts.extend(post);
            new_insts.extend(restores);
            emit_window_restores(&mut new_insts, group_end, &orig.span);
        }
        mir.blocks[bid].insts = new_insts;

        // Rewrite terminator uses (a spilled value used by branch/ret must be
        // loaded into a scratch before the terminator).
        let old_term = mir.blocks[bid].term.clone();
        let mut term_regs = Vec::new();
        match &old_term {
            MirTerm::Branch { cond, .. } => term_regs.push(*cond),
            MirTerm::Ret {
                val: Some(Value::Reg(r)),
                ..
            } => term_regs.push(*r),
            MirTerm::IndirectJump { target, .. } => term_regs.push(*target),
            _ => {},
        }
        // Values live at block exit must stay occupied when materialising a
        // spilled terminator operand; otherwise the scratch register can
        // clobber a loop-carried value (observed as a wrong indirect-jump
        // target when reloading a dispatch pointer in the same block that
        // keeps loop state in that register).
        let mut term_live = vec![0u64; words];
        if let Some(out) = alloc.block_live_out.get(bid) {
            for r in out {
                let idx = match *r {
                    Reg::Virt(v) => v as usize,
                    Reg::Phys(p) => {
                        nv + match p.class {
                            RegClass::Gp => p.num as usize,
                            RegClass::Xmm => 16 + p.num as usize,
                        }
                    },
                };
                if let Some(w) = term_live.get_mut(idx >> 6) {
                    *w |= 1u64 << (idx & 63);
                }
            }
        }
        let mut occ =
            Occupied::from_live_bits(&alloc.locs, &term_live, nv, &term_regs, frame_pointer);
        let mut scratch: HashMap<u32, Reg> = HashMap::default();
        let mut pre = Vec::new();
        for r in &term_regs {
            if let Reg::Virt(v) = r {
                match alloc.locs.get(*v as usize) {
                    Some(AllocLoc::Remat(rem)) => {
                        let class = mir.vregs[*v as usize].class;
                        let width = mir.vregs[*v as usize].width;
                        // `%r10` is the encoder scratch and never holds an
                        // allocated value; it is a safe last-resort target for
                        // a terminator materialisation when every allocatable
                        // register is live across the terminator.
                        let sc = occ.take(class).or_else(|| {
                            (class == RegClass::Gp)
                                .then(|| Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)))
                        })?;
                        pre.push(remat_inst(rem, sc, width, &Span::point("<mir>", 0, 0)));
                        scratch.insert(*v, sc);
                    },
                    Some(AllocLoc::Spill(slot)) => {
                        let class = mir.vregs[*v as usize].class;
                        let sc = occ.take(class).or_else(|| {
                            (class == RegClass::Gp)
                                .then(|| Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)))
                        })?;
                        let (width, signed) = spill_load_shape(mir, *v, &reload_signed);
                        pre.push(MirInst::new(
                            MirInstKind::SpillLoad {
                                dst: sc,
                                slot: *slot,
                                width,
                                signed,
                            },
                            Span::point("<mir>", 0, 0),
                        ));
                        scratch.insert(*v, sc);
                    },
                    _ => {},
                }
            }
        }
        mir.blocks[bid].insts.extend(pre);
        mir.blocks[bid].term = match old_term {
            MirTerm::Branch { cond, width, t, f } => MirTerm::Branch {
                cond: remap_reg(cond, &alloc.locs, &scratch),
                width,
                t,
                f,
            },
            MirTerm::Ret { val, ret_ty } => MirTerm::Ret {
                val: val.map(|v| remap_value(&v, &alloc.locs, &scratch)),
                ret_ty,
            },
            // `mem` is only ever set by the post-RA indirect-jump fold, which
            // already works in physical registers.
            MirTerm::IndirectJump {
                target,
                mem: _,
                targets,
            } => MirTerm::IndirectJump {
                target: remap_reg(target, &alloc.locs, &scratch),
                mem: None,
                targets,
            },
            other => other,
        };
    }
    Some(())
}

fn remap_def(
    r: Reg,
    locs: &[AllocLoc],
    def_scratch: &HashMap<u32, Reg>,
    use_scratch: &HashMap<u32, Reg>,
) -> Reg {
    match r {
        Reg::Phys(p) => Reg::Phys(p),
        Reg::Virt(v) => match locs.get(v as usize) {
            Some(AllocLoc::Phys(p)) => Reg::Phys(*p),
            Some(AllocLoc::Spill(_)) | Some(AllocLoc::Remat(_)) => def_scratch
                .get(&v)
                .or_else(|| use_scratch.get(&v))
                .copied()
                .unwrap_or(r),
            _ => r,
        },
    }
}

fn collect_phys_used(mir: &MirFunction) -> HashSet<PhysReg> {
    let mut out = HashSet::default();
    for bb in &mir.blocks {
        for inst in &bb.insts {
            visit_inst_uses(&inst.kind, |r| {
                if let Reg::Phys(p) = r {
                    out.insert(p);
                }
            });
            visit_inst_defs(&inst.kind, |r| {
                if let Reg::Phys(p) = r {
                    out.insert(p);
                }
            });
        }
        visit_term_uses(&bb.term, |r| {
            if let Reg::Phys(p) = r {
                out.insert(p);
            }
        });
        // Call clobbers are defs (covered), but argument registers are uses
        // (also covered by inst_uses_defs).
    }
    out
}

fn block_needs_frame(mir: &MirFunction, bb: &MirBlock, saved: &HashSet<u8>) -> bool {
    for inst in &bb.insts {
        match &inst.kind {
            // A tail call leaves the current frame instead of making an
            // ordinary nested call: it needs neither the aligned outgoing
            // argument area nor a live prologue, so it does not pin the
            // shrink-wrapping point.  Its argument/clobber physical registers
            // are still covered by the saved/frame-pointer check below.
            MirInstKind::Call { .. } => {
                if !inst.tail_call {
                    return true;
                }
            },
            MirInstKind::StoreOutgoing { .. }
            | MirInstKind::FrameAddr { .. }
            | MirInstKind::SpillLoad { .. }
            | MirInstKind::SpillStore { .. } => return true,
            _ => {},
        }
        let (uses, defs) = inst_uses_defs(mir, inst);
        for r in uses.into_iter().chain(defs) {
            if let Reg::Phys(p) = r {
                if p.class == RegClass::Gp && (p.num == 13 || p.num == 4 || saved.contains(&p.num))
                {
                    return true;
                }
            }
        }
    }
    let mut tu = Vec::new();
    match &bb.term {
        MirTerm::Branch { cond, .. } => tu.push(*cond),
        MirTerm::Ret {
            val: Some(Value::Reg(r)),
            ..
        } => tu.push(*r),
        MirTerm::IndirectJump { target, .. } => tu.push(*target),
        _ => {},
    }
    for r in tu {
        if let Reg::Phys(p) = r {
            if p.class == RegClass::Gp && (p.num == 13 || p.num == 4 || saved.contains(&p.num)) {
                return true;
            }
        }
    }
    false
}

/// Compute the tree dominator sets (as bitsets over block ids) for reachable
/// blocks.  Straightforward iterative algorithm; the CFG sizes in MIR are
/// modest and this only runs once per function.
fn dominators(mir: &MirFunction, reachable: &HashSet<u32>) -> HashMap<u32, HashSet<u32>> {
    let mut preds: HashMap<u32, Vec<u32>> = HashMap::default();
    for &b in reachable {
        for s in mir.succs(b) {
            if reachable.contains(&s) {
                preds.entry(s).or_default().push(b);
            }
        }
    }
    let all: HashSet<u32> = reachable.iter().copied().collect();
    let mut dom: HashMap<u32, HashSet<u32>> = HashMap::default();
    for &b in reachable {
        if b == mir.entry {
            let mut s = HashSet::default();
            s.insert(b);
            dom.insert(b, s);
        } else {
            dom.insert(b, all.clone());
        }
    }
    loop {
        let mut changed = false;
        for &b in reachable {
            if b == mir.entry {
                continue;
            }
            let ps = match preds.get(&b) {
                Some(p) if !p.is_empty() => p,
                _ => continue,
            };
            let mut iter = ps.iter();
            let first = *iter.next().unwrap();
            let mut new_set = dom.get(&first).cloned().unwrap_or_default();
            for &p in iter {
                if let Some(dp) = dom.get(&p) {
                    new_set.retain(|x| dp.contains(x));
                }
            }
            new_set.insert(b);
            if dom.get(&b) != Some(&new_set) {
                dom.insert(b, new_set);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    dom
}

fn reachable_from(mir: &MirFunction, start: u32) -> HashSet<u32> {
    let mut seen = HashSet::default();
    let mut q = VecDeque::new();
    seen.insert(start);
    q.push_back(start);
    while let Some(b) = q.pop_front() {
        for s in mir.succs(b) {
            if seen.insert(s) {
                q.push_back(s);
            }
        }
    }
    seen
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

/// Greedy fallthrough block layout.  `prefix` is pinned (entry / prologue
/// header); the rest is ordered by extending a trace through the best unplaced
/// successor, then falling back to the next reachable block in source order.
/// Resolve chains of empty jump blocks to their final canonical target and
/// rewrite every terminator to point at it.  The aliases themselves stay
/// available as labels (placed immediately before the canonical target) so
/// `&&label` addresses remain valid, while layout and fallthrough selection
/// see the real control-flow edges and block weights.
fn canonicalize_targets(mir: &mut MirFunction, pinned: &HashSet<u32>) -> HashMap<u32, u32> {
    let n = mir.blocks.len();
    let canonical = |mir: &MirFunction, id: u32| -> u32 {
        let mut cur = id;
        let mut seen: HashSet<u32> = HashSet::default();
        while !pinned.contains(&cur) && (cur as usize) < n {
            let bb = &mir.blocks[cur as usize];
            if !bb.insts.is_empty() {
                break;
            }
            match bb.term {
                MirTerm::Jmp(t) if t != cur => {
                    if !seen.insert(cur) {
                        break;
                    }
                    cur = t;
                },
                _ => break,
            }
        }
        cur
    };
    // Snapshot the canonical map first: rewriting a terminator while tracing
    // another chain must not change an intermediate block's jmp target.
    let map: Vec<u32> = (0..n as u32).map(|b| canonical(mir, b)).collect();
    let fix = |t: u32| -> u32 { map.get(t as usize).copied().unwrap_or(t) };
    for bb in &mut mir.blocks {
        match &mut bb.term {
            MirTerm::Jmp(t) => *t = fix(*t),
            MirTerm::Branch { t, f, .. } => {
                *t = fix(*t);
                *f = fix(*f);
            },
            MirTerm::IndirectJump { targets, .. } => {
                for t in targets.iter_mut() {
                    *t = fix(*t);
                }
            },
            MirTerm::Ret { .. } | MirTerm::Unreachable => {},
        }
    }
    let mut alias = HashMap::default();
    for b in 0..n as u32 {
        if pinned.contains(&b) {
            continue;
        }
        let bb = &mir.blocks[b as usize];
        if bb.insts.is_empty() && matches!(bb.term, MirTerm::Jmp(t) if t != b) {
            let target = map[b as usize];
            if target != b {
                alias.insert(b, target);
            }
        }
    }
    alias
}

fn layout_block_order(
    mir: &MirFunction,
    prefix: &[u32],
    weights: &[f64],
    alias: &HashMap<u32, u32>,
) -> Vec<u32> {
    let all: Vec<u32> = mir
        .blocks
        .iter()
        .map(|b| b.id)
        .filter(|b| !alias.contains_key(b))
        .collect();
    let all_set: HashSet<u32> = all.iter().copied().collect();
    let mut pred_count: HashMap<u32, usize> = HashMap::default();
    for &b in &all {
        for s in mir.succs(b) {
            *pred_count.entry(s).or_insert(0) += 1;
        }
    }
    let reachable = reachable_from(mir, mir.entry);
    let mut placed: HashSet<u32> = HashSet::default();
    let mut order: Vec<u32> = Vec::with_capacity(all.len());
    for &b in prefix {
        if all_set.contains(&b) && placed.insert(b) {
            order.push(b);
        }
    }
    if order.is_empty() && all_set.contains(&mir.entry) {
        placed.insert(mir.entry);
        order.push(mir.entry);
    }
    let mut cur = order.last().copied();
    // PGO-hot functions place the higher-frequency branch target as the
    // fallthrough even when the other target has a single predecessor; cold
    // and unprofiled functions keep the compact single-predecessor-first
    // heuristic.
    let weight_first = mir.is_hot;
    while order.len() < all_set.len() {
        let mut next: Option<u32> = None;
        if let Some(b) = cur {
            let mut best: Option<(i64, i64, u8, std::cmp::Reverse<u32>, u32)> = None;
            for s in mir.succs(b) {
                if !all_set.contains(&s) || placed.contains(&s) {
                    continue;
                }
                let pref = match &mir.blocks[b as usize].term {
                    MirTerm::Jmp(t) if *t == s => 3u8,
                    // Prefer the true edge (source `then` / loop-continue edge)
                    // as the fallthrough when weights tie; this keeps hot loop
                    // bodies contiguous with their exit blocks and avoids a
                    // second unconditional backedge jump.
                    MirTerm::Branch { t, f, .. } => {
                        if s == *t {
                            2u8
                        } else if s == *f {
                            1u8
                        } else {
                            0u8
                        }
                    },
                    _ => 0u8,
                };
                let single = u8::from(pred_count.get(&s).copied().unwrap_or(0) == 1);
                let wq = (weights.get(s as usize).copied().unwrap_or(1.0) * 100.0) as i64;
                let key = if weight_first {
                    (wq, i64::from(single), pref, std::cmp::Reverse(s), s)
                } else {
                    (i64::from(single), wq, pref, std::cmp::Reverse(s), s)
                };
                if best.as_ref().is_none_or(|b| key > *b) {
                    best = Some(key);
                }
            }
            next = best.map(|x| x.4);
        }
        if next.is_none() {
            let mut best: Option<(u8, std::cmp::Reverse<u32>, u32)> = None;
            for &b in &all {
                if placed.contains(&b) {
                    continue;
                }
                let key = (u8::from(reachable.contains(&b)), std::cmp::Reverse(b), b);
                if best.as_ref().is_none_or(|x| key > *x) {
                    best = Some(key);
                }
            }
            next = best.map(|x| x.2);
        }
        let Some(n) = next else { break };
        if !placed.insert(n) {
            break;
        }
        order.push(n);
        cur = Some(n);
    }
    for b in all {
        if placed.insert(b) {
            order.push(b);
        }
    }
    // Rotate simple loop latches before their header when the header branches
    // back to the latch.  Besides shortening the backedge branch to one
    // conditional jump, this lets a latch containing real phi-copy moves fall
    // through into the header instead of executing Movs + unconditional JMP.
    // Current implementation handles Jmp(h) terms; conditional branches are
    // handled by the existing block layout weights (PGO hot-first fallthrough).
    let n = mir.blocks.len();
    let mut idx = 0usize;
    while idx < order.len() {
        let b = order[idx];
        if prefix.contains(&b) || b == mir.entry {
            idx += 1;
            continue;
        }
        let MirTerm::Jmp(h) = mir.blocks[b as usize].term else {
            idx += 1;
            continue;
        };
        if (h as usize) >= n || h == b || prefix.contains(&h) {
            idx += 1;
            continue;
        }
        let header_has_edge = matches!(
            &mir.blocks[h as usize].term,
            MirTerm::Branch { t, f, .. } if *t == b || *f == b
        );
        let only_pred_is_header =
            (0..n).all(|p| p == h as usize || !mir.succs(p as u32).contains(&b));
        if header_has_edge && only_pred_is_header {
            if let Some(hp) = order.iter().position(|&x| x == h) {
                if hp < idx {
                    order.remove(idx);
                    order.insert(hp, b);
                    continue;
                }
            }
        }
        idx += 1;
    }
    if !alias.is_empty() {
        // Empty jump blocks are pure labels: place them immediately before
        // their resolved target so their `jmp target` is a fallthrough and the
        // label addresses the target's first byte.
        let mut before: HashMap<u32, Vec<u32>> = HashMap::default();
        let mut orphans: Vec<u32> = Vec::new();
        let mut aliases: Vec<u32> = alias.keys().copied().collect();
        aliases.sort_unstable();
        for b in aliases {
            let t = alias[&b];
            if order.contains(&t) {
                before.entry(t).or_default().push(b);
            } else {
                orphans.push(b);
            }
        }
        let mut out = Vec::with_capacity(order.len() + alias.len());
        for b in order {
            if let Some(list) = before.remove(&b) {
                out.extend(list);
            }
            out.push(b);
        }
        out.extend(orphans);
        order = out;
    }
    order
}

/// True when a machine instruction writing `dst` leaves the upper 32 bits of
/// the 64-bit GP register zeroed.  Only forms whose encoder always uses a
/// 32-bit destination (which zeroes the upper half on x86_64) qualify.
fn phys_def_zeroes_upper32(kind: &MirInstKind, dst: PhysReg) -> bool {
    if dst.class != RegClass::Gp {
        return false;
    }
    match kind {
        MirInstKind::Mov {
            dst: d, width: 4, ..
        }
        | MirInstKind::Lea {
            dst: d, width: 4, ..
        }
        | MirInstKind::Alu {
            dst: d, width: 4, ..
        }
        | MirInstKind::Imul {
            dst: d, width: 4, ..
        }
        | MirInstKind::Shift {
            dst: d, width: 4, ..
        }
        | MirInstKind::Unary {
            dst: d, width: 4, ..
        }
        | MirInstKind::Bswap {
            dst: d, width: 4, ..
        }
        | MirInstKind::Cmov {
            dst: d, width: 4, ..
        }
        | MirInstKind::CmovCmp {
            dst: d, width: 4, ..
        }
        | MirInstKind::CmpSet { dst: d, .. }
        | MirInstKind::CmpSetMem { dst: d, .. } => *d == Reg::Phys(dst),
        // Loading a non-negative immediate that fits in u32 produces a
        // canonical zero-extended 64-bit value as well.
        MirInstKind::Mov {
            dst: d,
            src: Value::Imm(x),
            width: 8,
        } => *d == Reg::Phys(dst) && (*x as u64) <= u32::MAX as u64,
        MirInstKind::AluMem { dst: d, mem, .. } => *d == Reg::Phys(dst) && mem.width == 4,
        MirInstKind::Load {
            dst: d,
            width,
            signed,
            ..
        }
        | MirInstKind::SpillLoad {
            dst: d,
            width,
            signed,
            ..
        } => *d == Reg::Phys(dst) && !*signed && *width <= 4,
        MirInstKind::Convert { dst: d, to, .. } => {
            *d == Reg::Phys(dst) && !to.is_float && to.width <= 4
        },
        _ => false,
    }
}

/// Post-RA counterpart of `cfgopt::remove_redundant_narrow_self_moves`.
///
/// After coalescing, a `movl d, d` can appear because the virtual source and
/// destination were assigned the same physical register.  It is only
/// observable if a later 64-bit use relies on the zero-extension, or if an
/// earlier 64-bit definition left the upper half dirty.  Remove it when every
/// definition of that physical register already zeroes the upper 32 bits, or
/// every use reads at most 32 bits.  This lets empty phi-edge blocks collapse
/// and removes a redundant instruction on every hot loop backedge.
fn remove_redundant_width4_self_moves(mir: &mut MirFunction) -> bool {
    let mut cand_mask: u32 = 0;
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::Mov {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                width: 4,
            } = &inst.kind
            {
                if d == s && d.class == RegClass::Gp && d.num < 16 {
                    cand_mask |= 1u32 << d.num;
                }
            }
        }
    }
    if cand_mask == 0 {
        return false;
    }
    let n = mir.blocks.len();
    if n == 0 {
        return false;
    }
    let entry = mir.entry as usize;

    // Wide use mask for one instruction: registers whose upper 32 bits are
    // observed by a >32-bit operand (including 64-bit address/index bases).
    let wide_uses_of = |kind: &MirInstKind| -> u32 {
        let (uses, _) = super::regalloc::inst_uses_defs_kind(kind);
        let mut total = [0usize; 16];
        for u in uses.as_slice() {
            if let Reg::Phys(p) = *u {
                if p.class == RegClass::Gp && p.num < 16 && (cand_mask & (1u32 << p.num)) != 0 {
                    total[p.num as usize] += 1;
                }
            }
        }
        let mut mapped = [0usize; 16];
        let mut clone = kind.clone();
        super::ir::map_use_regs_in_kind(&mut clone, 4, &mut |r| {
            if let Reg::Phys(p) = *r {
                if p.class == RegClass::Gp && p.num < 16 && (cand_mask & (1u32 << p.num)) != 0 {
                    mapped[p.num as usize] += 1;
                }
            }
        });
        let mut mask = 0u32;
        for r in 0..16 {
            if total[r] > mapped[r] {
                mask |= 1u32 << r;
            }
        }
        mask
    };
    let defs_mask_of = |kind: &MirInstKind| -> u32 {
        let (_, defs) = super::regalloc::inst_uses_defs_kind(kind);
        let mut mask = 0u32;
        for d in defs.as_slice() {
            if let Reg::Phys(p) = *d {
                if p.class == RegClass::Gp && p.num < 16 {
                    mask |= 1u32 << p.num;
                }
            }
        }
        mask
    };
    let term_wide_uses = |term: &MirTerm| -> u32 {
        let mut total = [0usize; 16];
        let mut tu = Vec::new();
        term_uses(term, &mut tu);
        for u in tu {
            if let Reg::Phys(p) = u {
                if p.class == RegClass::Gp && p.num < 16 && (cand_mask & (1u32 << p.num)) != 0 {
                    total[p.num as usize] += 1;
                }
            }
        }
        let mut mapped = [0usize; 16];
        let mut clone = term.clone();
        super::ir::map_use_regs_in_term(&mut clone, 4, &mut |r| {
            if let Reg::Phys(p) = *r {
                if p.class == RegClass::Gp && p.num < 16 && (cand_mask & (1u32 << p.num)) != 0 {
                    mapped[p.num as usize] += 1;
                }
            }
        });
        let mut mask = 0u32;
        for r in 0..16 {
            if total[r] > mapped[r] {
                mask |= 1u32 << r;
            }
        }
        mask
    };

    // Backward may-liveness of upper-32 bits: `live_after` contains register
    // bit r when some path reaches a wide read of r before r is overwritten.
    let mut live_in = vec![0u32; n];
    let mut live_out = vec![0u32; n];
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); n];
    for b in 0..n {
        for s in mir.succs(b as u32) {
            if (s as usize) < n {
                preds[s as usize].push(b as u32);
            }
        }
    }
    let _ = &preds;
    let mut rounds = 0usize;
    loop {
        let mut changed = false;
        for bid in (0..n).rev() {
            let mut live = 0u32;
            for s in mir.succs(bid as u32) {
                if let Some(&v) = live_in.get(s as usize) {
                    live |= v;
                }
            }
            let bb = &mir.blocks[bid];
            live |= term_wide_uses(&bb.term);
            for inst in bb.insts.iter().rev() {
                let d = defs_mask_of(&inst.kind);
                let u = wide_uses_of(&inst.kind);
                live = (live & !d) | u;
            }
            if live_out[bid] != live {
                live_out[bid] = live;
                changed = true;
            }
            if live_in[bid] != live {
                live_in[bid] = live;
                changed = true;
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

    // Forward must-zero-extension state to cover self-moves whose upper read
    // is live but whose upper bits are already known zero.
    let transfer_zero = |cur: &mut u32, inst: &MirInst| {
        let (_, defs) = super::regalloc::inst_uses_defs_raw(inst);
        for d in defs.as_slice() {
            if let Reg::Phys(p) = *d {
                if p.class == RegClass::Gp && p.num < 16 && (cand_mask & (1u32 << p.num)) != 0 {
                    if phys_def_zeroes_upper32(&inst.kind, p) {
                        *cur |= 1u32 << p.num;
                    } else {
                        *cur &= !(1u32 << p.num);
                    }
                }
            }
        }
    };
    let mut in_zero = vec![cand_mask; n];
    let mut out_zero = vec![cand_mask; n];
    if entry < n {
        in_zero[entry] = 0;
    }
    let mut zrounds = 0usize;
    loop {
        let mut changed = false;
        for bid in 0..n {
            let new_in = if bid == entry || preds[bid].is_empty() {
                0
            } else {
                let mut m = cand_mask;
                for &p in &preds[bid] {
                    if let Some(&out) = out_zero.get(p as usize) {
                        m &= out;
                    }
                }
                m
            };
            if new_in != in_zero[bid] {
                in_zero[bid] = new_in;
                changed = true;
            }
            let mut cur = new_in;
            for inst in &mir.blocks[bid].insts {
                transfer_zero(&mut cur, inst);
            }
            if cur != out_zero[bid] {
                out_zero[bid] = cur;
                changed = true;
            }
        }
        if !changed {
            break;
        }
        zrounds += 1;
        if zrounds >= 64 {
            return false;
        }
    }

    let mut changed = false;
    for bid in 0..n {
        let bb = &mir.blocks[bid];
        let mut live_after = vec![0u32; bb.insts.len()];
        let mut live = live_out[bid] | term_wide_uses(&bb.term);
        for i in (0..bb.insts.len()).rev() {
            live_after[i] = live;
            let d = defs_mask_of(&bb.insts[i].kind);
            let u = wide_uses_of(&bb.insts[i].kind);
            live = (live & !d) | u;
        }
        let mut cur = in_zero[bid];
        for (i, inst) in mir.blocks[bid].insts.iter_mut().enumerate() {
            let mut remove = false;
            if let MirInstKind::Mov {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                width: 4,
            } = &inst.kind
            {
                if d == s && d.class == RegClass::Gp && d.num < 16 {
                    let bit = 1u32 << d.num;
                    let upper_live = (live_after[i] & bit) != 0;
                    let known_zero = (cur & bit) != 0;
                    if !upper_live || known_zero {
                        remove = true;
                    }
                }
            }
            if remove {
                inst.kind = MirInstKind::Nop;
                changed = true;
            } else {
                transfer_zero(&mut cur, inst);
            }
        }
        mir.blocks[bid]
            .insts
            .retain(|i| !matches!(i.kind, MirInstKind::Nop));
    }
    changed
}

/// Remove no-op instructions that only become visible after allocation
/// (self moves between the same physical register).  `emit_mov_rr` already
/// treats width>=4 self-moves as no-ops; dropping them here lets the layout
/// see empty edge blocks and alias them away.
///
/// A 32-bit self move is not a no-op on x86_64: writing the low 32 bits
/// clears the upper 32 bits.  Keep it so coalescing a narrow copy cannot
/// silently drop the zero-extension.
fn strip_post_ra_noops(mir: &mut MirFunction) {
    for bb in &mut mir.blocks {
        bb.insts.retain(|inst| {
            if matches!(inst.kind, MirInstKind::Nop) {
                return false;
            }
            // A 32-bit self move is not a no-op on x86_64: writing the low
            // 32 bits clears the upper 32 bits.  Keep it so coalescing a
            // narrow copy cannot silently drop the zero-extension.
            !matches!(
                &inst.kind,
                MirInstKind::Mov {
                    dst: Reg::Phys(d),
                    src: Value::Reg(Reg::Phys(s)),
                    width,
                } if d == s && *width != 4
            )
        });
    }
}

fn phys_reg_bit(r: Reg) -> Option<u64> {
    match r {
        Reg::Phys(p) if p.class == RegClass::Gp && p.num < 16 => Some(1u64 << p.num),
        Reg::Phys(p) if p.class == RegClass::Xmm && p.num < 16 => Some(1u64 << (16 + p.num)),
        _ => None,
    }
}

fn fold_use_of_frame_addr(inst: &mut MirInst, p: PhysReg, off: i64, frame_base: Reg) -> bool {
    let fits = |d: i64| d >= i32::MIN as i64 && d <= i32::MAX as i64;
    let prev = Reg::Phys(p);
    let r13 = frame_base;
    match &mut inst.kind {
        MirInstKind::Load {
            base, index, disp, ..
        }
        | MirInstKind::Store {
            base, index, disp, ..
        } if *base == prev && !index.is_some_and(|(r, _)| r == prev) && fits(*disp + off) => {
            *base = r13;
            *disp += off;
            return true;
        },
        MirInstKind::Lea {
            base, index, disp, ..
        } if *base == prev && !index.is_some_and(|(r, _)| r == prev) && fits(*disp + off) => {
            *base = r13;
            *disp += off;
            return true;
        },
        MirInstKind::AluMem { mem, .. }
        | MirInstKind::MemAlu { mem, .. }
        | MirInstKind::CmpSetMem { mem, .. }
        | MirInstKind::CmovMem { mem, .. }
            if mem.base == prev
                && !mem.index.is_some_and(|(r, _)| r == prev)
                && fits(mem.disp + off) =>
        {
            mem.base = r13;
            mem.disp += off;
            return true;
        },
        _ => {},
    }
    false
}

fn gp_addr_reg(r: Reg) -> Option<PhysReg> {
    match r {
        Reg::Phys(p) if p.class == RegClass::Gp && p.num != 4 => Some(p),
        _ => None,
    }
}

/// Fold a single-use `Lea` address computation into the consuming memory
/// operand.  The caller guarantees the intermediate register is consumed
/// exactly once and the lea inputs are not rewritten before the consumer.
fn fold_use_of_lea(
    inst: &mut MirInst,
    dst_p: PhysReg,
    base: Reg,
    index: Option<(Reg, u8)>,
    off: i64,
) -> bool {
    let fits = |d: i64| d >= i32::MIN as i64 && d <= i32::MAX as i64;
    let prev = Reg::Phys(dst_p);
    let ok_index = |idx: Option<(Reg, u8)>| -> bool {
        match idx {
            None => true,
            Some((r, scale)) => {
                matches!(scale, 1 | 2 | 4 | 8)
                    && matches!(r, Reg::Phys(p) if p.class == RegClass::Gp && p.num != 4)
            },
        }
    };
    if !ok_index(index) {
        return false;
    }
    match &mut inst.kind {
        MirInstKind::Load {
            base: b,
            index: idx,
            disp,
            ..
        }
        | MirInstKind::Store {
            base: b,
            index: idx,
            disp,
            ..
        } if *b == prev && !idx.is_some_and(|(r, _)| r == prev) && fits(*disp + off) => {
            if let Some((ir, scale)) = index {
                if idx.is_some() {
                    return false;
                }
                *idx = Some((ir, scale));
            }
            *b = base;
            *disp += off;
            true
        },
        MirInstKind::Lea {
            base: b,
            index: idx,
            disp,
            ..
        } if *b == prev && !idx.is_some_and(|(r, _)| r == prev) && fits(*disp + off) => {
            if let Some((ir, scale)) = index {
                if idx.is_some() {
                    return false;
                }
                *idx = Some((ir, scale));
            }
            *b = base;
            *disp += off;
            true
        },
        MirInstKind::AluMem { mem, .. }
        | MirInstKind::MemAlu { mem, .. }
        | MirInstKind::CmpSetMem { mem, .. }
        | MirInstKind::CmovMem { mem, .. }
            if mem.base == prev
                && !mem.index.is_some_and(|(r, _)| r == prev)
                && fits(mem.disp + off) =>
        {
            if let Some((ir, scale)) = index {
                if mem.index.is_some() {
                    return false;
                }
                mem.index = Some((ir, scale));
            }
            mem.base = base;
            mem.disp += off;
            true
        },
        _ => false,
    }
}

/// After RA, a FrameAddr is often used only once as the base of a memory
/// access.  Fold the slot displacement directly into that access so the
/// frame-address LEA disappears.  Physical-register liveness keeps this safe
/// across blocks and register reuse.
fn fold_single_use_frame_addrs(mir: &mut MirFunction, slot_offsets: &[i64], frame_base: Reg) {
    let nblocks = mir.blocks.len();
    let frame_base_num = match frame_base {
        Reg::Phys(p) => p.num,
        _ => 13,
    };
    if !mir.blocks.iter().any(|b| {
        b.insts.iter().any(|i| match i.kind {
            MirInstKind::FrameAddr {
                dst: Reg::Phys(p), ..
            } => p.class == RegClass::Gp && p.num != frame_base_num,
            MirInstKind::Lea {
                dst: Reg::Phys(p),
                width: 8,
                ..
            } => p.class == RegClass::Gp && p.num != frame_base_num,
            _ => false,
        })
    }) {
        return;
    }
    let mut inst_masks: Vec<Vec<(u64, u64)>> = Vec::with_capacity(nblocks);
    let mut block_use = vec![0u64; nblocks];
    let mut block_def = vec![0u64; nblocks];
    let mut term_use = vec![0u64; nblocks];
    for bid in 0..nblocks {
        let bb = &mir.blocks[bid];
        let mut defined = 0u64;
        let mut used = 0u64;
        let mut masks = Vec::with_capacity(bb.insts.len());
        for inst in &bb.insts {
            let (u, d) = inst_uses_defs(mir, inst);
            let mut um = 0u64;
            let mut dm = 0u64;
            for r in &u {
                if let Some(bit) = phys_reg_bit(*r) {
                    um |= bit;
                    if defined & bit == 0 {
                        used |= bit;
                    }
                }
            }
            for r in &d {
                if let Some(bit) = phys_reg_bit(*r) {
                    dm |= bit;
                }
            }
            defined |= dm;
            masks.push((um, dm));
        }
        let mut tu = Vec::new();
        super::regalloc::term_uses(&bb.term, &mut tu);
        let mut tm = 0u64;
        for r in tu {
            if let Some(bit) = phys_reg_bit(r) {
                tm |= bit;
                if defined & bit == 0 {
                    used |= bit;
                }
            }
        }
        inst_masks.push(masks);
        block_use[bid] = used;
        block_def[bid] = defined;
        term_use[bid] = tm;
    }
    let mut live_in = vec![0u64; nblocks];
    let mut live_out = vec![0u64; nblocks];
    loop {
        let mut changed = false;
        for bid in (0..nblocks).rev() {
            let mut out = 0u64;
            for s in mir.succs(bid as u32) {
                if let Some(&lin) = live_in.get(s as usize) {
                    out |= lin;
                }
            }
            let lin = block_use[bid] | (out & !block_def[bid]);
            if out != live_out[bid] || lin != live_in[bid] {
                live_out[bid] = out;
                live_in[bid] = lin;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for bid in 0..nblocks {
        let len = mir.blocks[bid].insts.len();
        let mut after = vec![0u64; len];
        let mut live = live_out[bid] | term_use[bid];
        for idx in (0..len).rev() {
            after[idx] = live;
            let (um, dm) = inst_masks[bid][idx];
            live = (live & !dm) | um;
        }
        for i in 0..len {
            enum AddrKind {
                Frame {
                    slot: u32,
                    addend: i64,
                    phys: PhysReg,
                },
                Lea {
                    base: Reg,
                    index: Option<(Reg, u8)>,
                    disp: i64,
                    phys: PhysReg,
                },
            }
            let addr = match mir.blocks[bid].insts[i].kind {
                MirInstKind::FrameAddr {
                    dst: Reg::Phys(p),
                    slot,
                    addend,
                } if p.class == RegClass::Gp && p.num != 13 && p.num != 4 => {
                    Some(AddrKind::Frame {
                        slot,
                        addend,
                        phys: p,
                    })
                },
                MirInstKind::Lea {
                    dst: Reg::Phys(p),
                    base,
                    index,
                    disp,
                    width: 8,
                } if p.class == RegClass::Gp
                    && p.num != 13
                    && p.num != 4
                    && gp_addr_reg(base).is_some()
                    && base != Reg::Phys(p)
                    && !index.is_some_and(|(r, _)| r == Reg::Phys(p)) =>
                {
                    Some(AddrKind::Lea {
                        base,
                        index,
                        disp,
                        phys: p,
                    })
                },
                _ => None,
            };
            let Some(addr) = addr else { continue };
            let (phys, src_bits, off, is_lea, base, index) = match addr {
                AddrKind::Frame { slot, addend, phys } => (
                    phys,
                    0u64,
                    slot_offsets.get(slot as usize).copied().unwrap_or(0) + addend,
                    false,
                    Reg::Phys(phys),
                    None,
                ),
                AddrKind::Lea {
                    base,
                    index,
                    disp,
                    phys,
                } => {
                    let mut sb = 0u64;
                    for r in [Some(base), index.map(|(r, _)| r)].into_iter().flatten() {
                        if let Some(b) = phys_reg_bit(r) {
                            sb |= b;
                        }
                    }
                    (phys, sb, disp, true, base, index)
                },
            };
            let bit = phys_reg_bit(Reg::Phys(phys)).unwrap_or(0);
            if bit == 0 {
                continue;
            }
            let mut folds: Vec<(usize, MirInst)> = Vec::new();
            let mut clobbered = false;
            let mut ok = true;
            let mut overwritten = false;
            let mut j = i + 1;
            while j < len {
                let (um, dm) = inst_masks[bid][j];
                if um & bit != 0 {
                    if clobbered {
                        ok = false;
                        break;
                    }
                    let mut candidate = mir.blocks[bid].insts[j].clone();
                    let folded = if is_lea {
                        fold_use_of_lea(&mut candidate, phys, base, index, off)
                    } else {
                        fold_use_of_frame_addr(&mut candidate, phys, off, frame_base)
                    };
                    if !folded {
                        ok = false;
                        break;
                    }
                    // Never fold if another operand of the same instruction
                    // still reads the address from the register.
                    let (uses, _) = super::regalloc::inst_uses_defs_raw(&candidate);
                    if uses.contains(&Reg::Phys(phys)) {
                        ok = false;
                        break;
                    }
                    folds.push((j, candidate));
                    if dm & bit != 0 {
                        // The consumer defines the register with its own
                        // result; anything later belongs to the new value.
                        overwritten = true;
                        break;
                    }
                    if dm & src_bits != 0 {
                        // The consumer itself reads the lea inputs before
                        // overwriting them (x86 single-instruction semantics),
                        // but any following use cannot be folded.
                        clobbered = true;
                    }
                    j += 1;
                    continue;
                }
                if dm & bit != 0 {
                    overwritten = true;
                    break;
                }
                if dm & src_bits != 0 {
                    clobbered = true;
                }
                j += 1;
            }
            if !ok || folds.is_empty() {
                continue;
            }
            if !overwritten && (live_out[bid] | term_use[bid]) & bit != 0 {
                continue;
            }
            for (j, candidate) in folds {
                mir.blocks[bid].insts[j] = candidate;
            }
            let _ = after;
            mir.blocks[bid].insts[i].kind = MirInstKind::Nop;
        }
        mir.blocks[bid]
            .insts
            .retain(|inst| !matches!(inst.kind, MirInstKind::Nop));
    }
}

fn fold_use_of_global_addr(inst: &mut MirInst, p: PhysReg, sym: &str) -> bool {
    let prev = Reg::Phys(p);
    let fits = |d: i64| d >= i32::MIN as i64 && d <= i32::MAX as i64;
    match &mut inst.kind {
        MirInstKind::Load {
            dst,
            base,
            index,
            disp,
            width,
            signed,
            volatile,
        } if *base == prev && index.is_none() && fits(*disp) =>
        {
            let kind = MirInstKind::LoadSym {
                dst: *dst,
                sym: sym.to_string(),
                index: *index,
                disp: *disp,
                width: *width,
                signed: *signed,
                volatile: *volatile,
            };
            *inst = MirInst::new(kind, inst.span.clone());
            true
        },
        MirInstKind::Lea {
            dst,
            base,
            index,
            disp,
            width,
        } if *base == prev
            && index.is_none()
            && fits(*disp)
            && matches!(*width, 4 | 8) =>
        {
            let kind = MirInstKind::LeaSym {
                dst: *dst,
                sym: sym.to_string(),
                index: *index,
                disp: *disp,
                width: *width,
            };
            *inst = MirInst::new(kind, inst.span.clone());
            true
        },
        MirInstKind::Store {
            base,
            index,
            disp,
            src,
            width,
            volatile,
        } if *base == prev && index.is_none() && fits(*disp) =>
        {
            let kind = MirInstKind::StoreSym {
                sym: sym.to_string(),
                index: *index,
                disp: *disp,
                src: src.clone(),
                width: *width,
                volatile: *volatile,
            };
            *inst = MirInst::new(kind, inst.span.clone());
            true
        },
        MirInstKind::AluMem { mem, .. }
        | MirInstKind::MemAlu { mem, .. }
        | MirInstKind::CmpSetMem { mem, .. }
        | MirInstKind::CmovMem { mem, .. }
            if mem.sym.is_none() && mem.base == prev && mem.index.is_none() && fits(mem.disp) =>
        {
            mem.sym = Some(crate::symbol::Sym::intern(sym));
            true
        },
        _ => false,
    }
}

/// Fold a single-use `AddrOf` (RIP-relative symbol address) into the
/// consuming load/store memory operand: `lea sym(%rip),%r; mov (%r),%e`
/// becomes `mov sym(%rip),%e`.
///
/// The operand is restricted to **no index**: x86-64 has no
/// `sym(%rip,%index,scale)` encoding (`mod=00 rm=101` has no SIB, so base and
/// index can never coexist), and the only other 1-instruction form is the
/// absolute SIB `sym(,%index,scale)` which needs `R_X86_64_32S` and is
/// rejected by the linker for PIE/shared outputs (gcc emits that form only
/// under `-fno-pie`).  Indexed accesses stay `lea` + `(%base,%index,scale)`.
/// For the non-indexed case the folded form emits `sym+disp(%rip)` with
/// `R_X86_64_PC32`, which is both 1 byte shorter than the absolute SIB and
/// linkable into PIE objects.  Physical-register liveness keeps the rewrite
/// safe across blocks and register reuse.
pub(crate) fn fold_single_use_global_addrs(
    mir: &mut MirFunction,
    allow: &dyn Fn(&str, bool) -> bool,
) {
    const TOP: u32 = u32::MAX;
    let nblocks = mir.blocks.len();
    if nblocks == 0 {
        return;
    }
    // Assign an id to every foldable AddrOf definition.  Values flowing
    // through physical registers are then tracked by a must-dataflow over
    // the whole CFG, so an address defined in one block can still be folded
    // into uses in dominated successor blocks.
    let mut id_map: Vec<Vec<u32>> = mir
        .blocks
        .iter()
        .map(|b| vec![0u32; b.insts.len()])
        .collect();
    let mut id_sym: Vec<String> = vec![String::new()];
    for bid in 0..nblocks {
        for idx in 0..mir.blocks[bid].insts.len() {
            if let MirInstKind::AddrOf {
                dst: Reg::Phys(p),
                sym,
                is_func,
            } = &mir.blocks[bid].insts[idx].kind
            {
                if p.class == RegClass::Gp
                    && p.num < 16
                    && p.num != 4
                    && p.num != 13
                    && allow(sym, *is_func)
                {
                    id_sym.push(sym.clone());
                    id_map[bid][idx] = (id_sym.len() - 1) as u32;
                }
            }
        }
    }
    if id_sym.len() == 1 {
        return;
    }
    let mut preds: Vec<Vec<u32>> = vec![Vec::new(); nblocks];
    for b in 0..nblocks {
        for s in mir.succs(b as u32) {
            if (s as usize) < nblocks {
                preds[s as usize].push(b as u32);
            }
        }
    }
    let mut in_st = vec![[TOP; 16]; nblocks];
    let mut out_st = vec![[TOP; 16]; nblocks];
    let entry = (mir.entry as usize).min(nblocks - 1);
    in_st[entry] = [0; 16];
    // Greatest fixed point of the forward must-analysis: TOP means "not
    // analysed yet" at joins, 0 means "no unique symbol address", and a
    // non-zero id names the defining AddrOf instruction.
    let max_iters = nblocks.saturating_mul(4).max(16);
    for _ in 0..max_iters {
        let mut changed = false;
        for bid in 0..nblocks {
            let new_in = if bid == entry || preds[bid].is_empty() {
                [0u32; 16]
            } else {
                let mut st = [TOP; 16];
                for &p in &preds[bid] {
                    let po = &out_st[p as usize];
                    for r in 0..16 {
                        if st[r] == TOP {
                            st[r] = po[r];
                        } else if st[r] != po[r] {
                            st[r] = 0;
                        }
                    }
                }
                st
            };
            let mut st = new_in;
            for (idx, inst) in mir.blocks[bid].insts.iter().enumerate() {
                let id = id_map[bid][idx];
                if id != 0 {
                    if let MirInstKind::AddrOf {
                        dst: Reg::Phys(p),
                        ..
                    } = &inst.kind
                    {
                        st[p.num as usize] = id;
                    }
                } else {
                    let (_, defs) = super::regalloc::inst_uses_defs_raw(inst);
                    for r in defs.as_slice() {
                        if let Reg::Phys(p) = r {
                            if p.class == RegClass::Gp && p.num < 16 {
                                st[p.num as usize] = 0;
                            }
                        }
                    }
                }
            }
            if new_in != in_st[bid] || st != out_st[bid] {
                in_st[bid] = new_in;
                out_st[bid] = st;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Rewrite foldable uses under the converged must facts.
    let mut applied: Vec<(usize, usize, u32, MirInst)> = Vec::new();
    for bid in 0..nblocks {
        let mut st = in_st[bid];
        for idx in 0..mir.blocks[bid].insts.len() {
            let id = id_map[bid][idx];
            if id == 0 {
                let inst = mir.blocks[bid].insts[idx].clone();
                let (uses, _) = super::regalloc::inst_uses_defs_raw(&inst);
                let mut chosen: Option<(PhysReg, u32, String)> = None;
                for r in uses.as_slice() {
                    if let Reg::Phys(p) = *r {
                        if p.class == RegClass::Gp && p.num < 16 {
                            let cur = st[p.num as usize];
                            if cur != 0 && cur != TOP {
                                chosen = Some((p, cur, id_sym[cur as usize].clone()));
                                break;
                            }
                        }
                    }
                }
                if let Some((p, id_used, sym)) = chosen {
                    let mut cand = inst.clone();
                    if fold_use_of_global_addr(&mut cand, p, &sym) {
                        let (uses2, _) = super::regalloc::inst_uses_defs_raw(&cand);
                        if !uses2.contains(&Reg::Phys(p)) {
                            mir.blocks[bid].insts[idx] = cand;
                            applied.push((bid, idx, id_used, inst.clone()));
                        }
                    }
                }
            }
            let inst = &mir.blocks[bid].insts[idx];
            if id != 0 {
                if let MirInstKind::AddrOf {
                    dst: Reg::Phys(p),
                    ..
                } = &inst.kind
                {
                    st[p.num as usize] = id;
                }
            } else {
                let (_, defs) = super::regalloc::inst_uses_defs_raw(inst);
                for r in defs.as_slice() {
                    if let Reg::Phys(p) = r {
                        if p.class == RegClass::Gp && p.num < 16 {
                            st[p.num as usize] = 0;
                        }
                    }
                }
            }
        }
    }
    // Delete AddrOf definitions whose destination is dead after all uses
    // have been folded.  Liveness is recomputed on the rewritten CFG.
    let mut use_mask = vec![0u64; nblocks];
    let mut def_mask = vec![0u64; nblocks];
    let mut term_mask = vec![0u64; nblocks];
    for bid in 0..nblocks {
        let mut used = 0u64;
        let mut defined = 0u64;
        for inst in &mir.blocks[bid].insts {
            let (u, d) = super::regalloc::inst_uses_defs_raw(inst);
            for r in u.as_slice() {
                if let Some(bit) = phys_reg_bit(*r) {
                    if defined & bit == 0 {
                        used |= bit;
                    }
                }
            }
            for r in d.as_slice() {
                if let Some(bit) = phys_reg_bit(*r) {
                    defined |= bit;
                }
            }
        }
        let mut tu = Vec::new();
        super::regalloc::term_uses(&mir.blocks[bid].term, &mut tu);
        for r in tu {
            if let Some(bit) = phys_reg_bit(r) {
                if defined & bit == 0 {
                    used |= bit;
                }
                term_mask[bid] |= bit;
            }
        }
        use_mask[bid] = used;
        def_mask[bid] = defined;
    }
    let mut live_in = vec![0u64; nblocks];
    let mut live_out = vec![0u64; nblocks];
    loop {
        let mut changed = false;
        for bid in (0..nblocks).rev() {
            let mut out = 0u64;
            for s in mir.succs(bid as u32) {
                if let Some(&lin) = live_in.get(s as usize) {
                    out |= lin;
                }
            }
            let lin = use_mask[bid] | (out & !def_mask[bid]);
            if out != live_out[bid] || lin != live_in[bid] {
                live_out[bid] = out;
                live_in[bid] = lin;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut del_by_block: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    let mut deleted_ids: std::collections::HashSet<u32> =
        std::collections::HashSet::new();
    for bid in 0..nblocks {
        let len = mir.blocks[bid].insts.len();
        let mut live = live_out[bid] | term_mask[bid];
        let mut del: Vec<usize> = Vec::new();
        for i in (0..len).rev() {
            let inst = &mir.blocks[bid].insts[i];
            let id = id_map[bid][i];
            if id != 0 {
                if let MirInstKind::AddrOf {
                    dst: Reg::Phys(p),
                    ..
                } = &inst.kind
                {
                    if let Some(bit) = phys_reg_bit(Reg::Phys(*p)) {
                        if live & bit == 0 {
                            del.push(i);
                            deleted_ids.insert(id);
                        }
                    }
                }
            }
            let (u, d) = super::regalloc::inst_uses_defs_raw(inst);
            let mut um = 0u64;
            let mut dm = 0u64;
            for r in u.as_slice() {
                if let Some(bit) = phys_reg_bit(*r) {
                    um |= bit;
                }
            }
            for r in d.as_slice() {
                if let Some(bit) = phys_reg_bit(*r) {
                    dm |= bit;
                }
            }
            live = (live & !dm) | um;
        }
        del_by_block[bid] = del;
    }
    // If an AddrOf survives (its address is also needed for a call argument,
    // a terminator, or a non-foldable consumer), revert the rewrites tied to
    // that definition: keeping the LEA avoids enlarging the memory encodings
    // for no instruction-count gain.
    for (bid, idx, id_used, orig) in applied {
        if !deleted_ids.contains(&id_used) {
            mir.blocks[bid].insts[idx] = orig;
        }
    }
    for bid in 0..nblocks {
        let mut del = std::mem::take(&mut del_by_block[bid]);
        if !del.is_empty() {
            del.sort_unstable();
            let mut pos = 0usize;
            let mut di = 0usize;
            mir.blocks[bid].insts.retain(|_| {
                let remove = di < del.len() && del[di] == pos;
                if remove {
                    di += 1;
                }
                pos += 1;
                !remove
            });
        }
    }
}

/// Fold a block-final jump-table load into its indirect jump:
/// `dst = [base + index*scale + disp] ; jmp *dst` becomes `jmp *[...]`.
///
/// A computed-goto switch lowers to exactly this pair, and gcc emits the
/// memory-form `jmp [tbl(,index,8)]`: one instruction, and no integer register
/// tied up holding the dispatch address.  In the VDBE the dispatch block runs
/// once per bytecode instruction, so the saved `mov` is tens of millions of
/// dynamic instructions.
///
/// The fold is only applied when the loaded value has no other consumer:
///
/// * the load must be the last instruction of the block (nothing can clobber
///   the memory or the address registers between the load and the branch);
/// * the destination must be a GP physical register that is dead at the
///   terminator, i.e. not live into any successor and not used by the
///   terminator itself.  `%rsp` is excluded as a destination, and `%rsp` is
///   excluded as a SIB index for the same reasons as every other memory form.
///
/// Because the destination is dead, removing the load frees the register and
/// cannot change any other block's code.
/// Fold a block-final jump-table load into its indirect jump:
/// `dst = [base + index*scale + disp] ; jmp *dst` becomes `jmp *[...]`.
///
/// A computed-goto switch lowers to exactly this pair and gcc emits the
/// memory form `jmp [tbl(,index,8)]`: one instruction and no integer register
/// reserved for the dispatch address.  The VDBE dispatch block runs once per
/// bytecode instruction, so the removed `mov` is tens of millions of dynamic
/// instructions.
///
/// Conditions (all of them required):
///
/// * the load is the block's *last* instruction, so nothing between the load
///   and the branch can rewrite the table or the address registers, and no
///   epilogue runs in between (restore blocks are excluded: their frame
///   adjustment would move the stack before the relocated access);
/// * the load is 8-byte, zero-extending, and its destination is a GP physical
///   register that is dead at the terminator — the jump is its only consumer.
///   Liveness is recomputed from the current MIR (the fold runs after the other
///   post-RA rewrites, so the allocator's snapshot no longer matches the code);
/// * no call sits earlier in the block, because a call can adjust the frame and
///   a stack-relative table access must stay on the frame it was computed on;
/// * `%rsp` is not the destination and not the SIB index (not encodable).
pub(crate) fn fold_indirect_jump_loads(
    mir: &mut MirFunction,
    restore_blocks: &HashSet<u32>,
) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("DCC_MIR_IJMP_FOLD").as_deref() != Ok("0")) {
        return;
    }
    let nblocks = mir.blocks.len();
    let phys_bit = |r: Reg| -> Option<u64> {
        match r {
            Reg::Phys(p) if p.class == RegClass::Gp && p.num < 16 => Some(1u64 << p.num),
            _ => None,
        }
    };
    let masks = |kind: &MirInstKind| -> (u64, u64) {
        let (u, d) = super::regalloc::inst_uses_defs_kind(kind);
        let mut um = 0u64;
        let mut dm = 0u64;
        for r in u.as_slice() {
            if let Some(b) = phys_bit(*r) {
                um |= b;
            }
        }
        for r in d.as_slice() {
            if let Some(b) = phys_bit(*r) {
                dm |= b;
            }
        }
        (um, dm)
    };
    // Registers the terminator itself reads: the target register of a
    // register-form dispatch, or the address registers of an already folded
    // memory dispatch.
    let term_read = |bb: &MirBlock| -> u64 {
        let MirTerm::IndirectJump { target, mem, .. } = &bb.term else {
            return 0;
        };
        let mut mask = 0u64;
        match mem {
            Some(m) => {
                if m.sym.is_none() {
                    if let Some(b) = phys_bit(m.base) {
                        mask |= b;
                    }
                }
                if let Some((r, _)) = m.index {
                    if let Some(b) = phys_bit(r) {
                        mask |= b;
                    }
                }
            },
            None => {
                if let Some(b) = phys_bit(*target) {
                    mask |= b;
                }
            },
        }
        mask
    };
    // Instruction-accurate backward transfer.  Summarising a block by a pair of
    // (use, def) masks would make every scratch register look live at every
    // dispatch edge — a register used *after* its own definition inside the
    // block is not live-in — and that would reject every candidate.
    let inst_masks: Vec<Vec<(u64, u64)>> = mir
        .blocks
        .iter()
        .map(|bb| bb.insts.iter().map(|i| masks(&i.kind)).collect())
        .collect();
    let mut live_in = vec![0u64; nblocks];
    loop {
        let mut changed = false;
        for bid in 0..nblocks {
            let mut live = term_read(&mir.blocks[bid]);
            for s in mir.succs(bid as u32) {
                if let Some(&lin) = live_in.get(s as usize) {
                    live |= lin;
                }
            }
            for (um, dm) in inst_masks[bid].iter().rev() {
                live = (live & !dm) | um;
            }
            if live != live_in[bid] {
                live_in[bid] = live;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for bid in 0..nblocks {
        if restore_blocks.contains(&(bid as u32)) {
            continue;
        }
        let Some((idx, (dst, mem))) = indirect_jump_load_candidate(mir, bid as u32) else {
            continue;
        };
        if mir.blocks[bid].insts[..idx]
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Call { .. } | MirInstKind::StoreOutgoing { .. }))
        {
            continue;
        }
        let Some(bit) = phys_bit(dst) else { continue };
        // Is `dst` read after the load?  The load is the block's final
        // instruction, so the candidates are the successors' live-in plus the
        // terminator — minus the dispatch target itself, which is exactly the
        // consumer this fold removes.
        let mut live = term_read(&mir.blocks[bid]) & !bit;
        for s in mir.succs(bid as u32) {
            if let Some(&lin) = live_in.get(s as usize) {
                live |= lin;
            }
        }
        for (um, dm) in inst_masks[bid][idx + 1..].iter().rev() {
            live = (live & !dm) | um;
        }
        if live & bit != 0 {
            if std::env::var_os("DCC_MIR_IJMP_DEBUG").is_some() {
                let succs: Vec<u32> = mir.succs(bid as u32);
                let bad: Vec<u32> = succs
                    .iter()
                    .copied()
                    .filter(|&s| live_in.get(s as usize).copied().unwrap_or(0) & bit != 0)
                    .collect();
                eprintln!(
                    "IJMPFOLD fn={} bb={} idx={} dst={:?} rejected: live=0x{:x} bad_succs={:?}",
                    mir.name, bid, idx, dst, live, bad
                );
            }
            continue;
        }
        let MirTerm::IndirectJump { targets, .. } =
            std::mem::replace(&mut mir.blocks[bid].term, MirTerm::Unreachable)
        else {
            unreachable!()
        };
        mir.blocks[bid].insts.remove(idx);
        mir.blocks[bid].term = MirTerm::IndirectJump {
            target: dst,
            mem: Some(mem),
            targets,
        };
    }
}

fn indirect_jump_load_candidate(
    mir: &MirFunction,
    bid: u32,
) -> Option<(usize, (Reg, MemOperand))> {
    let bb = &mir.blocks[bid as usize];
    if !matches!(bb.term, MirTerm::IndirectJump { .. }) || bb.insts.is_empty() {
        return None;
    }
    let idx = bb.insts.len() - 1;
    // Both the register-addressed form and the absolute-symbol form produced by
    // `fold_single_use_global_addrs` are candidates: a computed goto's table is
    // usually the latter.
    let (dst, mem) = match &bb.insts[idx].kind {
        MirInstKind::Load {
            dst,
            base,
            index,
            disp,
            width,
            signed,
            volatile: false,
        } if *width == 8 && !*signed => {
            let Reg::Phys(b) = *base else { return None };
            if b.class != RegClass::Gp {
                return None;
            }
            (*dst, MemOperand::new(*base, *index, *disp, 8, false))
        },
        MirInstKind::LoadSym {
            dst,
            sym,
            index,
            disp,
            width,
            signed,
            volatile: false,
        } if *width == 8 && !*signed => {
            let mut m = MemOperand::new(Reg::Phys(PhysReg::gp(0)), *index, *disp, 8, false);
            m.sym = Some(crate::symbol::Sym::intern(sym));
            (*dst, m)
        },
        _ => return None,
    };
    let Reg::Phys(p) = dst else { return None };
    // `%rsp` as a jump target would be a category error, and as a SIB index it
    // is not encodable (the same rule `check_mem` applies to every memory form).
    if p.class != RegClass::Gp || p.num == 4 {
        return None;
    }
    if let Some((r, scale)) = mem.index {
        let Reg::Phys(ip) = r else { return None };
        if ip.class != RegClass::Gp || ip.num == 4 || !matches!(scale, 1 | 2 | 4 | 8) {
            return None;
        }
    }
    Some((idx, (dst, mem)))
}

/// Number of GP physical registers tracked by [`CopyMap`].
const COPY_NGP: usize = 16;
/// Marker bit in a [`CopyMap`] entry: the copied value is 32-bit, i.e. the
/// destination holds the zero-extension of the source.
const COPY_NARROW: u16 = 0x100;

/// Must-copy fact per GP physical register: `e[k]` is `0` when nothing is
/// known, otherwise `(target + 1) | COPY_NARROW`.  Entries are normalized:
/// targets are roots (never keys themselves), so a lookup is one step.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct CopyMap {
    e: [u16; COPY_NGP],
}

impl CopyMap {
    fn get(&self, id: usize) -> Option<(usize, u8)> {
        let v = *self.e.get(id)?;
        if v == 0 {
            return None;
        }
        let t = (v & 0xff) as usize - 1;
        let w = if v & COPY_NARROW != 0 { 4 } else { 8 };
        Some((t, w))
    }

    /// Follow a copy chain, keeping the narrowest width seen: a 32-bit copy
    /// only guarantees the low 32 bits even if its source was copied widely.
    fn resolve(&self, id: usize) -> (usize, u8) {
        let (mut cur, mut w) = (id, 8u8);
        for _ in 0..COPY_NGP {
            match self.get(cur) {
                Some((t, cw)) => {
                    w = w.min(cw);
                    cur = t;
                },
                None => break,
            }
        }
        (cur, w)
    }

    /// Drop every fact that mentions `id`, as a key or as a target: once the
    /// register is redefined neither side of a copy is valid any more.
    fn kill(&mut self, id: usize) {
        for e in &mut self.e {
            if *e != 0 && (*e & 0xff) as usize - 1 == id {
                *e = 0;
            }
        }
        self.e[id] = 0;
    }

    fn set(&mut self, key: usize, target: usize, width: u8) {
        if key == target {
            return;
        }
        let mut v = target as u16 + 1;
        if width <= 4 {
            v |= COPY_NARROW;
        }
        self.e[key] = v;
    }

    fn intersect(&self, other: &Self) -> Self {
        let mut out = Self::default();
        for i in 0..COPY_NGP {
            let (a, b) = (self.e[i], other.e[i]);
            if a == 0 || b == 0 || (a & 0xff) != (b & 0xff) {
                continue;
            }
            // Same target on both paths; the narrower path still guarantees
            // its low bits, so keep the narrow marker if either side has it.
            out.e[i] = (a & 0xff) | ((a | b) & COPY_NARROW);
        }
        out
    }
}

/// The copy shape of an instruction, if it is one: `dst = src` at a width that
/// can be tracked.  8/16-bit moves are excluded because they preserve the
/// upper bits of the destination.
fn copy_shape(kind: &MirInstKind) -> Option<(PhysReg, PhysReg, u8)> {
    let (d, s, w) = match kind {
        MirInstKind::Mov {
            dst: Reg::Phys(d),
            src: Value::Reg(Reg::Phys(s)),
            width,
        } => (*d, *s, *width),
        MirInstKind::Lea {
            dst: Reg::Phys(d),
            base: Reg::Phys(s),
            index: None,
            disp: 0,
            width,
        } => (*d, *s, *width),
        _ => return None,
    };
    if d.class != RegClass::Gp || s.class != RegClass::Gp || !matches!(w, 4 | 8) {
        return None;
    }
    // %rsp changes implicitly at calls and %r13 is the frame base; neither is
    // ever a copy target.
    if d.num == 4 || d.num == 13 || s.num == 4 {
        return None;
    }
    Some((d, s, w))
}

/// Destination of a copy whose write is narrower than the register, i.e. a
/// 32-bit `mov`/`lea` that zero-extends.  Such an instruction is not a no-op
/// even when source and destination coincide, so a rewrite must never turn it
/// into a self-copy: the emitter would drop it and lose the zero-extension.
fn narrow_copy_dst(kind: &MirInstKind) -> Option<PhysReg> {
    let d = match kind {
        MirInstKind::Mov {
            dst: Reg::Phys(d),
            width: 4,
            ..
        }
        | MirInstKind::Lea {
            dst: Reg::Phys(d),
            width: 4,
            ..
        } => *d,
        _ => return None,
    };
    (d.class == RegClass::Gp).then_some(d)
}

/// Rewrite the read slots of `kind` through `state`.  Two sweeps are needed
/// because each tracked copy carries its own width: wide copies may feed any
/// read, narrow (32-bit) copies only reads of at most 32 bits.
fn rewrite_uses(kind: &mut MirInstKind, state: &CopyMap) {
    let forbid = narrow_copy_dst(kind);
    for maxw in [8u8, 4u8] {
        map_use_regs_in_kind(kind, maxw, &mut |r| {
            let Reg::Phys(p) = *r else { return };
            if p.class != RegClass::Gp {
                return;
            }
            if let Some((t, w)) = state.get(p.num as usize) {
                if w >= maxw && forbid != Some(PhysReg::gp(t as u8)) {
                    *r = Reg::Phys(PhysReg::gp(t as u8));
                }
            }
        });
    }
}

fn rewrite_term_uses(term: &mut MirTerm, state: &CopyMap) {
    for maxw in [8u8, 4u8] {
        map_use_regs_in_term(term, maxw, &mut |r| {
            let Reg::Phys(p) = *r else { return };
            if p.class != RegClass::Gp {
                return;
            }
            if let Some((t, w)) = state.get(p.num as usize) {
                if w >= maxw {
                    *r = Reg::Phys(PhysReg::gp(t as u8));
                }
            }
        });
    }
}

/// Kills every copy fact that mentions a register defined by `kind`, then
/// records the fact created by a copy instruction.
fn step_state(kind: &MirInstKind, state: &mut CopyMap) {
    visit_def_regs(kind, &mut |r| {
        if let Reg::Phys(p) = r {
            if p.class == RegClass::Gp {
                state.kill(p.num as usize);
            }
        }
    });
    if let Some((d, s, w)) = copy_shape(kind) {
        let (t, tw) = state.resolve(s.num as usize);
        state.set(d.num as usize, t, w.min(tw));
    }
}

/// Transfer function used by the dataflow phase: facts at block exit.
fn copy_transfer(bb: &MirBlock, state: &mut CopyMap) {
    for inst in &bb.insts {
        step_state(&inst.kind, state);
    }
}

/// Physical-register liveness (one u64 per instruction position holds 32 GP +
/// XMM registers).  Returns live-after per instruction.
fn phys_live_after(mir: &MirFunction) -> Vec<Vec<u64>> {
    let n = mir.blocks.len();
    let mut inst_masks: Vec<Vec<(u64, u64)>> = Vec::with_capacity(n);
    let mut block_use = vec![0u64; n];
    let mut block_def = vec![0u64; n];
    let mut term_use = vec![0u64; n];
    for bid in 0..n {
        let bb = &mir.blocks[bid];
        let mut defined = 0u64;
        let mut used = 0u64;
        let mut masks = Vec::with_capacity(bb.insts.len());
        for inst in &bb.insts {
            let (u, d) = super::regalloc::inst_uses_defs(mir, inst);
            let mut um = 0u64;
            let mut dm = 0u64;
            for r in &u {
                if let Some(bit) = phys_reg_bit(*r) {
                    um |= bit;
                    if defined & bit == 0 {
                        used |= bit;
                    }
                }
            }
            for r in &d {
                if let Some(bit) = phys_reg_bit(*r) {
                    dm |= bit;
                }
            }
            defined |= dm;
            masks.push((um, dm));
        }
        let mut tu = Vec::new();
        super::regalloc::term_uses(&bb.term, &mut tu);
        let mut tm = 0u64;
        for r in tu {
            if let Some(bit) = phys_reg_bit(r) {
                tm |= bit;
                if defined & bit == 0 {
                    used |= bit;
                }
            }
        }
        inst_masks.push(masks);
        block_use[bid] = used;
        block_def[bid] = defined;
        term_use[bid] = tm;
    }
    let mut live_in = vec![0u64; n];
    let mut live_out = vec![0u64; n];
    loop {
        let mut changed = false;
        for bid in (0..n).rev() {
            let mut out = 0u64;
            for s in mir.succs(bid as u32) {
                if let Some(&lin) = live_in.get(s as usize) {
                    out |= lin;
                }
            }
            let lin = block_use[bid] | (out & !block_def[bid]);
            if out != live_out[bid] || lin != live_in[bid] {
                live_out[bid] = out;
                live_in[bid] = lin;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut after = Vec::with_capacity(n);
    for bid in 0..n {
        let len = mir.blocks[bid].insts.len();
        let mut a = vec![0u64; len];
        let mut live = live_out[bid] | term_use[bid];
        for idx in (0..len).rev() {
            a[idx] = live;
            let (um, dm) = inst_masks[bid][idx];
            live = (live & !dm) | um;
        }
        after.push(a);
    }
    after
}

/// Def register of an instruction that defines exactly one physical GP result.
fn sole_gp_phys_def(kind: &MirInstKind) -> Option<PhysReg> {
    let (_, defs) = inst_uses_defs_kind(kind);
    if defs.len() != 1 {
        return None;
    }
    match defs[0] {
        Reg::Phys(p) if p.class == RegClass::Gp => Some(p),
        _ => None,
    }
}

/// Output width of a producer whose destination can be retargeted without
/// changing the instruction's other operands.
fn retargetable_output_width(kind: &MirInstKind) -> Option<u8> {
    match kind {
        MirInstKind::Mov { width, .. } | MirInstKind::Lea { width, .. } => Some(*width),
        MirInstKind::Load { width, signed, .. } | MirInstKind::SpillLoad { width, signed, .. } => {
            // A 32-bit self copy would zero the upper half; only retarget a
            // narrow producer whose own 32-bit write already zero-extends.
            if *width == 8 || !*signed {
                Some(*width)
            } else {
                None
            }
        },
        MirInstKind::Convert { to, .. } if !to.is_float && (to.width == 8 || !to.signed) => {
            Some(to.width)
        },
        MirInstKind::AddrOf { .. }
        | MirInstKind::StringAddr { .. }
        | MirInstKind::FrameAddr { .. } => Some(8),
        _ => None,
    }
}

/// Rewrite a producer's destination from `old` to `new` after folding away
/// `mov new, old`.  Only non-two-address producers that do not read the
/// register they overwrite are accepted.
fn retarget_producer_dst(kind: &mut MirInstKind, old: PhysReg, new: PhysReg) -> bool {
    if old == new
        || old.class != RegClass::Gp
        || new.class != RegClass::Gp
        || old.num == 4
        || old.num == 13
        || new.num == 4
        || new.num == 13
    {
        return false;
    }
    let old_reg = Reg::Phys(old);
    let new_reg = Reg::Phys(new);
    match kind {
        MirInstKind::Mov {
            dst: Reg::Phys(d),
            src,
            ..
        } if *d == old => {
            if matches!(src, Value::Reg(r) if *r == old_reg || *r == new_reg) {
                return false;
            }
            *d = new;
            true
        },
        MirInstKind::Lea {
            dst: Reg::Phys(d), ..
        } if *d == old => {
            *d = new;
            true
        },
        MirInstKind::Load {
            dst: Reg::Phys(d),
            base,
            index,
            ..
        } if *d == old => {
            if *base == old_reg
                || *base == new_reg
                || index.is_some_and(|(r, _)| r == old_reg || r == new_reg)
            {
                return false;
            }
            *d = new;
            true
        },
        MirInstKind::SpillLoad {
            dst: Reg::Phys(d), ..
        } if *d == old => {
            *d = new;
            true
        },
        MirInstKind::Convert {
            dst: Reg::Phys(d),
            src,
            to,
            ..
        } if *d == old && !to.is_float => {
            if matches!(src, Value::Reg(r) if *r == old_reg || *r == new_reg) {
                return false;
            }
            *d = new;
            true
        },
        MirInstKind::AddrOf {
            dst: Reg::Phys(d), ..
        }
        | MirInstKind::StringAddr {
            dst: Reg::Phys(d), ..
        }
        | MirInstKind::FrameAddr {
            dst: Reg::Phys(d), ..
        } if *d == old => {
            *d = new;
            true
        },
        _ => false,
    }
}

/// Fold `producer -> old` followed shortly by `mov new, old` by retargeting
/// the producer directly to `new`, when `old` is dead after the copy and no
/// intervening instruction touches either register.  This catches the common
/// post-RA shape `lea rax, [r12+0x18]; mov rcx, [r13-...]; mov r12, rax`.
fn forward_producer_destinations(mir: &mut MirFunction) {
    if mir.blocks.is_empty() {
        return;
    }
    let after = phys_live_after(mir);
    for bid in 0..mir.blocks.len() {
        let mut i = 0usize;
        while i < mir.blocks[bid].insts.len() {
            let Some(old) = sole_gp_phys_def(&mir.blocks[bid].insts[i].kind) else {
                i += 1;
                continue;
            };
            if old.num == 4 || old.num == 13 {
                i += 1;
                continue;
            }
            let Some(pw) = retargetable_output_width(&mir.blocks[bid].insts[i].kind) else {
                i += 1;
                continue;
            };
            let mut j = i + 1;
            let mut candidate: Option<(usize, PhysReg)> = None;
            while j < mir.blocks[bid].insts.len() && j <= i + 6 {
                let inst = &mir.blocks[bid].insts[j];
                if inst.call_group.is_some()
                    || matches!(
                        inst.kind,
                        MirInstKind::Call { .. } | MirInstKind::CallRaw { .. } | MirInstKind::Fence
                    )
                {
                    break;
                }
                if let Some((d, s, w)) = copy_shape(&inst.kind) {
                    if s == old && d.num != old.num && w == pw && !inst.branch_only {
                        let bit = phys_reg_bit(Reg::Phys(old)).unwrap_or(0);
                        if bit != 0 && after[bid].get(j).is_some_and(|a| a & bit == 0) {
                            candidate = Some((j, d));
                        }
                    }
                    break;
                }
                let (uses, defs) = inst_uses_defs_kind(&inst.kind);
                if uses.contains(&Reg::Phys(old)) || defs.contains(&Reg::Phys(old)) {
                    break;
                }
                j += 1;
            }
            let Some((j, new)) = candidate else {
                i += 1;
                continue;
            };
            let mut ok = true;
            for k in (i + 1)..j {
                let (uses, defs) = inst_uses_defs_kind(&mir.blocks[bid].insts[k].kind);
                if uses.contains(&Reg::Phys(new))
                    || defs.contains(&Reg::Phys(new))
                    || uses.contains(&Reg::Phys(old))
                    || defs.contains(&Reg::Phys(old))
                {
                    ok = false;
                    break;
                }
            }
            if ok && retarget_producer_dst(&mut mir.blocks[bid].insts[i].kind, old, new) {
                mir.blocks[bid].insts[j].kind = MirInstKind::Nop;
                i = j + 1;
                continue;
            }
            i += 1;
        }
        mir.blocks[bid]
            .insts
            .retain(|i| !matches!(i.kind, MirInstKind::Nop));
    }
}

/// Try to fold an adjacent `SpillLoad tmp, slot` into its single consumer
/// (`Alu`, `CmpSet` or `Cmov`) as an x86 memory operand.  Spill reloads are
/// inserted by `rewrite_spills` just before the consuming instruction, so
/// this recovers the reload that pre-RA `fuse_memory_ops` could not see.
fn fuse_spill_load_pair(
    load: &MirInst,
    next: &MirInst,
    dead_after_next: u64,
    spill_offsets: &[i64],
    frame_base: Reg,
) -> Option<MirInstKind> {
    if load.call_group.is_some() || next.call_group.is_some() {
        return None;
    }
    let (tmp, offset, stored_width, stored_signed) = match &load.kind {
        MirInstKind::SpillLoad {
            dst: Reg::Phys(tmp),
            slot,
            width,
            signed,
        } => {
            let offset = *spill_offsets.get(*slot as usize)?;
            (*tmp, offset, *width, *signed)
        },
        _ => return None,
    };
    if tmp.class != RegClass::Gp || tmp.num == 4 || tmp.num == 13 {
        return None;
    }
    let bit = phys_reg_bit(Reg::Phys(tmp))?;
    if dead_after_next & bit != 0 {
        return None;
    }
    let make_mem = |width: u8| -> Option<MemOperand> {
        if stored_width == width {
            Some(MemOperand::new(frame_base, None, offset, stored_width, stored_signed))
        } else if stored_width == 8 {
            // GP spills store the full 64-bit register image; a narrower
            // consumer only needs the low bytes of that image.
            Some(MemOperand::new(frame_base, None, offset, width, false))
        } else {
            None
        }
    };
    let (uses, _) = inst_uses_defs_kind(&next.kind);
    let tmp_reg = Reg::Phys(tmp);
    if uses.iter().filter(|&&r| r == tmp_reg).count() != 1 {
        return None;
    }
    match &next.kind {
        MirInstKind::Alu {
            op,
            dst: Reg::Phys(d),
            src: Value::Reg(Reg::Phys(s)),
            width,
        } if *s == tmp && *d != tmp && matches!(*width, 4 | 8) => {
            let mem = make_mem(*width)?;
            Some(MirInstKind::AluMem {
                op: *op,
                dst: Reg::Phys(*d),
                mem,
            })
        },
        MirInstKind::CmpSet {
            dst,
            lhs,
            rhs,
            width,
            signed,
            is_float: false,
            cc,
        } if matches!(*width, 1 | 2 | 4 | 8) => {
            let mem = make_mem(*width)?;
            let imm_fits = |v: &Value| match v {
                Value::Imm(x) => *width < 8 || (*x >= i32::MIN as i64 && *x <= i32::MAX as i64),
                _ => false,
            };
            if matches!(lhs, Value::Reg(r) if *r == tmp_reg) {
                if matches!(rhs, Value::Reg(_)) {
                    let swapped = super::isel::swap_cc(*cc)?;
                    Some(MirInstKind::CmpSetMem {
                        dst: *dst,
                        lhs: rhs.clone(),
                        mem,
                        width: *width,
                        signed: *signed,
                        cc: swapped,
                    })
                } else if imm_fits(rhs) {
                    Some(MirInstKind::CmpSetMem {
                        dst: *dst,
                        lhs: rhs.clone(),
                        mem,
                        width: *width,
                        signed: *signed,
                        cc: *cc,
                    })
                } else {
                    None
                }
            } else if matches!(rhs, Value::Reg(r) if *r == tmp_reg) {
                if matches!(lhs, Value::Reg(_)) {
                    Some(MirInstKind::CmpSetMem {
                        dst: *dst,
                        lhs: lhs.clone(),
                        mem,
                        width: *width,
                        signed: *signed,
                        cc: *cc,
                    })
                } else if imm_fits(lhs) {
                    let swapped = super::isel::swap_cc(*cc)?;
                    Some(MirInstKind::CmpSetMem {
                        dst: *dst,
                        lhs: lhs.clone(),
                        mem,
                        width: *width,
                        signed: *signed,
                        cc: swapped,
                    })
                } else {
                    None
                }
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
        } if *then_ == Value::Reg(tmp_reg) && matches!(*width, 4 | 8) && *dst != tmp_reg => {
            let mem = make_mem(*width)?;
            Some(MirInstKind::CmovMem {
                dst: *dst,
                cond: cond.clone(),
                cond_width: *cond_width,
                mem,
                else_: else_.clone(),
                width: *width,
            })
        },
        MirInstKind::Mov {
            dst,
            src: Value::Reg(sp),
            width,
        } if *sp == tmp_reg
            && *dst != tmp_reg
            && *width == stored_width
            && matches!(*width, 1 | 2 | 4 | 8) =>
        {
            let mem = make_mem(*width)?;
            Some(MirInstKind::Load {
                dst: *dst,
                base: mem.base,
                index: mem.index,
                disp: mem.disp,
                width: mem.width,
                signed: mem.signed,
                volatile: false,
            })
        },
        _ => None,
    }
}

/// Fuse post-RA spill reloads into their single consumer instruction.
///
/// The fast path handles an adjacent reload/consumer pair.  A reload is also
/// folded when it is separated from its only use by instructions that neither
/// touch the temporary nor store back to the reloaded spill slot, so argument
/// setup moves and address computations between the reload and the ALU/compare
/// instruction do not force a stack read.
fn fuse_spill_loads(mir: &mut MirFunction, spill_offsets: &[i64], frame_base: Reg) {
    if !mir.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::SpillLoad { .. }))
    }) {
        return;
    }
    let after = phys_live_after(mir);
    for bid in 0..mir.blocks.len() {
        let mut old = std::mem::take(&mut mir.blocks[bid].insts);
        let len = old.len();
        for i in 0..len {
            let (tmp, slot) = match &old[i].kind {
                MirInstKind::SpillLoad {
                    dst: Reg::Phys(tmp),
                    slot,
                    ..
                } if tmp.class == RegClass::Gp && tmp.num != 4 && tmp.num != 13 => (*tmp, *slot),
                _ => continue,
            };
            let tmp_reg = Reg::Phys(tmp);
            let tmp_bit = phys_reg_bit(tmp_reg).unwrap_or(0);
            let fb_bit = phys_reg_bit(frame_base).unwrap_or(0);
            let mut j = i + 1;
            while j < len {
                if matches!(old[j].kind, MirInstKind::Nop) {
                    j += 1;
                    continue;
                }
                if old[j].call_group.is_some()
                    || matches!(
                        old[j].kind,
                        MirInstKind::Call { .. }
                            | MirInstKind::CallRaw { .. }
                            | MirInstKind::InlineAsm(_)
                            | MirInstKind::StoreOutgoing { .. }
                    )
                {
                    break;
                }
                if matches!(
                    old[j].kind,
                    MirInstKind::SpillStore { slot: ss, .. } if ss == slot
                ) {
                    break;
                }
                let (uses, defs) = super::regalloc::inst_uses_defs_kind(&old[j].kind);
                let uses_tmp = uses.iter().filter(|&&r| r == tmp_reg).count();
                let defs_tmp = defs.contains(&tmp_reg);
                if uses_tmp > 0 {
                    if uses_tmp != 1 || defs_tmp {
                        break;
                    }
                    let dead_after = after[bid].get(j).copied().unwrap_or(0);
                    if dead_after & tmp_bit != 0 {
                        break;
                    }
                    if let Some(kind) = fuse_spill_load_pair(
                        &old[i],
                        &old[j],
                        dead_after,
                        spill_offsets,
                        frame_base,
                    ) {
                        old[i].kind = MirInstKind::Nop;
                        old[i].remat = None;
                        old[j].kind = kind;
                        old[j].remat = None;
                    }
                    break;
                }
                if defs_tmp
                    || (fb_bit != 0 && defs.iter().any(|&r| phys_reg_bit(r) == Some(fb_bit)))
                {
                    break;
                }
                j += 1;
            }
        }
        old.retain(|inst| !matches!(inst.kind, MirInstKind::Nop));
        mir.blocks[bid].insts = old;
    }
}

/// Forward redundant post-RA spill reloads: a value whose spill slot has not
/// been rewritten and whose physical holder register has not been clobbered
/// can be copied from that holder instead of reloaded from the frame again.
/// The analysis is a forward must-availability dataflow over the machine CFG,
/// symmetric to copy propagation.
fn forward_redundant_spill_loads(mir: &mut MirFunction) {
    use std::collections::HashMap;
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("DCC_MIR_SPILL_FWD").as_deref() != Ok("0")) {
        return;
    }
    if !mir.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::SpillLoad { .. }))
    }) {
        return;
    }
    type State = HashMap<u32, (PhysReg, u8, bool)>;
    let defs_regs = |kind: &MirInstKind| -> Vec<Reg> {
        let (_, d) = super::regalloc::inst_uses_defs_kind(kind);
        d.iter().copied().collect()
    };
    let avail = |st: &State, slot: u32, width: u8, signed: bool| -> Option<PhysReg> {
        st.get(&slot)
            .copied()
            .and_then(|(r, w, s)| (w == width && s == signed).then_some(r))
    };
    let transfer = |kind: &MirInstKind, st: &mut State| {
        match kind {
            MirInstKind::SpillLoad {
                dst: Reg::Phys(d),
                slot,
                width,
                signed,
            } if d.class == RegClass::Gp => {
                if let Some(h) = avail(st, *slot, *width, *signed) {
                    if h == *d {
                        return; // self reload is a no-op
                    }
                    // The replacement is a Mov dst, h: dst is overwritten.
                    st.retain(|_, (r, _, _)| *r != *d);
                    return;
                }
                st.retain(|_, (r, _, _)| *r != *d);
                st.insert(*slot, (*d, *width, *signed));
            },
            MirInstKind::SpillStore { slot, src, width } => {
                st.remove(slot);
                // A store from a physical GP register makes that register a
                // valid forwarding source for later unsigned reloads of the
                // same width (store-then-reload of a spilled definition is
                // common around phi/call edges).
                if matches!(*width, 4 | 8) {
                    if let Value::Reg(Reg::Phys(r)) = src {
                        if r.class == RegClass::Gp {
                            st.insert(*slot, (*r, *width, false));
                        }
                    }
                }
            },
            _ => {
                let defs = defs_regs(kind);
                if !defs.is_empty() {
                    st.retain(|_, (r, _, _)| !defs.contains(&Reg::Phys(*r)));
                }
            },
        }
    };
    let n = mir.blocks.len();
    let mut in_state: Vec<Option<State>> = vec![None; n];
    let entry = mir.entry as usize;
    if entry >= n {
        return;
    }
    in_state[entry] = Some(State::default());
    let mut rounds = 0usize;
    loop {
        let mut changed = false;
        for bid in 0..n {
            let Some(entry_state) = in_state[bid].clone() else {
                continue;
            };
            let mut out = entry_state;
            for inst in &mir.blocks[bid].insts {
                transfer(&inst.kind, &mut out);
            }
            for succ in mir.succs(bid as u32) {
                let si = succ as usize;
                if si >= n {
                    continue;
                }
                let merged = match &in_state[si] {
                    Some(cur) => {
                        let mut m = cur.clone();
                        m.retain(|k, v| out.get(k) == Some(v));
                        m
                    },
                    None => out.clone(),
                };
                if in_state[si] != Some(merged.clone()) {
                    in_state[si] = Some(merged);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
        rounds += 1;
        if rounds >= 64 {
            return;
        }
    }
    for bid in 0..n {
        let Some(mut st) = in_state[bid].clone() else {
            continue;
        };
        for inst in &mut mir.blocks[bid].insts {
            let original = inst.kind.clone();
            match &original {
                MirInstKind::SpillLoad {
                    dst: Reg::Phys(d),
                    slot,
                    width,
                    signed,
                } if d.class == RegClass::Gp => {
                    if let Some(h) = avail(&st, *slot, *width, *signed) {
                        if h == *d {
                            inst.kind = MirInstKind::Nop;
                            inst.remat = None;
                            continue;
                        }
                        st.retain(|_, (r, _, _)| *r != *d);
                        inst.kind = MirInstKind::Mov {
                            dst: Reg::Phys(*d),
                            src: Value::Reg(Reg::Phys(h)),
                            width: if *width >= 4 { *width } else { 8 },
                        };
                        inst.remat = None;
                        continue;
                    }
                    st.retain(|_, (r, _, _)| *r != *d);
                    st.insert(*slot, (*d, *width, *signed));
                },
                _ => transfer(&original, &mut st),
            }
        }
        mir.blocks[bid]
            .insts
            .retain(|i| !matches!(i.kind, MirInstKind::Nop));
    }
}

/// Post-RA copy propagation and dead copy elimination.
///
/// After allocation a `mov d, s` between two physical registers means the
/// allocator could not coalesce `d` into `s`.  As long as `d` still holds the
/// value of `s` -- neither register is redefined and no call clobbers one of
/// them -- every read of `d` can read `s` instead, which makes the copy dead.
///
/// The analysis is a forward must-copy dataflow over the machine CFG: a fact
/// is available at a block entry only if every predecessor agrees on it.
/// 32-bit copies are tracked separately from 64-bit ones because a 32-bit
/// write zero-extends: such a copy may feed reads of at most 32 bits, never a
/// 64-bit address or argument read.  Only GP registers participate; XMM moves
/// are left alone because their width semantics depend on the encoded scalar
/// form.
fn copy_propagate_post_ra(mir: &mut MirFunction) {
    let nblocks = mir.blocks.len();
    if nblocks == 0 {
        return;
    }
    if !mir
        .blocks
        .iter()
        .any(|b| b.insts.iter().any(|i| copy_shape(&i.kind).is_some()))
    {
        return;
    }
    // Must-analysis to fixpoint.  `None` is the top element (no information
    // yet); maps only ever lose entries, so the iteration terminates quickly.
    let mut in_state: Vec<Option<CopyMap>> = vec![None; nblocks];
    if (mir.entry as usize) < nblocks {
        in_state[mir.entry as usize] = Some(CopyMap::default());
    }
    // Maps only lose entries, so the iteration terminates; the round bound is
    // a compile-time guard.  Bailing out without applying anything keeps the
    // pass sound if it were ever hit: an unconverged map is still optimistic.
    let mut rounds = 0;
    loop {
        let mut changed = false;
        for bid in 0..nblocks {
            let Some(entry) = in_state[bid] else { continue };
            let mut out = entry;
            copy_transfer(&mir.blocks[bid], &mut out);
            for s in mir.succs(bid as u32) {
                let si = s as usize;
                let merged = match in_state.get(si) {
                    Some(Some(cur)) => cur.intersect(&out),
                    _ => out,
                };
                if in_state.get(si) != Some(&Some(merged)) {
                    if let Some(slot) = in_state.get_mut(si) {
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
            return;
        }
    }
    // Apply the rewrites.
    for bid in 0..nblocks {
        let mut state = in_state[bid].unwrap_or_default();
        for inst in &mut mir.blocks[bid].insts {
            rewrite_uses(&mut inst.kind, &state);
            step_state(&inst.kind, &mut state);
        }
        rewrite_term_uses(&mut mir.blocks[bid].term, &state);
    }
    // Dead copy elimination: a copy whose destination is not live afterwards
    // has no observable effect.
    let after = phys_live_after(mir);
    for (bid, bb) in mir.blocks.iter_mut().enumerate() {
        for (idx, inst) in bb.insts.iter_mut().enumerate() {
            let dead = match copy_shape(&inst.kind) {
                Some((d, s, width)) => {
                    let bit = phys_reg_bit(Reg::Phys(d)).unwrap_or(0);
                    let dead_after = bit != 0 && after[bid].get(idx).is_none_or(|a| a & bit == 0);
                    // A width-4 self move zero-extends and is observable.
                    dead_after || (d == s && width != 4)
                },
                None => false,
            };
            if dead {
                inst.kind = MirInstKind::Nop;
            }
        }
        bb.insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
    }
}

/// 单个物理 GP 寄存器的已知扩展事实。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KnownExt {
    /// 高于给定宽度的位全为 0。
    Zext(u8),
    /// 值是给定宽度的符号扩展。
    Sext(u8),
    /// 精确常量。
    Const(u64),
}

/// 发射器的隐式 scratch 寄存器：多立即数比较、cmov 的立即数臂等会写它，
/// 但这些写不在 MIR 的 def 列表里，所以优化事实一律不引用它。
const HIDDEN_SCRATCH: u8 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExtFact {
    /// 事实依赖的寄存器（`None` 表示只由本定义决定）。
    src: Option<u8>,
    ext: KnownExt,
}

/// 从 `n` 位按 `signed` 扩展回原宽度是否恒等。
fn ext_is_identity(ext: KnownExt, n: u8, signed: bool) -> bool {
    let n = n.min(64);
    match ext {
        KnownExt::Zext(k) => {
            if signed {
                // 符号位（第 n 位）必须已知为 0。
                k < n
            } else {
                k <= n
            }
        },
        KnownExt::Sext(k) => signed && k <= n,
        KnownExt::Const(x) => {
            if !signed {
                n >= 64 || x < (1u64 << n)
            } else if n >= 64 {
                true
            } else {
                let masked = x & ((1u64 << n) - 1);
                let sign = 1u64 << (n - 1);
                let sext = if masked & sign != 0 {
                    masked | !((1u64 << n) - 1)
                } else {
                    masked
                };
                sext == x
            }
        },
    }
}

/// `value & mask` 是否恒等（即 value 在 mask 之外没有置位）。
fn and_mask_is_identity(ext: KnownExt, mask: u64) -> bool {
    if mask == u64::MAX {
        return true;
    }
    let keep = 64 - mask.leading_zeros();
    match ext {
        KnownExt::Zext(k) => u32::from(k) <= keep,
        KnownExt::Sext(_) => false,
        KnownExt::Const(x) => x & !mask == 0,
    }
}

/// 块内冗余扩展/冗余掩码消除（post-RA）。
///
/// 每个块做一次前向抽象解释，事实是「寄存器 = 某个已知扩展 / 常量」：
///   * 已持有 `sext32(x)` 的寄存器再执行一次 `sext32(x)` 是冗余的；
///   * 已知高 16 位为 0 的值再 `movzwl %ax,%eax` 是冗余的；
///   * 已知值在掩码位之外没有置位时 `and $mask` 是冗余的。
/// 定义点用 `inst_uses_defs_raw` 统一失效相关事实，因此任何未列举的指令都只会
/// 保守地清掉事实，不会留下过期事实。
fn redundant_ext_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_MIR_REDUNDANT_EXT").as_deref() != Ok("0"))
}

fn eliminate_redundant_extensions(mir: &mut MirFunction) {
    /// 一次「把值原样复制/截断到 `width` 宽」之后能继承的事实。
    fn inherited(src_fact: Option<ExtFact>, width: u8) -> Option<ExtFact> {
        match width {
            8 => src_fact,
            4 => match src_fact {
                // 值本身已确定落在 32 位内：32 位写不改变它。
                Some(f)
                    if matches!(f.ext, KnownExt::Zext(k) if k <= 32)
                        || matches!(f.ext, KnownExt::Const(x) if x <= u32::MAX as u64) =>
                {
                    Some(f)
                },
                // 32 位写清高位，但结果与原 64 位值的低位关系未知。
                _ => Some(ExtFact {
                    src: None,
                    ext: KnownExt::Zext(32),
                }),
            },
            _ => None,
        }
    }

    /// 一条指令对事实集的作用。返回 `true` 表示该指令本身是冗余的
    /// （冗余指令没有定义点，事实原地不动）。
    fn step(inst: &MirInst, facts: &mut [Option<ExtFact>; 16]) -> bool {
        let kind = &inst.kind;
        let redundant = match kind {
            MirInstKind::Convert {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                from,
                to,
            } if !from.is_float
                && !to.is_float
                && d.class == RegClass::Gp
                && s.class == RegClass::Gp =>
            {
                if to.width > from.width {
                    // Widening.  `emit_int_extend` picks the extension from the
                    // source type, so the identity test uses `from`.
                    facts[d.num as usize].is_some_and(|f| {
                        if d.num == s.num {
                            ext_is_identity(f.ext, from.width * 8, from.signed)
                        } else {
                            let want = if from.signed {
                                KnownExt::Sext(from.width * 8)
                            } else {
                                KnownExt::Zext(from.width * 8)
                            };
                            f.src == Some(s.num) && f.ext == want
                        }
                    })
                } else if d.num == s.num {
                    // Truncation / re-normalisation.  `emit_int_extend` emits
                    // movsx/movzx for the narrow widths and movslq/mov32 for
                    // width 4, always determined by `to`.  An in-place convert
                    // is a no-op when the register already has that form.
                    to.width >= 8
                        || facts[d.num as usize]
                            .is_some_and(|f| ext_is_identity(f.ext, to.width * 8, to.signed))
                } else {
                    // Cross-register truncation: only when the destination
                    // already holds the exact normalised result from the same
                    // source register.
                    let want = if to.signed {
                        KnownExt::Sext(to.width * 8)
                    } else {
                        KnownExt::Zext(to.width * 8)
                    };
                    facts[d.num as usize].is_some_and(|f| f.src == Some(s.num) && f.ext == want)
                }
            },
            MirInstKind::Mov {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                width: 4,
            } if d.class == RegClass::Gp && s.class == RegClass::Gp && d.num == s.num => {
                facts[d.num as usize].is_some_and(|f| match f.ext {
                    KnownExt::Zext(k) => k <= 32,
                    KnownExt::Const(x) => x <= u32::MAX as u64,
                    KnownExt::Sext(_) => false,
                })
            },
            MirInstKind::Alu {
                op: AluOp::And,
                dst: Reg::Phys(d),
                src,
                width: 8,
            } if d.class == RegClass::Gp => {
                let mask = match src {
                    Value::Reg(Reg::Phys(s)) if s.class == RegClass::Gp => facts[s.num as usize]
                        .and_then(|f| match f.ext {
                            KnownExt::Const(m) => Some(m),
                            _ => None,
                        }),
                    Value::Imm(x) => Some(*x as u64),
                    _ => None,
                };
                match (mask, facts[d.num as usize]) {
                    (Some(mask), Some(df)) => and_mask_is_identity(df.ext, mask),
                    _ => false,
                }
            },
            _ => false,
        };
        if redundant {
            return true;
        }
        let prev_facts = *facts;
        // 定义点统一失效（含 call 的隐式 clobber 与 div 的 rax:rdx）。
        let (_uses, defs) = inst_uses_defs_raw(inst);
        let mut defines_scratch = false;
        for r in defs {
            if let Reg::Phys(p) = r {
                if p.class != RegClass::Gp {
                    continue;
                }
                defines_scratch |= p.num == HIDDEN_SCRATCH;
                facts[p.num as usize] = None;
                for f in facts.iter_mut() {
                    if f.is_some_and(|f| f.src == Some(p.num)) {
                        *f = None;
                    }
                }
            }
        }
        // `%r10` 是发射器的隐式 scratch（多立即数比较 / cmov 立即数臂等），
        // 这些写不在 MIR 的 def 列表里。因此不为它记任何事实，也就永远不会
        // 以它的旧值做冗余判定。
        if defines_scratch {
            return false;
        }
        // 记录本指令能确定的新事实。
        match kind {
            MirInstKind::Convert {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                from,
                to,
            } if !from.is_float
                && !to.is_float
                && d.class == RegClass::Gp
                && s.class == RegClass::Gp =>
            {
                let width = to.width;
                let fact = if width > from.width {
                    Some(ExtFact {
                        src: Some(s.num),
                        ext: if from.signed {
                            KnownExt::Sext(from.width * 8)
                        } else {
                            KnownExt::Zext(from.width * 8)
                        },
                    })
                } else if width >= 8 {
                    inherited(facts[s.num as usize], 8)
                } else {
                    // Truncating/equal-width convert normalises the register
                    // to `to.width` bits with `to.signed` (movsx/movzx/movslq
                    // for signed, mov32/movzx for unsigned).
                    Some(ExtFact {
                        src: None,
                        ext: if to.signed {
                            KnownExt::Sext(width * 8)
                        } else {
                            KnownExt::Zext(width * 8)
                        },
                    })
                };
                if let Some(fact) = fact {
                    facts[d.num as usize] = Some(fact);
                }
            },
            MirInstKind::Mov {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                width,
            } if d.class == RegClass::Gp && s.class == RegClass::Gp => {
                if *width < 4 {
                    let bits = (*width as u32) * 8;
                    if d.num == s.num {
                        // Narrow self-move emits no instruction (upper bits are
                        // preserved), so keep the previous fact intact.
                        if let Some(f) = prev_facts[d.num as usize] {
                            facts[d.num as usize] = Some(f);
                        }
                    } else if prev_facts[d.num as usize].is_some_and(|f| match f.ext {
                        KnownExt::Zext(k) => (k as u32) <= bits,
                        KnownExt::Const(x) => x >> bits == 0,
                        KnownExt::Sext(_) => false,
                    }) {
                        facts[d.num as usize] = Some(ExtFact {
                            src: None,
                            ext: KnownExt::Zext(bits as u8),
                        });
                    }
                } else if let Some(fact) = inherited(facts[s.num as usize], *width) {
                    facts[d.num as usize] = Some(fact);
                }
            },
            MirInstKind::Mov {
                dst: Reg::Phys(d),
                src: Value::Imm(x),
                width,
            } if d.class == RegClass::Gp => {
                let fact = match width {
                    8 => Some(ExtFact {
                        src: None,
                        ext: KnownExt::Const(*x as u64),
                    }),
                    4 => Some(ExtFact {
                        src: None,
                        ext: KnownExt::Const(*x as u32 as u64),
                    }),
                    _ => None,
                };
                if let Some(fact) = fact {
                    facts[d.num as usize] = Some(fact);
                }
            },
            MirInstKind::Load {
                dst: Reg::Phys(d),
                width,
                signed,
                ..
            }
            | MirInstKind::SpillLoad {
                dst: Reg::Phys(d),
                width,
                signed,
                ..
            } if d.class == RegClass::Gp => {
                let ext = match (*width, *signed) {
                    (4, true) => KnownExt::Sext(32),
                    (4, false) => KnownExt::Zext(32),
                    (w, true) if w < 4 => KnownExt::Sext(w * 8),
                    (w, false) if w < 4 => KnownExt::Zext(w * 8),
                    _ => return false,
                };
                facts[d.num as usize] = Some(ExtFact { src: None, ext });
            },
            MirInstKind::Alu {
                op: AluOp::And,
                dst: Reg::Phys(d),
                src,
                width,
            } if d.class == RegClass::Gp => {
                let mask = match src {
                    Value::Reg(Reg::Phys(s)) if s.class == RegClass::Gp => facts[s.num as usize]
                        .and_then(|f| match f.ext {
                            KnownExt::Const(m) => Some(m),
                            _ => None,
                        }),
                    Value::Imm(x) => Some(*x as u64),
                    _ => None,
                };
                let ext = match (mask, *width) {
                    (Some(m), _) => KnownExt::Zext((64 - m.leading_zeros()) as u8),
                    (None, 4) => KnownExt::Zext(32),
                    _ => return false,
                };
                facts[d.num as usize] = Some(ExtFact { src: None, ext });
            },
            MirInstKind::Alu {
                dst: Reg::Phys(d),
                width,
                ..
            }
            | MirInstKind::Imul {
                dst: Reg::Phys(d),
                width,
                ..
            }
            | MirInstKind::Shift {
                dst: Reg::Phys(d),
                width,
                ..
            }
            | MirInstKind::Unary {
                dst: Reg::Phys(d),
                width,
                ..
            }
            | MirInstKind::Bswap {
                dst: Reg::Phys(d),
                width,
            } if d.class == RegClass::Gp && *width <= 4 => {
                if *width == 4 {
                    facts[d.num as usize] = Some(ExtFact {
                        src: None,
                        ext: KnownExt::Zext(32),
                    });
                } else {
                    let bits = (*width as u32) * 8;
                    let preserved = prev_facts[d.num as usize].is_some_and(|f| match f.ext {
                        KnownExt::Zext(k) => k <= bits as u8,
                        KnownExt::Const(x) => x >> bits == 0,
                        KnownExt::Sext(_) => false,
                    });
                    if preserved {
                        facts[d.num as usize] = Some(ExtFact {
                            src: None,
                            ext: KnownExt::Zext(bits as u8),
                        });
                    }
                }
            },
            MirInstKind::CmpSet {
                dst: Reg::Phys(d), ..
            } if d.class == RegClass::Gp => {
                facts[d.num as usize] = Some(ExtFact {
                    src: None,
                    ext: KnownExt::Zext(1),
                });
            },
            _ => {},
        }
        false
    }

    /// 事实集的 must-合并：只有两个前驱推出完全相同的事实才在汇合点成立。
    fn intersect(a: &[Option<ExtFact>; 16], b: &[Option<ExtFact>; 16]) -> [Option<ExtFact>; 16] {
        let mut out = [None; 16];
        for i in 0..16 {
            if a[i] == b[i] {
                out[i] = a[i];
            }
        }
        out
    }

    type Facts = [Option<ExtFact>; 16];
    let nblocks = mir.blocks.len();
    if nblocks == 0 {
        return;
    }
    // 前向 must 数据流：块入口事实 = 各前驱出口事实的交集。
    let mut in_state: Vec<Option<Facts>> = vec![None; nblocks];
    if (mir.entry as usize) < nblocks {
        in_state[mir.entry as usize] = Some([None; 16]);
    }
    let mut rounds = 0;
    loop {
        let mut changed = false;
        for bid in 0..nblocks {
            let Some(entry) = in_state[bid] else {
                continue;
            };
            let mut out = entry;
            for inst in &mir.blocks[bid].insts {
                step(inst, &mut out);
            }
            for s in mir.succs(bid as u32) {
                let si = s as usize;
                let merged = match in_state.get(si) {
                    Some(Some(cur)) => intersect(cur, &out),
                    _ => out,
                };
                if in_state.get(si) != Some(&Some(merged)) {
                    if let Some(slot) = in_state.get_mut(si) {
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
            return; // 未收敛则不应用任何改写（保守）。
        }
    }
    // 应用：用已收敛的块入口事实重放每个块，删除冗余指令。
    // 掩码改写可能让前一条 `mov $mask,%r` 变成死定义；候选按 (块, 指令下标) 记下，
    // 等最终活性算完再删（此时不能再删别的立即数 mov：变参调用的 `%al` 计数等
    // 隐式使用不在 MIR 的 use 列表里）。
    let mut dead_mov_candidates: Vec<(usize, usize)> = Vec::new();
    for bid in 0..nblocks {
        let mut facts = in_state[bid].unwrap_or([None; 16]);
        // 上一条指令若是「立即数 mov 到 GP 寄存器」，记下 (下标, 号, 值)。
        // `%r10` 不进事实集（隐式 scratch），而 `movabs mask,%r10; and %r10,d`
        // 正是相邻两条，所以掩码改写对这一对用局部前视判定。
        let mut prev_imm: Option<(usize, u8, u64)> = None;
        for (idx, inst) in mir.blocks[bid].insts.iter_mut().enumerate() {
            if let MirInstKind::Bswap {
                dst: Reg::Phys(d),
                width: 2,
            } = &inst.kind
            {
                let bits = 16u32;
                let upper_zero = facts[d.num as usize].is_some_and(|f| match f.ext {
                    KnownExt::Zext(k) => (k as u32) <= bits,
                    KnownExt::Const(x) => x >> bits == 0,
                    KnownExt::Sext(_) => false,
                });
                inst.flags.narrow_upper_zero = upper_zero;
            }
            // A widening Convert whose source is already in the required
            // extended form only needs an ordinary move (or nothing when
            // coalesced).  This removes redundant `movzbl %al,%eax` /
            // `movzwl %ax,%eax` after narrow operations and loads.
            let widen_mov = match &inst.kind {
                MirInstKind::Convert {
                    dst: Reg::Phys(d),
                    src: Value::Reg(Reg::Phys(s)),
                    from,
                    to,
                } if !from.is_float
                    && !to.is_float
                    && d.class == RegClass::Gp
                    && s.class == RegClass::Gp
                    && to.width > from.width
                    && d.num != s.num =>
                {
                    let bits = from.width as u32 * 8;
                    let src_ok =
                        facts[s.num as usize].is_some_and(|f| match (from.signed, f.ext) {
                            (false, KnownExt::Zext(k)) => (k as u32) <= bits,
                            (false, KnownExt::Const(x)) => bits >= 64 || (x >> bits) == 0,
                            (true, KnownExt::Sext(k)) => (k as u32) <= bits,
                            (true, KnownExt::Zext(k)) => (k as u32) < bits,
                            (true, KnownExt::Const(x)) => {
                                if bits >= 64 {
                                    true
                                } else {
                                    let mask = (1u64 << bits) - 1;
                                    let raw = x & mask;
                                    let sign = 1u64 << (bits - 1);
                                    let sext = if raw & sign != 0 { raw | !mask } else { raw };
                                    sext == x
                                }
                            },
                            _ => false,
                        });
                    src_ok.then_some(MirInstKind::Mov {
                        dst: Reg::Phys(*d),
                        src: Value::Reg(Reg::Phys(*s)),
                        width: if to.width <= 4 { 4 } else { 8 },
                    })
                },
                _ => None,
            };
            if let Some(kind) = widen_mov {
                inst.kind = kind;
                inst.remat = None;
            }
            if step(inst, &mut facts) {
                inst.kind = MirInstKind::Nop;
                continue;
            }
            // 64 位 `and $mask` 且 mask 落在 32 位内：32 位形式结果完全相同
            // （32 位写会清零高位，而 64 位 and 的结果本来就在 32 位内），
            // 且掩码不再需要 movabs 物化。仅当掩码是常量时改写。
            let mut mask_mov: Option<usize> = None;
            let mask = match &inst.kind {
                MirInstKind::Alu {
                    op: AluOp::And,
                    src,
                    width: 8,
                    ..
                } => match src {
                    Value::Imm(x) if (*x as u64) <= u32::MAX as u64 => Some(*x as u64),
                    Value::Reg(Reg::Phys(r)) if r.class == RegClass::Gp => {
                        let known = facts[r.num as usize].and_then(|f| match f.ext {
                            KnownExt::Const(m) => Some(m),
                            _ => None,
                        });
                        match known {
                            Some(m) if m <= u32::MAX as u64 => Some(m),
                            Some(_) => None,
                            None => match prev_imm {
                                Some((midx, n, m)) if n == r.num && m <= u32::MAX as u64 => {
                                    mask_mov = Some(midx);
                                    Some(m)
                                },
                                _ => None,
                            },
                        }
                    },
                    _ => None,
                },
                _ => None,
            };
            if let Some(mask) = mask {
                if let MirInstKind::Alu { src, width, .. } = &mut inst.kind {
                    *src = Value::Imm(mask as i64);
                    *width = 4;
                }
                if let Some(midx) = mask_mov {
                    dead_mov_candidates.push((bid, midx));
                }
            }
            prev_imm = match &inst.kind {
                MirInstKind::Mov {
                    dst: Reg::Phys(d),
                    src: Value::Imm(x),
                    ..
                } if d.class == RegClass::Gp => Some((idx, d.num, *x as u64)),
                _ => None,
            };
        }
    }
    // 只清理「掩码被改成立即数之后变死」的那几条 mov。
    let after = phys_live_after(mir);
    for (bid, idx) in dead_mov_candidates {
        let bit = match mir.blocks[bid].insts.get(idx).map(|i| &i.kind) {
            Some(MirInstKind::Mov {
                dst: Reg::Phys(d),
                src: Value::Imm(_),
                ..
            }) => phys_reg_bit(Reg::Phys(*d)).unwrap_or(0),
            _ => 0,
        };
        let dead = bit != 0 && after[bid].get(idx).is_none_or(|a| a & bit == 0);
        if dead {
            mir.blocks[bid].insts[idx].kind = MirInstKind::Nop;
        }
    }
    for bb in &mut mir.blocks {
        bb.insts.retain(|i| !matches!(i.kind, MirInstKind::Nop));
    }
}

/// Promote spill slots that are accessed repeatedly within one basic block
/// into a physical register that is otherwise completely unused in that block.
/// This is a block-local live-range split: it removes repeated spill loads from
/// hot blocks (and collapses repeated stores) without increasing global
/// register pressure.  Only full 64-bit GP spill shapes are promoted; entry
/// and exit transfers keep the slot value coherent across block boundaries.
fn promote_block_spill_slots(mir: &mut MirFunction, frame_pointer: bool) {
    let n = mir.blocks.len();
    if n == 0 {
        return;
    }
    let mut block_use = vec![0u64; n];
    let mut block_def = vec![0u64; n];
    let mut term_use = vec![0u64; n];
    let mut block_clobber = vec![0u64; n];
    for bid in 0..n {
        let mut used = 0u64;
        let mut defined = 0u64;
        let mut all = 0u64;
        for inst in &mir.blocks[bid].insts {
            let mut um = 0u64;
            let mut dm = 0u64;
            visit_inst_uses(&inst.kind, |r| {
                if let Some(bit) = phys_reg_bit(r) {
                    um |= bit;
                    if defined & bit == 0 {
                        used |= bit;
                    }
                }
            });
            visit_inst_defs(&inst.kind, |r| {
                if let Some(bit) = phys_reg_bit(r) {
                    dm |= bit;
                }
            });
            defined |= dm;
            all |= um | dm;
        }
        visit_term_uses(&mir.blocks[bid].term, |r| {
            if let Some(bit) = phys_reg_bit(r) {
                term_use[bid] |= bit;
                if defined & bit == 0 {
                    used |= bit;
                }
            }
        });
        block_use[bid] = used;
        block_def[bid] = defined;
        block_clobber[bid] = all;
    }
    let mut live_in = vec![0u64; n];
    let mut live_out = vec![0u64; n];
    loop {
        let mut changed = false;
        for bid in (0..n).rev() {
            let mut out = 0u64;
            for succ in mir.succs(bid as u32) {
                if let Some(&lin) = live_in.get(succ as usize) {
                    out |= lin;
                }
            }
            let lin = block_use[bid] | (out & !block_def[bid]);
            if out != live_out[bid] || lin != live_in[bid] {
                live_out[bid] = out;
                live_in[bid] = lin;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Preferred free registers: caller-saved first (no prologue cost), then
    // callee-saved.  Avoid frame/stack pointers and emitter scratch.
    let mut order: Vec<u8> = vec![0, 1, 2, 6, 7, 8, 9, 11, 3, 12, 14, 15, 5]
        .into_iter()
        .filter(|&num| !matches!(num, 4 | 10 | 13) && !(frame_pointer && num == 5))
        .collect();
    order.sort_by_key(|&num| {
        if num == 3 || num == 5 || num == 12 || num == 14 || num == 15 {
            1u8
        } else {
            0u8
        }
    });

    for bid in 0..n {
        #[derive(Clone, Copy, Default)]
        struct SlotInfo {
            loads: u32,
            stores: u32,
            unsupported: bool,
            first_is_store: bool,
            seen: bool,
        }
        let mut slots: HashMap<u32, SlotInfo> = HashMap::default();
        for inst in &mir.blocks[bid].insts {
            match &inst.kind {
                MirInstKind::SpillLoad {
                    dst: Reg::Phys(p),
                    slot,
                    width: 8,
                    signed: false,
                } if p.class == RegClass::Gp => {
                    let e = slots.entry(*slot).or_default();
                    if !e.seen {
                        e.seen = true;
                        e.first_is_store = false;
                    }
                    e.loads += 1;
                },
                MirInstKind::SpillLoad { slot, .. } => {
                    slots.entry(*slot).or_default().unsupported = true;
                },
                MirInstKind::SpillStore {
                    src: Value::Reg(Reg::Phys(p)),
                    slot,
                    width: 8,
                } if p.class == RegClass::Gp => {
                    let e = slots.entry(*slot).or_default();
                    if !e.seen {
                        e.seen = true;
                        e.first_is_store = true;
                    }
                    e.stores += 1;
                },
                MirInstKind::SpillStore {
                    src: Value::Imm(_),
                    slot,
                    width: 8,
                } => {
                    let e = slots.entry(*slot).or_default();
                    if !e.seen {
                        e.seen = true;
                        e.first_is_store = true;
                    }
                    e.stores += 1;
                },
                MirInstKind::SpillStore { slot, .. } => {
                    slots.entry(*slot).or_default().unsupported = true;
                },
                _ => {},
            }
        }
        // Promote slots read at least once and touched more than once.  A
        // slot whose first access is a store does not need an entry reload
        // (the register is initialized by the first store); slots with a load
        // before the first store load the incoming value once at block entry.
        // Mirror stores stay in memory so other blocks still observe updates.
        let mut candidates: Vec<(u32, SlotInfo)> = slots
            .into_iter()
            .filter(|(_, info)| !info.unsupported && info.loads >= 2 && info.stores == 0)
            .collect();
        if candidates.is_empty() {
            continue;
        }
        candidates.sort_by_key(|(slot, _)| *slot);
        let unavailable = live_in[bid] | live_out[bid] | term_use[bid] | block_clobber[bid];
        let mut free: Vec<u8> = order
            .iter()
            .copied()
            .filter(|&num| unavailable & (1u64 << num) == 0)
            .collect();
        if free.is_empty() {
            continue;
        }
        let mut promoted: HashMap<u32, u8> = HashMap::default();
        let mut entry: Vec<MirInst> = Vec::new();
        let span = mir.blocks[bid]
            .insts
            .first()
            .map(|i| i.span.clone())
            .unwrap_or_else(|| crate::diagnostics::Span::point("mir", 1, 1));
        for (slot, info) in candidates {
            let Some(reg_num) = (!free.is_empty()).then(|| free.remove(0)) else {
                break;
            };
            promoted.insert(slot, reg_num);
            if !info.first_is_store {
                let r = Reg::Phys(PhysReg::gp(reg_num));
                entry.push(MirInst::new(
                    MirInstKind::SpillLoad {
                        dst: r,
                        slot,
                        width: 8,
                        signed: false,
                    },
                    span.clone(),
                ));
            }
        }
        if promoted.is_empty() {
            continue;
        }
        let mut out = Vec::with_capacity(mir.blocks[bid].insts.len() + entry.len());
        out.extend(entry);
        for mut inst in std::mem::take(&mut mir.blocks[bid].insts) {
            match &inst.kind {
                MirInstKind::SpillLoad {
                    dst: Reg::Phys(d),
                    slot,
                    ..
                } if promoted.contains_key(slot) => {
                    let r = Reg::Phys(PhysReg::gp(promoted[slot]));
                    if *d == PhysReg::gp(promoted[slot]) {
                        continue;
                    }
                    inst.kind = MirInstKind::Mov {
                        dst: Reg::Phys(*d),
                        src: Value::Reg(r),
                        width: 8,
                    };
                    inst.remat = None;
                },
                MirInstKind::SpillStore { slot, src, .. } if promoted.contains_key(slot) => {
                    let r = Reg::Phys(PhysReg::gp(promoted[slot]));
                    let src_val = src.clone();
                    // Update the promoted register for block-local reloads,
                    // then keep the original store as the memory-visible copy
                    // for any other block that still reads the spill slot.
                    if src_val != Value::Reg(r) {
                        out.push(MirInst::new(
                            MirInstKind::Mov {
                                dst: r,
                                src: src_val,
                                width: 8,
                            },
                            inst.span.clone(),
                        ));
                    }
                    out.push(inst);
                    continue;
                },
                _ => {},
            }
            out.push(inst);
        }
        mir.blocks[bid].insts = out;
    }
}

/// Remove spill reloads whose destination is dead immediately after the
/// instruction.  Window save/restore pairs around consecutive call groups can
/// leave a restore that is overwritten by the next call's clobber or reload
/// before any use; dropping it coalesces the save/restore window to the first
/// save and last restore without touching live spill traffic.
fn remove_dead_spill_loads(mir: &mut MirFunction) {
    if !mir.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::SpillLoad { .. }))
    }) {
        return;
    }
    let after = phys_live_after(mir);
    for bid in 0..mir.blocks.len() {
        let len = mir.blocks[bid].insts.len();
        for i in 0..len {
            let dead = match mir.blocks[bid].insts[i].kind {
                MirInstKind::SpillLoad {
                    dst: Reg::Phys(p), ..
                } => {
                    let Some(bit) = phys_reg_bit(Reg::Phys(p)) else {
                        continue;
                    };
                    after[bid].get(i).copied().unwrap_or(u64::MAX) & bit == 0
                },
                _ => false,
            };
            if dead {
                mir.blocks[bid].insts[i].kind = MirInstKind::Nop;
                mir.blocks[bid].insts[i].remat = None;
            }
        }
        mir.blocks[bid]
            .insts
            .retain(|inst| !matches!(inst.kind, MirInstKind::Nop));
    }
}

/// Reuse recently loaded spill values inside a basic block.
///
/// `rewrite_spills` inserts a fresh `SpillLoad` before every use of a spilled
/// vreg, so two adjacent instructions reading the same spilled value reload
/// it twice.  Track (slot, shape) -> physical register facts with invalidation
/// on definitions, calls and inline asm, and replace duplicate loads with a
/// register move (or drop them entirely when the destination is the holder).
/// Only GP registers and exact width/signedness shapes are tracked; a 64-bit
/// store from a GP register can also feed later 64-bit loads, and an unsigned
/// 32-bit store feeds only unsigned 32-bit loads.
fn reuse_spill_loads(mir: &mut MirFunction) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Fact {
        reg: PhysReg,
        exact_load_shape: bool,
    }
    type State = HashMap<(u32, u8, bool), Fact>;
    fn key(slot: u32, width: u8, signed: bool) -> (u32, u8, bool) {
        (slot, width, if width == 8 { false } else { signed })
    }
    fn implicit_scratch(p: PhysReg) -> bool {
        p.class == RegClass::Gp && matches!(p.num, 4 | 10 | 11)
    }
    fn kill_reg(state: &mut State, reg: PhysReg) {
        state.retain(|_, f| f.reg != reg);
    }
    fn merge(into: &mut State, other: &State) {
        into.retain(|k, v| other.get(k) == Some(v));
    }
    // Transfer function for one instruction.  `used` is true when a SpillLoad
    // was matched against an already-known fact; its post-state is identical
    // whether the load is rewritten or kept.
    fn transfer(kind: &MirInstKind, state: &mut State) {
        match kind {
            MirInstKind::SpillStore { slot, src, width } => {
                state.retain(|&(s, _, _), _| s != *slot);
                if let Value::Reg(Reg::Phys(p)) = src {
                    if p.class == RegClass::Xmm && matches!(*width, 4 | 8) {
                        state.insert(
                            key(*slot, *width, false),
                            Fact {
                                reg: *p,
                                exact_load_shape: true,
                            },
                        );
                    } else if p.class == RegClass::Gp && !implicit_scratch(*p) {
                        if *width == 8 {
                            state.insert(
                                key(*slot, 8, false),
                                Fact {
                                    reg: *p,
                                    exact_load_shape: true,
                                },
                            );
                        } else if *width == 4 {
                            state.insert(
                                key(*slot, 4, false),
                                Fact {
                                    reg: *p,
                                    exact_load_shape: false,
                                },
                            );
                        }
                    }
                }
                return;
            },
            MirInstKind::SpillLoad {
                dst: Reg::Phys(dp),
                slot,
                width,
                signed,
            } if (dp.class == RegClass::Gp && matches!(*width, 1 | 2 | 4 | 8))
                || (dp.class == RegClass::Xmm && matches!(*width, 4 | 8)) =>
            {
                kill_reg(state, *dp);
                if !implicit_scratch(*dp) {
                    state.insert(
                        key(*slot, *width, if dp.class == RegClass::Xmm { false } else { *signed }),
                        Fact {
                            reg: *dp,
                            exact_load_shape: true,
                        },
                    );
                }
                return;
            },
            MirInstKind::InlineAsm(_) => {
                state.clear();
                return;
            },
            _ => {},
        }
        if matches!(kind, MirInstKind::Call { .. } | MirInstKind::CallRaw { .. }) {
            state.retain(|_, f| !is_caller_saved_phys(f.reg));
        }
        let (_uses, defs) = super::regalloc::inst_uses_defs_kind(kind);
        for r in defs {
            if let Reg::Phys(p) = r {
                kill_reg(state, p);
            }
        }
    }

    // Forward must-availability of spill values over the CFG.  `None` is the
    // optimistic top value; entry starts from empty facts, and a block with
    // predecessors receives the intersection of their exit facts.
    let nblocks = mir.blocks.len();
    let mut block_in: Vec<Option<State>> = vec![None; nblocks];
    if (mir.entry as usize) < nblocks {
        block_in[mir.entry as usize] = Some(State::default());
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
                transfer(&inst.kind, &mut out);
            }
            for succ in mir.succs(bid as u32) {
                let si = succ as usize;
                let merged = match block_in.get(si) {
                    Some(Some(cur)) => {
                        let mut m = cur.clone();
                        merge(&mut m, &out);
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
            // Bail out without rewriting if the analysis did not converge.
            return;
        }
    }

    for bid in 0..nblocks {
        let Some(mut state) = block_in[bid].clone() else {
            continue;
        };
        let old = std::mem::take(&mut mir.blocks[bid].insts);
        let mut out: Vec<MirInst> = Vec::with_capacity(old.len());
        for mut inst in old {
            let orig_kind = inst.kind.clone();
            let mut rewrite: Option<Option<MirInstKind>> = None;
            if let MirInstKind::SpillStore {
                slot,
                src: Value::Reg(Reg::Phys(p)),
                width,
            } = &inst.kind
            {
                if p.class == RegClass::Gp || p.class == RegClass::Xmm {
                    let redundant = match *width {
                        8 | 4 if p.class == RegClass::Xmm => state
                            .get(&key(*slot, *width, false))
                            .is_some_and(|f| f.reg == *p && f.exact_load_shape),
                        8 => state
                            .get(&key(*slot, 8, false))
                            .is_some_and(|f| f.reg == *p && f.exact_load_shape),
                        4 => state
                            .get(&key(*slot, 4, false))
                            .is_some_and(|f| f.reg == *p),
                        _ => false,
                    };
                    if redundant {
                        rewrite = Some(None);
                    }
                }
            }
            if let MirInstKind::SpillLoad {
                dst: Reg::Phys(dp),
                slot,
                width,
                signed,
            } = &inst.kind
            {
                let shape_ok = (dp.class == RegClass::Gp && matches!(*width, 1 | 2 | 4 | 8))
                    || (dp.class == RegClass::Xmm && matches!(*width, 4 | 8));
                if shape_ok {
                    let k =
                        key(*slot, *width, if dp.class == RegClass::Xmm { false } else { *signed });
                    if let Some(f) = state.get(&k).copied() {
                        if f.reg.class != dp.class {
                            // Different class reusing the slot: leave the load.
                        } else if f.exact_load_shape {
                            if *dp == f.reg {
                                rewrite = Some(None);
                            } else {
                                rewrite = Some(Some(MirInstKind::Mov {
                                    dst: Reg::Phys(*dp),
                                    src: Value::Reg(Reg::Phys(f.reg)),
                                    width: if dp.class == RegClass::Xmm { *width } else { 8 },
                                }));
                            }
                        } else if *width == 4
                            && !*signed
                            && dp.class == RegClass::Gp
                            && *dp != f.reg
                        {
                            rewrite = Some(Some(MirInstKind::Mov {
                                dst: Reg::Phys(*dp),
                                src: Value::Reg(Reg::Phys(f.reg)),
                                width: 4,
                            }));
                        }
                    }
                }
            }
            match rewrite {
                Some(None) => inst.kind = MirInstKind::Nop,
                Some(Some(kind)) => inst.kind = kind,
                None => {},
            }
            transfer(&orig_kind, &mut state);
            out.push(inst);
        }
        mir.blocks[bid].insts = out;
    }
}

/// Forward stores to private frame slots into subsequent loads in the same
/// block and drop stores to local slots that are never read or escaped.
/// This mostly cleans up local temporaries created by inlined memcpy/memset
/// (and small scalar copies) after address folding.
fn forward_frame_store_loads(mir: &mut MirFunction, slot_offsets: &[i64], frame_base: Reg) {
    let _ = slot_offsets;
    let r13 = frame_base;
    let stack_sizes: Vec<i64> = mir.stack_slots.iter().map(|s| s.size.max(1)).collect();
    for bb in &mut mir.blocks {
        let old = std::mem::take(&mut bb.insts);
        let mut out: Vec<MirInst> = Vec::with_capacity(old.len());
        let mut pending: HashMap<i64, (u8, Value)> = HashMap::default();
        for mut inst in old {
            if inst.kind.is_volatile_mem() {
                // A volatile access is an observable operation and an ordering
                // barrier: never forward a value across it.
                pending.clear();
            }
            let mut handled_store = false;
            match &inst.kind {
                MirInstKind::Call { .. }
                | MirInstKind::CallRaw { .. }
                | MirInstKind::AtomicRmw { .. }
                | MirInstKind::AtomicCas { .. }
                | MirInstKind::GsMem { .. }
                | MirInstKind::InlineAsm(_) => {
                    pending.clear();
                },
                MirInstKind::SpillStore { .. } => {
                    pending.clear();
                },
                MirInstKind::StoreOutgoing { .. } => {
                    pending.clear();
                },
                MirInstKind::Store {
                    base,
                    index,
                    disp,
                    src,
                    width,
                    volatile,
                } if *base == r13 && index.is_none() && !*volatile => {
                    let lo = *disp;
                    let hi = lo + *width as i64;
                    pending.retain(|&off, (w, _)| {
                        let ohi = off + *w as i64;
                        !(off < hi && lo < ohi)
                    });

                    let storeable = matches!(src, Value::Imm(_))
                        || matches!(src, Value::Reg(Reg::Phys(p)) if p.class == RegClass::Gp);
                    if storeable {
                        pending.insert(lo, (*width, src.clone()));
                    }
                    handled_store = true;
                },
                MirInstKind::Store { .. } => {
                    pending.clear();
                },
                MirInstKind::MemAlu { mem, .. } if mem.base == r13 && mem.index.is_none() => {
                    let lo = mem.disp;
                    let hi = lo + mem.width as i64;
                    pending.retain(|&off, (w, _)| {
                        let ohi = off + *w as i64;
                        !(off < hi && lo < ohi)
                    });
                },
                MirInstKind::MemAlu { .. } => {
                    pending.clear();
                },
                MirInstKind::Load {
                    dst: Reg::Phys(dp),
                    base,
                    index,
                    disp,
                    width,
                    signed,
                    volatile,
                } if dp.class == RegClass::Gp && *base == r13 && index.is_none() && !*volatile => {
                    let dst = Reg::Phys(*dp);
                    if let Some((pw, pv)) = pending.get(disp).cloned() {
                        if pw == *width {
                            let mut replacement: Option<Option<MirInstKind>> = None;
                            match &pv {
                                Value::Reg(Reg::Phys(sp))
                                    if sp.class == RegClass::Gp && pw == 8 =>
                                {
                                    if dst == Reg::Phys(*sp) {
                                        replacement = Some(None);
                                    } else {
                                        replacement = Some(Some(MirInstKind::Mov {
                                            dst,
                                            src: pv.clone(),
                                            width: 8,
                                        }));
                                    }
                                },
                                Value::Reg(Reg::Phys(sp)) if sp.class == RegClass::Gp && pw < 8 => {
                                    replacement = Some(Some(MirInstKind::Convert {
                                        dst,
                                        src: pv.clone(),
                                        from: CvtType {
                                            width: pw,
                                            signed: *signed,
                                            is_float: false,
                                        },
                                        to: CvtType {
                                            width: 8,
                                            signed: *signed,
                                            is_float: false,
                                        },
                                    }));
                                },
                                Value::Imm(imm) if pw == 8 => {
                                    replacement = Some(Some(MirInstKind::Mov {
                                        dst,
                                        src: Value::Imm(*imm),
                                        width: 8,
                                    }));
                                },
                                Value::Imm(imm) if pw < 8 => {
                                    let bits = (pw as u32) * 8;
                                    let mask =
                                        if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                                    let raw = (*imm as u64) & mask;
                                    let ext = if *signed {
                                        let shift = 64 - bits;
                                        ((raw << shift) as i64) >> shift
                                    } else {
                                        raw as i64
                                    };
                                    replacement = Some(Some(MirInstKind::Mov {
                                        dst,
                                        src: Value::Imm(ext),
                                        width: 8,
                                    }));
                                },
                                _ => {},
                            }
                            if let Some(rep) = replacement {
                                match rep {
                                    Some(kind) => inst.kind = kind,
                                    None => inst.kind = MirInstKind::Nop,
                                }
                            }
                        }
                    }
                },
                _ => {},
            }
            if !handled_store && matches!(inst.kind, MirInstKind::Call { .. }) {
                pending.clear();
            }
            let (_u, defs) = super::regalloc::inst_uses_defs_raw(&inst);
            if !defs.is_empty() && !pending.is_empty() {
                pending.retain(|_, (_, v)| match v {
                    Value::Reg(Reg::Phys(p)) => !defs.contains(&Reg::Phys(*p)),
                    _ => true,
                });
            }
            out.push(inst);
        }
        bb.insts = out;
    }

    // Goodbye stores to private local slots that are never read after the
    // forwarding above.
    let nslots = mir.stack_slots.len();
    if nslots == 0 || slot_offsets.is_empty() {
        return;
    }
    let mut ranges: Vec<(i64, i64)> = Vec::with_capacity(nslots);
    for i in 0..nslots {
        let off = slot_offsets.get(i).copied().unwrap_or(0);
        let size = stack_sizes.get(i).copied().unwrap_or(1);
        ranges.push((off, off + size));
    }
    let mut escaped = vec![false; nslots];
    let mut read = vec![false; nslots];
    let range_of = |disp: i64, width: i64| -> Option<(usize, i64, i64)> {
        let lo = disp;
        let hi = disp + width;
        ranges
            .iter()
            .position(|&(a, b)| lo >= a && hi <= b)
            .map(|i| (i, lo, hi))
    };
    let slot_for_mem =
        |base: Reg, index: Option<(Reg, u8)>, disp: i64, width: u8| -> Option<usize> {
            if base == r13 && index.is_none() {
                range_of(disp, width as i64).map(|(i, _, _)| i)
            } else {
                None
            }
        };
    for bb in &mir.blocks {
        for inst in &bb.insts {
            match &inst.kind {
                MirInstKind::FrameAddr { slot, .. } => {
                    if (*slot as usize) < nslots {
                        escaped[*slot as usize] = true;
                    }
                },
                MirInstKind::Load {
                    base,
                    index,
                    disp,
                    width,
                    ..
                } => {
                    if let Some(i) = slot_for_mem(*base, *index, *disp, *width) {
                        read[i] = true;
                    } else if *base == r13 {
                        for (i, &(a, b)) in ranges.iter().enumerate() {
                            let lo = *disp;
                            let hi = lo + *width as i64;
                            if lo < b && a < hi {
                                escaped[i] = true;
                            }
                        }
                    }
                },
                MirInstKind::Store {
                    base,
                    index,
                    disp,
                    width,
                    ..
                } => {
                    if let Some(i) = slot_for_mem(*base, *index, *disp, *width) {
                        let _ = i;
                    } else if *base == r13 {
                        for (i, &(a, b)) in ranges.iter().enumerate() {
                            let lo = *disp;
                            let hi = lo + *width as i64;
                            if lo < b && a < hi {
                                escaped[i] = true;
                            }
                        }
                    }
                },
                MirInstKind::AtomicRmw {
                    addr_slot,
                    rhs_slot,
                    ..
                } => {
                    for &sl in &[*addr_slot, *rhs_slot] {
                        if (sl as usize) < nslots {
                            read[sl as usize] = true;
                        }
                    }
                },
                MirInstKind::InlineAsm(ia) => {
                    for op in ia.outputs.iter().chain(ia.inputs.iter()) {
                        for sl in [Some(op.slot), op.init_slot, op.init_addr_slot]
                            .into_iter()
                            .flatten()
                        {
                            if (sl as usize) < nslots {
                                read[sl as usize] = true;
                            }
                        }
                    }
                },
                MirInstKind::AtomicCas {
                    addr_slot,
                    expected_slot,
                    desired_slot,
                    ..
                } => {
                    for &sl in &[*addr_slot, *expected_slot, *desired_slot] {
                        if (sl as usize) < nslots {
                            read[sl as usize] = true;
                        }
                    }
                },
                MirInstKind::AluMem { mem, .. }
                | MirInstKind::MemAlu { mem, .. }
                | MirInstKind::CmpSetMem { mem, .. }
                | MirInstKind::CmovMem { mem, .. } => {
                    if let Some(i) = slot_for_mem(mem.base, mem.index, mem.disp, mem.width) {
                        read[i] = true;
                    } else if mem.base == r13 {
                        for (i, &(a, b)) in ranges.iter().enumerate() {
                            let lo = mem.disp;
                            let hi = lo + mem.width as i64;
                            if lo < b && a < hi {
                                escaped[i] = true;
                            }
                        }
                    }
                },
                _ => {
                    // Any other explicit r13-based address computation makes
                    // the overlapping local slots potentially escaped (an
                    // indexed Lea still carries the slot base displacement).
                    if let MirInstKind::Lea { base, disp, .. } = &inst.kind {
                        if *base == r13 {
                            for (i, &(a, b)) in ranges.iter().enumerate() {
                                let lo = *disp;
                                if lo < b && a < lo + 8 {
                                    escaped[i] = true;
                                }
                            }
                        }
                    } else {
                        let (u, _d) = super::regalloc::inst_uses_defs_raw(inst);
                        if u.contains(&r13) {
                            for e in escaped.iter_mut() {
                                *e = true;
                            }
                        }
                    }
                },
            }
        }
    }
    for bb in &mut mir.blocks {
        bb.insts.retain(|inst| {
            if let MirInstKind::Store {
                base,
                index,
                disp,
                width,
                volatile: false,
                ..
            } = &inst.kind
            {
                if *base == r13 && index.is_none() {
                    if let Some((i, _, _)) = range_of(*disp, *width as i64) {
                        if !escaped[i] && !read[i] {
                            return false;
                        }
                    }
                }
            }
            true
        });
    }
}

fn frame_address_escapes(mir: &MirFunction) -> bool {
    let r13 = Reg::Phys(PhysReg::gp(13));
    let rsp = Reg::Phys(PhysReg::gp(4));
    let is_base = |b: Reg| b == r13 || b == rsp;
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let mem_ok = match &inst.kind {
                MirInstKind::Load { base, index, .. } | MirInstKind::Store { base, index, .. } => {
                    is_base(*base) && index.is_none()
                },
                MirInstKind::AluMem { mem, .. }
                | MirInstKind::MemAlu { mem, .. }
                | MirInstKind::CmpSetMem { mem, .. }
                | MirInstKind::CmovMem { mem, .. } => {
                    is_base(mem.base) && !mem.index.is_some_and(|(r, _)| r == mem.base)
                },
                _ => false,
            };
            if mem_ok {
                continue;
            }
            match &inst.kind {
                MirInstKind::FrameAddr { .. } => return true,
                MirInstKind::Lea { base, .. } if is_base(*base) => return true,
                _ => {
                    let (u, d) = super::regalloc::inst_uses_defs_raw(inst);
                    if u.contains(&r13) || d.contains(&r13) || u.contains(&rsp) || d.contains(&rsp)
                    {
                        return true;
                    }
                },
            }
        }
        let mut tu = Vec::new();
        super::regalloc::term_uses(&bb.term, &mut tu);
        if tu.contains(&r13) || tu.contains(&rsp) {
            return true;
        }
    }
    false
}

fn tai_call_eligible(mir: &MirFunction, inst: &MirInst, ret_val: &Option<Value>) -> bool {
    if mir.is_variadic
        || mir.is_noreturn
        || (!matches!(mir.ret_ty, crate::ast::Type::Void) && scalar_of(&mir.ret_ty).is_none())
    {
        return false;
    }
    let MirInstKind::Call {
        direct,
        indirect,
        stack_bytes,
        ret,
        ..
    } = &inst.kind
    else {
        return false;
    };
    if *stack_bytes != 0 {
        return false;
    }
    let ret_ok = match ret_val {
        None => true,
        Some(Value::Reg(Reg::Phys(p))) => ret.as_ref().is_some_and(|r| r == p),
        _ => false,
    };
    let target_ok = direct.is_some()
        || indirect.is_some_and(|r| {
            matches!(
                r,
                Reg::Phys(p)
                    if p.class == RegClass::Gp
                        && matches!(p.num, 0 | 1 | 2 | 6 | 7 | 8 | 9 | 10 | 11)
            )
        });
    ret_ok && target_ok
}

/// Mark eligible tail calls before frame layout so functions whose only calls
/// are tail calls do not allocate a frame pointer/prologue.
fn mark_tail_calls(mir: &mut MirFunction) {
    if mir.is_variadic
        || mir.is_noreturn
        || frame_address_escapes(mir)
        || (!matches!(mir.ret_ty, crate::ast::Type::Void) && scalar_of(&mir.ret_ty).is_none())
    {
        return;
    }
    for bid in 0..mir.blocks.len() {
        let term = mir.blocks[bid].term.clone();
        let ret_val: Option<Option<Value>> = match &term {
            MirTerm::Ret { val, .. } => Some(val.clone()),
            MirTerm::Jmp(t) => mir.blocks.get(*t as usize).and_then(|tb| {
                if tb.insts.is_empty() {
                    if let MirTerm::Ret { val, .. } = &tb.term {
                        return Some(val.clone());
                    }
                }
                None
            }),
            _ => None,
        };
        let Some(rv) = ret_val else { continue };
        let eligible = mir.blocks[bid]
            .insts
            .last()
            .is_some_and(|last| tai_call_eligible(mir, last, &rv));
        if eligible {
            if let Some(last) = mir.blocks[bid].insts.last_mut() {
                last.tail_call = true;
            }
        }
    }
}

pub(crate) fn prepare(
    mir: &mut MirFunction,
    alloc: &RegAllocResult,
    frame_pointer: bool,
) -> Option<FrameLayout> {
    let timing = std::env::var_os("DCC_MIR_PASS_TIME").is_some();
    let fn_name = mir.name.clone();
    macro_rules! timed_pass {
        ($label:literal, $body:expr) => {{
            let t = std::time::Instant::now();
            let result = $body;
            if timing {
                eprintln!(
                    "MIRPASS fn={} phase=frame pass={} us={}",
                    fn_name,
                    $label,
                    t.elapsed().as_micros()
                );
            }
            result
        }};
    }
    let rsp_mode = rsp_frame_enabled() && !frame_pointer;
    let frame_base_phys = PhysReg::gp(if rsp_mode { 4 } else { 13 });
    let frame_base = Reg::Phys(frame_base_phys);
    let unique_save_regs: BTreeSet<PhysReg> = alloc.window_saves.iter().map(|w| w.reg).collect();
    let save_slots: BTreeMap<PhysReg, u32> = unique_save_regs
        .into_iter()
        .enumerate()
        .map(|(i, r)| (r, alloc.spill_slot_count + i as u32))
        .collect();
    let mut next_spill_slot = alloc.spill_slot_count + save_slots.len() as u32;
    if timed_pass!(
        "rewrite_spills",
        rewrite_spills(mir, alloc, frame_pointer, &save_slots, &mut next_spill_slot)
    )
    .is_none()
    {
        if std::env::var_os("DCC_MIR_DEBUG").is_some() {
            eprintln!("MIR prepare failed rewrite_spills fn={}", mir.name);
        }
        return None;
    }
    // Spill-slot passes only do work when rewrite_spills actually emitted
    // SpillLoad/SpillStore.  Functions without register pressure (the vast
    // majority) skip four whole-function analyses.
    let has_spill = mir.blocks.iter().any(|b| {
        b.insts.iter().any(|i| {
            matches!(i.kind, MirInstKind::SpillLoad { .. } | MirInstKind::SpillStore { .. })
        })
    });
    if has_spill {
        timed_pass!("promote_block_spill_slots", promote_block_spill_slots(mir, frame_pointer));
        timed_pass!("remove_dead_spill_loads", remove_dead_spill_loads(mir));
        timed_pass!("reuse_spill_loads", reuse_spill_loads(mir));
    }
    timed_pass!("strip_redundant_converts", strip_redundant_converts(mir));
    timed_pass!("remove_redundant_width4_self_moves", remove_redundant_width4_self_moves(mir));
    timed_pass!("strip_post_ra_noops", strip_post_ra_noops(mir));
    // Run copy propagation before the callee-saved register set is collected:
    // the set must describe the final code, not a version with extra copies.
    timed_pass!("copy_propagate_post_ra", copy_propagate_post_ra(mir));
    timed_pass!("forward_producer_destinations", forward_producer_destinations(mir));
    if redundant_ext_enabled() {
        timed_pass!("eliminate_redundant_extensions", eliminate_redundant_extensions(mir));
    }
    let total_spill_slots = next_spill_slot as usize;
    let used_phys = collect_phys_used(mir);
    let mut saved_nums: Vec<u8> = Vec::new();
    for &n in &[3u8, 5, 12, 13, 14, 15] {
        if frame_pointer && n == 5 {
            continue;
        }
        if !rsp_mode && n == 13 {
            continue;
        }
        if used_phys.contains(&PhysReg::gp(n)) {
            saved_nums.push(n);
        }
    }
    let saved_set: HashSet<u8> = saved_nums.iter().copied().collect();

    // Assign offsets first so frame address folding and slot forwarding can
    // run before deciding whether the function actually needs a frame.
    let mut cursor = 0i64;
    let mut saved_regs = Vec::new();
    for &n in &saved_nums {
        cursor += 8;
        saved_regs.push((PhysReg::gp(n), -cursor));
    }
    let mut slot_offsets = vec![0i64; mir.stack_slots.len()];
    for (i, slot) in mir.stack_slots.iter().enumerate() {
        let align = slot.align.max(1) as i64;
        let d = align_up(cursor + slot.size.max(1), align);
        cursor = d;
        slot_offsets[i] = -d;
    }
    let spill_count = total_spill_slots;
    // Size/align each spill slot from the accesses that survived rewriting.
    // Packing narrow spills (1/2/4 bytes) instead of forcing every slot to 8
    // bytes reduces frame size and keeps hot offsets small.  The assignment is
    // deterministic and independent of slot numbering order.
    let mut spill_sizes = vec![1u8; spill_count];
    let mut spill_aligns = vec![1u64; spill_count];
    for bb in &mir.blocks {
        for inst in &bb.insts {
            let (slot, width) = match &inst.kind {
                MirInstKind::SpillLoad { slot, width, .. }
                | MirInstKind::SpillStore { slot, width, .. } => (*slot as usize, *width),
                _ => continue,
            };
            if slot < spill_count {
                spill_sizes[slot] = spill_sizes[slot].max(width);
                let align = (width as u64).next_power_of_two().max(1);
                spill_aligns[slot] = spill_aligns[slot].max(align.min(8));
            }
        }
    }
    let mut spill_offsets = vec![0i64; spill_count];
    for i in 0..spill_count {
        let size = spill_sizes[i].max(1) as i64;
        let align = spill_aligns[i].max(1);
        cursor = align_up(cursor + size, align as i64);
        spill_offsets[i] = -cursor;
    }
    timed_pass!("fold_frame_addrs", fold_single_use_frame_addrs(mir, &slot_offsets, frame_base));
    timed_pass!(
        "forward_frame_store_loads",
        forward_frame_store_loads(mir, &slot_offsets, frame_base)
    );
    if has_spill {
        timed_pass!("fuse_spill_loads", fuse_spill_loads(mir, &spill_offsets, frame_base));
        timed_pass!("forward_spill_loads", forward_redundant_spill_loads(mir));
    }
    timed_pass!("mark_tail_calls", mark_tail_calls(mir));

    // Compute which blocks need frame resources.
    let mut reach = reachable_from(mir, mir.entry);
    // Ensure all blocks referenced matter; unreachable blocks still get labels
    // but never execute.
    let has_any_call = mir.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.kind, MirInstKind::Call { .. } | MirInstKind::StoreOutgoing { .. }))
    });
    let has_any_frame_call = mir.blocks.iter().any(|b| {
        b.insts.iter().any(|i| {
            matches!(i.kind, MirInstKind::StoreOutgoing { .. })
                || matches!(i.kind, MirInstKind::Call { .. } if !i.tail_call)
        })
    });
    let has_any_slot_ref = mir.blocks.iter().any(|b| {
        b.insts.iter().any(|i| {
            matches!(
                i.kind,
                MirInstKind::FrameAddr { .. }
                    | MirInstKind::SpillLoad { .. }
                    | MirInstKind::SpillStore { .. }
            )
        })
    });
    let used_phys_after = collect_phys_used(mir);
    let uses_frame_base = used_phys_after.contains(&frame_base_phys)
        || (rsp_mode && used_phys_after.contains(&PhysReg::gp(13)));
    let needs_frame = frame_pointer
        || !saved_nums.is_empty()
        || !mir.stack_slots.is_empty()
        || total_spill_slots > 0
        || has_any_slot_ref
        || has_any_frame_call
        || uses_frame_base;

    let mut outgoing = 0i64;
    for bb in &mir.blocks {
        for inst in &bb.insts {
            if let MirInstKind::Call { stack_bytes, .. } = &inst.kind {
                outgoing = outgoing.max(*stack_bytes);
            }
        }
    }
    let legacy_frame_size = if !needs_frame {
        0
    } else if frame_pointer {
        8 + align_up(cursor + outgoing, 16)
    } else {
        align_up(cursor + outgoing, 16)
    };
    let rsp_active = rsp_mode && needs_frame;
    let frame_shift = if rsp_active { legacy_frame_size } else { 0 };
    let frame_size = if rsp_active {
        legacy_frame_size + 8
    } else {
        legacy_frame_size
    };
    let cfa_offset = if rsp_active {
        legacy_frame_size as u64 + 16
    } else if frame_pointer {
        24
    } else {
        16
    };

    // Shrink-wrap: place the prologue after pure fast-path blocks when a
    // single header dominates every block that actually needs frame/callee
    // resources.
    let mut prologue_block: Option<u32> = if needs_frame { Some(mir.entry) } else { None };
    let mut restore_blocks: HashSet<u32> = HashSet::default();
    let mut emit_order: Vec<u32> = Vec::new();
    let all_ids: Vec<u32> = mir.blocks.iter().map(|b| b.id).collect();

    #[allow(unused_assignments)]
    let mut shrink_active: Option<HashSet<u32>> = None;
    let has_indirect_jump = mir
        .blocks
        .iter()
        .any(|b| matches!(b.term, MirTerm::IndirectJump { .. }));
    if needs_frame
        && !frame_pointer
        && !has_indirect_jump
        && !block_needs_frame(mir, &mir.blocks[mir.entry as usize], &saved_set)
    {
        let need_blocks: Vec<u32> = reach
            .iter()
            .copied()
            .filter(|&b| block_needs_frame(mir, &mir.blocks[b as usize], &saved_set))
            .collect();
        if !need_blocks.is_empty() {
            let dom = dominators(mir, &reach);
            let mut candidates: Vec<u32> = reach
                .iter()
                .copied()
                .filter(|&h| h != mir.entry)
                .filter(|&h| {
                    need_blocks
                        .iter()
                        .all(|b| dom.get(b).map(|s| s.contains(&h)).unwrap_or(false))
                })
                .collect();
            // Avoid loop headers / re-entry: no predecessor of h may be
            // reachable from h, otherwise the prologue would run repeatedly.
            candidates.retain(|&h| {
                let from_h = reachable_from(mir, h);
                let mut preds: Vec<u32> = Vec::new();
                for &p in &reach {
                    if mir.succs(p).contains(&h) {
                        preds.push(p);
                    }
                }
                !preds.iter().any(|p| from_h.contains(p))
            });
            candidates.sort_by_key(|&h| {
                let depth = dom.get(&h).map(|s| s.len()).unwrap_or(0);
                (std::cmp::Reverse(depth), h)
            });
            if let Some(h) = candidates.first().copied() {
                let active: HashSet<u32> = reach
                    .iter()
                    .copied()
                    .filter(|&b| dom.get(&b).map(|s| s.contains(&h)).unwrap_or(false))
                    .collect();
                // Split conditional exit edges out of the framed region and
                // mark every exit terminator for epilogue insertion.
                let active_now: Vec<u32> = active.iter().copied().collect();
                // Deterministic edge creation order.
                let mut active_sorted = active_now;
                active_sorted.sort_unstable();
                let mut exit_blocks: Vec<u32> = Vec::new();
                for b in active_sorted {
                    let term = mir.blocks[b as usize].term.clone();
                    match term {
                        MirTerm::Ret { .. } => {
                            restore_blocks.insert(b);
                        },
                        MirTerm::Jmp(t) => {
                            if !active.contains(&t) {
                                restore_blocks.insert(b);
                            }
                        },
                        MirTerm::Branch { cond, width, t, f } => {
                            let mut new_t = t;
                            let mut new_f = f;
                            let mut need_set = false;
                            if !active.contains(&t) {
                                let id = mir.blocks.len() as u32;
                                let mut eb = MirBlock::new(
                                    id,
                                    format!("__exit_{}", id),
                                    format!(".Lmir_{}_exit_{}", sanitize(&mir.name), id),
                                );
                                eb.term = MirTerm::Jmp(t);
                                mir.blocks.push(eb);
                                exit_blocks.push(id);
                                restore_blocks.insert(id);
                                new_t = id;
                                need_set = true;
                            }
                            if !active.contains(&f) && f != t {
                                let id = mir.blocks.len() as u32;
                                let mut eb = MirBlock::new(
                                    id,
                                    format!("__exit_{}", id),
                                    format!(".Lmir_{}_exit_{}", sanitize(&mir.name), id),
                                );
                                eb.term = MirTerm::Jmp(f);
                                mir.blocks.push(eb);
                                exit_blocks.push(id);
                                restore_blocks.insert(id);
                                new_f = id;
                                need_set = true;
                            } else if !active.contains(&f) && f == t {
                                new_f = new_t;
                            }
                            if need_set {
                                mir.blocks[b as usize].term = MirTerm::Branch {
                                    cond,
                                    width,
                                    t: new_t,
                                    f: new_f,
                                };
                            }
                        },
                        MirTerm::IndirectJump { .. } | MirTerm::Unreachable => {},
                    }
                }
                for &b in &active {
                    reach.insert(b);
                }
                shrink_active = Some(active);
                prologue_block = Some(h);
                // Emit all non-active blocks first (entry first), then h and
                // the rest of the active region, then exit restore blocks.
                let mut pre: Vec<u32> = all_ids
                    .iter()
                    .copied()
                    .filter(|b| {
                        !shrink_active.as_ref().unwrap().contains(b) && !exit_blocks.contains(b)
                    })
                    .collect();
                // Include newly added non-exit blocks if any (none).
                pre.retain(|b| *b < all_ids.len() as u32);
                pre.retain(|b| *b != mir.entry);
                pre.sort_unstable();
                let mut order = Vec::new();
                order.push(mir.entry);
                order.extend(pre.into_iter().filter(|b| *b != mir.entry));
                order.push(h);
                let mut rest: Vec<u32> = all_ids
                    .iter()
                    .copied()
                    .filter(|b| *b != h && shrink_active.as_ref().unwrap().contains(b))
                    .collect();
                rest.sort_unstable();
                order.extend(rest);
                order.extend(exit_blocks);
                emit_order = order;
            }
        }
    }
    if prologue_block == Some(mir.entry) {
        // Full prologue: epilogue before every return.
        for bb in &mir.blocks {
            if matches!(bb.term, MirTerm::Ret { .. }) {
                restore_blocks.insert(bb.id);
            }
        }
    }
    if emit_order.is_empty() {
        let mut order: Vec<u32> = mir.blocks.iter().map(|b| b.id).collect();
        // Entry first.
        if let Some(pos) = order.iter().position(|&b| b == mir.entry) {
            let e = order.remove(pos);
            order.insert(0, e);
        }
        emit_order = order;
    }
    // Make sure newly-created exit blocks were included even in full-prologue
    // path (shouldn't be created there) and all IDs are present once.
    let mut seen = HashSet::default();
    emit_order.retain(|b| seen.insert(*b));
    for &id in &all_ids {
        if seen.insert(id) {
            emit_order.push(id);
        }
    }
    for bb in &mir.blocks {
        if seen.insert(bb.id) {
            emit_order.push(bb.id);
        }
    }

    // Stage D: layout the remaining blocks to maximize fallthrough.  Keep the
    // prefix through the entry (or through a shrink-wrapped prologue header)
    // pinned: moving an active block before the prologue header would execute it
    // without frame setup.  The greedy trace prefers a single-predecessor
    // successor, then a direct jump target / branch edge, then source order.
    let prefix: Vec<u32> = if let Some(h) = prologue_block {
        match emit_order.iter().position(|&b| b == h) {
            Some(pos) => emit_order[..=pos].to_vec(),
            None => vec![mir.entry],
        }
    } else {
        vec![mir.entry]
    };
    let mut alias_excluded: HashSet<u32> = restore_blocks.clone();
    if let Some(h) = prologue_block {
        alias_excluded.insert(h);
    }
    alias_excluded.extend(prefix.iter().copied());
    alias_excluded.insert(mir.entry);
    for bb in &mir.blocks {
        if bb.name.starts_with("label.") {
            alias_excluded.insert(bb.id);
        }
        if let MirTerm::IndirectJump { targets, .. } = &bb.term {
            alias_excluded.extend(targets.iter().copied());
        }
    }
    let alias_map = canonicalize_targets(mir, &alias_excluded);
    emit_order = layout_block_order(mir, &prefix, &alloc.block_weights, &alias_map);

    while spill_offsets.len() < total_spill_slots {
        let size = spill_sizes
            .get(spill_offsets.len())
            .copied()
            .unwrap_or(8)
            .max(1) as i64;
        let align = spill_aligns
            .get(spill_offsets.len())
            .copied()
            .unwrap_or(8)
            .max(1) as i64;
        cursor = align_up(cursor + size, align);
        spill_offsets.push(-cursor);
    }
    let _ = &mut reach;
    let call_count = mir
        .blocks
        .iter()
        .flat_map(|b| b.insts.iter())
        .filter(|i| matches!(i.kind, MirInstKind::Call { .. }))
        .count();
    let callee_saved: Vec<PhysReg> = saved_regs.iter().map(|(r, _)| *r).collect();
    let mut stack_objects: Vec<(u32, StackObjectKind, i64, u64)> = mir
        .stack_slots
        .iter()
        .enumerate()
        .map(|(i, s)| (i as u32, s.kind, s.size, s.align))
        .collect();
    for i in 0..total_spill_slots {
        let size = spill_sizes.get(i).copied().unwrap_or(8).max(1) as i64;
        let align = spill_aligns.get(i).copied().unwrap_or(8).max(1);
        stack_objects.push((
            (mir.stack_slots.len() + i) as u32,
            StackObjectKind::Spill,
            size,
            align,
        ));
    }
    let stack_align = 16;
    mir.frame_info = Some(FrameInfo {
        has_calls: has_any_call || call_count > 0,
        uses_frame_pointer: frame_pointer,
        stack_align,
        call_count,
        callee_saved,
        stack_objects,
        call_masks: alloc.call_masks.clone(),
    });

    let escaped_frame_addr = frame_address_escapes(mir);
    if rsp_active {
        // All frame references were emitted against the pseudo top-of-frame
        // base (`%rsp` in rsp mode, `%r13` in legacy mode).  Moving the frame
        // base to `%rsp` shifts every top-relative displacement by the legacy
        // frame size; StoreOutgoing stays bottom-relative and is untouched.
        let rsp = Reg::Phys(PhysReg::gp(4));
        for bb in &mut mir.blocks {
            for inst in &mut bb.insts {
                match &mut inst.kind {
                    MirInstKind::Load { base, disp, .. }
                    | MirInstKind::Store { base, disp, .. }
                    | MirInstKind::Lea { base, disp, .. }
                        if *base == rsp =>
                    {
                        *disp += frame_shift;
                    },
                    MirInstKind::AluMem { mem, .. }
                    | MirInstKind::MemAlu { mem, .. }
                    | MirInstKind::CmpSetMem { mem, .. }
                    | MirInstKind::CmovMem { mem, .. }
                        if mem.base == rsp =>
                    {
                        mem.disp += frame_shift;
                    },
                    _ => {},
                }
            }
        }
        for (_, off) in &mut saved_regs {
            *off += frame_shift;
        }
        for off in &mut slot_offsets {
            *off += frame_shift;
        }
        for off in &mut spill_offsets {
            *off += frame_shift;
        }
    }
    if mir.is_naked {
        Some(FrameLayout {
            base: frame_base.phys().unwrap_or(PhysReg::gp(13)),
            frame_pointer,
            cfa_offset: 0,
            frame_size: 0,
            saved_regs: Vec::new(),
            slot_offsets,
            spill_offsets,
            prologue_block: None,
            restore_blocks: HashSet::default(),
            emit_order,
            escaped_frame_addr,
        })
    } else {
        Some(FrameLayout {
            base: frame_base.phys().unwrap_or(PhysReg::gp(13)),
            frame_pointer,
            cfa_offset,
            frame_size,
            saved_regs,
            slot_offsets,
            spill_offsets,
            prologue_block,
            restore_blocks,
            emit_order,
            escaped_frame_addr,
        })
    }
}

#[cfg(test)]
mod copy_prop_tests {
    use super::*;
    use crate::ast::Type;

    fn sp() -> Span {
        Span::point("copy_prop_test.c", 1, 1)
    }

    fn func(blocks: Vec<MirBlock>) -> MirFunction {
        let mut f = MirFunction::new("t".to_string(), Type::Void, Vec::new(), false);
        f.blocks = blocks;
        f.entry = 0;
        f
    }

    fn block(id: u32, insts: Vec<MirInstKind>, term: MirTerm) -> MirBlock {
        let mut b = MirBlock::new(id, format!("bb{id}"), format!(".L{id}"));
        b.insts = insts.into_iter().map(|k| MirInst::new(k, sp())).collect();
        b.term = term;
        b
    }

    fn ret() -> MirTerm {
        MirTerm::Ret {
            val: None,
            ret_ty: Type::Void,
        }
    }

    fn mov(d: u8, s: u8, width: u8) -> MirInstKind {
        MirInstKind::Mov {
            dst: Reg::Phys(PhysReg::gp(d)),
            src: Value::Reg(Reg::Phys(PhysReg::gp(s))),
            width,
        }
    }

    fn alu(d: u8, s: u8, width: u8) -> MirInstKind {
        MirInstKind::Alu {
            op: AluOp::Add,
            dst: Reg::Phys(PhysReg::gp(d)),
            src: Value::Reg(Reg::Phys(PhysReg::gp(s))),
            width,
        }
    }

    /// Source register of the first `Alu` in block `bid`.
    fn alu_src(f: &MirFunction, bid: usize) -> Reg {
        for inst in &f.blocks[bid].insts {
            if let MirInstKind::Alu {
                src: Value::Reg(r), ..
            } = &inst.kind
            {
                return *r;
            }
        }
        panic!("no Alu in block {bid}: {:?}", f.blocks[bid].insts)
    }

    fn count_copies(f: &MirFunction) -> usize {
        f.blocks
            .iter()
            .flat_map(|b| b.insts.iter())
            .filter(|i| copy_shape(&i.kind).is_some())
            .count()
    }

    #[test]
    fn wide_copy_feeds_use_and_dies() {
        // rbx = rax; rcx += rbx  ==>  rcx += rax, copy removed.
        let mut f = func(vec![block(0, vec![mov(3, 0, 8), alu(1, 3, 8)], ret())]);
        copy_propagate_post_ra(&mut f);
        assert_eq!(count_copies(&f), 0, "dead copy not removed: {:?}", f.blocks[0].insts);
        assert_eq!(alu_src(&f, 0), Reg::Phys(PhysReg::gp(0)));
    }

    #[test]
    fn narrow_copy_does_not_feed_64bit_address() {
        // movl eax, ebx; rcx = [rbx]  ==>  base must stay rbx (upper bits!).
        let mut f = func(vec![block(
            0,
            vec![
                mov(3, 0, 4),
                MirInstKind::Load {
                    dst: Reg::Phys(PhysReg::gp(1)),
                    base: Reg::Phys(PhysReg::gp(3)),
                    index: None,
                    disp: 0,
                    width: 8,
                    signed: false,
                    volatile: false,
                },
            ],
            ret(),
        )]);
        copy_propagate_post_ra(&mut f);
        match &f.blocks[0].insts.last().unwrap().kind {
            MirInstKind::Load { base, .. } => {
                assert_eq!(
                    *base,
                    Reg::Phys(PhysReg::gp(3)),
                    "32-bit copy leaked into a 64-bit address"
                )
            },
            other => panic!("expected Load, got {other:?}"),
        }
    }

    #[test]
    fn narrow_copy_feeds_narrow_use() {
        // movl eax, ebx; ecx += ebx (32-bit)  ==>  ecx += eax.
        let mut f = func(vec![block(0, vec![mov(3, 0, 4), alu(1, 3, 4)], ret())]);
        copy_propagate_post_ra(&mut f);
        assert_eq!(alu_src(&f, 0), Reg::Phys(PhysReg::gp(0)));
    }

    #[test]
    fn call_clobber_kills_copy() {
        // rbx = rax; call (clobbers rax); rcx += rbx  ==>  must not read rax.
        let call = MirInstKind::Call {
            direct: None,
            indirect: None,
            args: Vec::new(),
            stack_bytes: 0,
            ret: Some(PhysReg::gp(0)),
            clobbers: vec![PhysReg::gp(0), PhysReg::gp(1)],
            sse_vararg_count: 0,
        };
        let mut f = func(vec![block(0, vec![mov(3, 0, 8), call, alu(1, 3, 8)], ret())]);
        copy_propagate_post_ra(&mut f);
        assert_eq!(alu_src(&f, 0), Reg::Phys(PhysReg::gp(3)));
    }

    #[test]
    fn join_keeps_only_agreed_copies() {
        // bb0: rbx = rax; if (rdx) goto bb1 else bb2
        // bb1: rbx = rcx; goto bb2
        // bb2: rsi += rbx  ==>  cannot pick either source.
        let entry = block(
            0,
            vec![mov(3, 0, 8)],
            MirTerm::Branch {
                cond: Reg::Phys(PhysReg::gp(2)),
                width: 8,
                t: 1,
                f: 2,
            },
        );
        let b1 = block(1, vec![mov(3, 1, 8)], MirTerm::Jmp(2));
        let b2 = block(2, vec![alu(6, 3, 8)], ret());
        let mut f = func(vec![entry, b1, b2]);
        copy_propagate_post_ra(&mut f);
        assert_eq!(alu_src(&f, 2), Reg::Phys(PhysReg::gp(3)));
    }

    #[test]
    fn join_propagates_agreed_copy() {
        // Both predecessors establish rbx = rax, so bb2 may read rax.
        let entry = block(
            0,
            vec![mov(3, 0, 8)],
            MirTerm::Branch {
                cond: Reg::Phys(PhysReg::gp(2)),
                width: 8,
                t: 1,
                f: 2,
            },
        );
        let b1 = block(1, vec![mov(3, 0, 8)], MirTerm::Jmp(2));
        let b2 = block(2, vec![alu(6, 3, 8)], ret());
        let mut f = func(vec![entry, b1, b2]);
        copy_propagate_post_ra(&mut f);
        assert_eq!(alu_src(&f, 2), Reg::Phys(PhysReg::gp(0)));
    }

    fn convert(d: u8, s: u8, from: (u8, bool), to: (u8, bool)) -> MirInstKind {
        MirInstKind::Convert {
            dst: Reg::Phys(PhysReg::gp(d)),
            src: Value::Reg(Reg::Phys(PhysReg::gp(s))),
            from: CvtType {
                width: from.0,
                signed: from.1,
                is_float: false,
            },
            to: CvtType {
                width: to.0,
                signed: to.1,
                is_float: false,
            },
        }
    }

    fn load(d: u8, width: u8, signed: bool) -> MirInstKind {
        MirInstKind::Load {
            dst: Reg::Phys(PhysReg::gp(d)),
            base: Reg::Phys(PhysReg::gp(13)),
            index: None,
            disp: -8,
            width,
            signed,
            volatile: false,
        }
    }

    fn count_converts(f: &MirFunction) -> usize {
        f.blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i.kind, MirInstKind::Convert { .. }))
            .count()
    }

    #[test]
    fn and_with_constant_mask_narrows_to_32bit() {
        let mut f = func(vec![block(
            0,
            vec![
                MirInstKind::Mov {
                    dst: Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP)),
                    src: Value::Imm(0xffff_ffff),
                    width: 8,
                },
                MirInstKind::Alu {
                    op: AluOp::And,
                    dst: Reg::Phys(PhysReg::gp(1)),
                    src: Value::Reg(Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP))),
                    width: 8,
                },
            ],
            ret(),
        )]);
        eliminate_redundant_extensions(&mut f);
        let alu = f.blocks[0]
            .insts
            .iter()
            .find_map(|i| match &i.kind {
                MirInstKind::Alu { .. } => Some(&i.kind),
                _ => None,
            })
            .expect("And must survive");
        match alu {
            MirInstKind::Alu {
                src: Value::Imm(m),
                width: 4,
                ..
            } => assert_eq!(*m as u64, 0xffff_ffff),
            other => panic!("expected narrowed Alu, got {other:?}"),
        }
        assert!(
            !f.blocks[0].insts.iter().any(
                |i| matches!(&i.kind, MirInstKind::Mov { dst: Reg::Phys(d), .. } if is_encoder_scratch_phys(*d))
            ),
            "dead mask mov must be removed"
        );
    }

    #[test]
    fn duplicate_sign_extension_is_removed() {
        // movslq %eax,%rsi; and then movslq %eax,%rsi again with a use between.
        let mut f = func(vec![block(
            0,
            vec![
                convert(6, 0, (4, true), (8, true)),
                alu(3, 6, 8),
                convert(6, 0, (4, true), (8, true)),
                alu(4, 6, 8),
            ],
            ret(),
        )]);
        eliminate_redundant_extensions(&mut f);
        assert_eq!(count_converts(&f), 1);
    }

    #[test]
    fn extension_is_kept_when_source_is_redefined() {
        let mut f = func(vec![block(
            0,
            vec![
                convert(6, 0, (4, true), (8, true)),
                alu(0, 3, 8), // redefines %rax
                convert(6, 0, (4, true), (8, true)),
                alu(4, 6, 8),
            ],
            ret(),
        )]);
        eliminate_redundant_extensions(&mut f);
        assert_eq!(count_converts(&f), 2);
    }

    #[test]
    fn self_zero_extension_after_wide_load_is_removed() {
        // load16u %rax; movzwl %ax,%eax  (2u -> 4s) is a no-op.
        let mut f = func(vec![block(
            0,
            vec![load(0, 2, false), convert(0, 0, (2, false), (4, true))],
            ret(),
        )]);
        eliminate_redundant_extensions(&mut f);
        assert_eq!(count_converts(&f), 0);
    }

    #[test]
    fn self_zero_extension_after_32bit_def_is_kept() {
        // A 32-bit definition does not prove the value fits in 16 bits.
        let mut f = func(vec![block(
            0,
            vec![mov(0, 1, 4), convert(0, 0, (2, false), (4, true))],
            ret(),
        )]);
        eliminate_redundant_extensions(&mut f);
        assert_eq!(count_converts(&f), 1);
    }

    #[test]
    fn narrow_copy_never_becomes_self_copy() {
        // movl eax, ebx; movl ebx, eax; rcx += rax (64-bit)
        // The middle move must not become `movl eax, eax`: the emitter drops
        // self-moves, which would lose the zero-extension the 64-bit read
        // relies on.
        let mut f = func(vec![block(
            0,
            vec![mov(3, 0, 4), mov(0, 3, 4), alu(1, 0, 8)],
            ret(),
        )]);
        copy_propagate_post_ra(&mut f);
        match &f.blocks[0].insts[1].kind {
            MirInstKind::Mov {
                dst: Reg::Phys(d),
                src: Value::Reg(Reg::Phys(s)),
                ..
            } => {
                assert_ne!(*d, *s, "narrow copy turned into a droppable self-move");
                assert_eq!(*s, PhysReg::gp(3));
            },
            other => panic!("expected Mov, got {other:?}"),
        }
    }

    #[test]
    fn producer_destination_is_retargeted_to_copy_dest() {
        let r8 = Reg::Phys(PhysReg::gp(8));
        let r9 = Reg::Phys(PhysReg::gp(9));
        let r10 = Reg::Phys(PhysReg::gp(ENCODER_SCRATCH_GP));
        let lea = MirInstKind::Lea {
            dst: r8,
            base: r9,
            index: None,
            disp: 0x18,
            width: 8,
        };
        let mut f = func(vec![block(
            0,
            vec![lea, mov(10, 8, 8)],
            MirTerm::Ret {
                val: Some(Value::Reg(r10)),
                ret_ty: Type::Int,
            },
        )]);
        forward_producer_destinations(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 1);
        assert!(
            matches!(
                &f.blocks[0].insts[0].kind,
                MirInstKind::Lea { dst: Reg::Phys(d), .. } if *d == PhysReg::gp(ENCODER_SCRATCH_GP)
            ),
            "lea destination not retargeted: {:?}",
            f.blocks[0].insts
        );
    }

    #[test]
    fn spill_load_is_folded_into_alu_mem() {
        let r8 = Reg::Phys(PhysReg::gp(8));
        let r9 = Reg::Phys(PhysReg::gp(9));
        let load = MirInstKind::SpillLoad {
            dst: r9,
            slot: 0,
            width: 8,
            signed: false,
        };
        let add = MirInstKind::Alu {
            op: AluOp::Add,
            dst: r8,
            src: Value::Reg(r9),
            width: 8,
        };
        let mut f = func(vec![block(
            0,
            vec![load, add],
            MirTerm::Ret {
                val: Some(Value::Reg(r8)),
                ret_ty: Type::Int,
            },
        )]);
        fuse_spill_loads(&mut f, &[-16], Reg::Phys(PhysReg::gp(13)));
        assert_eq!(f.blocks[0].insts.len(), 1);
        assert!(
            matches!(
                &f.blocks[0].insts[0].kind,
                MirInstKind::AluMem { dst: Reg::Phys(d), mem, .. }
                    if *d == PhysReg::gp(8) && mem.disp == -16
            ),
            "spill load not fused: {:?}",
            f.blocks[0].insts
        );
    }
    #[test]
    fn spill_store_forwards_to_load_and_drops_redundant_save() {
        let r8 = Reg::Phys(PhysReg::gp(8));
        let r9 = Reg::Phys(PhysReg::gp(9));
        let mut f = func(vec![block(
            0,
            vec![
                MirInstKind::SpillStore {
                    slot: 0,
                    src: Value::Reg(r8),
                    width: 8,
                },
                MirInstKind::SpillLoad {
                    dst: r9,
                    slot: 0,
                    width: 8,
                    signed: false,
                },
                MirInstKind::SpillStore {
                    slot: 0,
                    src: Value::Reg(r9),
                    width: 8,
                },
            ],
            MirTerm::Ret {
                val: Some(Value::Reg(r9)),
                ret_ty: Type::Int,
            },
        )]);
        reuse_spill_loads(&mut f);
        let live: Vec<&MirInst> = f.blocks[0]
            .insts
            .iter()
            .filter(|i| !matches!(i.kind, MirInstKind::Nop))
            .collect();
        assert_eq!(live.len(), 2, "duplicate spill save/load should collapse");
        assert!(matches!(
            live[1].kind,
            MirInstKind::Mov {
                dst,
                src: Value::Reg(s),
                width: 8,
            } if dst == r9 && s == r8
        ));
    }

    #[test]
    fn dead_spill_load_is_removed() {
        let r9 = Reg::Phys(PhysReg::gp(9));
        let mut f = func(vec![block(
            0,
            vec![
                MirInstKind::SpillLoad {
                    dst: r9,
                    slot: 0,
                    width: 8,
                    signed: false,
                },
                MirInstKind::SpillLoad {
                    dst: r9,
                    slot: 1,
                    width: 8,
                    signed: false,
                },
            ],
            MirTerm::Ret {
                val: Some(Value::Reg(r9)),
                ret_ty: Type::Int,
            },
        )]);
        remove_dead_spill_loads(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 1);
        assert!(matches!(f.blocks[0].insts[0].kind, MirInstKind::SpillLoad { slot: 1, .. }));
    }
    #[test]
    fn block_scope_promotes_repeated_read_only_spill() {
        let r8 = Reg::Phys(PhysReg::gp(8));
        let r9 = Reg::Phys(PhysReg::gp(9));
        let mut f = func(vec![block(
            0,
            vec![
                MirInstKind::SpillLoad {
                    dst: r8,
                    slot: 0,
                    width: 8,
                    signed: false,
                },
                MirInstKind::Alu {
                    op: AluOp::Add,
                    dst: r8,
                    src: Value::Imm(1),
                    width: 8,
                },
                MirInstKind::SpillLoad {
                    dst: r9,
                    slot: 0,
                    width: 8,
                    signed: false,
                },
                MirInstKind::Alu {
                    op: AluOp::Add,
                    dst: r9,
                    src: Value::Imm(2),
                    width: 8,
                },
            ],
            MirTerm::Ret {
                val: Some(Value::Reg(r8)),
                ret_ty: Type::Int,
            },
        )]);
        promote_block_spill_slots(&mut f, false);
        let loads = f.blocks[0]
            .insts
            .iter()
            .filter(|i| matches!(i.kind, MirInstKind::SpillLoad { .. }))
            .count();
        assert_eq!(loads, 1, "repeated block loads should share one reload");
    }

    #[test]
    fn xmm_spill_load_reuses_stored_value() {
        let x0 = Reg::Phys(PhysReg::xmm(0));
        let x1 = Reg::Phys(PhysReg::xmm(1));
        let mut f = func(vec![block(
            0,
            vec![
                MirInstKind::SpillStore {
                    slot: 0,
                    src: Value::Reg(x0),
                    width: 8,
                },
                MirInstKind::SpillLoad {
                    dst: x1,
                    slot: 0,
                    width: 8,
                    signed: false,
                },
            ],
            MirTerm::Ret {
                val: None,
                ret_ty: Type::Void,
            },
        )]);
        reuse_spill_loads(&mut f);
        assert!(matches!(
            f.blocks[0].insts[1].kind,
            MirInstKind::Mov {
                dst,
                src: Value::Reg(s),
                width: 8,
            } if dst == x1 && s == x0
        ));
    }

    #[test]
    fn width4_self_move_survives_post_ra_noop_strip() {
        let r0 = Reg::Phys(PhysReg::gp(0));
        let mut f = func(vec![block(
            0,
            vec![MirInstKind::Mov {
                dst: r0,
                src: Value::Reg(r0),
                width: 4,
            }],
            MirTerm::Ret {
                val: None,
                ret_ty: Type::Void,
            },
        )]);
        strip_post_ra_noops(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 1);
    }

    #[test]
    fn frame_scratch_never_returns_encoder_scratch() {
        // %r10 is owned by the emitter (large immediates / cmov materialisation).
        // Handing it out as a frame scratch clobbers the destination of e.g.
        // `CmovCmp` with immediate arms (SQLite `sqlite3ProcessJoin` joinType).
        let f = func(vec![]);
        let live = std::collections::BTreeSet::new();
        let mut occ = Occupied::from_live(&f, &[], &live, &[], false);
        let mut seen = Vec::new();
        while let Some(r) = occ.take(RegClass::Gp) {
            let Reg::Phys(p) = r else {
                panic!("expected phys")
            };
            assert!(!is_encoder_scratch_phys(p), "frame allocated %r10: {seen:?}");
            seen.push(p.num);
        }
        assert!(!seen.is_empty());
    }

    fn cvt(d: u8, s: u8, fw: u8, fs: bool, tw: u8, ts: bool) -> MirInstKind {
        MirInstKind::Convert {
            dst: Reg::Phys(PhysReg::gp(d)),
            src: Value::Reg(Reg::Phys(PhysReg::gp(s))),
            from: CvtType {
                width: fw,
                signed: fs,
                is_float: false,
            },
            to: CvtType {
                width: tw,
                signed: ts,
                is_float: false,
            },
        }
    }

    #[test]
    fn tail_call_only_block_does_not_need_frame() {
        let mut inst = MirInst::new(
            MirInstKind::Call {
                direct: Some("callee".to_string()),
                indirect: None,
                args: Vec::new(),
                stack_bytes: 0,
                ret: None,
                clobbers: Vec::new(),
                sse_vararg_count: 0,
            },
            sp(),
        );
        let saved = HashSet::default();
        let mut bb = block(0, vec![], ret());
        bb.insts.push(inst.clone());
        let f = func(vec![bb.clone()]);
        assert!(block_needs_frame(&f, &bb, &saved), "an ordinary call needs the aligned frame");
        inst.tail_call = true;
        bb.insts = vec![inst];
        let f = func(vec![bb.clone()]);
        assert!(
            !block_needs_frame(&f, &bb, &saved),
            "a tail call exits the frame and does not pin it"
        );
    }

    #[test]
    fn redundant_in_place_trunc_convert_is_removed() {
        // mov $0x12, %rax -> Const fact; converting it to 32-bit unsigned in
        // place is identity (the upper bits are already zero).
        let r0 = Reg::Phys(PhysReg::gp(0));
        let mut f = func(vec![block(
            0,
            vec![
                MirInstKind::Mov {
                    dst: r0,
                    src: Value::Imm(0x12),
                    width: 8,
                },
                cvt(0, 0, 8, false, 4, false),
            ],
            ret(),
        )]);
        eliminate_redundant_extensions(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 1);
    }

    #[test]
    fn signed_truncation_records_sext_and_eliminates_reextension() {
        // mov $0xff, %rax; %rcx = (int)%rax (movslq -> Sext32);
        // then %rcx = (long)(int)%rcx is redundant because %rcx is already
        // sign-extended from 32 bits.
        let r0 = Reg::Phys(PhysReg::gp(0));
        let mut f = func(vec![block(
            0,
            vec![
                MirInstKind::Mov {
                    dst: r0,
                    src: Value::Imm(0xff),
                    width: 8,
                },
                cvt(1, 0, 8, false, 4, true),
                cvt(1, 1, 4, true, 8, true),
            ],
            ret(),
        )]);
        eliminate_redundant_extensions(&mut f);
        assert_eq!(f.blocks[0].insts.len(), 2);
        assert!(matches!(f.blocks[0].insts[1].kind, MirInstKind::Convert { .. }));
    }
    #[test]
    fn pgo_hot_function_prefers_weighted_branch_fallthrough() {
        let mut f = func(vec![
            {
                let mut b = MirBlock::new(0, "entry".into(), ".L0".into());
                b.term = MirTerm::Branch {
                    cond: Reg::Phys(PhysReg::gp(0)),
                    width: 4,
                    t: 1,
                    f: 2,
                };
                b
            },
            block(1, vec![], ret()),
            block(2, vec![], ret()),
            block(3, vec![], MirTerm::Jmp(2)),
        ]);
        let alias: HashMap<u32, u32> = HashMap::default();
        let weights = [1.0, 1.0, 100.0, 1.0];
        f.is_hot = true;
        let hot = layout_block_order(&f, &[0], &weights, &alias);
        assert_eq!(hot[1], 2, "hot layout should prefer the heavy successor: {hot:?}");
        f.is_hot = false;
        let cold = layout_block_order(&f, &[0], &weights, &alias);
        assert_eq!(cold[1], 1, "unprofiled layout keeps single-pred preference: {cold:?}");
    }
}
