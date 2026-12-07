// src/codegen/riscv64/special/bitops.rs
//
// RISC-V 位操作内建函数（`__builtin_clz/ctz/popcount/ffs/parity/clrsb/
// bswap*/abs/rotate*`）的降级实现。
//
// 背景：这些内建在 dcc 的 riscv64 后端此前完全没接线，会退化成对
// `__builtin_clz` 之类符号的普通调用，最终在链接期变成未定义符号。
//
// 策略（与 GCC 一致的分层）：
//   1. 目标 `-march` 含 B（`riscv_has_b`）→ 单条 Zbb/Zbs 指令
//      （clz/clzw/ctz/ctzw/cpop/cpopw/rev8/rol/rolw/ror/rorw）；
//   2. 否则 → 只用 RV64I 基础指令的可移植序列（循环/移位/掩码），
//      不依赖 libgcc，保证在裸机和任何 `-march` 下都能跑。
//
// 寄存器约定：入口 a0 = 第一个实参；临时寄存器只用 t0(x5)/t1(x6)/t2(x7)，
// 且全部在最后一次 `gen_expr` 之后使用，不跨嵌套表达式求值。

use crate::codegen::riscv64::codegen::Riscv64Codegen;
use crate::codegen::riscv64::encoding as enc;
use crate::ir::TypedExpr;

/// a0 / a1 / t0 / t1 / t2
const A0: u8 = 10;
const A1: u8 = 11;
const T0: u8 = 5;
const T1: u8 = 6;
const T2: u8 = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BitOp {
    Clz,
    Ctz,
    Popcount,
    Ffs,
    Parity,
    Clrsb,
    Bswap,
    Abs,
    Rotl,
    Rotr,
}

/// 名字 → (操作, 位宽)
fn classify(name: &str) -> Option<(BitOp, u32)> {
    Some(match name {
        "__builtin_clz" => (BitOp::Clz, 32),
        "__builtin_clzl" => (BitOp::Clz, 64),
        "__builtin_clzll" => (BitOp::Clz, 64),
        "__builtin_ctz" => (BitOp::Ctz, 32),
        "__builtin_ctzl" => (BitOp::Ctz, 64),
        "__builtin_ctzll" => (BitOp::Ctz, 64),
        "__builtin_popcount" => (BitOp::Popcount, 32),
        "__builtin_popcountl" => (BitOp::Popcount, 64),
        "__builtin_popcountll" => (BitOp::Popcount, 64),
        "__builtin_ffs" => (BitOp::Ffs, 32),
        "__builtin_ffsl" => (BitOp::Ffs, 64),
        "__builtin_ffsll" => (BitOp::Ffs, 64),
        "__builtin_parity" => (BitOp::Parity, 32),
        "__builtin_parityl" => (BitOp::Parity, 64),
        "__builtin_parityll" => (BitOp::Parity, 64),
        "__builtin_clrsb" => (BitOp::Clrsb, 32),
        "__builtin_clrsbl" => (BitOp::Clrsb, 64),
        "__builtin_clrsbll" => (BitOp::Clrsb, 64),
        "__builtin_bswap16" => (BitOp::Bswap, 16),
        "__builtin_bswap32" => (BitOp::Bswap, 32),
        "__builtin_bswap64" => (BitOp::Bswap, 64),
        "__builtin_abs" => (BitOp::Abs, 32),
        "__builtin_labs" => (BitOp::Abs, 64),
        "__builtin_llabs" => (BitOp::Abs, 64),
        "__builtin_rotateleft32" => (BitOp::Rotl, 32),
        "__builtin_rotateleft64" => (BitOp::Rotl, 64),
        "__builtin_rotateright32" => (BitOp::Rotr, 32),
        "__builtin_rotateright64" => (BitOp::Rotr, 64),
        _ => return None,
    })
}

impl Riscv64Codegen {
    #[inline]
    fn has_zbb(&self) -> bool {
        // `-march=rv64gc` 不含 B；`rv64gcb`/`rv64gc_zbb` 才为真。
        self._target.riscv_has_b
    }

    /// 把 a0 规范化为 32 位零扩展（无符号 32 位语义的前提）。
    fn zext32_a0(&mut self) {
        self.emit_slli(A0, A0, 32);
        self.emit_srli(A0, A0, 32);
    }

    /// 把 a0 规范化为 32 位符号扩展（有符号 32 位语义的前提）。
    fn sext32_a0(&mut self) {
        self.emit_slli(A0, A0, 32);
        self.emit_srai(A0, A0, 32);
    }

    /// 位操作内建统一入口；返回 true 表示已处理（调用方不应再发 jal）。
    pub(crate) fn gen_bitops_builtin(&mut self, name: &str, args: &[TypedExpr]) -> bool {
        let Some((op, bits)) = classify(name) else {
            return false;
        };
        if args.is_empty() {
            return false;
        }
        let needs_two = matches!(op, BitOp::Rotl | BitOp::Rotr);
        if needs_two && args.len() < 2 {
            return false;
        }

        // 第一个实参 → a0
        self.gen_expr(&args[0]);
        match op {
            BitOp::Rotl | BitOp::Rotr => {
                // t0 = x, 然后 a0 = n → a1 = n, a0 = x
                self.emit_mv(T0, A0);
                self.gen_expr(&args[1]);
                self.emit_mv(A1, A0);
                self.emit_mv(A0, T0);
                self.gen_rotate(op == BitOp::Rotl, bits);
            },
            BitOp::Abs => {
                self.sext32_a0_or_64(bits);
                self.gen_abs();
            },
            BitOp::Clrsb => {
                self.sext32_a0_or_64(bits);
                self.gen_clrsb(bits);
            },
            BitOp::Bswap => self.gen_bswap(bits),
            BitOp::Clz => self.gen_clz(bits),
            BitOp::Ctz => self.gen_ctz(bits),
            BitOp::Popcount => self.gen_popcount(bits),
            BitOp::Ffs => self.gen_ffs(bits),
            BitOp::Parity => {
                self.gen_popcount(bits);
                self.emit_andi(A0, A0, 1);
            },
        }
        true
    }

    fn sext32_a0_or_64(&mut self, bits: u32) {
        if bits == 32 {
            self.sext32_a0();
        }
    }

    /// `clz`：B 扩展单条；否则"右移计数 → bits - count"。
    fn gen_clz(&mut self, bits: u32) {
        if self.has_zbb() {
            let word = if bits == 32 {
                enc::clzw(A0, A0)
            } else {
                enc::clz(A0, A0)
            };
            self.emit_word(word);
            return;
        }
        if bits == 32 {
            self.zext32_a0();
        }
        let l_loop = self.fresh_label("clz_loop");
        let l_test = self.fresh_label("clz_test");
        self.li_reg(T0, 0);
        self.j(&l_test);
        self.label(&l_loop);
        self.emit_srli(A0, A0, 1);
        self.emit_addi(T0, T0, 1);
        self.label(&l_test);
        self.emit_bnez(A0, &l_loop);
        self.li_reg(T1, bits as i32);
        self.emit_sub(A0, T1, T0);
    }

    /// `ctz`：B 扩展单条；否则逐位测试，最多 bits 次（x==0 时得 bits）。
    fn gen_ctz(&mut self, bits: u32) {
        if self.has_zbb() {
            let word = if bits == 32 {
                enc::ctzw(A0, A0)
            } else {
                enc::ctz(A0, A0)
            };
            self.emit_word(word);
            return;
        }
        if bits == 32 {
            self.zext32_a0();
        }
        let l_loop = self.fresh_label("ctz_loop");
        let l_done = self.fresh_label("ctz_done");
        self.li_reg(T0, 0);
        self.li_reg(T2, bits as i32);
        self.label(&l_loop);
        self.emit_andi(T1, A0, 1);
        self.emit_bnez(T1, &l_done);
        self.emit_srli(A0, A0, 1);
        self.emit_addi(T0, T0, 1);
        self.emit_bne(T0, T2, &l_loop);
        self.label(&l_done);
        self.emit_mv(A0, T0);
    }

    /// `popcount`：B 扩展单条；否则逐位累加。
    fn gen_popcount(&mut self, bits: u32) {
        if self.has_zbb() {
            let word = if bits == 32 {
                enc::cpopw(A0, A0)
            } else {
                enc::cpop(A0, A0)
            };
            self.emit_word(word);
            return;
        }
        if bits == 32 {
            self.zext32_a0();
        }
        let l_loop = self.fresh_label("pop_loop");
        self.li_reg(T0, 0);
        self.label(&l_loop);
        self.emit_andi(T1, A0, 1);
        self.emit_add(T0, T0, T1);
        self.emit_srli(A0, A0, 1);
        self.emit_bnez(A0, &l_loop);
        self.emit_mv(A0, T0);
    }

    /// `ffs`：0 → 0；否则 ctz + 1。
    fn gen_ffs(&mut self, bits: u32) {
        if bits == 32 {
            self.zext32_a0();
        }
        let l_loop = self.fresh_label("ffs_loop");
        let l_found = self.fresh_label("ffs_found");
        let l_end = self.fresh_label("ffs_end");
        self.li_reg(T0, 0);
        self.li_reg(T2, bits as i32);
        self.label(&l_loop);
        self.emit_andi(T1, A0, 1);
        self.emit_bnez(T1, &l_found);
        self.emit_srli(A0, A0, 1);
        self.emit_addi(T0, T0, 1);
        self.emit_bne(T0, T2, &l_loop);
        // 全零：ffs(0) == 0
        self.li_a0(0);
        self.j(&l_end);
        self.label(&l_found);
        self.emit_addi(A0, T0, 1);
        self.label(&l_end);
    }

    /// `clrsb(x) = clz(x ^ (x >> (bits-1))) - 1`
    fn gen_clrsb(&mut self, bits: u32) {
        self.emit_srai(T0, A0, (bits - 1) as u8);
        self.emit_xor(A0, A0, T0);
        self.gen_clz(bits);
        self.emit_addi(A0, A0, -1);
    }

    /// `abs(x)`（有符号）：x < 0 时取负。
    fn gen_abs(&mut self) {
        let l_done = self.fresh_label("abs_done");
        self.emit_bge_label(A0, 0, &l_done);
        self.emit_neg(A0, A0);
        self.label(&l_done);
    }

    /// 字节序反转：B 扩展用 `rev8` + 右移；否则逐字节拼装。
    fn gen_bswap(&mut self, bits: u32) {
        if self.has_zbb() {
            self.emit_word(enc::rev8(A0, A0));
            match bits {
                16 => self.emit_srli(A0, A0, 48),
                32 => self.emit_srli(A0, A0, 32),
                _ => {},
            }
            return;
        }
        let n = (bits / 8) as usize;
        self.li_reg(T0, 0);
        for i in 0..n {
            let src_shift = (8 * i) as u8;
            let dst_shift = (8 * (n - 1 - i)) as u8;
            if src_shift == 0 {
                self.emit_mv(T1, A0);
            } else {
                self.emit_srli(T1, A0, src_shift);
            }
            self.emit_andi(T1, T1, 0xff);
            if dst_shift != 0 {
                self.emit_slli(T1, T1, dst_shift);
            }
            self.emit_or(T0, T0, T1);
        }
        self.emit_mv(A0, T0);
        if bits == 16 {
            self.zext32_a0();
        }
    }

    /// 循环移位：`x` 已在 a0，`n` 已在 a1。
    fn gen_rotate(&mut self, left: bool, bits: u32) {
        if bits == 32 {
            self.zext32_a0();
        }
        if self.has_zbb() {
            let word = match (left, bits) {
                (true, 32) => enc::rolw(A0, A0, A1),
                (true, _) => enc::rol(A0, A0, A1),
                (false, 32) => enc::rorw(A0, A0, A1),
                (false, _) => enc::ror(A0, A0, A1),
            };
            self.emit_word(word);
            return;
        }
        let mask = (bits - 1) as i32;
        // n &= bits-1
        self.emit_andi(A1, A1, mask);
        if left {
            self.emit_sll(T0, A0, A1);
        } else {
            self.emit_srl(T0, A0, A1);
        }
        self.li_reg(T2, bits as i32);
        self.emit_sub(T2, T2, A1);
        self.emit_andi(T2, T2, mask);
        if left {
            self.emit_srl(A1, A0, T2);
        } else {
            self.emit_sll(A1, A0, T2);
        }
        self.emit_or(A0, T0, A1);
        if bits == 32 {
            self.zext32_a0();
        }
    }
}
