// src/codegen/x86_64/special/tls.rs
// Thread-Local Storage (TLS) 的 x86_64 codegen 独立 helper。
//
// 本文件由 mod.rs 逐字搬迁而来 (batch E)：`emit_tls_fs_setup`（ET_EXEC 下用
// arch_prctl(ARCH_SET_FS) 把 FS 基址指向 TLS 模板）原样剪切进 `impl Codegen`
// 块，函数体一字未改，仅把 `fn` 提为 `pub fn`。
//
// `D795` 起本文件另管一件事：**relocatable（`.o`）那一侧的 TLS 寻址**，也就是
// local-exec 的三形（`emit_tls_read_tp` / `emit_tls_add_tpoff` / `emit_tls_mov_abs`
// 的读写两路）。判据是宿主 gcc 15.3.0 同形的交件：
// `_Thread_local int tarr[3]; tarr[2]=6;` ⇒ `movq %fs:0,%rax` + `addq $tarr@tpoff,%rax`
// + `R_X86_64_TPOFF32`，标量直读直写 ⇒ `movl %fs:g@tpoff,%eax` / `movl $5,%fs:g@tpoff`。
//
// 说明：mod.rs 中 TLS 的其余逻辑（`pending_tls_rels` 的登记与 resolve() 修补、
// `--tls-model` 属性 → 重定位类型选择）都内联在 emit_global_addr / resolve /
// compile_rel 等大函数体内，按"不散落在大函数内部的代码段不要动"的纪律未搬迁。
// 原影子 `TlsModel` 枚举与 `emit_tls_address_calculation`（生产代码中不存在该
// 抽象，TLS 模型由 tls_model 字符串 + 重定位类型直接决定，且函数体全是
// unimplemented!()）按"以生产代码为准"作废删除。

use crate::codegen::x86_64::abi::regnames::att_name_of_num;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::Codegen;

/// `D795`：local-exec 那一枚内存操作数的**文本形**：`%fs:<sym>@tpoff<±off>`。
/// 与 gcc 的 `.s` 同形（偏移走 `+`/`-`，不走 `disp(%base)`，因为这一形没有基址寄存器）。
fn tpoff_gas_operand(name: &str, off: i32) -> String {
    match off.cmp(&0) {
        std::cmp::Ordering::Equal => format!("%fs:{}@tpoff", name),
        std::cmp::Ordering::Greater => format!("%fs:{}@tpoff+{}", name, off),
        std::cmp::Ordering::Less => format!("%fs:{}@tpoff-{}", name, -off),
    }
}

impl Codegen {
    /// ET_EXEC：设置 FS 基址指向 TLS 模板（可写 PT_LOAD 段内）
    pub fn emit_tls_fs_setup(&mut self) {
        // lea rsi, [rip+disp32]  → TLS 模板地址
        //
        // 先发射再按 `pos()-4` 取 disp32：发射入口可能在条前插入字节（区内家回写），
        // 发射前算出的绝对位置会整条失效（与 `emit_global_*` 那几条同一个口径）。
        self.emit_insn(&Insn::lea_rip(6));
        self.pending_tls_rels
            .push((self.pos() - 4, "__dcc_tls_base".to_string(), 0));
        // mov rdi, 0x1002 (ARCH_SET_FS)
        self.emit_insn(&Insn::mov_reg_imm_compact(7, 0x1002));
        // mov rax, 158; syscall
        self.emit_insn(&Insn::mov_reg_imm_compact(0, 158));
        self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Syscall));
    }

    /// 这一枚全局是不是 TLS 对象（唯一真源：`globals_raw` 里的 `is_tls`）。
    /// 取址、直读、直写三条发射路径问的是同一句，不许各自再 `match` 一次类型。
    pub(crate) fn tls_global(&self, resolved: &str) -> bool {
        self.globals_raw
            .get(resolved)
            .map(|g| g.is_tls)
            .unwrap_or(false)
    }

    /// `%fs` + 无基址的 disp32 这一枚内存操作数：`0x64` + `head` +
    /// `ModRM(mod=00, r/m=100)` + `SIB(scale=0, index=无, base=101)` + `disp32`。
    /// `head` 是 `0x64` 之后、ModRM 之前的全部字节（`0x66` / REX / 操作码）。
    /// `reg_field` 是 ModRM.reg 里那枚寄存器：读时是目的、写时是值，两者都靠
    /// **REX.R(0x04)** 扩展到 r8..r15 —— 与 REX.B 无关，因为 r/m=100 那一侧没有
    /// 基址寄存器；写反成 0x01 会把这枚操作数搬到 `(%r8)` 一类寻址上（静默错值）。
    /// 返回 disp32 字段的起点，供 `pending_tls_rels` 登记（字段里的占位值由链接器整格覆写：
    /// 偏移只能走重定位的 addend，不能指望 disp 本身）。
    fn emit_tls_abs_insn(&mut self, head: &[u8], reg_field: u8, disp: i32, gas: String) -> u64 {
        let base = self.pos();
        let mut bytes = Vec::with_capacity(head.len() + 10);
        bytes.push(0x64);
        bytes.extend_from_slice(head);
        bytes.push(0x04 | ((reg_field & 7) << 3));
        bytes.push(0x25);
        let disp_pos = base + bytes.len() as u64;
        bytes.extend_from_slice(&disp.to_le_bytes());
        let mut insn = Insn::raw_bytes(&bytes);
        insn.gas_text = Some(gas);
        self.emit_insn(&insn);
        disp_pos
    }

    /// local-exec 第一形：`movq %fs:0, %reg` —— 取线程指针本身。glibc 把 self 指针
    /// 存在 `%fs:0`，所以这一笔不带重定位：它给的才是「本线程的」TLS 块基址。
    /// RIP 相对那一形做不到这件事（它给的是链接期地址，写它会踩进 `.dynamic`）。
    fn emit_tls_read_tp(&mut self, reg: u8) {
        let head = [if reg >= 8 { 0x4c } else { 0x48 }, 0x8b];
        let gas = format!(
            "movq %fs:0, {}",
            att_name_of_num(reg, 64).unwrap_or_else(|| "%rax".to_string())
        );
        self.emit_tls_abs_insn(&head, reg, 0, gas);
    }

    /// local-exec 第二形：`addq $<sym@tpoff>, %reg` —— 把这一枚对象在 TLS 块里的偏移
    /// 并进线程指针。**重定位落在 imm32 字段上**（gcc 同形 = `48 05 <imm32>` +
    /// `R_X86_64_TPOFF32`）。这里走等价的通用形 `REX.W 81 /0 id`：目的寄存器在
    /// ModRM.r/m 上 ⇒ 扩展它的是 **REX.B(0x01)**。
    pub fn emit_tls_add_tpoff(&mut self, reg: u8, name: &str) {
        let base = self.pos();
        let mut bytes = Vec::with_capacity(7);
        bytes.push(if reg >= 8 { 0x49 } else { 0x48 });
        bytes.push(0x81);
        bytes.push(0xc0 | (reg & 7));
        let imm_pos = base + 3;
        bytes.extend_from_slice(&0i32.to_le_bytes());
        let mut insn = Insn::raw_bytes(&bytes);
        insn.gas_text = Some(format!(
            "addq ${}@tpoff, {}",
            name,
            att_name_of_num(reg, 64).unwrap_or_else(|| "%rax".to_string())
        ));
        self.emit_insn(&insn);
        self.pending_tls_rels.push((imm_pos, name.to_string(), 0));
    }

    /// local-exec 的取址序列（与 gcc 同形，两笔）：读线程指针 + 并入本对象的 tpoff。
    /// 调用方随后照常 `add $off, %reg` —— gcc 也分两笔（`addq $tarr@tpoff` 再 `addq $8`）。
    pub fn emit_tls_addr(&mut self, reg: u8, name: &str) {
        self.emit_tls_read_tp(reg);
        self.emit_tls_add_tpoff(reg, name);
    }

    /// 一枚 TLS 标量的**直读**：`mov %fs:<sym>@tpoff±off, %reg`。
    /// 宽度/符号那一格与 `emit_global_load` 的 RIP 形同表（1→movs{s,z}bl→r32、
    /// 2→movs{s,z}wl→r32、4→有符号走 MOVSXD r64 / 无符号走 r32、8→r64），
    /// 只换操作数那一形，免得两条路对同一类型答出不同宽度。
    pub fn emit_tls_load(&mut self, reg: u8, name: &str, sz: usize, is_signed: bool, off: i32) {
        let opnd = tpoff_gas_operand(name, off);
        let ext_reg = att_name_of_num(reg, 32).unwrap_or_else(|| "%eax".to_string());
        let dst64 = att_name_of_num(reg, 64).unwrap_or_else(|| "%rax".to_string());
        match sz {
            1 | 2 => {
                // movz/movs {b|w} → r32: 0F B6/BE（b）、0F B7/BF（w）。目的在 ModRM.reg
                // ⇒ REX.R；目的是 32 位寄存器，故不会碰到 `%ah` 一族的高字节问题。
                let mut head: Vec<u8> = Vec::new();
                if reg >= 8 {
                    head.push(0x44);
                }
                head.push(0x0f);
                head.push(match (sz, is_signed) {
                    (1, true) => 0xbe,
                    (1, false) => 0xb6,
                    (_, true) => 0xbf,
                    (_, false) => 0xb7,
                });
                let gas = format!(
                    "mov{}{} {}, {}",
                    if is_signed { "s" } else { "z" },
                    if sz == 1 { "bl" } else { "wl" },
                    opnd,
                    ext_reg
                );
                let disp_pos = self.emit_tls_abs_insn(&head, reg, off, gas);
                self.pending_tls_rels
                    .push((disp_pos, name.to_string(), off));
            },
            4 => {
                if is_signed {
                    let head = vec![if reg >= 8 { 0x4c } else { 0x48 }, 0x63];
                    let disp_pos = self.emit_tls_abs_insn(
                        &head,
                        reg,
                        off,
                        format!("movslq {}, {}", opnd, dst64),
                    );
                    self.pending_tls_rels
                        .push((disp_pos, name.to_string(), off));
                } else {
                    let mut head: Vec<u8> = Vec::new();
                    if reg >= 8 {
                        head.push(0x44);
                    }
                    head.push(0x8b);
                    let disp_pos = self.emit_tls_abs_insn(
                        &head,
                        reg,
                        off,
                        format!("movl {}, {}", opnd, ext_reg),
                    );
                    self.pending_tls_rels
                        .push((disp_pos, name.to_string(), off));
                }
            },
            _ => {
                let head = [if reg >= 8 { 0x4c } else { 0x48 }, 0x8b];
                let disp_pos =
                    self.emit_tls_abs_insn(&head, reg, off, format!("movq {}, {}", opnd, dst64));
                self.pending_tls_rels
                    .push((disp_pos, name.to_string(), off));
            },
        }
    }

    /// `D795`：浮点标量的 TLS 直读/直写：`movss/movsd %xmm, %fs:<sym>@tpoff±off`
    /// （及反向）。mandatory prefix（F3/F2）在最前，REX.R 只可能来自 xmm 号；
    /// `%fs` 前缀由 `emit_tls_abs_insn` 统一发在头部之前（gcc 同序）。
    pub fn emit_tls_simd_mov(&mut self, is_store: bool, ss: bool, xmm: u8, name: &str, off: i32) {
        let opnd = tpoff_gas_operand(name, off);
        let mut head: Vec<u8> = vec![if ss { 0xF3 } else { 0xF2 }];
        if xmm >= 8 {
            head.push(0x44);
        }
        head.push(0x0f);
        head.push(if is_store { 0x11 } else { 0x10 });
        let mnem = match (ss, is_store) {
            (true, false) => "movss",
            (true, true) => "movss",
            (false, false) => "movsd",
            (false, true) => "movsd",
        };
        let xr = format!("%%xmm{}", xmm & 15);
        let gas = if is_store {
            format!("{} {}, {}", mnem, xr, opnd)
        } else {
            format!("{} {}, {}", mnem, opnd, xr)
        };
        let disp_pos = self.emit_tls_abs_insn(&head, xmm, off, gas);
        self.pending_tls_rels
            .push((disp_pos, name.to_string(), off));
    }

    /// `D795`：x87 那一通道（`fld`/`fstp`/`fstpt`）对一枚 TLS 标量的直接访问。
    /// `modrm_rip` 是本站 RIP 相对那一形用的 ModRM（如 float `fld` 的 0x05、
    /// long double `fstpt` 的 0x3D）：这里只取它的 `/号`（reg 字段），把 r/m 从
    /// `101`（RIP+disp32）换成 `100 + SIB 0x25`（纯 disp32）—— 操作码与 `/号`
    /// 一字不动，故宽度/栈弹出语义与旧形完全一致。
    pub fn emit_tls_x87(&mut self, opcode: u8, modrm_rip: u8, name: &str, off: i32) {
        let opnd = tpoff_gas_operand(name, off);
        let head = [opcode];
        let ext = (modrm_rip >> 3) & 7;
        let mnem = match (opcode, ext) {
            (0xD9, 0) | (0xDD, 0) | (0xDB, 5) => "fld",
            (0xD9, 3) | (0xDD, 3) | (0xDB, 7) | (0xD9, 1) | (0xDD, 1) | (0xDB, 3) => "fstp",
            _ => "fld/fstp",
        };
        let disp_pos = self.emit_tls_abs_insn(&head, ext, off, format!("{} {}", mnem, opnd));
        self.pending_tls_rels
            .push((disp_pos, name.to_string(), off));
    }

    /// 一枚 TLS 标量的**直写**：`mov %reg, %fs:<sym>@tpoff±off`。
    /// 8 位那格沿用 `emit_global_store_offset` 的高字节规矩：`%spl/%bpl/%sil/%dil`
    /// （reg 4..7）必须「REX 存在」才不会被当成 `%ah` 一族。
    pub fn emit_tls_store(&mut self, reg: u8, name: &str, sz: usize, off: i32) {
        let opnd = tpoff_gas_operand(name, off);
        let src = match sz {
            1 => att_name_of_num(reg, 8).unwrap_or_else(|| "%al".to_string()),
            2 => att_name_of_num(reg, 16).unwrap_or_else(|| "%ax".to_string()),
            4 => att_name_of_num(reg, 32).unwrap_or_else(|| "%eax".to_string()),
            _ => att_name_of_num(reg, 64).unwrap_or_else(|| "%rax".to_string()),
        };
        match sz {
            1 => {
                let mut head: Vec<u8> = Vec::new();
                if reg >= 4 {
                    head.push(if reg >= 8 { 0x44 } else { 0x40 });
                }
                head.push(0x88);
                let disp_pos =
                    self.emit_tls_abs_insn(&head, reg, off, format!("movb {}, {}", src, opnd));
                self.pending_tls_rels
                    .push((disp_pos, name.to_string(), off));
            },
            2 => {
                let mut head: Vec<u8> = vec![0x66];
                if reg >= 8 {
                    head.push(0x44);
                }
                head.push(0x89);
                let disp_pos =
                    self.emit_tls_abs_insn(&head, reg, off, format!("movw {}, {}", src, opnd));
                self.pending_tls_rels
                    .push((disp_pos, name.to_string(), off));
            },
            4 => {
                let mut head: Vec<u8> = Vec::new();
                if reg >= 8 {
                    head.push(0x44);
                }
                head.push(0x89);
                let disp_pos =
                    self.emit_tls_abs_insn(&head, reg, off, format!("movl {}, {}", src, opnd));
                self.pending_tls_rels
                    .push((disp_pos, name.to_string(), off));
            },
            _ => {
                let head = [if reg >= 8 { 0x4c } else { 0x48 }, 0x89];
                let disp_pos =
                    self.emit_tls_abs_insn(&head, reg, off, format!("movq {}, {}", src, opnd));
                self.pending_tls_rels
                    .push((disp_pos, name.to_string(), off));
            },
        }
    }
}
