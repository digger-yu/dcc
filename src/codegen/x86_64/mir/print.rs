// src/codegen/x86_64/mir/print.rs - deterministic textual MIR printer.
//
// This is dcc's lightweight counterpart to LLVM MIR text: a stable, readable
// per-function dump used for per-pass debugging and golden snapshots.

use super::ir::*;
use super::regalloc::AllocLoc;

fn fmt_alloc(locs: Option<&[AllocLoc]>, r: Reg) -> String {
    match (locs, r) {
        (Some(ls), Reg::Virt(v)) => match ls.get(v as usize) {
            Some(AllocLoc::Phys(p)) => format!("%{}:{}", v, p.name()),
            Some(AllocLoc::Spill(s)) => format!("%{}:spill{}", v, s),
            Some(AllocLoc::Remat(_)) => format!("%{}:remat", v),
            None => format!("%{}:unalloc", v),
        },
        _ => format!("{:?}", r),
    }
}

pub(crate) fn print_function(mir: &MirFunction, locs: Option<&[AllocLoc]>) -> String {
    let mut out = String::new();
    out.push_str(&format!("function {} (entry bb{})\n", mir.name, mir.entry));
    out.push_str(&format!("  ret_ty: {:?}\n", mir.ret_ty));
    if !mir.params.is_empty() {
        out.push_str(&format!("  params: {:?}\n", mir.params));
    }
    for (i, v) in mir.vregs.iter().enumerate() {
        let r = Reg::Virt(i as u32);
        out.push_str(&format!(
            "  {}: class={:?} width={} regclass={:?} ty={:?}\n",
            fmt_alloc(locs, r),
            v.class,
            v.width,
            v.reg_class,
            v.ty
        ));
    }
    for (i, s) in mir.stack_slots.iter().enumerate() {
        out.push_str(&format!(
            "  stack[{}]: size={} align={} kind={:?} name={:?}\n",
            i, s.size, s.align, s.kind, s.name
        ));
    }
    if let Some(fi) = &mir.frame_info {
        out.push_str(&format!(
            "  frame_info: has_calls={} fp={} align={} calls={} callee_saved={:?} objects={}\n",
            fi.has_calls,
            fi.uses_frame_pointer,
            fi.stack_align,
            fi.call_count,
            fi.callee_saved,
            fi.stack_objects.len()
        ));
        if !fi.call_masks.is_empty() {
            out.push_str(&format!("  call_masks: {}\n", fi.call_masks.len()));
        }
    }
    for bb in &mir.blocks {
        out.push_str(&format!("bb{} {}:\n", bb.id, bb.name));
        for inst in &bb.insts {
            let flags = if inst.branch_only { " branch-only" } else { "" };
            let grp = inst
                .call_group
                .map(|g| format!(" group={}", g))
                .unwrap_or_default();
            let remat = inst
                .remat
                .as_ref()
                .map(|r| format!(" remat={:?}", r))
                .unwrap_or_default();
            let mut fl = String::new();
            if inst.flags.early_clobber {
                fl.push_str(" early-clobber");
            }
            if inst.flags.tied_def {
                fl.push_str(" tied");
            }
            if inst.flags.killed {
                fl.push_str(" killed");
            }
            if inst.flags.dead {
                fl.push_str(" dead");
            }
            if inst.flags.implicit {
                fl.push_str(" implicit");
            }
            out.push_str(&format!(
                "  {}{}{}{}{}\n",
                fmt_kind(&inst.kind, locs),
                flags,
                grp,
                remat,
                fl
            ));
        }
        out.push_str(&format!("  term: {}\n", fmt_term(&bb.term, locs)));
    }
    out
}

fn reg(r: Reg, locs: Option<&[AllocLoc]>) -> String {
    fmt_alloc(locs, r)
}

fn val(v: &Value, locs: Option<&[AllocLoc]>) -> String {
    match v {
        Value::Reg(r) => reg(*r, locs),
        Value::Imm(x) => format!("{}", x),
    }
}

fn mem(base: Reg, index: Option<(Reg, u8)>, disp: i64, locs: Option<&[AllocLoc]>) -> String {
    let mut s = format!("[{}", reg(base, locs));
    if let Some((i, sc)) = index {
        s.push_str(&format!(" + {}*{}", reg(i, locs), sc));
    }
    if disp != 0 {
        s.push_str(&format!("{:+}", disp));
    }
    s.push(']');
    s
}

fn fmt_kind(k: &MirInstKind, locs: Option<&[AllocLoc]>) -> String {
    match k {
        MirInstKind::Mov { dst, src, width } => {
            format!("mov{}({}, {})", width * 8, reg(*dst, locs), val(src, locs))
        },
        MirInstKind::AddrOf { dst, sym, .. } => format!("addr({}, @{})", reg(*dst, locs), sym),
        MirInstKind::StringAddr { dst, .. } => format!("str_addr({})", reg(*dst, locs)),
        MirInstKind::FrameAddr { dst, slot, addend } => {
            format!("frame_addr({}, slot{}{:+})", reg(*dst, locs), slot, addend)
        },
        MirInstKind::FloatConst { dst, bits, width } => {
            format!("fconst{}({}, 0x{:x})", width * 8, reg(*dst, locs), bits)
        },
        MirInstKind::Lea {
            dst,
            base,
            index,
            disp,
            width,
        } => format!("lea{}({}, {})", width * 8, reg(*dst, locs), mem(*base, *index, *disp, locs)),
        MirInstKind::Load {
            dst,
            base,
            index,
            disp,
            width,
            signed,
            volatile,
        } => format!(
            "{}load{}{}({}, {})",
            if *volatile { "v" } else { "" },
            width * 8,
            if *signed { "s" } else { "u" },
            reg(*dst, locs),
            mem(*base, *index, *disp, locs)
        ),
        MirInstKind::Store {
            base,
            index,
            disp,
            src,
            width,
            volatile,
        } => format!(
            "{}store{}({}, {})",
            if *volatile { "v" } else { "" },
            width * 8,
            mem(*base, *index, *disp, locs),
            val(src, locs)
        ),
        MirInstKind::LeaSym {
            dst,
            sym,
            index,
            disp,
            width,
        } => format!(
            "leasym{}({}, [@{}{}{:+}])",
            width * 8,
            reg(*dst, locs),
            sym,
            index
                .map(|(i, sc)| format!(" + {}*{}", reg(i, locs), sc))
                .unwrap_or_default(),
            disp
        ),
        MirInstKind::LoadSym {
            dst,
            sym,
            index,
            disp,
            width,
            signed,
            volatile,
        } => format!(
            "{}loadsym{}{}({}, [@{}{}{:+}])",
            if *volatile { "v" } else { "" },
            width * 8,
            if *signed { "s" } else { "u" },
            reg(*dst, locs),
            sym,
            index
                .map(|(i, sc)| format!(" + {}*{}", reg(i, locs), sc))
                .unwrap_or_default(),
            disp
        ),
        MirInstKind::StoreSym {
            sym,
            index,
            disp,
            src,
            width,
            volatile,
        } => format!(
            "{}storesym{}([@{}{}{:+}], {})",
            if *volatile { "v" } else { "" },
            width * 8,
            sym,
            index
                .map(|(i, sc)| format!(" + {}*{}", reg(i, locs), sc))
                .unwrap_or_default(),
            disp,
            val(src, locs)
        ),
        MirInstKind::AluMem { op, dst, mem: m } => format!(
            "alu{}mem.{:?}({}, {})",
            m.width * 8,
            op,
            reg(*dst, locs),
            mem(m.base, m.index, m.disp, locs)
        ),
        MirInstKind::MemAlu { op, mem: m, src } => format!(
            "memalu{}.{:?}({}, {})",
            m.width * 8,
            op,
            mem(m.base, m.index, m.disp, locs),
            val(src, locs)
        ),
        MirInstKind::CmpSetMem {
            dst,
            lhs,
            mem: m,
            width,
            cc,
            ..
        } => format!(
            "cmpset{}mem {:?}({}, {} -> {})",
            width * 8,
            cc,
            val(lhs, locs),
            mem(m.base, m.index, m.disp, locs),
            reg(*dst, locs)
        ),
        MirInstKind::CmovMem {
            dst,
            cond,
            mem: m,
            else_,
            width,
            ..
        } => format!(
            "cmov{}mem({}, {}, {} else {})",
            width * 8,
            reg(*dst, locs),
            val(cond, locs),
            mem(m.base, m.index, m.disp, locs),
            val(else_, locs)
        ),
        MirInstKind::Alu {
            op,
            dst,
            src,
            width,
        } => {
            format!("alu{}.{:?}({}, {})", width * 8, op, reg(*dst, locs), val(src, locs))
        },
        MirInstKind::Unary { op, dst, width } => {
            format!("un{}.{:?}({})", width * 8, op, reg(*dst, locs))
        },
        MirInstKind::Imul { dst, src, width } => {
            format!("imul{}({}, {})", width * 8, reg(*dst, locs), val(src, locs))
        },
        MirInstKind::Shift {
            op,
            dst,
            count,
            width,
        } => format!("shift{}.{:?}({}, {})", width * 8, op, reg(*dst, locs), val(count, locs)),
        MirInstKind::Div {
            signed,
            width,
            divisor,
        } => {
            format!("div{}{}({})", width * 8, if *signed { "s" } else { "u" }, reg(*divisor, locs))
        },
        MirInstKind::MulWide { b } => format!("mulwide({})", reg(*b, locs)),
        MirInstKind::SetRdxSign { width } => format!("setrdxsign{}", width * 8),
        MirInstKind::CmpSet {
            dst,
            lhs,
            rhs,
            width,
            cc,
            ..
        } => format!(
            "cmpset{} {:?}({}, {} -> {})",
            width * 8,
            cc,
            val(lhs, locs),
            val(rhs, locs),
            reg(*dst, locs)
        ),
        MirInstKind::FloatAlu {
            op,
            dst,
            src,
            width,
        } => format!("falu{}.{:?}({}, {})", width * 8, op, reg(*dst, locs), reg(*src, locs)),
        MirInstKind::FloatNeg { dst, width } => format!("fneg{}({})", width * 8, reg(*dst, locs)),
        MirInstKind::Bswap { dst, width } => format!("bswap{}({})", width * 8, reg(*dst, locs)),
        MirInstKind::Fence => "mfence".to_string(),
        MirInstKind::Trap { int3 } => if *int3 { "int3" } else { "ud2" }.to_string(),
        MirInstKind::Prefetch {
            base,
            write,
            locality,
        } => format!(
            "prefetch{}[locality={}]({})",
            if *write { "w" } else { "" },
            locality,
            reg(*base, locs)
        ),
        MirInstKind::BitScan {
            leading,
            dst,
            width,
        } => format!("{}{}({})", if *leading { "bsr" } else { "bsf" }, width * 8, reg(*dst, locs)),
        MirInstKind::OverflowOp {
            op,
            result,
            overflow,
            lhs,
            rhs,
            width,
            ..
        } => format!(
            "ovf{:?}{}({}, {} -> {}, {})",
            op,
            width * 8,
            val(lhs, locs),
            val(rhs, locs),
            reg(*result, locs),
            reg(*overflow, locs)
        ),
        MirInstKind::FloatAbs { dst, width } => format!("fabs{}({})", width * 8, reg(*dst, locs)),
        MirInstKind::FloatRound { dst, width, mode } => {
            format!("fround{}.{}({})", width * 8, mode, reg(*dst, locs))
        },
        MirInstKind::Convert { dst, src, from, to } => {
            format!("convert({}, {}, {:?}->{:?})", reg(*dst, locs), val(src, locs), from, to)
        },
        MirInstKind::Cmov {
            dst,
            cond,
            then_,
            else_,
            width,
            ..
        } => format!(
            "cmov{}({}, {} ? {} : {})",
            width * 8,
            reg(*dst, locs),
            val(cond, locs),
            val(then_, locs),
            val(else_, locs)
        ),
        MirInstKind::CmovCmp {
            dst,
            lhs,
            rhs,
            cc,
            then_,
            else_,
            width,
            ..
        } => format!(
            "cmovcmp{}({}, {} {:?} {} ? {} : {})",
            width * 8,
            reg(*dst, locs),
            val(lhs, locs),
            cc,
            val(rhs, locs),
            val(then_, locs),
            val(else_, locs)
        ),
        MirInstKind::Select {
            dst,
            cond,
            then_,
            else_,
        } => format!(
            "select({}, {} ? {} : {})",
            reg(*dst, locs),
            reg(*cond, locs),
            val(then_, locs),
            val(else_, locs)
        ),
        MirInstKind::CallRaw {
            dst,
            direct,
            indirect,
            ret_ty,
            ..
        } => format!(
            "callraw({}, {:?}, {:?}, {:?})",
            dst.map(|d| reg(d, locs)).unwrap_or("_".into()),
            direct,
            indirect.map(|r| reg(r, locs)),
            ret_ty
        ),
        MirInstKind::Call {
            direct,
            indirect,
            args,
            clobbers,
            ..
        } => format!(
            "call({:?}, indirect={:?}, args={:?}, clobbers={})",
            direct,
            indirect.map(|r| reg(r, locs)),
            args,
            clobbers.len()
        ),
        MirInstKind::X87Bin { op, dst, lhs, rhs } => format!(
            "x87bin.{:?}({}, {}, {})",
            op,
            mem(dst.base, dst.index, dst.disp, locs),
            mem(lhs.base, lhs.index, lhs.disp, locs),
            mem(rhs.base, rhs.index, rhs.disp, locs)
        ),
        MirInstKind::X87Un { op, dst, src } => format!(
            "x87un.{:?}({}, {})",
            op,
            mem(dst.base, dst.index, dst.disp, locs),
            mem(src.base, src.index, src.disp, locs)
        ),
        MirInstKind::X87Cmp { dst, op, lhs, rhs } => format!(
            "x87cmp.{:?}({}, {} -> {})",
            op,
            mem(lhs.base, lhs.index, lhs.disp, locs),
            mem(rhs.base, rhs.index, rhs.disp, locs),
            reg(*dst, locs)
        ),
        MirInstKind::X87Cvt {
            kind,
            dst,
            src,
            scratch,
        } => format!(
            "x87cvt.{:?}({}, {}{})",
            kind,
            mem(src.base, src.index, src.disp, locs),
            mem(dst.base, dst.index, dst.disp, locs),
            scratch
                .as_ref()
                .map(|sc| format!(", {}", mem(sc.base, sc.index, sc.disp, locs)))
                .unwrap_or_default()
        ),
        MirInstKind::X87StoreSt0 { dst } => {
            format!("x87store_st0({})", mem(dst.base, dst.index, dst.disp, locs))
        },
        MirInstKind::AtomicRmw {
            op,
            dst,
            addr_slot,
            rhs_slot,
            width,
        } => format!(
            "atomicrmw.{:?}{}({}, addr{}, rhs{} -> {})",
            op,
            width * 8,
            reg(*dst, locs),
            addr_slot,
            rhs_slot,
            reg(*dst, locs)
        ),
        MirInstKind::AtomicCas {
            dst,
            addr_slot,
            expected_slot,
            desired_slot,
            width,
            bool_result,
        } => format!(
            "atomiccas{}{}({}, addr{}, exp{}, des{} -> {})",
            width * 8,
            if *bool_result { ".bool" } else { "" },
            reg(*dst, locs),
            addr_slot,
            expected_slot,
            desired_slot,
            reg(*dst, locs)
        ),
        MirInstKind::LabelAddr { dst, label } => {
            format!("label_addr({}, {})", reg(*dst, locs), label)
        },
        MirInstKind::InlineAsm(ia) => format!(
            "inlineasm({}, outs={}, ins={}, clobbers={})",
            ia.asm_str.replace('\n', "\\n"),
            ia.outputs.len(),
            ia.inputs.len(),
            ia.clobbers.len()
        ),
        MirInstKind::GsMem {
            op,
            dst,
            addr,
            src,
            width,
            ..
        } => format!(
            "gsmem.{:?}{}({}[{}], {})",
            op,
            width * 8,
            dst.map(|d| reg(d, locs)).unwrap_or("_".into()),
            reg(*addr, locs),
            src.as_ref().map(|v| val(v, locs)).unwrap_or("_".into())
        ),
        MirInstKind::X87Env { op, dst, mem: mopt } => format!(
            "x87env.{:?}({}, {})",
            op,
            dst.map(|d| reg(d, locs)).unwrap_or("_".into()),
            mopt.as_ref()
                .map(|m| mem(m.base, m.index, m.disp, locs))
                .unwrap_or("_".into())
        ),
        MirInstKind::StoreOutgoing {
            offset, src, width, ..
        } => {
            format!("store_out{}({:+}, {})", width * 8, offset, val(src, locs))
        },
        MirInstKind::SpillLoad {
            dst, slot, width, ..
        } => {
            format!("spill_load{}({}, slot{})", width * 8, reg(*dst, locs), slot)
        },
        MirInstKind::SpillStore { slot, src, width } => {
            format!("spill_store{}(slot{}, {})", width * 8, slot, val(src, locs))
        },
        MirInstKind::Nop => "nop".to_string(),
    }
}

fn fmt_term(t: &MirTerm, locs: Option<&[AllocLoc]>) -> String {
    match t {
        MirTerm::Jmp(b) => format!("jmp bb{}", b),
        MirTerm::Branch { cond, width, t, f } => {
            format!("br{} {}(bb{}, bb{})", width * 8, reg(*cond, locs), t, f)
        },
        MirTerm::Ret { val: Some(v), .. } => format!("ret {}", val(v, locs)),
        MirTerm::Ret { val: None, .. } => "ret".to_string(),
        MirTerm::Unreachable => "unreachable".to_string(),
        MirTerm::IndirectJump {
            target: _,
            mem: Some(m),
            targets,
        } => format!(
            "ijmp *[{}]({:?})",
            mem(m.base, m.index, m.disp, locs),
            targets
        ),
        MirTerm::IndirectJump { target, mem: None, targets } => {
            format!("ijmp {}({:?})", reg(*target, locs), targets)
        },
    }
}
