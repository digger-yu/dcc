// src/codegen/riscv64/encoding.rs
//
// RISC-V 指令编码纯函数层。
//
// 目的：把"指令 -> 机器字"的映射从各发射点的裸 `Insn::raw(0x...)` 里抽出来，
// 变成可单测的纯函数，并补齐 dcc 后端此前缺失的指令（基整数补全、M 全量、
// Zbb/Zbs/Zba、A 的 min/max 族）。
//
// 每个函数返回 32 位机器字（小端由调用方负责）。单测里的期望值全部来自
// `riscv64-linux-gnu-as` 的真实产物（objdump 反查），不是手推。
//
// 说明：本模块只提供编码，不负责"何时发射"。门控（-march）与语义接线在
// 调用点完成（见 special/bitops.rs、special/atomic_amo.rs）。

#![allow(dead_code)]

// ── opcode ────────────────────────────────────────────────────────────
pub(crate) const OP_LOAD: u32 = 0x03;
pub(crate) const OP_LOAD_FP: u32 = 0x07;
pub(crate) const OP_IMM: u32 = 0x13;
pub(crate) const OP_AUIPC: u32 = 0x17;
pub(crate) const OP_IMM_32: u32 = 0x1b;
pub(crate) const OP_STORE: u32 = 0x23;
pub(crate) const OP_STORE_FP: u32 = 0x27;
pub(crate) const OP_OP: u32 = 0x33;
pub(crate) const OP_LUI: u32 = 0x37;
pub(crate) const OP_OP_32: u32 = 0x3b;
pub(crate) const OP_BRANCH: u32 = 0x63;
pub(crate) const OP_JALR: u32 = 0x67;
pub(crate) const OP_JAL: u32 = 0x6f;
pub(crate) const OP_AMO: u32 = 0x2f;
pub(crate) const OP_SYSTEM: u32 = 0x73;

// ── 格式打包 ──────────────────────────────────────────────────────────

#[inline]
fn r_type(opcode: u32, rd: u8, funct3: u32, rs1: u8, rs2: u8, funct7: u32) -> u32 {
    (funct7 & 0x7f) << 25
        | (rs2 as u32 & 0x1f) << 20
        | (rs1 as u32 & 0x1f) << 15
        | (funct3 & 0x7) << 12
        | (rd as u32 & 0x1f) << 7
        | opcode
}

#[inline]
fn i_type(opcode: u32, rd: u8, funct3: u32, rs1: u8, imm: i32) -> u32 {
    ((imm as u32) & 0xfff) << 20
        | (rs1 as u32 & 0x1f) << 15
        | (funct3 & 0x7) << 12
        | (rd as u32 & 0x1f) << 7
        | opcode
}

#[inline]
fn s_type(opcode: u32, funct3: u32, rs1: u8, rs2: u8, imm: i32) -> u32 {
    let imm = imm as u32;
    ((imm >> 5) & 0x7f) << 25
        | (rs2 as u32 & 0x1f) << 20
        | (rs1 as u32 & 0x1f) << 15
        | (funct3 & 0x7) << 12
        | (imm & 0x1f) << 7
        | opcode
}

#[inline]
fn b_type(opcode: u32, funct3: u32, rs1: u8, rs2: u8, imm: i32) -> u32 {
    let imm = imm as u32;
    ((imm >> 12) & 0x1) << 31
        | ((imm >> 5) & 0x3f) << 25
        | (rs2 as u32 & 0x1f) << 20
        | (rs1 as u32 & 0x1f) << 15
        | (funct3 & 0x7) << 12
        | ((imm >> 1) & 0xf) << 8
        | ((imm >> 11) & 0x1) << 7
        | opcode
}

#[inline]
fn u_type(opcode: u32, rd: u8, imm20: u32) -> u32 {
    ((imm20 & 0xfffff) << 12) | (rd as u32 & 0x1f) << 7 | opcode
}

#[inline]
fn j_type(opcode: u32, rd: u8, imm: i32) -> u32 {
    let imm = imm as u32;
    ((imm >> 20) & 0x1) << 31
        | ((imm >> 1) & 0x3ff) << 21
        | ((imm >> 11) & 0x1) << 20
        | ((imm >> 12) & 0xff) << 12
        | (rd as u32 & 0x1f) << 7
        | opcode
}

// ── 基整数补全（dcc 之前只能靠指令序列模拟的那批）────────────────────

/// `slti rd, rs1, imm`（I-type, funct3=010）
pub(crate) fn slti(rd: u8, rs1: u8, imm: i32) -> u32 {
    i_type(OP_IMM, rd, 0b010, rs1, imm)
}

/// `sltiu rd, rs1, imm`（I-type, funct3=011）
pub(crate) fn sltiu(rd: u8, rs1: u8, imm: i32) -> u32 {
    i_type(OP_IMM, rd, 0b011, rs1, imm)
}

/// `bltu rs1, rs2, off`（B-type, funct3=110）
pub(crate) fn bltu(rs1: u8, rs2: u8, off: i32) -> u32 {
    b_type(OP_BRANCH, 0b110, rs1, rs2, off)
}

/// `bgeu rs1, rs2, off`（B-type, funct3=111）
pub(crate) fn bgeu(rs1: u8, rs2: u8, off: i32) -> u32 {
    b_type(OP_BRANCH, 0b111, rs1, rs2, off)
}

/// `lhu rd, off(rs1)`（LOAD, funct3=101）
pub(crate) fn lhu(rd: u8, rs1: u8, off: i32) -> u32 {
    i_type(OP_LOAD, rd, 0b101, rs1, off)
}

/// `lwu rd, off(rs1)`（LOAD, funct3=110，RV64）
pub(crate) fn lwu(rd: u8, rs1: u8, off: i32) -> u32 {
    i_type(OP_LOAD, rd, 0b110, rs1, off)
}

/// `jalr rd, rs1, off`（I-type, funct3=000）
pub(crate) fn jalr(rd: u8, rs1: u8, off: i32) -> u32 {
    i_type(OP_JALR, rd, 0b000, rs1, off)
}

/// `ld rd, off(rs1)`
pub(crate) fn ld(rd: u8, rs1: u8, off: i32) -> u32 {
    i_type(OP_LOAD, rd, 0b011, rs1, off)
}

/// `auipc rd, hi` + `addi rd, rd, lo`：把 `pc + delta` 装进 rd（`la` 的展开）。
/// `delta` 是相对 auipc 所在地址的字节差。
pub(crate) fn auipc_addi(rd: u8, delta: i32) -> (u32, u32) {
    let upper = (delta + 0x800) >> 12;
    let lower = delta - (upper << 12);
    (
        u_type(OP_AUIPC, rd, (upper as u32) & 0xfffff),
        i_type(OP_IMM, rd, 0b000, rd, lower),
    )
}

/// `addiw rd, rs1, imm`
pub(crate) fn addiw(rd: u8, rs1: u8, imm: i32) -> u32 {
    i_type(OP_IMM_32, rd, 0b000, rs1, imm)
}

/// `addw/subw/sllw/srlw/sraw rd, rs1, rs2`
pub(crate) fn addw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b000, rs1, rs2, 0x00)
}
pub(crate) fn subw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b000, rs1, rs2, 0x20)
}
pub(crate) fn sllw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b001, rs1, rs2, 0x00)
}
pub(crate) fn srlw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b101, rs1, rs2, 0x00)
}
pub(crate) fn sraw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b101, rs1, rs2, 0x20)
}

/// `slliw/srliw/sraiw rd, rs1, shamt`（shamt 5 bit）
pub(crate) fn slliw(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM_32, rd, 0b001, rs1, (shamt & 0x1f) as i32)
}
pub(crate) fn srliw(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM_32, rd, 0b101, rs1, (shamt & 0x1f) as i32)
}
pub(crate) fn sraiw(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM_32, rd, 0b101, rs1, 0x20 << 5 | (shamt & 0x1f) as i32)
}

// ── M 扩展 ────────────────────────────────────────────────────────────

pub(crate) fn mulh(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b001, rs1, rs2, 0x01)
}
pub(crate) fn mulhsu(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b010, rs1, rs2, 0x01)
}
pub(crate) fn mulhu(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b011, rs1, rs2, 0x01)
}
pub(crate) fn mulw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b000, rs1, rs2, 0x01)
}
pub(crate) fn divw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b100, rs1, rs2, 0x01)
}
pub(crate) fn divuw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b101, rs1, rs2, 0x01)
}
pub(crate) fn remw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b110, rs1, rs2, 0x01)
}
pub(crate) fn remuw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b111, rs1, rs2, 0x01)
}

// ── Zbb（位操作，`-march` 含 b 时可用）────────────────────────────────

/// `clz rd, rs1`（funct7=0110000, rs2=00000, funct3=001）
pub(crate) fn clz(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x600)
}
/// `clzw rd, rs1`（RV64：按 32 位计前导零）
pub(crate) fn clzw(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM_32, rd, 0b001, rs1, 0x600)
}
pub(crate) fn ctz(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x601)
}
pub(crate) fn ctzw(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM_32, rd, 0b001, rs1, 0x601)
}
pub(crate) fn cpop(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x602)
}
pub(crate) fn cpopw(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM_32, rd, 0b001, rs1, 0x602)
}
/// `rev8 rd, rs1`（字节序反转，funct7=0110100, rs2=11000, funct3=101）
pub(crate) fn rev8(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM, rd, 0b101, rs1, 0x6b8)
}
pub(crate) fn orc_b(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM, rd, 0b101, rs1, 0x287)
}
pub(crate) fn sext_b(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x604)
}
pub(crate) fn sext_h(rd: u8, rs1: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x605)
}
/// `zext.h rd, rs1`（RV64：funct7=0000100, rs2=0, funct3=100, OP-32）
pub(crate) fn zext_h(rd: u8, rs1: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b100, rs1, 0, 0x04)
}
pub(crate) fn rol(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b001, rs1, rs2, 0x30)
}
pub(crate) fn ror(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b101, rs1, rs2, 0x30)
}
pub(crate) fn rolw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b001, rs1, rs2, 0x30)
}
pub(crate) fn rorw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b101, rs1, rs2, 0x30)
}
pub(crate) fn andn(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b111, rs1, rs2, 0x20)
}
pub(crate) fn orn(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b110, rs1, rs2, 0x20)
}
pub(crate) fn xnor(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b100, rs1, rs2, 0x20)
}
pub(crate) fn min(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b100, rs1, rs2, 0x05)
}
pub(crate) fn minu(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b101, rs1, rs2, 0x05)
}
pub(crate) fn max(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b110, rs1, rs2, 0x05)
}
pub(crate) fn maxu(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b111, rs1, rs2, 0x05)
}

// ── Zbs（单比特操作）─────────────────────────────────────────────────

pub(crate) fn bset(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b001, rs1, rs2, 0x14)
}
pub(crate) fn bclr(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b001, rs1, rs2, 0x24)
}
pub(crate) fn binv(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b001, rs1, rs2, 0x34)
}
pub(crate) fn bext(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b101, rs1, rs2, 0x24)
}
pub(crate) fn bseti(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x280 | (shamt & 0x3f) as i32)
}
pub(crate) fn bclri(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x480 | (shamt & 0x3f) as i32)
}
pub(crate) fn binvi(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM, rd, 0b001, rs1, 0x680 | (shamt & 0x3f) as i32)
}
pub(crate) fn bexti(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM, rd, 0b101, rs1, 0x480 | (shamt & 0x3f) as i32)
}

// ── Zba（地址计算）───────────────────────────────────────────────────

pub(crate) fn sh1add(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b010, rs1, rs2, 0x10)
}
pub(crate) fn sh2add(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b100, rs1, rs2, 0x10)
}
pub(crate) fn sh3add(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP, rd, 0b110, rs1, rs2, 0x10)
}
pub(crate) fn add_uw(rd: u8, rs1: u8, rs2: u8) -> u32 {
    r_type(OP_OP_32, rd, 0b000, rs1, rs2, 0x04)
}
pub(crate) fn slli_uw(rd: u8, rs1: u8, shamt: u8) -> u32 {
    i_type(OP_IMM_32, rd, 0b001, rs1, 0x04 << 5 | (shamt & 0x1f) as i32)
}

// ── A 扩展：原子内存操作 ─────────────────────────────────────────────

/// AMO 通用编码：`funct5[6:2] | aq[1] | rl[0]`。
///
/// `sz` 只接受 4(.w)/8(.d)；Zabha 的 .b/.h 不在此处（需要额外门控）。
pub(crate) fn amo(funct5: u32, sz: usize, aq: bool, rl: bool, rd: u8, rs2: u8, rs1: u8) -> u32 {
    let funct3 = if sz == 4 { 0b010 } else { 0b011 };
    let funct7 = (funct5 & 0x1f) << 2 | (aq as u32) << 1 | (rl as u32);
    r_type(OP_AMO, rd, funct3, rs1, rs2, funct7)
}

/// AMO 的 funct5 字段值
pub(crate) mod amo_funct5 {
    pub(crate) const SWAP: u32 = 0b00001;
    pub(crate) const ADD: u32 = 0b00000;
    pub(crate) const XOR: u32 = 0b00100;
    pub(crate) const AND: u32 = 0b01100;
    pub(crate) const OR: u32 = 0b01000;
    pub(crate) const MIN: u32 = 0b10000;
    pub(crate) const MAX: u32 = 0b10100;
    pub(crate) const MINU: u32 = 0b11000;
    pub(crate) const MAXU: u32 = 0b11100;
}

/// `lr.{w,d} rd, (rs1)`
pub(crate) fn lr(sz: usize, aq: bool, rl: bool, rd: u8, rs1: u8) -> u32 {
    let funct3 = if sz == 4 { 0b010 } else { 0b011 };
    let funct7 = 0b00010 << 2 | (aq as u32) << 1 | (rl as u32);
    r_type(OP_AMO, rd, funct3, rs1, 0, funct7)
}

/// `sc.{w,d} rd, rs2, (rs1)`
pub(crate) fn sc(sz: usize, aq: bool, rl: bool, rd: u8, rs2: u8, rs1: u8) -> u32 {
    let funct3 = if sz == 4 { 0b010 } else { 0b011 };
    let funct7 = 0b00011 << 2 | (aq as u32) << 1 | (rl as u32);
    r_type(OP_AMO, rd, funct3, rs1, rs2, funct7)
}

/// `amomin/amomax/amominu/amomaxu`
pub(crate) fn amomin(sz: usize, aq: bool, rl: bool, rd: u8, rs2: u8, rs1: u8) -> u32 {
    amo(amo_funct5::MIN, sz, aq, rl, rd, rs2, rs1)
}
pub(crate) fn amomax(sz: usize, aq: bool, rl: bool, rd: u8, rs2: u8, rs1: u8) -> u32 {
    amo(amo_funct5::MAX, sz, aq, rl, rd, rs2, rs1)
}
pub(crate) fn amominu(sz: usize, aq: bool, rl: bool, rd: u8, rs2: u8, rs1: u8) -> u32 {
    amo(amo_funct5::MINU, sz, aq, rl, rd, rs2, rs1)
}
pub(crate) fn amomaxu(sz: usize, aq: bool, rl: bool, rd: u8, rs2: u8, rs1: u8) -> u32 {
    amo(amo_funct5::MAXU, sz, aq, rl, rd, rs2, rs1)
}

// ── F / D 浮点 ────────────────────────────────────────────────────────
//
// funct7 = base | fmt，其中 fmt: 0 = .s，1 = .d。
// 除 fsgnj/fmin/fclass/fmv 族外，funct3 就是 rm（舍入模式）字段。

/// funct7 的"高位段"（低 2 位留给 fmt）
pub(crate) mod fbase {
    pub(crate) const FADD: u32 = 0x00;
    pub(crate) const FSUB: u32 = 0x04;
    pub(crate) const FMUL: u32 = 0x08;
    pub(crate) const FDIV: u32 = 0x0c;
    pub(crate) const FSQRT: u32 = 0x2c;
    /// fsgnj / fsgnjn / fsgnjx：funct3 = 0/1/2
    pub(crate) const FSGNJ: u32 = 0x10;
    /// fmin / fmax：funct3 = 0/1
    pub(crate) const FMINMAX: u32 = 0x14;
    /// feq / flt / fle：funct3 = 2/1/0
    pub(crate) const FCMP: u32 = 0x50;
    /// fcvt.{w,wu,l,lu}.{s,d}：rs2 = 0/1/2/3
    pub(crate) const FCVT_TO_INT: u32 = 0x60;
    /// fcvt.{s,d}.{w,wu,l,lu}：rs2 = 0/1/2/3
    pub(crate) const FCVT_FROM_INT: u32 = 0x68;
    /// fclass.{s,d}（funct3=1）与 fmv.x.{w,d}（funct3=0）
    pub(crate) const FCLASS_FMVX: u32 = 0x70;
    /// fmv.{w,d}.x
    pub(crate) const FMV_TO_F: u32 = 0x78;
    /// fcvt.s.d / fcvt.d.s（funct7 的 fmt 位表示*目标*格式）
    pub(crate) const FCVT_FMT: u32 = 0x20;
}

pub(crate) const FMT_S: u32 = 0;
pub(crate) const FMT_D: u32 = 1;

/// 舍入模式
pub(crate) mod rm {
    pub(crate) const RNE: u32 = 0b000;
    pub(crate) const RTZ: u32 = 0b001;
    pub(crate) const RDN: u32 = 0b010;
    pub(crate) const RUP: u32 = 0b011;
    pub(crate) const RMM: u32 = 0b100;
    /// 由 frm CSR 动态决定（fenv 语义正确所必需）
    pub(crate) const DYN: u32 = 0b111;
}

/// 通用 FR 格式：`funct7 = base | fmt`，`funct3` 是 rm 或固定选择子。
pub(crate) fn f_rr(base: u32, fmt: u32, rd: u8, rs1: u8, rs2: u8, funct3: u32) -> u32 {
    ((base | fmt) & 0x7f) << 25
        | (rs2 as u32 & 0x1f) << 20
        | (rs1 as u32 & 0x1f) << 15
        | (funct3 & 0x7) << 12
        | (rd as u32 & 0x1f) << 7
        | 0x53
}

/// FSQRT 只有一个源操作数（rs2=0）
pub(crate) fn fsqrt(fmt: u32, rd: u8, rs1: u8, rmode: u32) -> u32 {
    f_rr(fbase::FSQRT, fmt, rd, rs1, 0, rmode)
}

pub(crate) fn fadd(fmt: u32, rd: u8, rs1: u8, rs2: u8, rmode: u32) -> u32 {
    f_rr(fbase::FADD, fmt, rd, rs1, rs2, rmode)
}
pub(crate) fn fsub(fmt: u32, rd: u8, rs1: u8, rs2: u8, rmode: u32) -> u32 {
    f_rr(fbase::FSUB, fmt, rd, rs1, rs2, rmode)
}
pub(crate) fn fmul(fmt: u32, rd: u8, rs1: u8, rs2: u8, rmode: u32) -> u32 {
    f_rr(fbase::FMUL, fmt, rd, rs1, rs2, rmode)
}
pub(crate) fn fdiv(fmt: u32, rd: u8, rs1: u8, rs2: u8, rmode: u32) -> u32 {
    f_rr(fbase::FDIV, fmt, rd, rs1, rs2, rmode)
}

/// fsgnj(0) / fsgnjn(1) / fsgnjx(2)
pub(crate) fn fsgnj(fmt: u32, sel: u32, rd: u8, rs1: u8, rs2: u8) -> u32 {
    f_rr(fbase::FSGNJ, fmt, rd, rs1, rs2, sel)
}
/// fmin(0) / fmax(1)
pub(crate) fn fminmax(fmt: u32, sel: u32, rd: u8, rs1: u8, rs2: u8) -> u32 {
    f_rr(fbase::FMINMAX, fmt, rd, rs1, rs2, sel)
}
/// feq(2) / flt(1) / fle(0)
pub(crate) fn fcmp(sel: u32, fmt: u32, rd: u8, rs1: u8, rs2: u8) -> u32 {
    f_rr(fbase::FCMP, fmt, rd, rs1, rs2, sel)
}
/// fclass.{s,d}（funct3=1, rs2=0）
pub(crate) fn fclass(fmt: u32, rd: u8, rs1: u8) -> u32 {
    f_rr(fbase::FCLASS_FMVX, fmt, rd, rs1, 0, 0b001)
}
/// fmv.x.w / fmv.x.d（funct3=0, rs2=0）
pub(crate) fn fmv_x_f(fmt: u32, rd: u8, rs1: u8) -> u32 {
    f_rr(fbase::FCLASS_FMVX, fmt, rd, rs1, 0, 0b000)
}
/// fmv.w.x / fmv.d.x（funct3=0, rs2=0）
pub(crate) fn fmv_f_x(fmt: u32, rd: u8, rs1: u8) -> u32 {
    f_rr(fbase::FMV_TO_F, fmt, rd, rs1, 0, 0b000)
}

/// `fcvt.<dst>.<src>` 中 dst/src 同为整数（rs2 选择 0=w,1=wu,2=l,3=lu）
pub(crate) fn fcvt_to_int(fmt: u32, sel: u32, rd: u8, rs1: u8, rmode: u32) -> u32 {
    f_rr(fbase::FCVT_TO_INT, fmt, rd, rs1, sel as u8, rmode)
}
pub(crate) fn fcvt_from_int(fmt: u32, sel: u32, rd: u8, rs1: u8, rmode: u32) -> u32 {
    f_rr(fbase::FCVT_FROM_INT, fmt, rd, rs1, sel as u8, rmode)
}
/// `fcvt.<dst>.<src>` 中 dst/src 都是浮点：rs2 = 源格式（0=s,1=d）
pub(crate) fn fcvt_fmt(dst_fmt: u32, src_fmt: u32, rd: u8, rs1: u8, rmode: u32) -> u32 {
    f_rr(fbase::FCVT_FMT, dst_fmt, rd, rs1, src_fmt as u8, rmode)
}

/// 融合乘加：`kind` 取 [`fma_op`] 里的 opcode
pub(crate) fn fma(kind: u32, fmt: u32, rd: u8, rs1: u8, rs2: u8, rs3: u8, rmode: u32) -> u32 {
    (rs3 as u32 & 0x1f) << 27
        | (fmt & 0x3) << 25
        | (rs2 as u32 & 0x1f) << 20
        | (rs1 as u32 & 0x1f) << 15
        | (rmode & 0x7) << 12
        | (rd as u32 & 0x1f) << 7
        | kind
}

/// FMA 的 opcode（R4 格式）
pub(crate) mod fma_op {
    pub(crate) const FMADD: u32 = 0x43;
    pub(crate) const FMSUB: u32 = 0x47;
    pub(crate) const FNMSUB: u32 = 0x4b;
    pub(crate) const FNMADD: u32 = 0x4f;
}

/// flw / fld
pub(crate) fn fl(fmt: u32, rd: u8, rs1: u8, off: i32) -> u32 {
    i_type(OP_LOAD_FP, rd, if fmt == FMT_S { 0b010 } else { 0b011 }, rs1, off)
}

/// fsw / fsd
pub(crate) fn fs(fmt: u32, rs2: u8, rs1: u8, off: i32) -> u32 {
    s_type(OP_STORE_FP, if fmt == FMT_S { 0b010 } else { 0b011 }, rs1, rs2, off)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 以下期望值全部由 riscv64-linux-gnu-as 汇编后 objdump 反查得到。

    #[test]
    fn base_gaps() {
        assert_eq!(bltu(10, 11, 8), 0x00b5_6463);
        assert_eq!(bgeu(10, 11, 8), 0x00b5_7463);
        assert_eq!(lhu(10, 11, 8), 0x0085_d503);
        assert_eq!(lwu(10, 11, 8), 0x0085_e503);
        assert_eq!(slti(10, 11, -3), 0xffd5_a513);
        assert_eq!(sltiu(10, 11, 7), 0x0075_b513);
        assert_eq!(jalr(10, 11, 12), 0x00c5_8567);
    }

    #[test]
    fn word_ops() {
        assert_eq!(addiw(10, 11, -5), 0xffb5_851b);
        assert_eq!(addw(10, 11, 12), 0x00c5_853b);
        assert_eq!(subw(10, 11, 12), 0x40c5_853b);
        assert_eq!(sllw(10, 11, 12), 0x00c5_953b);
        assert_eq!(srlw(10, 11, 12), 0x00c5_d53b);
        assert_eq!(sraw(10, 11, 12), 0x40c5_d53b);
        assert_eq!(slliw(10, 11, 3), 0x0035_951b);
        assert_eq!(srliw(10, 11, 3), 0x0035_d51b);
        assert_eq!(sraiw(10, 11, 3), 0x4035_d51b);
    }

    #[test]
    fn m_extension() {
        assert_eq!(mulh(10, 11, 12), 0x02c5_9533);
        assert_eq!(mulhsu(10, 11, 12), 0x02c5_a533);
        assert_eq!(mulhu(10, 11, 12), 0x02c5_b533);
        assert_eq!(mulw(10, 11, 12), 0x02c5_853b);
        assert_eq!(divw(10, 11, 12), 0x02c5_c53b);
        assert_eq!(divuw(10, 11, 12), 0x02c5_d53b);
        assert_eq!(remw(10, 11, 12), 0x02c5_e53b);
        assert_eq!(remuw(10, 11, 12), 0x02c5_f53b);
    }

    #[test]
    fn zbb_unary() {
        assert_eq!(clz(10, 10), 0x6005_1513);
        assert_eq!(clzw(10, 10), 0x6005_151b);
        assert_eq!(ctz(10, 10), 0x6015_1513);
        assert_eq!(ctzw(10, 10), 0x6015_151b);
        assert_eq!(cpop(10, 10), 0x6025_1513);
        assert_eq!(cpopw(10, 10), 0x6025_151b);
        assert_eq!(rev8(10, 10), 0x6b85_5513);
        assert_eq!(orc_b(10, 11), 0x2875_d513);
        assert_eq!(sext_b(10, 11), 0x6045_9513);
        assert_eq!(sext_h(10, 11), 0x6055_9513);
        assert_eq!(zext_h(10, 11), 0x0805_c53b);
    }

    #[test]
    fn zbb_binary() {
        assert_eq!(rol(10, 10, 11), 0x60b5_1533);
        assert_eq!(ror(10, 10, 11), 0x60b5_5533);
        assert_eq!(rolw(10, 10, 11), 0x60b5_153b);
        assert_eq!(rorw(10, 10, 11), 0x60b5_553b);
        assert_eq!(andn(10, 11, 12), 0x40c5_f533);
        assert_eq!(orn(10, 11, 12), 0x40c5_e533);
        assert_eq!(xnor(10, 11, 12), 0x40c5_c533);
        assert_eq!(min(10, 11, 12), 0x0ac5_c533);
        assert_eq!(maxu(10, 11, 12), 0x0ac5_f533);
    }

    #[test]
    fn zbs_and_zba() {
        assert_eq!(bseti(10, 11, 7), 0x2875_9513);
        assert_eq!(bclri(10, 11, 7), 0x4875_9513);
        assert_eq!(binvi(10, 11, 7), 0x6875_9513);
        assert_eq!(bexti(10, 11, 7), 0x4875_d513);
        assert_eq!(bset(10, 11, 12), 0x28c5_9533);
        assert_eq!(bclr(10, 11, 12), 0x48c5_9533);
        assert_eq!(binv(10, 11, 12), 0x68c5_9533);
        assert_eq!(bext(10, 11, 12), 0x48c5_d533);
        assert_eq!(sh1add(10, 11, 12), 0x20c5_a533);
        assert_eq!(sh2add(10, 11, 12), 0x20c5_c533);
        assert_eq!(sh3add(10, 11, 12), 0x20c5_e533);
        assert_eq!(add_uw(10, 11, 12), 0x08c5_853b);
        assert_eq!(slli_uw(10, 11, 7), 0x0875_951b);
    }

    #[test]
    fn amo_min_max() {
        // rd=a0(10), rs2=a2(12), rs1=a1(11)
        assert_eq!(amomin(4, true, false, 10, 12, 11), 0x84c5_a52f);
        assert_eq!(amomax(4, true, false, 10, 12, 11), 0xa4c5_a52f);
        assert_eq!(amominu(8, true, false, 10, 12, 11), 0xc4c5_b52f);
        assert_eq!(amomaxu(8, true, false, 10, 12, 11), 0xe4c5_b52f);
        assert_eq!(amomin(8, true, true, 10, 12, 11), 0x86c5_b52f);
        assert_eq!(amomaxu(4, false, false, 10, 12, 11), 0xe0c5_a52f);
    }

    #[test]
    fn amo_matches_existing_handwritten_encodings() {
        // 与 dcc 现存手写常量逐字节一致（amoswap.w / amoadd.d，无 aq/rl）。
        assert_eq!(amo(amo_funct5::SWAP, 4, false, false, 10, 12, 11), 0x08c5_a52f);
        assert_eq!(amo(amo_funct5::ADD, 8, false, false, 10, 12, 11), 0x00c5_b52f);
        assert_eq!(amominu(4, false, false, 10, 12, 11), 0xc0c5_a52f);
        assert_eq!(amo(amo_funct5::MAX, 8, false, false, 10, 12, 11), 0xa0c5_b52f);
    }

    // ── F/D：期望值来自 riscv64-linux-gnu-as -march=rv64g 的真实产物 ──
    // rd=fa0(10), rs1=fa1(11), rs2=fa2(12), rs3=fa3(13)

    #[test]
    fn f_arith() {
        assert_eq!(fadd(FMT_S, 10, 11, 12, rm::DYN), 0x00c5_f553);
        assert_eq!(fadd(FMT_D, 10, 11, 12, rm::DYN), 0x02c5_f553);
        assert_eq!(fsub(FMT_S, 10, 11, 12, rm::DYN), 0x08c5_f553);
        assert_eq!(fsub(FMT_D, 10, 11, 12, rm::DYN), 0x0ac5_f553);
        assert_eq!(fmul(FMT_S, 10, 11, 12, rm::DYN), 0x10c5_f553);
        assert_eq!(fmul(FMT_D, 10, 11, 12, rm::DYN), 0x12c5_f553);
        assert_eq!(fdiv(FMT_S, 10, 11, 12, rm::DYN), 0x18c5_f553);
        assert_eq!(fdiv(FMT_D, 10, 11, 12, rm::DYN), 0x1ac5_f553);
        assert_eq!(fsqrt(FMT_S, 10, 11, rm::DYN), 0x5805_f553);
        assert_eq!(fsqrt(FMT_D, 10, 11, rm::DYN), 0x5a05_f553);
        // RNE 静态舍入（编译器默认，不实现 fenv 时的正确选择）
        assert_eq!(fadd(FMT_D, 10, 11, 12, rm::RNE), 0x02c5_8553);
    }

    #[test]
    fn f_sign_minmax_cmp() {
        assert_eq!(fsgnj(FMT_S, 0, 10, 11, 12), 0x20c5_8553);
        assert_eq!(fsgnj(FMT_S, 1, 10, 11, 12), 0x20c5_9553);
        assert_eq!(fsgnj(FMT_S, 2, 10, 11, 12), 0x20c5_a553);
        assert_eq!(fsgnj(FMT_D, 0, 10, 11, 12), 0x22c5_8553);
        assert_eq!(fsgnj(FMT_D, 1, 10, 11, 12), 0x22c5_9553);
        assert_eq!(fsgnj(FMT_D, 2, 10, 11, 12), 0x22c5_a553);
        assert_eq!(fminmax(FMT_S, 0, 10, 11, 12), 0x28c5_8553);
        assert_eq!(fminmax(FMT_D, 1, 10, 11, 12), 0x2ac5_9553);
        assert_eq!(fcmp(2, FMT_S, 10, 11, 12), 0xa0c5_a553); // feq.s
        assert_eq!(fcmp(1, FMT_D, 10, 11, 12), 0xa2c5_9553); // flt.d
        assert_eq!(fcmp(0, FMT_S, 10, 11, 12), 0xa0c5_8553); // fle.s
        assert_eq!(fclass(FMT_S, 10, 11), 0xe005_9553);
        assert_eq!(fclass(FMT_D, 10, 11), 0xe205_9553);
    }

    #[test]
    fn f_mv_and_cvt() {
        assert_eq!(fmv_x_f(FMT_S, 10, 11), 0xe005_8553); // fmv.x.w
        assert_eq!(fmv_x_f(FMT_D, 10, 11), 0xe205_8553); // fmv.x.d
        assert_eq!(fmv_f_x(FMT_S, 10, 11), 0xf005_8553); // fmv.w.x
        assert_eq!(fmv_f_x(FMT_D, 10, 11), 0xf205_8553); // fmv.d.x

        // float -> int（as 默认 rm=dyn=7）
        assert_eq!(fcvt_to_int(FMT_S, 0, 10, 11, rm::DYN), 0xc005_f553); // fcvt.w.s
        assert_eq!(fcvt_to_int(FMT_S, 1, 10, 11, rm::DYN), 0xc015_f553); // fcvt.wu.s
        assert_eq!(fcvt_to_int(FMT_S, 2, 10, 11, rm::DYN), 0xc025_f553); // fcvt.l.s
        assert_eq!(fcvt_to_int(FMT_S, 3, 10, 11, rm::DYN), 0xc035_f553); // fcvt.lu.s
        assert_eq!(fcvt_to_int(FMT_D, 0, 10, 11, rm::DYN), 0xc205_f553); // fcvt.w.d
        assert_eq!(fcvt_to_int(FMT_D, 1, 10, 11, rm::DYN), 0xc215_f553); // fcvt.wu.d
        assert_eq!(fcvt_to_int(FMT_D, 2, 10, 11, rm::DYN), 0xc225_f553); // fcvt.l.d
        assert_eq!(fcvt_to_int(FMT_D, 3, 10, 11, rm::DYN), 0xc235_f553); // fcvt.lu.d

        // int -> float（as 对 .w 形式用 rm=RNE）
        assert_eq!(fcvt_from_int(FMT_S, 0, 10, 11, rm::DYN), 0xd005_f553); // fcvt.s.w
        assert_eq!(fcvt_from_int(FMT_S, 1, 10, 11, rm::DYN), 0xd015_f553); // fcvt.s.wu
        assert_eq!(fcvt_from_int(FMT_S, 2, 10, 11, rm::DYN), 0xd025_f553); // fcvt.s.l
        assert_eq!(fcvt_from_int(FMT_S, 3, 10, 11, rm::DYN), 0xd035_f553); // fcvt.s.lu
        assert_eq!(fcvt_from_int(FMT_D, 0, 10, 11, rm::RNE), 0xd205_8553); // fcvt.d.w
        assert_eq!(fcvt_from_int(FMT_D, 1, 10, 11, rm::RNE), 0xd215_8553); // fcvt.d.wu
        assert_eq!(fcvt_from_int(FMT_D, 2, 10, 11, rm::DYN), 0xd225_f553); // fcvt.d.l
        assert_eq!(fcvt_from_int(FMT_D, 3, 10, 11, rm::DYN), 0xd235_f553); // fcvt.d.lu

        // float <-> float
        assert_eq!(fcvt_fmt(FMT_S, FMT_D, 10, 11, rm::DYN), 0x4015_f553); // fcvt.s.d
        assert_eq!(fcvt_fmt(FMT_D, FMT_S, 10, 11, rm::RNE), 0x4205_8553); // fcvt.d.s
    }

    #[test]
    fn f_fma() {
        assert_eq!(fma(fma_op::FMADD, FMT_S, 10, 11, 12, 13, rm::DYN), 0x68c5_f543);
        assert_eq!(fma(fma_op::FMSUB, FMT_S, 10, 11, 12, 13, rm::DYN), 0x68c5_f547);
        assert_eq!(fma(fma_op::FNMSUB, FMT_S, 10, 11, 12, 13, rm::DYN), 0x68c5_f54b);
        assert_eq!(fma(fma_op::FNMADD, FMT_S, 10, 11, 12, 13, rm::DYN), 0x68c5_f54f);
        assert_eq!(fma(fma_op::FMADD, FMT_D, 10, 11, 12, 13, rm::DYN), 0x6ac5_f543);
        assert_eq!(fma(fma_op::FNMADD, FMT_D, 10, 11, 12, 13, rm::DYN), 0x6ac5_f54f);
    }

    #[test]
    fn f_load_store() {
        assert_eq!(fl(FMT_S, 10, 11, 8), 0x0085_a507); // flw
        assert_eq!(fl(FMT_D, 10, 11, 8), 0x0085_b507); // fld
        assert_eq!(fs(FMT_S, 10, 11, 8), 0x00a5_a427); // fsw
        assert_eq!(fs(FMT_D, 10, 11, 8), 0x00a5_b427); // fsd
    }

    #[test]
    fn j_and_u_types() {
        // lui a0, 0x12345  →  0x12345537
        assert_eq!(u_type(OP_LUI, 10, 0x12345), 0x1234_5537);
        // jal ra, +8  →  0x008000ef（rd=ra 落 bit7, opcode 0x6f）
        assert_eq!(j_type(OP_JAL, 1, 8), 0x0080_00ef);
    }
}
