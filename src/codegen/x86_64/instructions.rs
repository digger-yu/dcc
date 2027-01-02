// src/codegen/x86_64/instructions.rs
// Low-level x86_64 machine code emission methods for Codegen
// Core instruction encoding: mov, arithmetic, logic, stack, jumps, labels

use crate::ast::{AddrSpace, Expr, Type};
use crate::codegen::shared::asm_operand::Width;
use crate::codegen::x86_64::codegen::JumpKind;
use crate::codegen::x86_64::codegen::PendingJump;
use crate::codegen::x86_64::emit::gas::{
    dec_imm as gas_dec_imm, gp as gas_gp, mem_disp as gas_mem_disp,
    modrm_disp_bytes as gas_modrm_disp_bytes, REG16 as GAS_REG16, REG32 as GAS_REG32,
    REG64 as GAS_REG64, REG8 as GAS_REG8, XMM as GAS_XMM,
};
use crate::codegen::x86_64::insn::BoolExpect;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{
    AluOp, MemOperand, Operand as OpcodeOperand, SimdArithOp, SimdWidth, X86_64Opcode,
};
use crate::codegen::x86_64::Codegen;
use crate::codegen::x86_64::SlotSec;
use crate::semantics::ObjectResolver;

/// 生成期新增家超出帧额度的诊断码（与 `report_internal_bug` 同一条上报通道）。
/// 它是后端不变量破坏，不是用户代码错误；详见 `check_frame_budget`。
const DIAG_FRAME_BUDGET: &str = "E1128";

/// 单个 volatile / 段限定局部最多枚举多少个 8 字节槽。
///
/// 上限只与**枚举成本**有关：路径上被跟踪的槽事实本来就只有 16 个，大对象的访问又都是
/// `[r13+base+index]` 形态（带 index 一律不算帧槽）。超过上限就整体关闭本函数的槽事实，
/// 宁可少削几条，也不把编译时间变成槽数的线性函数。
pub(crate) const VOLATILE_SLOT_CAP: i64 = 128;

// REX prefix encoding helpers
#[inline]
fn rex_w() -> u8 {
    0x48
}
#[inline]
fn rex_r() -> u8 {
    0x4C
}
#[inline]
fn rex_b() -> u8 {
    0x41
}
#[inline]
fn rex_rb() -> u8 {
    0x4D
}
#[inline]
fn rex_xb() -> u8 {
    0x45
}
#[inline]
fn rex_wb() -> u8 {
    0x49
}
#[inline]
fn rex_wr() -> u8 {
    0x4C
}

// Encode full REX prefix
fn encode_rex_full(w: bool, r: u8, x: u8, b: u8) -> Option<u8> {
    let mut rex = 0x40u8;
    let mut needed = false;
    if w {
        rex |= 0x08;
        needed = true;
    }
    if r >= 8 {
        rex |= 0x04;
        needed = true;
    }
    if x >= 8 {
        rex |= 0x02;
        needed = true;
    }
    if b >= 8 {
        rex |= 0x01;
        needed = true;
    }
    if needed {
        Some(rex)
    } else {
        None
    }
}

/// 发射层窥孔看到的「上一条已发指令」。
///
/// 只保留**相邻两条即可证明等价**所需的分类与字节，不做活性分析：
/// 窥孔的结论不得依赖「之后还会不会读这个号」这类未来事实。
/// 「上一条」一旦跨过标签定义 / 裸字节发射 / 函数边界就必须失效（否则
/// 被删的那条可能正是某个跳转的落点）。
pub(crate) struct PeepLast {
    kind: PeepKind,
    bytes: Vec<u8>,
    /// 这条指令在 `code` 里的起始偏移。只给「回删死指令」用：
    /// `peep_last` 永远是最后一条已发指令，它之后没有别的字节，
    /// 而 `label()` / `emit()`（裸字节）都会把它清空 —— 所以被删的
    /// 那条不可能是任何跳转的落点。
    pc: u64,
    /// 这条指令是「幂等搬运」（mov/movzx/movsx/lea，不读标志、无副作用）。
    /// 两条完全相同的幂等搬运连着发，第二条可以直接不发。
    idempotent: bool,
    /// 重复一条**自己**也恒等：目的号不出现在源操作数的寻址里。
    ///
    /// `idempotent` 不够用，因为它只说「指令本身不改标志」，而「重复两条后状态不变」
    /// 还要求第一次没改掉第二次读的东西。反例（实测 llex.c 一共 5 处，直接导致
    /// `print("hello")` 报 `malformed number`）：`mov (%rax), %rax` —— 第一次已经把
    /// `%rax` 换成了指针对应的内容，第二次读的是**新地址**，少读一级。
    repeat_safe: bool,
    /// 这条指令在编码时**登记了符号补丁**（.text 里的待修正位置）。
    ///
    /// 这是「字节相同」之外必须额外问的一道：RIP 相对搬运的 disp32 在字节里就是
    /// `00 00 00 00` 占位，真实偏移靠补丁填 —— 于是 `mov %eax,d(%rip)` 与
    /// `mov %eax,b(%rip)` 字节全同，却写进两个不同的对象。
    /// 而 `encode_bytes()` 在编码当时就把补丁按 disp32 位置记进台账，窥孔却是在编码
    /// **之后**才决定「这条不发」：指令没了、台账还在，链接器会在那个位置写 4 字节，
    /// 覆盖的是**下一条指令的 ModRM 字节**（实测链式全局赋值 `d = b = 1;` 间歇 SEGV，
    /// 且 exe 字节确定、跑不跑得起取决于运行环境继承的寄存器值）。
    carries_reloc: bool,
    /// 这条指令之后，该寄存器低 32 位就是值、高 32 位确定为 0（32 位写自动零
    /// 扩展，或 movzx 到 64 位）。下一条同号 `mov r32,r32` 因此是纯冗余。
    /// 只认「整条写该号」的显式形态，不猜调用返回等 ABI 边界。
    zero_ext_dst: Option<u8>,
    /// `mov disp(%r13), reg` / `mov reg, disp(%r13)` 的 (写槽?, 偏移, 号, 32 位?)。
    slot_rw: Option<(bool, i64, u8, bool)>,
}

/// 「最后一条已发字节就是这条无条件跳转」的记录（`jmp L; L:` 的删除依据）。
///
/// 为什么需要一条独立记录而不复用 [`PeepLast`]：窥孔窗口的语义是「上一条**逻辑**
/// 指令」，它在 `label()` 处被清空（那条指令可能是别处跳进来的落点，删不得）。
/// 这里要判的恰好相反 —— 跳转的**目标**就是紧接着的这个标号，于是它不可能是任何
/// 别处跳进来的落点：`jmp` 只是把自己让给落空边。
///
/// 失效方式与窥孔同源（`emit_bytes` 清空）：「中间又发了任何字节」（含对齐 NOP、
/// 段前缀、数据指令）就不再是「紧挨着」。这条纪律让删除只需回答两个问题：
/// 这条 jmp 是不是最后 5 个字节，以及它的目标标号是不是此刻要定义的这个。
pub(crate) struct TailJmp {
    /// 这条 `jmp rel32` 在 `code` 里的起始偏移（删除点）。
    pc: u64,
    /// 跳转目标的文本名（与 `PendingJump::target` 同一个串）。
    target: String,
    /// 这条 jmp 之后、删除之前**已经登记过的标号**（`jmp .L; .La: .Lb:` 形状）。
    ///
    /// 它们的位置被记成了 `pc + 5`，删掉那 5 个字节就必须一起挪到 `pc` ——
    /// 否则之后按名回填的跳转会落到 jmp 的**最后一个字节**上（实测 `jl` 落进
    /// 下一条 `mov` 的第 4 个字节，`speedtest1 --verify` 当场 SIGILL）。
    tail_labels: Vec<String>,
}

/// 「削掉紧挨在标号前的 `jmp 该标号`」的开关（默认开；`DCC_TAILJMP=0` 关，用于 A/B）。
fn tail_jmp_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_TAILJMP")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PeepKind {
    /// `mov %src, %dst`（64 位，寄存器到寄存器）
    MovRr { dst: u8, src: u8 },
    /// `mov %src32, %dst32`（32 位形态；写目的同时零扩展高 32 位）
    MovRr32 { dst: u8, src: u8 },
    /// `movzx/movsx %src, %dst`（64 位目的，寄存器到寄存器）
    MovExtRr { dst: u8, src: u8 },
    /// `mov %src, disp(%r13)`（64 位，写帧槽）
    StoreSlot { off: i64, src: u8 },
    /// `mov disp(%r13), %dst`（64 位，读帧槽）
    LoadSlot { off: i64, dst: u8 },
    /// `mov $imm, %dst`（`mov_imm` 的两条形态：C7 /0 与 B8+r movabs）
    MovImm { dst: u8 },
    /// 32 位 mov 的**内存源**形态（`mov dst32, [mem]`）：目的被整字写入，
    /// 高 32 位自动零扩展。
    LoadR32 { dst: u8 },
    /// **符号扩展**到 64 位的内存读（`movsxd r64, DWORD PTR [mem]`）：目的整字被写，
    /// 但高 32 位是符号位而不是零。它不能归到 `LoadR32`：那条自反搬运去重规
    /// 则的前提是「上一条已经把高 32 位清掉了」，把符号扩展装载当成它就会把紧随
    /// 其后的零扩展当冗余删掉（实测：`(unsigned)gv` 参与 64 位运算时四个优化档位
    /// 都与 gcc 不一致，而同一表达式落在 `%rax` 时是对的）。
    LoadS32 { dst: u8 },
    /// `add $imm32, %dst`（`add_reg_byte_offset` 的唯一形态，REX.W 0x81 /0 id）：
    /// 只用于「把偏移折进下一条访存的位移」（见 `fold_addr_add_into_load`）。
    AddImm { dst: u8, imm: i64 },
    /// `lea disp(%base), %dst`（`lea_reg_base_disp` 的无 index 形态）：
    /// 用于把紧随其后的自反装载继续折成 `mov disp(%base), %dst`。
    LeaBaseDisp { dst: u8, base: u8, disp: i32 },
    /// 其它一切（不参与窥孔）
    Other,
}

impl PeepKind {
    fn is_mov(self) -> bool {
        !matches!(self, PeepKind::Other)
    }
}

impl Codegen {
    /// 是不是「幂等搬运」：重复一次不改变任何状态的指令。
    ///
    /// 只认 mov/movzx/movsx/lea 助记符，**并且要求显式写了两个操作数（含逗号）**。
    /// 逗号这一条不是格式洁衡：`movsb` / `movsq` / `movsd` / `movsl` 既是 SSE/整数
    /// 搬运的名字，也是**字符串指令**的名字，而字符串指令隐式读写 rsi/rdi/rcx，
    /// 连发两条就是搬两个单元 —— 删掉第二条就少搬一字节。实测（llex.c，字符串
    /// 常量规整）：只看助记符前缀时 `print("hello")` 都跑不起来，报 `malformed
    /// number near 'p\x..\x..'`，因为词法器读到的缓冲区少拷了一截。
    /// 字符串指令的 GAS 文本没有操作数（`rep` 前缀形式首 token 是 `rep`），
    /// 所以「含逗号」正好把两类同名指令分开。
    fn is_idempotent_move(gas: Option<&str>) -> bool {
        let Some(g) = gas else { return false };
        let mut it = g.split_whitespace();
        let mn = it.next().unwrap_or("");
        if !(mn.starts_with("mov") || mn == "lea") {
            return false;
        }
        // 操作数部分必须存在且是两个（`a, b`）。`%fs:0x28, %rax` 这类也含逗号。
        let ops = g.split_once(' ').map(|(_, rest)| rest).unwrap_or("");
        ops.contains(',')
    }

    /// .text 符号补丁台账的**总长度**。只用于「这条指令有没有登记补丁」的差分比较，
    /// 不关心具体是哪一张表。
    ///
    /// 为什么用「台账长度变化」而不是「看 opcode 是不是 RIP 相对」：登记点分散在
    /// 多条编码路径里（`asm/enc_mov.rs`、`asm/enc_ctrl.rs` 等），形态上认漏一种就是
    /// 静默错值；而台账是这些路径的**汇聚点**，长度变了就是它登了记。宁保守：
    /// 多认一张表只会少削一条。
    ///
    /// 维护约束：新增面对 .text 的补丁登记表必须并进这里，漏一张等于把这道防线
    /// 关掉一半。
    fn text_patch_ledger_len(&self) -> usize {
        self.pending_data_rels.len()
            + self.pending_data_rels_with_off.len()
            + self.pending_sib_data_rels.len()
            + self.pending_sym_rip_rels.len()
            + self.pending_func_rels.len()
            + self.pending_func_addr_rels.len()
            + self.pending_code_rels.len()
            + self.pending_asm_abs32_rels.len()
            + self.pending_tls_rels.len()
            + self.pending_data64_rels.len()
            + self.pending_data_textlabel_rels.len()
            + self.pending_data_rodata_rels.len()
            + self.pending_rodata_rels.len()
            + self.pending_label_diff_rels.len()
            + self.pending_custom_sec_rels.len()
    }

    /// 窥孔分级开关：`DCC_PEEP=0` 全关，`1` 只开「相邻同字节」一条，`2` 再加
    /// 寄存器往返，`3`（默认）再加帧槽往返。分级是为了**能二分定位**：
    /// 窥孔一旦削错，症状是目标程序在别处读垃圾，靠读汇编反推代价极高。
    fn peep_level() -> u8 {
        Self::peep_level_for(2)
    }

    /// 按 `-O` 档位派生窥孔等级：GCC 文档明确 -O0 关掉绝大多数 pass，而
    /// dcc 过去 peephole 一直是固定 3 级、与档位无关。映射取
    /// `O0→0 / O1→1 / O2→3 / O3→3`（O2 及以上保持既有产物字节），
    /// 显式 `DCC_PEEP` 仍然优先，方便 A/B 与二分定位。
    ///
    /// 每档一个 `OnceLock`：同一档内规则不随发射途中变化，四档可在同一进程
    /// 里并行编译而不串味（不新增进程级全局状态）。
    fn peep_level_for(opt: u8) -> u8 {
        static LEVELS: [std::sync::OnceLock<u8>; 4] = [
            std::sync::OnceLock::new(),
            std::sync::OnceLock::new(),
            std::sync::OnceLock::new(),
            std::sync::OnceLock::new(),
        ];
        let slot = &LEVELS[opt.min(3) as usize];
        *slot.get_or_init(|| {
            std::env::var("DCC_PEEP")
                .ok()
                .and_then(|v| v.trim().parse::<u8>().ok())
                .unwrap_or_else(|| match opt.min(3) {
                    0 => 0,
                    1 => 1,
                    _ => 3,
                })
                .min(3)
        })
    }

    /// 重复一条自己是否恒等：目的寄存器不得出现在源操作数的寻址里。
    ///
    /// 两个名字撞车：`movsb`/`movsq`/`movsd`/`movsl` 既是搬运又是字符串指令，而后者
    /// 隐式读写 rsi/rdi/rcx，连发两条就搬两个单元（删一条 = 少搬一字节，实测 llex.c
    /// 词法器读到少拷一截的缓冲区）。字符串指令是 `Raw` 单字节（0xA4 / 0xA5），
    /// 下面的 `bytes.len() == 3` 已把它们排除；`is_idempotent_move` 的「含逗号」
    /// 是同一件事的第二道保险。
    fn peep_repeat_safe(insn: &crate::codegen::x86_64::insn::Insn) -> bool {
        use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
        match &insn.op {
            // reg ← mem：目的号参与寻址时不是自反（`mov (%rax), %rax`）
            X86_64Opcode::MovRm { dst, src, .. } | X86_64Opcode::MovExt { dst, src, .. } => {
                match (dst, src) {
                    (O::Reg(d, _), O::Mem(m)) => {
                        Some(*d) != m.base && m.index.is_none_or(|(i, _)| i != *d)
                    },
                    // mem ← reg：目的不碰寄存器；reg ← reg：自反形态
                    (O::Mem(_), O::Reg(_, _)) | (O::Reg(_, _), O::Reg(_, _)) => true,
                    _ => false,
                }
            },
            // 只认 `Codegen::mov` 的 ModRM.mod=11（寄存器到寄存器）形态。
            // 其余 Raw（内联 asm、字符串指令、序言裸字节）一律不认。
            X86_64Opcode::Raw { bytes, .. } => bytes.len() == 3 && (bytes[2] & 0xC0) == 0xC0,
            _ => false,
        }
    }

    /// 把一条待发指令归类成窥孔用得上的形态。
    ///
    /// 只认**本后端两种确定形态**：`Codegen::mov` 写出的 REX.W 0x8B /r（ModRM.mod=11），
    /// 以及 `load_stack`/`store_stack` 的 `MovRm{B64, [r13+disp]}`。其余一律 `Other` ——
    /// 少认一种只是少削一条，认错一种就是静默错值。
    fn classify_peep(insn: &crate::codegen::x86_64::insn::Insn) -> PeepKind {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
        if let X86_64Opcode::MovRm {
            width: Width::B64,
            dst,
            src,
            rip_relative: false,
        } = &insn.op
        {
            match (dst, src) {
                (O::Reg(d, _), O::Mem(m))
                    if m.base == Some(13) && m.index.is_none() && m.seg.is_none() =>
                {
                    return PeepKind::LoadSlot {
                        off: m.disp as i64,
                        dst: *d,
                    };
                },
                (O::Mem(m), O::Reg(s, _))
                    if m.base == Some(13) && m.index.is_none() && m.seg.is_none() =>
                {
                    return PeepKind::StoreSlot {
                        off: m.disp as i64,
                        src: *s,
                    };
                },
                _ => {},
            }
        }
        if let X86_64Opcode::Raw { bytes, .. } = &insn.op {
            // `Codegen::mov(dst, src)` 的唯一形态：REX.W 0x8B /r，ModRM.mod=11。
            // REX.R 给 dst、REX.B 给 src（两个 >=8 时必须各自独立取位）。
            if bytes.len() == 3
                && bytes[1] == 0x8B
                && (bytes[0] & 0xF8) == 0x48
                && (bytes[2] & 0xC0) == 0xC0
            {
                let src = ((bytes[0] & 1) << 3) | (bytes[2] & 7);
                let dst = (((bytes[0] >> 2) & 1) << 3) | ((bytes[2] >> 3) & 7);
                return PeepKind::MovRr { dst, src };
            }
            // `mov_imm` 的两条形态（`instructions.rs::mov_imm`）：
            //   i32 内: REX.W C7 /0 id → [rex, 0xC7, 0xC0|reg, imm32]（7 字节）
            //   超出:   REX.W B8+r id   → [rex, 0xB8+reg, imm64]（10 字节）
            if bytes.len() == 7
                && (bytes[0] & 0xF8) == 0x48
                && bytes[1] == 0xC7
                && (bytes[2] & 0xF8) == 0xC0
            {
                let dst = ((bytes[0] & 1) << 3) | (bytes[2] & 7);
                return PeepKind::MovImm { dst };
            }
            if bytes.len() == 10 && (bytes[0] & 0xF8) == 0x48 && (0xB8..=0xBF).contains(&bytes[1]) {
                let dst = ((bytes[0] & 1) << 3) | (bytes[1] - 0xB8);
                return PeepKind::MovImm { dst };
            }
            // `mov_imm` 的**第三条**短形：`mov r32, imm32`（B8+r id，5 字节）
            // 与它的 REX.B 形 `41 B8+r id`（6 字节）。32 位写自动零扩展高 32 位 ⇒ 目的整字
            // 被写，满足死写回删对 `MovImm` 的唯一要求（「完整写了 dst」）。不补这一臂
            // 回删就对这一形变瞎，体量省下来的又长回去。
            if bytes.len() == 5 && (0xB8..=0xBF).contains(&bytes[0]) {
                return PeepKind::MovImm {
                    dst: bytes[0] - 0xB8,
                };
            }
            if bytes.len() == 6 && bytes[0] == 0x41 && (0xB8..=0xBF).contains(&bytes[1]) {
                return PeepKind::MovImm {
                    dst: 8 + (bytes[1] - 0xB8),
                };
            }
            // `add $imm32, %r64`（`add_reg_byte_offset` 的唯一形态）：REX.W 0x81 /0 id，
            // mod=11 目的在 r/m。只认 /0（Add）且 imm≠0（`add $0` 根本不会被发出）。
            if bytes.len() == 7
                && (bytes[0] & 0xF8) == 0x48
                && bytes[1] == 0x81
                && (bytes[2] & 0xC0) == 0xC0
                && ((bytes[2] >> 3) & 0x7) == 0
            {
                let dst = ((bytes[0] & 1) << 3) | (bytes[2] & 7);
                let imm = i32::from_le_bytes([bytes[3], bytes[4], bytes[5], bytes[6]]) as i64;
                if imm != 0 {
                    return PeepKind::AddImm { dst, imm };
                }
            }
            // 32 位 reg←reg：0x89 /r（r/m ← reg）与 0x8B /r（reg ← r/m），
            // 无 REX.W。两者的 REX.R/REX.B 各自对应 ModRM.reg / ModRM.r/m。
            // 只认 ModRM.mod=11；带 0x66/0x0F 前缀的形态（16 位 / 双字节）落空。
            let (opc, rex, mi): (u8, u8, usize) = match bytes.len() {
                2 => (bytes[0], 0, 1),
                3 if (bytes[0] & 0xF0) == 0x40 && (bytes[0] & 0x08) == 0 => (bytes[1], bytes[0], 2),
                _ => (0, 0, 0),
            };
            if (opc == 0x8B || opc == 0x89) && mi != 0 {
                let reg = ((rex & 4) << 1) | ((bytes[mi] >> 3) & 7);
                let rm = ((rex & 1) << 3) | (bytes[mi] & 7);
                if (bytes[mi] & 0xC0) == 0xC0 {
                    let (dst, src) = if opc == 0x8B { (reg, rm) } else { (rm, reg) };
                    return PeepKind::MovRr32 { dst, src };
                }
                if opc == 0x8B {
                    // `mov reg32, [mem]`：目的被整字写入，高 32 位自动零扩展。
                    return PeepKind::LoadR32 { dst: reg };
                }
            }
        }
        // 类型化 LEA（无 index/段/RIP 的相对基址形态）：作为「基址 + 位移」事实，
        // 供紧随其后的自反装载折成带位移装载。
        if let X86_64Opcode::Lea {
            dst: O::Reg(d, Width::B64),
            mem: m,
            rip_relative: false,
        } = &insn.op
        {
            if let Some(base) = m.base {
                if m.index.is_none() && m.seg.is_none() {
                    return PeepKind::LeaBaseDisp {
                        dst: *d,
                        base,
                        disp: m.disp,
                    };
                }
            }
        }
        // 32 位寄存器目的：写目的时高 32 位自动清零。
        //    MovRm B32 + Reg 源 → 自反/reg-reg 搬运
        //    MovRm B32 + Mem 源 → 加载
        //    MovExt 到 B32     → movzx/movsx 到 32 位目的
        if let X86_64Opcode::MovRm {
            width: Width::B32,
            dst: O::Reg(d, _),
            src,
            ..
        } = &insn.op
        {
            return match src {
                O::Reg(s, _) => PeepKind::MovRr32 { dst: *d, src: *s },
                _ => PeepKind::LoadR32 { dst: *d },
            };
        }
        // 扩展搬运（movzx/movsx）：「整条写」只对 **32 位或 64 位目的**成立
        // （32 位写自动零扩展高 32 位）。**`to: B8/B16` 只写低 8/16 位**，
        // 高位保留旧值 —— 把它当完整覆盖会删掉一条仍然可见的上一条写
        // （实测：Lua 用 debug 构建后 `print`/`io` 全成 nil）。所以必须看 `to`。
        //
        // 源为内存时是内存读（可能是 volatile），只能当「本条覆盖」，不能当
        // 「上一条可删」—— 分类里用 `LoadR32` 与 `MovRr32` 把两者分开。
        if let X86_64Opcode::MovExt {
            to,
            sign,
            dst: O::Reg(d, _),
            src,
            ..
        } = &insn.op
        {
            return match (to, src) {
                (Width::B32, O::Reg(s, _)) => PeepKind::MovRr32 { dst: *d, src: *s },
                // 目的只写 32 位 ⇒ 高 32 位自动为零，与符号性无关。
                (Width::B32, _) => PeepKind::LoadR32 { dst: *d },
                (Width::B64, O::Reg(s, _)) => PeepKind::MovExtRr { dst: *d, src: *s },
                // 64 位目的 + 内存源：零扩展与符号扩展必须分开（见 `LoadS32`）。
                (Width::B64, _) if *sign => PeepKind::LoadS32 { dst: *d },
                (Width::B64, _) => PeepKind::LoadR32 { dst: *d },
                _ => PeepKind::Other,
            };
        }
        PeepKind::Other
    }

    /// 指令把 `dst` 低 32 位写成值且高 32 位清零（x86-64 32 位写的硬件语义）。
    fn peep_zero_ext_dst(insn: &crate::codegen::x86_64::insn::Insn) -> Option<u8> {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{AluOp, Operand as O, X86_64Opcode};
        match &insn.op {
            X86_64Opcode::MovRm {
                width: Width::B32,
                dst: O::Reg(d, _),
                ..
            } => Some(*d),
            X86_64Opcode::MovExt {
                sign: false,
                to: Width::B64 | Width::B32,
                dst: O::Reg(d, _),
                ..
            } => Some(*d),
            X86_64Opcode::AluRm {
                op,
                width: Width::B32,
                dst: O::Reg(d, _),
                ..
            } if !matches!(op, AluOp::Cmp | AluOp::Test) => Some(*d),
            X86_64Opcode::ImulRm {
                width: Width::B32,
                dst: O::Reg(d, _),
                ..
            } => Some(*d),
            X86_64Opcode::Shift {
                op: _,
                width: Width::B32,
                dst: O::Reg(d, _),
                ..
            } => Some(*d),
            X86_64Opcode::Raw { bytes, .. } => {
                // mov r32, imm32: B8+r id（5 字节）与 REX.B 形（6 字节）。
                if bytes.len() == 5 && (0xB8..=0xBF).contains(&bytes[0]) {
                    return Some(bytes[0] - 0xB8);
                }
                if bytes.len() == 6 && bytes[0] == 0x41 && (0xB8..=0xBF).contains(&bytes[1]) {
                    return Some(8 + (bytes[1] - 0xB8));
                }
                // 32 位 reg←reg 搬运（无 REX.W）：与 classify_peep 同一解码。
                let (opc, rex, mi): (u8, u8, usize) = match bytes.len() {
                    2 => (bytes[0], 0, 1),
                    3 if (bytes[0] & 0xF0) == 0x40 && (bytes[0] & 0x08) == 0 => {
                        (bytes[1], bytes[0], 2)
                    },
                    _ => (0, 0, 0),
                };
                if (opc == 0x8B || opc == 0x89) && mi != 0 && (bytes[mi] & 0xC0) == 0xC0 {
                    let reg = ((rex & 4) << 1) | ((bytes[mi] >> 3) & 7);
                    let rm = ((rex & 1) << 3) | (bytes[mi] & 7);
                    return Some(if opc == 0x8B { reg } else { rm });
                }
                // Raw movzBL/movzWL 形态（0F B6/B7）：写 32/64 目的都清零高 32 位。
                if bytes.len() >= 3 && bytes[0] == 0x0F && matches!(bytes[1], 0xB6 | 0xB7) {
                    return Some((bytes[2] >> 3) & 7);
                }
                if bytes.len() >= 4
                    && (bytes[0] & 0xF0) == 0x40
                    && bytes[1] == 0x0F
                    && matches!(bytes[2], 0xB6 | 0xB7)
                {
                    let reg = ((bytes[0] & 4) << 1) | ((bytes[3] >> 3) & 7);
                    return Some(reg);
                }
                // Raw 32 位 ALU（无 REX.W）：01/29/21/09/31 的 dst 在 r/m 字段，
                // mod=11 时写入目的并清零高 32 位。
                if !bytes.is_empty() {
                    let (rex, opc, modrm, ok) = match bytes.len() {
                        2 => (0u8, bytes[0], bytes[1], true),
                        3 if (bytes[0] & 0xF0) == 0x40 => (bytes[0], bytes[1], bytes[2], true),
                        _ => (0, 0, 0, false),
                    };
                    if ok
                        && (rex & 0x08) == 0
                        && matches!(opc, 0x01 | 0x29 | 0x21 | 0x09 | 0x31)
                        && (modrm & 0xC0) == 0xC0
                    {
                        let rm = ((rex & 1) << 3) | (modrm & 7);
                        return Some(rm);
                    }
                }
                None
            },
            _ => None,
        }
    }

    /// `mov disp(%r13), reg32/64` 或 `mov reg32/64, disp(%r13)`：
    /// 返回 (是写槽, 槽偏移, 寄存器号, 是否 32 位)。
    fn peep_slot_rw(insn: &crate::codegen::x86_64::insn::Insn) -> Option<(bool, i64, u8, bool)> {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
        let X86_64Opcode::MovRm {
            width,
            dst,
            src,
            rip_relative: false,
        } = &insn.op
        else {
            return None;
        };
        let is32 = match width {
            Width::B32 => true,
            Width::B64 => false,
            _ => return None,
        };
        let mem_ok = |m: &crate::codegen::x86_64::opcode::MemOperand| {
            m.base == Some(13) && m.index.is_none() && m.seg.is_none()
        };
        match (dst, src) {
            (O::Reg(d, _), O::Mem(m)) if mem_ok(m) => Some((false, m.disp as i64, *d, is32)),
            (O::Mem(m), O::Reg(s, _)) if mem_ok(m) => Some((true, m.disp as i64, *s, is32)),
            _ => None,
        }
    }

    /// 当前指令是否被上一条完全控制（可以整条不发）。
    fn peep_is_redundant(
        last: &PeepLast,
        cur: PeepKind,
        cur_bytes: &[u8],
        cur_idem: bool,
        cur_repeat_safe: bool,
        cur_carries_reloc: bool,
        level: u8,
    ) -> bool {
        // 带符号补丁的指令一律不参与窥孔：它的字节里有一个**待修正的占位**，
        // 「字节相同」推不出「语义相同」（`mov %eax,d(%rip)` 与 `mov %eax,b(%rip)`
        // 字节全同）。而补丁已在编码时进台账，删掉指令无法撤回那条记录，
        // 链接期就会把 4 字节写进下一条指令 —— 见 `PeepLast::carries_reloc`。
        if last.carries_reloc || cur_carries_reloc {
            return false;
        }
        // 相邻两条字节完全相同的幂等搬运：mov 不读标志、不产生副作用，第二条不改变
        // 任何状态（包括 `eval_holding` —— 它描述的那个号里的值一模一样）。
        // `repeat_safe` 是必须的：`mov (%rax), %rax` 也「幂等」，但第一次就换了 %rax。
        if level >= 1
            && last.bytes == cur_bytes
            && last.idempotent
            && cur_idem
            && last.repeat_safe
            && cur_repeat_safe
        {
            return true;
        }
        if level < 2 {
            return false;
        }
        match (last.kind, cur) {
            // `mov x→y` 后 `mov y→x`：第二条把 x 写回它本来的值（恒等），
            // 第一条写入 y 的效果必须保留 —— 所以删的是第二条，不是第一条。
            (PeepKind::MovRr { dst: y, src: x }, PeepKind::MovRr { dst: x2, src: y2 })
                if x2 == x && y2 == y =>
            {
                true
            },
            // 写槽后立刻读同一槽：load 的结果就是刚写进去的那个号。
            (PeepKind::StoreSlot { off: o1, src: s }, PeepKind::LoadSlot { off: o2, dst: d })
                if level >= 3 && o1 == o2 && s == d =>
            {
                true
            },
            // 读槽后立刻写回同一槽：槽里仍是读出来的那个值，写回是恒等。
            (PeepKind::LoadSlot { off: o1, dst: d }, PeepKind::StoreSlot { off: o2, src: s })
                if level >= 3 && o1 == o2 && d == s =>
            {
                true
            },
            _ => false,
        }
    }

    /// 「地址加法」折进紧随其后的访存位移：`add $N, %rX` + `mov (%rX), %rX`
    /// ⇒ `mov N(%rX), %rX`（一条都不多，少一条 `add`）。
    ///
    /// 为什么值得做：成员访问链（`p->a->b`）的发射形态是「基址算到 dst → `add $off`
    /// → 自反装载」，SQLite 单 TU 里这个 7 字节 `add` + 自反装载对出现 1.7 万次，
    /// 而它正是 gcc 的 `mov off(%reg), %reg` 一条。折掉它既省一条指令，也省掉
    /// 一条与后续访存串行的依赖边。
    ///
    /// 语义边界（三条，缺一条就不是「等价」而是「改值」）：
    ///   1. 被折的是**紧邻的上一条**（`peep_last`），且它仍是最后一条字节 ——
    ///      `label()` / 裸字节 / 函数边界都会清空 `peep_last`，所以它不可能是跳转落点；
    ///   2. 装载的**目的号就是被加的号**（自反形态）：装载整字写回它，`add` 的结果
    ///      在装载之后没有任何读者，删掉它不改变任何后续读；
    ///   3. 基址的 r/m 字段不能是 4/5（`rsp`/`r12` 要 SIB、`rbp`/`r13` 的 mod=00 是
    ///      RIP 相对）—— 这些形态直接放弃，不做字节手术。
    ///
    /// `add` 会写标志位，但本后端「条件码只用一次、且只紧跟 cmp/test」(`last_cmp`)，
    /// 而本条是 `mov`/`movzx`/`movsxd`（不读标志），所以删掉那次标志写没有观察者。
    /// 开关：`DCC_ADDR_FOLD=0` 关闭（默认开）。
    fn fold_addr_add_into_load(&mut self, insn: &Insn) -> Option<Insn> {
        if !addr_fold_on() {
            return None;
        }
        let last = self.peep_last.as_ref()?;
        let PeepKind::AddImm { dst, imm } = last.kind else {
            return None;
        };
        // rsp 的加减属于调用/帧账本（`stack_shift`），绝不在这里折。
        if last.carries_reloc || dst == 4 {
            return None;
        }
        // 被折的那条必须仍是最后一条字节，否则 `truncate` 会削掉别的东西。
        if self.code.len() as u64 != last.pc + last.bytes.len() as u64 {
            return None;
        }
        // 类型化装载形态（`MovRm` / `MovExt` 的内存源）：`emit_load_mem` 一族用它们
        // 发 `movq (%rax), %rax` / `movsxd (%rax), %rax`。同一形状在 `-S` 里是后缀式
        // 助记符、字节也在编码期才生成，`decode_self_load` 看不到 —— 但操作数结构是
        // 显式的，折位移只需改 `MemOperand.disp`，比字节手术更稳。
        if addr_fold_typed_on() {
            if let Some(out) = Self::fold_typed_self_load(insn, dst, imm) {
                self.code.truncate(last.pc as usize);
                self.insn_records.pop();
                // `add` 回撤后，它前面那条指令重新成为「最后一条已发指令」：
                // 基址搬运折叠靠这条记录继续回撤（见 `fold_copy_base_into_load`）。
                self.peep_last = self.peep_prev.take();
                self.eval_holding = None;
                if std::env::var_os("DCC_ADDR_FOLD_TRACE").is_some() {
                    eprintln!(
                        "[addrfold] typed {} += {imm} @{:x}",
                        GAS_REG64[(dst & 15) as usize],
                        self.code.len()
                    );
                }
                return Some(out);
            }
        }
        let X86_64Opcode::Raw { bytes, .. } = &insn.op else {
            return None;
        };
        let (reg, base, modrm_pos, old_disp) = Self::decode_self_load(bytes)?;
        if reg != dst || base != dst {
            return None;
        }
        // 位移必须落在 i32（`add` 的 imm 本来就是 i32，这里只是把不变量写明）；
        // 装载自带位移时两段相加同样按 i32 检查。
        if imm < i32::MIN as i64 || imm > i32::MAX as i64 {
            return None;
        }
        let new_disp = old_disp.checked_add(imm)?;
        if new_disp < i32::MIN as i64 || new_disp > i32::MAX as i64 {
            return None;
        }
        let gas = insn.gas_text.as_deref()?;
        let base_name = GAS_REG64[(base & 15) as usize];
        let old_mem = gas_mem_disp(base, old_disp);
        if gas.matches(&old_mem).count() != 1 {
            return None;
        }
        let new_gas = gas.replacen(&old_mem, &gas_mem_disp(base, new_disp), 1);
        let mut out = bytes[..modrm_pos].to_vec();
        let (modrm, disp_bytes) = gas_modrm_disp_bytes(reg & 7, base, new_disp);
        out.push(modrm);
        out.extend_from_slice(&disp_bytes);
        // 回撤那条 `add`：字节、记录、（-S 的唯一真源）、窥孔窗口。
        self.code.truncate(last.pc as usize);
        self.insn_records.pop();
        self.peep_last = self.peep_prev.take();
        self.eval_holding = None;
        if std::env::var_os("DCC_ADDR_FOLD_TRACE").is_some() {
            eprintln!("[addrfold] {base_name} += {imm} @{:x}: {new_gas}", self.code.len());
        }
        Some(Insn::raw_with_gas(&out, &new_gas))
    }

    /// 「基址搬运」折进紧随其后的自反装载：`mov %rA, %rB` + `mov disp(%rB), %rB`
    /// ⇒ `mov disp(%rA), %rB`（少一条搬运）。
    ///
    /// 为什么这是根因 B 的一般形状：成员访问的发射路径先把基址复制进 `%rax`
    /// （`gen_expr_member_rvalue` → `gen_expr(expr, dst)`），再按字段位移装载；
    /// 当 `add` 已被 [`Self::fold_addr_add_into_load`] 折进位移后，剩下的正是
    /// `mov %rbx,%rax; mov 0x18(%rax),%rax` 这一对（gcc 只有后者）。
    ///
    /// 语义边界（缺一条就可能改值或改寄存器内容）：
    ///   1. 上一条必须是 64 位 `mov`（`PeepKind::MovRr`）且仍是最后一条字节；
    ///   2. 本条的**目的号就是被复制的号**（自反）：装载整字写回它，搬运的结果在
    ///      装载之后没有读者，删掉它不改变任何后续读；
    ///   3. 本条必须**整字写**目的（`MovRm` 的 B32/B64、`MovExt` 的 B64 目的）。
    ///      B8/B16 的 `MovRm` 只写低半，删掉搬运会留下高半的旧值；
    ///   4. 内存操作数不许把目的号当 index、不许有段前缀 —— 那些形态里被复制的号
    ///      还有第二个读点，删掉搬运就改了地址。
    ///
    /// 不读/写标志位，也不碰 `rsp` 账。
    fn fold_copy_base_into_load(&mut self, insn: &Insn) -> Option<Insn> {
        if !copy_fold_on() {
            return None;
        }
        let last = self.peep_last.as_ref()?;
        let PeepKind::MovRr { dst, src } = last.kind else {
            return None;
        };
        if dst == src || dst == 4 || dst == 13 || last.carries_reloc {
            return None;
        }
        if self.code.len() as u64 != last.pc + last.bytes.len() as u64 {
            return None;
        }
        // 手写字节形态（`emit_load_mem` 一族与 `fold_addr_add_into_load` 的产物）：
        // 解出 reg/base/disp 后重编 ModRM，只换基址号。
        if let X86_64Opcode::Raw { bytes, .. } = &insn.op {
            let (out_bytes, reg) = Self::raw_load_rebase(bytes, dst, src)?;
            if reg != dst {
                return None;
            }
            let gas = insn.gas_text.as_deref()?;
            let old = format!("({})", GAS_REG64[(dst & 15) as usize]);
            let new = format!("({})", GAS_REG64[(src & 15) as usize]);
            if gas.matches(&old).count() != 1 {
                return None;
            }
            let new_gas = gas.replacen(&old, &new, 1);
            self.code.truncate(last.pc as usize);
            self.insn_records.pop();
            self.peep_last = None;
            self.peep_prev = None;
            self.eval_holding = None;
            if std::env::var_os("DCC_COPY_FOLD_TRACE").is_some() {
                eprintln!("[copyfold] raw {new_gas} @{:x}", self.code.len());
            }
            return Some(Insn::raw_with_gas(&out_bytes, &new_gas));
        }
        let (base, index, seg) = match &insn.op {
            X86_64Opcode::MovRm {
                dst: OpcodeOperand::Reg(d, w),
                src: OpcodeOperand::Mem(m),
                ..
            } if *d == dst && matches!(w, Width::B32 | Width::B64) => (m.base, m.index, m.seg),
            X86_64Opcode::MovExt {
                to: Width::B64,
                dst: OpcodeOperand::Reg(d, _),
                src: OpcodeOperand::Mem(m),
                ..
            } if *d == dst => (m.base, m.index, m.seg),
            _ => return None,
        };
        if base != Some(dst) || matches!(index, Some((i, _)) if i == dst) || seg.is_some() {
            return None;
        }
        let mut out = insn.clone();
        match &mut out.op {
            X86_64Opcode::MovRm {
                src: OpcodeOperand::Mem(m),
                ..
            }
            | X86_64Opcode::MovExt {
                src: OpcodeOperand::Mem(m),
                ..
            } => {
                m.base = Some(src);
            },
            _ => unreachable!(),
        }
        // 文本必须与字节同源：基址换了，gas 文本就过期了。
        out.gas_text = None;
        // 回撤那条搬运：字节、记录、窥孔窗口。
        self.code.truncate(last.pc as usize);
        self.insn_records.pop();
        self.peep_last = None;
        self.peep_prev = None;
        self.eval_holding = None;
        if std::env::var_os("DCC_COPY_FOLD_TRACE").is_some() {
            eprintln!(
                "[copyfold] {} -> {} @{:x}",
                GAS_REG64[(src & 15) as usize],
                GAS_REG64[(dst & 15) as usize],
                self.code.len()
            );
        }
        Some(out)
    }

    /// 「先复制基址、再加立即数偏移」合成一条 `lea`：
    /// `mov %src,%dst` + `add $imm,%dst` ⇒ `lea imm(%src),%dst`（少一条搬运）。
    ///
    /// 在发射 `add` 时就折叠（`add` 自己通常不携带位置敏感信息）；随后若紧接自反
    /// 装载，[`Self::fold_lea_self_load`] 会把 `lea` 再折进装载位移，三条变一条。
    /// 判据：上一条是 64 位 `MovRr` 且仍是最后一条字节，本条是 `AddImm` 且目的相同；
    /// 不碰 `rsp` 账，也不动 `r13` 帧基址。回撤搬运时同步弹出它的 `insn_records` 与
    /// L1 预演 trace，保证 `-S`/L1 的指令序与真实字节同源。
    fn fold_mov_add_to_lea(&mut self, insn: &Insn) -> Option<Insn> {
        if !mov_add_lea_on() {
            return None;
        }
        let PeepKind::AddImm { dst, imm } = Self::classify_peep(insn) else {
            return None;
        };
        let last = self.peep_last.as_ref()?;
        let PeepKind::MovRr { dst: md, src } = last.kind else {
            return None;
        };
        if md != dst || dst == 4 || src == 4 || dst == 13 || last.carries_reloc {
            return None;
        }
        if self.code.len() as u64 != last.pc + last.bytes.len() as u64 {
            return None;
        }
        if !(i32::MIN as i64..=i32::MAX as i64).contains(&imm) {
            return None;
        }
        if self.insn_records.last().map(|(pc, _)| *pc) != Some(last.pc) {
            return None;
        }
        let last_pc = last.pc;
        let out = Insn::lea_reg_base_disp(dst, src, imm as i32);
        self.code.truncate(last_pc as usize);
        self.insn_records.pop();
        if self.l1_collect {
            let _ = self.l1_trace.pop();
        }
        self.peep_last = self.peep_prev.take();
        self.peep_prev = None;
        self.eval_holding = None;
        if std::env::var_os("DCC_MOV_ADD_LEA_TRACE").is_some() {
            eprintln!(
                "[mov-add-lea] {} + {imm} -> {} @{:x}",
                GAS_REG64[(src & 15) as usize],
                GAS_REG64[(dst & 15) as usize],
                last_pc
            );
        }
        Some(out)
    }

    /// `lea disp(%base), %dst` + 自反装载 `mov off(%dst), %dst`（或
    /// `movsxd/movzx` 到同一目的）⇒ `mov (disp+off)(%base), %dst`（i32 溢出则不折）：
    /// 把 [`Self::fold_mov_add_to_lea`] 产生的基址计算直接折进装载位移，并把成员链
    /// 上原有的第二段位移一起并进去，避免提前折成 `lea` 后少掉原先三条合一的收益。
    fn fold_lea_self_load(&mut self, insn: &Insn) -> Option<Insn> {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
        if !mov_add_lea_on() {
            return None;
        }
        let last = self.peep_last.as_ref()?;
        let PeepKind::LeaBaseDisp { dst, base, disp } = last.kind else {
            return None;
        };
        if last.carries_reloc
            || self.code.len() as u64 != last.pc + last.bytes.len() as u64
            || self.insn_records.last().map(|(pc, _)| *pc) != Some(last.pc)
        {
            return None;
        }
        let mut out = insn.clone();
        let mut folded = match &mut out.op {
            X86_64Opcode::MovRm {
                rip_relative: false,
                width,
                dst: O::Reg(d, _),
                src: O::Mem(m),
            } if *d == dst
                && matches!(width, Width::B32 | Width::B64)
                && m.base == Some(dst)
                && m.index.is_none()
                && m.seg.is_none() =>
            {
                // 装载自己还能带位移（`lea disp(%base),%rX; mov off(%rX),%rX`）；
                // 两段位移按 i32 检查溢出后相加，等价于先算 base+disp 再算 off。
                let nd = disp.checked_add(m.disp)?;
                m.base = Some(base);
                m.disp = nd;
                true
            },
            X86_64Opcode::MovExt {
                rip_relative: false,
                to,
                dst: O::Reg(d, _),
                src: O::Mem(m),
                ..
            } if *d == dst
                && matches!(to, Width::B32 | Width::B64)
                && m.base == Some(dst)
                && m.index.is_none()
                && m.seg.is_none() =>
            {
                let nd = disp.checked_add(m.disp)?;
                m.base = Some(base);
                m.disp = nd;
                true
            },
            _ => false,
        };
        if !folded {
            let X86_64Opcode::Raw { bytes, .. } = &insn.op else {
                return None;
            };
            // 手写字节装载：只收 `mov/movsxd/movzx` 自反、无前缀/SIB 形态（可带
            // disp8/disp32）。新基址是 rsp/r12 时按 SIB 重编码（与
            // `raw_load_rebase` 同口径）；两段位移相加溢出 i32 就不折。
            let (reg, old_base, modrm_pos, old_disp) = Self::decode_self_load_ex(bytes, true)?;
            if reg != dst || old_base != dst {
                return None;
            }
            let old_disp_i32 = i32::try_from(old_disp).ok()?;
            let new_disp = disp.checked_add(old_disp_i32)? as i64;
            let has_rex = matches!(bytes.first(), Some(0x40..=0x4F));
            let opcode_start = usize::from(has_rex);
            let opcode = &bytes[opcode_start..modrm_pos];
            let mut new_bytes: Vec<u8> = Vec::new();
            let mut nrex = if has_rex { bytes[0] & !0x01 & !0x02 } else { 0 };
            if base >= 8 {
                nrex |= 0x01;
            }
            if nrex != 0 {
                if !has_rex {
                    nrex |= 0x40;
                }
                new_bytes.push(nrex);
            }
            new_bytes.extend_from_slice(opcode);
            let disp_v = new_disp;
            let (mod_bits, disp_bytes): (u8, Vec<u8>) = if (-128..=127).contains(&disp_v) {
                (1, vec![disp_v as i8 as u8])
            } else {
                (2, (disp_v as i32).to_le_bytes().to_vec())
            };
            if base == 4 || base == 12 {
                new_bytes.push((mod_bits << 6) | ((reg & 7) << 3) | 4);
                new_bytes.push(0x24);
            } else {
                new_bytes.push((mod_bits << 6) | ((reg & 7) << 3) | (base & 7));
            }
            new_bytes.extend_from_slice(&disp_bytes);
            let gas = insn.gas_text.as_deref()?;
            let old_mem = gas_mem_disp(dst, old_disp);
            if gas.matches(&old_mem).count() != 1 {
                return None;
            }
            let new_gas = gas.replacen(&old_mem, &gas_mem_disp(base, new_disp), 1);
            out = Insn::raw_with_gas(&new_bytes, &new_gas);
            folded = true;
        } else {
            out.gas_text = None;
        }
        if !folded {
            return None;
        }
        let last_pc = last.pc;
        self.code.truncate(last_pc as usize);
        self.insn_records.pop();
        if self.l1_collect {
            let _ = self.l1_trace.pop();
        }
        self.peep_last = self.peep_prev.take();
        self.peep_prev = None;
        self.eval_holding = None;
        Some(out)
    }

    /// 削掉「紧挨着标号、且目标就是这个标号」的无条件跳转。
    ///
    /// 形状：`jmp L` 之后**一个字节都没有**又轮到 `label(L)`。这时控制流无论走
    /// 跳转还是落空都落到同一条指令，`jmp` 本身对机器状态没有任何影响 ⇒ 删掉它
    /// 与保留逐位等价。
    ///
    /// 四条判据（少一条就可能是错值，宁可少删）：
    ///   1. `tail_jmp` 记录仍在 —— 它的失效点与窥孔同源（`emit_bytes`），所以
    ///      「中间又发了任何字节」这件事已经由记录本身排除了（对齐 NOP 也是字节）；
    ///      位置核对 `code.len() == pc + 5` 再把它钉死一次；
    ///   2. 目标名与实际要定义的标号同名；
    ///   3. `pending` 的**最后一条**就是这个跳转、且仍是未修补状态（否则删了字节
    ///      却把补丁留在原地，回填会写坏紧随其后的标号位置）；
    ///   4. 该标号**还没定义过**。已定义 = 这是回边，`label()` 是第二次定义，
    ///      此时这条 `jmp` 是向后跳，删掉就少执行一整个循环体。
    ///
    /// 删掉的账有三本：字节（`code`）、`-S` 的唯一真源（`insn_records`）、
    /// 待回填表（`pending`）。另外把该标号的入边计数减一：它现在只从落空边来，
    /// 而 `R_LABELJOIN` 的取交按 `seen == req` 判「前驱集看全了」—— 少算一条边
    /// 只会让那一处退回「整体清事实」（保守方向），不会让不成立的事实活下来。
    fn drop_tail_jmp_to(&mut self, label: &str) {
        if !tail_jmp_on() {
            return;
        }
        let Some(t) = self.tail_jmp.as_ref() else {
            return;
        };
        if t.target != label {
            // 不是要删的那一条：**不取走**记录。中间可能还夹着别的标号定义
            // （`jmp L; .Lelse: .Ljoin:` 这种同址的连续标号），那些 label 调用不发
            // 字节，`jmp` 仍是最末 5 个字节；真正的失效点只有 `emit_bytes`。
            let name = label.to_string();
            if let Some(t) = self.tail_jmp.as_mut() {
                t.tail_labels.push(name);
            }
            return;
        }
        let (pc, target) = (t.pc, t.target.clone());
        let tail_labels = t.tail_labels.clone();
        if self.code.len() as u64 != pc + 5 {
            return;
        }
        if self.labels.contains_key(label) {
            return;
        }
        let Some(p) = self.pending.last() else {
            return;
        };
        if p.at != pc || p.kind != JumpKind::Jmp || p.target != target {
            return;
        }
        self.tail_jmp = None;
        self.code.truncate(pc as usize);
        self.insn_records.pop();
        self.pending.pop();
        // 同址的连续标号：它们的位置随这 5 个字节一起前移。此刻它们之后还没有
        // 任何字节，所以「按名回填」的那些跳转（含 `.quad` 表项）全部还没定稿 ——
        // 改 `labels` 就是改最终答案。
        for name in &tail_labels {
            if let Some(off) = self.labels.get_mut(name) {
                if *off == pc + 5 {
                    *off = pc;
                }
            }
        }
        if let Some(n) = self.a2_seen.get_mut(label) {
            *n = n.saturating_sub(1);
        }
        if std::env::var_os("DCC_TAILJMP_TRACE").is_some() {
            eprintln!("[tailjmp] drop jmp {label} @{pc:x}");
        }
    }

    /// 取出紧邻的 `add $imm, %base` 并回撤它，返回可折进访存位移的 `imm`。
    ///
    /// 只在**能证明 `base` 在此次访存后已死**的调用点使用（见
    /// `emit_mov_from_mem` 的原子内建路径）。与 [`Self::fold_addr_add_into_load`]
    /// 的区别：后者要求装载目的 == 被加的号（自反），所以删掉 `add` 后那次写
    /// 会被装载覆盖；这里装载写的是**另一个号**，`base` 的旧值会留下来，因此
    /// 必须在调用点先证明没有读者，不能推广成通用规则。
    ///
    /// 回撤的口径与自反折叠逐字相同：字节、`insn_records`、`peep_last`、
    /// `eval_holding`。`add` 已让块内事实对 `base` 记成「未知」，删掉它不会
    /// 让任何事实变得更强，故不需要额外清表。
    fn take_dead_base_add(&mut self, base: u8) -> Option<i64> {
        if !addr_fold_on() {
            return None;
        }
        let last = self.peep_last.as_ref()?;
        let PeepKind::AddImm { dst, imm } = last.kind else {
            return None;
        };
        if dst != base || last.carries_reloc || base == 4 {
            return None;
        }
        if self.code.len() as u64 != last.pc + last.bytes.len() as u64 {
            return None;
        }
        if !(i32::MIN as i64..=i32::MAX as i64).contains(&imm) {
            return None;
        }
        self.code.truncate(last.pc as usize);
        self.insn_records.pop();
        self.peep_last = self.peep_prev.take();
        self.eval_holding = None;
        if std::env::var_os("DCC_ADDR_FOLD_TRACE").is_some() {
            eprintln!(
                "[addrfold] dead-base {} += {imm} @{:x}",
                GAS_REG64[(base & 15) as usize],
                self.code.len()
            );
        }
        Some(imm)
    }

    /// 辨认「基址与目的同号、无 SIB/RIP」的装载形态，返回
    /// `(目的号, 基址号, ModRM 字节位置, 原位移)`。
    ///
    /// 只收本后端确实会发的四族（其余形态少认一种只是少折一条，认错一种就是错值）：
    ///   * `8B /r`（`mov r32/r64, r/m`）—— 32 位目的也整字写（高 32 位自动清零）；
    ///   * `63 /r`（`movsxd r64, r/m32`）；
    ///   * `0F B6/B7/BE/BF /r`（`movzx/movsx` 字节/字）。
    /// 带 0x66 的 16 位目的只写低 16 位，**不整字写** ⇒ 一律不收。
    /// 位移支持 mod=00/01/10（无位移、disp8、disp32），长度必须恰好用尽整条
    /// 指令（多一个字节说明后面还有别的东西）。RIP 相对一律不收。
    ///
    /// `allow_sib=true` 时额外收「SIB base、无 index」的自反装载（`(%r12)` /
    /// `(%rsp)`）：成员访问把地址算进 r12 后紧接 `mov (%r12),%r12d` 是本后端
    /// 的常见形态，而 `fold_lea_self_load` 的重编码本来就支持把基址换回
    /// rbx/r13 等（并在新基址是 rsp/r12 时补 SIB）。其它调用点（尤其
    /// `fold_addr_add_into_load` 的字节手术）仍走 `allow_sib=false`，避免
    /// 在只会写无 SIB ModRM 的路径上认出 SIB 指令却错误重编码。
    fn decode_self_load(bytes: &[u8]) -> Option<(u8, u8, usize, i64)> {
        Self::decode_self_load_ex(bytes, false)
    }

    fn decode_self_load_ex(bytes: &[u8], allow_sib: bool) -> Option<(u8, u8, usize, i64)> {
        let mut i = 0usize;
        match bytes.first() {
            Some(0x66) | Some(0xF2) | Some(0xF3) => return None,
            _ => {},
        }
        let mut rex: u8 = 0;
        if let Some(b) = bytes.first() {
            if (0x40..=0x4F).contains(b) {
                rex = *b;
                i = 1;
            }
        }
        let op0 = *bytes.get(i)?;
        let modrm_pos = if op0 == 0x0F {
            let op1 = *bytes.get(i + 1)?;
            if !matches!(op1, 0xB6 | 0xB7 | 0xBE | 0xBF) {
                return None;
            }
            i + 2
        } else if matches!(op0, 0x8B | 0x63) {
            i + 1
        } else {
            return None;
        };
        let modrm = *bytes.get(modrm_pos)?;
        let modbits = modrm >> 6;
        let rm = modrm & 7;
        if modbits == 3 || (modbits == 0 && rm == 5) {
            return None;
        }
        // SIB 只收「base 寄存器 + 无 index」：index=100 且 REX.X=0 才是「无 index」；
        // SIB.base=4 且 REX.B=0 在 mod=00 时表示「无基址 + disp32」，不是 rsp。
        let (rm_base, sib_len) = if rm == 4 {
            if !allow_sib {
                return None;
            }
            let sib = *bytes.get(modrm_pos + 1)?;
            if (sib & 0x38) != 0x20 || (rex & 0x02) != 0 {
                return None;
            }
            let sb = sib & 7;
            if modbits == 0 && sb == 4 && (rex & 1) == 0 {
                return None;
            }
            (((rex & 1) << 3) | sb, 1usize)
        } else {
            (((rex & 1) << 3) | rm, 0usize)
        };
        let tail = modrm_pos + 1 + sib_len;
        let disp_len = match modbits {
            0 => 0usize,
            1 => 1,
            _ => 4,
        };
        if bytes.len() != tail + disp_len {
            return None;
        }
        let disp = match modbits {
            0 => 0i64,
            1 => *bytes.get(tail)? as i8 as i64,
            _ => i32::from_le_bytes(bytes.get(tail..tail + 4)?.try_into().ok()?) as i64,
        };
        let reg = (((rex >> 2) & 1) << 3) | ((modrm >> 3) & 7);
        Some((reg, rm_base, modrm_pos, disp))
    }

    /// 把一条**手写字节**装载的基址号从 `old_base` 换成 `new_base`，返回
    /// `(新字节, ModRM.reg 里的目的号)`。
    ///
    /// 只认本后端会发出的装载形态：`8B`（mov）、`63`（movsxd）、
    /// `0F B6/B7/BE/BF`（movzx/movsx）；必须有 `mod ∈ {0,1,2}`、无 SIB、无
    /// RIP 相对、无段/宽度前缀，且长度到 disp 结束正好用尽（多一个字节说明后面还
    /// 有别的东西，重编会错位）。它只改 r/m 的基址号与 REX.B，其它位原样保留。
    ///
    /// 新基址是 `rsp/r12` 时必须有 SIB、是 `rbp/r13` 且 mod=00 时必须是 disp8=0：
    /// 这两种都会改编码长度，本通道不做字节手术（少一次折叠而已）。
    fn raw_load_rebase(bytes: &[u8], old_base: u8, new_base: u8) -> Option<(Vec<u8>, u8)> {
        // 段前缀 / 操作数宽度前缀 / SSE 前缀：不支持。
        if matches!(
            bytes.first(),
            Some(0x26 | 0x2e | 0x36 | 0x3e | 0x64 | 0x65 | 0x66 | 0xF2 | 0xF3)
        ) {
            return None;
        }
        let mut i = 0usize;
        let mut rex: u8 = 0;
        if let Some(&b) = bytes.first() {
            if (0x40..=0x4F).contains(&b) {
                rex = b;
                i = 1;
            }
        }
        let op_start = i;
        let op0 = *bytes.get(i)?;
        let opcode_len = if op0 == 0x0F {
            let op1 = *bytes.get(i + 1)?;
            if !matches!(op1, 0xB6 | 0xB7 | 0xBE | 0xBF) {
                return None;
            }
            2
        } else if matches!(op0, 0x8B | 0x63) {
            1
        } else {
            return None;
        };
        let modrm_pos = i + opcode_len;
        let modrm = *bytes.get(modrm_pos)?;
        let modbits = modrm >> 6;
        if modbits == 3 {
            return None;
        }
        let rm = modrm & 7;
        if rm == 4 {
            return None; // SIB
        }
        if modbits == 0 && rm == 5 {
            return None; // RIP 相对
        }
        let disp_len = match modbits {
            0 => 0,
            1 => 1,
            _ => 4,
        };
        if bytes.len() != modrm_pos + 1 + disp_len {
            return None;
        }
        let reg = (((rex >> 2) & 1) << 3) | ((modrm >> 3) & 7);
        let base = ((rex & 1) << 3) | rm;
        if base != old_base {
            return None;
        }
        let needs_sib = matches!(new_base, 4 | 12);
        if !needs_sib && modbits == 0 && matches!(new_base, 5 | 13) {
            return None;
        }
        // SIB 化会多一个字节；本指令还没发射，长度可以变（没有已登记的补丁位置）。
        // `rsp/r12` 作 base 时 mod=00 在 SIB 里表示「无基址、disp32」，所以无位移
        // 形态要同时把 mod 抬到 01 并补一个 0 位移字节。
        let new_mod = if needs_sib && modbits == 0 { 1 } else { modbits };
        // 非 REX 前缀已在入口拒绝，所以输出从空前缀开始，REX 按新基址重算。
        let mut out: Vec<u8> = Vec::new();
        // REX 前缀的基值必须是 `0x40`：原指令没有 REX 而新基址是 r8..r15 时要新建
        // 一个 `0x40 | B`，不能只写 `0x01`（那不是 REX 前缀，整条指令会错位）。
        let mut nrex = if rex == 0 { 0 } else { rex & !0x01 & !0x02 };
        if new_base >= 8 {
            nrex |= 0x01;
        }
        if nrex != 0 {
            if rex == 0 {
                nrex |= 0x40;
            }
            out.push(nrex);
        }
        out.extend_from_slice(&bytes[op_start..modrm_pos]);
        if needs_sib {
            out.push((new_mod << 6) | ((reg & 7) << 3) | 4);
            out.push((4 << 3) | (new_base & 7));
            if modbits == 0 {
                out.push(0);
            } else {
                out.extend_from_slice(&bytes[modrm_pos + 1..]);
            }
        } else {
            out.push((new_mod << 6) | ((reg & 7) << 3) | (new_base & 7));
            out.extend_from_slice(&bytes[modrm_pos + 1..]);
        }
        Some((out, reg))
    }

    /// 类型化自反装载的位移折叠：`add $imm, %rX` + `mov (%rX), %rX`
    /// ⇒ `mov imm(%rX), %rX`（操作数层面，不碰字节）。
    ///
    /// 判据与 [`Self::decode_self_load`] 完全相同（基址 == 目的 == 被加的号、
    /// disp=0、无 index/seg），另加一条：**目的必须被整字写**。`width: B8/B16`
    /// 或 `to: B8/B16` 的扩展搬运只写低 8/16 位，高位保留旧值 —— 对它们折叠，
    /// 高半会从 `base+imm` 变成 `base`，那就不是等价变换了。
    fn fold_typed_self_load(insn: &Insn, dst: u8, imm: i64) -> Option<Insn> {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
        let mut out = insn.clone();
        let folded = match &mut out.op {
            X86_64Opcode::MovRm {
                rip_relative: false,
                width,
                dst: OpcodeOperand::Reg(d, _),
                src: OpcodeOperand::Mem(m),
            } if *d == dst
                && matches!(width, Width::B32 | Width::B64)
                && m.base == Some(dst)
                && m.index.is_none()
                && m.seg.is_none() =>
            {
                let nd = (m.disp as i64).checked_add(imm)?;
                if !(i32::MIN as i64..=i32::MAX as i64).contains(&nd) {
                    return None;
                }
                m.disp = nd as i32;
                true
            },
            X86_64Opcode::MovExt {
                rip_relative: false,
                to,
                dst: OpcodeOperand::Reg(d, _),
                src: OpcodeOperand::Mem(m),
                ..
            } if *d == dst
                && matches!(to, Width::B32 | Width::B64)
                && m.base == Some(dst)
                && m.index.is_none()
                && m.seg.is_none() =>
            {
                let nd = (m.disp as i64).checked_add(imm)?;
                if !(i32::MIN as i64..=i32::MAX as i64).contains(&nd) {
                    return None;
                }
                m.disp = nd as i32;
                true
            },
            _ => false,
        };
        if !folded {
            return None;
        }
        // 位移变了，旧文本必然过期；留空让发射层按新操作数重渲（单一真源）。
        out.gas_text = None;
        Some(out)
    }
}

/// 「地址加法折进访存位移」的开关（默认开；`DCC_ADDR_FOLD=0` 关）。
fn addr_fold_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_ADDR_FOLD")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

/// 「`mov base,scratch` + 自反装载」是否折成一条带位移的装载（默认开）。
///
/// 与 `DCC_ADDR_FOLD` 分开：那条折的是 `add`，这条折的是搬运。`DCC_COPY_FOLD=0`
/// 只关本支，用于 A/B。
fn copy_fold_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_COPY_FOLD")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

/// 「`mov %src,%dst; add $imm,%dst` → `lea imm(%src),%dst`」的开关（默认开）。
///
/// 这吃的是地址计算里「先把基址复制进求值号、再加字段/元素偏移」的形态：移动指令的
/// 结果只被紧邻的加法消费，而 `lea` 一条就同时完成复制与加偏移。`add` 不写内存，
/// 本后端算术标志只作为 `cmp/test` 的条件直生通道，不被这里观察。若紧接自反装载，
/// `fold_lea_self_load` 继续合并成带位移装载，保持原先 addr-fold + copy-fold 的
/// 三条合一结果；`DCC_MOV_ADD_LEA=0` 是逐字节回退臂。
fn mov_add_lea_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_MOV_ADD_LEA")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

/// 类型化自反装载（`MovRm`/`MovExt`）是否也参与位移折叠（默认开）。
///
/// 单独一档只为 A/B：它与手写字节那一支的判定完全同源（同一个 `add` 记录、同一条
/// 「目的 == 被加的号」边界），差别只在操作数形态。`DCC_ADDR_FOLD_TYPED=0` 只关这一支，
/// `DCC_ADDR_FOLD=0` 两支一起关。
fn addr_fold_typed_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_ADDR_FOLD_TYPED")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

impl Codegen {
    /// 指令字节的**唯一追写出口**。函数体内不得再出现 `self.code.push/extend`：
    /// 求值落点的持有记录（`eval_holding`）以「又发了一条指令」为失效点，
    /// 多一个出口就等于那条事实会静默变陈旧。判据：
    /// `.work_tmp/p12_base/check_eval_base_single_source.sh`。
    ///
    /// 私有到 crate —— 外部模块 (mem/abi 子模块) 仍可访问,
    /// 但不再跨 crate 暴露 (dcc 目前是单 crate, 语义等价于 `pub`).
    pub(crate) fn emit(&mut self, b: &[u8]) {
        self.emit_bytes(b);
        // 裸字节（序言/epilogue/内联 asm/nop 填充）不是「上一条逻辑指令」，也不是
        // 块内优化的可跟踪形态：跨过它的相邻关系与等价事实一概不再成立。
        self.block_state
            .reset_at(crate::codegen::x86_64::blockopt::stat::site("reset_bare_emit"));
    }

    /// 字节追写的**唯一**落点（`emit` 与 `emit_insn` 共用）。
    ///
    /// 与 `emit` 的差别只有一个：它不清块内状态 —— 类型化指令的块内事实由
    /// `emit_insn` 在发射后用 `blockopt::BlockState::observe` 主动更新。
    fn emit_bytes(&mut self, b: &[u8]) {
        self.code.extend_from_slice(b);
        self.eval_holding = None;
        // 裸字节（序言/epilogue/内联 asm/nop 填充）不是「上一条逻辑指令」，
        // 跨过它的相邻关系不再成立。
        self.peep_last = None;
        self.peep_prev = None;
        // 「最后一条就是那条 jmp」同样不再成立：中间又发了字节。
        self.tail_jmp = None;
        // flags 同理：又发一条指令，刚比较出来的条件码就不再成立（例外只有一种：
        // 写入方在 emit **之后**才把条件码交出来，那就是本次要交给分支的那条 cmp）。
        self.last_cmp = None;
    }

    /// 记下一条已发指令对块内事实的影响。
    ///
    /// `volatile_slots_overflow` 为真时整条事实链都不建：本函数的 volatile 屏障没有
    /// 枚举完整，任何槽事实都可能跨过一条可观察访问。
    fn observe_block(&mut self, insn: &crate::codegen::x86_64::insn::Insn) {
        if self.volatile_slots_overflow {
            return;
        }
        // 跨调用分流的输入：护栏说「callee 写不到本帧的槽」时，槽事实才能活过一次调用。
        // 护栏本身在 `crate::frame_guard`（四个清槽条件的唯一真源），这里只把它转成
        // 本模块需要的最小结论。
        let cp = crate::codegen::x86_64::blockopt::CallPolicy {
            slots_survive: self.frame_guard.slots_may_survive_call(),
            must_clear: &self.escaped_frames,
        };
        // 位图必须和 `emit_insn` 那侧取的是同一个：两条臂（处置 / 记账）按不同位图
        // 走就是「削了一条又拿旧写集记账」，产物与仪表会同时对不上。
        let bo_rules = crate::codegen::x86_64::blockopt::rules_for_opt(self.opt_level);
        self.block_state
            .observe_at_call(insn, &self.volatile_frames, cp, bo_rules);
    }

    /// 发射一条指令并返回它**实际**的起始 pc；整条被削掉（没发字节）时返回 `None`。
    ///
    /// 为什么需要它而不是发射前拿 `self.pos()`：发射入口可能在本条字节之前插入存出
    /// （区内家 的区尾回写），于是发射前算出的绝对位置会被整条推前，拿它去登记
    /// 补丁就落到上一条指令中间（实测是 percpu/seg 两个夹具的 SIGILL）。
    /// 本后端所有「RIP 相对 disp32 事后修补」的登记点都必须走这里，否则“能插入”这个
    /// 前提会让那些位置全都变假。
    pub(crate) fn emit_insn_head(
        &mut self,
        insn: &crate::codegen::x86_64::insn::Insn,
    ) -> Option<u64> {
        let before = self.code.len();
        let handled = self.emit_insn(insn);
        if !handled || self.code.len() == before {
            // 整条未落地：调用方必须按「没发字节」处理，不能拿一个不存在的 pc 去登记补丁。
            return None;
        }
        Some(self.pos() - (self.code.len() - before) as u64)
    }

    /// 指令记录统一发射入口 (x86_64 变长, 字节原样直写).
    #[track_caller]
    pub(crate) fn emit_insn(&mut self, insn: &crate::codegen::x86_64::insn::Insn) -> bool {
        let l1_ord = self.l1_ordinal;
        self.l1_ordinal += 1;
        // 块内优化的处置（不发 / 换形态 / 照原样）。
        // `volatile_slots_overflow`（见 `note_volatile_var_slots`）为真时本函数的槽事实
        // 不可靠，整体退回窥孔：事实建不起来，转发与去重就都无从谈起。
        // 这里取的是**规则位图**而不是旧的单调档位：位图默认由
        // `DCC_BLOCKOPT` 的档位推得，所以上面这条归零与旧行为逐字一致。
        // 冗余 `cld` 的唯一否决点（放在块内优化**之前**：它跟块内事实无关，也不该被
        // 别的规则改判）。理由与实测基线见 `Codegen::asm_sets_direction` 的字段注释：
        // 本单元没有能把 DF 弄脏的 asm 时，gcc 就不发这条 `cld`，我们也不发。
        if let crate::codegen::x86_64::opcode::X86_64Opcode::NoArg {
            op: crate::codegen::x86_64::opcode::NoArgOp::Cld,
        } = insn.op
        {
            if !self.asm_sets_direction {
                if std::env::var_os("DCC_EPI_TRACE").is_some() {
                    eprintln!("[cld] 省略：本单元没有 std 类内联汇编");
                }
                return true;
            }
        }
        // 逐层链式折叠：
        //   1. 「地址加法折进访存位移」：`add $N,%rX` + 自反装载 ⇒ `mov N(%rX),%rX`；
        //   2. 位移折叠后 restored 的上一条若为 `mov base,scratch`，把基址搬运也并进来；
        //   3. `mov %src,%dst; add $imm,%dst` ⇒ `lea imm(%src),%dst`；
        //   4. `lea` + 自反装载 ⇒ 带位移的直接装载（三条合一）。
        // 每层都会回撤一条已发指令并把 `peep_last` 退到更早的一条，所以循环直到
        // 没有规则可吃：`add A; add B; mov (%rX),%rX` 这类链（成员偏移分两段加）
        // 才会把两段位移都并进同一条装载。放在块内优化之前 —— 它改的是**机器码
        // 形态**，而块内优化的事实层看到的仍然是「一条写 dst 的带位移装载」。
        let mut fold_holder: Option<Insn> = None;
        loop {
            let cur = fold_holder.as_ref().unwrap_or(insn);
            let folded = self
                .fold_addr_add_into_load(cur)
                .or_else(|| self.fold_copy_base_into_load(cur))
                .or_else(|| self.fold_mov_add_to_lea(cur))
                .or_else(|| self.fold_lea_self_load(cur));
            match folded {
                Some(f) => fold_holder = Some(f),
                None => break,
            }
        }
        let insn: &Insn = fold_holder.as_ref().unwrap_or(insn);
        let bo_rules = if self.volatile_slots_overflow {
            0
        } else {
            crate::codegen::x86_64::blockopt::rules_for_opt(self.opt_level)
        };
        let verdict = if bo_rules != 0 {
            self.block_state
                .decide(insn, &self.volatile_frames, bo_rules)
        } else {
            crate::codegen::x86_64::blockopt::Verdict::Keep
        };
        let rewritten: Option<crate::codegen::x86_64::insn::Insn> = match verdict {
            crate::codegen::x86_64::blockopt::Verdict::Drop => {
                crate::codegen::x86_64::blockopt::stat::hit(
                    crate::codegen::x86_64::blockopt::stat::site("veto_drop"),
                    0,
                    0,
                );
                // 五条 Drop 判据说的都是同一件事：本条**不改变任何被跟踪的值**
                // （恒等扩展 / 自反搬运 / 已经相等的搬运 / 槽里就是这个号 / 槽里已经是这个值）。
                // 所以这里故意**不**调用 `observe`：`observe` 会把目的号的事实清掉，
                // 而事实恰好仍然成立；清掉只会让紧随其后的同形状指令重新变成看不到。
                if std::env::var_os("DCC_BLOCKOPT_TRACE").is_some() {
                    eprintln!(
                        "[blockopt] drop @{:x}: {}",
                        self.code.len(),
                        insn.gas_text.as_deref().unwrap_or("<no gas>")
                    );
                }
                return true;
            },
            crate::codegen::x86_64::blockopt::Verdict::Replace(n) => {
                crate::codegen::x86_64::blockopt::stat::hit(
                    crate::codegen::x86_64::blockopt::stat::site("veto_replace"),
                    0,
                    0,
                );
                Some(*n)
            },
            crate::codegen::x86_64::blockopt::Verdict::Keep => None,
        };
        let insn = rewritten.as_ref().unwrap_or(insn);
        // 区内家的见证点。放在块内优化之后、窥孔与 `emit_bytes` 之前，因为
        // 这一层能否决发射（推迟存出 = 整条不发），也能改形态（帧读 → 寄存器读）；
        // 而它自己发的字节靠 `in_witness` 防重入。
        //
        // 两层重写（块内优化 + 家）共用一个 holder：`insn` 在下文要活得比一个 match
        // 分支更久，在分支里新建 Box 再取引用会直接borrow-check 不过。
        let mut region_insn: Option<crate::codegen::x86_64::insn::Insn> = None;
        let mut insn: &crate::codegen::x86_64::insn::Insn = insn;
        match self.region_witness(insn) {
            crate::codegen::x86_64::region::RegionVerdict::Keep => {},
            crate::codegen::x86_64::region::RegionVerdict::Drop(slot) => {
                crate::codegen::x86_64::blockopt::stat::hit(
                    crate::codegen::x86_64::blockopt::stat::site("region_drop"),
                    0,
                    0,
                );
                // 目的号本身就是家 ⇒ 这次读只是把值抄给自己，不发任何字节。
                //
                // 本版**不**需要 `invalidate_slot`：那一招是为「存出被推迟、内存落后于家」
                // 那版准备的（事实层会拿着那条旧事实绕过家层读到陈值）。本层从不推迟存出，
                // 内存一直是权威，所以丢掉这条读不动任何事实。
                let _ = slot;
                if std::env::var_os("DCC_REGION_TRACE").is_some() {
                    eprintln!("[region] drop self-load @{:x}", self.code.len());
                }
                return true;
            },
            crate::codegen::x86_64::region::RegionVerdict::Replace(n) => {
                crate::codegen::x86_64::blockopt::stat::hit(
                    crate::codegen::x86_64::blockopt::stat::site("region_replace"),
                    0,
                    0,
                );
                insn = region_insn.insert(n);
            },
        }
        // L1 跨块前递：预演产物里这条最终仍是「槽读」，而整函数前向数据流
        // 在它的入口点已经证明槽等于某个号。按调用序号替换成寄存器搬运。
        // 只认原样匹配的槽读：若第二遍已经在块内把它换掉了，或者序号漂移，
        // 就跳过这一条（少优化，不错值）。
        let mut l1_fwd_holder: Option<crate::codegen::x86_64::insn::Insn> = None;
        if let Some((expected, repl)) = self.l1_forward.get(&l1_ord) {
            if self.l1_same_frame_load(insn, expected) {
                l1_fwd_holder = Some(repl.clone());
            }
        }
        let mut l1_mem_holder: Option<crate::codegen::x86_64::insn::Insn> = None;
        if l1_fwd_holder.is_none() {
            if let Some(repl) = self.l1_mem_replace.get(&l1_ord) {
                l1_mem_holder = Some(repl.clone());
            }
        }
        let insn: &crate::codegen::x86_64::insn::Insn = l1_fwd_holder
            .as_ref()
            .or(l1_mem_holder.as_ref())
            .unwrap_or(insn);
        // 临时统计: DCC_GAS_STATS=1 时按 caller 统计发射频率 + gas_text 覆盖率.
        if std::env::var_os("DCC_GAS_STATS").is_some() {
            let loc = std::panic::Location::caller();
            let key = format!("{}:{}", loc.file(), loc.line());
            let has_gas = insn.gas_text.is_some();
            self.emit_insn_gas_hits
                .entry(has_gas)
                .and_modify(|c| *c += 1)
                .or_insert(1);
            // DCC_GAS_STATS=2: 只统计 has_gas=false 的调用点 (fallback 来源).
            if !has_gas {
                let miss_key = format!("MISS {key}");
                self.emit_insn_stats
                    .entry(miss_key)
                    .and_modify(|c| *c += 1)
                    .or_insert(1);
            }
            self.emit_insn_stats
                .entry(key)
                .and_modify(|c| *c += 1)
                .or_insert(1);
        }
        // 补丁台账的**编码前长度**：`encode_bytes()` 会把符号补丁当场记进台账，
        // 所以「本条是否携带补丁」只能由编码前后的长度差看出来。这个事实一旦成立，
        // 本条与上一条都不许被削（见 `PeepLast::carries_reloc`）。
        let ledger_before = self.text_patch_ledger_len();
        match insn.encode_bytes() {
            Some(bytes) => {
                let carries_reloc = {
                    // 两道判据，缺一条都会漏：
                    //   1. 台账长度差：抓 `encode_bytes()` **内部**登记的补丁；
                    //   2. 文本里的 `%rip`：RIP 相对的符号补丁是由**调用点在 `emit_insn`
                    //      返回之后**自行登记的（典型：`mem/access.rs` 的
                    //      `lea r11, sym(%rip)` 紧接 `pending_data_rels.push`），
                    //      单靠下面那个差分根本看不到它。本后端每条 RIP 相对发射点
                    //      都显式挂了 gas_text（不挂就会在 -S 里丢符号引用），所以
                    //      文本里的 `%rip` 在本仓里是可靠的占位标志。
                    //
                    // 这里绝不得提前 `return`：本函数的 `true` 含义是「编码器覆盖
                    // 了该形态」，而调用方把它当作「指令已落地」去登记补丁。
                    self.text_patch_ledger_len() > ledger_before
                        || match insn.gas_text.as_deref() {
                            Some(g) => g.contains("%rip"),
                            None => insn.op.render().contains("%rip"),
                        }
                };
                // L1 单使用地址临时量：预演已证明该 lea 的结果唯一读者就是紧随
                // 的那条访存，而那条访存本轮已把 base/disp 改写。这里停掉 lea
                // 的字节，但照常记账窥孔窗口（用中性形态），避免后续相邻规则
                // 拿一条不存在的 lea 去折叠。
                //
                // 产物遍的 l1_ordinal 因 `l1_forward` 未作用于预演而与预演漂移
                // （实测 sqlite3BtreeInsert 偏了 4 条）。所以除序号外必须校验
                // 指令形态：P3 的 movslq 只有确实还是 self `movslq %eX,%rX`
                // 时才许删；同序号的无关指令一律放过，宁可漏优化也不错删。
                let lea_drop_hit = self.l1_lea_drop.contains(&l1_ord);
                let movslq_drop_hit = if self.l1_movslq_drop.contains(&l1_ord) {
                    use crate::codegen::x86_64::opcode::{Operand as O, X86_64Opcode};
                    matches!(
                        insn.op,
                        X86_64Opcode::MovExt {
                            sign: true,
                            from: Width::B32,
                            to: Width::B64,
                            dst: O::Reg(d, _),
                            src: O::Reg(s, _),
                            rip_relative: false,
                        } if d == s
                    )
                } else {
                    false
                };
                if !carries_reloc && (lea_drop_hit || movslq_drop_hit) {
                    let prev_peep = self.peep_last.take();
                    self.observe_block(insn);
                    self.l1_dropped += 1;
                    self.eval_holding = None;
                    self.tail_jmp = None;
                    self.last_cmp = None;
                    self.peep_prev = prev_peep;
                    self.peep_last = Some(PeepLast {
                        kind: PeepKind::Other,
                        bytes: Vec::new(),
                        pc: self.code.len() as u64,
                        idempotent: false,
                        repeat_safe: false,
                        carries_reloc: false,
                        zero_ext_dst: None,
                        slot_rw: None,
                    });
                    return true;
                }
                // L1：整函数内从未被读过的帧槽，其纯存储不发字节。这里只停字节，
                // 下面照常 `observe_block` 并更新窥孔窗口 —— 预演产物里那些槽事实
                // 还在，后续的转发/提示必须看到同一条指令流，否则会出现「存槽被删、
                // 后面的读却真的去读那个从未写过的槽」。
                if !carries_reloc && self.l1_store_is_dead(insn) {
                    let kind = Self::classify_peep(insn);
                    let idem = Self::is_idempotent_move(insn.gas_text.as_deref());
                    let repeat_safe = Self::peep_repeat_safe(insn);
                    let prev_peep = self.peep_last.take();
                    self.observe_block(insn);
                    self.l1_dropped += 1;
                    self.eval_holding = None;
                    self.tail_jmp = None;
                    self.last_cmp = None;
                    self.peep_prev = prev_peep;
                    self.peep_last = Some(PeepLast {
                        kind,
                        // 真实字节为空：后续「相邻同字节」比较不会拿一条不存在的
                        // 存储去和别的指令相撞；StoreSlot→LoadSlot 那一臂只看 kind。
                        bytes: Vec::new(),
                        pc: self.code.len() as u64,
                        idempotent: idem,
                        repeat_safe,
                        carries_reloc: false,
                        zero_ext_dst: Self::peep_zero_ext_dst(insn),
                        slot_rw: Self::peep_slot_rw(insn),
                    });
                    return true;
                }
                // 发射层窥孔：只看「和上一条已发指令」的相邻关系。三条规则都保持
                // 「每个寄存器与帧槽的最终值」不变（包括 `eval_holding` 指向的号），
                // 所以不回避求值落点 —— 回避会把绝大多数机会让掉。
                let kind = Self::classify_peep(insn);
                let idem = Self::is_idempotent_move(insn.gas_text.as_deref());
                let repeat_safe = Self::peep_repeat_safe(insn);
                let level = Self::peep_level_for(self.opt_level);
                // 死写回删：上一条**整条写**了某个号 d，而这一条又**整条重写** d（且不读它），
                // 那条写就在任何路径上都到不了读点。
                //
                // 这不是「相邻两条」的窥孔延伸——lvm.c 里 812 条 `mov $0` 是它的主要归宿
                // （`lua_assert` / 宏展开的 0 常量），它跨越了「中间那些不碰这个号的指令」，
                // 属于指令流级的 DCE；`mov A,B; mov A,C`（A 被覆盖）是同一形状的寄存器版。
                //
                // 上一条为什么可以不止 `MovImm`：判据只用到「它完整写了 d」这一个事实。
                // `MovRr`/`MovExtRr` 是完整 64 位写；`MovRr32`/`LoadR32` 写低 32 位时
                // 自动零扩展高 32 位，也是完整写；`MovImm` 同理。
                //
                // 上一条**不允许**是任意内存读（`LoadR32` 的 `[mem]` 源）：那可能是
                // volatile/MMIO 读，删掉一次读就是改变可观测行为。帧槽读（`LoadSlot`，
                // base 固定为 r13）没有这个问题。
                //
                // 回删安全前提（三条都不依赖未来信息）：
                //   1. `peep_last` 永远是最后一条已发指令，它之后没有别的字节；
                //   2. `label()` / `emit()`（裸字节）/ 函数边界都清空 `peep_last`，
                //      所以被删的那条不可能是任何跳转的落点；
                //   3. `eval_holding` 随之作废（否则后续求值会拿被删掉的那个值）。
                let overwritten: Option<u8> = match self.peep_last.as_ref().map(|l| l.kind) {
                    Some(PeepKind::MovImm { dst })
                    | Some(PeepKind::MovRr { dst, .. })
                    | Some(PeepKind::MovRr32 { dst, .. })
                    | Some(PeepKind::MovExtRr { dst, .. })
                    | Some(PeepKind::LoadSlot { dst, .. }) => Some(dst),
                    _ => None,
                };
                let dead_pc: Option<u64> = match (
                    overwritten,
                    self.peep_last.as_ref().map(|l| l.pc),
                    self.peep_last.as_ref().is_some_and(|l| l.carries_reloc),
                ) {
                    // 上一条带符号补丁 ⇒ 绝不回删：truncate 只能退字节，退不了已
                    // 记进台账的那条补丁位置，链接期那个位置会被当成 disp32 写出去。
                    (_, _, true) => None,
                    (Some(d), Some(pc), false) => match kind {
                        PeepKind::MovRr { dst, src }
                        | PeepKind::MovExtRr { dst, src }
                        | PeepKind::MovRr32 { dst, src }
                            if dst == d && src != d =>
                        {
                            Some(pc)
                        },
                        PeepKind::LoadSlot { dst, .. } | PeepKind::MovImm { dst } if dst == d => {
                            Some(pc)
                        },
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(pc) = dead_pc {
                    self.code.truncate(pc as usize);
                    self.insn_records.pop();
                    self.eval_holding = None;
                    // 回删掉的那条后面没有别的字节；它前面那条（peep_prev）此时正好
                    // 重新成为最后一条已发指令。恢复它，否则紧邻的 store→load 等
                    // 相邻规则会被白白打断（sqlite 里 ~1.5k 对就是这样漏掉的）。
                    let restored = self
                        .peep_prev
                        .take()
                        .filter(|p| p.pc + p.bytes.len() as u64 == pc);
                    self.peep_last = restored;
                    self.peep_prev = None;
                    if std::env::var_os("DCC_PEEP_TRACE").is_some() {
                        eprintln!("[peep] drop dead mov-imm @{pc:x}");
                    }
                }
                // 32 位自反搬运（`mov a32, a32`）是「结果零扩展回 64 位」的收尾。
                // 若上一条已经是 32 位写同一号（32 位写自动零扩展），这条是纯冗余：
                // `mov eax, DWORD PTR [rax]`（vmfetch 的 `i = *(pc++)`）每条
                // dispatch 都走一遍这个形状，而它已经零扩展了。
                // 同槽、同寄存器的紧邻 store→load：低 32/64 位就是刚写进去的值。
                // 64 位恒等；32 位 load 还会把高 32 位清零，只有上一条已把该号
                // 零扩展（`zero_ext_dst`）时才可省 —— 否则会丢掉规范化。
                if let (Some((true, so, sr, s32)), Some((false, lo, lr, l32))) =
                    (self.peep_last.as_ref().and_then(|l| l.slot_rw), Self::peep_slot_rw(insn))
                {
                    if s32 == l32 && so == lo && sr == lr {
                        let upper_ok = !l32
                            || self
                                .peep_prev
                                .as_ref()
                                .is_some_and(|p| p.zero_ext_dst == Some(lr));
                        if upper_ok {
                            self.observe_block(insn);
                            return true;
                        }
                    }
                }
                if let PeepKind::MovRr32 { dst: a, src } = kind {
                    if a == src {
                        if let Some(last) = self.peep_last.as_ref() {
                            let redundant = match last.kind {
                                PeepKind::LoadR32 { dst } => dst == a,
                                _ => last.zero_ext_dst == Some(a),
                            };
                            if redundant {
                                self.observe_block(insn);
                                return true;
                            }
                        }
                    }
                }
                if level > 0 {
                    if let Some(last) = self.peep_last.take() {
                        if Self::peep_is_redundant(
                            &last,
                            kind,
                            &bytes,
                            idem,
                            repeat_safe,
                            carries_reloc,
                            level,
                        ) {
                            // 当前指令整条不发；上一条仍是「最后一条已发指令」。
                            if std::env::var_os("DCC_PEEP_TRACE").is_some() {
                                eprintln!(
                                    "[peep] drop @{:x}: {}",
                                    self.code.len(),
                                    insn.gas_text.as_deref().unwrap_or("<no gas>")
                                );
                            }
                            self.peep_last = Some(last);
                            self.observe_block(insn);
                            return true;
                        }
                        // 不冗余：把「上一条」放回去。成功路径要从它同时得到
                        // `peep_prev`（两级回撤用），不能在这里丢掉。
                        self.peep_last = Some(last);
                    }
                }
                // 在发射前记下 pc, 发射后把 (pc, insn) 追加进 insn_records.
                // 这张表是 -S 渲染器 (build_asm_output_v2) 的唯一真源, 不再走 disasm.
                // 不改变发射字节 —— 只是多写一份 (pc, insn) 到 Vec, 对 .text 段零影响.
                let pc = self.code.len() as u64;
                // 本条之前的「上一条已发指令」。必须在 `emit_bytes` 之前取走 ——
                // 那个出口按纪律清空窥孔窗口，而 `peep_prev` 要的正是被清掉的那一条。
                let prev_peep = self.peep_last.take();
                // 这里不得在本条字节之前插任何东西：段前缀（`Insn::seg_prefix` 那一族）是
                // 单独一条 1 字节指令，在它与其那条访问之间插字节，前缀就会去修饰插入的那条，
                // 而真正的访问失去段重叠。区内家因此做成零插入（见 `region.rs` 头部）。
                self.emit_bytes(&bytes);
                // 块内事实：本条（可能是替换后的形态）对寄存器与帧槽的影响。
                self.observe_block(insn);
                // push/pop 配对追踪 (见 `stack_shift` 字段注释): 只认类型化
                // Stack 指令 —— 那是本后端全部函数内 push/pop 的发射形态
                // (`Codegen::push/pop` 与各原始站点都构造它)。裸 `cg.emit`
                // 0x50-0x5F 站点 (序章/epilogue/零初始化) 都在调用发生前
                // 配平, 不参与本计数。
                match &insn.op {
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        ..
                    } => self.stack_shift += 8,
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        ..
                    } => self.stack_shift -= 8,
                    _ => {},
                }
                // 出参区 / 临时区的 `sub rsp, imm` 与 `add rsp, imm` 属于同一本账:
                // `stack_shift` 记的是「相对 16 对齐基线的偏移」, 不只是 push/pop。
                // 漏记这一族会让**嵌套调用**重复补偿: 外层调用已 `sub frame_bytes`
                // 把 rsp 送回对齐, 内层调用却还按陈旧的 shift=8 再补 8, call 处
                // rsp 就差 8 字节。testfixture 的 oserror-1.4.1 崩溃正是它:
                // `unixLogError(SQLITE_CANTOPEN_BKPT, ...)` 的实参求值里又调了
                // sqlite3CantopenError, libtcl 的 movaps 落地即 #GP。
                // 构造子 (`Insn::sub_rsp_imm`/`add_rsp_imm`) 走裸字节, 按编码识别。
                if let Some(delta) = Self::rsp_imm_delta(&bytes) {
                    self.stack_shift += delta;
                }
                // gas_text 为 None 时, 现场用 op.render() 兜底填充.
                // 这样 -S 渲染器 100% 走 record 直出, 不再需要 disasm_one 反推.
                // 只补 /* raw */ 这种占位文本: 真正带 mnemonic 的 Raw (nop 等) 会出真实助记符.
                let mut rec = insn.clone();
                if rec.gas_text.is_none() {
                    let r = rec.op.render();
                    if !r.is_empty() && !r.starts_with("/* raw */") {
                        rec.gas_text = Some(r);
                    }
                }
                self.note_rsp_ledger(&rec.op, rec.gas_text.as_deref());
                if self.l1_collect {
                    self.l1_trace.push((l1_ord, rec.clone()));
                }
                self.insn_records.push((pc, rec));
                self.peep_prev = prev_peep;
                self.peep_last = Some(PeepLast {
                    kind,
                    bytes,
                    pc,
                    idempotent: idem,
                    repeat_safe,
                    carries_reloc,
                    zero_ext_dst: Self::peep_zero_ext_dst(insn),
                    slot_rw: Self::peep_slot_rw(insn),
                });
                true
            },
            None => {
                self.peep_last = None;
                self.peep_prev = None;
                false
            },
        }
    }

    /// 断言一条类型化指令必然编码成功的发射入口。
    ///
    /// 背景: `emit_insn` 返回 `false` (encode 返回 None) 曾被 160+ 处
    /// `let _ = self.emit_insn(..)` 静默丢弃, 导致编码器不支持某形态时整条
    /// 指令凭空消失, 直到 gcc-torture 才暴露。对「构造子已声明覆盖、且有单测
    /// 锁死」的形态, 调用方应改用此入口: 编码失败在 debug build 立刻 panic,
    /// 而不是等运行期崩溃。仍存在「合法但走 raw 兜底」的调用点请显式
    /// match, 不要用本入口。
    #[track_caller]
    pub(crate) fn emit_insn_expect(&mut self, insn: &crate::codegen::x86_64::insn::Insn) {
        assert!(
            self.emit_insn(insn),
            "emit_insn_expect: {:?} 未覆盖该形态 (encode 返回 None)",
            insn
        );
    }

    /// 「刚求出来的值在哪个号里」的读接口。`None` 就是「没有这个事实」，
    /// 而不是「猜一个」—— 调用方宁可自己再求值一次，也不得拿陈旧值往下算。
    pub fn eval_held(&self) -> Option<crate::location::RegId> {
        self.eval_holding
    }

    // Label management

    pub fn fresh_label(&mut self) -> String {
        let n = self.next_label;
        self.next_label += 1;
        format!(".L{}", n)
    }

    /// `.L` 内部标号命名空间的唯一谓词。
    ///
    /// 与 [`Self::fresh_label`] 同处 L1 发射层, 因为两者描述同一个事实:
    /// 哪些标号名是**后端自己造的**。GAS/ELF 约定 `.L` 开头符号不进 symtab,
    /// 所以链接期根本不可能解析它们: 一条指向 `.L*` 的跳转如果没进 `labels`
    /// 表, 只能是发射器自己发漏了, 绝不能像合法外部符号那样降级成重定位。
    /// 区分这两类的判断只允许存在这一处。
    pub fn is_internal_label(name: &str) -> bool {
        name.starts_with(".L")
    }

    /// 本函数的用户标签在 AST 里被多少条跳转指着；不是本函数发射空间里的名字时返
    /// `None`（= 不参与标签汇合的任何放宽）。
    ///
    /// 为什么必须拿发射名去问 AST 名：用户标签的发射形是 `.Ll_<函数名>_.<标签>`
    /// （`c_label_to_asm`，分隔符 `_.` 保证 `func+label` 拼接唯一，见那里的
    /// libata-pmp 撞名案例），它仍以 `.L` 开头，所以上面那条「`.L` 就是后端自造」的
    /// 谓词在这里**不能用**（用了会把每一个用户标签都当成看不见 CFG 的内部标签，
    /// 实测就是两个读数一直为零的原因）。反过来，`fresh_label()` 造的 `.L<数字>`
    /// 才是真正的后端自造名：它们的 CFG 在 AST 里不存在 ⇒ `None` ⇒ 必须整体清。
    fn a2_required_edges(&self, asm_name: &str) -> Option<u32> {
        let mine = format!(".Ll_{}_.", self.current_func_name);
        let tail = asm_name.strip_prefix(&mine)?;
        Some(self.a2_incoming.get(tail).copied().unwrap_or(0))
    }

    /// 一条跳转边的出口快照：把当前块内事实并进目标标签的「已知前驱交集」。
    ///
    /// 只收**前向**边（目标还没定义）：反向边到达时目标早就定过了，那份状态没有读者。
    /// 后端自造名（`.L*`）与「本函数有间接跳转」两种形状都不参与放宽，理由与 `label()`
    /// 里那三条完全一样（那边是消费点，这里是生产点，两处必须同一个口径）。
    fn a2_contribute(&mut self, target: &str) {
        use crate::codegen::x86_64::blockopt as bo;
        if bo::rules_for_opt(self.opt_level) & bo::R_LABELJOIN == 0
            || self.a2_no_inherit
            || self.a2_required_edges(target).is_none()
            || self.labels.contains_key(target)
        {
            return;
        }
        let st = self.block_state;
        *self.a2_seen.entry(target.to_string()).or_insert(0) += 1;
        match self.a2_snap.get_mut(target) {
            Some(prev) => prev.intersect_with(&st, false),
            None => {
                self.a2_snap.insert(target.to_string(), st);
            },
        }
    }

    pub fn label(&mut self, name: &str) {
        // `jmp L; L:` ⇒ 整条 `jmp` 削掉：目标标号就在本条字节之后，落空边与跳转边
        // 逐位等价（不碰寄存器、不碰标志、不碰 rsp 账）。必须在 `pos()` 之前做，
        // 否则所有后续偏移都多算 5 字节的洞。
        self.drop_tail_jmp_to(name);
        // 标号是控制流的汇合点：账没清零就从别处跳进来的话，这里看到的 0 并不代表
        // 真实 rsp 落在帧线（线性累加只沿发射顺序成立）。所以「账非 0 时定义标号」
        // 直接放弃记账，宁可用旧式尾声也不猜。
        if matches!(self.rsp_below_frame_line, Some(d) if d != 0) {
            if std::env::var_os("DCC_EPI_TRACE").is_some() {
                eprintln!("[epi-drop] 标号处账非 0: {name}");
            }
            self.rsp_below_frame_line = None;
        }
        // 区的边界（四个插入点里的「区划分」）：先 flush 再登记标号，
        // 那几条存出才属于上一个区。必须在 `labels.insert` 之前，否则存出会被算进新区。
        self.region_at_label(name);
        self.labels.insert(name.to_string(), self.pos());
        // 标签是控制流的汇合点：它之前的「上一条指令」可能从别处跳进来，
        // 也可能就是某个前向跳转的落点，不能再当作窥孔的左邻。
        self.peep_last = None;
        self.peep_prev = None;
        // 标签汇合（`R_LABELJOIN`）的判据：「L 有几条入边」在本函数**发射之前**就能定完
        // （`frame_guard::jump_edges`），所以「L 的前驱集是否已经看全」不是事后推而是先验
        // 结论。已看全的标签上，事实按取交保留；完全没人跳的标签上，事实照旧全留。
        //
        // 三条不得放宽的形状，缺一即错值：
        //   * 不是本函数的用户标签（`fresh_label()` 造的 `.L<数字>`）：循环/分支标签的
        //     CFG 在 AST 里看不见，入边数根本无从算起；
        //   * 本函数有任何间接跳转（`goto *p` / `asm goto`）或内联 asm：目标集运行时才
        //     知道，而 `%l0` 与 asm 文本里的 `jmp` 都是本层数不到的边；
        //   * 名字出现在任一跳转的目标位置上而那条边还没发出（回边、死代码里的边）——
        //     这一条由 `req != seen` 自动挡住（`&&label` 取址与 EH 落地垫也算入边）。
        use crate::codegen::x86_64::blockopt as bo;
        // 两类可以保留事实的形状，分开判：
        //   * 没有任何跳转指着它（`req == 0`）⇒ 唯一前驱就是落空，照旧全留；
        //   * 有跳转指着它，而**每一条都已经在手上**（`req == seen`）⇒ 前驱集看全了，
        //     把已知前驱的交集并进当前状态（只留每条边上都成立的事实）。
        // 其余（`seen < req`：有回边、或有边还没发出；`seen > req`：发射器拆了条）一律
        // 整体清 —— 循环头就是这一类，也是反面用例钉住的那一条。
        // `None` = 不是本函数的用户标签（后端自造的 `.L<数字>`、别的命名空间）⇒ 也清。
        let req = self.a2_required_edges(name);
        let seen = self.a2_seen.get(name).copied().unwrap_or(0);
        let join = matches!(req, Some(r) if r != 0 && r == seen);
        let inherit = bo::rules_for_opt(self.opt_level) & bo::R_LABELJOIN != 0
            && !self.a2_no_inherit
            && (matches!(req, Some(0)) || join);
        if inherit {
            bo::stat::hit(bo::stat::site("a2_inherit"), 0, 0);
            if join {
                // 多前驱取交：`a2_snap` 已经是各前驱的交集，再与落空边交一次。
                if let Some(snap) = self.a2_snap.get(name).copied() {
                    self.block_state.intersect_with(&snap, true);
                }
            }
        } else {
            // 块内等价事实同理：从别处跳进这个标签时，号与帧槽的取值是另一条边上的。
            self.block_state.reset();
            // 「刚比较出来」也不能跨标签存活：从别处跳进这个标签时 flags 是另一条边上的。
            self.last_cmp = None;
        }
    }

    /// 一个函数 (含其嵌套函数) 发射结束时的 pending 闭合性断言。
    ///
    /// `jmp_rel32` / `jcc_rel32` 写出的 `disp32` 占位是 `0,0,0,0` —— 不回填就是
    /// 「跳到下一条」(原地自环)。那会产出一个能编过、能链上、跑必挂的目标文件,
    /// 比编译失败恶劣得多。因此本函数自己造的内部标号必须在函数发射结束时全部
    /// 可解析; 只有合法外部符号 (跳 TU / 内联汇编里声明的全局标签) 才能留给重定位。
    pub(in crate::codegen::x86_64) fn check_pending_labels_closed(&mut self, func_name: &str) {
        self.check_pending_labels_closed_from(func_name, 0);
    }

    /// 只检查 `pending[from..]` 的版本。
    ///
    /// `pending` 是整个 TU 累积的跳转表（到 `resolve` 阶段才清空），函数收尾时
    /// 若每次都从 0 扫，就是 O(函数数 × 累计跳转数) 的字符串比较 —— `-O0` 的
    /// SQLite 上 `check_pending_labels_closed` 实测占 14.8%，紧随其后的
    /// `__memcmp` 11.5% 也是它在 `labels.contains_key(&String)` 里打出来的。
    /// 每个函数只需要检查本次发射新增的条目。
    pub(in crate::codegen::x86_64) fn check_pending_labels_closed_from(
        &mut self,
        func_name: &str,
        from: usize,
    ) {
        // 先取不变异地拷出名单, 再调 `&mut self` 的上报通道。
        let start = from.min(self.pending.len());
        let unresolved: Vec<String> = {
            let labels = &self.labels;
            self.pending[start..]
                .iter()
                .filter(|p| Self::is_internal_label(&p.target) && !labels.contains_key(&p.target))
                .map(|p| p.target.clone())
                .collect()
        };
        if unresolved.is_empty() {
            return;
        }
        // 去重但保持发射顺序, 使诊断本身可复现。
        let mut seen = std::collections::HashSet::new();
        let uniq: Vec<&str> = unresolved
            .iter()
            .filter(|n| seen.insert((*n).clone()))
            .map(|n| n.as_str())
            .collect();
        self.report_internal_bug(
            "E1102",
            format!(
                "internal label(s) {} referenced by a jump in function '{}' are never defined; \
                 their rel32 displacement would stay 0 (jump-to-next-instruction)",
                uniq.iter()
                    .map(|n| format!("'{}'", n))
                    .collect::<Vec<_>>()
                    .join(", "),
                func_name
            ),
            "a compiler-generated .L label must be emitted with `Codegen::label` before the \
             function finishes; do not downgrade it to an external relocation",
        );
    }

    // Jump / branch instructions

    pub fn jmp_rel32(&mut self, target: &str, kind: JumpKind) {
        // 区的出口：**任何**跳转都结束本区，条件跳转也算。
        //
        // 为什么不能只算 `Jmp`：`jcc` 的落空边确实还在同一个区里，但**已取边**不是。
        // 只在 `Jmp` 上 flush 会让一条件分支带走一个未写回的家：实测
        // `vrp_wide_literal_cmp.c` 在 -O1 下错在这里 —— `a` 的存出被推迟进 %rbx，
        // `jg .L0` 取边进了 `.L1` 的 `mov -72(%r13),%rax`，而那个内存位置从未被写过。
        // 代价是每个分支前多若干次存出；区域家天然只在长直线上有意义，
        // 这也是它默认不开的一部分原因（零插入版的默认关读数见，
        // 定位与推导见）。
        self.region_flush();
        // 取交那一臂的边出口：把「本条跳转带走的事实」按目标标签累积成交集。
        self.a2_contribute(target);
        let at = self.pos();
        let (bytes, mnem): (Vec<u8>, &str) = if kind == JumpKind::Jmp {
            (vec![0xE9, 0, 0, 0, 0], "jmp")
        } else {
            let cc = match kind {
                JumpKind::Je => 0x84,
                JumpKind::Jne => 0x85,
                JumpKind::Jl => 0x8C,
                JumpKind::Jle => 0x8E,
                JumpKind::Jg => 0x8F,
                JumpKind::Jge => 0x8D,
                JumpKind::Jb => 0x82,
                JumpKind::Jae => 0x83,
                JumpKind::Ja => 0x87,
                JumpKind::Jbe => 0x86,
                JumpKind::Jns => 0x89,
                JumpKind::Jo => 0x80,
                _ => unreachable!(),
            };
            // 与 render_one.rs 内助记符表逐条对齐:
            //   0x84=je 0x85=jne 0x8C=jl 0x8E=jle 0x8F=jg 0x8D=jge
            //   0x82=jb 0x83=jae 0x87=ja 0x86=jbe 0x89=jns 0x80=jo
            let mnem = match kind {
                JumpKind::Je => "je",
                JumpKind::Jne => "jne",
                JumpKind::Jl => "jl",
                JumpKind::Jle => "jle",
                JumpKind::Jg => "jg",
                JumpKind::Jge => "jge",
                JumpKind::Jb => "jb",
                JumpKind::Jae => "jae",
                JumpKind::Ja => "ja",
                JumpKind::Jbe => "jbe",
                JumpKind::Jns => "jns",
                JumpKind::Jo => "jo",
                _ => unreachable!(),
            };
            (vec![0x0F, cc, 0, 0, 0, 0], mnem)
        };
        let gas = format!("{mnem} {target}");
        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
        self.pending.push(PendingJump {
            at,
            target: target.into(),
            kind,
            disp_offset: if kind == JumpKind::Jmp { at + 1 } else { at + 2 },
            next_ip: if kind == JumpKind::Jmp { at + 5 } else { at + 6 },
            is_push_imm: false,
        });
        // `emit_bytes` 在上一行之前已把记录清掉，这里重新立起来：下一个事件若是
        // 「定义同名标号」，这条 jmp 就是 `jmp L; L:`（删除点见 `label`）。
        // 条件跳转不立记录：它的落空边与目标边不等价，删掉就改了行为。
        if kind == JumpKind::Jmp {
            self.tail_jmp = Some(TailJmp {
                pc: at,
                target: target.to_string(),
                tail_labels: Vec::new(),
            });
        }
    }

    /// 条件码 → `jcc` 的跳转类别。放在 `jmp_rel32` 的码字节表旁边：
    /// 两张表一起漂才能被发现（条件直生分支只从本函数拿 `JumpKind`）。
    ///
    /// 返回 `None` 的意思是「本后端还没有这个条件的 jcc 形态」（S/P/NO 等今天用不到），
    /// 调用方必须把它当成「不能直生」而不是默默退到另一个条件。
    pub(crate) fn jump_kind_for_cc(
        cc: crate::codegen::x86_64::opcode::CondCode,
    ) -> Option<JumpKind> {
        use crate::codegen::x86_64::opcode::CondCode;
        let k = match cc {
            CondCode::Eq => JumpKind::Je,
            CondCode::Ne => JumpKind::Jne,
            CondCode::Lt => JumpKind::Jl,
            CondCode::Le => JumpKind::Jle,
            CondCode::Gt => JumpKind::Jg,
            CondCode::Ge => JumpKind::Jge,
            CondCode::B => JumpKind::Jb,
            CondCode::Ae => JumpKind::Jae,
            CondCode::A => JumpKind::Ja,
            CondCode::Be => JumpKind::Jbe,
            CondCode::Ns => JumpKind::Jns,
            CondCode::O => JumpKind::Jo,
            CondCode::S | CondCode::No | CondCode::P | CondCode::Np => return None,
        };
        Some(k)
    }

    // MOV instructions

    pub fn mov(&mut self, dst: u8, src: u8) {
        // mov dst, src: 使用 0x8B (mov r64, r/m64) 使 dst 在 reg 字段, src 在 r/m 字段
        // REX.R (dst) 与 REX.B (src) 必须独立判断: 二者都 >= 8 时需同时置位,
        // 否则高位源寄存器 (r8-r15) 会被截断为 reg&7 (r8→rax, r12→rsp)
        let mut rex = 0x48u8;
        if dst >= 8 {
            rex |= 0x04;
        }
        if src >= 8 {
            rex |= 0x01;
        }
        let bytes = [rex, 0x8B, 0xC0 | ((dst & 7) << 3) | (src & 7)];
        // AT&T: `mov %src, %dst` (源在前, 目的在后).
        let gas =
            format!("mov {}, {}", GAS_REG64[(src & 15) as usize], GAS_REG64[(dst & 15) as usize]);
        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
    }
    /// 寄存器 → 寄存器**按声明宽度截断**的搬运，用于写进某个 `register asm` 变量的家。
    /// 规范形态：低 `sz` 位是值，高位为 0（读出时再按符号性扩展，见
    /// `mov_reg_extend`）。为什么必须截断：绑定路径原来是裸 64 位 `mov`，于是
    /// `register unsigned int v asm("rbx"); v = 0x100000001UL;` 之后 `v` 读回
    /// 4294967297，而栈槽路径（32 位 store）与 gcc 都是 1 —— 同一个变量在两条通路
    /// 下给出两个值，就是「宽度口径有两套」的直接后果。
    pub fn mov_reg_truncate(&mut self, dst: u8, src: u8, sz: usize) {
        let modrm = 0xC0u8 | ((dst & 7) << 3) | (src & 7);
        match sz {
            1 | 2 => {
                // 收敛到 MovExt (movzx r32, r8/r16).
                use crate::codegen::x86_64::opcode::Operand as O;
                let from = if sz == 1 { Width::B8 } else { Width::B16 };
                let mnemonic = if sz == 1 { "movzbl" } else { "movzwl" };
                let src8_name = if sz == 1 {
                    GAS_REG8[(src & 15) as usize]
                } else {
                    GAS_REG16[(src & 15) as usize]
                };
                let gas = format!("{mnemonic} {src8_name}, {}", GAS_REG32[(dst & 15) as usize]);
                let op = X86_64Opcode::MovExt {
                    rip_relative: false,
                    sign: false,
                    from,
                    to: Width::B32,
                    dst: O::Reg(dst, Width::B32),
                    src: O::Reg(src, from),
                };
                self.emit_insn(&Insn::new(op, &[]).with_gas(gas));
            },
            4 => {
                // mov dst32, src32: 32 位写自动清零高 32 位。dst == src 时也不能跳,
                // 那一次「自己搬自己」正是把高 32 位清掉的动作。
                let mut rex = 0x40u8;
                if dst >= 8 {
                    rex |= 0x04;
                }
                if src >= 8 {
                    rex |= 0x01;
                }
                // 方向必须是 8B (mov r, r/m: ModRM.reg 是目的, rm 是源) —— 与 `mov()`
                // 同一个形态, 只是不带 REX.W。89 /r 的方向正好相反 (reg 是源), 用它
                // 会把变量的旧值当输入搬进来 (实测读出的是栈/参数垃圾)。
                // AT&T: mov %src32, %dst32.
                let gas = format!(
                    "mov {}, {}",
                    GAS_REG32[(src & 15) as usize],
                    GAS_REG32[(dst & 15) as usize],
                );
                if rex == 0x40 {
                    self.emit_insn(&Insn::raw_with_gas(&[0x8B, modrm], &gas));
                } else {
                    self.emit_insn(&Insn::raw_with_gas(&[rex, 0x8B, modrm], &gas));
                }
            },
            _ => {
                if dst != src {
                    self.mov(dst, src);
                }
            },
        }
    }

    /// 从 `mov_reg_truncate` 立下的规范形态**按声明宽度扩展**读出。
    /// 无符号与 8 字节就是普通 64 位搬运（高位本来就是 0 或有效位）；有符号窄类型
    /// 补 movsx/movsxd，与栈槽路径的 `movsxd`/`load_stack_sized` 同口径。
    pub fn mov_reg_extend(&mut self, dst: u8, src: u8, sz: usize, signed: bool) {
        // `DCC_INT32`：4 字节有符号值在寄存器家里的规范形态就是「高半为零」，读出来
        // 只需 32 位搬运（写目的即清零高半），不再 `movsxd`。宽化由消费点负责。
        if sz == 4 && signed && crate::codegen::x86_64::emit::expr::int32_model() {
            self.mov_reg_truncate(dst, src, 4);
            return;
        }
        if sz >= 8 || !signed {
            if dst != src {
                self.mov(dst, src);
            }
            return;
        }
        use crate::codegen::x86_64::opcode::Operand as O;
        let (from, mnemonic) = match sz {
            1 => (Width::B8, "movsbl"),
            2 => (Width::B16, "movswl"),
            _ => (Width::B32, "movsxd"),
        };
        let gas = format!(
            "{} {}, {}",
            mnemonic,
            match sz {
                1 => GAS_REG8[(src & 15) as usize],
                2 => GAS_REG16[(src & 15) as usize],
                _ => GAS_REG32[(src & 15) as usize],
            },
            GAS_REG64[(dst & 15) as usize],
        );
        let op = X86_64Opcode::MovExt {
            rip_relative: false,
            sign: true,
            from,
            to: Width::B64,
            dst: O::Reg(dst, Width::B64),
            src: O::Reg(src, from),
        };
        self.emit_insn(&Insn::new(op, &[]).with_gas(gas));
    }

    /// 非负 imm32 走 5 字节 `mov r32,imm32` 短形（`DCC_IMM32_SHORT_MOV`，**默认开**）。
    ///
    /// 判据本体不在这里 —— 它在 `Insn::mov_reg_imm_compact`，与手写构造子批共用同一个
    /// 形状选择（两个发射点各自写一份就会漂移，本仓的「解码器与构造子形状不一致」两次
    /// 教训都是这个形状）。钉的是默认档；`cargo test` 时不要带 `DCC_IMM32_SHORT_MOV=0`。
    pub fn mov_imm(&mut self, reg: u8, v: i128) {
        if v >= i32::MIN as i128 && v <= i32::MAX as i128 {
            // i32 范围内交给同一个判据点：非负 ⇒ 5/6 字节 `B8+r id`；负 ⇒ 7 字节
            // `REX.W C7 /0 id`（符号扩展）。两条旧分支现在共享一个形状选择。
            self.emit_insn(&Insn::mov_reg_imm_compact(reg, v as i32));
            return;
        }
        // 超出 i32：只能 movabs（REX.W B8+r imm64，10 字节）。
        let reg_name = GAS_REG64[(reg & 15) as usize];
        let mut bytes: Vec<u8> = Vec::with_capacity(10);
        bytes.push(0x48 + if reg >= 8 { 0x01 } else { 0 });
        bytes.push(0xb8 + (reg & 7));
        bytes.extend_from_slice(&(v as i64).to_le_bytes());
        let gas = format!("mov {}, {}", gas_dec_imm(v as i64), reg_name);
        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
    }

    /// 把常量字节偏移累加到 `dst`：能放进 disp32 时用 `add $imm32, %reg`
    /// (81 /0 id)，超出 32 位有符号范围时先 `movabs` 进临时寄存器再
    /// `add %tmp, %dst`。
    ///
    /// x86-64 的 `add r/m64, imm32` 立即数只有 32 位 (符号扩展)，字段偏移
    /// 超过 2^31-1 时 `as i32` 截断会把偏移算成一个无关的小数/负数：
    /// 991014-1 的 `struct huge_struct { short buf[2^62-256]; int a; }` 里
    /// `offsetof(a)` = 2^63-512，截断后成了 -512，取成员地址得到垃圾指针。
    /// 这类"超大结构体"在 GCC torture 里是显式测试项 (991014-1/bf64-1 同族)。
    pub fn add_reg_byte_offset(&mut self, dst: u8, off: i64) {
        if off == 0 {
            return;
        }
        if Self::fits_disp32(off) {
            // add dst, imm32: 走 alu_rm_reg_imm32_b64 (恒 0x81 id, 自带 gas 文本)
            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, off));
            return;
        }
        // >32 位偏移: movabs tmp, off; add dst, tmp (B64)。
        // 临时寄存器避开 dst (rcx 优先, 冲突时用 rdx)。
        let tmp = if dst != 1 { 1u8 } else { 2u8 };
        self.mov_imm(tmp, off as i128);
        self.emit_insn(&Insn::alu_rm_reg_reg(
            crate::codegen::x86_64::opcode::AluOp::Add,
            crate::codegen::shared::asm_operand::Width::B64,
            dst,
            tmp,
        ));
    }

    // Stack instructions

    pub fn push(&mut self, reg: u8) {
        // 类型化 Stack{Push, B64, Reg(reg)}. encode() 已按 reg 号合并:
        //   reg<8:  0x50 + reg
        //   reg>=8: 0x41, 0x50 + (reg & 7)
        let gas = format!("push {}", GAS_REG64[(reg & 15) as usize]);
        let insn = Insn::new(
            X86_64Opcode::Stack {
                op: crate::codegen::x86_64::opcode::StackOp::Push,
                width: Width::B64,
                dst: OpcodeOperand::Reg(reg, Width::B64),
            },
            &[],
        );
        let mut insn = insn;
        insn.gas_text = Some(gas);
        self.emit_insn(&insn);
    }

    pub fn pop(&mut self, reg: u8) {
        // 类型化 Stack{Pop, B64, Reg(reg)}. encode() 已按 reg 号合并:
        //   reg<8:  0x58 + reg
        //   reg>=8: 0x41, 0x58 + (reg & 7)
        let gas = format!("pop {}", GAS_REG64[(reg & 15) as usize]);
        let insn = Insn::new(
            X86_64Opcode::Stack {
                op: crate::codegen::x86_64::opcode::StackOp::Pop,
                width: Width::B64,
                dst: OpcodeOperand::Reg(reg, Width::B64),
            },
            &[],
        );
        let mut insn = insn;
        insn.gas_text = Some(gas);
        self.emit_insn(&insn);
    }

    pub fn store_rsp_qword(&mut self, reg: u8, off: usize) {
        // 类型化 MovRm{ rip_relative: false,B64, [rsp+off], reg}. encode() 自处理 SIB
        // (rm=4=rsp) / disp8 / disp32 / REX.R.
        let gas =
            format!("mov {}, {}", GAS_REG64[(reg & 15) as usize], gas_mem_disp(4, off as i64));
        let insn = Insn::new(
            X86_64Opcode::MovRm {
                rip_relative: false,
                width: Width::B64,
                dst: OpcodeOperand::Mem(MemOperand::bp_disp(4, off as i32)),
                src: OpcodeOperand::Reg(reg, Width::B64),
            },
            &[],
        );
        let mut insn = insn;
        insn.gas_text = Some(gas);
        self.emit_insn(&insn);
    }

    pub fn load_rsp_qword(&mut self, reg: u8, off: usize) {
        // 类型化 MovRm{ rip_relative: false,B64, reg, [rsp+off]}. encode() 自处理 SIB
        // (rm=4=rsp) / disp8 / disp32 / REX.R.
        let gas =
            format!("mov {}, {}", gas_mem_disp(4, off as i64), GAS_REG64[(reg & 15) as usize]);
        let insn = Insn::new(
            X86_64Opcode::MovRm {
                rip_relative: false,
                width: Width::B64,
                dst: OpcodeOperand::Reg(reg, Width::B64),
                src: OpcodeOperand::Mem(MemOperand::bp_disp(4, off as i32)),
            },
            &[],
        );
        let mut insn = insn;
        insn.gas_text = Some(gas);
        self.emit_insn(&insn);
    }

    // R13-relative addressing (frame pointer alternative)

    pub fn emit_lea_r13(&mut self, reg: u8, off: i64) {
        if Self::fits_disp32(off) {
            // 步骤 2b: 收敛到 Lea 变体. 形态: lea reg64, [r13+disp].
            // 原手写字节: 49|rex_r, 0x8D, modrm(disp8|disp32).
            let mut insn = Insn::new(
                X86_64Opcode::Lea {
                    dst: OpcodeOperand::Reg(reg, Width::B64),
                    mem: MemOperand::bp_disp(13, off as i32),
                    rip_relative: false,
                },
                &[],
            );
            let gas = format!("lea {}, {}", gas_mem_disp(13, off), GAS_REG64[(reg & 15) as usize]);
            insn.gas_text = Some(gas);
            if self.emit_insn(&insn) {
                return;
            }
            // 兜底: 与原手写完全一致 (理论上不会走到).
            let rex_r = if reg >= 8 { 0x04 } else { 0 };
            let gas = format!("lea {}, {}", gas_mem_disp(13, off), GAS_REG64[(reg & 15) as usize]);
            self.emit_insn(&Insn::raw_with_gas(&[0x49 | rex_r, 0x8D], &gas));
            self.emit_r13_modrm_disp(reg, off);
        } else {
            self.mov_imm(11, off as i128);
            self.emit_insn(&Insn::raw_bytes(&[0x4D, 0x8D, 0x5C, 0x1D, 0x00])); // lea r11, [r13+r11]
            let rex = 0x49 | if reg >= 8 { 0x04 } else { 0 } | 0x01;
            self.emit_insn(&Insn::raw_bytes(&[rex, 0x8D]));
            self.emit_reg_indirect_modrm(reg, 11);
        }
    }

    /// 取「入口帧顶」：`push %r13` 之后的 rsp，(也就是保存的旧 r13 所在格)。
    ///
    /// 过对齐帧的序言会把 %r13 下调到对齐基线 (`emit_over_align_base`)，此后
    /// `%r13+16` 不再是 CFA、`%r13+8` 不再是返回地址 —— 原值只剩锚点槽里一份
    /// (`emit_over_align_anchor` 写的就是它)。`__builtin_dwarf_cfa` 与
    /// `__builtin_return_address` 都必须从这里起算，否则在带 64 字节对齐局部的
    /// 函数里会拿到一个偏低的假帧顶 (torture/stackalign/dwarf-cfa-1)。
    pub fn emit_entry_frame_top(&mut self, dst: u8) {
        let name = GAS_REG64[(dst & 15) as usize];
        if self.cur_func_do_align && self.cur_func_over_align > 16 {
            let off = self.cur_func_anchor_off;
            self.emit_insn(
                &Insn::mov_rm_mem(true, Width::B64, dst, 13, off as i32)
                    .with_gas(format!("mov {}(%r13), {name}", off)),
            );
        } else {
            self.emit_insn(
                &Insn::mov_rm_reg(Width::B64, dst, 13).with_gas(format!("mov %r13, {name}")),
            );
        }
    }

    /// `lea dst, [base + off]`（基址任意，用于入口帧顶之上继续取偏移）。
    pub fn emit_lea_reg_disp(&mut self, dst: u8, base: u8, off: i64) {
        let mut insn = Insn::new(
            X86_64Opcode::Lea {
                dst: OpcodeOperand::Reg(dst, Width::B64),
                mem: MemOperand::bp_disp(base, off as i32),
                rip_relative: false,
            },
            &[],
        );
        insn.gas_text =
            Some(format!("lea {}, {}", gas_mem_disp(base, off), GAS_REG64[(dst & 15) as usize]));
        self.emit_insn(&insn);
    }

    pub fn emit_mov_mem_r13(&mut self, reg: u8, off: i64) {
        self.load_stack(reg, off);
    }

    pub fn emit_r13_modrm_disp(&mut self, reg_field: u8, off: i64) -> bool {
        if Self::fits_disp8(off) {
            self.emit_insn(&Insn::raw_bytes(&[0x45 | ((reg_field & 7) << 3), off as i8 as u8]));
            true
        } else if Self::fits_disp32(off) {
            self.emit_insn(&Insn::raw_bytes(&[0x85 | ((reg_field & 7) << 3)]));
            self.emit_insn(&Insn::raw_bytes(&(off as i32).to_le_bytes()));
            true
        } else {
            false
        }
    }

    pub fn emit_reg_indirect_modrm(&mut self, reg_field: u8, base: u8) {
        let rm = base & 7;
        if rm == 4 {
            self.emit_insn(&Insn::raw_bytes(&[0x04 | ((reg_field & 7) << 3), 0x24]));
        } else if rm == 5 {
            self.emit_insn(&Insn::raw_bytes(&[0x45 | ((reg_field & 7) << 3), 0x00]));
        } else {
            self.emit_insn(&Insn::raw_bytes(&[(reg_field & 7) << 3 | rm]));
        }
    }

    // Stack frame variable management

    pub fn var_offset(&mut self, name: &str) -> i64 {
        if let Some(&(off, _)) = self.var_map.get(name) {
            return off;
        }
        // 兜底路径必须是**异常**而不是常规：一个没在规划期登记的名字在这里只能按
        // `Type::Int` 猜一个槽（非 int 的对象因此被按错宽度存取），而且晚分配带的容量
        // 也因此无法预知。规划期现在已经把体内被引用的名字都登过
        // （`plan_late_slot_budget`），所以走到这里就是后端不变量破坏：点名，本次
        // 编译失败（Error 级诊断），仍分配一个槽只为让后续流程不崩。
        self.report_internal_bug(
            "E1134",
            format!(
                "frame slot for '{}' was never planned; the emission-time fallback guesses Type::Int and is a backend invariant violation",
                name
            ),
            "把这个名字加进规划期登记（`func_setup::plan_late_slot_budget` / \
                 `collect_frame_var_decls`），或在发射点显式 register_var 并给出真实类型",
        );
        if std::env::var_os("DCC_LATE_ALLOC").is_some() {
            eprintln!("LATE func={} name={} slots=1 ty=Int", self.current_func_name, name);
        }
        // 懒分配路径: 委托给 register_var 以保证偏移计算一致
        self.register_var(name, &Type::Int)
    }

    pub fn load_stack(&mut self, reg: u8, off: i64) {
        self.load_stack_sized(reg, off, 8);
    }

    pub fn store_stack(&mut self, reg: u8, off: i64) {
        if Self::fits_disp32(off) {
            // 收敛到 MovRm{ rip_relative: false,B64, [r13+off], reg}. encode() 自处理
            // REX.W/B (r13 base) / REX.R (reg) / ModRM disp8|disp32.
            // 原手写: 49|rex_r, 0x89, modrm(disp8/disp32).
            use crate::codegen::shared::asm_operand::Width as W;
            let gas = format!("mov {}, {}", GAS_REG64[(reg & 15) as usize], gas_mem_disp(13, off));
            let mut insn = Insn::new(
                X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: W::B64,
                    dst: OpcodeOperand::Mem(MemOperand {
                        disp: off as i32,
                        base: Some(13),
                        index: None,
                        seg: None,
                    }),
                    src: OpcodeOperand::Reg(reg, W::B64),
                },
                &[],
            );
            insn.gas_text = Some(gas);
            if self.emit_insn(&insn) {
                return;
            }
            // 兜底: 原手写字节序列.
            let mut rex: u8 = 0x49;
            if reg >= 8 {
                rex |= 0x04;
            }
            let reg_field = reg & 7;
            let (modrm, disp_bytes) = gas_modrm_disp_bytes(reg_field, 13, off);
            let mut bytes: Vec<u8> = Vec::with_capacity(2 + 1 + disp_bytes.len());
            bytes.push(rex);
            bytes.push(0x89);
            bytes.push(modrm);
            bytes.extend_from_slice(&disp_bytes);
            let gas = format!("mov {}, {}", GAS_REG64[(reg & 15) as usize], gas_mem_disp(13, off));
            self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
        } else {
            self.emit_lea_r13(11, off);
            let mut rex = 0x49u8;
            if reg >= 8 {
                rex |= 0x04;
            }
            self.emit_insn(&Insn::raw_bytes(&[rex, 0x89]));
            self.emit_reg_indirect_modrm(reg, 11);
        }
    }

    /// 把 `src` 的值按 `sz` 字节存到 `base` 指向的地址（`[base]` 无位移形式）。
    ///
    /// `store_stack` 只会写帧内 `[r13+disp]`；而内联汇编的输出操作数绑到
    /// `a[i]` / `*p` / `s.f` 这类**非 Ident 左值**时，目标地址是运行时算出来的指针，
    /// 必须走这条。ModRM/SIB 交给 `emit_reg_indirect_modrm`，因此 base 可以是任意
    /// GP（含需要 SIB 的 rsp/r12 与需要 disp8 的 rbp/r13）。
    pub fn store_reg_to_ptr(&mut self, src: u8, base: u8, sz: usize) {
        // 收敛到 MovRm{ rip_relative: false,width, [base], src}. encode() 自处理 REX.R/B /
        // need_high_byte (spl/bpl/sil/dil 需 REX) / SIB (rsp=4 base) / mod=00.
        use crate::codegen::shared::asm_operand::Width as W;
        let width = match sz {
            1 => W::B8,
            2 => W::B16,
            4 => W::B32,
            _ => W::B64,
        };
        let gas_reg_lo = match sz {
            1 => GAS_REG8[(src & 15) as usize].to_string(),
            2 => GAS_REG16[(src & 15) as usize].to_string(),
            4 => GAS_REG32[(src & 15) as usize].to_string(),
            _ => GAS_REG64[(src & 15) as usize].to_string(),
        };
        let gas = format!("mov {}, ({})", gas_reg_lo, GAS_REG64[(base & 15) as usize]);
        let insn = Insn::new(
            X86_64Opcode::MovRm {
                rip_relative: false,
                width,
                dst: OpcodeOperand::Mem(MemOperand {
                    disp: 0,
                    base: Some(base),
                    index: None,
                    seg: None,
                }),
                src: OpcodeOperand::Reg(src, width),
            },
            &[],
        )
        .with_gas(gas);
        if self.emit_insn(&insn) {
            return;
        }
        // 兜底: 原手写字节序列.
        // `88 /r`（mov r/m8, r8）的位序：ModRM.reg 是**值**寄存器 src，r/m 是基址
        // base。所以 REX.R 只看 src>=8，REX.B 只看 base>=8。
        // src 落在 r4-r7（spl/bpl/sil/dil）时只需要「存在 REX 前缀」，绝不能去置
        // REX.B —— 那会把 base 搬到高 8 个寄存器（实测 `mov %sil,(%rbx)` 被编成
        // `mov %sil,(%r11)`，直接段错误）。need_rex 因此单独算。
        let mut rex = 0x40u8;
        if src >= 8 {
            rex |= 0x04;
        }
        if base >= 8 {
            rex |= 0x01;
        }
        let need_rex = rex != 0x40 || (sz == 1 && (4..8).contains(&(src & 7)));
        match sz {
            1 => {
                if need_rex {
                    self.emit_insn(&Insn::raw_bytes(&[rex]));
                }
                self.emit_insn(&Insn::raw_bytes(&[0x88]));
            },
            2 => {
                self.emit_insn(&Insn::raw_bytes(&[0x66]));
                if rex != 0x40 {
                    self.emit_insn(&Insn::raw_bytes(&[rex]));
                }
                self.emit_insn(&Insn::raw_bytes(&[0x89]));
            },
            4 => {
                if rex != 0x40 {
                    self.emit_insn(&Insn::raw_bytes(&[rex]));
                }
                self.emit_insn(&Insn::raw_bytes(&[0x89]));
            },
            _ => {
                self.emit_insn(&Insn::raw_bytes(&[rex | 0x08]));
                self.emit_insn(&Insn::raw_bytes(&[0x89]));
            },
        }
        self.emit_reg_indirect_modrm(src, base);
    }

    /// `[base] <- xmm`：`bits` = 32 (movss) / 64 (movsd) / 128 (movups)。
    /// 编码与 `store_xmm32_stack`/`store_xmm64_stack` 同族，只是寻址换成 `[base]`，
    /// 用于「SSE 输出绑到 `a[i]` / `*p` 这类非 Ident 左值」的写回
    /// （见 `writeback_asm_general_lvalue`）。
    pub fn store_xmm_to_ptr(&mut self, xmm: u8, base: u8, bits: u8) {
        let prefix: u8 = match bits {
            32 => 0xF3,
            64 => 0xF2,
            _ => 0,
        };
        let mut rex = 0x40u8;
        if xmm >= 8 {
            rex |= 0x04;
        }
        if base >= 8 {
            rex |= 0x01;
        }
        if prefix != 0 {
            self.emit_insn(&Insn::raw_bytes(&[prefix]));
        }
        if rex != 0x40 {
            self.emit_insn(&Insn::raw_bytes(&[rex]));
        }
        self.emit_insn(&Insn::raw_bytes(&[0x0F, 0x11]));
        self.emit_reg_indirect_modrm(xmm, base);
    }

    pub fn load_stack_sized(&mut self, reg: u8, off: i64, size: usize) {
        if size == 16 {
            // __int128 元素: 低 64 位 → reg (rax), 高 64 位 → reg+2 (rdx).
            // 所有 16 字节调用方均传 reg=0 (__int128 约定 rax:rdx).
            self.load_stack_sized(reg, off, 8);
            self.load_stack_sized(reg.wrapping_add(2), off + 8, 8);
            return;
        }
        if Self::fits_disp32(off) {
            // 收敛到 MovExt / MovRm typed opcode. 与原手写逐字节对齐:
            //   size=1: MovExt{ rip_relative: false,sign=false, from=B8, to=B32, reg, [r13+off]}  (0F B6)
            //   size=2: MovExt{ rip_relative: false,sign=false, from=B16, to=B32, reg, [r13+off]} (0F B7)
            //   size=4: MovRm{ rip_relative: false,B32, reg, [r13+off]}                          (8B)
            //   size=8: MovRm{ rip_relative: false,B64, reg, [r13+off]}                          (48 8B)
            // encode() 自处理 REX.R/B / ModRM disp8|disp32 (off=-128 边界与原手写 i8::try_from 一致).
            use crate::codegen::shared::asm_operand::Width as W;
            let (op, mnem, reg_name): (X86_64Opcode, &str, &str) = match size {
                1 => (
                    X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: W::B8,
                        to: W::B32,
                        dst: OpcodeOperand::Reg(reg, W::B32),
                        src: OpcodeOperand::Mem(MemOperand {
                            disp: off as i32,
                            base: Some(13),
                            index: None,
                            seg: None,
                        }),
                    },
                    "movzbl",
                    GAS_REG32[(reg & 15) as usize],
                ),
                2 => (
                    X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: W::B16,
                        to: W::B32,
                        dst: OpcodeOperand::Reg(reg, W::B32),
                        src: OpcodeOperand::Mem(MemOperand {
                            disp: off as i32,
                            base: Some(13),
                            index: None,
                            seg: None,
                        }),
                    },
                    "movzwl",
                    GAS_REG32[(reg & 15) as usize],
                ),
                4 => (
                    X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: W::B32,
                        dst: OpcodeOperand::Reg(reg, W::B32),
                        src: OpcodeOperand::Mem(MemOperand {
                            disp: off as i32,
                            base: Some(13),
                            index: None,
                            seg: None,
                        }),
                    },
                    "mov",
                    GAS_REG32[(reg & 15) as usize],
                ),
                _ => (
                    X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: W::B64,
                        dst: OpcodeOperand::Reg(reg, W::B64),
                        src: OpcodeOperand::Mem(MemOperand {
                            disp: off as i32,
                            base: Some(13),
                            index: None,
                            seg: None,
                        }),
                    },
                    "mov",
                    GAS_REG64[(reg & 15) as usize],
                ),
            };
            let gas = format!("{} {}, {}", mnem, gas_mem_disp(13, off), reg_name);
            let mut insn = Insn::new(op, &[]);
            insn.gas_text = Some(gas);
            if self.emit_insn(&insn) {
                return;
            }
            // 兜底: 原手写字节序列 (理论上不会走到).
            let rex_r = if reg >= 8 { 0x04 } else { 0 };
            let (opc_prefix, opc): (u8, &[u8]) = match size {
                1 => (0x41 | rex_r, &[0x0F, 0xB6]),
                2 => (0x41 | rex_r, &[0x0F, 0xB7]),
                4 => (0x41 | rex_r, &[0x8B]),
                _ => (0x49 | rex_r, &[0x8B]),
            };
            let (modrm, disp_bytes) = gas_modrm_disp_bytes(reg & 7, 13, off);
            let mut bytes: Vec<u8> = Vec::with_capacity(1 + opc.len() + 1 + disp_bytes.len());
            bytes.push(opc_prefix);
            bytes.extend_from_slice(opc);
            bytes.push(modrm);
            bytes.extend_from_slice(&disp_bytes);
            let (mnem, reg_name): (&str, &str) = match size {
                1 => ("movzbl", GAS_REG32[(reg & 15) as usize]),
                2 => ("movzwl", GAS_REG32[(reg & 15) as usize]),
                4 => ("mov", GAS_REG32[(reg & 15) as usize]),
                _ => ("mov", GAS_REG64[(reg & 15) as usize]),
            };
            let gas = format!("{} {}, {}", mnem, gas_mem_disp(13, off), reg_name);
            self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
        } else {
            self.emit_lea_r13(11, off);
            let rex = match size {
                1 | 2 | 4 => 0x41 | if reg >= 8 { 0x04 } else { 0 },
                _ => 0x49 | if reg >= 8 { 0x04 } else { 0 },
            };
            match size {
                1 => self.emit_insn(&Insn::raw_bytes(&[rex, 0x0F, 0xB6])),
                2 => self.emit_insn(&Insn::raw_bytes(&[rex, 0x0F, 0xB7])),
                4 => self.emit_insn(&Insn::raw_bytes(&[rex, 0x8B])),
                _ => self.emit_insn(&Insn::raw_bytes(&[rex, 0x8B])),
            };
            self.emit_reg_indirect_modrm(reg, 11);
        }
    }

    pub fn emit_store(&mut self, src_reg: u8, offset: i64, size: usize) {
        use crate::codegen::shared::asm_operand::Width as W;
        use crate::codegen::x86_64::emit::gas::{
            REG16 as GAS_REG16, REG32 as GAS_REG32, REG64 as GAS_REG64, REG8 as GAS_REG8,
        };
        let emit_direct = |this: &mut Self, src_reg: u8, offset: i64, size: usize| {
            // 收敛到 MovRm{ rip_relative: false,width, [r13+offset], src_reg}. encode() 自处理
            // 0x66 前缀 / REX.W/B / ModRM disp8|disp32.
            // B8 说明: base=r13(13)>=8 → REX.B 恒发, 与手写 0x41|rex_r 等价.
            let width = match size {
                1 => W::B8,
                2 => W::B16,
                4 => W::B32,
                8 => W::B64,
                _ => return,
            };
            let gas_reg_lo = match size {
                1 => GAS_REG8[(src_reg & 15) as usize].to_string(),
                2 => GAS_REG16[(src_reg & 15) as usize].to_string(),
                4 => GAS_REG32[(src_reg & 15) as usize].to_string(),
                _ => GAS_REG64[(src_reg & 15) as usize].to_string(),
            };
            let gas = format!("mov {}, {}(%r13)", gas_reg_lo, offset);
            let mut insn = Insn::new(
                X86_64Opcode::MovRm {
                    rip_relative: false,
                    width,
                    dst: OpcodeOperand::Mem(MemOperand {
                        disp: offset as i32,
                        base: Some(13),
                        index: None,
                        seg: None,
                    }),
                    src: OpcodeOperand::Reg(src_reg, width),
                },
                &[],
            );
            insn.gas_text = Some(gas);
            if this.emit_insn(&insn) {
                return;
            }
            // 兜底: 原手写字节序列.
            let (rex, op, width_prefix) = match size {
                1 => (0x41u8 | if src_reg >= 8 { 0x04 } else { 0 }, 0x88u8, None),
                2 => (0x41u8 | if src_reg >= 8 { 0x04 } else { 0 }, 0x89u8, Some(0x66u8)),
                4 => (0x41u8 | if src_reg >= 8 { 0x04 } else { 0 }, 0x89u8, None),
                8 => (0x49u8 | if src_reg >= 8 { 0x04 } else { 0 }, 0x89u8, None),
                _ => return,
            };
            let mut bytes: Vec<u8> = Vec::new();
            if let Some(p) = width_prefix {
                bytes.push(p);
            }
            bytes.push(rex);
            bytes.push(op);
            let off_u8: u8 = (offset & 0xFF) as u8;
            let modrm_disp8: u8 = 0x45 | ((src_reg & 7) << 3);
            let modrm_disp32: u8 = 0x85 | ((src_reg & 7) << 3);
            if Self::fits_disp8(offset) {
                bytes.push(modrm_disp8);
                bytes.push(off_u8);
            } else if Self::fits_disp32(offset) {
                bytes.push(modrm_disp32);
                bytes.extend_from_slice(&(offset as i32).to_le_bytes());
            }
            let gas = format!("mov {}, {}(%r13)", gas_reg_lo, offset);
            this.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
        };

        if Self::fits_disp32(offset) {
            emit_direct(self, src_reg, offset, size);
            return;
        }

        // big disp: 走 lea r11, off(r13); mov reg, (r11) 路径
        self.emit_lea_r13(11, offset);
        match size {
            1 => {
                let rex = 0x41u8 | if src_reg >= 8 { 0x04 } else { 0 };
                self.emit_insn(&Insn::raw_bytes(&[rex, 0x88]));
                self.emit_reg_indirect_modrm(src_reg, 11);
            },
            2 => {
                let rex = 0x41u8 | if src_reg >= 8 { 0x04 } else { 0 };
                self.emit_insn(&Insn::raw_bytes(&[0x66, rex, 0x89]));
                self.emit_reg_indirect_modrm(src_reg, 11);
            },
            4 => {
                let rex = 0x41u8 | if src_reg >= 8 { 0x04 } else { 0 };
                self.emit_insn(&Insn::raw_bytes(&[rex, 0x89]));
                self.emit_reg_indirect_modrm(src_reg, 11);
            },
            8 => {
                let rex = 0x49u8 | if src_reg >= 8 { 0x04 } else { 0 };
                self.emit_insn(&Insn::raw_bytes(&[rex, 0x89]));
                self.emit_reg_indirect_modrm(src_reg, 11);
            },
            _ => {},
        }
    }

    /// 「地址与目的地是同一个号」的按类型装载（`mov (%dst) -> dst` 一族）。
    ///
    /// ModRM 的 reg 与 r/m 两个字段都是 dst ⇒ `dst>=8` 必须**同时**置 REX.R 与 REX.B
    /// （0x05）；而 rm==4（%rsp/%r12）在 mod=00 下必须带 SIB、rm==5（%rbp/%r13）在
    /// mod=00 下是 disp32 绝对寻址 —— 后两条由 [`Self::emit_reg_indirect_modrm`] 单源承担。
    ///
    /// 站点以前手写 `((dst&7)<<3)|(dst&7)`，既不发 REX 也不发 SIB，
    /// 于是 dst<8 时逐字正确、dst 落在 4/5/12/13 时读的是**别人的地址**。把家与
    /// 右操作数暂存号灌进高位寄存器之后，这条从死分支变成常走分支（实测
    /// `tests/fixtures/c/seg_object_body.c` 的 `gs.b += 4` 在 -O0 直接 SIGSEGV：地址算进
    /// %r8，装载却按 `(%rax)` 读，而 %rax 当时是右操作数 4）。dst<8 时发出的字节与旧
    /// 写法逐字相同（三档哈希是裁判）。
    pub fn emit_load_self_typed(&mut self, size: usize, is_signed: bool, dst: u8) {
        // 位序: 自反 ModRM, 同一个号既在 reg 又在 r/m ⇒ 两个扩展位都要置, 判据见
        let rb = if dst >= 8 { 0x05 } else { 0u8 };
        let reg64 = crate::codegen::x86_64::emit::gas::REG64[(dst & 15) as usize];
        let reg32 = crate::codegen::x86_64::emit::gas::REG32[(dst & 15) as usize];
        // ModRM / SIB 字节构造: rm 字段 = dst & 7
        let rm = dst & 7;
        let (modrm_byte, extra): (u8, Option<u8>) = if rm == 4 {
            // SIB: mod=00, reg=dst&7, rm=100 → ModRM=reg<<3|0x04, SIB=0x24 (no base)
            (((dst & 7) << 3) | 0x04, Some(0x24))
        } else if rm == 5 {
            // mod=10 (disp32), reg=dst&7, rm=101 → ModRM=0x80|reg<<3|0x05, disp32=0
            // 注意: mod=00 时 rm=101 是 RIP-relative, 不是 [rbp+disp32]!
            (0x80 | ((dst & 7) << 3) | 0x05, None)
        } else {
            (((dst & 7) << 3) | rm, None)
        };
        let mem_disp = if rm == 5 { vec![0x00, 0x00, 0x00, 0x00] } else { vec![] };
        let gas_mem = match rm {
            4 => format!("({})", reg64), // SIB 无 base: 一般不会出现 rsp/r12 自反, 保守写 (reg)
            5 => format!("({})", reg64), // rbp/r13 自反, 走 disp32=0
            _ => format!("({})", reg64),
        };
        let (bytes, gas): (Vec<u8>, String) = match size {
            1 => {
                let mut b = vec![
                    0x48 | rb,
                    0x0F,
                    if is_signed { 0xBE } else { 0xB6 },
                    modrm_byte,
                ];
                if let Some(e) = extra {
                    b.push(e);
                }
                b.extend_from_slice(&mem_disp);
                let op = if is_signed { "movsbq" } else { "movzbq" };
                (b, format!("{} {}, {}", op, gas_mem, reg64))
            },
            2 => {
                let mut b = vec![
                    0x48 | rb,
                    0x0F,
                    if is_signed { 0xBF } else { 0xB7 },
                    modrm_byte,
                ];
                if let Some(e) = extra {
                    b.push(e);
                }
                b.extend_from_slice(&mem_disp);
                let op = if is_signed { "movswq" } else { "movzwq" };
                (b, format!("{} {}, {}", op, gas_mem, reg64))
            },
            4 => {
                if is_signed && !crate::codegen::x86_64::emit::expr::int32_model() {
                    // movsxd r64, r/m32：REX.W 必留（32 位源要符号扩展到 64 位）
                    let mut b = vec![0x48 | rb, 0x63, modrm_byte];
                    if let Some(e) = extra {
                        b.push(e);
                    }
                    b.extend_from_slice(&mem_disp);
                    (b, format!("movsxd {}, {}", gas_mem, reg64))
                } else {
                    // mov r32, r/m32：32 位写自动零扩展高 32 位，不带 REX.W；低 8 号时
                    // 一个前缀都不发（裸 0x40 不扩任何字段，只多占一字节）。
                    let mut b = Vec::new();
                    if rb != 0 {
                        b.push(0x40 | rb);
                    }
                    b.push(0x8B);
                    b.push(modrm_byte);
                    if let Some(e) = extra {
                        b.push(e);
                    }
                    b.extend_from_slice(&mem_disp);
                    (b, format!("mov {}, {}", gas_mem, reg32))
                }
            },
            _ => {
                let mut b = vec![0x48 | rb, 0x8B, modrm_byte];
                if let Some(e) = extra {
                    b.push(e);
                }
                b.extend_from_slice(&mem_disp);
                (b, format!("mov {}, {}", gas_mem, reg64))
            },
        };
        // 对 rm==4/5 的 SIB/disp32 情况已按 emit_reg_indirect_modrm 同规则手工拼好字节.
        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
    }

    /// 目标导向的标量载入：地址在 `base` 号里、结果落 `dst`、`disp` 是常量偏移。
    ///
    /// 与 [`Self::emit_load_mem_typed`] 的分工：后者是「地址恒在
    /// `%rax`、结果恒在 `%rax`」的老约定，保留给没改写的调用点；本函数只服务能直接给出
    /// base/dst 的调用点。两类形状不合并是为了不把 14 个调用点一次摊成语义面。
    ///
    /// 返回 `false` = 这个类型/宽度本函数不支持（浮点走 xmm/st(0) 通道、`__int128` 走
    /// rdx:rax 成对，都不接受任意 dst），调用方必须退回原路径——宁可少优化，不能错值。
    pub fn emit_load_mem_typed_at(&mut self, size: usize, ty: &Type, base: u8, dst: u8) -> bool {
        use crate::codegen::shared::asm_operand::Width;
        if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            return false;
        }
        match size {
            8 => {
                self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, dst, base, 0));
            },
            4 => {
                if Self::is_signed_int(ty) && !crate::codegen::x86_64::emit::expr::int32_model() {
                    self.emit_insn(&Insn::mov_ext_mem(true, Width::B32, Width::B64, dst, base, 0));
                } else {
                    // 32 位写自动零扩展高 32 位：与 `size<8 && !signed` 的老路径同一形状。
                    // `DCC_INT32` 下 4 字节有符号也走这一条（规范形态就是高半为零）。
                    self.emit_insn(&Insn::mov_rm_mem(true, Width::B32, dst, base, 0));
                }
            },
            2 => {
                self.emit_insn(&Insn::mov_ext_mem(
                    Self::is_signed_int(ty),
                    Width::B16,
                    Width::B64,
                    dst,
                    base,
                    0,
                ));
            },
            1 => {
                self.emit_insn(&Insn::mov_ext_mem(
                    Self::is_signed_int(ty),
                    Width::B8,
                    Width::B64,
                    dst,
                    base,
                    0,
                ));
            },
            _ => return false,
        }
        true
    }

    /// [`emit_load_mem_typed_at`] 的带位移版：`mov dst, [base+disp]`。
    ///
    /// 与 `_at` 同一条宽度/扩展规则（4 字节有符号在非 `DCC_INT32` 下是 `movsxd`），
    /// 只多一个 ModRM disp —— 这是「基址留在原号、不搬进 `%rax`」的那条路要的形态。
    ///
    /// **帧槽 CSE**：如果同一帧槽偏移在本函数里已被装载过，这里优先复用已有寄存器，
    /// 避免重复 `mov disp(%r13), %reg` / `movsxd disp(%r13), %reg`。缓冲在函数起始被清零，
    /// 保证跨函数不泄漏。
    pub fn emit_load_mem_typed_at_disp(
        &mut self,
        size: usize,
        ty: &Type,
        base: u8,
        disp: i32,
        dst: u8,
    ) -> bool {
        use crate::codegen::shared::asm_operand::Width;

        // --- 帧槽 CSE 开始：当 base == 13（%r13）且有符号整负载，检查缓冲 ---
        if base == 13 && matches!(size, 4 | 8) && !matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            if let Some(&cached_dst) = self.frame_slot_cache.get(&disp) {
                if cached_dst == dst {
                    // 缓存命中且寄存器相同，直接复用，不发指令
                    return true;
                }
                // 寄存器不同，发一条 `mov dst, cached_dst` 复制值
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    Width::B64,
                    dst,
                    cached_dst,
                    0,
                ));
                // 更新缓存：记录目标寄存器为本偏移的新缓存
                self.frame_slot_cache.insert(disp, dst);
                // 复制完成后直接返回，不再发原负载指令
                return true;
            }
        }
        // --- 帧槽 CSE 结束 ---

        if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            return false;
        }
        match size {
            8 => {
                self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, dst, base, disp));
                // 8字节有符号负载后，记入帧槽缓存（偏移 -> 目标寄存器），供下次复用
                self.frame_slot_cache.insert(disp, dst);
            },
            4 => {
                if Self::is_signed_int(ty) && !crate::codegen::x86_64::emit::expr::int32_model() {
                    self.emit_insn(&Insn::mov_ext_mem(
                        true,
                        Width::B32,
                        Width::B64,
                        dst,
                        base,
                        disp,
                    ));
                } else {
                    self.emit_insn(&Insn::mov_rm_mem(true, Width::B32, dst, base, disp));
                }
                // 32字节在 32位模型下也不走 sign-ext，但为保险也记录缓存
                self.frame_slot_cache.insert(disp, dst);
            },
            2 => {
                self.emit_insn(&Insn::mov_ext_mem(
                    Self::is_signed_int(ty),
                    Width::B16,
                    Width::B64,
                    dst,
                    base,
                    disp,
                ));
                self.frame_slot_cache.insert(disp, dst);
            },
            1 => {
                self.emit_insn(&Insn::mov_ext_mem(
                    Self::is_signed_int(ty),
                    Width::B8,
                    Width::B64,
                    dst,
                    base,
                    disp,
                ));
                self.frame_slot_cache.insert(disp, dst);
            },
            _ => return false,
        }
        true
    }

    /// [`emit_load_mem_typed_at`] 的 SIB 版：`mov dst, [base + index*scale + disp]`。
    ///
    /// 宽度/扩展规则与 `_at_disp` 逐条一致；`scale` 只收 x86 允许的 1/2/4/8。
    /// 调用方（`mem/access.rs::try_sib_load`）已经保证元素是 GP 标量、索引在
    /// `index` 号里且是 64 位规范值 —— 本函数不再做活性/规范化判断。
    pub fn emit_load_mem_typed_at_sib(
        &mut self,
        size: usize,
        ty: &Type,
        base: u8,
        index: u8,
        scale: u8,
        disp: i32,
        dst: u8,
    ) -> bool {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{MemOperand, Operand, X86_64Opcode};
        if !matches!(scale, 1 | 2 | 4 | 8) {
            return false;
        }
        if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            return false;
        }
        let mem = MemOperand {
            disp,
            base: Some(base),
            index: Some((index, scale)),
            seg: None,
        };
        let mov_rm = |width: Width| X86_64Opcode::MovRm {
            rip_relative: false,
            width,
            dst: Operand::Reg(dst, width),
            src: Operand::Mem(mem.clone()),
        };
        let mov_ext = |sign: bool, from: Width| X86_64Opcode::MovExt {
            rip_relative: false,
            sign,
            from,
            to: Width::B64,
            dst: Operand::Reg(dst, Width::B64),
            src: Operand::Mem(mem.clone()),
        };
        let op = match size {
            8 => mov_rm(Width::B64),
            4 => {
                if Self::is_signed_int(ty) && !crate::codegen::x86_64::emit::expr::int32_model() {
                    mov_ext(true, Width::B32)
                } else {
                    mov_rm(Width::B32)
                }
            },
            2 => mov_ext(Self::is_signed_int(ty), Width::B16),
            1 => mov_ext(Self::is_signed_int(ty), Width::B8),
            _ => return false,
        };
        self.emit_insn(&Insn::new(op, &[]));
        true
    }

    pub fn emit_load_mem_typed(&mut self, size: usize, ty: &Type) {
        if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            // 单一真源：long double 必须 `fld tbyte [rax]`，
            // 不能再 `movsd` 读低 8 字节（真 80-bit 落槽后低 8 字节只是尾数）。
            // binary128 必须 `movups` 读整 16 字节，落到 GP 寄存器（emit_load_mem）
            // 只会把地址/低半当值 —— 数组元素/解引用读 f128 因此拿到栈地址。
            self.emit_load_scalar_float_at(ty, 0);
            return;
        }
        match ty {
            Type::Float => {
                self.emit_insn(&Insn::simd_mov_mem_base(
                    false,
                    crate::codegen::x86_64::opcode::SimdWidth::SS,
                    0,
                    0,
                    0,
                ));
            }, // movss xmm0, [rax]
            Type::Double => {
                self.emit_insn(&Insn::simd_mov_mem_base(
                    false,
                    crate::codegen::x86_64::opcode::SimdWidth::SD,
                    0,
                    0,
                    0,
                ));
            }, // movsd xmm0, [rax]
            _ => {
                if size < 8 && Self::is_signed_int(ty) {
                    match size {
                        1 => {
                            self.emit_insn(&Insn::mov_ext_mem(
                                true,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                                0,
                            ));
                        }, // movsbq rax, [rax]
                        2 => {
                            self.emit_insn(&Insn::mov_ext_mem(
                                true,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                                0,
                            ));
                        }, // movswq rax, [rax]
                        _ => {
                            if crate::codegen::x86_64::emit::expr::int32_model() {
                                // `DCC_INT32`：32 位有符号载入即规范形态，走普通 B32 load。
                                self.emit_load_mem(size);
                            } else {
                                self.emit_insn(&Insn::mov_ext_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    0,
                                    0,
                                ));
                            }
                        }, // movsxd rax, [rax]
                    };
                } else {
                    self.emit_load_mem(size);
                }
            },
        }
    }

    // RSP manipulation

    /// `sub rsp, imm` / `add rsp, imm` 对 rsp 的**有符号下推量**（正 = rsp 变小）。
    ///
    /// 这一族在本后端全部走裸字节构造子（`Insn::sub_rsp_imm`/`add_rsp_imm`
    /// 及其 `_gas` 变体、`emit_sub_rsp`/`emit_add_rsp`），没有类型化 opcode 可
    /// match，所以按最终编码识别 —— `48 83 EC ib` / `48 81 EC id`（sub）与
    /// `48 83 C4 ib` / `48 81 C4 id`（add），这四种字节序列只可能是对 rsp 的
    /// 立即数加减，不存在误判。`emit_insn` 用它把出参区一并记进 `stack_shift`。
    /// 把「rsp 比帧线低多少」这本账往前推一步。判据只有一条：**能不能证明这条指令
    /// 对 rsp 的影响**；证明不了就弃账（本函数此后一律走旧式尾声），绝不猜。
    ///
    /// 三层，从强到弱：
    /// 1. **类型化 opcode**（`Stack{Push|Pop}` 与 `AluRm{Add|Sub, B64, dst=%rsp, src=Imm}`）
    ///    —— 这是本后端自己发帧指令的唯一出口，与 `stack_shift` 用的是同一个判据。
    /// 2. **gas 文本**（缺了已由 `op.render()` 兜底）—— AT&T 里「写 rsp」必然把 `%rsp`
    ///    露在最后一个逗号之后，只把它当基址用（`mov %rax, -8(%rsp)`）的不算写。
    /// 3. **既没类型化也没文本**（`/* raw */` 那批手写序列：金丝雀的 `mov %gs:0x28,%rax`、
    ///    段前缀、`mfence`……）—— 默认中性。这一条不是猜：本端所有会写 rsp 的发射都走
    ///    第 1 层那两个构造子，唯一的例外是**内联汇编**，而它在
    ///    [`Codegen::mark_asm_stack_effects`] 里被就地弃账。
    fn note_rsp_ledger(
        &mut self,
        op: &crate::codegen::x86_64::opcode::X86_64Opcode,
        text: Option<&str>,
    ) {
        use crate::codegen::x86_64::opcode::{AluOp, StackOp, X86_64Opcode};
        let Some(cur) = self.rsp_below_frame_line else {
            return;
        };
        // 1) 类型化：本端发帧指令的两个出口。
        let typed: Option<Option<i64>> = match op {
            // 只认「64 位、目的是寄存器」这一形：那正是全后端 push/pop 的唯一构造
            // （`Insn::stack_op_reg` 与各原始站点都这么造）。别处一旦出现 `pushl`/
            // `push m`/`pop %rsp` 之类，这里编不进 → 落进「证不了」，宁可退回旧式尾声。
            X86_64Opcode::Stack {
                op: StackOp::Push,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: OpcodeOperand::Reg(_, crate::codegen::shared::asm_operand::Width::B64),
            } => Some(Some(8)),
            X86_64Opcode::Stack {
                op: StackOp::Pop,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: OpcodeOperand::Reg(_, crate::codegen::shared::asm_operand::Width::B64),
            } => Some(Some(-8)),
            X86_64Opcode::AluRm {
                op,
                width,
                dst,
                src,
            } => {
                use crate::codegen::shared::asm_operand::Width;
                let dst_is_rsp = matches!(dst, OpcodeOperand::Reg(4, _));
                if !dst_is_rsp || !matches!(width, Width::B64) {
                    None
                } else if let OpcodeOperand::Imm(n) = src {
                    match op {
                        AluOp::Sub => Some(Some(*n)),  // 下移 N
                        AluOp::Add => Some(Some(-*n)), // 上移 N
                        // `and $-16, %rsp` 这类：改得动 rsp 但幅度不由我们解释
                        _ => Some(None),
                    }
                } else {
                    // `sub %r11, %rsp`（超大帧那条形）——幅度不可静态知，弃账。
                    Some(None)
                }
            },
            _ => None,
        };
        if let Some(delta) = typed {
            self.apply_rsp_ledger(delta, text);
            return;
        }
        // 3) 无文本 ⇒ 中性（理由见函数头）。
        let Some(text) = text else {
            return;
        };
        // 2) 文本层。
        let t = text.trim();
        let mnem = t.split([' ', '\t']).next().unwrap_or("");
        let lower = mnem.to_ascii_lowercase();
        // AT&T 的目的目在最后一个逗号之后；单目指令的唯一目就是目的。
        let dest = match t.rfind(',') {
            Some(p) => t[p + 1..].trim(),
            None => t[mnem.len()..].trim(),
        };
        let rsp_dest = dest == "%rsp" || dest == "%esp";
        let delta: Option<i64> = if matches!(lower.as_str(), "push" | "pushq" | "pushfq") {
            Some(8)
        } else if matches!(lower.as_str(), "pop" | "popq" | "popfq") {
            // `pop %rsp` 是栈换轨（swizzle），不是「上移 8」——交给下一句的 rsp_dest 弃账。
            if rsp_dest {
                None
            } else {
                Some(-8)
            }
        } else if rsp_dest {
            // 只有「`sub $N, %rsp` = 下移 N」与「`add $N, %rsp` = 上移 N」能定量；
            // `mov %r13, %rsp`、`lea ...(%..), %rsp` 这些一律弃账。
            // AT&T 的顺序是 `<mnem> <src>, <dst>`：立即数在助记符之后、**第一个**逗号之前。
            let imm = |s: &str| -> Option<i64> {
                let s = s[mnem.len()..].split(',').next()?.trim();
                let s = s.strip_prefix('$')?;
                let neg = s.starts_with('-');
                let s = s.trim_start_matches('-');
                let v = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    Some(h) => i64::from_str_radix(h, 16).ok()?,
                    None => s.parse::<i64>().ok()?,
                };
                Some(if neg { -v } else { v })
            };
            match lower.as_str() {
                "sub" => imm(t).map(|v| v.abs()),
                "add" => imm(t).map(|v| -v.abs()),
                _ => None,
            }
        } else if matches!(
            lower.as_str(),
            "leave" | "enter" | "int" | "iret" | "iretq" | "sysret" | "sysexit"
        ) {
            None
        } else {
            // 不写 rsp：`call`/`ret` 由被调侧配平，`jmp` 不动栈，内存访问只是把 rsp 当基址。
            // 跳转另有一道守卫：账非 0 时发跳转（或定义标号）就弃账 —— 线性累加只沿发射
            // 顺序成立，跨越窗口的控制流正是它唯一看不见的那一形。
            if lower.starts_with('j') && cur != 0 {
                if std::env::var_os("DCC_EPI_TRACE").is_some() {
                    eprintln!("[epi-drop] 跳转时账非 0: {:?}", text);
                }
                self.rsp_below_frame_line = None;
                return;
            }
            Some(0)
        };
        self.apply_rsp_ledger(delta, Some(text));
    }

    /// 账的落地一步：`None`（证不了）就永久弃账，`Some(负数)`（弹得比压的多）同样弃账 ——
    /// 那意味着有一处 `pop` 落在没有对应 `push` 的路径上，本端不该出现，出现就不猜。
    fn apply_rsp_ledger(&mut self, delta: Option<i64>, text: Option<&str>) {
        let Some(cur) = self.rsp_below_frame_line else {
            return;
        };
        match delta {
            Some(d) if cur + d >= 0 => self.rsp_below_frame_line = Some(cur + d),
            Some(d) => {
                if std::env::var_os("DCC_EPI_TRACE").is_some() {
                    eprintln!("[epi-drop] 账将为负: cur={cur} delta={d} text={text:?}");
                }
                self.rsp_below_frame_line = None;
            },
            None => {
                if std::env::var_os("DCC_EPI_TRACE").is_some() {
                    eprintln!("[epi-drop] 无法归类: {text:?}");
                }
                self.rsp_below_frame_line = None;
            },
        }
    }

    /// 内联汇编：只要模板里出现「能动 rsp 的字样」就整函数弃账。
    ///
    /// 为什么在语句级而不是指令级弃账：汇编文本在我们这里是**原样转发**给 GAS 形状的
    /// 发射器，`push %rax` 与 `add $8, %rsp` 都可能出现在任意一行，逐行解码等于再养一个
    /// 解码器。判据宁紧不松：`pushfq; popfq` 这一族成对写法也会弃账（内核大量用它，
    /// 代价只是那些函数继续走 `mov %r13,%rsp` 的旧式尾声），而漏判一次就是栈错位。
    pub fn mark_asm_stack_effects(&mut self, lines: &[String]) {
        if self.rsp_below_frame_line.is_none() {
            return;
        }
        for line in lines {
            let low = line.trim().to_ascii_lowercase();
            // `.text`/`.pushsection`/`.align` 这一行是**汇编指令**还是**伪指令**：伪指令
            // 不动栈，但它自己的名字里就带 `push`（`.pushsection`），按词匹配会全线误弃。
            let directive = low.starts_with('.');
            // `%rsp` 出现在**内存操作数的基址位**上（`(%rsp)`、`-8(%rsp)`、`4096(%rsp)`）
            // 不构成「写 rsp」：那一形改的是栈上的内存，rsp 自己一动没动。内核的
            // `ALTERNATIVE` 里 `lock addl $0, -1(%rsp)`（THP 毒化页那条）就是这个形状，
            // 按子串一刀切会把整棵树里大量函数打进旧式尾声。
            // 判据只看紧邻的前一字符：AT&T 的基址永远是 `(` 之后那一个 token。
            if Self::mentions_rsp_not_as_base(&low) {
                if std::env::var_os("DCC_EPI_TRACE").is_some() {
                    eprintln!("[epi-drop] 内联汇编提到栈指针: {line}");
                }
                self.rsp_below_frame_line = None;
                return;
            }
            if directive {
                continue;
            }
            // 按词切（`%`/`(`/空格/`,`/`;` 都是分隔符），避免 `popsection`、`printer`
            // 这类子串把账打掉；`push*`/`pop*` 用前缀是必须的（`pushfq`/`popl`）。
            for w in low
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|w| !w.is_empty())
            {
                let hit = matches!(
                    w,
                    "leave"
                        | "enter"
                        | "int"
                        | "iret"
                        | "iretq"
                        | "sysret"
                        | "sysexit"
                        | "push"
                        | "pop"
                ) || w.starts_with("push")
                    || w.starts_with("pop");
                if hit {
                    if std::env::var_os("DCC_EPI_TRACE").is_some() {
                        eprintln!("[epi-drop] 内联汇编可能动栈: {line}");
                    }
                    self.rsp_below_frame_line = None;
                    return;
                }
            }
        }
    }

    /// `-mretpoline-external-thunk`（或 gcc 的 `-mindirect-branch=thunk-extern`）在位时，
    /// 一条间接分支必须发成 `call/jmp __x86_indirect_thunk_<reg>`；关时返回 `None`，
    /// 调用方发回原来的 `call *%reg`。
    ///
    /// 为什么非不可省：内核的 `patch_retpoline()`（`arch/x86/kernel/alternative.c:886`）是
    /// **从调用位移解出目标蹦床**再还原成 `call *%reg` 的，而 objtool 的 `arch_is_retpoline`
    /// （`tools/objtool/arch/x86/decode.c:912`）按符号名前缀 `__x86_indirect_` 认这些站点、
    /// 据此造 `.retpoline_sites`。发裸间接调用就等于「收下了旗标却没做缓解」。
    pub fn indirect_thunk_sym(&self, reg: u8) -> Option<String> {
        if !self.target.indirect_branch_thunk_extern {
            return None;
        }
        // 号→名唯一入口，与诊断/渲染同源；`rsp` 没有蹦床（内核 `BUG_ON(reg == 4)`）。
        let name = crate::codegen::x86_64::abi::regnames::gp_name_of_num(reg)?;
        Some(format!("__x86_indirect_thunk_{name}"))
    }

    /// 帧分配完成后把「rsp 比帧线低多少」的账归零（= 现在就在帧线上）。
    ///
    /// 过对齐帧与 frame-pointer 模式**不记账**：前者的帧线不是 `r13 - frame_size`
    /// （序言把 %r13 也下调过，尾声要从锚点槽读回），后者在 `mov %rsp,%r13` 之后又多推了
    /// 8 字节，那 8 不在 `frame_size` 里。这两种形状各自保留原有恢复式。
    pub fn arm_rsp_ledger(&mut self) {
        self.rsp_below_frame_line = if self.cur_func_do_align || self.target.frame_pointer {
            None
        } else {
            Some(0)
        };
    }

    /// `%rsp`/`%esp` 有没有被当成**寄存器**用（而不是只当内存操作数的基址）。
    ///
    /// 只扫一遍字节：命中 `rsp`/`esp` 时看它前面紧邻的字符 —— AT&T 里基址一定紧跟在
    /// `(` 之后（`(%rsp)` / `-1(%rsp)` / `4096(%rsp)`），其余任何前导（空格、`,`）都表示
    /// 它自己就是一个操作数，可能被写。
    fn mentions_rsp_not_as_base(lowered: &str) -> bool {
        let b = lowered.as_bytes();
        let mut from = 0_usize;
        loop {
            // 找 `%rsp` / `%esp`（AT&T 里寄存器名带 `%`，`(%rsp)` 的基址那一形是
            // `(` 紧跟 `%rsp` —— 少看那个 `%` 会把每个基址都当成寄存器使用）。
            let r = lowered[from..].find("%rsp");
            let e = lowered[from..].find("%esp");
            let off = match (r, e) {
                (Some(a), Some(c)) => a.min(c),
                (Some(a), None) => a,
                (None, Some(c)) => c,
                (None, None) => return false,
            };
            let at = from + off;
            if !(at > 0 && b[at - 1] == b'(') {
                return true;
            }
            from = at + 4;
        }
    }

    fn rsp_imm_delta(bytes: &[u8]) -> Option<i64> {
        match *bytes {
            [0x48, 0x83, 0xEC, imm] => Some(-((imm as i8) as i64)),
            [0x48, 0x81, 0xEC, a, b, c, d] => Some(-(i32::from_le_bytes([a, b, c, d]) as i64)),
            [0x48, 0x83, 0xC4, imm] => Some((imm as i8) as i64),
            [0x48, 0x81, 0xC4, a, b, c, d] => Some(i32::from_le_bytes([a, b, c, d]) as i64),
            _ => None,
        }
    }

    pub fn emit_sub_rsp(&mut self, bytes: i64) {
        if bytes <= 0 {
            return;
        }
        if bytes <= i32::MAX as i64 {
            // 步骤 1 打样: 类型化 AluRm{Sub, B64, Rsp=Reg(4), Imm(imm32)}.
            // encode() 必须输出 `48 81 EC <imm32 LE>` (与原手写逐字节一致).
            let gas = format!("sub {}, %rsp", gas_dec_imm(bytes));
            let insn = Insn::new(
                X86_64Opcode::AluRm {
                    op: AluOp::Sub,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(4, Width::B64),
                    src: OpcodeOperand::Imm(bytes),
                },
                &[],
            );
            let mut insn = insn;
            insn.gas_text = Some(gas);
            self.emit_insn(&insn);
        } else {
            self.mov_imm(11, bytes as i128);
            // sub rsp, r11:  4C 29 DC (typed AluRm B64 Sub reg-reg).
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::Sub,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(4, Width::B64),
                    src: OpcodeOperand::Reg(11, Width::B64),
                },
                &[],
            ));
        }
    }

    /// 过对齐帧 (pr16660) 第一步: 在 `sub rsp, frame_size` **之前**把 %r13
    /// (帧基) 动态对齐到 `cur_func_over_align` (2 的幂, >16), 同时把 %rsp 也
    /// 对齐到同一基线。此时 %r13 仍等于帧顶 (push r13 后的 rsp)。序列:
    ///   mov %rax, %r13          ; rax = 帧顶 (对齐前, 留给第二步写锚点)
    ///   and $(−align), %r13     ; r13 = round_down(帧顶, align)
    ///   mov %rsp, %r13          ; rsp = 对齐基线 (随后 sub frame_size 得到帧底)
    /// 调用方保证紧随其后的 `sub rsp, frame_size` 使用这个已对齐的 r13。
    pub fn emit_over_align_base(&mut self) {
        if !self.cur_func_do_align || self.cur_func_over_align <= 16 {
            return;
        }
        let over_align = self.cur_func_over_align;
        // mov %rax, %r13  (dst=rax(0), src=r13(13))
        self.emit_insn(
            &Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B64, 0, 13)
                .with_gas("mov %r13, %rax".to_string()),
        );
        // and $(−align), %r13 : REX.WB 81 /4 imm32 (rm=r13 → REX.B)
        let mask = (-(over_align as i32)) as u32;
        let mut insn = Insn::raw_bytes(&[
            0x49,
            0x81,
            0xE5,
            (mask & 0xff) as u8,
            ((mask >> 8) & 0xff) as u8,
            ((mask >> 16) & 0xff) as u8,
            ((mask >> 24) & 0xff) as u8,
        ]);
        insn.gas_text = Some(format!("and ${}, %r13", -(over_align as i64)));
        self.emit_insn(&insn);
        // mov %rsp, %r13  (dst=rsp(4), src=r13(13)) — rsp 取对齐后的 r13
        self.emit_insn(
            &Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B64, 4, 13)
                .with_gas("mov %r13, %rsp".to_string()),
        );
    }

    /// 过对齐帧 (pr16660) 第二步: 在 `sub rsp, frame_size` **之后**把「对齐前的
    /// 帧顶」(rax, 由 `emit_over_align_base` 保存) 写进锚点槽, 供尾声恢复 rsp。
    pub fn emit_over_align_anchor(&mut self) {
        if !self.cur_func_do_align || self.cur_func_over_align <= 16 {
            return;
        }
        let anchor_off = self.cur_func_anchor_off;
        // mov %rax, anchor_off(%r13)  (src=rax(0), base=r13(13))
        self.emit_insn(
            &Insn::mov_rm_mem(
                false,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                13,
                anchor_off as i32,
            )
            .with_gas(format!("mov %rax, {}(%r13)", anchor_off)),
        );
    }

    pub fn emit_add_rsp(&mut self, bytes: i64) {
        if bytes <= 0 {
            return;
        }
        if bytes <= i32::MAX as i64 {
            let gas = format!("add {}, %rsp", gas_dec_imm(bytes));
            let insn = Insn::new(
                X86_64Opcode::AluRm {
                    op: AluOp::Add,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(4, Width::B64),
                    src: OpcodeOperand::Imm(bytes),
                },
                &[],
            );
            let mut insn = insn;
            insn.gas_text = Some(gas);
            self.emit_insn(&insn);
        } else {
            self.mov_imm(11, bytes as i128);
            // add rsp, r11:  4C 01 DC (typed AluRm B64 Add reg-reg).
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::Add,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(4, Width::B64),
                    src: OpcodeOperand::Reg(11, Width::B64),
                },
                &[],
            ));
        }
    }

    /// EH 落地垫入口的栈复位。
    ///
    /// unwinder 交控制到标签时, `%rsp` 等于受保护 `call` **执行前**的值 —— 而
    /// 调用点为了出参区 / 16 字节对齐常常把 rsp 压得比帧线低 (`Stmt::Invoke` 区间
    /// 里就有 `sub $N,%rsp` 包着那次 call)。不在入口复位, catch 体随后顺延到
    /// 函数出口时 `add $帧长,%rsp` 会少退那一段, `pop %r13; ret` 便从错误槽位
    /// 读返回地址与 callee-saved 号 —— 实测 `tests/fixtures/cpp_abi_eh` 的 6 个
    /// 夹具全部 SIGSEGV(139)。
    ///
    /// 帧线口径与尾声一致: `%r13` 是帧基 (过对齐帧里它已被序言下调到对齐基线);
    /// frame-pointer 模式在 `mov %rsp,%r13` 之后又多推了 8 字节, 那 8 不在
    /// `frame_size` 里。复位后 rsp 正落在帧线上, 所以 `stack_shift` 一并清零。
    pub fn emit_eh_landing_pad_rsp_restore(&mut self) {
        if self.cur_func_is_naked {
            return;
        }
        let mut below_frame_line = self.frame_layout.frame_size;
        if self.target.frame_pointer {
            below_frame_line += 8;
        }
        // 0x89 方向编码（`4c 89 ec`），不是 0x8B 的 `49 8b e5`：objtool 的 x86
        // 解码器对 0x8B 不认 `mov reg,reg` 这一形，看不到这条 rsp 恢复就会把 CFA
        // 停在帧分配状态（详见 `emit_func_epilogue` 同位置注释）。
        self.emit_insn(&Insn::raw_with_gas(&[0x4c, 0x89, 0xec], "mov %r13, %rsp"));
        self.emit_sub_rsp(below_frame_line);
        // rsp 已在帧线上: 后续调用点不再需要补偿任何「中途下推」。
        self.stack_shift = 0;
    }

    // Arithmetic instructions

    pub fn imul_reg(&mut self, dst: u8, src: u8) {
        self.emit_insn(&Insn::imul_rm_reg(
            crate::codegen::shared::asm_operand::Width::B64,
            dst,
            src,
        ));
    }

    pub fn imul_imm(&mut self, reg: u8, imm: i128) {
        self.emit_insn(&Insn::imul_rm_reg_imm32_b64(reg, imm as i32));
    }

    /// Increment register by 1.
    pub fn increment(&mut self, reg: u8, sz: usize) {
        // 步骤 2c: 收敛到 UnaryRm{Inc}. 原手写按宽度分发, 逐位对照:
        //   sz=1:  40|(reg>=8?01:00), FE, C0|reg     (FE /0, REX.B 仅当 reg>=8)
        //   sz=2:  66, [41 if reg>=8], FF, C0|reg
        //   sz=4:  [41 if reg>=8], FF, C0|reg
        //   sz=8:  48|(reg>=8?01:00), FF, C0|reg
        let width = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        let insn = Insn::new(
            X86_64Opcode::UnaryRm {
                op: crate::codegen::x86_64::opcode::UnaryOp::Inc,
                width,
                dst: OpcodeOperand::Reg(reg, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        // 兜底 (理论上本形态恒命中, 仅当 encode 返回 None 时走).
        let width = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        self.emit_insn(&Insn::unary_rm_reg(
            crate::codegen::x86_64::opcode::UnaryOp::Inc,
            width,
            reg,
        ));
    }

    // Call / Ret

    pub fn call_label(&mut self, l: &str) {
        self.call_label_with(l, true);
    }

    /// 调用一个**确定不返回**的被调方（金丝雀失败的 `__stack_chk_fail` 一族）。
    ///
    /// 这类调用点不需要 caller-saved 家的保存窗口，两条理由缺一不可：
    ///   * 被调方 noreturn ⇒ 这条 call 之后本路径再无「继续执行并回头读家里的值」的一面；
    ///   * 成功路径是条件跳转**跳过**这条 call（落在 call 之后），寄存器内容在成功路径上
    ///     从未被这次调用触碰。
    ///
    /// 反过来，给这种调用点套窗口是有害的：epilogue 里那条跳过用的 `je` 位移按 call 的
    /// 5 字节硬编码，窗口的存/取会多发指令，把跳过目标算歪。
    pub fn call_label_noreturn(&mut self, l: &str) {
        self.call_label_with(l, false);
    }

    fn call_label_with(&mut self, l: &str, guard_ext_homes: bool) {
        // 覆盖缺口检查：call 序列的存/取窗口开在 `abi/call.rs::emit_sysv_call` 两端，
        // 而 `call_label` 是本后端** primitive**，在 `abi/call.rs` 之外还有二十多个调用点
        // （内置函数降级成 `memcmp`/`memchr`/`libc_name`、`__fentry__`/`mcount`、
        // `__stack_chk_fail`、ifunc 的 CPU_INIT 那一族）。这些路径自己摆参数再直接 call，
        // 不经窗口 ⇒ 住在 caller-saved 号里的家会被毁。
        //
        // 实测证据：开池后 `tests/fixtures/c/strcasecmp.c` -O2 第 5 项失败
        // （`__builtin_strcasecmp` 降级成直接 call，而 `b2→%rsi`、`b3→%rdi` 正握着家），
        // 同一夹具不开池返回 0。
        //
        // 本检查把那个**静默错值**变成可见、可归因的失败（同一函数里已有窗口开着时不会误报）。
        // 延伸池默认关着 ⇒ `ext_home_saves` 为空 ⇒ 不进这条分支，今天的产物一字不变。
        // noreturn 调用点由 `call_label_noreturn` 走 `guard_ext_homes = false`（理由见彼处）。
        // `asm_call_window > 0`：这一层 call 发自内联 asm 的体内，而那些号的家已由
        // `asm/emit.rs` 的 push/pop 守护区间（或本条 asm 自己的操作数写回路）保住，
        // 不属于「静默被毁」（实测内核 `call write_ibpb`、`call rep_stos_alternative`：
        // 它们的 `ASM_CALL_CONSTRAINT` 里没有寄存器号，只靠 clobber 名单永远盖不住这一族）。
        if guard_ext_homes
            && self.asm_call_window == 0
            && !self.ext_home_saves.is_empty()
            && self.home_overrides.is_empty()
        {
            self.report_internal_bug(
                "E1136",
                format!(
                    "call 到 '{}' 不经过 caller-saved 家的保存窗口：本函数有 {} 个延伸池家，\
                     它们会被这次调用毁掉",
                    l,
                    self.ext_home_saves.len()
                ),
                "把该调用点改用 `emit_sysv_call`，或在参数摆渡之前 `persist_ext_homes()`、\
                 结果消费之后 `restore_ext_homes(n)`；不得让家静默被毁",
            );
        }
        let at = self.pos();
        let bytes = [0xe8, 0, 0, 0, 0];
        let gas = format!("call {l}");
        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
        self.disasm_calls.insert(at + 1, l.to_string());
        if self.relocatable {
            // 延迟到符号表构建后再解析
            self.pending_func_rels.push((at + 1, l.to_string()));
        } else {
            self.pending.push(PendingJump {
                at,
                target: l.into(),
                kind: JumpKind::Jmp,
                disp_offset: at + 1,
                next_ip: at + 5,
                is_push_imm: false,
            });
        }
    }

    pub fn emit_call_extern(&mut self, name: &str) {
        let _at = self.pos();
        let bytes = [0xe8, 0, 0, 0, 0];
        let gas = format!("call {name}");
        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas)); // call rel32 placeholder
        let call_at = self.code.len() as u64 - 4;
        self.disasm_calls.insert(call_at, name.to_string());
        self.pending_func_rels.push((call_at, name.to_string()));
    }

    // Global variable support

    pub fn is_global_not_local(&self, name: &str) -> bool {
        !self.is_local_name(name) && self.is_global_var(name)
    }

    pub fn is_global_var(&self, name: &str) -> bool {
        self.is_global_object(name)
    }

    /// 登记一个「本 TU 只有声明、定义在别处」的外部对象：不分配存储，条目记成
    /// `SHN_UNDEF`，引用走全局符号，由链接器解析。
    ///
    /// 两类声明共用这一份口径：文件作用域的 `extern int x;`，以及**块作用域**的
    /// `extern int x;`（C11 6.2.2p4/6.7p2-3：块内 extern 声明指明外层全局对象，
    /// 链接是 external，本块并不创建对象）。
    ///
    /// 已有定义（非 UNDEF 条目）时不覆盖：`int x = 1; extern int x;` 是合法重声明，
    /// 纯声明不得把已分配好的存储降级成未定义引用。
    pub fn register_extern_object(&mut self, name: &str, ty: &Type) {
        if let Some(g) = self.globals_raw.get(name) {
            if g.section != crate::codegen::shared::elf::SHN_UNDEF {
                return;
            }
        }
        std::sync::Arc::make_mut(&mut self.globals_raw).insert(
            name.to_string(),
            crate::codegen::x86_64::GlobalVar {
                offset: 0,
                size: ty.size().max(1),
                ty: ty.clone(),
                init: None,
                section: crate::codegen::shared::elf::SHN_UNDEF,
                is_tls: false,
                in_data_section: false,
            },
        );
    }

    /// 查「这个全局符号属于哪个段」→ x86 legacy 段前缀字节（`%fs`=0x64 / `%gs`=0x65）。
    ///
    /// 前置：`resolved` 必须是已过 `resolve_global_key` 的符号键 —— 函数体里的
    /// `static __seg_fs int x;` 在那里被换成 mangled 名，表也是按 mangled 名登记的。
    ///
    /// 返回 None ⇒ 默认段，**一个字节都不多发**：`global_seg` 只在
    /// `AddrSpace::is_segment()` 时才插条目，所以不带段限定的全局永远走无前缀分支；
    /// 段限定的符号本体与 `AddrSpace::Generic`（cs/ds/es/ss）也一律不发，与 pointee
    /// 那一侧（`abi::tyclass::ptr_seg_prefix`）口径一致。
    pub fn global_seg_prefix(&self, resolved: &str) -> Option<u8> {
        self.global_seg
            .get(resolved)
            .and_then(|a| AddrSpace::prefix_byte(*a))
    }

    /// 符号本体带段限定时，在指令最前贴段前缀字节。
    ///
    /// 前缀必须落在 legacy-prefix 区（LOCK/段/操作数尺寸/地址尺寸/REX/opcode 的硬次序）：
    /// 所以它先于 `0x66`（sz=2 的存）与 `0xF3/0xF2`（SSE mandatory prefix）发出去。
    /// 本函数**必须在任何 `self.pos()` 参与 disp32 计算之前**调用：pending 重定位要指
    /// 到 disp 字段，前缀把整条指令右移一字节，先取 pos 就全错位。
    #[inline]
    pub(crate) fn emit_global_seg(&mut self, resolved: &str) {
        if let Some(seg) = self.global_seg_prefix(resolved) {
            self.emit_insn(&Insn::seg_prefix(seg));
        }
    }

    // TLS (`__thread` / `_Thread_local`) 变量访问：ET_REL 的 local-exec 形态
    //
    // ET_REL 对 TLS 符号发「RIP 相对 + PC32」是错的：host ld 把 PC32 对
    // STT_TLS 解析成**模板对象**（.tdata）的静态地址，所有线程因此读写同一份
    // 存储 —— 线程局部性完全丢失，而且链接器不给任何诊断。实测
    // `gcc.dg/torture/tls/tls-test.c`：主线程读到子线程写的 10，两个线程
    // 拿到的 `&a` 相等。
    //
    // local-exec（GCC `-fno-pic` 的同形物）的机器形态是 `%fs:` 段前缀 +
    // **绝对** disp32（ModRM.rm=100 后跟 SIB=0x25），重定位 R_X86_64_TPOFF32，
    // 链接器算 S + A - TP。`host_ld` 对可执行文件一律 `-no-pie`，这条模型在
    // 默认产物里总是可解析；链接成共享对象时才需要 IE/GD，那时 ld 会显式报错，
    // 不再是静默错编。
    //
    // 为什么取址不能直接给 LEA 贴 `%fs:`：LEA 不参与段基址，`lea %fs:x` 得到
    // 是 x 本身（gas 也只给 "ineffectual" 警告）。所以取址先
    // `mov %fs:0, %reg` 取出线程指针，再 lea 相对它。

    pub(crate) fn is_tls_global(&self, resolved: &str) -> bool {
        self.globals_raw
            .get(resolved)
            .map(|g| g.is_tls)
            .unwrap_or(false)
    }

    /// `[64][66][REX]<opcode> <modrm> 25 <disp32>`，并把 disp32 登记成 TPOFF32。
    /// `prefix` 由调用方拼（操作数尺寸 0x66 / mandatory prefix F3、F2 / REX）；
    /// 0x64 恒在最前 —— legacy prefix 区里段前缀先于 0x66 与 REX。
    fn emit_tls_rel_stub(&mut self, prefix: &[u8], opcode: &[u8], reg_field: u8, resolved: &str) {
        let mut b: Vec<u8> = Vec::with_capacity(prefix.len() + opcode.len() + 6);
        b.push(0x64); // FS segment override
        b.extend_from_slice(prefix);
        b.extend_from_slice(opcode);
        b.push(0x04 | ((reg_field & 7) << 3)); // mod=00, rm=100 → 后跟 SIB
        b.push(0x25); // SIB: base=101(无) index=100(无) → 纯 disp32
        b.extend_from_slice(&[0, 0, 0, 0]);
        self.emit_insn(&Insn::raw_bytes(&b));
        self.pending_tls_rels
            .push((self.pos() - 4, resolved.to_string(), 0));
    }

    /// TLS 标量读：结果与普通全局同一套宽度/符号扩展约定。
    fn emit_tls_rel_load(&mut self, reg: u8, resolved: &str, sz: usize, is_signed: bool) {
        let rex_r: u8 = if reg >= 8 { 0x04 } else { 0 };
        match sz {
            1 => {
                let p: Vec<u8> = if rex_r != 0 { vec![0x40 | rex_r] } else { vec![] };
                self.emit_tls_rel_stub(
                    &p,
                    &[0x0F, if is_signed { 0xBE } else { 0xB6 }],
                    reg,
                    resolved,
                );
            },
            2 => {
                let mut p = vec![0x66];
                if rex_r != 0 {
                    p.push(0x40 | rex_r);
                }
                self.emit_tls_rel_stub(
                    &p,
                    &[0x0F, if is_signed { 0xBF } else { 0xB7 }],
                    reg,
                    resolved,
                );
            },
            4 if is_signed => {
                // movsxd r64, m32
                self.emit_tls_rel_stub(&[0x48 | rex_r], &[0x63], reg, resolved);
            },
            4 => {
                let p: Vec<u8> = if rex_r != 0 { vec![0x40 | rex_r] } else { vec![] };
                self.emit_tls_rel_stub(&p, &[0x8B], reg, resolved);
            },
            _ => {
                self.emit_tls_rel_stub(&[0x48 | rex_r], &[0x8B], reg, resolved);
            },
        }
    }

    /// TLS 标量写：宽度按对象尺寸，值寄存器在 ModRM.reg。
    fn emit_tls_rel_store(&mut self, reg: u8, resolved: &str, sz: usize) {
        let rex_r: u8 = if reg >= 8 { 0x04 } else { 0 };
        match sz {
            1 => {
                // 8 位源寄存器：`%spl/%bpl/%sil/%dil`（4..7）**必须**有 REX 存在位
                // 才能编到；`%r8b..%r15b` 要走 REX.R。`%al/%cl/%dl/%bl`（0..3）不需要
                // 任何 REX —— 恒发 0x40 就是多余前缀（`rex_hygiene.sh` 判据 A
                // 抓的那 2 条 `64 40 88`）。
                let mut p = Vec::with_capacity(1);
                if reg >= 8 {
                    p.push(0x44);
                } else if reg >= 4 {
                    p.push(0x40);
                }
                self.emit_tls_rel_stub(&p, &[0x88], reg, resolved);
            },
            2 => {
                let mut p = vec![0x66];
                if rex_r != 0 {
                    p.push(0x40 | rex_r);
                }
                self.emit_tls_rel_stub(&p, &[0x89], reg, resolved);
            },
            4 => {
                let p: Vec<u8> = if rex_r != 0 { vec![0x40 | rex_r] } else { vec![] };
                self.emit_tls_rel_stub(&p, &[0x89], reg, resolved);
            },
            _ => {
                self.emit_tls_rel_stub(&[0x48 | rex_r], &[0x89], reg, resolved);
            },
        }
    }

    /// TLS 标量取址（`&tls_var`）：`mov %fs:0, %reg` + `lea disp32(%reg), %reg`。
    /// 两步都用 `reg` 自己，不占 rax —— 调用方可能正持有 rax 的值。
    fn emit_tls_rel_addr(&mut self, reg: u8, resolved: &str) {
        // mov %fs:0, %reg  (REX.W|R, 8B, modrm=reg,rm=100, SIB=0x25, disp32=0)
        let mut b = vec![0x64u8, 0x48 | if reg >= 8 { 0x04 } else { 0 }];
        b.push(0x8B);
        b.push(0x04 | ((reg & 7) << 3));
        b.push(0x25);
        b.extend_from_slice(&[0, 0, 0, 0]);
        self.emit_insn(&Insn::raw_bytes(&b));
        // lea disp32(%reg), %reg  (REX.W|R|B, 8D, mod=10)
        // dest 在 ModRM.reg（REX.R）、base 在 ModRM.rm（REX.B）—— 同一个寄存器
        // 两个字段都要扩展。只置 REX.B 会编成 `lea disp(%r8), %rax`（reg=8 时
        // 实测：rax 被覆写成线程指针偏移 0，随后读 arr[0] 落到 TLS 块头部）。
        let reb = if reg >= 8 { 0x05 } else { 0 };
        let mut b = vec![0x48 | reb];
        b.push(0x8D);
        b.push(0x80 | ((reg & 7) << 3) | (reg & 7));
        b.extend_from_slice(&[0, 0, 0, 0]);
        self.emit_insn(&Insn::raw_bytes(&b));
        self.pending_tls_rels
            .push((self.pos() - 4, resolved.to_string(), 0));
    }

    /// TLS 浮点读（st0 通道）：`fld %fs:disp32`，宽度 4/8/10。
    pub(crate) fn emit_tls_rel_x87_load(&mut self, resolved: &str, width: u8) {
        match width {
            4 => self.emit_tls_rel_stub(&[], &[0xD9], 0, resolved),
            10 => self.emit_tls_rel_stub(&[], &[0xDB], 5, resolved),
            _ => self.emit_tls_rel_stub(&[], &[0xDD], 0, resolved),
        }
    }

    /// TLS 浮点写（st0 通道）：`fstp %fs:disp32`，宽度 4/8/10。
    pub(crate) fn emit_tls_rel_x87_store(&mut self, resolved: &str, width: u8) {
        match width {
            4 => self.emit_tls_rel_stub(&[], &[0xD9], 3, resolved),
            10 => self.emit_tls_rel_stub(&[], &[0xDB], 7, resolved),
            _ => self.emit_tls_rel_stub(&[], &[0xDD], 3, resolved),
        }
    }

    /// TLS 的 movss/movsd/movups（`to_mem` 选 0x11）。binary128 用无前缀的
    /// movups 整块搬运（mandatory prefix 会让 movss/movsd 只读 4/8 字节）。
    pub(crate) fn emit_tls_rel_sse(
        &mut self,
        xmm: u8,
        resolved: &str,
        is_float: bool,
        is_binary128: bool,
        to_mem: bool,
    ) {
        let mut p: Vec<u8> = Vec::new();
        if !is_binary128 {
            p.push(if is_float { 0xF3 } else { 0xF2 });
        }
        if xmm >= 8 {
            p.push(0x44);
        }
        self.emit_tls_rel_stub(&p, &[0x0F, if to_mem { 0x11 } else { 0x10 }], xmm, resolved);
    }

    pub fn emit_global_addr(&mut self, reg: u8, name: &str) {
        let resolved = self.resolve_global_key(name).to_string();
        // TLS：ET_REL 必须走 local-exec 形态（`%fs:` + TPOFF32）。
        // 这里没有第二个选择 —— RIP 相对的 LEA 取到的是**模板对象**的静态地址
        // （链接后 .tdata 的 vaddr），而每个线程的副本在各自 TLS 块里。实测
        // `gcc.dg/torture/tls/tls-test.c`：两个线程 `&a` 相等、主线程直接看到
        // 子线程写入的值。
        if self.relocatable && self.is_tls_global(&resolved) {
            self.emit_tls_rel_addr(reg, &resolved);
            return;
        }
        if self.pic_needs_got(&resolved) {
            self.emit_got_symbol_addr(reg, &resolved);
            return;
        }
        // 取址（LEA）**不发**段前缀，即使符号本体带 `__seg_gs`/`__seg_fs` —— 这不是保守，
        // 是硬件事实：LEA 不做内存访问，段重叠前缀对它的结果是空操作（gas 直接警告
        // “segment override on `lea' is ineffectual”；实测 `lea %fs:g(%rip)` 与不带前缀的
        // `lea g(%rip)` 得到同一个值）。所以在这里贴前缀只会给出“看起来修了”的假象：
        // 前缀字节占位、地址仍是不含段基址的裸地址，后续所有以它为基的访问仍然越段。
        //
        // 因此“先取址、后访问”那一族（`gv++` / `arr[i]` / `gs.b` / 聚合拷贝）的前缀必须
        // 落在**访问**那一笔上，单一真源是 `abi::tyclass::lvalue_seg_prefix`（它现在既认
        // pointee 的段，也认符号本体的段）；本函数只负责把裸地址算出来，与 gcc 同形
        // （gcc: `leaq arr(%rip),%rax` + `movl %gs:(%rax,%rdi,4),%eax`）。
        // disp32 的位量必须在**发射之后**取：发射入口可能在本条字节之前插入存出
        // （区内家 的回写），在发射前算出的绝对位置会被整条推前，补丁就落到
        // 上一条指令中间。所有 RIP 发射点统一走「先发射、再按 `pos()-4` 定位」。
        // `D795`：TLS 对象**不许**拿 `%rip` 当地址。宿主 gcc 同形交的是 local-exec 两笔
        // （`movq %fs:0,%rax` + `addq $tarr@tpoff,%rax`，重定位 `R_X86_64_TPOFF32`）；
        // 本站从前发的是 `lea tarr(%rip)` + `R_X86_64_PC32`，而 PC32 对着 TLS 符号会被
        // 真 ld 解成「`.tbss` 节在镜像里的地址」——那节是 NOBITS，节址又压在 `.dynamic`
        // 头上，于是 `tarr[2]=6` 写的不是本线程的槽，是动态表（实测 `segfault at 6 ip 6`：
        // 崩在被踩坏之后的跳转上）。取到地址之后一切照旧（调用方照常 `add $off`）。
        // 只在 relocatable（交 `.o` 给真 ld）这一侧换形：ET_EXEC 自联那一侧的 TLS 由
        // `resolve()` 直接把 disp32 补成模板内绝对偏移，与 `emit_tls_fs_setup` 同旧账。
        // P11 Bucket O7: 收敛到 typed Lea (rip_relative=true). 输出 [REX.W|REX.R,
        // 0x8D, modrm=0x05|((reg&7)<<3), disp32×4] — 与 raw_with_gas 手写逐字节一致.
        let gas = format!("lea {}(%rip), {}", resolved, GAS_REG64[(reg & 15) as usize]);
        let mut insn = Insn::new(
            X86_64Opcode::Lea {
                dst: OpcodeOperand::Reg(reg, Width::B64),
                mem: MemOperand {
                    disp: 0,
                    base: None,
                    index: None,
                    seg: None,
                },
                rip_relative: true,
            },
            &[],
        );
        insn.gas_text = Some(gas);
        self.emit_insn(&insn);
        self.pending_data_rels.push((self.pos() - 4, resolved));
    }

    pub fn emit_global_load(&mut self, reg: u8, name: &str) {
        let resolved = self.resolve_global_key(name).to_string();
        let (sz, is_tls, _off, is_signed) = self
            .globals_raw
            .get(&resolved)
            .map(|g| (g.size, g.is_tls, g.offset, Self::is_signed_int(&g.ty)))
            .unwrap_or((8, false, 0, false));
        // TLS（ET_REL）：`%fs:` + SIB 绝对 disp32 + TPOFF32。
        // 不能走下面的 `mov a(%rip)` + PC32：host ld 对 STT_TLS 符号的 PC32
        // 解析成模板地址，多线程丢失线程局部性且无任何诊断。
        // 这里必须提前返回 —— 段前缀与 SIB 形态都和 RIP 相对的不兼容。
        if is_tls && self.relocatable {
            self.emit_tls_rel_load(reg, &resolved, sz, is_signed);
            return;
        }
        // PIC: 可替换全局符号必须经 GOT 取址，不能直接 RIP 相对引用
        // （否则共享库会带 R_X86_64_PC32 对可抢占符号，连接时报错或绑定到错误副本）。
        if self.pic_needs_got(&resolved) {
            self.emit_got_symbol_addr(reg, &resolved);
            self.emit_global_seg(&resolved);
            match sz {
                1 => self.emit_insn(&Insn::mov_ext_mem(
                    is_signed,
                    Width::B8,
                    Width::B32,
                    reg,
                    reg,
                    0,
                )),
                2 => self.emit_insn(&Insn::mov_ext_mem(
                    is_signed,
                    Width::B16,
                    Width::B32,
                    reg,
                    reg,
                    0,
                )),
                4 if is_signed => self.emit_insn(&Insn::mov_ext_mem(
                    true,
                    Width::B32,
                    Width::B64,
                    reg,
                    reg,
                    0,
                )),
                4 => self.emit_insn(&Insn::mov_rm_mem(true, Width::B32, reg, reg, 0)),
                _ => self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, reg, reg, 0)),
            };
            return;
        }
        // 段限定与 TLS 是两条独立的轴：下面 `is_tls` 决定的是**重定位种类**
        // (pending_tls_rels vs pending_data_rels)，本行决定的是**指令字节**；
        // 一个符号可以同时带其中之一，也可能只有段（非 TLS 的 per-cpu 对象）。
        self.emit_global_seg(&resolved);
        let tls_exec = is_tls && !self.relocatable;
        // `D795`：relocatable 这一侧的 TLS 直读走 gcc 那一形 `%fs:<sym>@tpoff`
        // （重定位 `R_X86_64_TPOFF32`）。旧写法交 `mov sym(%rip)` + PC32 ⇒ 读的是
        // `.tbss` 节址（压在 `.dynamic` 上），值看着对、脚下是错的。
        // 宽度/符号那一格与下面的 RIP 形同表，只换操作数那一形。
        if self.relocatable && is_tls {
            self.emit_tls_load(reg, &resolved, sz, is_signed, 0);
            return;
        }
        // 目标寄存器在 ModRM.reg 上，扩展它的是 REX.R(0x04) 而不是 REX.B(0x01)。
        // 写成 0x41 会同时干两件事：reg 字段留在低 8 个（值被写进 %eax），而 r/m 的
        // `mod=00 rm=101`（RIP 相对）被搬成 `(%r13+disp32)` —— 后者止于错寄存器，
        // 前者是静默错值。
        // 注: ET_EXEC（自联）TLS 走 pending_tls_rels (由 resolve() 把 disp32 补成模板内偏移);
        // ET_REL（交 `.o`）TLS 自 `D795` 起走上面那两形 `%fs:<sym>@tpoff`。
        // 旧注释写的「ET_REL TLS 走 PC32，由 host linker 正确处理」是本站量出来的假前提：
        // PC32 对着 TLS 符号解到 `.tbss` 节址，那块和 `.dynamic` 重叠，写进去就是坏产物。
        //
        // 收敛到 typed Insn::mov_rm_rip / mov_ext_rip. disp=0 占位,
        // pending 重定位记录 disp32 在指令流中的绝对位置 (pos 即下一字节偏移).
        // disp32 字段起点 = 当前 pos + 指令前缀/opcode/modrm 长度.
        let width_b32 = Width::B32;
        let width_b64 = Width::B64;
        let insn: Insn = match sz {
            1 => {
                // 1 字节：符号/零扩展都由 `mov_ext_rip` 的 sign 位决定，源宽度恒 B8。
                Insn::mov_ext_rip(is_signed, Width::B8, width_b32, reg, 0)
            },
            2 => Insn::mov_ext_rip(is_signed, Width::B16, width_b32, reg, 0),
            4 => {
                if is_signed {
                    // MOVSXD r64, r/m32: REX.W + 63
                    Insn::mov_ext_rip(true, Width::B32, width_b64, reg, 0)
                } else {
                    // MOV r32, r/m32: 8B
                    Insn::mov_rm_rip(true, width_b32, reg, 0)
                }
            },
            _ => Insn::mov_rm_rip(true, width_b64, reg, 0),
        };
        // disp32 总在 RIP 相对形态的最后 4 字节 ⇒ 发射后的 `pos()-4` 就是它。
        // （不在发射前拿 `pos()+insn_len-4`：理由见 `emit_global_addr_lea` 那条注释。）
        // 附加 gas 文本 (与旧手写对齐, 用于调试输出).
        let mut insn = insn;
        // 文本必须与**编码选择**同源：1/2 字节走 movsx/movzx、4 字节有符号走
        // movsxd、4 字节无符号走 movl、8 字节走 movq。旧写法一律印 `mov`，
        // `-S` 重汇编就变成不同宽度的装载（实测 sqlite `finalDbSize` 等：
        // `movsxd rax,[rip]` 被印成 `mov rax,(%rip)`，读 8 字节而不是符号扩展 4 字节）。
        let r32 = |r: u8| {
            crate::codegen::x86_64::abi::regnames::att_name_of_num(r, 32)
                .unwrap_or_else(|| "%eax".to_string())
        };
        let r64 = |r: u8| {
            crate::codegen::x86_64::abi::regnames::att_name_of_num(r, 64)
                .unwrap_or_else(|| "%rax".to_string())
        };
        let (mnem, dst_name) = match sz {
            1 if is_signed => ("movsbl", r32(reg)),
            1 => ("movzbl", r32(reg)),
            2 if is_signed => ("movswl", r32(reg)),
            2 => ("movzwl", r32(reg)),
            4 if is_signed => ("movsxd", r64(reg)),
            4 => ("movl", r32(reg)),
            _ => ("movq", r64(reg)),
        };
        insn.gas_text = Some(format!("{mnem} {}(%rip), {}", resolved, dst_name));
        self.emit_insn(&insn);
        let disp32_pos = self.pos() - 4;
        if tls_exec {
            self.pending_tls_rels.push((disp32_pos, resolved, 0));
        } else {
            self.pending_data_rels.push((disp32_pos, resolved));
        }
    }

    pub fn emit_global_store(&mut self, reg: u8, name: &str) {
        self.emit_global_store_offset(reg, name, 0);
    }

    /// 与 `emit_global_store` 相同, 但 disp32 字段先填 `elem_off`, 后续 patch
    /// 会把它覆盖为 `sym_addr + elem_off - rip_addr`. 用于数组型 static local
    /// 逐元素运行时初始化 (如 `static const void *l[] = {&&a, &&b};`).
    pub fn emit_global_store_offset(&mut self, reg: u8, name: &str, elem_off: i32) {
        let resolved = self.resolve_global_key(name).to_string();
        // fail-closed: 一个标量 store 写不完一个「装不进寄存器」的对象。本函数
        // 只按 `globals_raw` 里的尺寸发一条 `mov [rip+disp], reg`，sz>8 或运行时
        // 尺寸（VM struct/VLA）时**剩下那部分从未被写** —— 静默误编译。
        // 正确入口是整块搬运：`Codegen::gen_aggregate_assign_to(&AggDst::Global(..), ..)`。
        //
        // 判据为什么只问「装不装得进」而不问「形状是不是聚合」：实测后者是错的。
        // `gcc.c-torture/execute/20040707-1.c` 的 `static struct s s1; s1 = s;`
        // （`struct s { char c1, c2; }`，SysV 把 2 字节的值整个装在 gp 寄存器里）
        // 是一条**语义正确**的标量存，按形状禁区会把合法代码报成内部错误 ——
        // 与 E0321 初版那次的教训同一型：判据本身错了，闸门只会把噪声放大。
        // 「把物化缓冲**地址**当值写进 4 字节锁字」那一族由发射侧
        // 构造性排除：`Codegen::gen_static_local_init` 对所有聚合形状都只走整块
        // 拷贝，不再经过这里。
        // `elem_off != 0` 那支是「写聚合的一个元素」，天然不在禁区。
        if elem_off == 0 {
            if let Some(g) = self.globals_raw.get(&resolved) {
                assert!(
                    !Self::value_is_whole_copy(&g.ty),
                    "emit_global_store: `{name}` ({} B, 装不进一个寄存器) 被当成标量存入；\
                     必须整块拷贝（AggDst::Global） [func={}]",
                    g.size,
                    self.current_func_name
                );
            }
        }
        // 同 load：ET_REL 的 TLS 走 local-exec，形态与 RIP 相对完全不同。
        let is_tls = self.is_tls_global(&resolved);
        if is_tls && self.relocatable {
            let sz = self.globals_raw.get(&resolved).map(|g| g.size).unwrap_or(8);
            self.emit_tls_rel_store(reg, &resolved, sz);
            return;
        }
        let (sz, is_tls, _off) = self
            .globals_raw
            .get(&resolved)
            .map(|g| (g.size, g.is_tls, g.offset))
            .unwrap_or((8, false, 0));
        let tls_exec = is_tls && !self.relocatable;
        if self.pic_needs_got(&resolved) {
            let scratch = if reg == 11 { 10 } else { 11 };
            self.emit_got_symbol_addr(scratch, &resolved);
            self.emit_global_seg(&resolved);
            let ins = match sz {
                1 => Insn::mov_rm_mem(false, Width::B8, reg, scratch, elem_off),
                2 => Insn::mov_rm_mem(false, Width::B16, reg, scratch, elem_off),
                4 => Insn::mov_rm_mem(false, Width::B32, reg, scratch, elem_off),
                _ => Insn::mov_rm_mem(false, Width::B64, reg, scratch, elem_off),
            };
            self.emit_insn(&ins);
            return;
        }
        self.emit_global_seg(&resolved);
        // `D795`：直写与直读同形（`mov %reg, %fs:<sym>@tpoff`）；`elem_off` 进重定位的
        // addend —— disp32 字段会被链接器整格覆写，占位值在这里没有意义。
        if self.relocatable && is_tls {
            self.emit_tls_store(reg, &resolved, sz, elem_off);
            return;
        }
        // 存回方向的**值**寄存器在 ModRM.reg 上，扩展它的是 REX.R(0x04)：
        // 旧代码 sz==1 对 reg>=8 只发全 0 的 0x40（存了 %al 而不是 %r8b），
        // sz==2/4 干脆不发前缀。8 位那支还要兼顾 %spl..%dil（4..7）只需「存在 REX」。
        // 收敛到 typed Insn::mov_rm_rip. disp=elem_off 占位.
        let ins: Insn = match sz {
            1 => Insn::mov_rm_rip(false, Width::B8, reg, elem_off),
            2 => Insn::mov_rm_rip(false, Width::B16, reg, elem_off),
            4 => Insn::mov_rm_rip(false, Width::B32, reg, elem_off),
            _ => Insn::mov_rm_rip(false, Width::B64, reg, elem_off),
        };
        // disp32 在发射后取（同 `emit_global_load`：发射入口可能先插存出）。
        let mut insn = ins;
        let dst_name = match sz {
            1 | 2 => crate::codegen::x86_64::abi::regnames::att_name_of_num(reg, 8)
                .unwrap_or_else(|| "%al".to_string()),
            4 => crate::codegen::x86_64::abi::regnames::att_name_of_num(reg, 32)
                .unwrap_or_else(|| "%eax".to_string()),
            _ => crate::codegen::x86_64::abi::regnames::att_name_of_num(reg, 64)
                .unwrap_or_else(|| "%rax".to_string()),
        };
        let sym_disp = if elem_off != 0 {
            format!("{resolved}{elem_off:+}")
        } else {
            resolved.clone()
        };
        insn.gas_text = Some(format!("mov {}, {}(%rip)", dst_name, sym_disp));
        self.emit_insn(&insn);
        let disp32_pos = self.pos() - 4;
        if tls_exec {
            self.pending_tls_rels.push((disp32_pos, resolved, elem_off));
        } else if elem_off != 0 {
            self.pending_data_rels_with_off
                .push((disp32_pos, resolved, elem_off));
        } else {
            self.pending_data_rels.push((disp32_pos, resolved));
        }
    }

    // Local variable registration / slot allocation

    /// 帧顶那一格（`%r13-8`）要不要预留：只有栈金丝雀与跳表基址两个主人。
    ///
    /// 帧解算之后以 `LayoutMap` 为准（它才是本次发射的布局事实，且不会再变）；
    /// 解算之前从函数级事实推 —— 两个输入都在序言之前定稿（`func_canary` 在
    /// `compile_func` 入口、`disptab_base_reg_sym` 在 `decide_disptab_base_reg`）。
    pub(crate) fn frame_top_cell(&self) -> bool {
        if self.frame_layout.frame_size > 0 {
            self.frame_layout.top_cell
        } else {
            self.func_canary || self.disptab_base_reg_sym.is_some()
        }
    }

    /// 帧头字节数: `(FRAME_TOP_BYTES 若 top_cell) + 8(变量区第一槽)
    /// + 8*cs_slots(计划 popcount) + temp_slots*8`。变量区第一个槽的偏移就是 `-hdr`，
    /// top_cell 为真且 cs=4 时与旧口径 48+8t 同值（见 [`LayoutMap::hdr_of`]）。
    /// 变量区与 sret/物化槽区都从帧头之下向下生长, 两条边界必须同口径。
    pub fn frame_hdr(&self) -> i64 {
        crate::codegen::x86_64::abi::layout::LayoutMap::hdr_of(
            self.temp_slots as i64,
            self.callee_plan.count_ones() as i64,
            self.frame_top_cell(),
        )
    }

    /// **变量区**当前已占用的最低字节地址: 其它帧区只允许排在它之下。
    ///
    /// 变量区由 `pre_register_vars` (规划期) 与 `register_var` (运行期, 见其注释)
    /// 共同向下生长, 长度就是 `var_map_total_slots * 8`。
    pub fn var_arena_floor(&self) -> i64 {
        -(self.var_map_total_slots * 8) - self.frame_hdr() + 8
    }

    /// 下一个晚分配站点的序号（给 `__compound_lit_*` / `__vmsize_*` 这类**只在发射期才出现**
    /// 对象做名字后缀）。
    ///
    /// 为什么不用 `self.pos()`（已发射字节数）：那个值把「名字」与「与本分配无关的机器码
    /// 长度」绑在一起 —— 任何改变前缀长度的东西（nop 填充、分支松弛、sanitizer 插桩、
    /// `-ftrivial-auto-var-init`）都会改名字；而名字只要求「同函数内每个到达点唯一」，
    /// 发射序就是那个唯一性本身的序。实测槽位**偏移**并不随 pos 变（偏移由水位算），
    /// 所以这不是一个已观测到的错值，而是一条无收益的耦合；真正决定偏移的是**到达顺序**
    /// （只读审计的那份「顺序差异风险表」），那一条仍在
    /// 「late band 要搬进解算阶段」里，它必然改产物，不能靠改名完成。
    pub fn next_late_site(&mut self) -> u32 {
        self.late_site_seq = self.late_site_seq.saturating_add(1);
        self.late_site_seq
    }

    /// 名字刚被定下帧偏移：若它是 volatile / 段限定局部，把它占的每个 8 字节槽登记为
    /// 「不可被块内等价事实穿过」。
    ///
    /// 登记粒度是槽而不是对象：块内优化看到的是 `[r13+disp]` 这种字节偏移，
    /// 它不知道那条访存落在哪个对象的第几个成员上。多登记邻槽只会少削一条，
    /// 少登记就是静默错值。
    pub(crate) fn note_volatile_var_slots(&mut self, name: &str, off: i64) {
        let Some(&slots) = self.volatile_locals.get(name) else {
            return;
        };
        // 一个对象就能吃掉整张表时不要枚举：`volatile char big[0x100000000UL]` 这种
        // VLA 的 `var_alloc_slots` 是 5.4 亿，按槽插入会把编译时间拖到分钟级。
        // 枚举不完就整体关掉本函数的槽事实（保守方向：不转发、不去重）。
        if slots > VOLATILE_SLOT_CAP {
            self.volatile_slots_overflow = true;
            self.volatile_frames.clear();
            return;
        }
        for i in 0..slots.max(0) {
            self.volatile_frames
                .insert(off.saturating_add(i.saturating_mul(8)));
        }
    }

    /// 名字刚被定下帧偏移：若它的地址被取走过，把它占的每个 8 字节槽登记为
    /// 「不可推迟存出 / 不可跨 call 存活」（槽级屏障）。
    ///
    /// 为什么必须和 `note_volatile_var_slots` 一样挂在**登记点**而不是只在规划期扫一遗
    /// `var_map`：晚分配的变量（复合字面量、`__vmsize_` 那一族）在规划期还不在表里，
    /// 扫一遗永远看不到它。实测就是这条漏：`taken_underscore()` 的 `_acc` 被这么漏掉，
    /// 它的存出被推迟进家，而 `*p` 的写看不见地盖在陈槽上（-O1 返回错值）。
    pub(crate) fn note_escaped_var_slots(&mut self, name: &str, off: i64) {
        if !self.frame_guard.escaped_names.contains(name) {
            return;
        }
        // 不知道具体类型时按一个槽登记是**不够**的：这里拿 `var_map` 刚存进去的类型算槽数。
        let slots = self
            .var_map
            .get(name)
            .map(|(_, ty)| Self::var_alloc_slots(ty))
            .unwrap_or(1);
        if slots > crate::codegen::x86_64::instructions::VOLATILE_SLOT_CAP {
            // 枚举不完一个巨大逃逸对象 ⇒ 整个函数的家必须关掉（保守方向）。
            // 走 `region_disable` 而不是重开状态：已有家必须先回写，不然那一次存出就丢了。
            self.region_disable();
            return;
        }
        for i in 0..slots.max(1) {
            self.escaped_frames
                .insert(off.saturating_add(i.saturating_mul(8)));
        }
    }

    pub fn register_var(&mut self, name: &str, ty: &Type) -> i64 {
        if let Some(entry) = self.var_map.get(name) {
            // 变量已存在 (外层作用域同名变量或 pre_register_vars 预分配).
            // 始终更新类型: 内层作用域可能用不同类型遮蔽外层变量
            // (如外层 unsigned long xx, 内层 signed int xx).
            // 更新类型确保 mov_to_stack/mov_from_stack 按正确宽度
            // 存取栈槽 (如 signed int 用 4 字节 store, movsxd load).
            let (off, ref existing_ty) = *entry;
            if existing_ty != ty {
                self.var_map
                    .insert(name.to_string().into(), (off, ty.clone()));
            }
            return off;
        }
        // 家**不**改变「要不要预留一个栈槽」这件事，所以这里**不得**因为有家就返 0。
        // 原来那句 `if self.homes.contains_key(name) { return 0; }` 在
        // `pre_register_vars` 覆盖不到的三类子树里是真能走到的：`for` 的 init、语句表达式
        // `({...})` 里的声明、带标签的块（它们的声明只靠发射期懒注册）。返 0 就是把这个
        // 变量放到 `%r13+0` —— 而那里是保存的 r13 自身。实测（只读审计带回）：
        //   `for (register int i asm("rbx") = 0; i < 3; i++) g(i);` ⇒ 内存侧读写变成
        //   `mov (%r13),%eax` / `mov %rax,(%r13)`，而读侧走 %ebx ⇒ 槽与家分裂，
        //   可执行版本直接死循环（timeout 后 rc=124）。另外 `asm/opmap.rs` 的
        //   xmm→GP 中转 scratch 拿 `var_offset(name)` 当内存用，同样要求「有家的变量也有槽」。
        // 为什么不是「省下这 8 字节」：槽本来就算在变量区里（`pre_register_vars` 不看 homes），
        // 返 0 省不下帧，只造成账目与实际不一致。
        // 分配口径与 pre_register_vars 共用单一真源 var_alloc_slots
        let slots = Self::var_alloc_slots(ty);
        // 步 3：帧规划之后的新名字登记就是**发射期晚分配**，它只能住在本函数
        // 自己的那条晚分配带里（带的尺寸是布局解算的输入，来自规划期那份可枚举预算）。
        // 以前它挤在变量区水位底下，于是需要两段只在生成期推帧坐标的代码：`min_used`
        // 夹逼（不让晚分配压穿 sret）与「`sret_region_base` 单调下移」——两者都在拿一个
        // 已经发射出去的 `sub rsp` 的帧做现场让步，就是这里要消除的那条静默长帧路径。
        // 带把它们代替了：上限就是带底，超出带就是预算少算（`E1133`），而不是静默重叠加。
        if self.frame_planned {
            let layout = self.frame_layout;
            let off = layout.late_band_top - self.late_var_cursor - slots.saturating_mul(8);
            self.late_var_cursor = self.late_var_cursor.saturating_add(slots.saturating_mul(8));
            self.var_map
                .insert(name.to_string().into(), (off, ty.clone()));
            self.note_volatile_var_slots(name, off);
            self.late_slot_used = self.late_slot_used.saturating_add(slots);
            if std::env::var_os("DCC_LATE_ALLOC").is_some() {
                eprintln!(
                    "LATE func={} name={} slots={} off={} used={}/budget={}",
                    self.current_func_name,
                    name,
                    slots,
                    off,
                    self.late_slot_used,
                    self.late_slot_budget
                );
            }
            // 账面超出：静态扫描少算了这一族（只能由后端自己负责，不是用户代码错）。
            if self.late_slot_used > self.late_slot_budget {
                self.report_internal_bug(
                    "E1133",
                    format!(
                        "late frame allocation in `{}` exceeded its planned budget: {} slots used, {} reserved (last '{}')",
                        self.current_func_name, self.late_slot_used, self.late_slot_budget, name
                    ),
                    "把这一族发射期对象计进 `func_setup::late_need_*` 的静态扫描（而不是另开一条帧内分配），\
                     扫描口径必须覆盖它的所有到达站点",
                );
            }
            // 到位判据：对象的最低字节必须在带内。带为空时本判据不启用（见
            // `LayoutMap::fits_in_late_band`），所以不会在「一个晚分配也没有」上报假错。
            if !layout.fits_in_late_band(off) {
                self.report_internal_bug(
                    "E1133",
                    format!(
                        "late frame allocation in `{}` fell out of its band: '{}' at {off} is below the band bottom {} (band {}B)",
                        self.current_func_name,
                        name,
                        layout.late_band_bottom(),
                        layout.late_band_bytes
                    ),
                    "晚分配带是解算输入：带不够就是预算算少了（或是一个新的晚分配站点没被计入），\
                     把它的尺寸补进 `late_need_*` 而不是把手伸向别人的带",
                );
            }
            return off;
        }
        // 规划期路径：变量区水位。此时 sret/物化区与晚分配带都还没定坐标（帧尚未解算），
        // 新登记的变量就是普通局部，往下压变量区水位，后面由 `LayoutMap::resolve` 统一安排。
        let hdr = self.frame_hdr();
        let mut used = self.var_map_total_slots.saturating_mul(8);
        // 对齐圆整（与 `ScopedVarAlloc::alloc_one` 同一条判据）：基址是
        // `-(used + hdr) - (slots-1)*8`，必须能被类型对齐整除。以前 16 字节对齐
        // 靠帧头的数值巧合成立，换成 `8+8cs+8t` 后巧合不再 —— 对齐必须显式。
        let align = ty.align().max(8) as i64;
        if align > 8 {
            let target = hdr + (slots.saturating_sub(1) * 8);
            let rem = (used + target).rem_euclid(align);
            if rem != 0 {
                used += align - rem;
            }
        }
        let off = -(used + hdr) - (slots.saturating_sub(1) * 8);
        self.var_map
            .insert(name.to_string().into(), (off, ty.clone()));
        self.note_volatile_var_slots(name, off);
        self.note_escaped_var_slots(name, off);
        self.var_map_total_slots = (used + slots * 8) / 8;
        // **硬边界**：生成期的晚增长不得越过帧底。规划期这条在帧未解算
        // 时是空转（`frame_size == 0`），留着是为了「即使有人把登记推后到解算之后」也不会
        // 静默长帧。（判据口径只住在 `LayoutMap::fits_above_bottom`，本函数不另算上限。）
        self.check_frame_budget(self.var_arena_floor(), name);
        off
    }

    /// sret/物化槽的**步长**（唯一尺子）：任意请求都向上取整到 16 字节。
    ///
    /// 规划期的预算扫描与发射期的分配器必须用同一个式子：只算原始字节就少留（槽重叠、
    /// 压穿 spill 带顶 ⇒ E1128），自己另推一份就又会漂移。实测 `block/blk-mq.o`：扫描
    /// 按「请求 8B」登记 8，而分配器按 16B 步进 ⇒ 预算永远差一倍的量。
    pub(crate) fn sret_slot_bytes(requested: i64) -> i64 {
        // 8 字节步进：请求 ≤8B 的槽（asm 非 Ident 输出的中介槽、switch 值槽、
        // ≤8B 语句表达式聚合结果）只需要 8B。16 字节对齐的类型尺寸必然是 16 的
        // 倍数，请求仍然 ≥16，步进不变。
        //
        // 以前恒按 `(x+15)&!15` 步进，每个 8B 站点白付 8B —— 内核里几乎每个含
        // per-cpu / atomic / barrier asm 的函数都有这样一个站点（`incl %%gs:%[var]`
        // 输出是 Deref，不是 Ident），于是**整帧**的 sret 带恒为 16B。实测
        // `check_preemption_disabled` 的 sret 16→8 直接让帧 0xd0→0xc8；40 多层
        // 调用链上这就是两百多字节，正是 16KB 内核栈打穿守卫页的量级。
        (requested + 7) & !7
    }

    #[track_caller]
    pub fn alloc_sret_slot(&mut self, size: usize) -> i64 {
        // 按本槽请求尺寸向下步进（`sret_slot_bytes`，≥8 的 8 字节倍数）：
        // 每个槽按自己的 padded 尺寸前进，任意尺寸序列都互不重叠。
        // (旧 bump 以"调用次数 * 当前 padded"定址, 8B→32B→8B 会撞槽)。
        let padded = Self::sret_slot_bytes(size as i64);
        let cur = self.sret_watermark;
        // 诊断日志（不影响任何产物字节）：记下「哪个发射站点、请求多少字节、当时水位」。
        let loc = std::panic::Location::caller();
        self.sret_site_log.push((cur, size, loc.file(), loc.line()));
        self.sret_watermark = cur + padded;
        let off = self.sret_region_base - cur - padded;
        // 分配后的最低字节必须在 `%r13` 之下。`sret_region_base` 来自解算
        // （`-(hdr+var_bytes)-late_band_bytes`），帧未解算时它是 0；无论哪种，一个
        // 非零请求都必须落到负数偏移。若这里出现 `off >= 0`，说明 `max_sret_bytes`
        // 静态扫描漏了站点、或 `sret_region_base` 被谁挪到了帧顶之上 —— 那会让
        // 物化槽压到最后一个 temp 槽/帧头（`%r13+0` 是保存的 r13 自己）。
        // 0 字节请求（GNU 空 struct）本来就不产生槽，不参与本断言。
        assert!(
            padded == 0 || off < 0,
            "sret/物化槽 offset={off}（请求 {size}B，padded={padded}B）没有落在 %r13 之下：\
             sret_region_base={} 水位={}（函数 {}）—— 静态扫描漏了一项，槽会压到帧头/最后一个 \
             temp 槽上",
            self.sret_region_base,
            cur,
            self.current_func_name
        );
        if std::env::var_os("DCC_TRACE_SRET").is_some() {
            eprintln!(
                "[sret] off={} size={} water={}->{} at {}:{}",
                off,
                size,
                cur,
                cur + padded,
                loc.file(),
                loc.line()
            );
        }
        // 同一条判据的反方向：sret/物化带的最低字节也不得越过帧底。这里的 `off`
        // 本身就是本槽的底（槽向下生长），所以不需要再加变量区的用量。
        self.check_frame_budget(off, "<sret>");
        off
    }

    /// 生成期新增家之前问一次**解算表**：新家的最低字节是否还在帧里。越过帧底就是
    /// 后端不变量破坏，必须报错而不是继续长帧（`docs/architecture/p12-physreg-spill-design.md`）。
    ///
    /// 口径是**单一标量** `low_off` 与 `LayoutMap::frame_base()` 的比较，不是「变量区字节 +
    /// sret 区字节」：两者各住自己的带，相加就是把同一段字节数两次，判据会比它声称
    /// 保护的那条不变量更紧，会把合法代码报成溢出（独立复核拓出）。真正的不变量只有一条：
    /// 帧已在 `sub rsp` 时发射出去，谁都越不过帧底。
    ///
    /// 也不拿更紧的 `arena_room` 当上限：它是诊断读数，不是可用额度（那个双重
    /// 计费坑踩过一次）。发射期晚分配的到位判据不在此，而在 `register_var` 晚路径里的
    /// `LayoutMap::fits_in_late_band`（步 3：晚分配已有自己的带，不再挤变量区）；
    /// 本函数仍负责 sret/物化区那一侧，包括 `allows_late_allocation` 那条「非零 spill band
    /// 不得被生成期增长压穿」（band=0 时它退化成今天这条帧底比较）。
    ///
    /// 只在帧已解算（`frame_size > 0`）时检查：`unresolved()` 占位表的帧大小是 0，
    /// 拿它当上限会把任何分配都误判成越界。
    fn check_frame_budget(&mut self, low_off: i64, who: &str) {
        let room = self.frame_layout;
        if room.frame_size <= 0 {
            return;
        }
        if room.allows_late_allocation(low_off) {
            return;
        }
        // 发射站点日志先拼好：放在 `format!` 的参数位置会和 `self.report_internal_bug`
        // 可变借用相冲（方法接收者先被借用），整条诊断会因为一个借检错误而发不出来。
        let sites = {
            let n = self.sret_site_log.len();
            let take = n.min(4);
            self.sret_site_log[n - take..]
                .iter()
                .map(|(w, sz, f, l)| format!("(水位前={} 请求={}B {}:{})", w, sz, f, l))
                .collect::<Vec<_>>()
                .join(" ")
        };
        self.report_internal_bug(
            DIAG_FRAME_BUDGET,
            format!(
                "frame budget exhausted in `{}` while allocating '{who}': lowest byte offset \
                 {low_off} passes the frame bottom {} (frame_size {}B); 带坐标: \
                 sret_region_base={} sret_need={} spill_band_top={} spill_band_bytes={} \
                 分配前水位={}；发射站点日志（水位←请求字节←file:line，取末尾 4 条）：{}",
                self.current_func_name,
                room.frame_base(),
                room.frame_size,
                self.sret_region_base,
                room.sret_need,
                room.spill_band_top,
                room.spill_band_bytes,
                self.sret_watermark,
                sites,
            ),
            "帧大小在函数体之前就已发射（sub rsp），生成期只能从已预留区里取家；需要更多 \
             空间就应在 abi/layout.rs 的解算阶段加大预留，而不是让变量区压穿帧底",
        );
    }

    /// Allocate a local variable slot (generic name).
    #[track_caller]
    pub fn alloc_local(&mut self, sz: usize) -> i64 {
        self.alloc_sret_slot(sz)
    }

    /// 复数 rvalue 内存对的槽偏移（帧底带内，带宽与「为什么需要这条带」见
    /// `abi::layout::CX_FRAME_BAND`）。
    ///
    /// 该地址对**所有**函数成立：帧规划把带从寄存器保存区/向量临时区里划了
    /// 出来，所以既不会被 `va_start` 的游标踩到，也不会被嵌套调用的临时槽覆盖。
    ///
    /// 它是解算表的读数而不是现场推算：以前有 42 处直接写
    /// `-self.frame_size + 8`，带的位置于是有 42 个理解；现在只有一个出处。
    /// （旧的同名常量 `Codegen::CX_FRAME_BAND` 与镜像字段 `Codegen::frame_size` 已删，
    /// 帧的坐标只剩 `LayoutMap` 一个出处。）
    pub fn complex_result_off(&self) -> i64 {
        // 调用方这一层的断言只为把「哪个函数」带进文本；几何判据与 `LayoutMap` 里那条
        // 同源（带尺寸单源于 `abi::layout::cx_band_reserve`）。
        assert!(
            self.frame_layout.cx_band > 0 || self.frame_layout.frame_size == 0,
            "complex/聚合 rvalue 物化槽被使用，但 `{}` 没有那条带（frame_size={}）",
            self.current_func_name,
            self.frame_layout.frame_size,
        );
        self.frame_layout.cx_rvalue_off()
    }

    /// 位域 RMW 帧槽的地址。几何判据只住 `LayoutMap::bf_rmw_slot`；本层只为报错时能
    /// 把「哪个函数」说出来（与 [`Codegen::complex_result_off`] 同一手法）。
    pub fn bf_rmw_slot(&self, depth: i64, slot_idx: i64) -> i32 {
        assert!(
            self.frame_layout.bf_rmw_reserve > 0 || self.frame_layout.frame_size == 0,
            "位域 RMW 槽被使用，但 `{}` 没有那条带（bf_rmw_reserve=0, frame_size={}, \
             depth={depth} slot={slot_idx}）—— 扫描漏了一种写位域/位域自增的形态，判据见 \
             `emit/func_setup.rs::Codegen::member_names_bitfield`",
            self.current_func_name,
            self.frame_layout.frame_size,
        );
        self.frame_layout.bf_rmw_slot(depth, slot_idx)
    }

    /// 保存当前 sret 槽水位 (用于嵌套求值作用域)。配合
    /// `restore_sret_watermark` 在其求值结束后回收槽位。所有 sret/物化槽
    /// 都在外层 block-item 内死亡, 但表达式嵌套时子表达式槽若不回收,
    /// 同一 item 内长链会推高不必要水位; save/restore 让兄弟表达式复用槽。
    pub fn save_sret_watermark(&self) -> i64 {
        self.sret_watermark
    }

    pub fn restore_sret_watermark(&mut self, mark: i64) {
        if std::env::var_os("DCC_TRACE_SRET").is_some() && mark != self.sret_watermark {
            eprintln!("[sret] restore {} -> {}", self.sret_watermark, mark);
        }
        self.sret_watermark = mark;
    }

    // XMM / SSE helpers

    pub fn emit_xmm0_r13_disp(&mut self, opcode: &[u8], off: i64) {
        if Self::fits_disp32(off) {
            self.emit_insn(&Insn::raw_bytes(opcode));
            if Self::fits_disp8(off) {
                self.emit_insn(&Insn::raw_bytes(&[0x45, off as i8 as u8]));
            } else {
                self.emit_insn(&Insn::raw_bytes(&[0x85]));
                self.emit_insn(&Insn::raw_bytes(&(off as i32).to_le_bytes()));
            }
        } else {
            self.emit_lea_r13(11, off);
            let mut rewritten = opcode.to_vec();
            if let Some(rex) = rewritten.iter_mut().rev().find(|b| (**b & 0xF0) == 0x40) {
                *rex = (*rex & !0x01) | 0x01;
            }
            self.emit_insn(&Insn::raw_bytes(&rewritten));
            self.emit_insn(&Insn::raw_bytes(&[0x03]));
        }
    }

    /// SSE 标量存回 `%rsp` 相对槽。xmm 号在 ModRM.reg 上，所以 xmm>=8 **必须**发
    /// REX.R(0x04)；旧代码一个前缀都不发，于是 `movsd %xmm9, (%rsp)` 实际写的是
    /// `%xmm0` —— 两个不同的浮点变量会掉到同一个槽里。base=rsp 靠 SIB 表达，不需要 REX.B。
    ///
    /// 步骤 4: 改为构造 SimdMov 变体, 由 encode() 逐字节算出. 回退手写兜底以保 base 兼容.
    pub fn emit_xmm_store_rsp(&mut self, pfx: u8, xmm: u8, off: usize) {
        // 映射 pfx 到 SimdWidth; pfx=0 表示无 legacy 前缀 (movups/movaps).
        let width = match pfx {
            0xF3 => crate::codegen::x86_64::opcode::SimdWidth::SS,
            0xF2 => crate::codegen::x86_64::opcode::SimdWidth::SD,
            0x00 => crate::codegen::x86_64::opcode::SimdWidth::O,
            _ => {
                // 未知前缀: 走原手写.
                Self::emit_xmm_store_rsp_fallback(self, pfx, xmm, off);
                return;
            },
        };
        use crate::codegen::shared::asm_operand::Width as W;
        let mem = crate::codegen::x86_64::opcode::MemOperand {
            disp: off as i32,
            base: Some(4), // rsp
            index: None,
            seg: None,
        };
        let width_name = match pfx {
            0xF3 => "ss",
            0xF2 => "sd",
            _ => "",
        };
        let xmm_name = format!("%xmm{}", xmm & 15);
        let gas = format!("mov{} {}, {}(%rsp)", width_name, xmm_name, off);
        let mut insn = crate::codegen::x86_64::insn::Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::SimdMov {
                width,
                opcode10: false, // 0F 11 = store
                dst: crate::codegen::x86_64::opcode::Operand::Mem(mem),
                src: crate::codegen::x86_64::opcode::Operand::Reg(xmm, W::B128),
            },
            &[],
        );
        insn.gas_text = Some(gas);
        if self.emit_insn(&insn) {
            return;
        }
        Self::emit_xmm_store_rsp_fallback(self, pfx, xmm, off);
    }

    /// 原手写兜底 (encode None 时回退).
    fn emit_xmm_store_rsp_fallback(&mut self, pfx: u8, xmm: u8, off: usize) {
        let rex = if xmm >= 8 { 0x44 } else { 0 };
        if pfx != 0 {
            if rex != 0 {
                self.emit_insn(&Insn::raw_bytes(&[pfx, rex, 0x0F, 0x11]));
            } else {
                self.emit_insn(&Insn::raw_bytes(&[pfx, 0x0F, 0x11]));
            }
        } else {
            self.emit_insn(&Insn::raw_bytes(&[rex, 0x0F, 0x11]));
        }
        if off < 128 {
            self.emit_insn(&Insn::raw_bytes(&[0x44 | ((xmm & 7) << 3), 0x24, off as u8]));
        } else {
            self.emit_insn(&Insn::raw_bytes(&[0x84 | ((xmm & 7) << 3), 0x24]));
            self.emit_insn(&Insn::raw_bytes(&(off as u32).to_le_bytes()));
        }
    }

    pub fn emit_xmm_load_rsp(&mut self, pfx: u8, xmm: u8, off: usize) {
        // 与存回侧同一条位序规则（0F 10 /r，xmm 在 reg 字段）。
        let width = match pfx {
            0xF3 => crate::codegen::x86_64::opcode::SimdWidth::SS,
            0xF2 => crate::codegen::x86_64::opcode::SimdWidth::SD,
            0x00 => crate::codegen::x86_64::opcode::SimdWidth::O,
            _ => {
                Self::emit_xmm_load_rsp_fallback(self, pfx, xmm, off);
                return;
            },
        };
        use crate::codegen::shared::asm_operand::Width as W;
        let mem = crate::codegen::x86_64::opcode::MemOperand {
            disp: off as i32,
            base: Some(4),
            index: None,
            seg: None,
        };
        let width_name = match pfx {
            0xF3 => "ss",
            0xF2 => "sd",
            _ => "",
        };
        let xmm_name = format!("%xmm{}", xmm & 15);
        let gas = format!("mov{} {}(%rsp), {}", width_name, off, xmm_name);
        let mut insn = crate::codegen::x86_64::insn::Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::SimdMov {
                width,
                opcode10: true, // 0F 10 = load
                dst: crate::codegen::x86_64::opcode::Operand::Reg(xmm, W::B128),
                src: crate::codegen::x86_64::opcode::Operand::Mem(mem),
            },
            &[],
        );
        insn.gas_text = Some(gas);
        if self.emit_insn(&insn) {
            return;
        }
        Self::emit_xmm_load_rsp_fallback(self, pfx, xmm, off);
    }

    fn emit_xmm_load_rsp_fallback(&mut self, pfx: u8, xmm: u8, off: usize) {
        let rex = if xmm >= 8 { 0x44 } else { 0 };
        if pfx != 0 {
            if rex != 0 {
                self.emit_insn(&Insn::raw_bytes(&[pfx, rex, 0x0F, 0x10]));
            } else {
                self.emit_insn(&Insn::raw_bytes(&[pfx, 0x0F, 0x10]));
            }
        } else {
            self.emit_insn(&Insn::raw_bytes(&[rex, 0x0F, 0x10]));
        }
        if off < 128 {
            self.emit_insn(&Insn::raw_bytes(&[0x44 | ((xmm & 7) << 3), 0x24, off as u8]));
        } else {
            self.emit_insn(&Insn::raw_bytes(&[0x84 | ((xmm & 7) << 3), 0x24]));
            self.emit_insn(&Insn::raw_bytes(&(off as u32).to_le_bytes()));
        }
    }

    pub fn load_stack_xmm(&mut self, xmm: u8, off: i64, elem_size: usize, is_float: bool) {
        if is_float || elem_size >= 8 {
            let pfx = if is_float { 0xF3 } else { 0xF2 };
            self.emit_xmm_r13_disp(pfx, 0x10, xmm, off);
            return;
        }
        self.load_stack_sized(0, off, elem_size);
        self.emit_movd_gp_to_xmm(xmm, 0);
    }

    pub fn store_xmm128_stack(&mut self, xmm: u8, off: i64) {
        self.emit_xmm_r13_disp(0x00, 0x11, xmm, off);
    }

    /// [`Self::store_xmm128_stack`] 的反向动作: `movups xmm, [r13 + off]`,
    /// 一次读回帧槽里的完整 128 位。16 字节 `[Sse, SseUp]` 聚合的返回端必须
    /// 用它, 而不是只读低 8 字节的 `movsd` —— `SseUp` 是**同一** xmm 寄存器高
    /// 64 位的延续, 不是第二个寄存器, 也不是第二个内存操作数。
    pub fn load_xmm128_stack(&mut self, xmm: u8, off: i64) {
        self.emit_xmm_r13_disp(0x00, 0x10, xmm, off);
    }

    pub fn store_xmm64_stack(&mut self, xmm: u8, off: i64) {
        self.emit_xmm_r13_disp(0xF2, 0x11, xmm, off);
    }

    pub fn emit_movq_gp_to_xmm(&mut self, xmm: u8, gp: u8) {
        self.emit_insn(&Insn::gpr_xmm(
            true,
            crate::codegen::shared::asm_operand::Width::B64,
            gp,
            xmm,
        ));
    }

    /// `__attribute__((scalar_storage_order("big-endian")))` 结构体的标量字段：
    /// 内存按大端存放、寄存器按小端解释 ⇒ 读入后翻转即为正确值（写回前同样翻转）。
    /// 调用方保证 `reg` 里是 `size` 宽的整数位模式。1 字节无操作；2 字节用
    /// `rol reg16, 8`；4/8 字节用 `bswap`。
    ///
    /// GCC 对 SSO 下的 `long double`（XFmode）自己就报 "sorry, unimplemented:
    /// reverse storage order for XFmode"，所以 10/16 字节浮点不在支持范围。
    pub fn emit_sso_byteswap(&mut self, reg: u8, size: usize) {
        match size {
            2 => {
                self.emit_insn(&Insn::rol_reg_imm8_b16(reg, 8));
            },
            4 => {
                self.emit_insn(&Insn::bswap_reg(
                    crate::codegen::shared::asm_operand::Width::B32,
                    reg,
                ));
            },
            8 => {
                self.emit_insn(&Insn::bswap_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    reg,
                ));
            },
            _ => {},
        }
    }

    /// 浮点标量（xmm0）的 SSO 位模式翻转。位模式按整数翻转，不解释为数值，
    /// 所以不会被 sNaN 触发 FP 异常。rcx 只是借道：先把原值压栈保存，
    /// 避免踩掉写入路径里作为目标地址的 rcx。
    pub fn emit_sso_byteswap_xmm0(&mut self, ty: &Type) {
        let (w, size) = match ty {
            Type::Float => (crate::codegen::shared::asm_operand::Width::B32, 4usize),
            Type::Double => (crate::codegen::shared::asm_operand::Width::B64, 8usize),
            _ => return,
        };
        self.push(1); // 保存 rcx（写入路径 = 目标地址）
        self.emit_insn(&Insn::gpr_xmm(false, w, 1, 0)); // movd/movq rcx, xmm0
        self.emit_sso_byteswap(1, size);
        self.emit_insn(&Insn::gpr_xmm(true, w, 1, 0)); // movd/movq xmm0, rcx
        self.pop(1);
    }

    /// SSO 下 16 字节整数（`__int128` / `_BitInt(65..128)`）：值模型是
    /// `(lo, hi) = (低 64 位, 高 64 位)`。内存大端 b0..b15 下，正确的低半是
    /// b8..b15（小端加载后需 bswap）、高半是 b0..b7（同样 bswap），即
    /// 「交换两半 + 各自 bswap」。两步都是自逆操作，读入与写回共用。
    pub fn emit_sso_byteswap_i128(&mut self, lo: u8, hi: u8) {
        // 交换两半用栈中转：写入路径 rcx 是目标地址，读取路径 lo 可能就是
        // rcx/rdx，任何固定临时寄存器都可能踩到活跃值。
        if lo != hi {
            self.push(lo);
            self.mov(lo, hi);
            self.pop(hi);
        }
        self.emit_sso_byteswap(lo, 8);
        self.emit_sso_byteswap(hi, 8);
    }

    pub fn flip_sign_xmm(&mut self, xmm: u8, ty: &Type) {
        let mask: u64 = if matches!(ty, Type::Float) {
            0x8000_0000
        } else {
            0x8000_0000_0000_0000
        };
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Imm(mask as i64),
            },
            &[],
        ));
        self.emit_insn(&Insn::gpr_xmm(true, crate::codegen::shared::asm_operand::Width::B64, 0, 1)); // movq xmm1, rax
        if xmm == 1 {
            // xorps/xorpd xmm0, xmm1 → 目标为 xmm1 时借用 xmm2
            self.emit_insn(&Insn::gpr_xmm(
                true,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                2,
            )); // movq xmm2, rax
            if matches!(ty, Type::Float) {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 1, 2));
            // xorps xmm1, xmm2
            } else {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorpd, SimdWidth::PD, 1, 2));
                // xorpd xmm1, xmm2
            }
        } else {
            if matches!(ty, Type::Float) {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 1));
            // xorps xmm0, xmm1
            } else {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorpd, SimdWidth::PD, 0, 1));
                // xorpd xmm0, xmm1
            }
        }
    }

    /// `__int128` / `unsigned __int128` → float / double / long double。
    ///
    /// x86 只有 64 位整数→浮点的转换指令，128 位无法单条完成；把高/低 64 位
    /// 分别转换再组合会双重舍入，在 `fesetround` 设置的非默认舍入模式下得到
    /// 结果也不同（fp-int-convert-timode-{2,3,4} 正是测 FE_DOWNWARD /
    /// FE_UPWARD / FE_TOWARDZERO）。因此调用 libgcc 的 soft-fp helper
    /// （__floattisf 等），它们对全部舍入模式都做正确舍入。
    ///
    /// 前置：值在 rax（低 64 位）/ rdx（高 64 位）—— dcc 的 int128 值约定。
    /// 后置：float / double 结果在 xmm0，long double 在 st(0)。
    pub fn emit_int128_to_float(&mut self, src_ty: &Type, dst_ty: &Type) {
        let name = match (src_ty, dst_ty) {
            (Type::Int128, Type::Float) => "__floattisf",
            (Type::Int128, Type::Double) => "__floattidf",
            (Type::Int128, Type::LongDouble) => "__floattixf",
            (Type::UInt128, Type::Float) => "__floatuntisf",
            (Type::UInt128, Type::Double) => "__floatuntidf",
            (Type::UInt128, Type::LongDouble) => "__floatuntixf",
            _ => return,
        };
        // SysV ABI：128 位整数实参按 rdi=低 64 位、rsi=高 64 位传递。
        self.mov(7, 0); // mov rdi, rax
        self.mov(6, 2); // mov rsi, rdx
        self.emit_call_extern(name);
    }

    pub fn emit_scalar_to_xmm0_if_needed(&mut self, expr: &Expr, elem_ty: &Type) {
        let src = expr.ty();
        self.emit_scalar_to_xmm0_if_needed_ty(&src, elem_ty);
    }

    /// `emit_scalar_to_xmm0_if_needed` 的类型版（单一真源）：只依赖源类型，
    /// 供 `emit_store_scalar_float_at` 一类已经知道 `src_ty` 而不是 `&Expr` 的出口复用。
    pub fn emit_scalar_to_xmm0_if_needed_ty(&mut self, src_ty: &Type, elem_ty: &Type) {
        // binary128 也走这座：它的归一化在下面的专用臂里（`emit_to_float128`）。
        // 漏在门外时整条 int/float → `_Float128` 赋值连转换都不发，直接把
        // `xmm0` 的残值当 16 字节存进对象。
        if !matches!(elem_ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
            return;
        }
        // D336：源是复数而目标是标量浮点 ⇒ 复数交进标量按 GCC 扩展取**实部**，此后
        // 源就是它的内型（唯一出处 `complex_to_scalar_take_real` 的同一条动作）。
        // 站上之前这条轴整棵树都没有出处，于是这里把「复数 rvalue」当成「值已在
        // `xmm0`」—— 而那里面躺着的其实是复数物化序列**最后**一条指令留下的虚部
        // （实测 `double d = vc;` 得 2.5，gcc 得实部 3.7）。
        let src_owned;
        let src_ty = match src_ty {
            Type::Complex(inner) => {
                self.emit_complex_real_to_own_channel(0, &inner.base);
                if matches!(&inner.base, Type::LongDouble) {
                    // 实部按内型住在 `st(0)`，目标是 SSE 通道 ⇒ 换轨（`movsd` 读
                    // 不到 x87 栈上的 80-bit 值）。换轨完成即交付结束 —— 下面的
                    // 「`long double` 源 ⇒ 再换一次轨」那条同源判据此时不能再触发,
                    // 否则第二次 `fstp qword` 读的是空 x87 栈 (实测 `double x = vcl;`
                    // 的声明初值从 3.7 变成 0)。Float 目标按目标宽度单步舍入,
                    // 与 `emit_store_scalar_float_at` 同一条。
                    match elem_ty {
                        Type::Float => {
                            self.emit_x87_to_xmm0_f32();
                            return;
                        },
                        Type::Double => {
                            self.emit_x87_to_xmm0();
                            return;
                        },
                        _ => {},
                    }
                }
                src_owned = inner.base.clone();
                &src_owned
            },
            s => s,
        };
        let expr_is_float = matches!(
            src_ty,
            Type::Float | Type::Double | Type::LongDouble | Type::Complex(_) | Type::Imaginary(_)
        );
        // binary128: 值通道是 xmm0 的 16 字节, 由 `emit_to_float128` 归一到它
        // (覆盖 int/float/double/long double → binary128; 已是 binary128 的源是
        // no-op)。与上面其它浮点分支互斥, 必须单独判, 否则会被下面的 early-return
        // 直接跳过 —— 表现为 `static __float128 f = (long long)5;` 静默写垃圾。
        if matches!(elem_ty, Type::Float128) {
            self.emit_to_float128(src_ty);
            return;
        }
        // binary128 源 → 其它浮点: 同样没有硬件指令, 交 libgcc 的
        // `__trunctf{s,d,x}f2` 落回目标通道。漏了这一臂时 Float128 会一路
        // 掉进下面的「整数→浮点」分支, 把 xmm0 的低 32 位当整数
        // `cvtsi2sd` —— 实测 `double d = r;`（r 为 `_Float128`）得垃圾。
        if matches!(src_ty, Type::Float128)
            && matches!(elem_ty, Type::Float | Type::Double | Type::LongDouble)
        {
            self.emit_from_float128(elem_ty);
            return;
        }
        // D338：目标在 x87 通道（`long double`）而值此刻不在那里 —— 换轨到 `st(0)`，
        // 由调用方随后的 `fstp tbyte` 落槽。这条臂站上之前不存在，于是**声明初始化**
        // 这一份拷贝把 f32/f64（或整数）留在 SSE 侧，`gen_float_store` 从 `st(0)`
        // 取到的是栈上残留：实测 `long double a = dd;` 得 `-nan`（gcc 给 3.5）、
        // `long double a = 5;` 同样 `-nan`。赋值 / 返回 / 实参三形本来就对 ——
        // 它们走 `emit_store_scalar_float_at` 与 `emit_operand_to_st0`（那条
        // 「双通道交界唯一入口」），漏的只有声明初始化这一份。
        if matches!(elem_ty, Type::LongDouble) && !self.float_in_st0(src_ty) {
            self.emit_operand_to_st0(src_ty, 0);
        }
        if !matches!(elem_ty, Type::Float | Type::Double | Type::LongDouble) {
            return;
        }
        // __int128 / unsigned __int128 → 浮点：走 libgcc soft-fp helper。
        // 128 位无法用单条 cvtsi2sd，且拆分高低 64 位会双重舍入，
        // 在非默认舍入模式下结果错误。
        if matches!(src_ty, Type::Int128 | Type::UInt128) {
            self.emit_int128_to_float(src_ty, elem_ty);
            return;
        }
        // long double 的值通道是 st(0) 而非 xmm0。旧实现只认 xmm0 通道, 对
        // elem_ty==LongDouble 是空操作, 于是后续 `fstp tbyte` 从**空** x87 栈弹
        // 寄存器, 硬件写入 indefinite QNaN —— 表现为 `long double x = <double 或
        // 整数表达式>` 静默变成 NaN/垃圾。整数源也一并在此转成 st(0)。
        // 通道约定见 emit_operand_to_st0 的文档。
        if matches!(elem_ty, Type::LongDouble) {
            // 值到这一步**已经**在 st(0): 源本来就在那里 (`float_in_st0`) 时上面
            // 那一笔不触发; 否则它刚刚完成换轨。此处再调一次 `emit_operand_to_st0`
            // 会把 f32/f64 源**第二次**压栈 —— 每次调用漏一个 x87 栈项, 8 次后
            // x87 溢出, 后续 `fstp tbyte` 写入 indefinite QNaN (实测
            // `complex_inner_matrix.c` 的 ASSIGN-lf/ld/li 全成 `-nan`)。
            return;
        }
        if expr_is_float {
            // 源是标量浮点时，精度/通道转换统一走 `emit_float_precision_convert`：
            // 它按 `float_in_st0` 判「值在哪」（long double 恒在 x87 st(0)，其余在
            // xmm0），同通道 float↔double 与跨通道 st(0)↔xmm0 都在那一处。
            // 旧写法只列 double↔float，`double d = <long double 表达式>` 因此一条
            // 指令都不发 —— 声明初始化把 st(0) 的返回值当 xmm0 存（-O0 即错值）。
            // Complex/Imaginary 源保持旧行为（结果在 xmm0，无需标量精度转换）。
            if matches!(src_ty, Type::Float | Type::Double | Type::LongDouble) {
                self.emit_float_precision_convert(src_ty, elem_ty);
            }
            return;
        }
        // 整数→浮点转换: 根据整数类型宽度选择 32 位或 64 位转换
        let expr_ty = src_ty.clone();
        let is_64bit =
            matches!(expr_ty, Type::Long | Type::ULong | Type::LongLong | Type::ULongLong);
        // 无符号 <=32 位类型: 值在寄存器中已零扩展到 64 位,
        // 但 cvtsi2ss/sd 32 位形式会将有符号 32 位解释转换,
        // 对 >INT32_MAX 的值 (如 0x80000081) 产生错误负数结果.
        // 修复: 先零扩展到 64 位 (mov eax,eax), 再用 REX.W 64 位转换.
        let is_unsigned_small =
            matches!(expr_ty, Type::Bool | Type::UChar | Type::UShort | Type::UInt);
        if is_unsigned_small {
            // 零扩展: mov dst32, dst32 (32 位写自动清零高 32 位)
            let dst = 0u8; // 整数结果约定在 rax
                           // 自反 `mov %eax,%eax`：dst 恒为 0 ⇒ 没有任何字段需要扩展，裸 0x40 只会
                           // 多占一字节并被 objdump 标成 `rex mov %eax,%eax`。
            debug_assert!(dst < 8);
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B32,
                dst,
                dst,
            ));
        }
        // 无符号 64 位类型: cvtsi2ssq/cvtsi2sdq 将有符号 64 位
        // 解释转换, 对 >INT63 的值产生错误结果.
        // 使用 emit_ulong_to_float: 检查符号位, 正数直接转换,
        // bit63=1 则 shr 1 + 转换 + 乘 2.0.
        let is_unsigned_64 = matches!(expr_ty, Type::ULong | Type::ULongLong);
        if is_unsigned_64 {
            let is_double = !matches!(elem_ty, Type::Float);
            self.emit_ulong_to_float(0, is_double);
        } else if matches!(elem_ty, Type::Float) {
            if is_64bit || is_unsigned_small {
                // cvtsi2ssq xmm0, rax: F3 48 0F 2A C0 (typed Cvt2Sd, byte-identical).
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Cvt2Sd {
                        to_xmm: true,
                        width: crate::codegen::x86_64::opcode::SimdWidth::SS,
                        gpr_64: true,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B128,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
            } else {
                // cvtsi2ss xmm0, eax: F3 0F 2A C0 (typed Cvt2Sd B32, byte-identical).
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Cvt2Sd {
                        to_xmm: true,
                        width: crate::codegen::x86_64::opcode::SimdWidth::SS,
                        gpr_64: false,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B128,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                ));
            }
        } else {
            if is_64bit || is_unsigned_small {
                // cvtsi2sdq xmm0, rax: F2 48 0F 2A C0 (typed Cvt2Sd, byte-identical).
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Cvt2Sd {
                        to_xmm: true,
                        width: crate::codegen::x86_64::opcode::SimdWidth::SD,
                        gpr_64: true,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B128,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
            } else {
                // cvtsi2sd xmm0, eax: F2 0F 2A C0 (typed Cvt2Sd B32, byte-identical).
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Cvt2Sd {
                        to_xmm: true,
                        width: crate::codegen::x86_64::opcode::SimdWidth::SD,
                        gpr_64: false,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B128,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                ));
            }
        }
    }

    // Alignment

    /// Align code to the given boundary by emitting NOPs.
    pub fn align(&mut self, alignment: usize) {
        if alignment <= 1 {
            return;
        }
        let pos = self.code.len() % alignment;
        if pos != 0 {
            let nops = alignment - pos;
            // Use multi-byte NOP sequences
            for _ in 0..nops {
                self.emit_insn(&Insn::nop());
            }
        }
    }

    /// Emit a single NOP.
    pub fn nop(&mut self) {
        self.emit_insn(&Insn::nop());
    }

    pub fn maybe_align_jump(&mut self) {
        if self.target.align_jumps > 1 {
            self.emit_align_padding(self.target.align_jumps);
        }
    }

    pub fn maybe_align_loop(&mut self) {
        if self.target.align_loops > 1 {
            self.emit_align_padding(self.target.align_loops);
        }
    }

    // Sign / zero extend

    /// Sign-extend a value in a register to full width.
    pub fn sign_extend_to_reg(&mut self, dst: u8, src: u8, from_bits: u8) {
        match from_bits {
            8 | 16 | 32 => {
                // 收敛到 MovExt (sign=true, to=B64).
                use crate::codegen::x86_64::opcode::Operand as O;
                let from = match from_bits {
                    8 => Width::B8,
                    16 => Width::B16,
                    _ => Width::B32,
                };
                let op = X86_64Opcode::MovExt {
                    rip_relative: false,
                    sign: true,
                    from,
                    to: Width::B64,
                    dst: O::Reg(dst, Width::B64),
                    src: O::Reg(src, from),
                };
                self.emit_insn(&Insn::new(op, &[]));
            },
            _ => {
                if dst != src {
                    self.mov(dst, src);
                }
            },
        }
    }

    // Resolvers and helpers

    /// 进入一个块作用域: 本块内的 static 绑定在出块时按 LIFO 还原。
    pub fn push_static_scope(&mut self) {
        self.static_scope_undo.push(Vec::new());
    }

    /// 离开一个块作用域: 还原本块内建立/覆盖的 static 绑定。
    pub fn pop_static_scope(&mut self) {
        let Some(frame) = self.static_scope_undo.pop() else {
            return;
        };
        for (func, name, old) in frame.into_iter().rev() {
            let entry = self.static_visible.entry(func).or_default();
            match old {
                Some(m) => {
                    entry.insert(name, m);
                },
                None => {
                    entry.remove(&name);
                },
            }
        }
    }

    /// 在声明处把源码名绑到**这一次声明**的 mangled 名上。
    ///
    /// 定位靠**声明位置 + 源码名**（见 `StaticLocalMap::resolve_at`）：同名 static 在同一
    /// 函数里可以有多份（分处不同块），按名字查只能猜；而不同名却同位置的多份（展开器
    /// 复制函数体、合成跳表标识符造出来的形状）只按位置查会串到别人的 mangled 名上。
    /// 查不到就什么也不做 —— 此时 `resolve_static_name` 逸到「本函数唯一」那条路上，
    /// 与旧行为等价。
    pub fn bind_static_local(&mut self, v: &crate::ast::VarDecl) {
        if !v.is_static {
            return;
        }
        let func = self.current_func_name.clone();
        let Some(info) = self.static_local_map.resolve_at(
            &func,
            &v.name.name,
            v.name.span.line,
            v.name.span.col,
        ) else {
            return;
        };
        let mangled = info.mangled_name.clone();
        let name = v.name.name.to_string();
        let old = self
            .static_visible
            .entry(func.clone())
            .or_default()
            .insert(name.to_string(), mangled);
        if let Some(frame) = self.static_scope_undo.last_mut() {
            frame.push((func, name.to_string(), old));
        }
    }

    /// 源码名 → 当前作用域下可见的 mangled 名 (不是 static local 返 `None`)。
    ///
    /// 优先读**声明点绑定** (`static_visible`)。没绑过时只能在「本函数里
    /// 这个名字只有一份 static」的前提下按名字解析 —— 同名多份时宁可返
    /// `None` 也不能猜: 猜错就是拿 A 的地址当 B (trace3.test 的错就是这样
    /// 把 trace_v2 的类型表解析成 transaction 那张)。
    pub fn resolve_static_name<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        if let Some(m) = self
            .static_visible
            .get(&self.current_func_name)
            .and_then(|m| m.get(name))
        {
            return Some(m.as_str());
        }
        if self
            .static_local_map
            .count_by_name(&self.current_func_name, name)
            != 1
        {
            return None;
        }
        self.static_local_map.resolve(&self.current_func_name, name)
    }

    pub fn resolve_global_key<'a>(&'a self, name: &'a str) -> &'a str {
        self.resolve_static_name(name).unwrap_or(name)
    }

    /// 报障闸门 `DCC_DUMP_JT=1`（跳表基址判定的两侧名字）。**只读一次 env**：本判定
    /// 在每一次全局变址装载上都会被问，直接 `env::var` 就是把它变成
    /// getenv 热路径（也会污染配对计时）。与 `blockopt::level()` / `inline_walk_enabled()`
    /// 同一纪律。
    pub(crate) fn dump_jt_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("DCC_DUMP_JT").is_ok())
    }

    pub fn resolve_asm_label<'a>(&'a self, c_name: &'a str) -> &'a str {
        self.asm_label_map
            .get(c_name)
            .map(|s| s.as_str())
            .unwrap_or(c_name)
    }

    pub fn rsp(&self) -> u64 {
        4
    }

    pub fn vector_temp_base(&self, slot: usize, vec_size: usize) -> i64 {
        if std::env::var_os("DCC_TRACE_AGG").is_some() {
            eprintln!(
                "[vec] func={} slot={} size={} vec_reserve={} frame={}",
                self.current_func_name,
                slot,
                vec_size,
                self.frame_layout.vec_reserve,
                self.frame_layout.frame_size
            );
        }
        self.frame_layout.vec_temp(slot as i64, vec_size)
    }

    /// 绑定表是本函数物理寄存器所有权的真源之一。一个名字绑到 callee-saved 池里
    /// 寄存器之后, 那个寄存器必须同时登记两件事, 否则就是「同一个寄存器被两个人
    /// 拥有」, 而两边都会毫无提示地覆盖对方:
    ///   * `used_mask` 对应位 —— 序言的四条保存指令先无条件发射, 函数体生成
    ///     完之后由 `patch_callee_saves` 把「本函数没用到」的那些改成 nop。不置位就
    ///     等于本函数可以毁掉调用者存放在该寄存器里的值: 实测调用方把二元式左操作数
    ///     溅在 %rbx 上并跨一次调用保活, 被调方绑了 %rbx 却没保存, 结果 1500 而 gcc
    ///     是 500。
    ///   * `allocated_mask` 对应位 —— 临时值池 (`alloc_callee_saved`) 不能再把这个
    ///     寄存器发出去, 否则表达式溅出直接盖掉变量的家: 实测 `register long v
    ///     asm("rbx") = 7` 在一次 `(q + r) * g(s)` 之后读出 25。
    ///
    /// 绑到 caller-saved 或固定用途寄存器 (rax/rcx/rdx/rsi/rdi/r8/r9/rsp/rbp/r13)
    /// 不在本函数的保护能力之内: 表达式求值每时每刻都在用它们, GCC 为此建的是完整的
    /// 干涉模型而不是一个位图。这条边界就记在这里：本仓不做完整干涉模型。
    ///
    /// 本方法只是 `RegBank::claim` 的薄封装：占用真相只有一份，
    /// 写路径也都只从 RegBank 走（见 `abi/regbank.rs` 头注释）。
    pub fn claim_bound_register(&mut self, reg: u8) {
        self.reg_bank.claim(reg);
    }

    pub fn alloc_callee_saved(&mut self) -> Option<u8> {
        self.reg_bank.alloc_temp()
    }

    pub fn free_callee_saved(&mut self, reg: u8) {
        // 变量的家不是临时值: claim 之后 `alloc_callee_saved` 就不会再发这个寄存器,
        // 所以正常路径到不了这里。留这道门是让「把绑定中的寄存器标回空闲」在未来
        // 任何新增的释放点上都直接失效, 而不是又退回本文件刚修掉的缺陷。判据现在
        // 住在 `RegBank::release` 里（被钉住的号不还），因此新增释放点绕不过去。
        self.reg_bank.release(reg);
    }

    // 以下为自 monolith（28a9063）恢复的底层指令编码原语

    pub(crate) fn emit_add_r10(&mut self, inner_sz: i64) {
        // AluRm{Add, reg-reg}. rax=0 (dst), r10=10 (src).
        let width = if inner_sz == 8 { Width::B64 } else { Width::B32 };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Add,
                width,
                dst: OpcodeOperand::Reg(0, width),
                src: OpcodeOperand::Reg(10, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        // add rax/eax, r10: reg=r10 → REX.R+W (0x4C)
        let width = if inner_sz == 8 { Width::B64 } else { Width::B32 };
        self.emit_insn(&Insn::alu_rm_reg_reg(
            crate::codegen::x86_64::opcode::AluOp::Add,
            width,
            0,
            10,
        ));
    }
    pub(crate) fn emit_add_r11(&mut self, inner_sz: i64) {
        // AluRm{Add, reg-reg}. rax=0 (dst), r11=11 (src).
        let width = if inner_sz == 8 { Width::B64 } else { Width::B32 };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Add,
                width,
                dst: OpcodeOperand::Reg(0, width),
                src: OpcodeOperand::Reg(11, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        let width = if inner_sz == 8 { Width::B64 } else { Width::B32 };
        self.emit_insn(&Insn::alu_rm_reg_reg(
            crate::codegen::x86_64::opcode::AluOp::Add,
            width,
            0,
            11,
        ));
    }
    pub(crate) fn emit_add_rm(&mut self, inner_sz: i64, off: i64) {
        let width = if inner_sz == 8 {
            crate::codegen::shared::asm_operand::Width::B64
        } else {
            crate::codegen::shared::asm_operand::Width::B32
        };
        self.emit_insn(&Insn::alu_rm_mem(
            crate::codegen::x86_64::opcode::AluOp::Add,
            width,
            0,
            4,
            off as i32,
        )); // add rax/eax, [rsp+off]
    }
    pub(crate) fn emit_align_padding(&mut self, alignment: u32) {
        if alignment <= 1 {
            return;
        }
        let pos = self.code.len() as u64;
        let aligned = (pos + alignment as u64 - 1) & !(alignment as u64 - 1);
        let pad = (aligned - pos) as usize;
        for _ in 0..pad {
            self.emit_insn(&Insn::nop()); // NOP
        }
    }
    pub(crate) fn emit_and_rdx_rsi(&mut self, sz: usize) {
        // 收敛到 AluRm{And, reg-reg}. rdx=2, rsi=6.
        let width = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::And,
                width,
                dst: OpcodeOperand::Reg(2, width),
                src: OpcodeOperand::Reg(6, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        match sz {
            1 => {
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B8,
                    2,
                    6,
                ))
                .expect("typed-opcode: alu_rm_reg_reg");
            }, // and dl, sil
            2 => {
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B16,
                    2,
                    6,
                ))
                .expect("typed-opcode: alu_rm_reg_reg");
            }, // and dx, si
            4 => {
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    2,
                    6,
                ))
                .expect("typed-opcode: alu_rm_reg_reg");
            }, // and edx, esi
            _ => {
                // and rdx, rsi via typed opcode.
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::And,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(2, Width::B64),
                        src: OpcodeOperand::Reg(6, Width::B64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::And,
                        crate::codegen::shared::asm_operand::Width::B64,
                        2,
                        6,
                    ))
                    .expect("typed-opcode: alu_rm_reg_reg"); // and rdx, rsi
                }
            },
        }
    }
    pub(crate) fn emit_cas_loop<F: Fn(&mut Self, usize)>(&mut self, sz: usize, compute_new: F) {
        match sz {
            1 => {
                // 8-bit: al/al, sil/dl/ah 8 位子寄存器参与
                self.emit_insn(&Insn::mov_ext_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    7,
                    0,
                )); // movzx eax, byte [rdi]
                let l_retry = self.fresh_label();
                self.label(&l_retry);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov edx, eax
                compute_new(self, sz);
                self.emit_lock_cmpxchg_rdi_rdx(sz);
                let l_done = self.fresh_label();
                self.jmp_rel32(&l_done, JumpKind::Je);
                self.jmp_rel32(&l_retry, JumpKind::Jmp);
                self.label(&l_done);
            },
            2 => {
                // 16-bit: ax/si/dx 子寄存器
                self.emit_insn(&Insn::mov_ext_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    7,
                    0,
                )); // movzx eax, word [rdi]
                let l_retry = self.fresh_label();
                self.label(&l_retry);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov edx, eax
                compute_new(self, sz);
                self.emit_lock_cmpxchg_rdi_rdx(sz);
                let l_done = self.fresh_label();
                self.jmp_rel32(&l_done, JumpKind::Je);
                self.jmp_rel32(&l_retry, JumpKind::Jmp);
                self.label(&l_done);
            },
            4 => {
                // 32-bit (zero-extends to 64-bit)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(7),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov eax, [rdi]
                let l_retry = self.fresh_label();
                self.label(&l_retry);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov edx, eax
                compute_new(self, sz);
                self.emit_lock_cmpxchg_rdi_rdx(sz);
                let l_done = self.fresh_label();
                self.jmp_rel32(&l_done, JumpKind::Je);
                self.jmp_rel32(&l_retry, JumpKind::Jmp);
                self.label(&l_done);
            },
            _ => {
                // 64-bit
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(7),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov rax, [rdi]
                let l_retry = self.fresh_label();
                self.label(&l_retry);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov rcx, rax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov rdx, rax
                compute_new(self, sz);
                self.emit_lock_cmpxchg_rdi_rdx(sz);
                let l_done = self.fresh_label();
                self.jmp_rel32(&l_done, JumpKind::Je);
                self.jmp_rel32(&l_retry, JumpKind::Jmp);
                self.label(&l_done);
            },
        }
    }
    pub(crate) fn emit_c_ld32(&mut self, inner_sz: i64, off1: i64, off2: i64, signed: bool) {
        if inner_sz == 4 {
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                4,
                off1 as i32,
            )); // mov eax, [rsp+off1]
            self.emit_insn(&Insn::mov_rm_mem(
                true,
                crate::codegen::shared::asm_operand::Width::B32,
                1,
                4,
                off2 as i32,
            )); // mov ecx, [rsp+off2]
        } else {
            let from = if inner_sz == 2 {
                crate::codegen::shared::asm_operand::Width::B16
            } else {
                crate::codegen::shared::asm_operand::Width::B8
            };
            self.emit_insn(&Insn::mov_ext_mem(
                signed,
                from,
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                4,
                off1 as i32,
            )); // movsx/movzx eax
            self.emit_insn(&Insn::mov_ext_mem(
                signed,
                from,
                crate::codegen::shared::asm_operand::Width::B32,
                1,
                4,
                off2 as i32,
            )); // movsx/movzx ecx
        }
    }
    pub(crate) fn emit_cqo(&mut self, inner_sz: i64) {
        let w = if inner_sz == 8 {
            crate::codegen::shared::asm_operand::Width::B64
        } else {
            crate::codegen::shared::asm_operand::Width::B32
        };
        self.emit_insn(&Insn::sign_extend_rax_to_rdx(w));
    }
    pub(crate) fn emit_div_rm(&mut self, inner_sz: i64, is_signed: bool, rm32: u8) {
        // Div/Idiv via UnaryRm typed opcode. rm32 is pre-computed ModRM
        // byte from callers; extract r/m index 0..7 (ecx=1, edi=7).
        let reg_idx = rm32 & 0x07;
        let width = if inner_sz == 8 {
            crate::codegen::shared::asm_operand::Width::B64
        } else {
            crate::codegen::shared::asm_operand::Width::B32
        };
        let op = if is_signed {
            crate::codegen::x86_64::opcode::UnaryOp::Idiv
        } else {
            crate::codegen::x86_64::opcode::UnaryOp::Div
        };
        self.emit_insn(&Insn::unary_rm_reg(op, width, reg_idx));
    }
    pub(crate) fn emit_evex_prefix(
        &mut self,
        r: u8,
        b: u8,
        map: u8,
        w: u8,
        v: u8,
        l: u8,
        pp: u8,
        mask: u8,
    ) {
        // X' 固定 1（无 index 扩展）。带 SIB.index ≥ 8 的内存操作数必须走
        // emit_evex_prefix_x，否则 r8-r15 作 index 会被静默当成 r0-r7。
        self.emit_evex_prefix_x(r, 0, b, map, w, v, l, pp, mask);
    }
    /// EVEX 前缀，带 X 扩展（SIB.index ≥ 8 时必需）。
    pub(crate) fn emit_evex_prefix_x(
        &mut self,
        r: u8,
        x: u8,
        b: u8,
        map: u8,
        w: u8,
        v: u8,
        l: u8,
        pp: u8,
        mask: u8,
    ) {
        let r_inv = if r >= 8 { 0u8 } else { 1u8 };
        let r2 = if r >= 16 { 0u8 } else { 1u8 };
        let x_inv = if x >= 8 { 0u8 } else { 1u8 };
        let b_inv = if b >= 8 { 0u8 } else { 1u8 };
        let v_inv = (!v) & 0x0F;
        // V' 位 (P2 bit3) = ~v[4]: 高位移位, 缺失会导致 src1 解码到 zmm16-31
        let v4 = if v >= 16 { 0u8 } else { 1u8 };
        self.emit_insn(&Insn::raw_bytes(&[
            0x62,
            (r_inv << 7) | (x_inv << 6) | (b_inv << 5) | (r2 << 4) | (map & 0x0F),
            (w << 7) | (v_inv << 3) | (1u8 << 2) | (pp & 0x03),
            (l << 5) | (v4 << 3) | (mask & 0x07),
        ]));
    }
    pub(crate) fn emit_imul_r10(&mut self, inner_sz: i64) {
        // imul rax/eax, r10
        let width = if inner_sz == 8 {
            crate::codegen::shared::asm_operand::Width::B64
        } else {
            crate::codegen::shared::asm_operand::Width::B32
        };
        self.emit_insn(&Insn::imul_rm_reg(width, 0, 10));
    }
    pub(crate) fn emit_imul_r11(&mut self, inner_sz: i64) {
        let width = if inner_sz == 8 {
            crate::codegen::shared::asm_operand::Width::B64
        } else {
            crate::codegen::shared::asm_operand::Width::B32
        };
        self.emit_insn(&Insn::imul_rm_reg(width, 0, 11));
    }
    pub(crate) fn emit_imul_rm(&mut self, inner_sz: i64, off: i64) {
        // imul rax/eax, [rsp+off] — ImulRm mem form (SIB).
        // encode() 自处理 REX.W / ModRM[SIB=4] / disp8.
        let width = if inner_sz == 8 {
            crate::codegen::shared::asm_operand::Width::B64
        } else {
            crate::codegen::shared::asm_operand::Width::B32
        };
        let insn = Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::ImulRm {
                width,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(0, width),
                src: crate::codegen::x86_64::opcode::Operand::Mem(
                    crate::codegen::x86_64::opcode::MemOperand {
                        disp: off as i32,
                        base: Some(4),
                        index: None,
                        seg: None,
                    },
                ),
            },
            &[],
        );
        self.emit_insn(&insn);
    }
    pub(crate) fn emit_load_mem(&mut self, size: usize) {
        match size {
            1 => self.emit_insn(&Insn::mov_ext_mem(
                false,
                crate::codegen::shared::asm_operand::Width::B8,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                0,
                0,
            )), // movzbl (%rax), %rax
            2 => self.emit_insn(&Insn::mov_ext_mem(
                false,
                crate::codegen::shared::asm_operand::Width::B16,
                crate::codegen::shared::asm_operand::Width::B64,
                0,
                0,
                0,
            )), // movzwl (%rax), %rax
            4 => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(0),
                            index: None,
                            seg: None,
                        },
                    ),
                },
                &[],
            )), // mov (%rax), %eax (零扩展到64位)
            16 => {
                // __int128: 先取高 64 位到 rdx (rax 此时仍是地址), 再取低 64 位到
                // rax (覆盖地址). 否则先覆盖 rax 再 8(%rax) 会读错位置.
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 8,
                                base: Some(0),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov 8(%rax), %rdx  (high 64)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(0),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )) // mov (%rax), %rax  (low 64)
            },
            _ => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(0),
                            index: None,
                            seg: None,
                        },
                    ),
                },
                &[],
            )), // mov (%rax), %rax
        };
    }
    fn emit_lock_cmpxchg_rdi_rdx(&mut self, sz: usize) {
        use crate::codegen::shared::asm_operand::Width;
        let w = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        self.emit_insn(&Insn::lock_cmpxchg_base(w, 2, 7)); // reg=rdx=2, base=rdi=7
    }
    pub(crate) fn emit_lock_cmpxchg_rdi_rsi(&mut self, sz: usize) {
        use crate::codegen::shared::asm_operand::Width;
        let w = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        self.emit_insn(&Insn::lock_cmpxchg_base(w, 6, 7)); // reg=rsi=6, base=rdi=7
    }
    pub(crate) fn emit_lock_xchg_rdi_rsi(&mut self, sz: usize) {
        use crate::codegen::shared::asm_operand::Width;
        let w = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        self.emit_insn(&Insn::lock_xchg_base(w, 6, 7)); // reg=rsi=6, base=rdi=7
        match sz {
            1 => {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            6,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            6,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
            }, // movzbl sil, esi
            2 => {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B16,
                        to: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            6,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            6,
                            crate::codegen::shared::asm_operand::Width::B16,
                        ),
                    },
                    &[],
                ));
            }, // movzwl si, esi
            _ => {},
        };
    }
    pub(crate) fn emit_movd_gp_to_xmm(&mut self, xmm: u8, gp: u8) {
        self.emit_insn(&Insn::gpr_xmm(
            true,
            crate::codegen::shared::asm_operand::Width::B32,
            gp,
            xmm,
        ));
    }
    pub(crate) fn emit_movdqu_r13_to_xmm(&mut self, xmm_reg: u8, off: i64) {
        if Self::fits_disp32(off) {
            // movdqu xmm, [r13+off] via SimdMov mem form (DQ width, load).
            // encode() 自处理 F3 pfx / REX.R/B / ModRM[SIB if needed] / disp8 / disp32.
            let insn = Insn::simd_mov_mem_base(
                false,
                crate::codegen::x86_64::opcode::SimdWidth::DQ,
                xmm_reg,
                13,
                off as i32,
            );
            self.emit_insn(&insn);
        } else {
            self.emit_lea_r13(11, off);
            // 大 disp 回退路径改用 simd_mov_mem_base (base=r11, disp=0).
            // encode() 输出 F3 [REX.B|REX.R] 0F 6F modrm=03|(xmm&7)<<3,
            // 与原手写逐字节一致.
            self.emit_insn(&Insn::simd_mov_mem_base(
                false,
                crate::codegen::x86_64::opcode::SimdWidth::DQ,
                xmm_reg,
                11,
                0,
            ));
        }
    }
    pub(crate) fn emit_movdqu_xmm_to_r13(&mut self, xmm_reg: u8, off: i64) {
        if Self::fits_disp32(off) {
            // movdqu [r13+off], xmm via SimdMov mem form (DQ width, store).
            // encode() 自处理 F3 pfx / REX.R/B / ModRM / disp8 / disp32.
            let insn = Insn::simd_mov_mem_base(
                true,
                crate::codegen::x86_64::opcode::SimdWidth::DQ,
                xmm_reg,
                13,
                off as i32,
            );
            self.emit_insn(&insn);
        } else {
            self.emit_lea_r13(11, off);
            // 同 load 路径, 大 disp 回退改用 simd_mov_mem_base store.
            self.emit_insn(&Insn::simd_mov_mem_base(
                true,
                crate::codegen::x86_64::opcode::SimdWidth::DQ,
                xmm_reg,
                11,
                0,
            ));
        }
    }
    pub(crate) fn emit_mov_from_mem(&mut self, sz: usize, dst: u8) {
        // `__atomic_load_n(&p->x, …)` 的地址是 `mov p,%rdi; add $off,%rdi`，
        // 而这里的 `%rdi` 是纯暂存（装载后没有读者）：把那条 `add` 折进位移，
        // 与 `fold_addr_add_into_load` 是同一个结论，只是装载目的不是 `%rdi`
        // （`mov (%rdi),%eax` 无法用自反形态匹配）。非自反折叠只在这一处成立，
        // 因为本函数只有原子内建一个调用点，而它的 `%rdi` 在访存后即死。
        let disp = self.take_dead_base_add(7).unwrap_or(0) as i32;
        match sz {
            1 => self.emit_insn(&Insn::mov_ext_mem(
                false,
                crate::codegen::shared::asm_operand::Width::B8,
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                7,
                disp,
            )), // movzx eax, byte [rdi+disp]
            2 => self.emit_insn(&Insn::mov_ext_mem(
                false,
                crate::codegen::shared::asm_operand::Width::B16,
                crate::codegen::shared::asm_operand::Width::B32,
                0,
                7,
                disp,
            )), // movzx eax, word [rdi+disp]
            4 => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp,
                            base: Some(7),
                            index: None,
                            seg: None,
                        },
                    ),
                },
                &[],
            )), // mov eax, [rdi+disp] (zero-extends)
            _ => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp,
                            base: Some(7),
                            index: None,
                            seg: None,
                        },
                    ),
                },
                &[],
            )), // mov rax, [rdi+disp]
        };
        if dst != 0 {
            self.mov(dst, 0);
        }
    }
    /// `mov dst, [base]` —— 宽 8 字节的寄存器间接加载。
    ///
    /// 与 `emit_mov_from_mem` (基址固定 rdi) 的唯一差别是基址由调用方给;
    /// `base` 为 rsp/rbp (含 r12/r13) 时由 `emit_reg_indirect_modrm` 补 SIB /
    /// disp32=0。宽度不做裁剪: 调用方 (如 D136 的「≤8 聚合 rvalue 按数据交付」)
    /// 依赖的正是**定宽 8 字节**读, 与同处的定宽 8 字节写对称。
    pub(crate) fn emit_load_qword_indirect(&mut self, dst: u8, base: u8) {
        let mut rex = 0x48u8;
        if dst >= 8 {
            rex |= 0x04; // REX.R
        }
        if base >= 8 {
            rex |= 0x01; // REX.B
        }
        self.emit(&[rex, 0x8B]);
        self.emit_reg_indirect_modrm(dst, base);
    }
    pub(crate) fn emit_mov_rcx_r10(&mut self, inner_sz: i64) {
        let width = if inner_sz == 8 { Width::B64 } else { Width::B32 };
        self.emit_insn(&Insn::mov_rm_reg(width, 1, 10));
    }
    pub(crate) fn emit_mov_rcx_r11(&mut self, inner_sz: i64) {
        let width = if inner_sz == 8 { Width::B64 } else { Width::B32 };
        self.emit_insn(&Insn::mov_rm_reg(width, 1, 11));
    }
    pub(crate) fn emit_mov_to_mem(&mut self, sz: usize) {
        match sz {
            1 => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B8,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(7),
                            index: None,
                            seg: None,
                        },
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        6,
                        crate::codegen::shared::asm_operand::Width::B8,
                    ),
                },
                &[],
            )), // mov [rdi], sil
            2 => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B16,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(7),
                            index: None,
                            seg: None,
                        },
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        6,
                        crate::codegen::shared::asm_operand::Width::B16,
                    ),
                },
                &[],
            )), // mov [rdi], si
            4 => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(7),
                            index: None,
                            seg: None,
                        },
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        6,
                        crate::codegen::shared::asm_operand::Width::B32,
                    ),
                },
                &[],
            )), // mov [rdi], esi
            _ => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(7),
                            index: None,
                            seg: None,
                        },
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        6,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )), // mov [rdi], rsi
        };
    }
    pub(crate) fn emit_neg(&mut self, sz: usize) {
        // 步骤 2c: 收敛到 UnaryRm{Neg}. 原手写针对 reg=6 (rsi):
        //   1: 40 F6 DE   2: 66 F7 DE   4: F7 DE   8: 48 F7 DE.
        let width = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        let insn = Insn::new(
            X86_64Opcode::UnaryRm {
                op: crate::codegen::x86_64::opcode::UnaryOp::Neg,
                width,
                dst: OpcodeOperand::Reg(6, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        match sz {
            1 => self.emit_insn(&Insn::unary_rm_reg(
                crate::codegen::x86_64::opcode::UnaryOp::Neg,
                crate::codegen::shared::asm_operand::Width::B8,
                6,
            )), // neg sil
            2 => self.emit_insn(&Insn::unary_rm_reg(
                crate::codegen::x86_64::opcode::UnaryOp::Neg,
                crate::codegen::shared::asm_operand::Width::B16,
                6,
            )), // neg si
            4 => self.emit_insn(&Insn::unary_rm_reg(
                crate::codegen::x86_64::opcode::UnaryOp::Neg,
                crate::codegen::shared::asm_operand::Width::B32,
                6,
            )), // neg esi
            _ => self.emit_insn(&Insn::unary_rm_reg(
                crate::codegen::x86_64::opcode::UnaryOp::Neg,
                crate::codegen::shared::asm_operand::Width::B64,
                6,
            )), // neg rsi
        };
    }
    pub(crate) fn emit_or_rdx_rsi(&mut self, sz: usize) {
        // AluRm{Or, reg-reg}. rdx=2, rsi=6.
        let width = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Or,
                width,
                dst: OpcodeOperand::Reg(2, width),
                src: OpcodeOperand::Reg(6, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        match sz {
            1 => {
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B8,
                    2,
                    6,
                ))
                .expect("typed-opcode: alu_rm_reg_reg");
            }, // or dl, sil
            2 => {
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B16,
                    2,
                    6,
                ))
                .expect("typed-opcode: alu_rm_reg_reg");
            }, // or dx, si
            4 => {
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    2,
                    6,
                ))
                .expect("typed-opcode: alu_rm_reg_reg");
            }, // or edx, esi
            _ => {
                // or rdx, rsi via typed opcode.
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::Or,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(2, Width::B64),
                        src: OpcodeOperand::Reg(6, Width::B64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Or,
                        crate::codegen::shared::asm_operand::Width::B64,
                        2,
                        6,
                    ))
                    .expect("typed-opcode: alu_rm_reg_reg"); // or rdx, rsi
                }
            },
        }
    }
    pub(crate) fn emit_store_imm32_mem(&mut self, base: u8, disp: i32, imm: i32) {
        // mov dword [base+disp], imm32 via store_imm32_mem constructor.
        self.emit_insn(&Insn::store_imm32_mem(base, disp, imm));
    }
    pub(crate) fn emit_store_reg_mem(&mut self, base: u8, disp: i32, src: u8) {
        // B64 reg->mem store via MovRm typed opcode.
        // encode() 自处理 REX.W/R/B / ModRM / SIB / disp8 / disp32.
        let insn = Insn::new(
            X86_64Opcode::MovRm {
                rip_relative: false,
                width: Width::B64,
                dst: OpcodeOperand::Mem(crate::codegen::x86_64::opcode::MemOperand {
                    disp,
                    base: Some(base),
                    index: None,
                    seg: None,
                }),
                src: OpcodeOperand::Reg(src, Width::B64),
            },
            &[],
        );
        self.emit_insn(&insn);
    }
    pub(crate) fn emit_string_ptr_slot(
        &mut self,
        rel: Option<(u64, SlotSec)>,
        data: &[u8],
        rodata_slots: bool,
    ) -> Vec<u8> {
        let data = data.to_vec();
        if !self.string_pool.contains_key(&data) {
            let o = self.rodata.len() as u64;
            self.rodata.extend_from_slice(&data);
            self.string_pool.insert(data.clone(), o);
        }
        let str_off = *self.string_pool.get(&data).unwrap();
        let mut slot = vec![0u8; 8];
        if let Some((off, sec)) = rel {
            if self.relocatable {
                // `SlotSec::Rodata` = 槽本身就在 `.rodata` 里（compound literal 内部），
                // 必须走 `.rela.rodata`；当成 `extra_sections` 下标用会越界 panic。
                if matches!(sec, SlotSec::Rodata) {
                    self.pending_rodata_rels.push((
                        off,
                        ".rodata".to_string(),
                        crate::codegen::shared::elf::R_X86_64_64,
                        str_off as i64,
                    ));
                } else {
                    self.pending_data_rodata_rels.push((off, str_off, sec));
                }
            } else if rodata_slots {
                slot.copy_from_slice(&str_off.to_le_bytes());
                self.rodata_string_slots.push(off);
            }
        }
        slot
    }
    pub(crate) fn emit_sub_rax_rcx(&mut self, inner_sz: i64) {
        // AluRm{Sub, reg-reg}. rax=0, rcx=1.
        let width = match inner_sz {
            8 => Width::B64,
            _ => Width::B32,
        };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Sub,
                width,
                dst: OpcodeOperand::Reg(0, width),
                src: OpcodeOperand::Reg(1, width),
            },
            &[],
        );
        self.emit_insn(&insn);
    }
    pub(crate) fn emit_sub_rcx_rax(&mut self, inner_sz: i64) {
        // AluRm{Sub, reg-reg}. rcx=1, rax=0.
        let width = match inner_sz {
            8 => Width::B64,
            _ => Width::B32,
        };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Sub,
                width,
                dst: OpcodeOperand::Reg(1, width),
                src: OpcodeOperand::Reg(0, width),
            },
            &[],
        );
        self.emit_insn(&insn);
    }
    pub(crate) fn emit_vex3_prefix(&mut self, r: u8, v: u8, l: u8, pp: u8) {
        let r_inv = if r >= 8 { 0u8 } else { 1u8 };
        let v_inv = (!v) & 0x0F;
        self.emit_insn(&Insn::raw_bytes(&[0xC5, (r_inv << 7) | (v_inv << 3) | (l << 2) | pp]));
    }
    pub(crate) fn emit_vex4_prefix(&mut self, r: u8, b: u8, map: u8, w: u8, v: u8, l: u8, pp: u8) {
        // X' 固定 1（无 index 扩展），等价于 X = 0。
        self.emit_vex4_prefix_x(r, 0, b, map, w, v, l, pp);
    }
    /// 4 字节 VEX 前缀，带 X 扩展（SIB.index ≥ 8 时必需）。
    /// `emit_vex4_prefix` 把 X' 位写死为 1，只能编 index 0-7 的内存操作数；
    /// SIMD 3-op 的 `%[idx]` 可能落在 r8-r15，写死会让它静默变成无 index。
    pub(crate) fn emit_vex4_prefix_x(
        &mut self,
        r: u8,
        x: u8,
        b: u8,
        map: u8,
        w: u8,
        v: u8,
        l: u8,
        pp: u8,
    ) {
        let r_inv = if r >= 8 { 0u8 } else { 1u8 };
        let x_inv = if x >= 8 { 0u8 } else { 1u8 };
        let b_inv = if b >= 8 { 0u8 } else { 1u8 };
        let v_inv = (!v) & 0x0F;
        self.emit_insn(&Insn::raw_bytes(&[
            0xC4,
            (r_inv << 7) | (x_inv << 6) | (b_inv << 5) | (map & 0x1F),
            (w << 7) | (v_inv << 3) | (l << 2) | (pp & 0x03),
        ]));
    }
    pub(crate) fn emit_xor_edx(&mut self, inner_sz: i64) {
        // AluRm{Xor, reg-reg}. edx=2 → edx=2.
        let width = match inner_sz {
            8 => Width::B64,
            _ => Width::B32,
        };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Xor,
                width,
                dst: OpcodeOperand::Reg(2, width),
                src: OpcodeOperand::Reg(2, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        if inner_sz == 8 {
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::Xor,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        2,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        2,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            ));
        } else {
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Xor,
                crate::codegen::shared::asm_operand::Width::B32,
                2,
                2,
            ));
        }
    }
    pub(crate) fn emit_xor_rdx_rsi(&mut self, sz: usize) {
        // AluRm{Xor, reg-reg}. rdx=2, rsi=6.
        let width = match sz {
            1 => Width::B8,
            2 => Width::B16,
            4 => Width::B32,
            _ => Width::B64,
        };
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Xor,
                width,
                dst: OpcodeOperand::Reg(2, width),
                src: OpcodeOperand::Reg(6, width),
            },
            &[],
        );
        if self.emit_insn(&insn) {
            return;
        }
        match sz {
            1 => self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Xor,
                crate::codegen::shared::asm_operand::Width::B8,
                2,
                6,
            )), // xor dl, sil
            2 => self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Xor,
                crate::codegen::shared::asm_operand::Width::B16,
                2,
                6,
            )), // xor dx, si
            4 => self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Xor,
                crate::codegen::shared::asm_operand::Width::B32,
                2,
                6,
            )), // xor edx, esi
            _ => self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::Xor,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        2,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        6,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            )), // xor rdx, rsi
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Abi, Arch, Os, TargetTriple};
    use crate::diagnostics::Severity;
    use crate::target::Target;

    fn x86() -> Codegen {
        Codegen::new(Target::resolve(&TargetTriple {
            arch: Arch::X86_64,
            vendor: "unknown".into(),
            os: Os::Linux,
            abi: Abi::Gnu,
            x86_bits: TargetTriple::NATIVE_BITS,
        }))
    }

    fn jump_to(target: &str) -> PendingJump {
        PendingJump {
            at: 0,
            target: target.to_string(),
            kind: JumpKind::Jmp,
            disp_offset: 1,
            next_ip: 6,
            is_push_imm: false,
        }
    }

    fn error_codes(cg: &Codegen) -> Vec<&'static str> {
        cg.diagnostics
            .iter()
            .filter(|d| d.sev == Severity::Error)
            .map(|d| d.code)
            .collect()
    }

    /// `.L` 谓词只能盖住后端自造的名字。把 `printf` / `.text` 误判成内部
    /// 标号会让 `-c` 下每一条外部跳转都变成假报的后端 bug, 比静默误编译
    /// 更糟糕 (直接卡住所有用户)。
    #[test]
    fn internal_label_predicate_covers_only_the_dot_l_namespace() {
        assert!(Codegen::is_internal_label(".L0"));
        assert!(Codegen::is_internal_label(".L42"));
        assert!(Codegen::is_internal_label(".Ll_main_retry"));
        assert!(Codegen::is_internal_label(".Lasm_local_3_1_0"));
        assert!(!Codegen::is_internal_label("printf"));
        assert!(!Codegen::is_internal_label(".text"));
        assert!(!Codegen::is_internal_label(".rodata"));
        assert!(!Codegen::is_internal_label("L0"));
    }

    /// `fresh_label` 仍是 `.L<n>` 的唯一号源: 并行分区只改 `next_label` 的起点,
    /// 不改命名格式 (否则 `.L` 谓词与 symtab 规则会两边漂移)。
    #[test]
    fn fresh_label_is_the_single_number_source() {
        let mut cg = x86();
        assert_eq!(cg.next_label, 0);
        assert_eq!(cg.fresh_label(), ".L0");
        assert_eq!(cg.fresh_label(), ".L1");
        assert_eq!(cg.next_label, 2);
    }

    /// 缺陷 B 要求 3: 指向未定义内部标号的 pending 必须当场报错。
    /// `jmp_rel32` 留下的 `0,0,0,0` 占位不回填就是「跳到下一条」。
    #[test]
    fn undefined_internal_label_in_pending_is_a_hard_error() {
        let mut cg = x86();
        cg.pending.push(jump_to(".L7"));
        cg.pending.push(jump_to(".L7")); // 同一标号两处引用
        cg.check_pending_labels_closed("f");
        assert_eq!(error_codes(&cg), vec!["E1102"], "诊断必须只出一条且不得去重失败");
        let d = &cg.diagnostics[0];
        assert!(d.msg.contains(".L7") && d.msg.contains("'f'"), "msg = {}", d.msg);
    }

    /// 已定义的内部标号与合法外部符号都是正常局面, 不得报任何错。
    /// 这一条是「不得用误报把 fail-fast 变成 fail-everything」的反向守卫。
    #[test]
    fn defined_and_external_targets_stay_silent() {
        let mut cg = x86();
        cg.label(".L7");
        cg.pending.push(jump_to(".L7"));
        cg.pending.push(jump_to("other_func"));
        cg.pending.push(jump_to("asm_defined_tag"));
        cg.check_pending_labels_closed("f");
        assert!(cg.diagnostics.is_empty(), "unexpected: {:?}", error_codes(&cg));
    }

    /// 函数收尾的闭合检查只看本函数新增的 pending 段：`pending` 是整个 TU
    /// 累积的表，若每次都从 0 扫就是 O(函数数 × 累积跳转数)。
    #[test]
    fn pending_label_check_scopes_to_the_given_range() {
        let mut cg = x86();
        cg.pending.push(jump_to(".Lfrom_previous_function"));
        let start = cg.pending.len();
        cg.check_pending_labels_closed_from("f", start);
        assert!(
            cg.diagnostics.is_empty(),
            "范围外的旧条目不得算进本函数: {:?}",
            error_codes(&cg)
        );
        cg.pending.push(jump_to(".Lnew"));
        cg.check_pending_labels_closed_from("f", start);
        assert_eq!(error_codes(&cg), vec!["E1102"]);
        assert!(cg.diagnostics[0].msg.contains(".Lnew"));
        assert!(!cg.diagnostics[0].msg.contains(".Lfrom_previous_function"));
    }

    /// `movsx r64, DWORD PTR [mem]` 与 32 位零扩展装载必须分属两类。
    ///
    /// 归成一类的后果是紧随其后的 `mov dst32, dst32`（同宽变符号那次零扩展归一）
    /// 被当自反冗余删掉 —— 「上一条已把高 32 位清零」这个前提对符号扩展装载不成
    /// 立（实测 `100000000000UL + (unsigned)v` 四档错值）。
    fn movsxd_from_r13_slot(sign: bool, dst: u8) -> Insn {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{MemOperand, Operand as O, X86_64Opcode as Op};
        Insn::new(
            Op::MovExt {
                rip_relative: false,
                sign,
                from: Width::B32,
                to: Width::B64,
                dst: O::Reg(dst, Width::B64),
                src: O::Mem(MemOperand {
                    disp: -64,
                    base: Some(13),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        )
    }

    /// `mov dst32, [r13-64]`：目的整字被写、高 32 位自动为零的那条装载。
    fn mov32_from_r13_slot(dst: u8) -> Insn {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::opcode::{MemOperand, Operand as O, X86_64Opcode as Op};
        Insn::new(
            Op::MovRm {
                rip_relative: false,
                width: Width::B32,
                dst: O::Reg(dst, Width::B32),
                src: O::Mem(MemOperand {
                    disp: -64,
                    base: Some(13),
                    index: None,
                    seg: None,
                }),
            },
            &[],
        )
    }

    #[test]
    fn sign_extending_load_is_not_classified_as_zero_extending() {
        assert_eq!(
            Codegen::classify_peep(&movsxd_from_r13_slot(true, 1)),
            PeepKind::LoadS32 { dst: 1 },
            "movsxd 必须单独成类"
        );
        assert_eq!(
            Codegen::classify_peep(&mov32_from_r13_slot(1)),
            PeepKind::LoadR32 { dst: 1 },
            "32 位装载仍是零扩展装载"
        );
    }

    /// 接上一条的发射后果: 符号扩展装载后的零扩展必须落地, 零扩展装载后的仍被削掉。
    /// 两半一起写是因为它们互为反例 —— 只测前者会把窥孔整个关掉也算通过。
    #[test]
    fn zero_extend_after_load_depends_on_the_load_sign_extension() {
        use crate::codegen::shared::asm_operand::Width;
        // 正例: movsxd 之后不得削
        let mut cg = x86();
        cg.emit_insn(&movsxd_from_r13_slot(true, 1));
        let after_load = cg.code.len();
        assert!(after_load > 0, "movsxd 本身必须发出");
        cg.emit_insn(&Insn::mov_rm_reg(Width::B32, 1, 1));
        assert!(
            cg.code.len() > after_load,
            "movsxd 之后的 mov ecx,ecx 被当自反冗余删掉了（同宽 cast 归一丢失）"
        );
        // 反例: 零扩展装载之后就该削（高 32 位已为零）
        let mut cg = x86();
        cg.emit_insn(&mov32_from_r13_slot(1));
        let after_load = cg.code.len();
        assert!(after_load > 0, "mov dst32,[mem] 本身必须发出");
        cg.emit_insn(&Insn::mov_rm_reg(Width::B32, 1, 1));
        assert_eq!(
            cg.code.len(),
            after_load,
            "零扩展装载后的自反 mov 仍应被削 —— 这条窥孔本身不能关"
        );
    }

    // 体量交换：非负 imm32 走 5 字节短形

    /// 短形只能换**非负**立即数。三条必须同时成立：只测正例会漏掉「负数也被
    /// 零扩展」这种真错 —— 那是改值而不是改体量。钉的是默认档（`cargo test`
    /// 时不要带 `DCC_IMM32_SHORT_MOV=0`，带了就该看到正例变红，那正是旋钮的量尺）。
    #[test]
    fn imm32_short_mov_only_replaces_non_negative_immediates() {
        // 每条形起一个新发射器：不拿 `code.clear()` 绕开偏移记账（同族用例同一写法）。
        let one = |reg: u8, v: i128| {
            let mut cg = x86();
            cg.mov_imm(reg, v);
            cg.code
        };
        assert_eq!(one(0, 5), vec![0xB8, 0x05, 0x00, 0x00, 0x00], "rax: 5 字节 B8 id");
        assert_eq!(one(8, 1), vec![0x41, 0xB8, 0x01, 0x00, 0x00, 0x00], "r8: 带 REX.B 的 6 字节");
        assert_eq!(one(0, i32::MAX as i128).len(), 5, "i32::MAX 仍是短形（非负边界）");
        assert_eq!(
            one(0, -1),
            vec![0x48, 0xC7, 0xC0, 0xFF, 0xFF, 0xFF, 0xFF],
            "负立即数必须仍走 REX.W C7 /0 符号扩展：换成 32 位形会把高 32 位写成零"
        );
        assert_eq!(one(0, i32::MAX as i128 + 1).len(), 10, "超出 i32 范围仍是 movabs");
    }

    /// 反瞎守卫：死写回删的形态识别必须认得新短形。不补这一臂就是点名的
    /// 那个坑：体量省下来的会因回删变瞎而长回去。
    #[test]
    fn peep_recognizes_the_short_imm32_mov_forms() {
        for (bytes, want) in [
            (vec![0xB8u8, 0x05, 0x00, 0x00, 0x00], 0u8),
            (vec![0xBBu8, 0x05, 0x00, 0x00, 0x00], 3),
            (vec![0x41u8, 0xB8, 0x05, 0x00, 0x00, 0x00], 8),
            (vec![0x41u8, 0xBB, 0x05, 0x00, 0x00, 0x00], 11),
        ] {
            assert_eq!(
                Codegen::classify_peep(&Insn::raw(&bytes)),
                PeepKind::MovImm { dst: want },
                "字节形 {bytes:02x?} 应读成 MovImm{{dst:{want}}}"
            );
        }
    }

    /// 接上两条的发射后果：两条连续写同一个号的短形，前一条是死写，必须仍被削掉。
    #[test]
    fn dead_short_imm_write_before_a_full_overwrite_is_still_eliminated() {
        let mut cg = x86();
        cg.mov_imm(3, 5);
        cg.mov_imm(3, 7);
        assert_eq!(
            cg.code.len(),
            5,
            "死写回删对新短形失效了（两条都留着 = 回删变瞎）: {:02x?}",
            cg.code
        );
    }
    #[test]
    fn rsp_mentioned_as_register_is_not_a_memory_base() {
        // 基址位（`(%rsp)` / `-4(%rsp)` / `4096(%rsp)`）⇒ 不动栈指针，不弃账。
        for neutral in [
            "lock addl $0,-4(%rsp)",
            "movq %rax,(%rsp)",
            "lea 4096(%rsp), %rcx",
        ] {
            assert!(!Codegen::mentions_rsp_not_as_base(neutral), "基址位被误判成写 rsp: {neutral}");
        }
        // 反向对照：rsp 自己当操作数（可能被写）必须抓到。
        for writing in [
            "mov %rax, %rsp",
            "lea %rsp, %rcx",
            "add %rsp, %rax",
            "mov %esp, %eax",
        ] {
            assert!(
                Codegen::mentions_rsp_not_as_base(writing),
                "rsp 被当成寄存器却没抓到: {writing}"
            );
        }
        assert!(!Codegen::mentions_rsp_not_as_base("nop; nop"));
    }
}
