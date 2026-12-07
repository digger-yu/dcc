// RISC-V 64 backend - F / D 浮点指令发射。
//
// 所有编码统一走 `codegen::riscv64::encoding` 的纯函数层（与
// riscv64-linux-gnu-as 逐字节对齐，见 encoding.rs 的单测），本文件只负责
// "选哪条指令 + 填哪组寄存器"。
//
// 舍入模式约定：C 语言默认舍入是"向最近偶数"，因此算术/转换默认用
// `rm::RNE`（静态 000）。实现 `#pragma STDC FENV_ACCESS` 时改为 `rm::DYN`
// 即可让 frm CSR 生效，无需重写指令选择。

use crate::codegen::riscv64::codegen::Riscv64Codegen;
use crate::codegen::riscv64::encoding as enc;

impl Riscv64Codegen {
    /// 本次发射应使用的舍入模式字段（`rm`）。
    ///
    /// 默认 `rm::RNE`（静态 000，与 gcc 在未开 `-frounding-math` 时一致）——
    /// 静态编码的性能与可预测性更好。TU 里出现 `#pragma STDC FENV_ACCESS ON`
    /// 时改用 `rm::DYN`，让 CSR `frm`（`fesetround()` 写入）真正生效。
    #[inline]
    fn frm(&self) -> u32 {
        if self.fenv_access {
            enc::rm::DYN
        } else {
            enc::rm::RNE
        }
    }

    // ── 载入 / 存储 ──────────────────────────────────────────────────

    /// FLW / FLD：按格式选择 32/64 位浮点载入
    pub(crate) fn emit_flw(&mut self, rd: u8, rs1: u8, off: i32) {
        self.emit_word(enc::fl(enc::FMT_S, rd, rs1, off));
    }

    pub(crate) fn emit_fld(&mut self, rd: u8, rs1: u8, off: i32) {
        self.emit_word(enc::fl(enc::FMT_D, rd, rs1, off));
    }

    /// FSW / FSD：按格式选择 32/64 位浮点存储
    pub(crate) fn emit_fsw(&mut self, rs2: u8, rs1: u8, off: i32) {
        self.emit_word(enc::fs(enc::FMT_S, rs2, rs1, off));
    }

    pub(crate) fn emit_fsd(&mut self, rs2: u8, rs1: u8, off: i32) {
        self.emit_word(enc::fs(enc::FMT_D, rs2, rs1, off));
    }

    /// `flw fa0, off(a0)` —— 浮点字面量装载路径专用
    pub(crate) fn emit_flw_fa0_a0(&mut self, off: i32) {
        self.emit_flw(10, 10, off);
    }

    /// `fa1 = fa0`（FSGNJ.S，不经过内存；对单精度是位级移动）
    pub(crate) fn mv_fa1_fa0(&mut self) {
        self.emit_fsgnj_s(11, 10, 10);
    }

    /// `fa2 = fa1`
    pub(crate) fn mv_fa2_fa1(&mut self) {
        self.emit_fsgnj_s(12, 11, 11);
    }

    // ── 算术 ────────────────────────────────────────────────────────

    pub(crate) fn emit_fadd_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fadd(enc::FMT_S, fd, fs1, fs2, self.frm()));
    }

    pub(crate) fn emit_fsub_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsub(enc::FMT_S, fd, fs1, fs2, self.frm()));
    }

    pub(crate) fn emit_fmul_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fmul(enc::FMT_S, fd, fs1, fs2, self.frm()));
    }

    pub(crate) fn emit_fdiv_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fdiv(enc::FMT_S, fd, fs1, fs2, self.frm()));
    }

    /// `fa0 = fa1 op fa0`（二元运算的固定寄存器约定）
    pub(crate) fn emit_fadd_s_fa0_fa1_fa0(&mut self) {
        self.emit_fadd_s(10, 11, 10);
    }

    pub(crate) fn emit_fsub_s_fa0_fa1_fa0(&mut self) {
        self.emit_fsub_s(10, 11, 10);
    }

    pub(crate) fn emit_fmul_s_fa0_fa1_fa0(&mut self) {
        self.emit_fmul_s(10, 11, 10);
    }

    pub(crate) fn emit_fdiv_s_fa0_fa1_fa0(&mut self) {
        self.emit_fdiv_s(10, 11, 10);
    }

    pub(crate) fn emit_fadd_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fadd(enc::FMT_D, fd, fs1, fs2, self.frm()));
    }

    pub(crate) fn emit_fsub_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsub(enc::FMT_D, fd, fs1, fs2, self.frm()));
    }

    pub(crate) fn emit_fmul_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fmul(enc::FMT_D, fd, fs1, fs2, self.frm()));
    }

    pub(crate) fn emit_fdiv_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fdiv(enc::FMT_D, fd, fs1, fs2, self.frm()));
    }

    pub(crate) fn emit_fsqrt_d(&mut self, fd: u8, fs1: u8) {
        self.emit_word(enc::fsqrt(enc::FMT_D, fd, fs1, self.frm()));
    }

    pub(crate) fn emit_fsqrt_s(&mut self, fd: u8, fs1: u8) {
        self.emit_word(enc::fsqrt(enc::FMT_S, fd, fs1, self.frm()));
    }

    // ── 操作数归一化 ────────────────────────────────────────────────

    /// 整数（a0）→ 浮点（fa0）。宽度 × 符号 × 目标格式 8 路选择。
    pub(crate) fn int_a0_to_float_fa0(&mut self, ty: &crate::ir::ValueType, dst_bits: u32) {
        let (bits, signed) = match ty {
            crate::ir::ValueType::Integer { bits, signed } => (*bits as u32, *signed),
            crate::ir::ValueType::Pointer(_) => (64, false),
            _ => (32, true),
        };
        match (bits <= 32, signed, dst_bits == 64) {
            (true, true, false) => self.emit_fcvt_s_w(10, 10),
            (true, false, false) => self.emit_fcvt_s_wu(10, 10),
            (false, true, false) => self.emit_fcvt_s_l(10, 10),
            (false, false, false) => self.emit_fcvt_s_lu(10, 10),
            (true, true, true) => self.emit_fcvt_d_w(10, 10),
            (true, false, true) => self.emit_fcvt_d_wu(10, 10),
            (false, true, true) => self.emit_fcvt_d_l(10, 10),
            (false, false, true) => self.emit_fcvt_d_lu(10, 10),
        }
    }

    /// 把任意数值表达式求值到 fa0，并归一化到 `dst_bits` 指定的格式。
    ///
    /// 混合算术（`d * 2`）里整数操作数不会自动插 Cast 节点，必须在这里
    /// 先整数求值再 `fcvt`；单双混用也要补一条格式转换。
    pub(crate) fn gen_float_operand(&mut self, e: &crate::ir::TypedExpr, dst_bits: u32) {
        match &e.ty {
            crate::ir::ValueType::Float { bits } => {
                let src = *bits as u32;
                self.gen_float_expr(e);
                if src != dst_bits {
                    if src <= 32 && dst_bits == 64 {
                        self.emit_fcvt_d_s(10, 10);
                    } else if src == 64 && dst_bits <= 32 {
                        self.emit_fcvt_s_d(10, 10);
                    }
                }
            },
            _ => {
                self.gen_expr(e);
                self.int_a0_to_float_fa0(&e.ty, dst_bits);
            },
        }
    }

    // ── 符号注入 / 取极值 ────────────────────────────────────────────

    pub(crate) fn emit_fsgnj_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsgnj(enc::FMT_S, 0, fd, fs1, fs2));
    }

    pub(crate) fn emit_fsgnj_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsgnj(enc::FMT_D, 0, fd, fs1, fs2));
    }

    /// FSGNJN：结果符号位取 fs2 的反 —— 即 `fs1` 取负
    pub(crate) fn emit_fsgnjn_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsgnj(enc::FMT_S, 1, fd, fs1, fs2));
    }

    pub(crate) fn emit_fsgnjn_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsgnj(enc::FMT_D, 1, fd, fs1, fs2));
    }

    /// FSGNJX：符号位异或 —— `|x|` 的标准实现是 fsgnjx fd, x, x
    pub(crate) fn emit_fsgnjx_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsgnj(enc::FMT_S, 2, fd, fs1, fs2));
    }

    pub(crate) fn emit_fsgnjx_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fsgnj(enc::FMT_D, 2, fd, fs1, fs2));
    }

    /// `fd = -fs1`（单精度）
    pub(crate) fn emit_fneg_s(&mut self, fd: u8, fs1: u8) {
        self.emit_fsgnjn_s(fd, fs1, fs1);
    }

    /// `fd = -fs1`（双精度）
    pub(crate) fn emit_fneg_d(&mut self, fd: u8, fs1: u8) {
        self.emit_fsgnjn_d(fd, fs1, fs1);
    }

    /// `fd = |fs1|`（单精度）
    pub(crate) fn emit_fabs_s(&mut self, fd: u8, fs1: u8) {
        self.emit_fsgnjx_s(fd, fs1, fs1);
    }

    /// `fd = |fs1|`（双精度）
    pub(crate) fn emit_fabs_d(&mut self, fd: u8, fs1: u8) {
        self.emit_fsgnjx_d(fd, fs1, fs1);
    }

    pub(crate) fn emit_fmin_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fminmax(enc::FMT_D, 0, fd, fs1, fs2));
    }

    pub(crate) fn emit_fmax_d(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fminmax(enc::FMT_D, 1, fd, fs1, fs2));
    }

    pub(crate) fn emit_fmin_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fminmax(enc::FMT_S, 0, fd, fs1, fs2));
    }

    pub(crate) fn emit_fmax_s(&mut self, fd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fminmax(enc::FMT_S, 1, fd, fs1, fs2));
    }

    // ── 融合乘加（R4）──────────────────────────────────────────────

    pub(crate) fn emit_fmadd_s(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FMADD, enc::FMT_S, fd, fs1, fs2, fs3, self.frm()));
    }

    pub(crate) fn emit_fmsub_s(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FMSUB, enc::FMT_S, fd, fs1, fs2, fs3, self.frm()));
    }

    pub(crate) fn emit_fnmsub_s(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FNMSUB, enc::FMT_S, fd, fs1, fs2, fs3, self.frm()));
    }

    pub(crate) fn emit_fnmadd_s(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FNMADD, enc::FMT_S, fd, fs1, fs2, fs3, self.frm()));
    }

    pub(crate) fn emit_fmadd_d(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FMADD, enc::FMT_D, fd, fs1, fs2, fs3, self.frm()));
    }

    pub(crate) fn emit_fmsub_d(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FMSUB, enc::FMT_D, fd, fs1, fs2, fs3, self.frm()));
    }

    pub(crate) fn emit_fnmsub_d(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FNMSUB, enc::FMT_D, fd, fs1, fs2, fs3, self.frm()));
    }

    pub(crate) fn emit_fnmadd_d(&mut self, fd: u8, fs1: u8, fs2: u8, fs3: u8) {
        self.emit_word(enc::fma(enc::fma_op::FNMADD, enc::FMT_D, fd, fs1, fs2, fs3, self.frm()));
    }

    // ── 比较 / 分类 ─────────────────────────────────────────────────

    pub(crate) fn emit_feq_s(&mut self, rd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fcmp(2, enc::FMT_S, rd, fs1, fs2));
    }

    pub(crate) fn emit_feq_d(&mut self, rd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fcmp(2, enc::FMT_D, rd, fs1, fs2));
    }

    pub(crate) fn emit_flt_s(&mut self, rd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fcmp(1, enc::FMT_S, rd, fs1, fs2));
    }

    pub(crate) fn emit_flt_d(&mut self, rd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fcmp(1, enc::FMT_D, rd, fs1, fs2));
    }

    pub(crate) fn emit_fle_s(&mut self, rd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fcmp(0, enc::FMT_S, rd, fs1, fs2));
    }

    pub(crate) fn emit_fle_d(&mut self, rd: u8, fs1: u8, fs2: u8) {
        self.emit_word(enc::fcmp(0, enc::FMT_D, rd, fs1, fs2));
    }

    pub(crate) fn emit_fclass_s(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fclass(enc::FMT_S, rd, fs1));
    }

    pub(crate) fn emit_fclass_d(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fclass(enc::FMT_D, rd, fs1));
    }

    // ── 浮点 → 整数 ─────────────────────────────────────────────────

    pub(crate) fn emit_fcvt_w_s(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_S, 0, rd, fs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_wu_s(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_S, 1, rd, fs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_l_s(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_S, 2, rd, fs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_lu_s(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_S, 3, rd, fs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_w_d(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_D, 0, rd, fs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_wu_d(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_D, 1, rd, fs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_l_d(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_D, 2, rd, fs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_lu_d(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_to_int(enc::FMT_D, 3, rd, fs1, self.frm()));
    }

    // ── 整数 → 浮点 ─────────────────────────────────────────────────

    pub(crate) fn emit_fcvt_s_w(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_S, 0, fd, rs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_s_wu(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_S, 1, fd, rs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_s_l(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_S, 2, fd, rs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_s_lu(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_S, 3, fd, rs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_d_w(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_D, 0, fd, rs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_d_wu(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_D, 1, fd, rs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_d_l(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_D, 2, fd, rs1, self.frm()));
    }

    pub(crate) fn emit_fcvt_d_lu(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fcvt_from_int(enc::FMT_D, 3, fd, rs1, self.frm()));
    }

    // ── 浮点 ↔ 浮点 ─────────────────────────────────────────────────

    /// `fd = (float)fs1`（双精度 → 单精度）
    pub(crate) fn emit_fcvt_s_d(&mut self, fd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_fmt(enc::FMT_S, enc::FMT_D, fd, fs1, self.frm()));
    }

    /// `fd = (double)fs1`（单精度 → 双精度）
    pub(crate) fn emit_fcvt_d_s(&mut self, fd: u8, fs1: u8) {
        self.emit_word(enc::fcvt_fmt(enc::FMT_D, enc::FMT_S, fd, fs1, self.frm()));
    }

    // ── 位搬运 ──────────────────────────────────────────────────────

    pub(crate) fn emit_fmv_x_w(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fmv_x_f(enc::FMT_S, rd, fs1));
    }

    pub(crate) fn emit_fmv_w_x(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fmv_f_x(enc::FMT_S, fd, rs1));
    }

    pub(crate) fn emit_fmv_x_d(&mut self, rd: u8, fs1: u8) {
        self.emit_word(enc::fmv_x_f(enc::FMT_D, rd, fs1));
    }

    pub(crate) fn emit_fmv_d_x(&mut self, fd: u8, rs1: u8) {
        self.emit_word(enc::fmv_f_x(enc::FMT_D, fd, rs1));
    }
}
