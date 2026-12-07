// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::{BinOp, Type};
use crate::codegen::riscv64::codegen::{align_rodata, BranchKind, Riscv64Codegen};
use crate::ir::ValueType;

impl Riscv64Codegen {
    pub(crate) fn alloc_local(&mut self, name: &str, bytes: i32) -> i32 {
        let aligned = (bytes + 7) & !7;
        let off = self.stack_bytes;
        self.stack_bytes += aligned;
        self.locals.insert(name.to_string(), off);
        off
    }

    /// 判断 AST 类型是否为有符号整数 (用于移位等有符号性判定)
    pub(crate) fn is_signed_ast_type(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Char
                | Type::SChar
                | Type::Short
                | Type::Int
                | Type::Long
                | Type::LongLong
                | Type::Int128
        )
    }

    /// 二元运算。约定 (与浮点路径 `fa1=left, fa0=right` 一致):
    /// 进入时 **a1(x11)=lhs, a0(x10)=rhs**; 结果放 a0。
    /// 交换律运算 (Add/Mul/And/Or/Xor/Eq/Ne) 操作数顺序无关;
    /// 非交换律运算 (Sub/Div/Mod/Shl/Shr 及 Lt/Gt/Le/Ge) 必须用 a1 作左侧。
    pub(crate) fn binop_a0_a1(&mut self, op: BinOp, is_signed: bool) {
        match op {
            BinOp::Add => self.emit_add(10, 10, 11),
            // Sub: lhs - rhs = a1 - a0
            BinOp::Sub => self.emit_sub(10, 11, 10),
            BinOp::Mul => self.emit_mul(10, 10, 11),
            BinOp::And => self.emit_and(10, 10, 11),
            BinOp::Or => self.emit_or(10, 10, 11),
            BinOp::Xor => self.emit_xor(10, 10, 11),
            // 比较运算: a1=lhs, a0=rhs; 结果 (0/1) 放 a0。
            // 逐 op 纯算术实现, 不再依赖那条脆弱的“固定 +8 字节 beq skip”
            // (RVC 压缩指令下两条 li_a0 长度不定, 定长 skip 会算错甚至自跳挂死)。
            //   Lt   : lhs <  rhs  -> slt  a0, a1, a0
            //   Gt   : lhs >  rhs  -> slt  a0, a0, a1
            //   Ge   : !(lhs<rhs)  -> slt  a2, a1, a0; seqz a0
            //   Le   : !(lhs>rhs)  -> slt  a2, a0, a1; seqz a0
            //   EqEq : lhs-rhs==0  -> sub  a2, a1, a0; seqz a0
            //   Ne   : lhs-rhs!=0  -> sub  a2, a1, a0; sltu a0, zero, a2
            // signedness 由左侧操作数决定 (无符号用 sltu)。
            BinOp::Lt => {
                if is_signed {
                    self.emit_slt(10, 11, 10);
                } else {
                    self.emit_sltu(10, 11, 10);
                }
            },
            BinOp::Gt => {
                if is_signed {
                    self.emit_slt(10, 10, 11);
                } else {
                    self.emit_sltu(10, 10, 11);
                }
            },
            BinOp::Ge => {
                if is_signed {
                    self.emit_slt(12, 11, 10);
                } else {
                    self.emit_sltu(12, 11, 10);
                }
                self.emit_seqz(10, 12);
            },
            BinOp::Le => {
                if is_signed {
                    self.emit_slt(12, 10, 11);
                } else {
                    self.emit_sltu(12, 10, 11);
                }
                self.emit_seqz(10, 12);
            },
            BinOp::EqEq => {
                self.emit_sub(12, 11, 10);
                self.emit_seqz(10, 12);
            },
            BinOp::Ne => {
                self.emit_sub(12, 11, 10);
                self.emit_sltu(10, 0, 12);
            },
            // RV64M 真 div/rem 指令。非交换运算: lhs=a1, rhs=a0;
            // 除零与溢出行为由 RISC-V 硬件规范定义。
            BinOp::Div => self.emit_div(10, 11, 10),
            BinOp::Mod => self.emit_rem(10, 11, 10),
            // 移位: RV64I SLL/SRL/SRA 使用 64 位寄存器, 移位量
            // 硬件自动掩码到 6 位 (shamt & 63). 对于 32 位 int
            // 类型, 这与 C 标准的 5 位掩码不同, 但 shift >= 32
            // 在 C 中是 UB, 依赖硬件行为与 GCC -O0 一致.
            // 常量求值阶段 (const_eval) 已拒绝无效移位量.
            // 非交换: lhs=a1, shift amount=a0。
            BinOp::Shl => self.emit_sll(10, 11, 10),
            BinOp::Shr => {
                if is_signed {
                    // sra: 算术右移, 高位补符号位 (C11 6.5.7)
                    self.emit_sra(10, 11, 10);
                } else {
                    // srl: 逻辑右移, 高位补 0
                    self.emit_srl(10, 11, 10);
                }
            },
            BinOp::AndAnd | BinOp::OrOr => self.cmp_a0_zero(),
        }
    }

    pub(crate) fn float_binop_fa0(&mut self, op: BinOp, ty: &ValueType) {
        // Operands: fa1 = left, fa0 = right (saved by caller)
        // Result in fa0
        // D extension: use double-precision for Float{bits:64}
        let is_double = matches!(ty, ValueType::Float { bits: 64 });
        match op {
            BinOp::Add => {
                if is_double {
                    self.emit_fadd_d(10, 11, 10);
                } else {
                    self.emit_fadd_s_fa0_fa1_fa0();
                }
            },
            BinOp::Sub => {
                if is_double {
                    self.emit_fsub_d(10, 11, 10);
                } else {
                    self.emit_fsub_s_fa0_fa1_fa0();
                }
            },
            BinOp::Mul => {
                if is_double {
                    self.emit_fmul_d(10, 11, 10);
                } else {
                    self.emit_fmul_s_fa0_fa1_fa0();
                }
            },
            BinOp::Div => {
                if is_double {
                    self.emit_fdiv_d(10, 11, 10);
                } else {
                    self.emit_fdiv_s_fa0_fa1_fa0();
                }
            },
            _ => {
                if is_double {
                    self.emit_fadd_d(10, 11, 10);
                } else {
                    self.emit_fadd_s_fa0_fa1_fa0();
                }
            },
        }
    }

    /// Float comparison: fa1 = left, fa0 = right, result in a0
    pub(crate) fn float_cmp_a0_fa1_fa0(&mut self, op: BinOp, ty: &ValueType) {
        // D extension: use double-precision for Float{bits:64}
        let is_double = matches!(ty, ValueType::Float { bits: 64 });
        match op {
            BinOp::EqEq => {
                if is_double {
                    self.emit_feq_d(10, 11, 10);
                } else {
                    self.emit_feq_s(10, 11, 10);
                }
            },
            BinOp::Lt => {
                if is_double {
                    self.emit_flt_d(10, 11, 10);
                } else {
                    self.emit_flt_s(10, 11, 10);
                }
            },
            BinOp::Le => {
                if is_double {
                    self.emit_fle_d(10, 11, 10);
                } else {
                    self.emit_fle_s(10, 11, 10);
                }
            },
            BinOp::Gt => {
                if is_double {
                    self.emit_flt_d(10, 10, 11);
                } else {
                    self.emit_flt_s(10, 10, 11);
                }
            },
            BinOp::Ge => {
                if is_double {
                    self.emit_fle_d(10, 10, 11);
                } else {
                    self.emit_fle_s(10, 10, 11);
                }
            },
            BinOp::Ne => {
                if is_double {
                    self.emit_feq_d(10, 11, 10);
                } else {
                    self.emit_feq_s(10, 11, 10);
                }
                self.emit_xori(10, 10, 1);
            },
            _ => {
                if is_double {
                    self.emit_feq_d(10, 11, 10);
                } else {
                    self.emit_feq_s(10, 11, 10);
                }
            },
        }
    }

    /// 发射 NOP 填充到对齐边界 (RISC-V: NOP = addi x0, x0, 0 = 0x00000013, 4 字节)
    pub(crate) fn emit_align_padding(&mut self, alignment: u32) {
        if alignment <= 1 {
            return;
        }
        let pos = self.code.len() as u64;
        let aligned = (pos + alignment as u64 - 1) & !(alignment as u64 - 1);
        let pad = (aligned - pos) as usize;
        // RISC-V NOP 是 4 字节指令, 只能按 4 字节边界填充
        let nop_count = pad / 4;
        for _ in 0..nop_count {
            self.emit_insn(&crate::codegen::riscv64::insn::Insn::nop()); // NOP (addi x0, x0, 0)
        }
    }

    /// 如果配置了 align_loops, 在循环头部标签前发射对齐填充
    pub(crate) fn maybe_align_loop(&mut self) {
        if self._target.align_loops > 1 {
            self.emit_align_padding(self._target.align_loops);
        }
    }

    /// 如果配置了 align_jumps, 在跳转目标标签前发射对齐填充
    pub(crate) fn maybe_align_jump(&mut self) {
        if self._target.align_jumps > 1 {
            self.emit_align_padding(self._target.align_jumps);
        }
    }

    pub(crate) fn fresh_label(&mut self, prefix: &str) -> String {
        self.label_serial += 1;
        format!("{prefix}{}", self.label_serial)
    }

    pub(crate) fn pos(&self) -> u64 {
        self.code.len() as u64
    }

    pub(crate) fn label(&mut self, name: &str) {
        let pos = self.pos();
        self.labels.insert(name.to_string(), pos);
        let pending: Vec<_> = self
            .pending_branches
            .iter()
            .filter(|(_, l, _)| l == name)
            .cloned()
            .collect();
        for (at, _, kind) in pending {
            match kind {
                BranchKind::Jal => self.patch_jal(at, pos),
                BranchKind::Beqz => self.patch_beqz(at, pos),
                BranchKind::Bne | BranchKind::Beq | BranchKind::Bge | BranchKind::Blt => {
                    let bytes = &self.code[at as usize..at as usize + 4];
                    let insn = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    let rs1 = ((insn >> 15) & 0x1f) as u8;
                    let rs2 = ((insn >> 20) & 0x1f) as u8;
                    let funct3 = match kind {
                        BranchKind::Beq => 0u32,
                        BranchKind::Bne => 1u32,
                        BranchKind::Bge => 5u32,
                        BranchKind::Blt => 4u32,
                        _ => unreachable!(),
                    };
                    self.patch_branch(at, rs1, rs2, pos, funct3);
                },
            }
        }
        self.pending_branches.retain(|(_, l, _)| l != name);
    }

    pub(crate) fn emit(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }

    /// 指令记录统一发射入口 (RISC-V 支持 4 字节 / 2 字节两种长度).
    /// 发射一条已经编码好的 32 位指令（编码由 `encoding` 纯函数层产出）。
    pub(crate) fn emit_word(&mut self, word: u32) {
        self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(word));
    }

    pub(crate) fn emit_insn(&mut self, insn: &crate::codegen::riscv64::insn::Insn) -> bool {
        // 扩展门控的唯一记账点：所有指令（含内联汇编经 `emit_word` 的 4 字节
        // 形式）都要过这里。放在编码前，位置信息用当前代码偏移。
        if let Some(w) = insn.raw_word() {
            self.ext_gate.note_word(w, self.code.len());
        }
        match insn.encode_bytes() {
            Some(bytes) => {
                self.code.extend_from_slice(&bytes);
                true
            },
            None => false,
        }
    }

    pub(crate) fn li_a0(&mut self, imm: i32) {
        self.li_reg(10, imm);
    }

    pub(crate) fn li_a7(&mut self, imm: i32) {
        self.li_reg(17, imm);
    }

    pub(crate) fn li_reg(&mut self, rd: u8, imm: i32) {
        if (-2048..=2047).contains(&imm) {
            self.emit_addi(rd, 0, imm);
        } else {
            let upper = ((imm as i64 + 0x800) >> 12) as i32;
            let lower = imm - (upper << 12);
            self.emit_lui(rd, upper);
            if lower != 0 {
                self.emit_addi(rd, rd, lower);
            }
        }
    }

    /// 浮点字面量 → fa0（单精度）：4 字节 .rodata + `auipc` + `flw`
    pub(crate) fn load_float_fa0(&mut self, v: f32) {
        let off = align_rodata(&mut self.rodata, 4);
        let bits = v.to_bits();
        self.rodata.extend_from_slice(&bits.to_le_bytes());
        if self.relocatable {
            // 可重定位输出: 字面量必须在 .rodata 里有符号, 否则链接后取到错地址。
            let sym = self.ensure_literal_sym(off, 4);
            let flw = crate::codegen::riscv64::encoding::fl(
                crate::codegen::riscv64::encoding::FMT_S,
                10,
                10,
                0,
            );
            self.emit_literal_ref_reloc(sym, flw);
            return;
        }
        let pos = self.pos();
        self.emit_auipc_a0(0);
        self.emit_flw_fa0_a0(0);
        self.float_refs.push((pos, off, false));
    }

    /// 浮点字面量 → fa0（双精度）：8 字节 .rodata + `auipc` + `fld`
    ///
    /// 与单精度路径的关键差别是字面量宽度和载入指令：把 double 常量按 f32
    /// 装载会让高位/指数错误（`fadd.d` 读到的是 NaN-box 后的单精度位型）。
    pub(crate) fn load_double_fa0(&mut self, v: f64) {
        let off = align_rodata(&mut self.rodata, 8);
        let bits = v.to_bits();
        self.rodata.extend_from_slice(&bits.to_le_bytes());
        if self.relocatable {
            let sym = self.ensure_literal_sym(off, 8);
            let fld = crate::codegen::riscv64::encoding::fl(
                crate::codegen::riscv64::encoding::FMT_D,
                10,
                10,
                0,
            );
            self.emit_literal_ref_reloc(sym, fld);
            return;
        }
        let pos = self.pos();
        self.emit_auipc_a0(0);
        self.emit_fld(10, 10, 0);
        self.float_refs.push((pos, off, true));
    }

    pub(crate) fn store_a0(&mut self, off: i32) {
        self.emit_sw(10, 2, off);
    }

    pub(crate) fn load_a0(&mut self, off: i32) {
        self.emit_lw(10, 2, off);
    }

    /// 整数提升: 将小于 int 的整数类型提升到 64 位
    /// char/short → 符号扩展; uchar/ushort/bool → 零扩展
    pub(crate) fn gen_int_promote(&mut self, ty: &Type) {
        match ty {
            Type::Char | Type::SChar | Type::Bool => {
                // 符号扩展 8 位: SLLI a0, a0, 56; SRAI a0, a0, 56
                self.emit_slli(10, 10, 56);
                self.emit_srai(10, 10, 56);
            },
            Type::Short => {
                // 符号扩展 16 位: SLLI a0, a0, 48; SRAI a0, a0, 48
                self.emit_slli(10, 10, 48);
                self.emit_srai(10, 10, 48);
            },
            Type::UChar => {
                // 零扩展 8 位: SLLI a0, a0, 56; SRLI a0, a0, 56
                self.emit_slli(10, 10, 56);
                self.emit_srli(10, 10, 56);
            },
            Type::UShort => {
                // 零扩展 16 位: SLLI a0, a0, 48; SRLI a0, a0, 48
                self.emit_slli(10, 10, 48);
                self.emit_srli(10, 10, 48);
            },
            _ => {}, // int/long/ptr 等不需要提升
        }
    }

    /// IR 级别整数提升: ValueType 版本的整数提升
    pub(crate) fn gen_int_promote_ir(&mut self, ty: &ValueType) {
        if let ValueType::Integer { bits, signed } = ty {
            match (*bits, *signed) {
                (1, _) | (8, true) => {
                    self.emit_slli(10, 10, 56);
                    self.emit_srai(10, 10, 56);
                },
                (8, false) => {
                    self.emit_slli(10, 10, 56);
                    self.emit_srli(10, 10, 56);
                },
                (16, true) => {
                    self.emit_slli(10, 10, 48);
                    self.emit_srai(10, 10, 48);
                },
                (16, false) => {
                    self.emit_slli(10, 10, 48);
                    self.emit_srli(10, 10, 48);
                },
                _ => {}, // 32-bit 及以上不需要提升
            }
        }
    }

    pub(crate) fn mv_a1_a0(&mut self) {
        self.emit_addi(11, 10, 0);
    }

    pub(crate) fn mv_a_reg(&mut self, idx: u8) {
        let rd = 10 + idx;
        self.emit_addi(rd, 10, 0);
    }

    /// Load a local variable from stack into an arbitrary GP register (32-bit LW)
    pub(crate) fn asm_load_var_to_reg(&mut self, var_name: &str, reg_x86: u8) {
        // reg_x86 is the x-register index (e.g. 10 for a0, 5 for t0)
        if let Some(&off) = self.locals.get(var_name) {
            self.emit_lw(reg_x86, 2, off);
        }
    }

    /// Store a GP register value back to a local variable on stack (32-bit SW)
    pub(crate) fn asm_store_reg_to_var(&mut self, var_name: &str, reg_x86: u8) {
        if let Some(&off) = self.locals.get(var_name) {
            self.emit_sw(reg_x86, 2, off);
        }
    }
}
