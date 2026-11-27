// src/codegen/x86_16/insn.rs —— code16 指令编码。
//
// 编码器只接受三种操作数宽度：B8 / B16 / B32（**没有 B64**）；地址只有 A16 / A32。
// 前缀策略（方案 §6.3）：
//   * 32 位操作（C 的 int/指针/long）      → 0x66
//   * 32 位地址（ebp/esp 基址、SIB、绝对） → 0x67
//   * 16 位操作（short、movw、stosw）      → 无
//   * 段覆盖 %fs/%gs/%ds/%es               → 段前缀
//   * REX                                   → **禁止**（16 位下 0x40–0x4F 是 INC/DEC）
//
// 寻址宽度的选择（`a16_ok`）：
//   * `EBP` 基址 + `disp` 落在 16 位范围 → **A16**（`[bp+disp8]`），不发 0x67，
//     访存指令省 1 字节（`66 8b 45 f8` vs `67 66 8b 45 f8`）。
//     setup 代码整体运行在 <64K 的段内偏移空间里（`setup.ld` 断言 `_end <= 0x8000`，
//     栈也在这个段内），所以 bp 的高位截断是安全的。
//   * 其余基址（`EAX`/`ECX`/`EDX`/`EBX`/`ESI`/`EDI`）没有可证明的 <64K 不变量
//     （指针可能指向 `0xb8000` 之类的高位地址）→ A32 + 0x67，与 gcc `-m16` 一致。

use super::Codegen;

pub const EAX: u8 = 0;
pub const ECX: u8 = 1;
pub const EDX: u8 = 2;
pub const EBX: u8 = 3;
pub const ESP: u8 = 4;
pub const EBP: u8 = 5;
pub const ESI: u8 = 6;
pub const EDI: u8 = 7;

/// `base + disp` 能否用 A16（16 位寻址）表达。
///
/// 只有栈帧（`EBP`）参与：`[bp+disp]` 与 `[ebp+disp]` 指向同一字节，因为 setup
/// 的栈就落在 `_end <= 0x8000` 的段内镜像里（`setup.ld` 断言）。指针值不可靠：
/// 它可能是段外/高端地址（`0xb8000` 之类），把 `EBX` 也走 A16 会把高 16 位
/// 截掉，所以寄存器基址一律用 A32（与 gcc `-m16` 一致，它也只在栈帧上不用 0x67）。
fn a16_ok(base: u8, disp: i32) -> bool {
    base == EBP && (-32768..=32767).contains(&disp)
}

pub const SEG_ES: u8 = 0;
pub const SEG_CS: u8 = 1;
pub const SEG_SS: u8 = 2;
pub const SEG_DS: u8 = 3;
pub const SEG_FS: u8 = 4;
pub const SEG_GS: u8 = 5;

pub fn seg_prefix(seg: u8) -> u8 {
    match seg {
        SEG_ES => 0x26,
        SEG_CS => 0x2e,
        SEG_SS => 0x36,
        SEG_DS => 0x3e,
        SEG_FS => 0x64,
        SEG_GS => 0x65,
        _ => 0x64,
    }
}

impl Codegen {
    pub fn u8b(&mut self, b: u8) {
        self.code.push(b);
        self.prof_bytes(1);
    }
    pub fn u16b(&mut self, v: u16) {
        self.code.extend_from_slice(&v.to_le_bytes());
        self.prof_bytes(2);
    }
    pub fn u32b(&mut self, v: u32) {
        self.code.extend_from_slice(&v.to_le_bytes());
        self.prof_bytes(4);
    }
    pub fn pos(&self) -> usize {
        self.code.len()
    }

    fn prefixes(&mut self, op32: bool, addr32: bool, seg: Option<u8>) {
        self.prof_insn();
        if let Some(s) = seg {
            self.u8b(seg_prefix(s));
        }
        if addr32 {
            self.u8b(0x67);
        }
        if op32 {
            self.u8b(0x66);
        }
    }

    /// 输出内存操作数的前缀（段覆盖 + 0x67 + 0x66），地址宽度由 `a16_ok` 决定。
    fn mem_pref(&mut self, op32: bool, seg: Option<u8>, base: u8, disp: i32) {
        self.prefixes(op32, !a16_ok(base, disp), seg);
    }

    /// `EBP`/`EBX` 基址 + 16 位可达位移可以用 A16（省掉 0x67、位移更短）。
    ///
    /// A16 下 `mod=00 rm=110` 是绝对 disp16，所以 bp 基址必须带位移字节；
    /// `[si]`/`[di]` 没有 disp8 形态，不参与这里的优化。
    fn modrm_mem(&mut self, reg: u8, base: u8, disp: i32) {
        debug_assert!(base <= EDI);
        if a16_ok(base, disp) {
            let (mod_bits, disp_bytes): (u8, u8) = if disp == 0 && base != EBP {
                (0, 0)
            } else if (-128..=127).contains(&disp) {
                (1, 1)
            } else {
                (2, 2)
            };
            let rm = if base == EBP { 6 } else { 7 };
            self.u8b((mod_bits << 6) | ((reg & 7) << 3) | rm);
            match disp_bytes {
                1 => self.u8b(disp as i8 as u8),
                2 => self.u16b(disp as u16),
                _ => {},
            }
            return;
        }
        let (mod_bits, disp_bytes): (u8, u8) = if disp == 0 && base != EBP {
            (0, 0)
        } else if (-128..=127).contains(&disp) {
            (1, 1)
        } else {
            (2, 4)
        };
        let mut sib = None;
        let rm = if base == ESP { 4 } else { base };
        if base == ESP {
            // SIB：scale=0 index=none(100) base=esp(100)
            sib = Some(0x24u8);
        }
        self.u8b((mod_bits << 6) | ((reg & 7) << 3) | rm);
        if let Some(s) = sib {
            self.u8b(s);
        }
        match disp_bytes {
            1 => self.u8b(disp as i8 as u8),
            4 => self.u32b(disp as u32),
            _ => {},
        }
    }

    /// `[base+index<<scale+disp]` 的 ModRM/SIB/disp（A32，`index != ESP`）。
    fn modrm_sib(&mut self, reg: u8, base: u8, index: u8, scale_log: u8, disp: i32) {
        debug_assert!(index != ESP, "ESP 在 SIB 里表示「无 index」");
        let (mod_bits, disp_bytes): (u8, u8) = if disp == 0 && base != EBP {
            (0, 0)
        } else if (-128..=127).contains(&disp) {
            (1, 1)
        } else {
            (2, 4)
        };
        self.u8b((mod_bits << 6) | ((reg & 7) << 3) | 4);
        self.u8b(((scale_log & 3) << 6) | ((index & 7) << 3) | (base & 7));
        match disp_bytes {
            1 => self.u8b(disp as i8 as u8),
            4 => self.u32b(disp as u32),
            _ => {},
        }
    }

    /// `op r/m32, r32`（reg 字段是寄存器）。
    pub fn alu_rm_r(&mut self, op: u8, rm: u8, reg: u8) {
        self.prefixes(true, false, None);
        self.u8b(op);
        self.u8b(0xc0 | ((reg & 7) << 3) | (rm & 7));
    }

    /// `op r32, imm`（0x81 /digit imm32；0x83 /digit imm8 符号扩展）。
    pub fn alu_r_imm(&mut self, op_imm: u8, digit: u8, reg: u8, imm: i32) {
        self.prefixes(true, false, None);
        if (-128..=127).contains(&imm) {
            self.u8b(0x83);
            self.u8b(0xc0 | ((digit & 7) << 3) | (reg & 7));
            self.u8b(imm as i8 as u8);
        } else {
            self.u8b(op_imm);
            self.u8b(0xc0 | ((digit & 7) << 3) | (reg & 7));
            self.u32b(imm as u32);
        }
    }

    // ===== 栈 =====
    /// `pushl %r` → `66 50+r`。
    pub fn push32(&mut self, r: u8) {
        self.u8b(0x66);
        self.u8b(0x50 + (r & 7));
    }
    /// `popl %r` → `66 58+r`。
    pub fn pop32(&mut self, r: u8) {
        self.u8b(0x66);
        self.u8b(0x58 + (r & 7));
    }

    // ===== mov =====
    /// `movl $imm, %r` → `66 B8+r imm32`；**零**用 `xor %r,%r`（`66 31 C0+r*9`）。
    ///
    /// 尺寸动机：setup 段受 `setup.ld` 的 `_end <= 0x8000` 约束，`mov $0,%eax`
    /// 是 6 字节而 `xor %eax,%eax` 是 2 字节；实测 24 个 setup 对象里有 250 处
    /// 置零（其中紧跟 `jcc/setcc` 的 0 处、紧跟 `jmp` 的 26 处 —— `jmp` 不读标志），
    /// 发射器里也不存在「`cmp` 之后靠 `mov` 保留标志」的形态，所以用 `xor` 安全。
    pub fn mov_r32_imm(&mut self, r: u8, imm: i32) {
        if imm == 0 {
            self.xor_rr(r, r);
            return;
        }
        self.u8b(0x66);
        self.u8b(0xb8 + (r & 7));
        self.u32b(imm as u32);
    }
    /// `movl $imm, %r`，32 位立即数字段留 0 并登记 R_386_32（加数 = addend）。
    pub fn mov_r32_sym(&mut self, r: u8, sym_index: u32, addend: i32) {
        self.u8b(0x66);
        self.u8b(0xb8 + (r & 7));
        let here = self.code.len();
        self.u32b(addend as u32);
        self.add_reloc(here as u64, sym_index, crate::codegen::shared::elf::R_386_32);
    }
    /// `movw $imm16, %r` → `B8+r imm16`（默认操作数 16，无 0x66）。
    pub fn mov_r16_imm(&mut self, r: u8, imm: u16) {
        self.u8b(0xb8 + (r & 7));
        self.u16b(imm);
    }
    /// `movl %src, %dst` → `66 89 /r`。
    pub fn mov_rr32(&mut self, dst: u8, src: u8) {
        self.u8b(0x66);
        self.u8b(0x89);
        self.u8b(0xc0 | ((src & 7) << 3) | (dst & 7));
    }
    /// `movl %r, disp(%base)`（A32）。
    pub fn mov_mem_r32(&mut self, base: u8, disp: i32, src: u8) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x89);
        self.modrm_mem(src, base, disp);
    }
    /// `movl disp(%base), %r`（A32）。
    pub fn mov_r32_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x8b);
        self.modrm_mem(dst, base, disp);
    }
    /// `movb %r8, disp(%base)`（8 位存储）。
    pub fn mov_mem_r8(&mut self, base: u8, disp: i32, src: u8) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0x88);
        self.modrm_mem(src, base, disp);
    }
    /// `movw %r16, disp(%base)`（16 位存储）。
    pub fn mov_mem_r16(&mut self, base: u8, disp: i32, src: u8) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0x89);
        self.modrm_mem(src, base, disp);
    }
    /// `movb disp(%base), %al`（8 位装载，无扩展）。
    pub fn mov_r8_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0x8a);
        self.modrm_mem(dst, base, disp);
    }
    /// `movw disp(%base), %r16`。
    pub fn mov_r16_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0x8b);
        self.modrm_mem(dst, base, disp);
    }

    // ===== 扩展装载 =====
    /// `movzbl disp(%base), %r32` → `67 66 0F B6 /r`。
    pub fn movzbl_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xb6);
        self.modrm_mem(dst, base, disp);
    }
    pub fn movsbl_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xbe);
        self.modrm_mem(dst, base, disp);
    }
    pub fn movzwl_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xb7);
        self.modrm_mem(dst, base, disp);
    }
    pub fn movswl_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xbf);
        self.modrm_mem(dst, base, disp);
    }

    /// `movzbl %al, %eax`（在寄存器内扩展）。
    pub fn movzbl_al(&mut self) {
        self.u8b(0x66);
        self.u8b(0x0f);
        self.u8b(0xb6);
        self.u8b(0xc0);
    }
    pub fn movsbl_al(&mut self) {
        self.u8b(0x66);
        self.u8b(0x0f);
        self.u8b(0xbe);
        self.u8b(0xc0);
    }
    pub fn movzwl_ax(&mut self) {
        self.u8b(0x66);
        self.u8b(0x0f);
        self.u8b(0xb7);
        self.u8b(0xc0);
    }
    pub fn movswl_ax(&mut self) {
        self.u8b(0x66);
        self.u8b(0x0f);
        self.u8b(0xbf);
        self.u8b(0xc0);
    }

    /// `leal disp(%base), %r`。
    pub fn lea_r_mem(&mut self, dst: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x8d);
        self.modrm_mem(dst, base, disp);
    }

    // ===== ALU =====
    pub fn add_rr(&mut self, dst: u8, src: u8) {
        self.alu_rm_r(0x01, dst, src);
    }
    pub fn sub_rr(&mut self, dst: u8, src: u8) {
        self.alu_rm_r(0x29, dst, src);
    }
    pub fn and_rr(&mut self, dst: u8, src: u8) {
        self.alu_rm_r(0x21, dst, src);
    }
    pub fn or_rr(&mut self, dst: u8, src: u8) {
        self.alu_rm_r(0x09, dst, src);
    }
    pub fn xor_rr(&mut self, dst: u8, src: u8) {
        self.alu_rm_r(0x31, dst, src);
    }
    pub fn cmp_rr(&mut self, lhs: u8, rhs: u8) {
        // cmpl rhs, lhs → flags = lhs - rhs
        self.prefixes(true, false, None);
        self.u8b(0x39);
        self.u8b(0xc0 | ((rhs & 7) << 3) | (lhs & 7));
    }
    pub fn test_rr(&mut self, a: u8, b: u8) {
        self.prefixes(true, false, None);
        self.u8b(0x85);
        self.u8b(0xc0 | ((b & 7) << 3) | (a & 7));
    }
    pub fn neg_r(&mut self, r: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xf7);
        self.u8b(0xd8 | (r & 7));
    }
    pub fn not_r(&mut self, r: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xf7);
        self.u8b(0xd0 | (r & 7));
    }
    /// `inc r/m32` → `66 FF /0`（不使用 0x40+r：16 位下 0x40 是 INC，前缀语义靠 0x66）。
    pub fn inc_r(&mut self, r: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xff);
        self.u8b(0xc0 | (r & 7));
    }
    pub fn dec_r(&mut self, r: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xff);
        self.u8b(0xc8 | (r & 7));
    }
    /// `imul r/m32, r32` → `66 0F AF /r`（dst = dst * src）。
    pub fn imul_rr(&mut self, dst: u8, src: u8) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xaf);
        self.u8b(0xc0 | ((dst & 7) << 3) | (src & 7));
    }
    /// `cdq` → `66 99`。
    pub fn cdq(&mut self) {
        self.u8b(0x66);
        self.u8b(0x99);
    }
    /// `idiv %ecx` → `66 F7 /7`。
    pub fn idiv_r(&mut self, r: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xf7);
        self.u8b(0xf8 | (r & 7));
    }
    /// `div %ecx` → `66 F7 /6`。
    pub fn div_r(&mut self, r: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xf7);
        self.u8b(0xf0 | (r & 7));
    }
    /// `xor %edx, %edx`。
    pub fn xor_edx_edx(&mut self) {
        self.xor_rr(EDX, EDX);
    }
    /// `shift %cl, %eax` → `66 D3 /digit`（目标固定 EAX）。
    ///
    /// 旧实现对 `/digit` 与 `rm` 的位域用反了（`0xe0 | digit` 把 rm 写成 4=ESP），
    /// 所有 `1<<N` 形态的常量移位都变成 `shl %cl,%esp`。这里改成正规形态。
    pub fn shift_cl(&mut self, digit: u8) {
        self.shift_r_cl(EAX, digit);
    }
    /// `shift r/m32, imm8` → `66 C1 /digit ib`。
    pub fn shift_imm(&mut self, reg: u8, digit: u8, imm: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xc1);
        self.u8b(0xc0 | ((digit & 7) << 3) | (reg & 7));
        self.u8b(imm);
    }
    /// `shift r/m32, imm8`（内存形态）→ `67 66 C1 /digit ib`。
    pub fn shift_mem_imm(&mut self, digit: u8, base: u8, disp: i32, imm: u8) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0xc1);
        self.modrm_mem(digit, base, disp);
        self.u8b(imm);
    }
    /// `shift r/m32, imm8`（绝对寻址）。
    pub fn shift_abs_imm(&mut self, digit: u8, sym: u32, addend: i32, imm: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xc1);
        self.modrm_abs(digit, sym, addend);
        self.u8b(imm);
    }
    /// `adc r/m32, r32` → `66 11 /r`。
    pub fn adc_rr(&mut self, dst: u8, src: u8) {
        self.alu_rm_r(0x11, dst, src);
    }
    /// `sbb r/m32, r32` → `66 19 /r`。
    pub fn sbb_rr(&mut self, dst: u8, src: u8) {
        self.alu_rm_r(0x19, dst, src);
    }
    /// `add r32, imm`（0x81 /0 或 0x83 /0）。
    pub fn add_r_imm(&mut self, r: u8, imm: i32) {
        self.alu_r_imm(0x81, 0, r, imm);
    }
    /// `sub r32, imm`（0x81 /5）。
    pub fn sub_r_imm(&mut self, r: u8, imm: i32) {
        self.alu_r_imm(0x81, 5, r, imm);
    }
    /// `cmp r32, imm`（0x81 /7）。
    pub fn cmp_r_imm(&mut self, r: u8, imm: i32) {
        self.alu_r_imm(0x81, 7, r, imm);
    }
    /// `adc r32, imm`（0x83 /2）。
    pub fn adc_r_imm(&mut self, r: u8, imm: i32) {
        self.alu_r_imm(0x81, 2, r, imm);
    }
    /// `imul r32, r/m32, imm32` → `66 69 /r imm32`。
    pub fn imul_r_imm(&mut self, r: u8, imm: i32) {
        self.prefixes(true, false, None);
        self.u8b(0x69);
        self.u8b(0xc0 | ((r & 7) << 3) | (r & 7));
        self.u32b(imm as u32);
    }
    /// `shld r/m32, r32, cl` → `66 0F A5 /r`。
    pub fn shld_cl(&mut self, dst: u8, src: u8) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xa5);
        self.u8b(0xc0 | ((src & 7) << 3) | (dst & 7));
    }
    /// `shrd r/m32, r32, cl` → `66 0F AD /r`。
    pub fn shrd_cl(&mut self, dst: u8, src: u8) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xad);
        self.u8b(0xc0 | ((src & 7) << 3) | (dst & 7));
    }
    /// `mul r32` → `66 F7 /4`。
    pub fn mul_r(&mut self, r: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xf7);
        self.u8b(0xe0 | (r & 7));
    }
    /// `movl $imm, disp(%base)` → `67 66 C7 /0 imm32`。
    pub fn mov_mem_imm32(&mut self, base: u8, disp: i32, imm: u32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0xc7);
        self.modrm_mem(0, base, disp);
        self.u32b(imm);
    }

    /// `movw $imm16, disp(%base)` → `67 C7 /0 imm16`。
    pub fn mov_mem_imm16(&mut self, base: u8, disp: i32, imm: u16) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0xc7);
        self.modrm_mem(0, base, disp);
        self.u16b(imm);
    }

    /// `movb $imm8, disp(%base)` → `67 C6 /0 ib`。
    pub fn mov_mem_imm8(&mut self, base: u8, disp: i32, imm: u8) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0xc6);
        self.modrm_mem(0, base, disp);
        self.u8b(imm);
    }

    /// `inc r/m32`（内存形态）→ `67 66 FF /0`。
    pub fn inc_mem32(&mut self, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0xff);
        self.modrm_mem(0, base, disp);
    }
    /// `dec r/m32`（内存形态）→ `67 66 FF /1`。
    pub fn dec_mem32(&mut self, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0xff);
        self.modrm_mem(1, base, disp);
    }

    // ===== 带下标的访存（A32 + SIB）=====
    //
    // `a[i]`、`p->f[i]` 这类形状用 `disp(%base,%index,2^scale)` 一条指令完成
    // 「基址 + 下标*元素大小 + 字段位移」。旧实现是 lea/push/imul/pop/add 五条
    // （实测 `p[i]` 的地址计算 22 字节），SIB 把整条访存压到 5–6 字节。
    //
    // A16 的 SIB 只有 `[bx+si]`/`[bx+di]` 且无比例因子，故下标形态统一 A32。

    /// `movl %src, disp(%base,%index,2^scale)` → `67 66 89 /r`。
    pub fn mov_sib_r32(&mut self, base: u8, index: u8, scale: u8, disp: i32, src: u8) {
        self.prefixes(true, true, None);
        self.u8b(0x89);
        self.modrm_sib(src, base, index, scale, disp);
    }
    /// `movl disp(%base,%index,2^scale), %dst` → `67 66 8b /r`。
    pub fn mov_r32_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(0x8b);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    pub fn mov_sib_r16(&mut self, base: u8, index: u8, scale: u8, disp: i32, src: u8) {
        self.prefixes(false, true, None);
        self.u8b(0x89);
        self.modrm_sib(src, base, index, scale, disp);
    }
    pub fn mov_r16_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(false, true, None);
        self.u8b(0x8b);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    pub fn mov_sib_r8(&mut self, base: u8, index: u8, scale: u8, disp: i32, src: u8) {
        self.prefixes(false, true, None);
        self.u8b(0x88);
        self.modrm_sib(src, base, index, scale, disp);
    }
    pub fn mov_r8_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(false, true, None);
        self.u8b(0x8a);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    pub fn movzbl_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(0x0f);
        self.u8b(0xb6);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    pub fn movsbl_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(0x0f);
        self.u8b(0xbe);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    pub fn movzwl_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(0x0f);
        self.u8b(0xb7);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    pub fn movswl_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(0x0f);
        self.u8b(0xbf);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    pub fn mov_sib_imm32(&mut self, base: u8, index: u8, scale: u8, disp: i32, imm: u32) {
        self.prefixes(true, true, None);
        self.u8b(0xc7);
        self.modrm_sib(0, base, index, scale, disp);
        self.u32b(imm);
    }
    pub fn mov_sib_imm16(&mut self, base: u8, index: u8, scale: u8, disp: i32, imm: u16) {
        self.prefixes(false, true, None);
        self.u8b(0xc7);
        self.modrm_sib(0, base, index, scale, disp);
        self.u16b(imm);
    }
    pub fn mov_sib_imm8(&mut self, base: u8, index: u8, scale: u8, disp: i32, imm: u8) {
        self.prefixes(false, true, None);
        self.u8b(0xc6);
        self.modrm_sib(0, base, index, scale, disp);
        self.u8b(imm);
    }
    /// `op r32, [base+index*scale+disp]`（`op` 为 0x03/0x0b/0x23/0x2b/0x33/0x3b）。
    pub fn alu_r_sib(&mut self, op: u8, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(op);
        self.modrm_sib(dst, base, index, scale, disp);
    }
    /// `op [base+index*scale+disp], r32`（`op` 为 0x01/0x09/0x21/0x29/0x31/0x39）。
    pub fn alu_sib_r(&mut self, op: u8, src: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(op);
        self.modrm_sib(src, base, index, scale, disp);
    }
    /// `op [base+index*scale+disp], imm`。
    pub fn alu_sib_imm32(
        &mut self,
        op_imm: u8,
        digit: u8,
        base: u8,
        index: u8,
        scale: u8,
        disp: i32,
        imm: i32,
    ) {
        self.prefixes(true, true, None);
        if (-128..=127).contains(&imm) {
            self.u8b(0x83);
            self.modrm_sib(digit, base, index, scale, disp);
            self.u8b(imm as i8 as u8);
        } else {
            self.u8b(op_imm);
            self.modrm_sib(digit, base, index, scale, disp);
            self.u32b(imm as u32);
        }
    }
    pub fn shift_sib_imm(&mut self, digit: u8, base: u8, index: u8, scale: u8, disp: i32, imm: u8) {
        self.prefixes(true, true, None);
        self.u8b(0xc1);
        self.modrm_sib(digit, base, index, scale, disp);
        self.u8b(imm);
    }
    pub fn lea_sib(&mut self, dst: u8, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(0x8d);
        self.modrm_sib(dst, base, index, scale, disp);
    }

    // ===== 绝对寻址（A16 disp16 + R_386_16）=====
    ///
    /// `mod=00 rm=110` 在 A16 下是 disp16 绝对地址（`66 8B 06 xx xx`），比 A32
    /// 形态（`67 66 8B 05 xx xx xx xx`）每条省 3 字节：A16 本身不占 0x67、位移
    /// 只 2 字节。setup 镜像被 `setup.ld` 断言在 32KB 内（`_end <= 0x8000`），
    /// 所有全局符号的段内偏移都 < 0x8000，16 位绝对地址足够，重定位用
    /// `R_386_16`（链接器按 16 位截断，越界会报错而不是静默截断）。
    fn modrm_abs(&mut self, reg: u8, sym: u32, addend: i32) {
        self.u8b(((reg & 7) << 3) | 0x06);
        let here = self.code.len();
        self.u16b(addend as u16);
        self.add_reloc(here as u64, sym, crate::codegen::shared::elf::R_386_16);
    }

    pub fn mov_r32_abs(&mut self, dst: u8, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(0x8b);
        self.modrm_abs(dst, sym, addend);
    }
    pub fn mov_abs_r32(&mut self, sym: u32, addend: i32, src: u8) {
        self.prefixes(true, false, None);
        self.u8b(0x89);
        self.modrm_abs(src, sym, addend);
    }
    /// `movl $imm, sym+addend` → `67 66 C7 /0 disp32 imm32`。
    pub fn mov_abs_imm32(&mut self, sym: u32, addend: i32, imm: u32) {
        self.prefixes(true, false, None);
        self.u8b(0xc7);
        self.modrm_abs(0, sym, addend);
        self.u32b(imm);
    }
    /// `movw $imm16, sym+addend` → `67 C7 /0 disp32 imm16`。
    pub fn mov_abs_imm16(&mut self, sym: u32, addend: i32, imm: u16) {
        self.prefixes(false, false, None);
        self.u8b(0xc7);
        self.modrm_abs(0, sym, addend);
        self.u16b(imm);
    }
    /// `movb $imm8, sym+addend` → `67 C6 /0 disp32 imm8`。
    pub fn mov_abs_imm8(&mut self, sym: u32, addend: i32, imm: u8) {
        self.prefixes(false, false, None);
        self.u8b(0xc6);
        self.modrm_abs(0, sym, addend);
        self.u8b(imm);
    }
    pub fn mov_abs_r16(&mut self, sym: u32, addend: i32, src: u8) {
        self.prefixes(false, false, None);
        self.u8b(0x89);
        self.modrm_abs(src, sym, addend);
    }
    pub fn mov_abs_r8(&mut self, sym: u32, addend: i32, src: u8) {
        self.prefixes(false, false, None);
        self.u8b(0x88);
        self.modrm_abs(src, sym, addend);
    }
    pub fn movzbl_abs(&mut self, dst: u8, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xb6);
        self.modrm_abs(dst, sym, addend);
    }
    pub fn movsbl_abs(&mut self, dst: u8, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xbe);
        self.modrm_abs(dst, sym, addend);
    }
    pub fn movzwl_abs(&mut self, dst: u8, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xb7);
        self.modrm_abs(dst, sym, addend);
    }
    pub fn movswl_abs(&mut self, dst: u8, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xbf);
        self.modrm_abs(dst, sym, addend);
    }

    /// `op r32, r/m32`（`op` 是 0x03/0x0b/0x23/0x2b/0x33/0x3b）。
    pub fn alu_r_mem(&mut self, op: u8, dst: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(op);
        self.modrm_mem(dst, base, disp);
    }
    /// `op r32, [abs]`（同上的 `op`，绝对寻址）。
    pub fn alu_r_abs(&mut self, op: u8, dst: u8, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(op);
        self.modrm_abs(dst, sym, addend);
    }
    /// `op r/m32, imm`（0x81 /digit、0x83 /digit 符号扩展）。
    pub fn alu_mem_imm32(&mut self, op_imm: u8, digit: u8, base: u8, disp: i32, imm: i32) {
        self.mem_pref(true, None, base, disp);
        if (-128..=127).contains(&imm) {
            self.u8b(0x83);
            self.modrm_mem(digit, base, disp);
            self.u8b(imm as i8 as u8);
        } else {
            self.u8b(op_imm);
            self.modrm_mem(digit, base, disp);
            self.u32b(imm as u32);
        }
    }

    /// `op r/m32, r32`（内存形态，`op` 为 0x01/0x09/0x21/0x29/0x31/0x39）。
    pub fn alu_rm_mem(&mut self, op: u8, reg: u8, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(op);
        self.modrm_mem(reg, base, disp);
    }

    /// `op r/m32, r32`（绝对寻址）。
    pub fn alu_rm_abs(&mut self, op: u8, reg: u8, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(op);
        self.modrm_abs(reg, sym, addend);
    }

    /// `op r/m32, imm`（绝对寻址）。
    pub fn alu_abs_imm32(&mut self, op_imm: u8, digit: u8, sym: u32, addend: i32, imm: i32) {
        self.prefixes(true, false, None);
        if (-128..=127).contains(&imm) {
            self.u8b(0x83);
            self.modrm_abs(digit, sym, addend);
            self.u8b(imm as i8 as u8);
        } else {
            self.u8b(op_imm);
            self.modrm_abs(digit, sym, addend);
            self.u32b(imm as u32);
        }
    }

    /// `pushl $imm` → `66 6A ib` / `66 68 id`。
    pub fn push32_imm(&mut self, imm: i32) {
        self.u8b(0x66);
        if (-128..=127).contains(&imm) {
            self.u8b(0x6a);
            self.u8b(imm as i8 as u8);
        } else {
            self.u8b(0x68);
            self.u32b(imm as u32);
        }
    }

    /// `shift r/m32, %cl` → `66 D3 /digit`。
    pub fn shift_r_cl(&mut self, reg: u8, digit: u8) {
        self.prefixes(true, false, None);
        self.u8b(0xd3);
        self.u8b(0xc0 | ((digit & 7) << 3) | (reg & 7));
    }
    /// `mul r/m32` → `66 F7 /4`（EDX:EAX = EAX * operand）。
    pub fn mul_mem32(&mut self, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0xf7);
        self.modrm_mem(4, base, disp);
    }
    /// `div r/m32` → `66 F7 /6`。
    pub fn div_mem32(&mut self, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0xf7);
        self.modrm_mem(6, base, disp);
    }
    // ===== 控制流 =====
    pub fn ret(&mut self) {
        self.u8b(0x66);
        self.u8b(0xc3);
    }
    pub fn leave(&mut self) {
        self.u8b(0x66);
        self.u8b(0xc9);
    }
    /// `movl %esp, %ebp` → `66 89 e5`。
    pub fn mov_esp_ebp(&mut self) {
        self.mov_rr32(EBP, ESP);
    }
    /// `subl $imm, %esp` → `66 81 EC imm32`。
    /// `sub $imm,%esp`：只有 0 不发，`imm <= 127` 用 `83 /5 imm8`（4 字节），
    /// 否则 `81 /5 imm32`（7 字节）。
    ///
    /// 每条序言都有一条，24 个 setup 对象里 209 个函数 —— 3 字节 × 209 是白捡的。
    pub fn sub_esp_imm(&mut self, imm: u32) {
        if imm == 0 {
            return;
        }
        self.u8b(0x66);
        if imm <= 127 {
            self.u8b(0x83);
            self.u8b(0xec);
            self.u8b(imm as u8);
        } else {
            self.u8b(0x81);
            self.u8b(0xec);
            self.u32b(imm);
        }
    }
    /// `jmp rel32` → `66 E9 rel32`（A16 默认下用操作数宽度 32 的 near jmp）。
    pub fn jmp_label(&mut self, label: u32) {
        self.u8b(0x66);
        self.u8b(0xe9);
        let here = self.code.len();
        self.u32b(0);
        self.record_fixup(here, label, 0);
    }
    /// `jcc rel32` → `66 0F 8x rel32`。
    pub fn jcc_label(&mut self, cc: u8, label: u32) {
        self.u8b(0x66);
        self.u8b(0x0f);
        self.u8b(0x80 | (cc & 0x0f));
        let here = self.code.len();
        self.u32b(0);
        self.record_fixup(here, label, 0x10 | (cc & 0x0f));
    }
    /// `setcc %al` → `0F 9x C0`。
    pub fn setcc_al(&mut self, cc: u8) {
        self.u8b(0x0f);
        self.u8b(0x90 | (cc & 0x0f));
        self.u8b(0xc0);
    }

    /// `call rel32`（字段写 -4 + R_386_PC32）。
    pub fn call_sym(&mut self, sym_index: u32) {
        self.u8b(0x66);
        self.u8b(0xe8);
        let here = self.code.len();
        self.u32b(0xffff_fffc);
        self.add_reloc(here as u64, sym_index, crate::codegen::shared::elf::R_386_PC32);
    }
    /// `call *%r` → `66 FF /2`。
    pub fn call_r(&mut self, r: u8) {
        self.u8b(0x66);
        self.u8b(0xff);
        self.u8b(0xd0 | (r & 7));
    }
    /// `call *disp(%base)` → `66 FF /2`（A16 可达时省 0x67）。
    ///
    /// 尺寸动机：`outb`/`inb` 在 `arch/x86/boot/io.h` 里被重定向成
    /// `pio_ops.f_outb(...)`，也就是「全局结构体里的函数指针」。旧形态是
    /// `mov pio_ops+4,%eax; mov %eax,%ebx; call *%ebx`（11B）外加实参寄存器的
    /// push/pop 保护（8B）；直接发 `call *pio_ops+4`（5B）既短又不碰任何通用
    /// 寄存器，保护也不需要了。
    pub fn call_mem(&mut self, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0xff);
        self.modrm_mem(2, base, disp);
    }
    /// `call *sym+addend` → `66 FF /2` + A16 disp16（`R_386_16`）。
    pub fn call_abs(&mut self, sym: u32, addend: i32) {
        self.prefixes(true, false, None);
        self.u8b(0xff);
        self.modrm_abs(2, sym, addend);
    }
    /// `call *disp(%base,%index,scale)` → `67 66 FF /2`。
    pub fn call_sib(&mut self, base: u8, index: u8, scale: u8, disp: i32) {
        self.prefixes(true, true, None);
        self.u8b(0xff);
        self.modrm_sib(2, base, index, scale, disp);
    }

    // ===== code16 内联汇编用到的系统/杂项指令 =====
    /// `pushfl` → `66 9C`。
    pub fn pushfl(&mut self) {
        self.u8b(0x66);
        self.u8b(0x9c);
    }
    /// `popfl` → `66 9D`。
    pub fn popfl(&mut self) {
        self.u8b(0x66);
        self.u8b(0x9d);
    }
    /// `mov %crN, %r32` → `0F 20 /r`（CR 移动隐含 32 位，无 0x66）。
    pub fn mov_r32_from_cr(&mut self, cr: u8, gpr: u8) {
        self.u8b(0x0f);
        self.u8b(0x20);
        self.u8b(0xc0 | ((cr & 7) << 3) | (gpr & 7));
    }
    /// `mov %r32, %crN` → `0F 22 /r`。
    pub fn mov_cr_from_r32(&mut self, cr: u8, gpr: u8) {
        self.u8b(0x0f);
        self.u8b(0x22);
        self.u8b(0xc0 | ((cr & 7) << 3) | (gpr & 7));
    }
    pub fn rdmsr(&mut self) {
        self.u8b(0x0f);
        self.u8b(0x32);
    }
    pub fn wrmsr(&mut self) {
        self.u8b(0x0f);
        self.u8b(0x30);
    }
    pub fn cpuid(&mut self) {
        self.u8b(0x0f);
        self.u8b(0xa2);
    }
    pub fn fninit(&mut self) {
        self.u8b(0xdb);
        self.u8b(0xe3);
    }
    /// `fnstsw m16` → `67 DD /7`。
    pub fn fnstsw_m16(&mut self, base: u8, disp: i32) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0xdd);
        self.modrm_mem(7, base, disp);
    }
    /// `fnstcw m16` → `67 D9 /7`。
    pub fn fnstcw_m16(&mut self, base: u8, disp: i32) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0xd9);
        self.modrm_mem(7, base, disp);
    }
    /// `btl r32, r/m32` → `67 66 0F A3 /r`。
    pub fn bt_r_mem(&mut self, base: u8, disp: i32, src: u8) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xa3);
        self.modrm_mem(src, base, disp);
    }
    /// `btl r32, r32` → `66 0F A3 /r`（reg,reg 形态）。
    pub fn bt_r_r(&mut self, base: u8, index: u8) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xa3);
        self.u8b(0xc0 | ((index & 7) << 3) | (base & 7));
    }
    /// `btsl r32, r32` → `66 0F AB /r`。
    pub fn bts_r_r(&mut self, base: u8, index: u8) {
        self.prefixes(true, false, None);
        self.u8b(0x0f);
        self.u8b(0xab);
        self.u8b(0xc0 | ((index & 7) << 3) | (base & 7));
    }
    /// `btl $imm8, r/m32` → `67 66 0F BA /4 ib`。
    pub fn bt_imm_mem(&mut self, base: u8, disp: i32, imm: u8) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xba);
        self.modrm_mem(4, base, disp);
        self.u8b(imm);
    }
    /// `btsl r32, r/m32` → `67 66 0F AB /r`。
    pub fn bts_r_mem(&mut self, base: u8, disp: i32, src: u8) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xab);
        self.modrm_mem(src, base, disp);
    }
    /// `btsl $imm8, r/m32` → `67 66 0F BA /5 ib`。
    pub fn bts_imm_mem(&mut self, base: u8, disp: i32, imm: u8) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0xba);
        self.modrm_mem(5, base, disp);
        self.u8b(imm);
    }
    /// `lgdtl m` → `67 66 0F 01 /2`（与 gcc -m16 的 `lgdtl` 同形）。
    pub fn lgdt_m(&mut self, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0x01);
        self.modrm_mem(2, base, disp);
    }
    /// `lidtl m` → `67 66 0F 01 /3`。
    pub fn lidt_m(&mut self, base: u8, disp: i32) {
        self.mem_pref(true, None, base, disp);
        self.u8b(0x0f);
        self.u8b(0x01);
        self.modrm_mem(3, base, disp);
    }
    /// `lcallw *m16:16` → `67 FF /3`（A32 相对寄存器基址；far 调用没有寄存器形态）。
    pub fn lcall_m(&mut self, base: u8, disp: i32) {
        self.mem_pref(false, None, base, disp);
        self.u8b(0xff);
        self.modrm_mem(3, base, disp);
    }
    /// `repe cmpsb` → `F3 A6`（code16 下地址宽度 16，不加 0x67）。
    pub fn repe_cmpsb(&mut self) {
        self.u8b(0xf3);
        self.u8b(0xa6);
    }
    /// `%fs repe cmpsb` / `%gs repe cmpsb` → `段前缀 F3 A6`。
    /// GAS 在 `.code16` 下的前缀顺序是「段前缀在 REP 前」（实测 `64 F3 A6`）。
    pub fn repe_cmpsb_seg(&mut self, seg: u8) {
        self.u8b(seg_prefix(seg));
        self.u8b(0xf3);
        self.u8b(0xa6);
    }
    /// `stosw` → `AB`。
    pub fn stosw(&mut self) {
        self.u8b(0xab);
    }
    /// `rep stosb` → `F3 AA`。
    pub fn rep_stosb(&mut self) {
        self.u8b(0xf3);
        self.u8b(0xaa);
    }
    /// `rep stosw` → `F3 AB`。
    pub fn rep_stosw(&mut self) {
        self.u8b(0xf3);
        self.u8b(0xab);
    }
    /// `rep stosl` → `66 F3 AB`（无 0x67，与 GAS 一致）。
    pub fn rep_stosl(&mut self) {
        self.u8b(0x66);
        self.u8b(0xf3);
        self.u8b(0xab);
    }
    /// `rep movsb` → `F3 A4`。
    pub fn rep_movsb(&mut self) {
        self.u8b(0xf3);
        self.u8b(0xa4);
    }
    /// `rep movsw` → `F3 A5`。
    pub fn rep_movsw(&mut self) {
        self.u8b(0xf3);
        self.u8b(0xa5);
    }
    /// `rep movsl` → `66 F3 A5`。
    pub fn rep_movsl(&mut self) {
        self.u8b(0x66);
        self.u8b(0xf3);
        self.u8b(0xa5);
    }
    /// `pushw %es` → `06`。
    pub fn pushw_es(&mut self) {
        self.u8b(0x06);
    }
    /// `popw %es` → `07`。
    pub fn popw_es(&mut self) {
        self.u8b(0x07);
    }
    /// `shr $1, %cx`（16 位） → `D1 E9`。
    pub fn shr_r16_1(&mut self, r: u8) {
        self.u8b(0xd1);
        self.u8b(0xe8 | (r & 7));
    }
    /// `jcc rel8`（`cc` 是低 4 位条件码，如 3 = jnc）。
    pub fn jcc_short(&mut self, cc: u8, rel: i8) {
        self.u8b(0x70 | (cc & 0x0f));
        self.u8b(rel as u8);
    }

    // ===== 段寄存器 =====
    /// `mov %ax, %seg` → `8E /r`（16 位操作，无 0x66）。
    pub fn mov_seg_from_r16(&mut self, seg: u8, r: u8) {
        self.u8b(0x8e);
        self.u8b(0xc0 | ((seg & 7) << 3) | (r & 7));
    }
    /// `mov %seg, %ax` → `8C /r`。
    pub fn mov_r16_from_seg(&mut self, dst: u8, seg: u8) {
        self.u8b(0x8c);
        self.u8b(0xc0 | ((seg & 7) << 3) | (dst & 7));
    }

    // ===== 端口 I/O / 杂项 =====
    pub fn in_imm8(&mut self, width: u8, port: u8) {
        // width: 8/16/32 位
        match width {
            8 => {
                self.u8b(0xe4);
                self.u8b(port);
            },
            16 => {
                self.u8b(0xe5);
                self.u8b(port);
            },
            _ => {
                self.u8b(0x66);
                self.u8b(0xe5);
                self.u8b(port);
            },
        }
    }
    pub fn in_dx(&mut self, width: u8) {
        match width {
            8 => self.u8b(0xec),
            16 => self.u8b(0xed),
            _ => {
                self.u8b(0x66);
                self.u8b(0xed);
            },
        }
    }
    pub fn out_imm8(&mut self, width: u8, port: u8) {
        match width {
            8 => {
                self.u8b(0xe6);
                self.u8b(port);
            },
            16 => {
                self.u8b(0xe7);
                self.u8b(port);
            },
            _ => {
                self.u8b(0x66);
                self.u8b(0xe7);
                self.u8b(port);
            },
        }
    }
    pub fn out_dx(&mut self, width: u8) {
        match width {
            8 => self.u8b(0xee),
            16 => self.u8b(0xef),
            _ => {
                self.u8b(0x66);
                self.u8b(0xef);
            },
        }
    }
    pub fn int_imm8(&mut self, n: u8) {
        self.u8b(0xcd);
        self.u8b(n);
    }
    pub fn pause(&mut self) {
        self.u8b(0xf3);
        self.u8b(0x90);
    }
    pub fn cli(&mut self) {
        self.u8b(0xfa);
    }
    pub fn sti(&mut self) {
        self.u8b(0xfb);
    }
    pub fn hlt(&mut self) {
        self.u8b(0xf4);
    }

    /// `mov disp(%base), %reg8/16/32`（带段覆盖）—— 内联汇编的内存装载。
    pub fn seg_mov_reg_mem(&mut self, seg: u8, width: u8, dst: u8, base: u8, disp: i32) {
        let op32 = width == 32;
        self.prefixes(op32, true, Some(seg));
        self.u8b(if width == 8 { 0x8a } else { 0x8b });
        self.modrm_mem(dst, base, disp);
    }
    /// `mov %reg, disp(%base)`（带段覆盖）。
    pub fn seg_mov_mem_reg(&mut self, seg: u8, width: u8, base: u8, disp: i32, src: u8) {
        let op32 = width == 32;
        self.prefixes(op32, true, Some(seg));
        self.u8b(if width == 8 { 0x88 } else { 0x89 });
        self.modrm_mem(src, base, disp);
    }
    /// `mov $imm32, disp(%base)`（带段覆盖，32 位）。
    pub fn seg_mov_mem_imm32(&mut self, seg: u8, base: u8, disp: i32, imm: u32) {
        self.prefixes(true, true, Some(seg));
        self.u8b(0xc7);
        self.modrm_mem(0, base, disp);
        self.u32b(imm);
    }
}
