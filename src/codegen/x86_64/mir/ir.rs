// src/codegen/x86_64/mir/ir.rs - x86_64 MIR data model.
//
// MIR is a CFG of basic blocks over virtual registers.  It sits between the
// target-neutral SSA IR / AST front-end and the x86_64 encoder:
//
//   SSA Function (or AST) -> lower.rs -> MIR -> isel.rs -> regalloc.rs
//       -> frame.rs -> emit.rs
//
// The representation deliberately keeps machine-level facts (fixed ABI
// registers, stack slots, call clobbers and memory widths) explicit.  The
// register allocator can therefore treat physical registers as pre-coloured
// nodes and physical clobber definitions as ordinary interference edges.

use crate::ast::Type;
use crate::diagnostics::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RegClass {
    Gp,
    Xmm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PhysReg {
    pub class: RegClass,
    pub num: u8,
}

impl PhysReg {
    pub const fn gp(num: u8) -> Self {
        Self {
            class: RegClass::Gp,
            num,
        }
    }

    pub const fn xmm(num: u8) -> Self {
        Self {
            class: RegClass::Xmm,
            num,
        }
    }

    pub fn name(self) -> String {
        match self.class {
            RegClass::Gp => {
                const N: [&str; 16] = [
                    "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10",
                    "r11", "r12", "r13", "r14", "r15",
                ];
                format!("%{}", N.get(self.num as usize).copied().unwrap_or("?"))
            },
            RegClass::Xmm => format!("%xmm{}", self.num),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reg {
    Virt(u32),
    Phys(PhysReg),
}

impl Reg {
    pub fn virt(self) -> Option<u32> {
        match self {
            Reg::Virt(v) => Some(v),
            Reg::Phys(_) => None,
        }
    }

    pub fn phys(self) -> Option<PhysReg> {
        match self {
            Reg::Phys(p) => Some(p),
            Reg::Virt(_) => None,
        }
    }

    pub fn is_phys(self) -> bool {
        matches!(self, Reg::Phys(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Reg(Reg),
    Imm(i64),
}

impl Value {
    pub fn reg(&self) -> Option<Reg> {
        match self {
            Value::Reg(r) => Some(*r),
            Value::Imm(_) => None,
        }
    }
}

/// How a value was produced, when it is cheap enough to rematerialize at each
/// use instead of spilling it to the stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RematKind {
    Imm(i64),
    Sym { name: String, is_func: bool },
    FrameAddr { slot: u32, addend: i64 },
    Float { bits: u64, width: u8 },
}

#[derive(Clone, Debug)]
pub struct VRegInfo {
    pub class: RegClass,
    /// Storage width in bytes: 1/2/4/8 (GP) or 4/8 (XMM).
    pub width: u8,
    pub ty: Option<Type>,
    /// Original variable name for DWARF location facts.
    pub debug_name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StackSlot {
    pub size: i64,
    pub align: u64,
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AluOp {
    Add,
    Sub,
    And,
    Or,
    Xor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftOp {
    Shl,
    Shr,
    Sar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatAluOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cc {
    E,
    Ne,
    L,
    Le,
    G,
    Ge,
    B,
    Ae,
    A,
    Be,
    S,
    Ns,
    O,
    No,
    P,
    Np,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CvtType {
    pub width: u8,
    pub signed: bool,
    pub is_float: bool,
}

#[derive(Clone, Debug)]
pub enum MirInstKind {
    /// Register/value move.  `width` is the destination width; narrow moves
    /// preserve the low bits and are expected to have been canonicalised by a
    /// preceding Convert when extension matters.
    Mov {
        dst: Reg,
        src: Value,
        width: u8,
    },
    /// Address of a global, string or function symbol.
    AddrOf {
        dst: Reg,
        sym: String,
        is_func: bool,
    },
    /// Address of an anonymous string literal in `.rodata`.
    StringAddr {
        dst: Reg,
        data: Vec<u8>,
    },
    /// Address of a local stack object; resolved to a frame offset after RA.
    FrameAddr {
        dst: Reg,
        slot: u32,
        addend: i64,
    },
    /// Safe LEA selection: `dst = base + index*scale + disp` (no flags, wrapping
    /// `width` 4/8 arithmetic).  Used only for address formation and selected
    /// constant-multiply/shift/add shapes where flags are unobservable in MIR.
    Lea {
        dst: Reg,
        base: Reg,
        index: Option<(Reg, u8)>,
        disp: i64,
        width: u8,
    },
    /// Materialise a floating-point constant in an XMM register.
    FloatConst {
        dst: Reg,
        bits: u64,
        width: u8,
    },
    Load {
        dst: Reg,
        base: Reg,
        index: Option<(Reg, u8)>,
        disp: i64,
        width: u8,
        signed: bool,
    },
    Store {
        base: Reg,
        index: Option<(Reg, u8)>,
        disp: i64,
        src: Value,
        width: u8,
    },
    /// Two-address integer ALU: `dst = dst op src`.
    Alu {
        op: AluOp,
        dst: Reg,
        src: Value,
        width: u8,
    },
    /// In-place unary integer operation.
    Unary {
        op: UnaryOp,
        dst: Reg,
        width: u8,
    },
    /// Two-address integer multiply: `dst = dst * src`.
    Imul {
        dst: Reg,
        src: Value,
        width: u8,
    },
    Shift {
        op: ShiftOp,
        dst: Reg,
        count: Value,
        width: u8,
    },
    /// Signed/unsigned divide.  Dividend in `rax`, sign/zero extension in
    /// `rdx`, divisor in `divisor`; defines both `rax` and `rdx`.
    Div {
        signed: bool,
        width: u8,
        divisor: Reg,
    },
    SetRdxSign {
        width: u8,
    },
    /// Materialise a comparison result (0/1) into `dst`.
    CmpSet {
        dst: Reg,
        lhs: Value,
        rhs: Value,
        width: u8,
        signed: bool,
        is_float: bool,
        cc: Cc,
    },
    /// Two-address SSE scalar operation: `dst = dst op src`.
    FloatAlu {
        op: FloatAluOp,
        dst: Reg,
        src: Reg,
        width: u8,
    },
    /// Unary floating-point negate.
    FloatNeg {
        dst: Reg,
        width: u8,
    },
    Convert {
        dst: Reg,
        src: Value,
        from: CvtType,
        to: CvtType,
    },
    /// Conditional move with an explicit truthiness condition (0 = else).
    Cmov {
        dst: Reg,
        cond: Value,
        cond_width: u8,
        then_: Value,
        else_: Value,
        width: u8,
    },
    /// Fused compare + conditional move: `dst = cc(lhs, rhs) ? then_ : else_`.
    CmovCmp {
        dst: Reg,
        lhs: Value,
        rhs: Value,
        cmp_width: u8,
        signed: bool,
        cc: Cc,
        then_: Value,
        else_: Value,
        width: u8,
    },
    /// Conditional select lowered by isel into a small diamond CFG.
    Select {
        dst: Reg,
        cond: Reg,
        then_: Value,
        else_: Value,
    },
    /// High-level call before ABI lowering.  `isel.rs` expands this into
    /// argument moves, outgoing stack stores and a fixed-register `Call`.
    CallRaw {
        dst: Option<Reg>,
        direct: Option<String>,
        indirect: Option<Reg>,
        args: Vec<(Value, Type)>,
        ret_ty: Type,
        is_variadic: bool,
    },
    /// Indirect/direct call after ABI lowering.  Argument setup moves are
    /// explicit instructions preceding the call.
    Call {
        direct: Option<String>,
        indirect: Option<Reg>,
        /// Physical argument registers that are live at the call.  Their
        /// values are read before clobbers happen.
        args: Vec<PhysReg>,
        /// Outgoing stack argument bytes reserved at `[rsp + 0..]`.
        stack_bytes: i64,
        ret: Option<PhysReg>,
        clobbers: Vec<PhysReg>,
        /// Number of vector arguments for a variadic call (`%al`).
        sse_vararg_count: u8,
    },
    /// Store one outgoing stack argument relative to `%rsp`.
    StoreOutgoing {
        offset: i64,
        src: Value,
        width: u8,
        is_float: bool,
    },
    /// Spill slot access inserted after register allocation.  Frame layout
    /// assigns concrete `%r13`-relative offsets to the slot ids.
    SpillLoad {
        dst: Reg,
        slot: u32,
        width: u8,
        signed: bool,
    },
    SpillStore {
        slot: u32,
        src: Value,
        width: u8,
    },
    Nop,
}

#[derive(Clone, Debug)]
pub struct MirInst {
    pub kind: MirInstKind,
    pub span: Span,
    /// Set on definitions that can be recomputed cheaply instead of spilled.
    pub remat: Option<RematKind>,
    /// A compare whose result is consumed solely by the following branch can
    /// be emitted directly as `cmp; jcc` instead of materialising 0/1.
    pub branch_only: bool,
    /// Instructions lowered from one high-level call share this group id.
    /// The group (argument setup + call + return copy) is the per-call
    /// caller-saved live window used by the allocator and frame pass.
    pub call_group: Option<u32>,
}

impl MirInst {
    pub fn new(kind: MirInstKind, span: Span) -> Self {
        Self {
            kind,
            span,
            remat: None,
            branch_only: false,
            call_group: None,
        }
    }

    pub fn with_remat(mut self, r: RematKind) -> Self {
        self.remat = Some(r);
        self
    }

    pub fn with_call_group(mut self, group: u32) -> Self {
        self.call_group = Some(group);
        self
    }
}

#[derive(Clone, Debug)]
pub enum MirTerm {
    Jmp(u32),
    Branch {
        cond: Reg,
        width: u8,
        t: u32,
        f: u32,
    },
    Ret {
        val: Option<Value>,
        ret_ty: Type,
    },
    Unreachable,
}

#[derive(Clone, Debug)]
pub struct MirBlock {
    pub id: u32,
    pub name: String,
    pub label: String,
    pub insts: Vec<MirInst>,
    pub term: MirTerm,
}

impl MirBlock {
    pub fn new(id: u32, name: String, label: String) -> Self {
        Self {
            id,
            name,
            label,
            insts: Vec::new(),
            term: MirTerm::Unreachable,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MirFunction {
    pub name: String,
    pub ret_ty: Type,
    pub params: Vec<Type>,
    pub is_variadic: bool,
    pub is_noreturn: bool,
    pub blocks: Vec<MirBlock>,
    pub entry: u32,
    pub vregs: Vec<VRegInfo>,
    pub stack_slots: Vec<StackSlot>,
    /// User-visible locals/params for DWARF location emission.
    pub debug_slots: Vec<(String, Type, u32)>,
    pub debug_vars: Vec<(String, Type)>,
}

impl MirFunction {
    pub fn new(name: String, ret_ty: Type, params: Vec<Type>, is_variadic: bool) -> Self {
        Self {
            name,
            ret_ty,
            params,
            is_variadic,
            is_noreturn: false,
            blocks: Vec::new(),
            entry: 0,
            vregs: Vec::new(),
            stack_slots: Vec::new(),
            debug_slots: Vec::new(),
            debug_vars: Vec::new(),
        }
    }

    pub fn new_vreg(&mut self, class: RegClass, width: u8, ty: Option<Type>) -> Reg {
        let id = self.vregs.len() as u32;
        self.vregs.push(VRegInfo {
            class,
            width,
            ty,
            debug_name: None,
        });
        Reg::Virt(id)
    }

    pub fn vreg_class(&self, r: Reg) -> RegClass {
        match r {
            Reg::Virt(v) => self
                .vregs
                .get(v as usize)
                .map(|i| i.class)
                .unwrap_or(RegClass::Gp),
            Reg::Phys(p) => p.class,
        }
    }

    pub fn vreg_width(&self, r: Reg) -> u8 {
        match r {
            Reg::Virt(v) => self.vregs.get(v as usize).map(|i| i.width).unwrap_or(8),
            Reg::Phys(p) => p.class_width(),
        }
    }

    pub fn new_stack_slot(&mut self, size: i64, align: u64, name: Option<String>) -> u32 {
        let id = self.stack_slots.len() as u32;
        self.stack_slots.push(StackSlot { size, align, name });
        id
    }

    pub fn block_id_by_name(&self, name: &str) -> Option<u32> {
        self.blocks.iter().find(|b| b.name == name).map(|b| b.id)
    }

    pub fn block_mut(&mut self, id: u32) -> &mut MirBlock {
        &mut self.blocks[id as usize]
    }

    pub fn succs(&self, id: u32) -> Vec<u32> {
        match &self.blocks[id as usize].term {
            MirTerm::Jmp(t) => vec![*t],
            MirTerm::Branch { t, f, .. } => {
                let mut v = vec![*t];
                if f != t {
                    v.push(*f);
                }
                v
            },
            MirTerm::Ret { .. } | MirTerm::Unreachable => Vec::new(),
        }
    }
}

impl PhysReg {
    pub fn class_width(self) -> u8 {
        match self.class {
            RegClass::Gp => 8,
            RegClass::Xmm => 8,
        }
    }
}

/// The allocatable GP register pool.  `%rsp` and `%r13` (the frame base) are
/// reserved; `%rbp` is part of the unified pool unless a frame pointer is
/// requested.  All caller-saved registers are included; values live across a
/// call window either avoid them or get saved/restored around that window.
pub fn gp_alloc_pool(frame_pointer: bool) -> Vec<u8> {
    // %r10/%r11 are reserved as post-RA spill/reload scratch registers.  They
    // are caller-saved, so a scratch live range inside one lowered instruction
    // never needs a prologue save and never crosses a call.
    let mut v = vec![0u8, 1, 2, 3, 6, 7, 8, 9, 12, 14, 15];
    if !frame_pointer {
        v.push(5); // %rbp enters the unified allocation pool
    }
    v.sort_unstable();
    v
}

/// XMM0-7 are allocatable.  Keeping the pool below 8 lets every scalar SSE
/// constant/load use the compact 8-byte RIP-relative encodings.  XMM6/XMM7
/// are reserved as post-RA spill/reload scratches.
pub fn xmm_alloc_pool() -> Vec<u8> {
    (0..6).collect()
}

/// Physical registers clobbered by a SysV AMD64 call.
/// SysV AMD64 callee-saved GP registers (including `%rbp`, which is either a
/// frame pointer or an ordinary callee-saved allocatable register).
pub fn is_callee_saved_gp(num: u8) -> bool {
    matches!(num, 3 | 5 | 12 | 13 | 14 | 15)
}

/// Registers the ABI lets a callee clobber.  Every XMM register is
/// caller-saved; GP caller-saved registers are everything not callee-saved.
pub fn is_caller_saved_phys(p: PhysReg) -> bool {
    match p.class {
        RegClass::Xmm => true,
        RegClass::Gp => !is_callee_saved_gp(p.num) && p.num != 4,
    }
}

pub fn call_clobber_phys() -> Vec<PhysReg> {
    let mut v = vec![
        PhysReg::gp(0), // rax
        PhysReg::gp(1), // rcx
        PhysReg::gp(2), // rdx
        PhysReg::gp(6), // rsi
        PhysReg::gp(7), // rdi
        PhysReg::gp(8),
        PhysReg::gp(9),
        PhysReg::gp(10),
        PhysReg::gp(11),
    ];
    for i in 0..16u8 {
        v.push(PhysReg::xmm(i));
    }
    v
}

pub fn gp_arg_regs() -> [u8; 6] {
    [7, 6, 2, 1, 8, 9]
}

/// Compare condition code for ordered/unsigned/signed predicates.
pub fn cc_for_cmp(is_float: bool, signed: bool, cc: Cc) -> Cc {
    if is_float {
        // `ucomiss/ucomisd` sets CF/ZF/PF like unsigned compare, but NaN makes
        // ZF=PF=CF=1.  Direct mapping is handled in emit.rs because unordered
        // results need parity checks; this helper is only the ordered mapping.
        return cc;
    }
    if signed {
        cc
    } else {
        match cc {
            Cc::L => Cc::B,
            Cc::Le => Cc::Be,
            Cc::G => Cc::A,
            Cc::Ge => Cc::Ae,
            other => other,
        }
    }
}
