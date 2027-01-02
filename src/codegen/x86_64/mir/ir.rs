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
use crate::symbol::Sym;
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

/// Explicit register width / sub-register class.  x86-64 writes to a 32-bit
/// GP register zero-extend into the full 64-bit register, while 8/16-bit
/// writes preserve the upper bits; making the class explicit lets later
/// passes reason about partial definitions instead of treating every GP value
/// as an opaque 64-bit colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RegWidthClass {
    Gp8,
    Gp16,
    Gp32,
    Gp64,
    Xmm32,
    Xmm64,
}

impl RegWidthClass {
    pub fn from_class_width(class: RegClass, width: u8) -> Self {
        match class {
            RegClass::Gp => match width {
                1 => Self::Gp8,
                2 => Self::Gp16,
                4 => Self::Gp32,
                _ => Self::Gp64,
            },
            RegClass::Xmm => {
                if width == 4 {
                    Self::Xmm32
                } else {
                    Self::Xmm64
                }
            },
        }
    }

    pub fn width(self) -> u8 {
        match self {
            Self::Gp8 => 1,
            Self::Gp16 => 2,
            Self::Gp32 | Self::Xmm32 => 4,
            Self::Gp64 | Self::Xmm64 => 8,
        }
    }

    pub fn is_gp(self) -> bool {
        matches!(self, Self::Gp8 | Self::Gp16 | Self::Gp32 | Self::Gp64)
    }

    /// x86-64: a 32-bit GP write clears the high 32 bits (full-width def).
    pub fn zero_extends_32(self) -> bool {
        matches!(self, Self::Gp32)
    }
}

/// EFLAGS is a synthetic physical register with implicit def/use edges.  It
/// is deliberately not part of `Reg` allocation; the descriptor table below
/// exposes its liveness to machine passes without letting the colouring pass
/// treat it as a general-purpose vreg.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Eflags;

/// Lightweight operand modifiers carried by every MIR instruction.  The
/// allocator and machine passes read these instead of re-deriving them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OperandFlags {
    /// Destination overlaps a use that is read after the write would be
    /// visible (e.g. x86 division's implicit %rdx), or an ABI constraint
    /// that must be treated as early-clobbering.
    pub early_clobber: bool,
    /// Two-address tied definition (`dst` is also the first source operand).
    pub tied_def: bool,
    /// The source value dies at this instruction.
    pub killed: bool,
    /// The instruction's result is dead and removable when side-effect free.
    pub dead: bool,
    /// Fixed-register / flags semantics are implicit in the encoding.
    pub implicit: bool,
    /// For a width-2 `Bswap`: the emitter may omit the trailing `movzwl`
    /// because the destination's upper bits are already known zero.
    pub narrow_upper_zero: bool,
}

/// Memory operand shared by loads, stores and fused memory-form ALU/compare
/// instructions: `[base + index*scale + disp]`, width in bytes and signedness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemOperand {
    pub base: Reg,
    pub index: Option<(Reg, u8)>,
    pub disp: i64,
    pub width: u8,
    pub signed: bool,
    /// Symbol address folded into the memory operand: `[sym + disp]`,
    /// emitted RIP-relative (`sym+disp(%rip)`, R_X86_64_PC32) unless an
    /// index register is present — x86-64 has no `sym(%rip,%index,scale)`
    /// encoding, so indexed forms use the absolute SIB (R_X86_64_32S).
    /// When set, `base` is ignored by liveness and emission.
    pub sym: Option<Sym>,
}

impl MemOperand {
    pub fn new(base: Reg, index: Option<(Reg, u8)>, disp: i64, width: u8, signed: bool) -> Self {
        Self {
            base,
            index,
            disp,
            width,
            signed,
            sym: None,
        }
    }

    pub fn has_sym(&self) -> bool {
        self.sym.is_some()
    }

    pub fn regs(&self) -> Vec<Reg> {
        let mut v = Vec::new();
        if self.sym.is_none() {
            v.push(self.base);
        }
        if let Some((r, _)) = self.index {
            v.push(r);
        }
        v
    }

    pub fn map_regs(&mut self, f: &mut dyn FnMut(&mut Reg)) {
        if self.sym.is_none() {
            f(&mut self.base);
        }
        if let Some((r, _)) = self.index.as_mut() {
            f(r);
        }
    }
}

/// Explicit EFLAGS / memory effect metadata used by verifier / machine passes.
/// Having one descriptor keeps GVN, frame forwarding, DCE and isel from
/// independently guessing which instructions may read, write or reorder
/// memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlagEffect {
    pub reads_eflags: bool,
    pub writes_eflags: bool,
    pub may_trap: bool,
    pub side_effect: bool,
    /// Instruction reads program memory (including stack/spill slots).
    pub reads_memory: bool,
    /// Instruction writes program memory (including stack/spill slots).
    pub writes_memory: bool,
    /// Memory access acts as an ordering barrier (call, fence, volatile,
    /// atomic, inline asm).  Optimisation passes must not move other memory
    /// operations across it.
    pub memory_barrier: bool,
    /// Pure (no memory/volatile/flag side effects) and safe to DCE when all
    /// defined values are dead.
    pub pure: bool,
}

impl FlagEffect {
    pub const NONE: Self = Self {
        reads_eflags: false,
        writes_eflags: false,
        may_trap: false,
        side_effect: false,
        reads_memory: false,
        writes_memory: false,
        memory_barrier: false,
        pure: true,
    };
}

/// Physical-register call clobber mask (bit N = register N).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallRegMask {
    pub gp: u16,
    pub xmm: u16,
}

impl CallRegMask {
    pub fn contains(&self, p: PhysReg) -> bool {
        match p.class {
            RegClass::Gp => p.num < 16 && (self.gp & (1u16 << p.num)) != 0,
            RegClass::Xmm => p.num < 16 && (self.xmm & (1u16 << p.num)) != 0,
        }
    }

    pub fn insert(&mut self, p: PhysReg) {
        match p.class {
            RegClass::Gp if p.num < 16 => self.gp |= 1u16 << p.num,
            RegClass::Xmm if p.num < 16 => self.xmm |= 1u16 << p.num,
            _ => {},
        }
    }

    pub fn from_clobbers(clobbers: &[PhysReg]) -> Self {
        let mut m = Self::default();
        for &p in clobbers {
            m.insert(p);
        }
        m
    }
}

/// Frame / ABI metadata attached after the frame pass.  It is explicit on
/// `MirFunction` so printers, verifiers and future call lowering recipes share
/// one source of truth for callee-saved sets and stack-object classes.
#[derive(Clone, Debug, Default)]
pub struct FrameInfo {
    pub has_calls: bool,
    pub uses_frame_pointer: bool,
    pub stack_align: u64,
    pub call_count: usize,
    pub callee_saved: Vec<PhysReg>,
    pub stack_objects: Vec<(u32, StackObjectKind, i64, u64)>,
    pub call_masks: std::collections::BTreeMap<u32, CallRegMask>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StackObjectKind {
    Spill,
    Local,
    Incoming,
    Fixed,
    Byval,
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    /// Explicit width/sub-register class derived from class+width.
    pub reg_class: RegWidthClass,
    pub ty: Option<Type>,
    /// Original variable name for DWARF location facts.
    pub debug_name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StackSlot {
    pub size: i64,
    pub align: u64,
    pub name: Option<String>,
    pub kind: StackObjectKind,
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
pub enum OverflowOpKind {
    Add,
    Sub,
    Mul,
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
    And,
    Xor,
    Sqrt,
    Min,
    Max,
    // Packed SSE2 vector operations (128-bit XMM operands).
    PaddB,
    PaddW,
    PaddD,
    PaddQ,
    PsubB,
    PsubW,
    PsubD,
    PsubQ,
    Pmullw,
    Pand,
    Por,
    Pxor,
    AddPs,
    SubPs,
    MulPs,
    DivPs,
    AddPd,
    SubPd,
    MulPd,
    DivPd,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CvtType {
    pub width: u8,
    pub signed: bool,
    pub is_float: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X87BinKind {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X87UnKind {
    Neg,
    Abs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X87CmpKind {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineAsmKind {
    Gp,
    Xmm,
    X87,
    Mem,
    Imm,
    Cc,
}

#[derive(Clone, Debug)]
pub struct InlineAsmOperand {
    pub constraint: String,
    pub name: Option<String>,
    pub kind: InlineAsmKind,
    pub slot: u32,
    pub init_slot: Option<u32>,
    pub init_addr_slot: Option<u32>,
    pub imm: Option<String>,
    /// Static RIP-relative address (`symbol + offset`) for memory operands.
    pub mem_addr: Option<(String, i64)>,
    pub width: u8,
    pub is_float: bool,
    pub signed: bool,
    pub is_output: bool,
}

#[derive(Clone, Debug)]
pub struct MirInlineAsm {
    pub asm_str: String,
    pub outputs: Vec<InlineAsmOperand>,
    pub inputs: Vec<InlineAsmOperand>,
    pub clobbers: Vec<String>,
    /// (source label name, asm symbol) for asm goto.
    pub goto_labels: Vec<(String, String)>,
    pub volatile: bool,
    pub frame_base: u8,
    pub src_line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GsMemOp {
    Load,
    Store,
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomicRmwOp {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Nand,
    Xchg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X87EnvOp {
    StMxcsr,
    LdMxcsr,
    Fnclex,
    Fwait,
    FnstswAx,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X87CvtKind {
    FromF32,
    FromF64,
    FromI64,
    FromU64,
    ToF32,
    ToF64,
    ToI64,
    ToU64,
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
        /// C `volatile` access: must not be CSE'd, forwarded, fused or
        /// removed; it also acts as an ordering barrier for memory passes.
        volatile: bool,
    },
    Store {
        base: Reg,
        index: Option<(Reg, u8)>,
        disp: i64,
        src: Value,
        width: u8,
        /// C `volatile` access (see `Load::volatile`).
        volatile: bool,
    },
    /// Symbol load: `dst = [sym + disp]` (RIP-relative, R_X86_64_PC32) or,
    /// when `index` is present, `[sym + index*scale + disp]` (absolute SIB,
    /// R_X86_64_32S).
    LoadSym {
        dst: Reg,
        sym: String,
        index: Option<(Reg, u8)>,
        disp: i64,
        width: u8,
        signed: bool,
        volatile: bool,
    },
    /// Symbol store: `[sym + disp] = src` (RIP-relative) or indexed absolute
    /// SIB when `index` is present.
    StoreSym {
        sym: String,
        index: Option<(Reg, u8)>,
        disp: i64,
        src: Value,
        width: u8,
        volatile: bool,
    },
    /// Symbol address formation: `dst = sym + disp` (RIP-relative LEA) or
    /// indexed absolute SIB `sym + index*scale + disp` (R_X86_64_32S).
    LeaSym {
        dst: Reg,
        sym: String,
        index: Option<(Reg, u8)>,
        disp: i64,
        width: u8,
    },
    /// Fused load+ALU memory form: `dst = dst op [mem]` (x86 `alu r, r/m`).
    AluMem {
        op: AluOp,
        dst: Reg,
        mem: MemOperand,
    },
    /// Fused memory read-modify-write: `[mem] = [mem] op src`
    /// (x86 `alu r/m, r/imm`).  `mem.width` is the access width.
    MemAlu {
        op: AluOp,
        mem: MemOperand,
        src: Value,
    },
    /// Fused load+compare+setcc memory form: `dst = cc(lhs, [mem])`.
    CmpSetMem {
        dst: Reg,
        lhs: Value,
        mem: MemOperand,
        width: u8,
        signed: bool,
        cc: Cc,
    },
    /// Fused load+conditional-move memory form: `dst = cond ? [mem] : else_`.
    CmovMem {
        dst: Reg,
        cond: Value,
        cond_width: u8,
        mem: MemOperand,
        else_: Value,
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
    /// Unsigned 64x64 -> 128 multiply (`mul`): `%rax * b` -> `%rdx:%rax`.
    ///
    /// A separate opcode from `Div` even though both use the fixed
    /// accumulator pair: `mul` cannot fault, its `%rdx` half is the value the
    /// lowering wants rather than a remainder, and the operand it reads is the
    /// *current* `%rax` (the dividend must be moved there first).  Keeping the
    /// two distinct is what lets the verifier, the sink-safety tables and a
    /// reviewer tell a widening multiply from a division.
    MulWide {
        b: Reg,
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
    /// Byte swap of a general-purpose register (width 2/4/8).
    Bswap {
        dst: Reg,
        width: u8,
    },
    /// Full memory barrier (`mfence`) for atomic builtins with seq_cst order.
    Fence,
    /// `__builtin_prefetch(addr, rw, locality)` hint.
    Prefetch {
        base: Reg,
        write: bool,
        locality: u8,
    },
    /// `ud2` / `int3` trap instruction (`__builtin_trap` / `debugtrap`).
    Trap {
        int3: bool,
    },
    /// Two-address bit scan (`bsr`/`bsf`) into `dst`.
    BitScan {
        leading: bool,
        dst: Reg,
        width: u8,
    },
    /// Arithmetic with overflow flag, writing both result and overflow boolean.
    OverflowOp {
        op: OverflowOpKind,
        result: Reg,
        overflow: Reg,
        lhs: Value,
        rhs: Value,
        width: u8,
        signed: bool,
    },
    /// Unary floating-point absolute value (clear sign bit).
    FloatAbs {
        dst: Reg,
        width: u8,
    },
    /// SSE scalar rounding: mode 1=floor, 2=ceil, 3=trunc.
    FloatRound {
        dst: Reg,
        width: u8,
        mode: u8,
    },
    Convert {
        dst: Reg,
        src: Value,
        from: CvtType,
        to: CvtType,
    },
    /// x87 memory-to-memory long double binary arithmetic.
    X87Bin {
        op: X87BinKind,
        dst: MemOperand,
        lhs: MemOperand,
        rhs: MemOperand,
    },
    /// x87 long double unary operations.
    X87Un {
        op: X87UnKind,
        dst: MemOperand,
        src: MemOperand,
    },
    /// x87 long double comparison producing a 0/1 GP result.
    X87Cmp {
        dst: Reg,
        op: X87CmpKind,
        lhs: MemOperand,
        rhs: MemOperand,
    },
    /// x87 scalar <-> long double conversion through memory.
    X87Cvt {
        kind: X87CvtKind,
        dst: MemOperand,
        src: MemOperand,
        scratch: Option<MemOperand>,
    },
    /// Store the x87 st(0) result of a call into a long double slot.
    X87StoreSt0 {
        dst: MemOperand,
    },
    /// x87/SSE floating-point environment operation.
    X87Env {
        op: X87EnvOp,
        dst: Option<Reg>,
        mem: Option<MemOperand>,
    },
    /// Atomic read-modify-write through a pointer stored in `addr_slot` using
    /// the rhs value in `rhs_slot`; `dst` receives the old value.
    AtomicRmw {
        op: AtomicRmwOp,
        dst: Reg,
        addr_slot: u32,
        rhs_slot: u32,
        width: u8,
    },
    /// Atomic compare-and-swap through `addr_slot` with expected/desired
    /// values in stack slots.  `dst` receives the old value or success bool.
    AtomicCas {
        dst: Reg,
        addr_slot: u32,
        expected_slot: u32,
        desired_slot: u32,
        width: u8,
        bool_result: bool,
    },
    /// Inline assembly block with pre-staged operand slots.
    InlineAsm(Box<MirInlineAsm>),
    /// Address of a source-level label alias (`.Ll_<func>_.<label>`).
    LabelAddr {
        dst: Reg,
        label: String,
    },
    /// Segment-prefixed per-CPU memory access (`%gs:[addr]`).
    GsMem {
        op: GsMemOp,
        dst: Option<Reg>,
        addr: Reg,
        src: Option<Value>,
        width: u8,
        signed: bool,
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
    /// Operand/encoding modifiers shared with regalloc and machine passes.
    pub flags: OperandFlags,
    /// Set on definitions that can be recomputed cheaply instead of spilled.
    pub remat: Option<RematKind>,
    /// A compare whose result is consumed solely by the following branch can
    /// be emitted directly as `cmp; jcc` instead of materialising 0/1.
    pub branch_only: bool,
    /// Call is the last operation before returning and the frame pass has
    /// verified it can be emitted as a tail jump without needing a frame.
    pub tail_call: bool,
    /// Instructions lowered from one high-level call share this group id.
    /// The group (argument setup + call + return copy) is the per-call
    /// caller-saved live window used by the allocator and frame pass.
    pub call_group: Option<u32>,
    /// Policy marker on `Select`: keep the diamond-CFG lowering even when the
    /// operands would allow a branchless `Cmov` (the if-conversion whitelist
    /// rejected the original conditional expression).
    pub keep_diamond: bool,
    /// Copy emitted by SSA phi-edge lowering.  The allocator coalesces and
    /// biases these moves ahead of ordinary copies because every iteration of
    /// the surrounding loop/edge pays for them.
    pub phi_copy: bool,
}

impl MirInst {
    pub fn new(kind: MirInstKind, span: Span) -> Self {
        Self {
            kind,
            span,
            flags: OperandFlags::default(),
            remat: None,
            branch_only: false,
            tail_call: false,
            call_group: None,
            keep_diamond: false,
            phi_copy: false,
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

    pub fn with_flags(mut self, flags: OperandFlags) -> Self {
        self.flags = flags;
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
    /// Indirect jump (`jmp *reg`, e.g. computed-goto dispatch).  `targets` is
    /// the conservative successor set used for liveness/layout/verification.
    ///
    /// `mem` is set by the post-RA `fold_indirect_jump_loads` peephole: the
    /// jump target is loaded from that memory operand by the branch itself
    /// (`jmp *[mem]`), which is what a computed-goto table lookup costs in
    /// gcc.  It is only ever set after register allocation, so the register
    /// pipelines below never see it; `target` remains the register the value
    /// *would* have lived in and is unused for emission then.
    IndirectJump {
        target: Reg,
        mem: Option<MemOperand>,
        targets: Vec<u32>,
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
    pub is_naked: bool,
    /// PGO function-level hints propagated from the AST.
    pub is_hot: bool,
    pub is_cold: bool,
    pub blocks: Vec<MirBlock>,
    pub entry: u32,
    pub vregs: Vec<VRegInfo>,
    pub stack_slots: Vec<StackSlot>,
    /// User-visible locals/params for DWARF location emission.
    pub debug_slots: Vec<(String, Type, u32)>,
    pub debug_vars: Vec<(String, Type)>,
    /// Direct callees proven not to write memory in this TU (shared across all
    /// functions in the TU).  Read-only calls preserve load-CSE/alias facts.
    pub no_write_calls: std::sync::Arc<crate::common::fast_hash::FastSet<String>>,
    /// Diagnostics produced while lowering (moved into Codegen after lowering).
    pub diagnostics: Vec<crate::diagnostics::Diagnostic>,
    /// Populated by the frame pass (callee-saved set, stack objects, call mask facts).
    pub frame_info: Option<FrameInfo>,
}

impl MirFunction {
    pub fn new(name: String, ret_ty: Type, params: Vec<Type>, is_variadic: bool) -> Self {
        Self {
            name,
            ret_ty,
            params,
            is_variadic,
            is_noreturn: false,
            is_naked: false,
            is_hot: false,
            is_cold: false,
            blocks: Vec::new(),
            entry: 0,
            vregs: Vec::new(),
            stack_slots: Vec::new(),
            debug_slots: Vec::new(),
            debug_vars: Vec::new(),
            no_write_calls: std::sync::Arc::new(Default::default()),
            diagnostics: Vec::new(),
            frame_info: None,
        }
    }

    pub fn new_vreg(&mut self, class: RegClass, width: u8, ty: Option<Type>) -> Reg {
        let id = self.vregs.len() as u32;
        self.vregs.push(VRegInfo {
            class,
            width,
            reg_class: RegWidthClass::from_class_width(class, width),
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

    pub fn vreg_regclass(&self, r: Reg) -> RegWidthClass {
        match r {
            Reg::Virt(v) => self
                .vregs
                .get(v as usize)
                .map(|i| i.reg_class)
                .unwrap_or(RegWidthClass::Gp64),
            Reg::Phys(p) => RegWidthClass::from_class_width(p.class, p.class_width()),
        }
    }

    pub fn new_stack_slot(&mut self, size: i64, align: u64, name: Option<String>) -> u32 {
        self.new_stack_slot_kind(size, align, name, StackObjectKind::Local)
    }

    pub fn new_stack_slot_kind(
        &mut self,
        size: i64,
        align: u64,
        name: Option<String>,
        kind: StackObjectKind,
    ) -> u32 {
        let id = self.stack_slots.len() as u32;
        self.stack_slots.push(StackSlot {
            size,
            align,
            name,
            kind,
        });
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
            MirTerm::IndirectJump { targets, .. } => targets.clone(),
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

    pub fn reg_class_width(self, width: u8) -> RegWidthClass {
        RegWidthClass::from_class_width(self.class, width)
    }
}

/// Switch for rsp-relative MIR frames (frees `%r13` into the callee-saved
/// allocatable pool).  Opt-in via `DCC_MIR_RSP_FRAME=1/on/true/yes`; the
/// default uses the `%r13` frame base, which avoids a SIB byte on every frame
/// access and measured smaller/faster on SQLite `-O2`.
pub(crate) fn rsp_frame_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        // `%rsp`-relative frames free `%r13` for allocation at the cost of a
        // SIB byte on frame accesses.  Runtime A/B on SQLite -O2: 5.815s ->
        // 5.620s (-3.4%) for +16 KB text, because the extra callee-saved
        // register removes hot spill/reload traffic.  Default on; opt out
        // with DCC_MIR_RSP_FRAME=0 for legacy %r13 frames/A-B.
        !matches!(
            std::env::var("DCC_MIR_RSP_FRAME").as_deref(),
            Ok("0") | Ok("off") | Ok("false") | Ok("no")
        )
    })
}

/// Register number used as the frame-address base in lowered MIR: `%rsp` in
/// opt-in rsp-frame mode (with no frame pointer), otherwise the legacy `%r13`.
pub(crate) fn frame_base_gp_num(frame_pointer: bool) -> u8 {
    if !frame_pointer && rsp_frame_enabled() {
        4
    } else {
        13
    }
}

/// The allocatable GP register pool.  `%rsp` and the frame base (legacy
/// `%r13`) are reserved; `%rbp` is part of the unified pool unless a frame
/// pointer is requested.  All caller-saved registers are included; values live
/// across a call window either avoid them or get saved/restored around that
/// window.
/// Reserved encoder scratch register.  It is deliberately outside the
/// allocatable GP pool; passes must consult `is_encoder_scratch_phys` instead
/// of hard-coding `10` and silently relying on emitter internals.
pub const ENCODER_SCRATCH_GP: u8 = 10;

/// Whether a physical GP register is owned by the encoder as a hidden scratch.
pub fn is_encoder_scratch_phys(p: PhysReg) -> bool {
    p.class == RegClass::Gp && p.num == ENCODER_SCRATCH_GP
}

pub fn gp_alloc_pool(frame_pointer: bool) -> Vec<u8> {
    // %r10 stays reserved for the few encoder-internal scratch uses (unsigned
    // int-to-float conversion, large cmp immediates, cmov materialisation);
    // %r11 is an ordinary allocatable caller-saved register and post-RA
    // scratch stealing handles any live value assigned to it.
    let mut v = vec![0u8, 1, 2, 3, 6, 7, 8, 9, 11, 12, 14, 15];
    if !frame_pointer {
        v.push(5); // %rbp enters the unified allocation pool
        if rsp_frame_enabled() {
            v.push(13); // r13 is no longer needed as the frame base
        }
    }
    v.sort_unstable();
    v
}

/// XMM0-7 are allocatable.  Keeping the pool below 8 lets every scalar SSE
/// constant/load use the compact 8-byte RIP-relative encodings.  XMM6/XMM7
/// are reserved as post-RA spill/reload scratches.
pub fn xmm_alloc_pool() -> Vec<u8> {
    (0..8).collect()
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

fn asm_fixed_gp_constraint(raw: &str) -> Option<u8> {
    if raw.contains('{') || raw.contains('[') {
        return None;
    }
    let core = raw.trim_start_matches(['=', '+', '&', '%']);
    if core.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let letters: Vec<char> = core.chars().filter(|c| c.is_ascii_alphabetic()).collect();
    if letters.iter().any(|c| matches!(c, 'r' | 'R' | 'g')) {
        return None;
    }
    if letters.contains(&'a') {
        Some(0)
    } else if letters.contains(&'b') {
        Some(3)
    } else if letters.contains(&'c') {
        Some(1)
    } else if letters.contains(&'d') {
        Some(2)
    } else if letters.contains(&'S') {
        Some(6)
    } else if letters.contains(&'D') {
        Some(7)
    } else {
        None
    }
}

/// Physical registers an inline asm instruction may clobber.
///
/// The emitter picks registers only from the declared operand constraints and
/// clobber list; modelling an unconditional "all registers" clobber made every
/// loop-carried value interfere with the entire register file whenever a
/// function contained any inline asm.
pub(crate) fn inline_asm_clobbers(ia: &MirInlineAsm) -> Vec<PhysReg> {
    static FALLBACK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *FALLBACK.get_or_init(|| std::env::var("DCC_MIR_ASM_CLOBBER").as_deref() == Ok("0")) {
        let mut all = Vec::new();
        for n in 0..16u8 {
            if n != 4 && n != ia.frame_base {
                all.push(PhysReg::gp(n));
            }
            all.push(PhysReg::xmm(n));
        }
        return all;
    }
    let (clob_gp, clob_xmm, _) =
        crate::codegen::x86_64::Codegen::parse_clobber_registers(&ia.clobbers);
    let mut out: Vec<PhysReg> = Vec::new();
    for g in clob_gp {
        out.push(PhysReg::gp(g));
    }
    for x in clob_xmm {
        out.push(PhysReg::xmm(x));
    }
    let mut all_gp = false;
    let mut all_xmm = false;
    let mut add_gp = |r: u8| {
        let p = PhysReg::gp(r);
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for op in ia.outputs.iter().chain(ia.inputs.iter()) {
        match op.kind {
            InlineAsmKind::Gp => {
                let raw = op.constraint.trim();
                let core = raw.trim_start_matches(['=', '+', '&', '%']);
                if core.starts_with('[') {
                    all_gp = true;
                } else if core.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    // Matching constraint reuses the matched output register;
                    // that output already contributes its fix/clobber below.
                } else if let Some(r) = asm_fixed_gp_constraint(raw) {
                    if r != 4 && r != ia.frame_base {
                        add_gp(r);
                    }
                } else {
                    all_gp = true;
                }
            },
            InlineAsmKind::Xmm => all_xmm = true,
            InlineAsmKind::Mem if op.mem_addr.is_none() => all_gp = true,
            _ => {},
        }
    }
    if all_gp {
        for n in 0..16u8 {
            if n != 4 && n != ia.frame_base {
                add_gp(n);
            }
        }
    }
    if all_xmm {
        for n in 0..16u8 {
            let p = PhysReg::xmm(n);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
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

impl MirInstKind {
    /// Memory description shared by load/store/fused memory forms.
    pub fn mem_operand(&self) -> Option<MemOperand> {
        match self {
            MirInstKind::Load {
                base,
                index,
                disp,
                width,
                signed,
                ..
            } => Some(MemOperand::new(*base, *index, *disp, *width, *signed)),
            MirInstKind::Store {
                base,
                index,
                disp,
                width,
                ..
            } => Some(MemOperand::new(*base, *index, *disp, *width, false)),
            MirInstKind::AluMem { mem, .. }
            | MirInstKind::MemAlu { mem, .. }
            | MirInstKind::CmpSetMem { mem, .. }
            | MirInstKind::CmovMem { mem, .. } => Some(*mem),
            _ => None,
        }
    }

    pub fn call_regmask(&self) -> Option<CallRegMask> {
        match self {
            MirInstKind::Call { clobbers, .. } => Some(CallRegMask::from_clobbers(clobbers)),
            _ => None,
        }
    }

    /// Whether this instruction is a volatile memory access.
    pub fn is_volatile_mem(&self) -> bool {
        matches!(
            self,
            MirInstKind::Load { volatile: true, .. }
                | MirInstKind::Store { volatile: true, .. }
                | MirInstKind::LoadSym { volatile: true, .. }
                | MirInstKind::StoreSym { volatile: true, .. }
        )
    }

    /// Unified EFLAGS/implicit-register effect table.  Kept as a standalone
    /// accessor so verifier, printer and machine passes agree on flag semantics.
    pub fn flag_effect(&self) -> FlagEffect {
        use MirInstKind::*;
        let writes_eflags = matches!(
            self,
            CmpSet { .. }
                | CmpSetMem { .. }
                | CmovCmp { .. }
                | OverflowOp { .. }
                | Imul { .. }
                | Unary { .. }
                | Shift { .. }
                | Bswap { .. }
                | BitScan { .. }
                | Div { .. }
                | MulWide { .. }
                | SetRdxSign { .. }
                | CallRaw { .. }
                | Call { .. }
                | X87Cmp { .. }
                | InlineAsm(..)
        );
        let side_effect = matches!(
            self,
            Store { .. }
                | StoreSym { .. }
                | MemAlu { .. }
                | StoreOutgoing { .. }
                | SpillStore { .. }
                | Fence
                | Prefetch { .. }
                | Trap { .. }
                | Div { .. }
                | CallRaw { .. }
                | Call { .. }
                | Load { .. }
                | LoadSym { .. }
                | SpillLoad { .. }
                | X87Bin { .. }
                | X87Un { .. }
                | X87Cmp { .. }
                | X87Cvt { .. }
                | X87StoreSt0 { .. }
                | X87Env { .. }
                | AtomicRmw { .. }
                | AtomicCas { .. }
                | GsMem { .. }
                | LabelAddr { .. }
                | InlineAsm(..)
        );
        let pure = matches!(
            self,
            Mov { .. }
                | AddrOf { .. }
                | StringAddr { .. }
                | FrameAddr { .. }
                | Lea { .. }
                | LeaSym { .. }
                | FloatConst { .. }
                | Alu { .. }
                | AluMem { .. }
                | Unary { .. }
                | Imul { .. }
                | Shift { .. }
                | CmpSet { .. }                | CmpSetMem { .. }
                | CmovMem { .. }
                | FloatAlu { .. }
                | FloatNeg { .. }
                | Bswap { .. }
                | BitScan { .. }
                | OverflowOp { .. }
                | FloatAbs { .. }
                | FloatRound { .. }
                | Convert { .. }
                | Cmov { .. }
                | CmovCmp { .. }
                | Select { .. }
                | Nop
        );
        let reads_memory = matches!(
            self,
            Load { .. }
                | LoadSym { .. }
                | AluMem { .. }
                | MemAlu { .. }
                | CmpSetMem { .. }
                | CmovMem { .. }
                | CallRaw { .. }
                | Call { .. }
                | X87Bin { .. }
                | X87Un { .. }
                | X87Cmp { .. }
                | X87Cvt { .. }
                | X87Env { .. }
                | AtomicRmw { .. }
                | AtomicCas { .. }
                | InlineAsm(..)
                | GsMem { .. }
                | SpillLoad { .. }
                | Prefetch { .. }
        );
        let writes_memory = matches!(
            self,
            Store { .. }
                | StoreSym { .. }
                | MemAlu { .. }
                | CallRaw { .. }
                | Call { .. }
                | StoreOutgoing { .. }
                | SpillStore { .. }
                | X87Bin { .. }
                | X87Un { .. }
                | X87Cvt { .. }
                | X87StoreSt0 { .. }
                | X87Env { .. }
                | AtomicRmw { .. }
                | AtomicCas { .. }
                | InlineAsm(..)
                | GsMem { .. }
        );
        let memory_barrier =
            matches!(
                self,
                CallRaw { .. }
                    | Call { .. }
                    | Fence
                    | AtomicRmw { .. }
                    | AtomicCas { .. }
                    | InlineAsm(..)
            ) || matches!(
                self,
                Load { volatile: true, .. }
                    | LoadSym { volatile: true, .. }
                    | Store { volatile: true, .. }
                    | StoreSym { volatile: true, .. }
            );
        FlagEffect {
            reads_eflags: matches!(self, Select { .. } | Cmov { .. } | CmovMem { .. }),
            writes_eflags,
            may_trap: matches!(self, Div { .. }),
            side_effect,
            reads_memory,
            writes_memory,
            memory_barrier,
            pure,
        }
    }

    /// Mark implicit fixed-register uses/defs and tied two-address defs.
    pub fn derive_operand_flags(&self) -> OperandFlags {
        use MirInstKind::*;
        let tied_def = matches!(
            self,
            Alu { .. }
                | AluMem { .. }
                | Imul { .. }
                | Shift { .. }
                | Unary { .. }
                | FloatAlu { .. }
                | FloatNeg { .. }
                | FloatAbs { .. }
                | FloatRound { .. }
                | Bswap { .. }
                | BitScan { .. }
        );
        let implicit = matches!(
            self,
            Div { .. } | MulWide { .. } | SetRdxSign { .. } | Call { .. } | CallRaw { .. }
        );
        let early_clobber = matches!(self, Div { .. });
        OperandFlags {
            early_clobber,
            tied_def,
            killed: false,
            dead: false,
            implicit,
            narrow_upper_zero: false,
        }
    }
}

/// Replace every explicit register operand in `kind` from `old` to `new`.
pub(crate) fn map_regs_in_kind(kind: &mut MirInstKind, map: &mut dyn FnMut(&mut Reg)) {
    fn r(x: &mut Reg, map: &mut dyn FnMut(&mut Reg)) {
        map(x);
    }
    fn v(x: &mut Value, map: &mut dyn FnMut(&mut Reg)) {
        if let Value::Reg(reg) = x {
            map(reg);
        }
    }
    use MirInstKind::*;
    match kind {
        Mov { dst, src, .. } => {
            r(dst, map);
            v(src, map);
        },
        AddrOf { dst, .. }
        | StringAddr { dst, .. }
        | FrameAddr { dst, .. }
        | FloatConst { dst, .. } => r(dst, map),
        Lea {
            dst, base, index, ..
        } => {
            r(dst, map);
            r(base, map);
            if let Some((i, _)) = index.as_mut() {
                r(i, map);
            }
        },
        Load {
            dst, base, index, ..
        } => {
            r(dst, map);
            r(base, map);
            if let Some((i, _)) = index.as_mut() {
                r(i, map);
            }
        },
        Store {
            base, index, src, ..
        } => {
            r(base, map);
            if let Some((i, _)) = index.as_mut() {
                r(i, map);
            }
            v(src, map);
        },
        LoadSym { dst, index, .. } => {
            r(dst, map);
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
        LeaSym { dst, index, .. } => {
            r(dst, map);
            if let Some((i, _)) = index.as_mut() {
                r(i, map);
            }
        },
        AluMem { dst, mem, .. } => {
            r(dst, map);
            mem.map_regs(map);
        },
        MemAlu { mem, src, .. } => {
            mem.map_regs(map);
            v(src, map);
        },
        CmpSetMem { dst, lhs, mem, .. } => {
            r(dst, map);
            v(lhs, map);
            mem.map_regs(map);
        },
        CmovMem {
            dst,
            cond,
            mem,
            else_,
            ..
        } => {
            r(dst, map);
            v(cond, map);
            mem.map_regs(map);
            v(else_, map);
        },
        Alu { dst, src, .. } | Imul { dst, src, .. } => {
            r(dst, map);
            v(src, map);
        },
        Unary { dst, .. }
        | FloatNeg { dst, .. }
        | Bswap { dst, .. }
        | FloatAbs { dst, .. }
        | FloatRound { dst, .. }
        | BitScan { dst, .. } => r(dst, map),
        OverflowOp {
            result,
            overflow,
            lhs,
            rhs,
            ..
        } => {
            r(result, map);
            r(overflow, map);
            v(lhs, map);
            v(rhs, map);
        },
        Fence | Trap { .. } => {},
        Prefetch { base, .. } => r(base, map),
        Shift { dst, count, .. } => {
            r(dst, map);
            v(count, map);
        },
        Div { divisor, .. } => r(divisor, map),
        MulWide { b } => r(b, map),
        SetRdxSign { .. } => {},
        CmpSet { dst, lhs, rhs, .. } => {
            r(dst, map);
            v(lhs, map);
            v(rhs, map);
        },
        FloatAlu { dst, src, .. } => {
            r(dst, map);
            r(src, map);
        },
        Convert { dst, src, .. } => {
            r(dst, map);
            v(src, map);
        },
        Cmov {
            dst,
            cond,
            then_,
            else_,
            ..
        } => {
            r(dst, map);
            v(cond, map);
            v(then_, map);
            v(else_, map);
        },
        CmovCmp {
            dst,
            lhs,
            rhs,
            then_,
            else_,
            ..
        } => {
            r(dst, map);
            v(lhs, map);
            v(rhs, map);
            v(then_, map);
            v(else_, map);
        },
        Select {
            dst,
            cond,
            then_,
            else_,
        } => {
            r(dst, map);
            r(cond, map);
            v(then_, map);
            v(else_, map);
        },
        CallRaw {
            dst,
            indirect,
            args,
            ..
        } => {
            if let Some(d) = dst.as_mut() {
                r(d, map);
            }
            if let Some(i) = indirect.as_mut() {
                r(i, map);
            }
            for (a, _) in args.iter_mut() {
                v(a, map);
            }
        },
        Call { indirect, .. } => {
            if let Some(i) = indirect.as_mut() {
                r(i, map);
            }
        },
        X87Bin { dst, lhs, rhs, .. } => {
            dst.map_regs(map);
            lhs.map_regs(map);
            rhs.map_regs(map);
        },
        X87Un { dst, src, .. } => {
            dst.map_regs(map);
            src.map_regs(map);
        },
        X87Cmp { dst, lhs, rhs, .. } => {
            r(dst, map);
            lhs.map_regs(map);
            rhs.map_regs(map);
        },
        X87Cvt {
            dst, src, scratch, ..
        } => {
            dst.map_regs(map);
            src.map_regs(map);
            if let Some(sc) = scratch.as_mut() {
                sc.map_regs(map);
            }
        },
        X87StoreSt0 { dst } => dst.map_regs(map),
        X87Env { dst, mem, .. } => {
            if let Some(d) = dst.as_mut() {
                r(d, map);
            }
            if let Some(m) = mem.as_mut() {
                m.map_regs(map);
            }
        },
        AtomicRmw { dst, .. } | AtomicCas { dst, .. } => r(dst, map),
        LabelAddr { dst, .. } => r(dst, map),
        InlineAsm(..) => {},
        GsMem { dst, addr, src, .. } => {
            if let Some(d) = dst.as_mut() {
                r(d, map);
            }
            r(addr, map);
            if let Some(sv) = src.as_mut() {
                v(sv, map);
            }
        },
        StoreOutgoing { src, .. } => v(src, map),
        SpillLoad { dst, .. } => r(dst, map),
        SpillStore { src, .. } => v(src, map),
        Nop => {},
    }
}

pub(crate) fn replace_reg_in_kind(kind: &mut MirInstKind, old: Reg, new: Reg) {
    map_regs_in_kind(kind, &mut |x| {
        if *x == old {
            *x = new;
        }
    });
}

/// Map the *read* operands of an instruction, leaving definitions and
/// two-address tied operands alone.
///
/// `map_regs_in_kind` deliberately rewrites every register slot, which is what
/// rename passes want.  Copy propagation instead needs to redirect a value
/// *use* to a different register while keeping the definition site fixed.
/// Two-address instructions (`Alu`, `Shift`, `AluMem`, ...) read their
/// destination as their first operand; those slots cannot be redirected
/// independently of the write, so they are not mapped here.
///
/// `max_width` is the width of the value being substituted.  A slot is only
/// mapped when the instruction reads it at a width that fits: a 32-bit copy
/// zero-extends into the 64-bit register, so it can feed 8/16/32-bit reads but
/// never a 64-bit read (address formation always reads the full register).
/// Call argument registers and other ABI-fixed roles are never mapped.
pub(crate) fn map_use_regs_in_kind(
    kind: &mut MirInstKind,
    max_width: u8,
    map: &mut dyn FnMut(&mut Reg),
) {
    fn r(x: &mut Reg, map: &mut dyn FnMut(&mut Reg)) {
        map(x);
    }
    fn v(x: &mut Value, map: &mut dyn FnMut(&mut Reg)) {
        if let Value::Reg(reg) = x {
            map(reg);
        }
    }
    fn addr(
        base: &mut Reg,
        index: &mut Option<(Reg, u8)>,
        max_width: u8,
        map: &mut dyn FnMut(&mut Reg),
    ) {
        if max_width < 8 {
            return;
        }
        r(base, map);
        if let Some((i, _)) = index.as_mut() {
            r(i, map);
        }
    }
    use MirInstKind::*;
    match kind {
        Mov { src, width, .. } => {
            if *width <= max_width {
                v(src, map);
            }
        },
        AddrOf { .. }
        | StringAddr { .. }
        | FrameAddr { .. }
        | FloatConst { .. }
        | Unary { .. }
        | FloatNeg { .. }
        | Bswap { .. }
        | FloatAbs { .. }
        | FloatRound { .. }
        | BitScan { .. }
        | SetRdxSign { .. }
        | SpillLoad { .. }
        | Select { .. }
        | Fence
        | Trap { .. }
        | Nop => {},
        Prefetch { base, .. } => {
            if max_width >= 8 {
                r(base, map);
            }
        },
        Lea { base, index, .. } => addr(base, index, max_width, map),
        Load { base, index, .. } => addr(base, index, max_width, map),
        Store {
            base,
            index,
            src,
            width,
            ..
        } => {
            addr(base, index, max_width, map);
            if *width <= max_width {
                v(src, map);
            }
        },
        LoadSym { index, .. } => {
            if max_width >= 8 {
                if let Some((i, _)) = index.as_mut() {
                    r(i, map);
                }
            }
        },
        LeaSym { index, .. } => {
            if max_width >= 8 {
                if let Some((i, _)) = index.as_mut() {
                    r(i, map);
                }
            }
        },
        StoreSym {
            index,
            src,
            width,
            ..
        } => {
            if max_width >= 8 {
                if let Some((i, _)) = index.as_mut() {
                    r(i, map);
                }
            }
            if *width <= max_width {
                v(src, map);
            }
        },
        AluMem { mem, .. } => addr(&mut mem.base, &mut mem.index, max_width, map),
        MemAlu { mem, src, .. } => {
            addr(&mut mem.base, &mut mem.index, max_width, map);
            if mem.width <= max_width {
                v(src, map);
            }
        },
        CmpSetMem {
            lhs, mem, width, ..
        } => {
            addr(&mut mem.base, &mut mem.index, max_width, map);
            if *width <= max_width {
                v(lhs, map);
            }
        },
        CmovMem {
            cond,
            cond_width,
            mem,
            else_,
            width,
            ..
        } => {
            addr(&mut mem.base, &mut mem.index, max_width, map);
            if *cond_width <= max_width {
                v(cond, map);
            }
            if *width <= max_width {
                v(else_, map);
            }
        },
        Alu { src, width, .. } | Imul { src, width, .. } => {
            if *width <= max_width {
                v(src, map);
            }
        },
        Shift { .. } | FloatAlu { .. } => {},
        OverflowOp { lhs, rhs, .. } => {
            v(lhs, map);
            v(rhs, map);
        },
        Div { divisor, width, .. } => {
            if *width <= max_width {
                r(divisor, map);
            }
        },
        // `mul` is 64-bit only and clobbers both halves of the accumulator, so
        // the operand it reads is only renameable at full width.
        MulWide { b } => {
            if max_width >= 8 {
                r(b, map);
            }
        },
        CmpSet {
            lhs, rhs, width, ..
        } => {
            if *width <= max_width {
                v(lhs, map);
                v(rhs, map);
            }
        },
        Convert { src, from, .. } => {
            if from.width <= max_width {
                v(src, map);
            }
        },
        Cmov {
            cond,
            cond_width,
            then_,
            else_,
            width,
            ..
        } => {
            if *cond_width <= max_width {
                v(cond, map);
            }
            if *width <= max_width {
                v(then_, map);
                v(else_, map);
            }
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
            if *cmp_width <= max_width {
                v(lhs, map);
                v(rhs, map);
            }
            if *width <= max_width {
                v(then_, map);
                v(else_, map);
            }
        },
        CallRaw { .. } => {},
        Call { indirect, .. } => {
            if max_width >= 8 {
                if let Some(i) = indirect.as_mut() {
                    r(i, map);
                }
            }
        },
        X87Bin { dst, lhs, rhs, .. } => {
            addr(&mut dst.base, &mut dst.index, max_width, map);
            addr(&mut lhs.base, &mut lhs.index, max_width, map);
            addr(&mut rhs.base, &mut rhs.index, max_width, map);
        },
        X87Un { dst, src, .. } => {
            addr(&mut dst.base, &mut dst.index, max_width, map);
            addr(&mut src.base, &mut src.index, max_width, map);
        },
        X87Cmp { lhs, rhs, .. } => {
            addr(&mut lhs.base, &mut lhs.index, max_width, map);
            addr(&mut rhs.base, &mut rhs.index, max_width, map);
        },
        X87Cvt {
            dst, src, scratch, ..
        } => {
            addr(&mut dst.base, &mut dst.index, max_width, map);
            addr(&mut src.base, &mut src.index, max_width, map);
            if let Some(sc) = scratch.as_mut() {
                addr(&mut sc.base, &mut sc.index, max_width, map);
            }
        },
        X87StoreSt0 { dst } => addr(&mut dst.base, &mut dst.index, max_width, map),
        X87Env { mem, .. } => {
            if let Some(m) = mem.as_mut() {
                addr(&mut m.base, &mut m.index, max_width, map);
            }
        },
        AtomicRmw { .. } | AtomicCas { .. } => {},
        LabelAddr { .. } | InlineAsm(..) => {},
        GsMem {
            addr, src, width, ..
        } => {
            if *width <= max_width {
                r(addr, map);
                if let Some(sv) = src.as_mut() {
                    v(sv, map);
                }
            }
        },
        StoreOutgoing { src, width, .. } | SpillStore { src, width, .. } => {
            if *width <= max_width {
                v(src, map);
            }
        },
    }
}

/// Visit the *written* operands of an instruction, including implicit ABI
/// definitions (call clobbers and return register, `div`'s `rax:rdx` pair).
/// Consumers use this to invalidate facts that mention a register after it is
/// redefined; the instruction itself is not modified.
pub(crate) fn visit_def_regs(kind: &MirInstKind, f: &mut dyn FnMut(Reg)) {
    use MirInstKind::*;
    match kind {
        Mov { dst, .. }
        | AddrOf { dst, .. }
        | StringAddr { dst, .. }
        | FrameAddr { dst, .. }
        | FloatConst { dst, .. }
        | Lea { dst, .. }
        | LeaSym { dst, .. }
        | Load { dst, .. }
        | LoadSym { dst, .. }
        | Convert { dst, .. }
        | CmpSet { dst, .. }
        | CmpSetMem { dst, .. }
        | CmovMem { dst, .. }
        | Alu { dst, .. }
        | AluMem { dst, .. }
        | Imul { dst, .. }
        | Shift { dst, .. }
        | Unary { dst, .. }
        | FloatAlu { dst, .. }
        | FloatNeg { dst, .. }
        | Bswap { dst, .. }
        | BitScan { dst, .. }
        | FloatAbs { dst, .. }
        | FloatRound { dst, .. }
        | Cmov { dst, .. }
        | CmovCmp { dst, .. }
        | Select { dst, .. }
        | SpillLoad { dst, .. }
        | X87Cmp { dst, .. } => f(*dst),
        OverflowOp {
            result, overflow, ..
        } => {
            f(*result);
            f(*overflow);
        },
        Div { .. } => {
            f(Reg::Phys(PhysReg::gp(0)));
            f(Reg::Phys(PhysReg::gp(2)));
        },
        MulWide { .. } => {
            f(Reg::Phys(PhysReg::gp(0)));
            f(Reg::Phys(PhysReg::gp(2)));
        },
        SetRdxSign { .. } => f(Reg::Phys(PhysReg::gp(2))),
        Call { ret, clobbers, .. } => {
            for c in clobbers {
                f(Reg::Phys(*c));
            }
            if let Some(rr) = ret {
                f(Reg::Phys(*rr));
            }
        },
        CallRaw { dst, .. } => {
            if let Some(d) = dst {
                f(*d);
            }
        },
        Store { .. }
        | StoreSym { .. }
        | MemAlu { .. }
        | StoreOutgoing { .. }
        | SpillStore { .. }
        | Fence
        | Prefetch { .. }
        | Trap { .. }
        | X87Bin { .. }
        | X87Un { .. }
        | X87Cvt { .. }
        | X87StoreSt0 { .. }
        | Nop => {},
        X87Env { op, dst, .. } => {
            if let Some(d) = dst {
                f(*d);
                if matches!(op, X87EnvOp::FnstswAx) {
                    f(Reg::Phys(PhysReg::gp(0)));
                }
            }
        },
        AtomicRmw { dst, .. } => {
            f(*dst);
            for n in [0u8, 1, 2, 6] {
                f(Reg::Phys(PhysReg::gp(n)));
            }
        },
        AtomicCas { dst, .. } => {
            f(*dst);
            for n in [0u8, 1, 2] {
                f(Reg::Phys(PhysReg::gp(n)));
            }
        },
        LabelAddr { dst, .. } => f(*dst),
        InlineAsm(ia) => {
            for p in inline_asm_clobbers(ia) {
                f(Reg::Phys(p));
            }
        },
        GsMem { dst, .. } => {
            if let Some(d) = dst {
                f(*d);
            }
        },
    }
}

/// Read-operand mapping for a block terminator; see `map_use_regs_in_kind` for
/// the meaning of `max_width`.
pub(crate) fn map_use_regs_in_term(
    term: &mut MirTerm,
    max_width: u8,
    map: &mut dyn FnMut(&mut Reg),
) {
    fn v(x: &mut Value, map: &mut dyn FnMut(&mut Reg)) {
        if let Value::Reg(reg) = x {
            map(reg);
        }
    }
    match term {
        MirTerm::Jmp(_) | MirTerm::Unreachable => {},
        MirTerm::Branch { cond, width, .. } => {
            if *width <= max_width {
                map(cond);
            }
        },
        MirTerm::Ret { val, .. } => {
            if max_width >= 8 {
                if let Some(val) = val.as_mut() {
                    v(val, map);
                }
            }
        },
        MirTerm::IndirectJump { target, .. } => {
            if max_width >= 8 {
                map(target);
            }
        },
    }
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
