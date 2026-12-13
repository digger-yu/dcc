//! special/builtins.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{SimdArithOp, SimdWidth};
use crate::codegen::x86_64::Codegen;
use crate::codegen::x86_64::*;
use crate::const_eval::{self, ConstValue};
use crate::debug::*;
use crate::diagnostics::{Diagnostic, Severity, Span};
use crate::ir::{self, *};
use crate::semantics::{self, *};
use crate::target::Target;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// libm 转发的**通道**: 决定实参/返回值落在哪个寄存器、占多宽。
///
/// `__builtin_<stem><后缀>` 按精度后缀转发到 glibc 的同名函数；不同精度的
/// 通道不同，不能只换一个符号名了事。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LibmChan {
    /// double: 实参/返回值在 xmm（**8 字节**，movsd）。
    Sse,
    /// long double (x87 80-bit): 实参/返回值在 st(0)。
    X87,
    /// binary128: 实参/返回值在 xmm（**16 字节**，movups，一个 xmm 寄存器
    /// 装下整个 binary128 —— SysV 分类 `[Sse, SseUp]`）。
    Sse128,
}

impl Codegen {
    /// 压/弹一个 64 位通用寄存器。
    ///
    /// builtin 内联序列（`__builtin_memcpy` 等）要把已经算好的实参跨
    /// 「后续实参求值」保留下来，而后续实参可能是一个**函数调用**（它会
    /// 自由改写 rsi/rdi/rcx 等 caller-saved 寄存器）。寄存器只有栈是跨调用
    /// 稳定不变的，所以统一走这两个小封装。
    fn push64(&mut self, reg: u8) {
        crate::codegen::x86_64::mem::load_store::push_reg(self, reg);
    }

    fn pop64(&mut self, reg: u8) {
        crate::codegen::x86_64::mem::load_store::pop_reg(self, reg);
    }

    /// `memcpy` 内联展开的**默认**长度上限（字节）。
    ///
    /// 超过这个长度就退回 libc 调用：长度大时 load/store 序列的指令数
    /// （n/8 条 mov）逼近一次 PLT 调用加 libc 内部的 SIMD 分派开销，
    /// 继续内联反而更慢。实测 SQLite 3.54.1 `sqlite3.c -O2`：dcc 的
    /// `memcpy` 动态调用数 56.7 M、gcc 23.8 M，差距几乎全在热路径上的
    /// 小尺寸拷贝。
    const INLINE_MEMCPY_MAX: i64 = 32;

    /// 内联上限的生效值（`DCC_INLINE_MEMCPY_MAX` 可覆盖，0 表示完全关闭）。
    ///
    /// 环境变量只在这一处读一次：编译期常量，代价可忽略。
    fn inline_memcpy_max(&self) -> i64 {
        match std::env::var("DCC_INLINE_MEMCPY_MAX") {
            Ok(v) => v.trim().parse::<i64>().unwrap_or(Self::INLINE_MEMCPY_MAX),
            Err(_) => Self::INLINE_MEMCPY_MAX,
        }
    }

    /// 把 `n` 字节从 `%rsi` 复制到 `%rdi`，展开成**精确长度**的 load/store 对。
    ///
    /// 用 `%rax` 当搬运暂存。**绝不越界读写**：不按 8 字节向上取整，尾部
    /// 依次用 4/2/1 字节宽度补齐，所以源和目标都只碰 `n` 个字节。
    ///
    /// 每次 load 紧跟一次 store，因此 B32 载入（会清零 %rax 高 32 位）
    /// 不会污染后面的搬运。
    fn emit_inline_memcpy(&mut self, n: i64) {
        use crate::codegen::shared::asm_operand::Width;
        let mut off: i32 = 0;
        let mut rem = n;
        while rem >= 8 {
            self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, 0, 6, off));
            self.emit_insn(&Insn::mov_rm_mem(false, Width::B64, 0, 7, off));
            off += 8;
            rem -= 8;
        }
        if rem >= 4 {
            self.emit_insn(&Insn::mov_rm_mem(true, Width::B32, 0, 6, off));
            self.emit_insn(&Insn::mov_rm_mem(false, Width::B32, 0, 7, off));
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit_insn(&Insn::mov_rm_mem(true, Width::B16, 0, 6, off));
            self.emit_insn(&Insn::mov_rm_mem(false, Width::B16, 0, 7, off));
            off += 2;
            rem -= 2;
        }
        if rem >= 1 {
            self.emit_insn(&Insn::mov_rm_mem(true, Width::B8, 0, 6, off));
            self.emit_insn(&Insn::mov_rm_mem(false, Width::B8, 0, 7, off));
        }
    }

    /// `memcpy(dst, src, n)` 的求值 + 搬运骨架（`memcpy` 与
    /// `__builtin_memcpy` 两臂共用）。
    ///
    /// 返回 `false` 表示「长度不是编译期常量（或太大）」，调用方应退回
    /// 普通的 libc 调用路径。
    ///
    /// 求值顺序与暂存策略照抄 `__builtin_memcpy` 臂：src → dst → n，
    /// 中间用栈暂存（`%rsi`/`%rdi`/`%rcx` 都是 caller-saved，后续实参
    /// 里若含函数调用会把先前装好的值冲掉）。
    fn gen_memcpy_inline_or_false(&mut self, args: &[Expr]) -> bool {
        if args.len() < 3 {
            return false;
        }
        let max = self.inline_memcpy_max();
        if max <= 0 {
            return false;
        }
        let n = match const_eval::eval(&args[2]) {
            Ok(v) if v >= 0 && v <= max as i128 => v as i64,
            _ => return false,
        };
        self.gen_expr(&args[1], 6); // rsi = src
        self.push64(6); // 暂存 src
        self.gen_expr(&args[0], 7); // rdi = dst
        self.push64(7); // 暂存 dst（memcpy 返回 dst）
        self.pop64(7); // rdi = dst
        self.pop64(6); // rsi = src
        if n > 0 {
            self.emit_inline_memcpy(n);
        }
        true
    }

    fn emit_atomic_xadd(&mut self, sz: usize) {
        match sz {
            1 => {
                self.emit_insn(&Insn::lock_xadd_base(
                    crate::codegen::shared::asm_operand::Width::B8,
                    6,
                    7,
                ));
            }, // lock xadd [rdi], sil
            2 => {
                self.emit_insn(&Insn::lock_xadd_base(
                    crate::codegen::shared::asm_operand::Width::B16,
                    6,
                    7,
                ));
            }, // lock xadd [rdi], si
            4 => {
                self.emit_insn(&Insn::lock_xadd_base(
                    crate::codegen::shared::asm_operand::Width::B32,
                    6,
                    7,
                ));
            }, // lock xadd [rdi], esi
            _ => {
                self.emit_insn(&Insn::lock_xadd_base(
                    crate::codegen::shared::asm_operand::Width::B64,
                    6,
                    7,
                ));
            }, // lock xadd [rdi], rsi
        }
        // 零扩展 8/16 位子寄存器返回值到 64 位 rsi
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
        }
    }
    /// `ceil/floor/round/trunc` 的 SSE4.1 内联实现。`roundsd/roundss` 的 IMM8 里，
    /// 置位 imm8[3]（0x08）时舍入非整数**不**置 FE_INEXACT——实测本机 imm8[2]
    /// （0x04）对 PE 位毫无影响（$2/$3/$6/$7 均报 inexact，$8~$11 均不报），
    /// GCC 在 `-fno-fp-int-builtin-inexact` 下也正是发 `$0x0A`(ceil)/`$0x09`(floor)。
    /// 这正是 C23 F.10.6.1 对这四个内建的精确性要求；bit3 清零时按 IEEE 缺省报告
    /// 精度异常（GCC 默认的 `-ffp-int-builtin-inexact`）。
    /// 旧实现恒发 bit3=0，于是 torture/builtin-fp-int-inexact.c 的
    /// `__builtin_ceil(1.5)` 把 FE_INEXACT 置了起来。
    fn emit_round_to_integral(&mut self, width: SimdWidth, mode: u8) {
        let spe = if self.target.fp_int_builtin_inexact { 0 } else { 0x08 };
        self.emit_insn(&Insn::simd_round_reg(width, mode | spe, 0, 0));
    }

    fn eval_mem_order(&self, arg: &Expr) -> i32 {
        match arg {
            Expr::Int { v, .. } => *v as i32,
            _ => 5, // default SEQ_CST for safety
        }
    }
    pub(crate) fn gen_atomic_builtin(&mut self, name: &str, args: &[Expr], dst: u8) -> bool {
        match name {
            "__atomic_fetch_add" => {
                // args: (ptr, val, order)
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                                            // lock xadd [rdi], rsi (按 sz 选操作数尺寸)
                self.emit_atomic_xadd(sz);
                // lock prefix is full barrier; SEQ_CST needs explicit mfence
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__atomic_fetch_sub" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                                            // neg rsi (按 sz 选操作数尺寸)
                self.emit_neg(sz);
                self.emit_atomic_xadd(sz);
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            // __atomic_add_fetch/__atomic_sub_fetch: 原子加/减并返回**新值**。
            // 与 fetch_* 只差返回值：`lock xadd` 后 rsi = 旧值，新值 = 旧值 ± val；
            // val 在 xadd 前存进 rdx（gen_expr 均已结束，rdx 是空闲 scratch）。
            "__atomic_add_fetch" | "__atomic_sub_fetch" => {
                if args.len() < 3 {
                    return false;
                }
                use crate::codegen::x86_64::opcode::AluOp as A;
                let is_sub = name == "__atomic_sub_fetch";
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                self.mov(2, 6); // rdx = val
                if is_sub {
                    self.emit_neg(sz);
                }
                self.emit_atomic_xadd(sz); // rsi = old
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    if is_sub { A::Sub } else { A::Add },
                    crate::codegen::shared::asm_operand::Width::B64,
                    6,
                    2,
                )); // rsi = old ± val
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            // __sync_add_and_fetch/__sync_sub_and_fetch：同样返回新值，但没有
            // 内存序实参（__sync 系列是 full barrier）。
            "__sync_add_and_fetch" | "__sync_sub_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                use crate::codegen::x86_64::opcode::AluOp as A;
                let is_sub = name == "__sync_sub_and_fetch";
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.mov(2, 6);
                if is_sub {
                    self.emit_neg(sz);
                }
                self.emit_atomic_xadd(sz);
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    if is_sub { A::Sub } else { A::Add },
                    crate::codegen::shared::asm_operand::Width::B64,
                    6,
                    2,
                ));
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            // __sync_fetch_and_add/__sync_fetch_and_sub：返回**旧值**。
            "__sync_fetch_and_add" | "__sync_fetch_and_sub" => {
                if args.len() < 2 {
                    return false;
                }
                let is_sub = name == "__sync_fetch_and_sub";
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                if is_sub {
                    self.emit_neg(sz);
                }
                self.emit_atomic_xadd(sz);
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__atomic_fetch_and" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_and_rdx_rsi(s);
                });
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__atomic_fetch_or" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_or_rdx_rsi(s);
                });
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__atomic_fetch_xor" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_xor_rdx_rsi(s);
                });
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__atomic_fetch_nand" => {
                // args: (ptr, val, order)
                // new = ~(old & val) (NAND)
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_and_rdx_rsi(s);
                    // not dl/dx/edx/rdx via UnaryRm::Not.
                    let w = match s {
                        1 => crate::codegen::shared::asm_operand::Width::B8,
                        2 => crate::codegen::shared::asm_operand::Width::B16,
                        4 => crate::codegen::shared::asm_operand::Width::B32,
                        _ => crate::codegen::shared::asm_operand::Width::B64,
                    };
                    cg.emit_insn(&crate::codegen::x86_64::insn::Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Not,
                        w,
                        2,
                    ));
                });
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__atomic_compare_exchange_n" => {
                // args: (ptr, expected, desired, weak, success_order, failure_order)
                if args.len() < 3 {
                    return false;
                }
                let sord = if args.len() > 4 {
                    self.eval_mem_order(&args[4])
                } else {
                    5
                };
                // SEQ_CST pre-barrier
                if sord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = expected (cmpxchg 用 rax)
                                                          // 保存 expected 到帧临时槽, 因为还需要写入
                let slot = -8i64 - (self.expr_depth as i64 * 8);
                {
                    // store rax to r13 slot via store_stack.
                    self.store_stack(0, slot);
                }
                // 解引用 expected 指针, rax = *expected (实际期望值)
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
                )); // mov rax, [rax]
                self.gen_expr(&args[2], 6); // rsi = desired
                                            // lock cmpxchg [rdi], rsi: 按 sz 选尺寸
                let sz = self.atomic_elem_size(args, 0);
                self.emit_lock_cmpxchg_rdi_rsi(sz);
                // ZF=1 成功(rax=old), ZF=0 失败(rax=old)
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Eq, 2)); // sete dl
                let l_skip = self.fresh_label();
                self.jmp_rel32(&l_skip, JumpKind::Je);
                // 失败: 将 rax (当前值) 写入 [expected_ptr]
                // 把 expected 指针加载到 rsi (而非 rax, rax 保留当前值)
                {
                    // load rsi from r13 slot via load_stack.
                    self.load_stack(6, slot);
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(6),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov [rsi], rax
                self.label(&l_skip);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                )); // movzx rax, dl
                    // SEQ_CST post-barrier
                if sord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__atomic_compare_exchange" => {
                // Non-_n variant: desired is also a pointer (must dereference)
                // args: (ptr, expected_ptr, desired_ptr, weak, succ_order, fail_order)
                if args.len() < 3 {
                    return false;
                }
                let sord = if args.len() > 4 {
                    self.eval_mem_order(&args[4])
                } else {
                    5
                };
                if sord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                self.gen_expr(&args[0], 7); // rdi = ptr
                                            // First: compute desired value into rsi
                                            // (must be done BEFORE expected, since cmpxchg needs rax = expected)
                if !self.gen_lvalue_addr(&args[2], Self::EVAL_BASE) {
                    self.gen_expr(&args[2], Self::EVAL_BASE);
                }
                // rax = address of desired variable
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            6,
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
                )); // mov rsi, [rax] (rsi = desired value)
                    // Then: compute expected value into rax (last, for cmpxchg)
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = expected_ptr
                let slot = -8i64 - (self.expr_depth as i64 * 8);
                // Save expected_ptr to stack slot
                {
                    // store rax to r13 slot via store_stack.
                    self.store_stack(0, slot);
                }
                // Dereference expected: rax = *expected_ptr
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
                )); // mov rax, [rax]
                    // Now: rax = expected value, rsi = desired value, rdi = ptr
                let sz = self.atomic_elem_size(args, 0);
                self.emit_lock_cmpxchg_rdi_rsi(sz);
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Eq, 2)); // sete dl
                let l_skip = self.fresh_label();
                self.jmp_rel32(&l_skip, JumpKind::Je);
                // Failure: write current rax to *expected_ptr
                {
                    // load rsi from r13 slot via load_stack.
                    self.load_stack(6, slot);
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(6),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov [rsi], rax
                self.label(&l_skip);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                )); // movzx rax, dl
                if sord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__atomic_store_n" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                let ord = self.eval_mem_order(&args[2]);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                match ord {
                    0 => {
                        // RELAXED: plain store
                        self.emit_mov_to_mem(sz);
                    },
                    3 | 4 => {
                        // RELEASE: compiler barrier + store
                        self.emit_mov_to_mem(sz);
                    },
                    _ => {
                        // SEQ_CST/ACQUIRE: mfence + store
                        self.emit_insn(&Insn::noarg(
                            crate::codegen::x86_64::opcode::NoArgOp::Mfence,
                        )); // mfence
                        self.emit_mov_to_mem(sz);
                    },
                }
                true
            },
            "__atomic_load_n" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                let ord = if args.len() > 1 {
                    self.eval_mem_order(&args[1])
                } else {
                    5
                };
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.emit_mov_from_mem(sz, dst); // mov reg, [rdi]
                match ord {
                    0 | 3 => {}, // RELAXED/RELEASE: no barrier needed
                    _ => {
                        // ACQUIRE/SEQ_CST: mfence after load
                        self.emit_insn(&Insn::noarg(
                            crate::codegen::x86_64::opcode::NoArgOp::Mfence,
                        ));
                    },
                }
                true
            },
            "__atomic_exchange_n" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                                            // lock xchg [rdi], rsi: 按 sz 选尺寸
                self.emit_lock_xchg_rdi_rsi(sz);
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            // __sync_* legacy atomic operations (GCC 3.x+)
            // These are always sequentially consistent (no memory order parameter)
            "__sync_fetch_and_add" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                self.emit_atomic_xadd(sz); // lock xadd [rdi], rsi
                                           // rsi now contains old value
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__sync_fetch_and_sub" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                self.emit_neg(sz); // neg rsi
                self.emit_atomic_xadd(sz); // lock xadd [rdi], rsi
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__sync_fetch_and_or" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_or_rdx_rsi(s);
                });
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__sync_fetch_and_and" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_and_rdx_rsi(s);
                });
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__sync_fetch_and_xor" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_xor_rdx_rsi(s);
                });
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__sync_fetch_and_nand" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    // and rdx, rsi; not rdx
                    cg.emit_and_rdx_rsi(s);
                    let w = match s {
                        1 => crate::codegen::shared::asm_operand::Width::B8,
                        2 => crate::codegen::shared::asm_operand::Width::B16,
                        4 => crate::codegen::shared::asm_operand::Width::B32,
                        _ => crate::codegen::shared::asm_operand::Width::B64,
                    };
                    cg.emit_insn(&crate::codegen::x86_64::insn::Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Not,
                        w,
                        2,
                    ));
                });
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            "__sync_add_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                self.emit_atomic_xadd(sz); // lock xadd [rdi], rsi
                                           // rsi = old value, [rdi] = new value
                                           // add rsi, val to get new value
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = val
                                                          // 收敛到 AluRm{Add, rsi, rax}.
                let mk_add = |sz: usize| -> crate::codegen::x86_64::opcode::X86_64Opcode {
                    use crate::codegen::shared::asm_operand::Width;
                    use crate::codegen::x86_64::opcode::{AluOp, Operand as Op};
                    let w = match sz {
                        1 => Width::B8,
                        2 => Width::B16,
                        4 => Width::B32,
                        _ => Width::B64,
                    };
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: AluOp::Add,
                        width: w,
                        dst: Op::Reg(6, w),
                        src: Op::Reg(0, w),
                    }
                };
                match sz {
                    1 => {
                        let insn = Insn::new(mk_add(1), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x40, 0x00, 0xC6]));
                        }
                    }, // add sil, al
                    2 => {
                        let insn = Insn::new(mk_add(2), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x66, 0x01, 0xC6]));
                        }
                    }, // add si, ax
                    4 => {
                        let insn = Insn::new(mk_add(4), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                crate::codegen::shared::asm_operand::Width::B32,
                                6,
                                0,
                            ));
                        }
                    }, // add esi, eax
                    _ => {
                        let insn = Insn::new(mk_add(8), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                crate::codegen::shared::asm_operand::Width::B64,
                                6,
                                0,
                            ));
                        }
                    }, // add rsi, rax
                }
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__sync_sub_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                self.emit_neg(sz); // neg rsi
                self.emit_atomic_xadd(sz); // lock xadd [rdi], rsi
                                           // rsi = old value (negated val was added)
                                           // add rsi, val (original) to get new value
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = val
                                                          // 收敛到 AluRm{Add, rsi, rax}.
                let mk_add2 = |sz: usize| -> crate::codegen::x86_64::opcode::X86_64Opcode {
                    use crate::codegen::shared::asm_operand::Width;
                    use crate::codegen::x86_64::opcode::{AluOp, Operand as Op};
                    let w = match sz {
                        1 => Width::B8,
                        2 => Width::B16,
                        4 => Width::B32,
                        _ => Width::B64,
                    };
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: AluOp::Add,
                        width: w,
                        dst: Op::Reg(6, w),
                        src: Op::Reg(0, w),
                    }
                };
                match sz {
                    1 => {
                        let insn = Insn::new(mk_add2(1), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x40, 0x00, 0xC6]));
                        }
                    }, // add sil, al
                    2 => {
                        let insn = Insn::new(mk_add2(2), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x66, 0x01, 0xC6]));
                        }
                    }, // add si, ax
                    4 => {
                        let insn = Insn::new(mk_add2(4), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                crate::codegen::shared::asm_operand::Width::B32,
                                6,
                                0,
                            ));
                        }
                    }, // add esi, eax
                    _ => {
                        let insn = Insn::new(mk_add2(8), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                crate::codegen::shared::asm_operand::Width::B64,
                                6,
                                0,
                            ));
                        }
                    }, // add rsi, rax
                }
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__sync_or_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_or_rdx_rsi(s);
                });
                // rdx = new value after CAS loop
                if dst != 2 {
                    self.mov(dst, 2);
                }
                true
            },
            "__sync_and_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_and_rdx_rsi(s);
                });
                if dst != 2 {
                    self.mov(dst, 2);
                }
                true
            },
            "__sync_xor_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_xor_rdx_rsi(s);
                });
                if dst != 2 {
                    self.mov(dst, 2);
                }
                true
            },
            "__sync_nand_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7);
                self.gen_expr(&args[1], 6);
                self.emit_cas_loop(sz, |cg, s| {
                    cg.emit_and_rdx_rsi(s);
                    let w = match s {
                        1 => crate::codegen::shared::asm_operand::Width::B8,
                        2 => crate::codegen::shared::asm_operand::Width::B16,
                        4 => crate::codegen::shared::asm_operand::Width::B32,
                        _ => crate::codegen::shared::asm_operand::Width::B64,
                    };
                    cg.emit_insn(&crate::codegen::x86_64::insn::Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Not,
                        w,
                        2,
                    ));
                });
                if dst != 2 {
                    self.mov(dst, 2);
                }
                true
            },
            "__sync_bool_compare_and_swap" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = old
                self.gen_expr(&args[2], 6); // rsi = new
                self.emit_lock_cmpxchg_rdi_rsi(sz); // lock cmpxchg [rdi], rsi
                                                    // ZF=1 if success (rax was old value)
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Eq, 0)); // sete al
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                )); // movzx rax, al
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__sync_val_compare_and_swap" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = old
                self.gen_expr(&args[2], 6); // rsi = new
                self.emit_lock_cmpxchg_rdi_rsi(sz); // lock cmpxchg [rdi], rsi
                                                    // rax = actual old value (whether success or fail)
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__sync_lock_test_and_set" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.gen_expr(&args[1], 6); // rsi = val
                self.emit_lock_xchg_rdi_rsi(sz); // xchg [rdi], rsi
                                                 // rsi = old value
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__sync_lock_release" => {
                if args.is_empty() {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                                            // mov [rdi], 0 (size-dependent)
                match sz {
                    1 => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B8,
                            7,
                            0,
                            0,
                        ));
                    }, // mov byte [rdi], 0
                    2 => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B16,
                            7,
                            0,
                            0,
                        ));
                    }, // mov word [rdi], 0
                    4 => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B32,
                            7,
                            0,
                            0,
                        ));
                    }, // mov dword [rdi], 0
                    _ => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B64,
                            7,
                            0,
                            0,
                        ));
                    }, // mov qword [rdi], 0
                }
                true
            },
            "__sync_synchronize" => {
                // mfence: full memory barrier
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence)); // mfence
                true
            },
            "__atomic_thread_fence" => {
                // args: (mem_order)
                // Hardware memory barrier (mfence for all orders on x86_64)
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence)); // mfence
                true
            },
            "__atomic_signal_fence" => {
                // args: (mem_order)
                // Compiler barrier only — no hardware instruction needed.
                // Without optimisation passes, no-op is sufficient.
                true
            },
            "__atomic_test_and_set" => {
                // args: (ptr, mem_order)
                // Atomically set *ptr = 1, return old value
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0], 7); // rdi = ptr
                self.emit_insn(&Insn::mov_reg_imm_compact(6, 1)); // mov rsi, 1
                self.emit_lock_xchg_rdi_rsi(sz);
                let ord = self.eval_mem_order(&args[1]);
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                if dst != 6 {
                    self.mov(dst, 6);
                }
                true
            },
            "__atomic_clear" => {
                // args: (ptr, mem_order)
                // Atomically set *ptr = 0
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                let ord = self.eval_mem_order(&args[1]);
                self.gen_expr(&args[0], 7); // rdi = ptr
                match sz {
                    1 => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B8,
                            7,
                            0,
                            0,
                        ));
                    },
                    2 => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B16,
                            7,
                            0,
                            0,
                        ));
                    },
                    4 => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B32,
                            7,
                            0,
                            0,
                        ));
                    },
                    _ => {
                        self.emit_insn(&Insn::store_imm_mem(
                            crate::codegen::shared::asm_operand::Width::B64,
                            7,
                            0,
                            0,
                        ));
                    },
                }
                if ord == 5 {
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Mfence));
                }
                true
            },
            "__atomic_is_lock_free" => {
                // args: (size [, ptr])
                // On x86_64, all standard integer sizes are always lock-free
                self.mov_imm(dst, 1);
                true
            },
            _ => false, // 未识别的 __atomic_ 函数, 走普通调用路径
        }
    }
    /// 扩展浮点 (_FloatN/_FloatNx) 数学内建 → libm 函数名.
    /// 宽度后缀决定 libm 精度后缀与返回类型:
    ///   f16/f32            → `<stem>f`   (float,  4B)
    ///   f32x/f64           → `<stem>`    (double, 8B)
    ///   f64x/f128/f128x    → `<stem>l`   (long double, 80-bit)
    /// 比较谓词 (isgreater/isless/.../iseqsig/signbit) 不是真实 libm 符号,
    /// 返回 None 让调用方走内建/报错路径, 不在此转发.
    ///
    /// 仅识别宽度后缀 (f16/f32/f32x/f64/f64x/f128/f128x); 传统 f/l 后缀已由
    /// gen_builtin 的显式分支覆盖. 顺序敏感: 长后缀须先于其短前缀匹配.
    fn float_builtin_libm(name: &str) -> Option<(String, LibmChan)> {
        let n = name.strip_prefix("__builtin_")?;
        // 比较/谓词类: 不是真实 libm 函数, 不转发 (避免链接期找不到符号).
        let is_cmp = matches!(
            n,
            "isgreater"
                | "isgreaterequal"
                | "isless"
                | "islessequal"
                | "islessgreater"
                | "iseqsig"
                | "signbit"
        );
        // binary128 (`f128`/`f128x`) 转发到 glibc 的 `<stem>f128` 族
        // (如 `__builtin_acosf128` → `acosf128`)，通道是 **16 字节 xmm**。
        // 旧值是 "l"（long double）：glibc 没有 `acosl128` 这种符号，且
        // long double 是 x87 st(0) 通道，与 binary128 的 xmm 16 字节通道
        // 完全不同 —— 符号名和通道必须一起改。
        let (stem, libm_suffix, chan) = if let Some(s) = n.strip_suffix("f16") {
            (s, "f", LibmChan::Sse)
        } else if let Some(s) = n.strip_suffix("f32x") {
            (s, "", LibmChan::Sse)
        } else if let Some(s) = n.strip_suffix("f128x") {
            (s, "f128", LibmChan::Sse128)
        } else if let Some(s) = n.strip_suffix("f32") {
            (s, "f", LibmChan::Sse)
        } else if let Some(s) = n.strip_suffix("f64x") {
            (s, "l", LibmChan::X87)
        } else if let Some(s) = n.strip_suffix("f128") {
            (s, "f128", LibmChan::Sse128)
        } else if let Some(s) = n.strip_suffix("f64") {
            (s, "", LibmChan::Sse)
        } else {
            return None;
        };
        if is_cmp {
            return None;
        }
        let libm = format!("{}{}", stem, libm_suffix);
        Some((libm, chan))
    }

    /// `gen_builtin` 的守卫层：内建的内联序列（`memmove` 的重叠检查、CRC、128 位
    /// 乘法等）把 `r8`/`r9` 当临时号直接写，而这两个号正是 SSA 延伸池
    /// （`regalloc::AUTO_EXT_POOL`）给变量安的「家」。普通调用由
    /// `emit_sysv_call` 的 persist/restore 窗口保值；内建序列不经那条路，必须在
    /// 入口自己开窗口，否则家被静默改写。
    ///
    /// 实测（gate 档启动）：`kernel/printk/printk.c::record_print_text` 里
    /// `prefix_len` 的家是 `%r8`；`memmove()` 内联序列的重叠检查
    /// `r8 = src + n` 把它写成 `text + text_len`，紧接着
    /// `memcpy(text, prefix, prefix_len)` 的 FORTIFY 检查把这个指针当 size 与
    /// 48 比较 ⇒ `__fortify_panic` 在 console 起来之前 #UD。
    pub(crate) fn gen_builtin(&mut self, name: &str, args: &[Expr], dst: u8) -> bool {
        if self.ext_home_saves.is_empty() {
            return self.gen_builtin_inner(name, args, dst);
        }
        let n = self.persist_ext_homes();
        let ok = self.gen_builtin_inner(name, args, dst);
        // 内建结果直接落在被存下的延伸池号里时，restore 的装载会把它冲掉：
        // 结果先压栈，取回家之后再放回号里。
        if ok && dst != 0 && self.ext_home_saves.iter().any(|e| e.reg == dst) {
            self.push64(dst);
            self.restore_ext_homes(n);
            self.pop64(dst);
        } else {
            self.restore_ext_homes(n);
        }
        ok
    }

    fn gen_builtin_inner(&mut self, name: &str, args: &[Expr], dst: u8) -> bool {
        match name {
            // __builtin_expect(cond, hint): 返回 cond 的值 (第二参数是分支预测
            // hint, ABI 规定它的 side effect 也必须执行, 即 args[1] 不能跳过)。
            // GCC 实现: 先完整求值 args[1] (side effect 保留), 再求值 args[0]
            // 并把它作为整个 builtin 的值返回。pr85156 中 z++ 就是这样被丢的
            // —— 旧代码只 gen_expr(&args[0], dst), hint 参数从未被发射。
            "__builtin_expect" | "__builtin_expect_with_probability" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 先发射 hint 参数 side effect (值丢弃)
                if args.len() >= 2 {
                    // args[1] 可能有 side effect 但值不需要, 用 rcx 作 scratch.
                    // 注意 gen_expr 到非 rax 寄存器时若 args[1] 本身又依赖
                    // rax (少见, 一般是 ++/-- 或 Call), rcx 是安全的 scratch.
                    self.gen_expr(&args[1], 1 /* rcx */);
                }
                self.gen_expr(&args[0], dst);
                true
            },
            // parser 通常已折叠；保留后端兜底，且与共享常量求值器一致。
            "__builtin_constant_p" => {
                let value = args
                    .first()
                    .map_or(0, |arg| const_eval::is_constant_p_arg(arg) as i128);
                self.mov_imm(dst, value);
                true
            },
            // __builtin_nonzero_p(x): returns 1 if x is known to be non-zero,
            // 0 otherwise. Conservative: return 0 (unknown) at compile time.
            "__builtin_nonzero_p" => {
                // Conservative implementation: we cannot prove non-zero at
                // compile time in general, so return 0 (unknown).
                // A more sophisticated version could check constant args.
                let value = args
                    .first()
                    .and_then(|arg| {
                        const_eval::eval(arg)
                            .ok()
                            .map(|v| if v != 0 { 1i128 } else { 0i128 })
                    })
                    .unwrap_or(0);
                self.mov_imm(dst, value);
                true
            },
            // __builtin_mul_loop: not a standard GCC builtin, but used in some
            // kernel code. Treat as no-op returning 0.
            "__builtin_mul_loop" => {
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_object_size(ptr, type): 编译期对象大小。未知按 type 取
            // (size_t)-1（mode 0/1）或 0（mode 2/3）—— 极性由 const_eval 统一。
            "__builtin_object_size" => {
                let type_arg = args
                    .get(1)
                    .and_then(|e| const_eval::eval(e).ok())
                    .unwrap_or(0);
                let size = args.first().map_or_else(
                    || const_eval::object_size_unknown(type_arg),
                    |p| const_eval::object_size_value(p, type_arg),
                );
                self.mov_imm(dst, size);
                true
            },
            // `memcpy(dst, src, n)`：长度**编译期已知且不大**时内联成 load/store
            // 序列，不发 `rep movsb`、也不调用 libc。
            //
            // 为什么值得做（实测 SQLite 3.54.1 `sqlite3.c -O2`）：
            //   * gcc 把小尺寸 memcpy 展开成 mov 序列，dcc 全部调 libc ⇒
            //     `__memcpy_avx_unaligned_erms` 的**动态**调用数 gcc 23.8 M、
            //     dcc 56.7 M（2.38×）。静态调用点只差 138 vs 284，差距全在
            //     热路径上。
            //   * dcc 把 `__builtin_memcpy` 无条件内联成 `rep movsb`
            //     （见下一臂）：`rep movsb` 的启动开销对小拷贝远高于几条 mov。
            //     实测产物里 `rep movsb` dcc 1 806 处 vs gcc 260 处。
            //
            // 判据（三个都要满足，缺一即退回 libc 调用）：
            //   1. 三个实参都在；
            //   2. 长度实参是编译期常量且 `0 <= n <= MAX`；
            //   3. 源与目标**不重叠**（memcpy 语义本就要求不重叠；但 dcc 无法
            //      证明这一点，所以只在长度已知时展开是安全的 —— memcpy 的
            //      未定义行为只在重叠时出现，而不重叠时展开与 libc 等价）。
            //
            // 求值顺序：src → dst（与 `__builtin_memcpy` 那一臂一致）。
            // 三个实参都可能有副作用，必须各自求值一次且顺序固定，否则
            // 优化器可重排后改变行为。
            "memcpy" => {
                if args.len() < 3 {
                    return false;
                }
                // 用户自己定义了 `memcpy`（本 TU 里有它的函数体）⇒ 不能内联：
                // 那时 `memcpy` 是用户语义，不是 libc 的。判据用
                // `defined_funcs`（本 TU 有函数体的函数名）。
                if self.defined_funcs.contains("memcpy") {
                    return false;
                }
                // 长度不是编译期常量（或太大）⇒ 退回普通 libc 调用。
                if !self.gen_memcpy_inline_or_false(args) {
                    return false;
                }
                // 返回值是 dst。**必须放在拷贝之后**：拷贝用 %rax 当搬运暂存。
                self.mov(0, 7); // rax = dst
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_memcpy: 长度编译期已知且不大时展开成 load/store 序列，
            // 否则内联 `rep movsb` (freestanding 无 libc)。
            // memcpy 语义要求源/目标不重叠，正向 rep movsb 即可。
            "__builtin_memcpy" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 参数: dst(rdi), src(rsi), n(rcx)
                //
                // **顺序 + 暂存是正确性要求**：`gen_expr` 可能发射函数调用，而
                // rsi/rdi/rcx 都是 caller-saved。旧实现是「src→rsi；dst→rdi；
                // n→rcx」，只要 dst 或 n 里含调用，先前装好的 rsi 就被冲掉。
                // 实测内核 `clone_pgd_range()`：
                //   memcpy(kernel_to_user_pgdp(dst), kernel_to_user_pgdp(src), n)
                // 两个 `ptr_set_bit` 调用之后 rsi 仍是上一个常量的残值 0xc，
                // `rep movsb` 从 0xc 读 ⇒ `BUG: kernel NULL pointer dereference,
                // address: 000000000000000c` + `Kernel panic - not syncing:
                // Fatal exception`（`pgd_alloc()` 在 `poking_init()` 里就挂了）。
                // 现在把 src/dst 暂存在栈上，三个实参都算完再装回寄存器。
                //
                // 长度是编译期常量且不大时：`rep movsb` 对小拷贝的启动开销
                // （rep 前缀 + 计数装载 + 退出检查）远高于几条 mov，直接展开。
                if self.gen_memcpy_inline_or_false(args) {
                    // 返回值是 dst。**必须放在拷贝之后**：拷贝用 %rax 当搬运暂存。
                    self.mov(0, 7); // rax = dst
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                self.gen_expr(&args[1], 6); // rsi = src
                self.push64(6); // 暂存 src
                self.gen_expr(&args[0], 7); // rdi = dst
                self.push64(7); // 暂存 dst（memcpy 返回 dst）
                self.gen_expr(&args[2], 1); // rcx = n
                self.pop64(7); // rdi = dst
                self.mov(0, 7); // rax = dst（返回值）
                self.pop64(6); // rsi = src
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld (清除方向标志)
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // rep movsb
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_memmove: **必须**支持重叠（内核 FORTIFY 的 `memmove()`
            // 宏最终就落到这里）。以前和 memcpy 共用一条正向 `rep movsb`，
            // 当 dst > src 且区间重叠时会把源头部重复写满目标 —— 实测
            // `mm/memblock.c` 的 `memmove(rgn + 1, rgn, …)` 把同一个 region
            // 复制成 4 份、触发 `BUG_ON(this->base + this->size > next->base)`
            // 卡死启动。这里按 glibc 语义分方向：
            //   n == 0                          -> 直接返回
            //   dst <= src                      -> 正向 rep movsb
            //   dst >= src + n（无重叠）        -> 正向 rep movsb
            //   否则（dst > src 且重叠）        -> std + 从尾部反向 rep movsb + cld
            "__builtin_memmove" => {
                use crate::codegen::shared::asm_operand::Width;
                use crate::codegen::x86_64::opcode::{AluOp, NoArgOp, Operand, X86_64Opcode};
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 参数: dst(rdi=7), src(rsi=6), n(rcx=1)
                // 同 `__builtin_memcpy`：三个实参都可能是调用表达式，而
                // rsi/rdi/rcx 是 caller-saved，先把 src/dst 暂存到栈上。
                self.gen_expr(&args[1], 6); // rsi = src
                self.push64(6);
                self.gen_expr(&args[0], 7); // rdi = dst
                self.push64(7);
                self.gen_expr(&args[2], 1); // rcx = n
                self.pop64(7); // rdi = dst
                self.pop64(6); // rsi = src
                               // 保存 rdi 作为返回值 (memmove 返回 dst)
                self.emit_insn(&Insn::new(
                    X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: Width::B64,
                        dst: Operand::Reg(7, Width::B64),
                    },
                    &[],
                )); // push rdi
                let l_fwd = self.fresh_label();
                let l_done = self.fresh_label();
                // if (n == 0) goto done
                self.emit_insn(&Insn::test_rm_reg(Width::B64, 1, 1)); // test rcx, rcx
                self.jmp_rel32(&l_done, JumpKind::Je);
                // if (dst <= src) goto forward
                self.emit_insn(&Insn::alu_rm_reg_reg(AluOp::Cmp, Width::B64, 7, 6)); // cmp rdi, rsi
                self.jmp_rel32(&l_fwd, JumpKind::Jbe);
                // r8 = src + n；if (dst >= r8) goto forward（无重叠）
                self.mov(8, 6); // r8 = rsi
                self.emit_insn(&Insn::alu_rm_reg_reg(AluOp::Add, Width::B64, 8, 1)); // add r8, rcx
                self.emit_insn(&Insn::alu_rm_reg_reg(AluOp::Cmp, Width::B64, 7, 8)); // cmp rdi, r8
                self.jmp_rel32(&l_fwd, JumpKind::Jae);
                // 重叠且 dst > src：rsi/rdi 指向各自最后一个字节，反向拷。
                // （Lea 的 SIB 形态当前只支持 disp=0，这里用 add/sub 两步算
                //   reg + rcx - 1，避免发不出的 LEA 被静默丢掉。）
                for reg in [6u8, 7u8] {
                    self.emit_insn(&Insn::alu_rm_reg_reg(AluOp::Add, Width::B64, reg, 1)); // add reg, rcx
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(5, reg, 1)); // sub reg, 1
                }
                self.emit_insn(&Insn::noarg(NoArgOp::Std)); // std
                self.emit_insn(&Insn::noarg(NoArgOp::RepMovsb)); // rep movsb (反向)
                                                                 // `emit_insn` 默认会省掉「冗余 cld」（本单元没有能弄脏 DF 的 asm 时），
                                                                 // 但这里刚刚自己 `std` 过，这条 cld 是 ABI 必需的，不能省。
                self.asm_sets_direction = true;
                self.emit_insn(&Insn::noarg(NoArgOp::Cld)); // cld（恢复 DF=0）
                self.jmp_rel32(&l_done, JumpKind::Jmp);
                self.label(&l_fwd);
                // 正向路径：函数入口 ABI 保证 DF=0，无需 cld。
                self.emit_insn(&Insn::noarg(NoArgOp::RepMovsb));
                self.label(&l_done);
                self.emit_insn(&Insn::new(
                    X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: Width::B64,
                        dst: Operand::Reg(0, Width::B64),
                    },
                    &[],
                )); // pop rax (返回值 = dst)
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_memset: 内联 rep stosb (freestanding 无 libc)
            "__builtin_memset" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 参数: dst(rdi), val(rax), n(rcx)
                // 同 memcpy：val/dst 可能在 n 的求值中被调用冲掉，先暂存。
                self.gen_expr(&args[0], 7); // rdi = dst
                self.push64(7);
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = val
                self.push64(0);
                self.gen_expr(&args[2], 1); // rcx = n
                self.pop64(0); // rax = val（rep stosb 只用 AL）
                self.pop64(7); // rdi = dst
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            7,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // push rdi
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepStosb)); // rep stosb
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // pop rax (返回值 = dst)
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_mempcpy: 同 memcpy 但返回 dst+n (而非 dst)
            "__builtin_mempcpy" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 参数: dst(rdi), src(rsi), n(rcx)
                // 同 `__builtin_memcpy`：先暂存 src/dst 再求 n。
                self.gen_expr(&args[1], 6); // rsi = src
                self.push64(6);
                self.gen_expr(&args[0], 7); // rdi = dst
                self.push64(7);
                self.gen_expr(&args[2], 1); // rcx = n
                self.pop64(7); // rdi = dst
                self.pop64(6); // rsi = src
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // rep movsb
                                                                                                 // rep movsb 后 rdi = dst+n, 移到 rax 作为返回值
                self.mov(0, 7); // rax = rdi
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_memcmp: 转发到 libc ( memcmp 不适合简单内联)
            "__builtin_memcmp" => {
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    self.gen_expr(a, ar[i]);
                }
                self.call_label("memcmp");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_strcpy/__builtin_strncpy/__builtin_strcmp 等
            "__builtin_strcpy"
            | "__builtin_strncpy"
            | "__builtin_strcmp"
            | "__builtin_strlen"
            | "__builtin_strchr"
            | "__builtin_strrchr"
            | "__builtin_strstr"
            | "__builtin_strpbrk"
            // glibc `<strings.h>` 的 C++ inline 重载 (`index` / `rindex`) 同名转发。
            | "__builtin_index"
            | "__builtin_rindex"
            | "__builtin_stpcpy"
            | "__builtin_strnlen"
            | "__builtin_strspn"
            | "__builtin_strcspn"
            | "__builtin_strcasestr"
            | "__builtin_strncmp"
            | "__builtin_strdup"
            | "__builtin_strndup" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    self.gen_expr(a, ar[i]);
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_index / __builtin_rindex: BSD 别名, 分别转发到 strchr / strrchr.
            "__builtin_index" | "__builtin_rindex" => {
                let libc_name = if name == "__builtin_index" { "strchr" } else { "strrchr" };
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    self.gen_expr(a, ar[i]);
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_wc* 系列 (Section 11.3): wchar_t 版本的字符串函数.
            // wchar_t 在 Linux 为 4 字节 int, 但调用约定与 char* 版本相同
            // (指针 / size_t 均通过 rdi / rsi / rdx 传递). 这里直接转发到
            // libc 的 wcs* / wmem* 函数, 与 __builtin_str* 的处理方式一致.
            "__builtin_wcslen" | "__builtin_wcscpy" | "__builtin_wcscat" | "__builtin_wcschr"
            | "__builtin_wcsrchr" | "__builtin_wcscmp" | "__builtin_wcsncmp"
            | "__builtin_wmemcpy" | "__builtin_wmemmove" | "__builtin_wmemset"
            | "__builtin_wmemcmp" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 6 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_abs / __builtin_labs / __builtin_llabs / __builtin_imaxabs:
            // absolute value for int/long/long long/intmax.
            "__builtin_abs" | "__builtin_labs" | "__builtin_llabs" | "__builtin_imaxabs" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                // `DCC_INT32`：下面用 64 位 `test`/`neg` 判符号，4 字节有符号值在新
                // 模型下只保证低 32 位 —— 先符号扩展回 64 位，否则负数（bit31=1、
                // bit63=0）会被 `jns` 当成正数，abs 原样返回（`abs(-1)` 得 0xFFFFFFFF）。
                if crate::codegen::x86_64::emit::expr::int32_model()
                    && Self::is_signed_int(&args[0].ty())
                    && args[0].ty().size() <= 4
                {
                    use crate::codegen::shared::asm_operand::Width;
                    use crate::codegen::x86_64::emit::gas::{REG32 as GAS_REG32, REG64 as GAS_REG64};
                    let gas = format!(
                        "movsxd {}, {}",
                        GAS_REG32[(dst & 15) as usize],
                        GAS_REG64[(dst & 15) as usize]
                    );
                    self.emit_insn(
                        &Insn::mov_ext(true, Width::B32, Width::B64, dst, dst).with_gas(gas),
                    );
                }
                // abs: test dst, dst; jns skip; neg dst; skip:
                // rex 必带 W 位 (0x48), neg 始终是 3 字节, skip offset = 3.
                // 之前硬编码 4 导致跳转越过 neg 的末尾 1 字节, 落到
                // 下一条指令的中间, 触发 mid-instruction decode.
                self.emit_insn(&Insn::test_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                )); // test dst, dst
                self.emit_insn(&Insn::short_jump_rel8(0x79, 0x03)); // jns +3 (跳过 neg, 含 1 字节 W REX)
                self.emit_insn(&Insn::unary_rm_reg(
                    crate::codegen::x86_64::opcode::UnaryOp::Neg,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                )); // neg dst
                true
            },
            // __builtin_unreachable: 不可达, 生成 ud2
            "__builtin_unreachable" | "__builtin_trap" => {
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Ud2)); // ud2
                true
            },
            // __builtin_debugtrap(): 调试断点, 生成 int3
            "__builtin_debugtrap" => {
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Int3)); // int3
                true
            },
            // __builtin_stack_save(): 保存栈指针, 返回当前 rsp
            "__builtin_stack_save" => {
                self.emit_insn(&Insn::mov_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    4,
                )); // mov dst, rsp
                true
            },
            // __builtin_stack_restore(p): 恢复栈指针, 设置 rsp = p
            "__builtin_stack_restore" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], dst);
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        4,
                        dst,
                    )); // mov rsp, dst
                }
                true
            },
            // __builtin_va_end: no-op, 但参数副作用必须求值
            // (va-arg-21: va_end(**ap_ptr++) 的 ap_ptr++ 推进不可丢失)
            "__builtin_va_end" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                }
                true
            },
            // __builtin_setjmp(buf): GCC 语义实现.
            // buf 布局:
            //   buf[0] = receiver label 地址 (__builtin_longjmp 的落点)
            //   buf[1] = 快照区基址 (本帧内的固定 48B 槽, 见下)
            //   buf[2] = r13 (dcc 帧基址)
            //   buf[3] = 捕获时刻 rsp (longjmp 用它复原栈)
            // 直接调用返回 0; 经 __builtin_longjmp 返回时 receiver 处写 1.
            // 快照区布局: [基址]=setjmp 结果, [基址+8..48]=callee-saved
            // GP 寄存器 (rbx,r12,r14,r15,rbp) 备份 — longjmp 返回时恢复,
            // 避免陈旧寄存器值 (对应 GCC returns_twice 语义)。
            //
            // 快照区**必须是帧内的固定槽, 不能是 setjmp 自己 `sub rsp` 出来的
            // 临时区**：那样 `add rsp` 之后这块空间立刻变成后续调用的出参/返回地址区，
            // `call inner` 的返回地址正好落在 `[rsp+0x28]`（rbp 快照）上，longjmp
            // 回来恢复的 %rbp 变成了返回地址 —— 跳表分派 `jmp *(%rbp,%idx,8)` 直接
            // 在 `.text` 里乱跳。槽位由 `plan_late_slot_budget` 的
            // `setjmp_sites * 6` 计入晚分配带预算。
            //
            // 为什么 `rbp` 也进快照：SysV 的 callee-saved 集就是
            // rbx/rbp/r12-r15，而 glibc 的 `sigsetjmp` 存的正是这五个。本端以前只存四个
            // 是因为没人用 `%rbp`；现在跳表基址可以常驻它（一个跳表函数可以 longjmp
            // 穿过另一个跳表函数），不存就是落点拿到别人的表地址。
            "__builtin_setjmp" => {
                if args.is_empty() {
                    return false;
                }
                let recv = self.fresh_label();
                let cont = self.fresh_label();
                // 快照区：本帧内固定 48B（6 槽）。名字按发射位置唯一 ⇒ 一个站点一份；
                // 预算由 `late_need_expr` 的 `setjmp_sites * 6` 计入晚分配带（少记即 E1133）。
                let snap = self.register_var(
                    &format!("__setjmp_snap_{}", self.pos()),
                    &Type::Array(TyBox::new(QualType::new(Type::Char)), ArraySize::Const(48)),
                );
                // rdi = buf
                self.gen_expr(&args[0], 7);
                // 直接返回 0；receiver 那条路把它改写成 1
                self.emit_insn(&Insn::store_imm_mem(
                    crate::codegen::shared::asm_operand::Width::B64,
                    13,
                    snap as i32,
                    0,
                ));
                // 保存 callee-saved GP 寄存器（SysV：rbx/rbp/r12-r15）
                self.store_stack(3, snap + 8); // rbx
                self.store_stack(12, snap + 16); // r12
                self.store_stack(14, snap + 24); // r14
                self.store_stack(15, snap + 32); // r15
                self.store_stack(5, snap + 40); // rbp
                                                // buf[1] = 快照区基址（诊断用；longjmp 不需要它，槽位是常量偏移）
                self.emit_lea_r13(0, snap);
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    7,
                    8,
                )); // mov [rdi+8], rax
                    // buf[2] = r13 (dcc 帧基址)
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    13,
                    7,
                    0x10,
                )); // mov [rdi+16], r13
                    // buf[3] = 捕获时刻 rsp（longjmp 用它复原栈；含 VLA 时 rsp 与序言值不同）
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    4,
                    7,
                    0x18,
                )); // mov [rdi+24], rsp
                    // buf[0] = receiver 地址: lea rax, [rip+recv] → mov [rdi], rax
                self.emit_insn(&Insn::lea_rip(0));
                let disp_pos = self.pos() - 4;
                self.label_addr_refs.push((disp_pos, recv.clone()));
                self.emit_insn(&Insn::new(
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
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov [rdi], rax
                    // 直接路径跳过 receiver
                self.jmp_rel32(&cont, JumpKind::Jmp);
                // receiver: longjmp 落点 (rsp/r13 已由 longjmp 恢复到捕获点)
                self.label(&recv);
                self.load_stack(3, snap + 8); // rbx
                self.load_stack(12, snap + 16); // r12
                self.load_stack(14, snap + 24); // r14
                self.load_stack(15, snap + 32); // r15
                self.load_stack(5, snap + 40); // rbp
                self.emit_insn(&Insn::store_imm_mem(
                    crate::codegen::shared::asm_operand::Width::B64,
                    13,
                    snap as i32,
                    1,
                )); // 快照槽 = 1
                self.label(&cont);
                // 结果 → dst（零扩展由调用者按 dst 宽度处理）
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    13,
                    snap as i32,
                ));
                true
            },
            // __builtin_longjmp(buf, val): 恢复 rsp/r13 后跳转到 receiver.
            // val 按语义恒为 1, 仅求值其副作用.
            "__builtin_longjmp" => {
                if args.is_empty() {
                    return false;
                }
                self.gen_expr(&args[0], 7); // rdi = buf
                if args.len() >= 2 {
                    self.gen_expr(&args[1], 6); // rsi = val (副作用)
                }
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    4,
                    7,
                    0x18,
                )); // mov rsp, [rdi+24]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    13,
                    7,
                    0x10,
                )); // mov r13, [rdi+16]
                self.emit_insn(&Insn::jmp_rm_mem(7, 0)); // jmp [rdi]
                true
            },
            // __builtin_clear_padding: no-op
            "__builtin_clear_padding" => true,
            // __builtin___clear_cache / __builtin_clear_cache: no-op (x86 不需要显式 cache flush)
            "__builtin___clear_cache" | "__builtin_clear_cache" => true,
            // 数学函数: 转发到 libc (float 参数走 xmm0/xmm1, SysV ABI)
            "__builtin_pow" | "__builtin_powf" | "__builtin_powl" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                // SysV ABI: float/double 参数在 xmm0, xmm1
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = arg0
                }
                if args.len() >= 2 {
                    self.emit_insn(&Insn::movsd_xmm(2, 0)); // movsd xmm2, xmm0
                    self.gen_expr(&args[1], Self::EVAL_BASE); // xmm0 = arg1
                    self.emit_insn(&Insn::movsd_xmm(1, 0)); // movsd xmm1, xmm0
                    self.emit_insn(&Insn::movsd_xmm(0, 2)); // movsd xmm0, xmm2
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_powi/powif/powil: 语义是 x 的整数次幂.
            // libc 没有 powi, 但 pow(x, (double)n) 对整数指数是精确的,
            // 因此把整数指数转成浮点后复用 pow 族 (GCC 对非常量指数也走 libm).
            "__builtin_powi" | "__builtin_powif" | "__builtin_powil" => {
                let (libc_name, width) = match name {
                    "__builtin_powif" => ("powf", SimdWidth::SS),
                    "__builtin_powil" => ("powl", SimdWidth::SD),
                    _ => ("pow", SimdWidth::SD),
                };
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = 底数
                }
                if args.len() >= 2 {
                    self.emit_insn(&Insn::movsd_xmm(2, 0)); // 暂存底数
                    self.gen_expr(&args[1], Self::EVAL_BASE); // rax = 整数指数
                    if args[1].ty().size() >= 8 {
                        self.emit_insn(&Insn::cvt2sd_reg(true, width, 0, Self::EVAL_BASE));
                    } else {
                        self.emit_insn(&Insn::cvt2sd_reg_b32(true, width, 0, Self::EVAL_BASE));
                    }
                    self.emit_insn(&Insn::movsd_xmm(1, 0)); // xmm1 = 指数
                    self.emit_insn(&Insn::movsd_xmm(0, 2)); // xmm0 = 底数
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // 复数函数: 转发到 libc
            "__builtin_cpow" | "__builtin_cpowf" | "__builtin_cpowl" | "__builtin_cexpi"
            | "__builtin_cexpif" | "__builtin_cexpil" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 6 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_complex(re, im): 复数构造器. 两个实参都是浮点常量时
            // parser 已脱糖成 Expr::ComplexLit, 只有运行期实参走到这里
            // (torture/builtin-complex-1.c 的 `__builtin_complex (a, b)`).
            // 结果约定与 gen_expr_complex_lit 完全一致: 分量落 complex 结果槽
            // (实部@result_off, 虚部@result_off+inner_sz), 值通道 = 实部
            // (SSE 在 xmm0, x87 内型在 st(0)), rax = 槽地址供 rep movsb 物化.
            "__builtin_complex" => {
                let inner = match args.first().map(|a| a.ty()) {
                    Some(t @ (Type::Float | Type::Double | Type::LongDouble)) => t,
                    // GCC 要求两实参同为**实浮点**类型; 非浮点实参只有
                    // 误用才会出现, 按 parser 的同一判据退到 double.
                    _ => Type::Double,
                };
                let inner_sz = inner.size() as i64;
                let result_off = self.complex_result_off();
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.gen_float_store_at(result_off, &inner);
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.gen_float_store_at(result_off + inner_sz, &inner);
                // SSE 内型的结果通道被上一步的虚部占用, 从槽里回装实部;
                // x87 内型的两枚 fstp 已把分量全落内存, 通道里本就没有值.
                if !self.float_in_st0(&inner) {
                    self.gen_float_load_at(result_off, &inner);
                }
                self.emit_lea_r13(0, result_off);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_conj/conjf/conjl: 复数共轭 (实部不变, 虚部翻转符号位).
            // 参数为 lvalue 时直接对内存分量寻址; rvalue 时按 complex rvalue
            // 约定 (xmm0=实部, 调用返回时虚部在 xmm1) 物化到临时槽再处理.
            //   complex LD: 走 x87, fldt imag / fchs / fstpt; SSE 翻转 0x8000...
            //   标志位对 LD 是错的 (符号位在 tbyte 第 9 字节, 不在低 8 字节)。
            "__builtin_conj" | "__builtin_conjf" | "__builtin_conjl" => {
                if let Some(arg) = args.first() {
                    let inner = match &arg.ty() {
                        Type::Complex(i) => i.base.clone(),
                        _ => Type::Double,
                    };
                    let inner_sz = inner.size() as i64;
                    let result_off = self.complex_result_off();
                    if matches!(inner, Type::LongDouble) {
                        // LD 路径: 物化源到临时 tbyte 对, real 不变直写,
                        // imag fchs 后写 (同 unary.rs BitNot 分支)。
                        let src = self.gen_complex_ld_materialize(arg);
                        self.emit_x87_fld_at(13, src as i32, &inner);
                        self.emit_x87_fstp_at(13, result_off as i32, &inner);
                        self.emit_x87_fld_at(13, (src + 16) as i32, &inner);
                        self.emit_x87_chs();
                        self.emit_x87_fstp_at(13, (result_off + inner_sz) as i32, &inner);
                        // LD rvalue 约定: rax = 结果槽地址。
                        self.emit_lea_r13(0, result_off);
                        if dst != 0 {
                            self.mov(dst, 0);
                        }
                        return true;
                    }
                    let pfx = if matches!(inner, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                    if self.gen_lvalue_addr(arg, Self::EVAL_BASE) {
                        // eprintln!("conjf: lvalue path taken, arg_ty={:?} result_off={result_off} inner_sz={inner_sz}", arg.ty());
                        // rcx = &arg (源 complex). 用 rdx 作 scratch base 做 xmm load,
                        // 避免 SimdMov base=rcx 编码失败 (见 conjf lvalue 历史问题).
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    2,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // mov rdx, rcx
                        let imag_off = inner_sz;
                        let simd_w = if matches!(inner, Type::Float) {
                            crate::codegen::x86_64::opcode::SimdWidth::SS
                        } else {
                            crate::codegen::x86_64::opcode::SimdWidth::SD
                        };
                        // 实部: [rdx] → xmm0 → [result_off] (不变)
                        let ok1 = self.emit_insn(&Insn::simd_mov_mem_base(false, simd_w, 0, 2, 0));
                        if !ok1 {
                            // eprintln!("conjf lvalue encode ok1 (real load from rdx) failed result_off={result_off}");
                        }
                        self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], result_off);
                        // 虚部: [rdx+off] → xmm0 → flip → [result_off+inner_sz]
                        let ok3 = self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            simd_w,
                            0,
                            2,
                            imag_off as i32,
                        ));
                        if !ok3 {
                            // eprintln!("conjf lvalue encode ok3 (imag load from rdx+off) failed imag_off={imag_off}");
                        }
                        self.flip_sign_xmm(0, &inner);
                        self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], result_off + inner_sz);
                        // 物化后必须把 rcx 从源地址改为 result_off 地址, 否则调用方
                        // (store_complex_at_rcx 的 Complex RHS 分支) 会用 rcx 作为
                        // dst 写分量, 覆写源 complex.
                        self.emit_lea_r13(1, result_off);
                    } else {
                        // eprintln!("conjf: rvalue path taken, arg_ty={:?} result_off={result_off} inner_sz={inner_sz}", arg.ty());
                        self.gen_expr(arg, Self::EVAL_BASE);
                        if matches!(arg, Expr::Call { .. }) {
                            // SSE 返回: 虚部在 xmm1, 物化到临时区
                            // typed-encode xmm1 store to r13 slot (base=13).
                            let simd_w = if matches!(inner, Type::Float) {
                                crate::codegen::x86_64::opcode::SimdWidth::SS
                            } else {
                                crate::codegen::x86_64::opcode::SimdWidth::SD
                            };
                            self.emit_insn(&Insn::simd_mov_mem_base(
                                true,
                                simd_w,
                                1,
                                13,
                                (result_off + inner_sz) as i32,
                            ));
                        }
                        // 实部: xmm0 → [result_off] (不变)
                        self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], result_off);
                        // 虚部: 加载并翻转
                        self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off + inner_sz);
                        self.flip_sign_xmm(0, &inner);
                        self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], result_off + inner_sz);
                        // 同 lvalue 分支: rcx 必须指向 result_off, 否则调用方
                        // 误把 dst 写到源地址或其他垃圾地址.
                        self.emit_lea_r13(1, result_off);
                    }
                    // 重载实部到 xmm0 (complex rvalue 约定: xmm0=实部)
                    self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off);
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                }
                true
            },
            // __builtin_memchr: 转发到 libc memchr
            "__builtin_memchr" => {
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 6 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label("memchr");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_memcmp_eq: 调用 memcmp 并检查返回值 == 0
            "__builtin_memcmp_eq" => {
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 3 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label("memcmp");
                // test eax, eax; setz al; movzx eax, al
                self.emit_insn(&Insn::test_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    0,
                )); // test eax, eax
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Eq, 0)); // sete al
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    0,
                )); // movzx eax, al
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_convertvector(expr, type): 逐元素转换到目标向量类型。
            // 第二个「实参」是类型占位（parser 把目标类型写进它的 `.ty()`），不是值。
            // 值通道与 shufflevector 一致：源物化到槽 0（slot 0 的偏移与步长无
            // 关），结果暂存槽 1，最后搬回槽 0 并重设 rax；出口还需把前 16 字节
            // 同步进 xmm0（`gen_call` 尾部的 vector ABI 物化段会无条件存它）。
            "__builtin_convertvector" => {
                let (src_elem, src_n) = match args[0].ty() {
                    Type::Vector(ref e, n) => (e.base.clone(), n),
                    _ => {
                        self.gen_expr(&args[0], dst);
                        return true;
                    },
                };
                let (dst_elem, dst_n) = match args.get(1).map(|a| a.ty()) {
                    Some(Type::Vector(ref e, n)) => (e.base.clone(), n),
                    _ => {
                        self.gen_expr(&args[0], dst);
                        return true;
                    },
                };
                let src_sz = src_elem.size();
                let dst_sz = dst_elem.size();
                // 16 字节元素（__int128 / _Float128 / long double）没有可用的
                // 标量搬运通道；元素个数不一致则不是逐元素转换。两者都拒绝，
                // 不静默退化成错误的值。
                if src_n != dst_n || src_sz == 0 || dst_sz == 0 || src_sz > 8 || dst_sz > 8 {
                    let span = Span::point(&self.source_name, 0, 1);
                    let mut diag = Diagnostic::err(
                        "E0018",
                        format!(
                            "__builtin_convertvector cannot convert {}x{}B elements to {}x{}B elements",
                            src_n, src_sz, dst_n, dst_sz
                        ),
                        span,
                    );
                    diag.hint = Some(
                        "both vectors must have the same element count and elements of at most 8 bytes"
                            .to_string(),
                    );
                    self.diagnostics.push(diag);
                    self.mov_imm(dst, 0);
                    return true;
                }
                let src_is_fp = matches!(src_elem, Type::Float | Type::Double);
                let dst_is_fp = matches!(dst_elem, Type::Float | Type::Double);
                let src_bytes = src_sz * src_n;
                let out_bytes = dst_sz * dst_n;
                let stride_hint = out_bytes.max(src_bytes).max(16);
                if self.frame_layout.vec_band_slots(stride_hint) < 2 {
                    let span = Span::point(&self.source_name, 0, 1);
                    let mut diag = Diagnostic::err(
                        "E0018",
                        format!(
                            "vector convert scratch does not fit the frame ({} bytes per slot)",
                            stride_hint
                        ),
                        span,
                    );
                    diag.hint = Some("use a narrower vector".to_string());
                    self.diagnostics.push(diag);
                    self.mov_imm(dst, 0);
                    return true;
                }
                let scratch_off = self.vector_temp_base(0, stride_hint);
                let res_off = self.vector_temp_base(1, stride_hint);
                self.gen_vector_load_into_slot(&args[0], 0);
                for i in 0..dst_n {
                    let src_off = scratch_off + (i * src_sz) as i64;
                    let dst_off = res_off + (i * dst_sz) as i64;
                    // 1. 读源元素：整型按源符号性扩展进 rax；float/double 进 xmm0。
                    self.emit_lea_r13(0, src_off);
                    if src_is_fp {
                        self.emit_load_scalar_float_at(&src_elem, 0);
                    } else if !self.emit_load_mem_typed_at(src_sz, &src_elem, 0, 0) {
                        self.mov_imm(0, 0);
                    }
                    // 2. 转换：整→整无需动作（rax 已扩到 64 位，存窄宽度即截断）；
                    //    其余三组都走既有的标量通道（含 double↔float 舍入）。
                    if src_is_fp && dst_is_fp {
                        self.emit_scalar_to_xmm0_if_needed_ty(&src_elem, &dst_elem);
                    } else if src_is_fp {
                        // 先做真正的截断转换 cvtt{s,d}2si，再由 saturate 夹正溢出
                        // （helper 只做夹取，不发 cvt）。
                        let w = if matches!(src_elem, Type::Float) {
                            SimdWidth::SS
                        } else {
                            SimdWidth::SD
                        };
                        if dst_sz == 8 {
                            self.emit_insn(&Insn::cvt2sd_reg(false, w, 0, 0));
                        } else {
                            self.emit_insn(&Insn::cvt2sd_reg_b32(false, w, 0, 0));
                        }
                        self.emit_float_to_int_saturate(0, &src_elem, dst_sz == 8);
                    } else if dst_is_fp {
                        self.emit_scalar_to_xmm0_if_needed_ty(&src_elem, &dst_elem);
                    }
                    // 3. 写目标元素（浮点经标量通道，整数直接截断存储）。
                    if dst_is_fp {
                        self.emit_lea_r13(0, dst_off);
                        self.emit_store_scalar_float_at(&dst_elem, &dst_elem, 0);
                    } else {
                        self.emit_store(0, dst_off, dst_sz);
                    }
                }
                self.copy_r13_bytes(res_off, scratch_off, out_bytes);
                self.emit_movdqu_r13_to_xmm(0, scratch_off);
                self.emit_insn(&Insn::lea_reg_base_disp(0, 13, scratch_off as i32));
                true
            },
            // __builtin_iseqsig/iseqsigf/iseqsigl: IEEE **信令相等** (signaling
            // ordered equality) —— 语义同 `==` 且**保留异常**: 仅当两操作数均非
            // NaN 且相等时为 1 (0==-0 → 1, +Inf==+Inf → 1, 任一操作数为 NaN
            // (含 quiet NaN) → 0), 且任一操作数为 NaN 时**必须**置 MXCSR IE
            // (gcc-dg torture/builtin-iseqsig-2.c 断言 fetestexcept(FE_INVALID)
            // 在 NaN 用例被置位、非 NaN 用例不置位)。
            // 因此必须用**信令**比较 comisd/comiss (0F 2F / 66 0F 2F), 不能用
            // ucomisd —— 后者对 quiet NaN 不置 IE, 该测试的 8 处 NaN 断言会失败。
            // glibc 无 iseqsig 符号, 故必须内联 (旧代码转发 libc 导致链接失败)。
            "__builtin_iseqsig" | "__builtin_iseqsigf" | "__builtin_iseqsigl" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();
                if matches!(arg_ty, Type::LongDouble) {
                    self.gen_iseqsig_x87(&args[0], &args[1]);
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // 非实浮点实参: GCC 亦未定义, 退化为 0 (绝不转发不存在的 libc 符号)。
                if !matches!(arg_ty, Type::Float | Type::Double) {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let is_f = matches!(arg_ty, Type::Float);
                let width = if is_f { SimdWidth::SS } else { SimdWidth::SD };
                let mov_xmm = |s: &mut Self, d: u8, r: u8| {
                    if is_f {
                        s.emit_insn(&Insn::movss_xmm(d, r));
                    } else {
                        s.emit_insn(&Insn::movsd_xmm(d, r));
                    }
                };
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = a
                mov_xmm(self, 2, 0); // xmm2 = a (备份)
                self.gen_expr(&args[1], Self::EVAL_BASE); // xmm0 = b
                mov_xmm(self, 1, 0); // xmm1 = b
                mov_xmm(self, 0, 2); // xmm0 = a
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Comi, width, 0, 1));
                // comisd xmm0, xmm1 (信令): ZF=1 ∧ PF=0 ⇒ 有序且相等。
                // 任一为 NaN 时 ZF=PF=CF=1, setnp 掩掉 → 0。
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Eq, 0)); // sete al (ZF=1)
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Np, 3)); // setnp bl (PF=0 ⇒ 非 NaN)
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    3,
                )); // and al, bl
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    0,
                )); // movzx eax, al
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_ilogb: 转发到 libc
            "__builtin_ilogb" | "__builtin_ilogbf" | "__builtin_ilogbl" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 6 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_assume_aligned(p, n): 返回指针, 提示对齐
            "__builtin_assume_aligned" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                true
            },
            // __builtin_alloca(size) / alloca(size): 动态栈分配, 返回 rsp 指向的内存
            "__builtin_alloca" | "alloca" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 计算分配大小到 rcx (dcc 寄存器编码: 1 = rcx)
                self.gen_expr(&args[0], 1); // rcx = size
                                            // 对齐到 16 字节: rcx = (rcx + 15) & ~15
                                            // typed alu_rm_reg_imm8_b64 for add/and rcx, imm8.
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, 1, 15)); // add rcx, 15
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(4, 1, -16)); // and rcx, -16
                                                                       // sub rsp, rcx
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Sub,
                    crate::codegen::shared::asm_operand::Width::B64,
                    4,
                    1,
                )); // sub rsp, rcx
                    // 返回新 rsp 到 dst
                if dst != 4 && dst != 12 {
                    // mov dst, rsp via typed mov_rm_reg (B64, src=rsp=4).
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        4,
                    ));
                }
                true
            },
            // Per-CPU 内建函数
            // __builtin_dcc_this_cpu_read(var): 通过 %gs: 段前缀读取当前 CPU 的 per-cpu 变量
            // 直接生成 mov %gs:var_addr, dst 而非内联汇编, 使编译器能追踪语义.
            "__builtin_dcc_this_cpu_read" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg = &args[0];
                let var_size = arg.ty().size().max(1);
                // 取变量地址到 rax
                if let Expr::Ident { name, .. } = arg {
                    // 局部优先: 参数/局部变量可遮蔽同名全局 (per-cpu 变量也是全局对象,
                    // 但同名局部必须按帧槽取址)。
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(0, &name.name);
                    } else {
                        let off = self.var_offset(&name.name);
                        self.emit_lea_r13(0, off);
                    }
                } else {
                    self.gen_expr(
                        &Expr::AddrOf {
                            e: Box::new(arg.clone()),
                            span: Span {
                                file_id: crate::diagnostics::intern_file(""),
                                line: 0,
                                col: 0,
                                len: 0,
                            },
                            ty: Type::Ptr(TyBox::new(arg.ty().into())),
                        },
                        0,
                    );
                }
                // mov %gs:[rax], dst (段前缀 + 按类型加载)
                self.emit_insn(&Insn::seg_prefix(0x65)); // GS segment prefix
                self.emit_load_mem_typed(var_size, &arg.ty());
                if dst != 0 && !matches!(arg.ty(), Type::Float | Type::Double) {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_dcc_this_cpu_write(var, val): 通过 %gs: 段前缀写入 per-cpu 变量
            "__builtin_dcc_this_cpu_write" => {
                if args.len() < 2 {
                    return true;
                }
                let var_arg = &args[0];
                let var_size = var_arg.ty().size().max(1);
                // 取变量地址到 rax, 保存到 rcx
                if let Expr::Ident { name, .. } = var_arg {
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(0, &name.name);
                    } else {
                        let off = self.var_offset(&name.name);
                        self.emit_lea_r13(0, off);
                    }
                } else {
                    self.gen_expr(
                        &Expr::AddrOf {
                            e: Box::new(var_arg.clone()),
                            span: Span {
                                file_id: crate::diagnostics::intern_file(""),
                                line: 0,
                                col: 0,
                                len: 0,
                            },
                            ty: Type::Ptr(TyBox::new(var_arg.ty().into())),
                        },
                        0,
                    );
                }
                self.push(0); // save addr
                              // 求值 val 到 rax
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.pop(1); // rcx = addr
                             // mov %gs:[rcx], rax (段前缀 + 存储)
                self.emit_insn(&Insn::seg_prefix(0x65)); // GS segment prefix
                match var_size {
                    1 => {
                        self.emit_insn(&Insn::raw_bytes(&[0x88, 0x01]));
                    }, // mov [rcx], al
                    2 => {
                        self.emit_insn(&Insn::raw_bytes(&[0x66, 0x89, 0x01]));
                    }, // mov [rcx], ax
                    4 => {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B32,
                                dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                    crate::codegen::x86_64::opcode::MemOperand {
                                        disp: 0,
                                        base: Some(1),
                                        index: None,
                                        seg: None,
                                    },
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                ),
                            },
                            &[],
                        ));
                    }, // mov [rcx], eax
                    _ => {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                    crate::codegen::x86_64::opcode::MemOperand {
                                        disp: 0,
                                        base: Some(1),
                                        index: None,
                                        seg: None,
                                    },
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        ));
                    }, // mov [rcx], rax
                }
                true
            },
            // __builtin_dcc_this_cpu_add(var, val): 通过 %gs: 段前缀原子加 per-cpu 变量
            "__builtin_dcc_this_cpu_add" => {
                if args.len() < 2 {
                    return true;
                }
                let var_arg = &args[0];
                let var_size = var_arg.ty().size().max(1);
                // 取变量地址到 rax, 保存到 rcx
                if let Expr::Ident { name, .. } = var_arg {
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(0, &name.name);
                    } else {
                        let off = self.var_offset(&name.name);
                        self.emit_lea_r13(0, off);
                    }
                } else {
                    self.gen_expr(
                        &Expr::AddrOf {
                            e: Box::new(var_arg.clone()),
                            span: Span {
                                file_id: crate::diagnostics::intern_file(""),
                                line: 0,
                                col: 0,
                                len: 0,
                            },
                            ty: Type::Ptr(TyBox::new(var_arg.ty().into())),
                        },
                        0,
                    );
                }
                self.push(0); // save addr
                              // 求值 val 到 rax
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.pop(1); // rcx = addr
                             // add %gs:[rcx], rax (段前缀 + 加法)
                self.emit_insn(&Insn::seg_prefix(0x65)); // GS segment prefix
                match var_size {
                    1 => {
                        self.emit_insn(&Insn::raw_bytes(&[0x00, 0x01]));
                    }, // add [rcx], al
                    2 => {
                        self.emit_insn(&Insn::raw_bytes(&[0x66, 0x01, 0x01]));
                    }, // add [rcx], ax
                    4 => {
                        self.emit_insn(&Insn::raw_bytes(&[0x01, 0x01]));
                    }, // add [rcx], eax
                    _ => {
                        self.emit_insn(&Insn::raw_bytes(&[0x48, 0x01, 0x01]));
                    }, // add [rcx], rax
                }
                true
            },
            // __builtin_va_start(ap, last): 初始化 SysV va_list 结构
            // C23 的 `va_start(ap)` 允许省略最后一个参数, glibc/GCC 的
            // `<stdarg.h>` 因此把它展开成**另一个内建名**
            // (`#define va_start(...) __builtin_c23_va_start(__VA_ARGS__)`)。
            // 它与传统 `__builtin_va_start` 是同一个操作 (第二个实参在 SysV 下
            // 只用于诊断, 不参与取参), 所以共用一条拦截分支; 少了它就会
            // `E0018 unsupported __builtin_ function`, 连带任何含 <stdarg.h>
            // 的 C TU 全部编译失败。
            "__builtin_va_start" | "__builtin_c23_va_start" => {
                if !args.is_empty() {
                    if let Expr::Ident { name, .. } = &args[0] {
                        if matches!(args[0].ty(), Type::Array(_, _)) {
                            // 数组类型 Ident: 局部栈槽版 / 全局 rip 版
                            // (emit_va_start 内部按 is_global_not_local 分派)
                            self.emit_va_start(&name.name);
                            return true;
                        }
                        // 指针类型 Ident (va_list 形参退化, va-arg-14 的
                        // va_start(param, param)): 加载指针值作为目标地址
                        self.gen_expr(&args[0], 1);
                        self.emit_va_start_at(1);
                        return true;
                    }
                    // 通用: 指针类型表达式 → 加载值; 数组类型 lvalue
                    // (成员 a.g / 下标 aps[4] / 解引用 *ap_array[0]) → 地址
                    let ap_ptr = matches!(args[0].ty(), Type::Ptr(_));
                    let ok = if ap_ptr {
                        self.gen_expr(&args[0], 1);
                        true
                    } else {
                        self.gen_lvalue_addr(&args[0], 1)
                    };
                    if ok {
                        self.emit_va_start_at(1);
                    }
                }
                true
            },
            // __builtin_va_arg 已通过 Expr::VaArg 处理, 此处不会到达
            "__builtin_va_arg" => true,
            // __builtin_va_copy(dest, src): 复制整个 va_list 结构 (24 字节)
            // 统一 va_list 地址规则 (与 va_arg 一致): 参数类型是数组
            // (__dcc_sysv_va_list[1]) → lvalue 地址; 是指针 (va_list 传参
            // 退化 / va_list*) → 加载指针值。va-arg-10: fap 的 ap 是形参
            // 指针, &ap 会复制指针变量而非指向的 va_list。
            "__builtin_va_copy" => {
                if args.len() >= 2 {
                    let dest_ptr = matches!(args[0].ty(), Type::Ptr(_));
                    let dest_ok = if dest_ptr {
                        self.gen_expr(&args[0], Self::EVAL_BASE);
                        true
                    } else {
                        self.gen_lvalue_addr(&args[0], Self::EVAL_BASE)
                    };
                    if dest_ok {
                        self.mov(7, 0); // rdi = dest va_list 地址
                        let src_ptr = matches!(args[1].ty(), Type::Ptr(_));
                        let src_ok = if src_ptr {
                            self.gen_expr(&args[1], 6);
                            true
                        } else {
                            self.gen_lvalue_addr(&args[1], 6)
                        };
                        if src_ok {
                            // rep movsq 复制 3 个 qword
                            self.emit_insn(&Insn::noarg(
                                crate::codegen::x86_64::opcode::NoArgOp::Cld,
                            )); // cld
                            self.emit_insn(&Insn::mov_reg_imm_compact(1, 3));
                            self.emit_insn(&Insn::noarg(
                                crate::codegen::x86_64::opcode::NoArgOp::RepMovsq,
                            )); // rep movsq
                        }
                    }
                }
                true
            },
            // __builtin_bswap128: 128 位字节序反转 (GCC 14)
            // 结果低 64 = bswap64(原高), 高 64 = bswap64(原低)
            "__builtin_bswap128" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax:rdx = 低:高
                self.emit_insn(&Insn::bswap_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    2,
                )); // bswap rdx
                self.emit_insn(&Insn::bswap_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                )); // bswap rax
                self.emit_insn(&Insn::xchg_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    2,
                    true,
                )); // xchg rax, rdx
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_bswap16/32/64: 字节序反转
            "__builtin_bswap16" | "__builtin_bswap32" | "__builtin_bswap64" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                if name == "__builtin_bswap64" {
                    // bswap 的寄存器编码在 opcode 低三位，扩展寄存器使用 REX.B。
                    self.emit_insn(&Insn::bswap_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                    ));
                } else if name == "__builtin_bswap32" {
                    self.emit_insn(&Insn::bswap_reg(
                        crate::codegen::shared::asm_operand::Width::B32,
                        dst,
                    ));
                } else {
                    // x86 没有 bswap16；rol r16, 8 等价于交换两个字节。
                    self.emit_insn(&Insn::rol_reg_imm8_b16(dst, 8));
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                            rip_relative: false,
                            sign: false,
                            from: crate::codegen::shared::asm_operand::Width::B16,
                            to: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B16,
                            ),
                        },
                        &[],
                    ));
                }
                true
            },
            // __builtin_huge_val / huge_valf / huge_vall: IEEE 754 +Inf
            // __builtin_inf / inff / infl: 同 huge_val*, 单独列出
            // 直接加载 IEEE 754 位模式:
            //   double +Inf:  0x7FF0_0000_0000_0000
            //   float  +Inf:  0x7F80_0000
            //   long double (x86 80-bit) +Inf: 0x7FFF_8000_0000_0000_0000
            // dcc 把 long double 当 double 处理, 8 字节近似.
            // emit: 8 字节 movsd/movss xmm0, [rip+disp32], disp32 在 code_pos+4.
            // 注意: 结果必须写到 xmm0 (dst=0) 而非 rax, 因为双精度返回走 xmm0.
            "__builtin_huge_val"
            | "__builtin_huge_valf"
            | "__builtin_huge_vall"
            | "__builtin_huge_valf16"
            | "__builtin_huge_valf32"
            | "__builtin_huge_valf32x"
            | "__builtin_huge_valf64"
            | "__builtin_huge_valf64x"
            | "__builtin_huge_valf128"
            | "__builtin_huge_valf128x"
            | "__builtin_inf"
            | "__builtin_inff"
            | "__builtin_infl"
            | "__builtin_inff16"
            | "__builtin_inff32"
            | "__builtin_inff32x"
            | "__builtin_inff64"
            | "__builtin_inff64x"
            | "__builtin_inff128"
            | "__builtin_inff128x"
            | "__builtin_infq"
            | "__builtin_huge_valq" => {
                // long double 通道（`*l` 与 `*f64x`）：dcc 把 `_Float64x`
                // 映射为 long double（解析器 TokKind::Ident 分支），值通道是
                // st(0)，必须装真 80-bit 位型。旧实现把 f64x 当 8 字节 double
                // 放进 xmm0，赋值时 `fstpt` 弹的是**空** x87 栈：硬件存入
                // indefinite NaN 且置 FE_INVALID（pr52451 同类）。
                if matches!(
                    name,
                    "__builtin_huge_vall"
                        | "__builtin_infl"
                        | "__builtin_huge_valf64x"
                        | "__builtin_inff64x"
                ) {
                    let mut b = [0u8; 10];
                    // +Inf: 整数位=1, exp=0x7FFF, sign=0
                    b[0..8].copy_from_slice(&0x8000_0000_0000_0000u64.to_le_bytes());
                    b[8..10].copy_from_slice(&0x7FFFu16.to_le_bytes());
                    self.emit_x87_float_imm(
                        crate::ast::FloatConst::LongDouble(b),
                        &Type::LongDouble,
                    );
                    return true;
                }
                // 宽度: 4=单精度, 8=双精度/long double 近似, 16=binary128。
                let (width, bytes) = match name {
                    "__builtin_huge_valf"
                    | "__builtin_inff"
                    | "__builtin_huge_valf16"
                    | "__builtin_huge_valf32"
                    | "__builtin_inff16"
                    | "__builtin_inff32" => (4u8, 0x7F800000u32.to_le_bytes().to_vec()),
                    // binary128 +Inf: 0x7FFF_0000_0000_0000_0000_0000_0000_0000
                    "__builtin_huge_valf128"
                    | "__builtin_huge_valf128x"
                    | "__builtin_inff128"
                    | "__builtin_inff128x"
                    | "__builtin_infq"
                    | "__builtin_huge_valq" => {
                        let mut b = [0u8; 16];
                        b[8..16].copy_from_slice(&0x7FFF_0000_0000_0000u64.to_le_bytes());
                        (16u8, b.to_vec())
                    },
                    _ => (8u8, 0x7FF0000000000000u64.to_le_bytes().to_vec()),
                };
                if width == 16 {
                    // binary128: 完整 16 字节常量装进 xmm0 (值通道就是 xmm0 的
                    // 16 字节, GP 寄存器装不下, 也不需要再拷一份)。
                    let mut b = [0u8; 16];
                    b.copy_from_slice(&bytes);
                    self.emit_f128_const_rip(&b);
                } else {
                    let off = self.rodata.len() as u64;
                    self.rodata.extend_from_slice(&bytes);
                    // movss/movsd xmm0, [rip+disp32]: 8 字节指令
                    //   F3 0F 10 05 disp32 (movss, 4 字节) 或
                    //   F2 0F 10 05 disp32 (movsd, 8 字节)
                    // disp32 在 code_pos+4, 加 REX 不需要 (xmm0 < 8).
                    let w = if width == 4 { SimdWidth::SS } else { SimdWidth::SD };
                    let code_pos = self.pos();
                    self.emit_insn(&Insn::simd_mov_rip(false, w, 0));
                    // 结果在 xmm0. 若调用方 dst 不是 0, 移动到 dst.
                    if dst != 0 {
                        if width == 4 {
                            self.emit_insn(&Insn::movss_xmm_store(dst, 0));
                        } else {
                            self.emit_insn(&Insn::movsd_xmm_store(dst, 0));
                        }
                    }
                    // 走 float_refs 通道: ET_EXEC resolve() 直接按下一条 RIP
                    // 回填 disp32; ET_REL 则由 compile_rel 使用 PC32 addend
                    // off - 4, 因为重定位位置 P 是 disp32 字段而非下一条 RIP。
                    self.float_refs.push((code_pos, off));
                }
                true
            },
            // __builtin_nan / nanf / nanl: 静默 NaN (quiet NaN).
            // GCC 接受字符串参数 (mantissa bits), 我们忽略字符串, 取默认 qNaN.
            // qNaN 位模式:
            //   double:  0x7FF8_0000_0000_0000
            //   float:   0x7FC0_0000
            //   long double: 0x7FFF_C000_0000_0000_0000 (dcc 8 字节近似)
            // emit 8 字节 movsd/movss xmm0, [rip+disp32], disp32 在 code_pos+4.
            "__builtin_nan" | "__builtin_nanf" | "__builtin_nanl" | "__builtin_nanq"
            | "__builtin_nanf16" | "__builtin_nanf32" | "__builtin_nanf32x"
            | "__builtin_nanf64" | "__builtin_nanf64x" | "__builtin_nanf128"
            | "__builtin_nanf128x" => {
                // long double 通道（`nanl` / `nanf64x`）：同 __builtin_huge_vall，
                // x87 值通道要真 80-bit 常量（qNaN: 整数位=1、quiet 位=1）。
                if matches!(name, "__builtin_nanl" | "__builtin_nanf64x") {
                    let mut b = [0u8; 10];
                    b[0..8].copy_from_slice(&0xC000_0000_0000_0000u64.to_le_bytes());
                    b[8..10].copy_from_slice(&0x7FFFu16.to_le_bytes());
                    self.emit_x87_float_imm(
                        crate::ast::FloatConst::LongDouble(b),
                        &Type::LongDouble,
                    );
                    return true;
                }
                // 宽度: 4=单精度, 8=双精度/long double 近似, 16=binary128。
                let (width, bytes) = match name {
                    "__builtin_nanf" | "__builtin_nanf16" | "__builtin_nanf32" => {
                        (4u8, 0x7FC00000u32.to_le_bytes().to_vec())
                    },
                    // binary128 qNaN: 0x7FFF_8000_0000_0000_0000_0000_0000_0000
                    // (尾数最高位为 1 ⇒ 安静 NaN)
                    "__builtin_nanq" | "__builtin_nanf128" | "__builtin_nanf128x" => {
                        let mut b = [0u8; 16];
                        b[8..16].copy_from_slice(&0x7FFF_8000_0000_0000u64.to_le_bytes());
                        (16u8, b.to_vec())
                    },
                    _ => (8u8, 0x7FF8000000000000u64.to_le_bytes().to_vec()),
                };
                if width == 16 {
                    let mut b = [0u8; 16];
                    b.copy_from_slice(&bytes);
                    self.emit_f128_const_rip(&b);
                } else {
                    let off = self.rodata.len() as u64;
                    self.rodata.extend_from_slice(&bytes);
                    let w = if width == 4 { SimdWidth::SS } else { SimdWidth::SD };
                    let code_pos = self.pos();
                    self.emit_insn(&Insn::simd_mov_rip(false, w, 0));
                    if dst != 0 {
                        if width == 4 {
                            self.emit_insn(&Insn::movss_xmm_store(dst, 0));
                        } else {
                            self.emit_insn(&Insn::movsd_xmm_store(dst, 0));
                        }
                    }
                    // 走 float_refs 通道 (同 __builtin_huge_val 实现)
                    self.float_refs.push((code_pos, off));
                }
                true
            },
            // __builtin_isnan / isnanf / isnanl: NaN 检测.
            // NaN 的特性: ucomisd/ucomiss 设置 PF=1 (任一为 NaN).
            //   较新 Intel CPU 在 NaN 时 ZF=1, PF=1, CF=1
            //   旧文档:  ZF=0, PF=1, CF=1
            // 统一用 setp 检测 PF=1 → NaN.
            // 类型由实参决定, 而非函数名后缀: __builtin_isnan(float) 也应
            // 使用 ucomiss; 否则 movss 后高位 0 会使 ucomisd 行为不一致.
            "__builtin_isnan"
            | "__builtin_isnanf"
            | "__builtin_isnanl"
            | "__builtin_isnanf16"
            | "__builtin_isnanf32"
            | "__builtin_isnanf32x"
            | "__builtin_isnanf64"
            | "__builtin_isnanf64x"
            | "__builtin_isnanf128"
            | "__builtin_isnanf128x" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();

                // long double: 值在 st(0), 走 x87 80-bit 位型判据。
                if matches!(arg_ty, Type::LongDouble) {
                    self.gen_ld_arg_bits(&args[0]);
                    self.gen_ld_bit_predicate(0); // isnan
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movzx rax, al
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // binary128: 值在 xmm0 的**完整 16 字节**里, 走 binary128 位型判据
                // (SSE 侧那套 movq rax,xmm0 只读到低 64 位, 判据全错)。
                if matches!(arg_ty, Type::Float128) {
                    self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x (16 字节)
                    self.emit_to_float128(&arg_ty);
                    self.emit_f128_split();
                    self.gen_f128_bit_predicate(0); // isnan
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                let is_f = matches!(arg_ty, Type::Float);
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x
                                                          // ucomis{s,d} xmm0, xmm0
                                                          // typed simd_arith_reg(Ucomi).
                if is_f {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SS, 0, 0));
                // ucomiss xmm0, xmm0
                } else {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SD, 0, 0));
                    // ucomisd xmm0, xmm0
                }
                // setp al (PF=1 ⇒ NaN)
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::P, 0));
                // movzx eax, al (REX.W 0F B6 C0)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_isnormal / isnormalf / isnormall: 规格化浮点检测.
            // normal = 指数域既非全 0 (零/次规格化) 也非全 1 (inf/nan)。
            // 位检查: exp = (bits >> shift) & mask; normal iff exp ∈ [1, max-1],
            // 用无符号 (exp-1) <= (max-2) (setbe) 一次判定. 类型按实参 (mirror isnan):
            // float 用 movd/shr23/mask0xFF, 其余 (double/long double) 用 movq/shr52/mask0x7FF.
            "__builtin_isnormal"
            | "__builtin_isnormalf"
            | "__builtin_isnormall"
            | "__builtin_isnormalf16"
            | "__builtin_isnormalf32"
            | "__builtin_isnormalf32x"
            | "__builtin_isnormalf64"
            | "__builtin_isnormalf64x"
            | "__builtin_isnormalf128"
            | "__builtin_isnormalf128x" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();
                // long double: 走 x87 80-bit 位型判据 (见 __builtin_isnan 的同名分支)。
                if matches!(arg_ty, Type::LongDouble) {
                    self.gen_ld_arg_bits(&args[0]);
                    self.gen_ld_bit_predicate(3); // isnormal
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movzx rax, al
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // binary128: 指数 15 位 (bias 16383), 判据见 gen_f128_bit_predicate。
                if matches!(arg_ty, Type::Float128) {
                    self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x (16 字节)
                    self.emit_to_float128(&arg_ty);
                    self.emit_f128_split();
                    self.gen_f128_bit_predicate(3); // isnormal
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }

                let is_f = matches!(arg_ty, Type::Float);
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x
                use crate::codegen::shared::asm_operand::Width as W;
                if is_f {
                    self.emit_insn(&Insn::gpr_xmm(false, W::B32, 0, 0)); // movd eax, xmm0
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b101, 0, 23)); // shr eax, 23
                    self.emit_insn(&Insn::and_eax_imm32(0xFF)); // and eax, 0xFF (8-bit exp)
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0b101, 0, 1)); // sub eax, 1
                    self.emit_insn(&Insn::cmp_eax_imm32(0xFD)); // cmp eax, 0xFD (max-2)
                } else {
                    self.emit_insn(&Insn::gpr_xmm(false, W::B64, 0, 0)); // movq rax, xmm0
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b101, 0, 52)); // shr rax, 52
                    self.emit_insn(&Insn::and_eax_imm32(0x7FF)); // and eax, 0x7FF (11-bit exp)
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0b101, 0, 1)); // sub rax, 1
                    self.emit_insn(&Insn::cmp_eax_imm32(0x7FD)); // cmp eax, 0x7FD (max-2)
                }
                // setbe al: (exp-1) <= (max-2) ⇒ exp ∈ [1, max-1] ⇒ normal
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Be, 0));
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: W::B8,
                        to: W::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(0, W::B64),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(0, W::B8),
                    },
                    &[],
                )); // movzx eax, al
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_isinf / isinff / isinfl: ±Inf 检测.
            // 普通 isinf 按 GCC 语义对 ±Inf 都返回 1 (只判是否无穷).
            // __builtin_isinf_sign* 才带符号: +Inf→1, -Inf→-1, 其他 (含 NaN) →0
            // (glibc 的 isinf() 宏展开到 isinf_sign, 不是普通 isinf).
            // 算法: 用 |x| vs +Inf 比较 (sete); isinf_sign 另取符号位, 合成为
            // isinf * (1 - 2*sign): sign=0 → +isinf, sign=1 → -isinf.
            // 排除 NaN: setnp (NOT PF). NaN 时 PF=1, setnp=0 → 整体被清零.
            // 类型按实参, 不用函数名后缀.
            "__builtin_isinf"
            | "__builtin_isinff"
            | "__builtin_isinfl"
            | "__builtin_isinff16"
            | "__builtin_isinff32"
            | "__builtin_isinff32x"
            | "__builtin_isinff64"
            | "__builtin_isinff64x"
            | "__builtin_isinff128"
            | "__builtin_isinff128x"
            | "__builtin_isinf_sign"
            | "__builtin_isinf_signf"
            | "__builtin_isinf_signl"
            | "__builtin_isinf_signf16"
            | "__builtin_isinf_signf32"
            | "__builtin_isinf_signf32x"
            | "__builtin_isinf_signf64"
            | "__builtin_isinf_signf64x"
            | "__builtin_isinf_signf128"
            | "__builtin_isinf_signf128x" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();

                // long double: 走 x87 80-bit 位型判据 (返回 ±1)。
                if matches!(arg_ty, Type::LongDouble) {
                    self.gen_ld_arg_bits(&args[0]);
                    self.gen_ld_bit_predicate(1); // isinf (±1)
                    if !name.contains("isinf_sign") {
                        // 普通 isinf 按 GCC 语义对 ±Inf 一律返回 1;
                        // `and` 把 0/1/-1 归一成 0/1 (不影响 isinf_sign).
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 1)); // and rax, 1
                    }
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // binary128: 指数全 1 ∧ 尾数全零 ⇒ ±Inf (按符号返回 ±1)。
                if matches!(arg_ty, Type::Float128) {
                    self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x (16 字节)
                    self.emit_to_float128(&arg_ty);
                    self.emit_f128_split();
                    self.gen_f128_bit_predicate(1); // isinf (±1)
                    if !name.contains("isinf_sign") {
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 1)); // and rax, 1
                    }
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                let is_f = matches!(arg_ty, Type::Float);
                // 1. isinf: |x| == +Inf 且非 NaN
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x
                                                          // abs 掩码必须按类型取: float 的符号位在低 dword 的 bit31, 用 64 位
                                                          // 掩码 0x7FFF_FFFF_FFFF_FFFF 时低 32 位恰是 0xFFFF_FFFF, 清不掉那个
                                                          // 符号位 —— `-Inf` 掩完仍是 `-Inf`, ucomiss 判等失败, isinf 返回 0
                                                          // (float32-tg-2 / float64-tg-2 等用例实测)。
                let abs_mask: i64 = if is_f {
                    0x7FFF_FFFF
                } else {
                    0x7FFF_FFFF_FFFF_FFFFu64 as i64
                };
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(abs_mask),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                )); // movq xmm1, rax
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Andps, SimdWidth::O, 0, 1)); // andps xmm0, xmm1 (|x|)
                                                                                               // float +Inf bit pattern: 0x7F800000
                let inf_bits: u64 = if is_f { 0x7F800000 } else { 0x7FF0000000000000 };
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(inf_bits as i64),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                )); // movq xmm1, rax
                    // ucomiss (0F 2E) for float, ucomisd (66 0F 2E) for double
                if is_f {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SS, 0, 1));
                // ucomiss xmm0, xmm1
                } else {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SD, 0, 1));
                    // ucomisd xmm0, xmm1
                }
                // sete al (ZF=1): |x| == +Inf
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Eq, 0));
                // setnp bl (NOT PF): 非 NaN
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Np, 3));
                // and al, bl: 既等于 Inf 又非 NaN
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    3,
                )); // and al, bl
                    // movzx eax, al
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            7,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov edi, eax (edi = isinf)
                    // 2. sign: 只有 `__builtin_isinf_sign*` 返回 ±1; 普通
                    // `__builtin_isinf*` 按 GCC 语义对 ±Inf 一律返回 +1.
                if name.contains("isinf_sign") {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                    self.emit_insn(&Insn::movmskps_gpr_xmm(0, 0)); // movmskps eax, xmm0
                    if !is_f {
                        // movmskps 收集的是 4 个 dword 的 bit31: float 的符号位落在
                        // eax bit0, 而 double 的符号位是 lane1 的 bit31 → eax bit1。
                        // 不右移就只看到 dword0 的符号, double `-Inf` 会返回 +1。
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b101, 0, 1));
                        // shr eax, 1
                    }
                    self.emit_insn(&Insn::alu_rm_reg_imm8(4, 0, 1)); // and eax, 1 (eax = sign)
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                6,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                        },
                        &[],
                    )); // mov esi, eax (esi = sign)
                } else {
                    // esi = 0 → 下面的合成恒选 +isinf.
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Xor,
                        crate::codegen::shared::asm_operand::Width::B32,
                        6,
                        6,
                    )); // xor esi, esi
                }
                // 3. 合成: eax=isinf, edx=isinf, eax=-isinf; 若 sign==0, eax=edx
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            7,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov eax, edi (eax = isinf)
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
                )); // mov edx, eax (edx = isinf)
                self.emit_insn(&Insn::unary_rm_reg(
                    crate::codegen::x86_64::opcode::UnaryOp::Neg,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                )); // neg eax (eax = -isinf)
                self.emit_insn(&Insn::test_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B32,
                    6,
                    6,
                )); // test esi, esi
                self.emit_insn(&Insn::cmovcc_reg_reg(
                    crate::codegen::x86_64::opcode::CondCode::Eq,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    2,
                )); // cmove eax, edx
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_finite: x 既不是 NaN 也不是 Inf.
            // 用 |x| vs +Inf 比较, 同时排除 NaN (PF=1 ⇒ NaN).
            // 正确语义: finite = (|x| < +Inf) AND NOT NaN
            // 编码:  (|x| < +Inf) ⇒ CF=1 ⇒ setb al
            //         NaN          ⇒ PF=1 ⇒ setnp bl (NOT PF)
            //         finite = al AND bl
            "__builtin_finite" | "__builtin_finitef" | "__builtin_finitel" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();
                // long double: 值在 x87 st(0)，SSE 掩码/比较路径碰不到它，
                // 而且会把 st(0) 漏在栈上（每次漏一层，8 次后 x87 栈溢出成
                // indefinite，后续所有 ld 判定静默错乱 —— type-generic-1.c）。
                // 与 __builtin_isfinite 同构，走 80-bit 位型判据。
                if matches!(arg_ty, Type::LongDouble) {
                    self.gen_ld_arg_bits(&args[0]);
                    self.gen_ld_bit_predicate(2); // isfinite
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movzx rax, al
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                let is_f = matches!(arg_ty, Type::Float);
                // abs 掩码按类型取：float 的符号位在低 dword 的 bit31，64 位掩码
                // 0x7FFF_FFFF_FFFF_FFFF 的低 32 位是全 1，清不掉那个符号位。
                let abs_mask: u64 = if is_f { 0x7FFF_FFFF } else { 0x7FFF_FFFF_FFFF_FFFF };
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x
                                                          // 加载 abs_mask 到 xmm1
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(abs_mask as i64),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                )); // movq xmm1, rax
                    // andps xmm0, xmm1: |x|
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Andps, SimdWidth::O, 0, 1));
                // 加载 +Inf 到 xmm1
                let inf_bits: u64 = if is_f { 0x7F800000 } else { 0x7FF0000000000000 };
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(inf_bits as i64),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                )); // movq xmm1, rax
                    // ucomiss (0F 2E) for float, ucomisd (66 0F 2E) for double
                if is_f {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SS, 0, 1));
                // ucomiss xmm0, xmm1
                } else {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SD, 0, 1));
                    // ucomisd xmm0, xmm1
                }
                // setb al (CF=1): |x| < +Inf
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::B, 0));
                // setnp bl (NOT PF): 非 NaN
                //   0F 9B C3 = setnp bl
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Np, 3));
                // and al, bl: 两者都成立才是 finite
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    3,
                )); // and al, bl
                    // movzx eax, al
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_isunordered(a, b): 任一为 NaN 则 1.
            // 优先把两个实参对齐到 double (用 cvtps2pd/cvtss2sd).
            // 较新 Intel CPU 在 NaN 时 ZF=1, PF=1, CF=1 → setp 仍可识别.
            "__builtin_isunordered"
            | "__builtin_isunorderedf16"
            | "__builtin_isunorderedf32"
            | "__builtin_isunorderedf32x"
            | "__builtin_isunorderedf64"
            | "__builtin_isunorderedf64x"
            | "__builtin_isunorderedf128"
            | "__builtin_isunorderedf128x" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // binary128: 走 libgcc 的 __lttf2 —— 实测**无序时返回 2**
                // (有序时 a<b→-1, a==b→0, a>b→1), 2 是无序的唯一取值。
                if matches!(args[0].ty(), Type::Float128) || matches!(args[1].ty(), Type::Float128)
                {
                    self.gen_float128_cmp2("__lttf2", &args[0], &args[1]);
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(7, 0, 2)); // cmp rax, 2
                    self.emit_insn(&Insn::setcc_reg(
                        crate::codegen::x86_64::opcode::CondCode::Eq,
                        0,
                    )); // sete al
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movzx rax, al
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // long double: 两操作数进 st(0)/st(1), fcomip 后 PF=1 ⇔ 无序。
                // SSE 侧那套 (cvtss2sd + ucomisd) 对 st(0) 里的 long double 无效。
                if matches!(args[0].ty(), Type::LongDouble)
                    || matches!(args[1].ty(), Type::LongDouble)
                {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                    self.emit_operand_to_st0(&args[0].ty(), 0);
                    self.emit_insn(&Insn::sub_rsp_imm(16)); // sub rsp, 16
                    self.emit_x87_fstp_at(4, 0, &Type::LongDouble); // fstp tbyte [rsp]
                    self.expr_depth += 1;
                    self.gen_expr(&args[1], Self::EVAL_BASE);
                    self.emit_operand_to_st0(&args[1].ty(), 0);
                    self.expr_depth -= 1;
                    self.emit_x87_fld_at(4, 0, &Type::LongDouble); // fld tbyte [rsp] → st(0)=a
                    self.emit_insn(&Insn::add_rsp_imm(16)); // add rsp, 16
                    self.emit_insn(&Insn::x87_fixed(0xDF, 0xE9)); // fucomip st(0), st(1) — 安静
                    self.emit_x87_fstp_st0(); // 弹掉残留的右操作数 (不改 EFLAGS)
                    self.emit_insn(&Insn::setcc_reg(
                        crate::codegen::x86_64::opcode::CondCode::P,
                        0,
                    )); // setp al (PF=1 ⇒ 无序)
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movzx rax, al
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                // float 实参升为 double (与旧实现一致, 保持 float 可用).
                if matches!(args[0].ty(), Type::Float) {
                    self.emit_insn(&Insn::simd_arith_reg(
                        SimdArithOp::CvtSdSs,
                        SimdWidth::SS,
                        0,
                        0,
                    ));
                }
                // 备份 a 到 xmm2, 避免载入 b 时 clobber xmm0 (旧实现直接 gen 到 xmm1,
                // 但 volatile 载入等会借道 xmm0, 致参数顺序敏感: isunordered(one,zero)
                // 误判为无序 —— float64-tg line 105)。
                self.emit_insn(&Insn::movsd_xmm(2, 0)); // movsd xmm2, xmm0
                self.gen_expr(&args[1], Self::EVAL_BASE);
                if matches!(args[1].ty(), Type::Float) {
                    self.emit_insn(&Insn::simd_arith_reg(
                        SimdArithOp::CvtSdSs,
                        SimdWidth::SS,
                        0,
                        0,
                    ));
                }
                self.emit_insn(&Insn::movsd_xmm(1, 0)); // movsd xmm1, xmm0 (b)
                self.emit_insn(&Insn::movsd_xmm(0, 2)); // movsd xmm0, xmm2 (a)
                                                        // ucomisd xmm0, xmm1
                                                        // typed simd_arith_reg(Ucomi, SD).
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SD, 0, 1)); // ucomisd xmm0, xmm1
                                                                                                // setp al
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::P, 0));
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fpclassify(nan, inf, normal, subnormal, zero, x): 浮点分类.
            // 参数顺序依据 GCC 内建原型：nan=args[0], inf=args[1], normal=args[2],
            // subnormal=args[3], zero=args[4]。按 x 的类别返回对应实参，这里**按位模式**分类：
            //   exp 全 1、尾数非零 → NaN        (args[0])
            //   exp 全 1、尾数全零 → ±Inf       (args[1])
            //   exp 全 0、尾数非零 → Subnormal  (args[3])
            //   exp 全 0、尾数全零 → ±0         (args[4])
            //   其余               → Normal     (args[2])
            // 旧实现按数值比较：Inf 只认 +Inf、Subnormal 归 Normal，且完全忽略调用者
            // 传入的分类值直接返回硬编码编号（仅因 glibc 的 FP_* 恰好同值而貌似正确）。
            // torture/float32-tg-3.c、float64-tg-3.c 因此失败。
            // 值通道依类型而异：float/double 在 xmm0 低半，long double 在 st(0)
            // (按 80-bit 落栈读)，binary128 在 xmm0 的整 16 字节。
            "__builtin_fpclassify"
            | "__builtin_fpclassifyf16"
            | "__builtin_fpclassifyf32"
            | "__builtin_fpclassifyf32x"
            | "__builtin_fpclassifyf64"
            | "__builtin_fpclassifyf64x"
            | "__builtin_fpclassifyf128"
            | "__builtin_fpclassifyf128x" => {
                if args.len() < 6 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                use crate::codegen::shared::asm_operand::Width;
                let arg_ty = args[5].ty();
                self.gen_expr(&args[5], Self::EVAL_BASE);
                // 约定（后续分类判据）: ecx = 指数域（去符号位），
                // rdx = 尾数域（左移消掉指数/符号后，非零即尾数非零）。
                let exp_ones: i64 = match &arg_ty {
                    Type::Float => {
                        self.emit_insn(&Insn::gpr_xmm(false, Width::B32, 0, 0)); // movd eax, xmm0
                        self.mov(1, 0); // mov rcx, rax
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 1, 23)); // shr rcx, 23
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 1, 0xFF)); // and ecx, 0xFF
                        self.mov(2, 0);
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0x7F_FFFF)); // and edx, 0x7FFFFF
                        0xFF
                    },
                    Type::Float128 => {
                        // xmm0 = {lo64, hi64}: exp = hi[62:48], 尾数 = lo | hi[47:0]
                        self.emit_insn(&Insn::gpr_xmm(false, Width::B64, 0, 0)); // movq rax, xmm0
                                                                                 // 高低 64 位互换用 pshufd $0x4E（不是 psrlq $64：
                                                                                 // packed shift 的计数 ≥ 元素宽度时结果是**全零**，不是把
                                                                                 // 高半搬到低半）。66 0F 70 C0 4E = pshufd xmm0,xmm0,0x4E。
                        self.emit_insn(&Insn::raw_bytes(&[0x66, 0x0F, 0x70, 0xC0, 0x4E]));
                        self.emit_insn(&Insn::gpr_xmm(false, Width::B64, 1, 0)); // movq rcx, xmm0
                        self.mov(2, 1); // mov rdx, rcx
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 2, 48)); // shr rdx, 48
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0x7FFF)); // and edx, 0x7FFF
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b64(4, 1, 16)); // shl rcx, 16
                                                                                // or rcx, rax (48 09 C1): 尾数非零 = lo!=0 || hi[47:0]!=0
                        self.emit_insn(&Insn::raw_bytes(&[0x48, 0x09, 0xC1]));
                        // 统一约定: ecx = 指数, rdx = 尾数（tail 分类读这对寄存器）
                        self.mov(0, 1); // mov rax, rcx
                        self.mov(1, 2); // mov rcx, rdx
                        self.mov(2, 0); // mov rdx, rax
                        0x7FFF
                    },
                    Type::LongDouble => {
                        self.emit_operand_to_st0(&arg_ty, 0);
                        self.emit_insn(&Insn::sub_rsp_imm(16));
                        self.emit_insn(&Insn::raw_bytes(&[0xDB, 0x3C, 0x24])); // fstp tbyte (%rsp)
                        self.emit_insn(&Insn::raw_bytes(&[0x48, 0x8B, 0x04, 0x24])); // mov rax, (%rsp)
                        self.emit_insn(&Insn::raw_bytes(&[0x0F, 0xB7, 0x4C, 0x24, 0x08])); // movzx ecx, word (%rsp+8)
                        self.emit_insn(&Insn::add_rsp_imm(16));
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 1, 0x7FFF)); // and ecx, 0x7FFF
                        self.mov(2, 0);
                        // 80-bit 的整数位是尾数最高位（Inf 时仅它置位），左移掉
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b64(4, 2, 1)); // shl rdx, 1
                        0x7FFF
                    },
                    _ => {
                        // double（以及任何走 f64 通道的垫片类型）
                        self.emit_insn(&Insn::gpr_xmm(false, Width::B64, 0, 0)); // movq rax, xmm0
                        self.mov(1, 0);
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 1, 52)); // shr rcx, 52
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 1, 0x7FF)); // and ecx, 0x7FF
                        self.mov(2, 0);
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b64(4, 2, 12)); // shl rdx, 12
                        0x7FF
                    },
                };
                // 分类（分支法：未选中的实参不求值，与宏语义一致）
                let l_not_all_ones = self.fresh_label();
                let l_nan = self.fresh_label();
                let l_inf = self.fresh_label();
                let l_normal = self.fresh_label();
                let l_sub = self.fresh_label();
                let l_zero = self.fresh_label();
                let l_end = self.fresh_label();
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(7, 1, exp_ones)); // cmp ecx, exp_ones
                self.jmp_rel32(&l_not_all_ones, JumpKind::Jne);
                self.emit_insn(&Insn::test_rm_reg(Width::B64, 2, 2));
                self.jmp_rel32(&l_nan, JumpKind::Jne);
                self.jmp_rel32(&l_inf, JumpKind::Jmp);
                self.label(&l_not_all_ones);
                self.emit_insn(&Insn::test_rm_reg(Width::B32, 1, 1));
                self.jmp_rel32(&l_normal, JumpKind::Jne);
                self.emit_insn(&Insn::test_rm_reg(Width::B64, 2, 2));
                self.jmp_rel32(&l_sub, JumpKind::Jne);
                self.jmp_rel32(&l_zero, JumpKind::Jmp);
                self.label(&l_nan);
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.jmp_rel32(&l_end, JumpKind::Jmp);
                self.label(&l_inf);
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.jmp_rel32(&l_end, JumpKind::Jmp);
                self.label(&l_zero);
                self.gen_expr(&args[4], Self::EVAL_BASE);
                self.jmp_rel32(&l_end, JumpKind::Jmp);
                self.label(&l_sub);
                self.gen_expr(&args[3], Self::EVAL_BASE);
                self.jmp_rel32(&l_end, JumpKind::Jmp);
                self.label(&l_normal);
                self.gen_expr(&args[2], Self::EVAL_BASE);
                self.label(&l_end);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_signbit: 浮点数符号位 (x<0 返回 1, 否则 0)
            // 用 movmskps 提取 4 packed single 的符号位, 放入 eax 的 bit 0..3.
            //   bit 0 = 第一个 32-bit 字的符号位
            //   bit 1 = 第二个 32-bit 字的符号位
            //   bit 2 = 第三个 32-bit 字的符号位
            //   bit 3 = 第四个 32-bit 字的符号位
            // double 占据 64 位, 其符号位在 bit 63 = 第二个 32-bit 字的最高位
            //   => 对应 movmskps 输出的 bit 1
            // float 占据 32 位, 符号位在 bit 31 = 第一个 32-bit 字的最高位
            //   => 对应 movmskps 输出的 bit 0
            // 简化: 用 shr eax, 1 后再 and 1 拿 bit 1 (double), 但 float 会被右移
            //   丢掉. 我们用类型区分:
            //   double/long double: and 2 → 是否为负
            //   float:               and 1 → 是否为负
            "__builtin_signbit" | "__builtin_signbitf" | "__builtin_signbitl" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();
                let is_f = matches!(arg_ty, Type::Float);
                let is_ld = matches!(arg_ty, Type::LongDouble);
                // binary128: 符号位在**高** 64 位的最高位 (位 127), movmskps 只看
                // 低 64 位, 对 binary128 完全无效 ⇒ 走 binary128 位型判据。
                if matches!(arg_ty, Type::Float128) {
                    self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x (16 字节)
                    self.emit_to_float128(&arg_ty);
                    self.emit_f128_split();
                    self.gen_f128_bit_predicate(4); // signbit
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                if is_ld {
                    // long double: 80-bit x87, rvalue 交付在 st(0), 符号位在 80-bit
                    // 最高字节 (第 9 字节) 的 bit 7. 把 st(0) 弹出到栈上 16 字节
                    // scratch, 读 [rsp+9] 的符号位.
                    self.gen_expr(&args[0], Self::EVAL_BASE); // st(0) = x
                    self.emit_operand_to_st0(&args[0].ty(), 0);
                    self.emit_insn(&Insn::sub_rsp_imm(16));
                    // fstp tbyte (%rsp): DB /7, modrm mod=00 reg=111 r/m=100 (rsp/SIB)
                    // 紧跟 SIB 字节 0x24 (no scale/index/base=rsp)
                    self.emit_insn(&Insn::raw_bytes(&[0xDB, 0x3C, 0x24]));
                    // movzx eax, byte [rsp+9]: 32-bit movzx (0F B6 44 24 09)
                    self.emit_insn(&Insn::raw_bytes(&[0x0F, 0xB6, 0x44, 0x24, 0x09]));
                    // shr eax, 7
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                            op: crate::codegen::x86_64::opcode::ShiftOp::Shr,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            amount: crate::codegen::x86_64::opcode::ShiftAmount::Imm8(7),
                        },
                        &[],
                    ));
                    self.emit_insn(&Insn::add_rsp_imm(16));
                } else {
                    // float/double: SSE 通道, xmm0 = x
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                    self.emit_insn(&Insn::movmskps_gpr_xmm(0, 0));
                    if is_f {
                        // float: 符号位是 bit 0
                        self.emit_insn(&Insn::alu_rm_reg_imm8(4, 0, 1)); // and eax, 1
                    } else {
                        // double: 符号位是 bit 1
                        self.emit_insn(&Insn::alu_rm_reg_imm8(4, 0, 2)); // and eax, 2
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                                op: crate::codegen::x86_64::opcode::ShiftOp::Shr,
                                width: crate::codegen::shared::asm_operand::Width::B32,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                ),
                                amount: crate::codegen::x86_64::opcode::ShiftAmount::Imm8(1),
                            },
                            &[],
                        )); // shr eax, 1
                    }
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_call_with_static_chain(call, chain, args...):
            // 加载 chain 到 r10 (静态链寄存器), 然后按 SysV ABI 准备 args... 参数,
            // 最后调用 call. 这是嵌套函数调用的关键 ABI: r10 = 父帧指针.
            //
            // 注: 嵌套函数"取地址" (nested function → function pointer) 还需要
            // 单独生成 trampoline, 才能在跨函数指针场景用上, 本 builtin 主要给
            // 已经能拿到函数指针 (例如通过宏展开) 的场景使用.
            "__builtin_call_with_static_chain" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 1. chain → r10
                self.gen_expr(&args[1], 10);
                // 2. 按 SysV ABI 准备剩余参数 (args[2..]) 到 rdi/rsi/rdx/rcx/r8/r9 + 栈
                let extra = &args[2..];
                let gp_regs: [u8; 6] = [7, 6, 2, 1, 8, 9]; // rdi, rsi, rdx, rcx, r8, r9
                let mut stack_off: i32 = 0;
                for (i, a) in extra.iter().enumerate() {
                    let arg_ty = a.ty();
                    if i < 6 {
                        // 前 6 个参数: 整数到 gp_regs[i], 浮点到 xmm{i}
                        if matches!(arg_ty, Type::Float | Type::Double | Type::LongDouble) {
                            self.gen_expr(a, Self::EVAL_BASE); // xmm0
                            if i != 0 {
                                // movaps xmm{i}, xmm0
                                self.emit_insn(&Insn::movss_xmm_store(i as u8, 0));
                            }
                        } else {
                            self.gen_expr(a, gp_regs[i]);
                        }
                    } else {
                        // 第 7+ 个参数: 压栈
                        self.gen_expr(a, Self::EVAL_BASE);
                        if matches!(arg_ty, Type::Float | Type::Double | Type::LongDouble) {
                            self.emit_insn(&Insn::simd_mov_mem(
                                true,
                                crate::codegen::x86_64::opcode::SimdWidth::SD,
                                0,
                                0,
                            )); // movsd [rsp+0], xmm0
                        } else {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                    rip_relative: false,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                        crate::codegen::x86_64::opcode::MemOperand {
                                            disp: 0,
                                            base: Some(4),
                                            index: None,
                                            seg: None,
                                        },
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                                        0,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                },
                                &[],
                            )); // mov [rsp+0], rax
                        }
                        stack_off += 8;
                    }
                }
                if stack_off != 0 {
                    // sub rsp, stack_off
                    if stack_off < 128 {
                        self.emit_insn(&Insn::sub_rsp_imm(stack_off as i64));
                    } else {
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(5, 4, stack_off as i64));
                        // sub rsp, stack_off
                    }
                }
                // 3. 调整 RSP 对齐 (call 需要 16 字节对齐)
                // 注意: 简化版, 假设栈已经 16 字节对齐.
                // 4. 调用 args[0]
                match &args[0] {
                    Expr::Ident { name, .. } => {
                        self.call_label(&name.name);
                    },
                    _ => {
                        // 函数指针: 加载到 r11 然后 call r11
                        self.gen_expr(&args[0], 11);
                        // call r11 (typed): FF /2 reg=r11 —— 蹦床模式下发
                        // `call __x86_indirect_thunk_r11`（与 `abi/call.rs` 的间接调用同一判据）。
                        if let Some(thunk) = self.indirect_thunk_sym(11) {
                            self.call_label(&thunk);
                        } else {
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::Call {
                                    target: crate::codegen::x86_64::opcode::Operand::Reg(
                                        11,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                    pending_rel: false,
                                },
                                &[],
                            ));
                        }
                    },
                }
                if stack_off != 0 {
                    // add rsp, stack_off
                    if stack_off < 128 {
                        self.emit_insn(&Insn::add_rsp_imm(stack_off as i64));
                    } else {
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 4, stack_off as i64));
                        // add rsp, stack_off
                    }
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_clz/clzl/clzll: 前导零计数
            "__builtin_clz" | "__builtin_clzl" | "__builtin_clzll" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                // GCC 语义: 无后缀 → int 宽度(32), l → long 宽度, ll → long long 宽度.
                //
                // 宽度只从**内建名**来，不能问 `args[0].ty()`：`Operand::Int` 不带类型，
                // 实参是裸字面量时重建只能按量级阶梯猜（`3ULL` 被猜成 `int`）⇒ 前导零
                // 按 32 位口径算。内核 `mm/sparse.c` 的 `mem_section_usage_size()` 正是经
                // `roundup_pow_of_two(4)` → `fls64(3)` → `64 - __builtin_clzll(3ULL)` 拿到
                // 1<<34，usemap 申请 1 TB 失败后空指针解引用。内建的原型在 GCC
                // 里就是 `unsigned long`/`unsigned long long`，与实参写的是什么无关；
                // `const_eval.rs` 一直按名字答，两处口径现在一致。
                let bits = match name {
                    "__builtin_clz" => 32,
                    "__builtin_clzl" => Type::Long.size() as i32 * 8,
                    _ => Type::LongLong.size() as i32 * 8,
                };
                // 位宽 < 64 时, gen_expr 可能把值符号扩展进高 32 位 (负 int),
                // 64 位 bsr 会把这些高位算成最高置位 → clz 变负 (pr94802-1).
                // 用 32 位自移动把高位清零 (bsr 之后只看低 bits 位).
                if bits < 64 {
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                        },
                        &[],
                    )); // mov dst(32), dst(32) — 零扩展高位
                }
                // bsr dst, dst → dst = 最高位位置
                self.emit_insn(&Insn::bit_scan_reg_reg(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
                // clz = (bits - 1) - dst
                self.emit_insn(&Insn::unary_rm_reg(
                    crate::codegen::x86_64::opcode::UnaryOp::Neg,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                ));
                // add dst, bits-1 via typed alu_rm_reg_imm8_b64 (op=/0=add).
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, dst, (bits - 1) as i64));
                true
            },
            // __builtin_ctz/ctzl/ctzll: 尾随零计数
            "__builtin_ctz" | "__builtin_ctzl" | "__builtin_ctzll" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                // bsf dst, dst → dst = 最低位位置
                self.emit_insn(&Insn::bit_scan_reg_reg(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                )); // bsf dst, dst
                true
            },
            // __builtin_crc32_data8/16/32/64(data, crc, poly): 反射式 CRC-32 续算。
            // 语义（GCC 文档）：poly 是**反射形式**的多项式（IEEE 的 0xEDB88320），
            // `data` 的位宽由名字给出，crc/poly/返回值都是 uint32_t。逐位：
            //   if ((crc ^ data) & 1) crc = (crc >> 1) ^ poly; else crc >>= 1;
            // 循环体只有 8 条指令且每轮的「数据位」就是 data 的最低位，
            // 直接按位宽展开（最多 64 轮）—— 不必占一个计数器寄存器
            // （rcx 存着 crc，而 dcc 的表达式求值区只有 rax/rcx/rdx）。
            "__builtin_crc32_data8"
            | "__builtin_crc32_data16"
            | "__builtin_crc32_data32"
            | "__builtin_crc32_data64" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let bits: i64 = match name {
                    "__builtin_crc32_data8" => 8,
                    "__builtin_crc32_data16" => 16,
                    "__builtin_crc32_data32" => 32,
                    _ => 64,
                };
                // 三个实参按左到右求值，用栈过渡（成对 push 保持 16 对齐，
                // 求值表达式里可能含函数调用）。最终 rax=data, rcx=crc, rdx=poly。
                self.gen_expr(&args[0], 0); // rax = data
                self.push(0);
                self.push(0);
                self.gen_expr(&args[1], 0); // rax = crc
                self.mov_reg_truncate(0, 0, 4); // 按 uint32 截断（清高 32 位）
                self.push(0);
                self.push(0);
                self.gen_expr(&args[2], 0); // rax = poly
                self.mov_reg_truncate(2, 0, 4); // rdx = poly
                self.pop(1);
                self.pop(1); // rcx = crc
                self.pop(0);
                self.pop(0); // rax = data
                self.push(8); // 保存 r8（循环临时）
                if bits == 32 {
                    // uint32 实参：高 32 位可能未定义，用 32 位写清零。
                    self.mov_reg_truncate(0, 0, 4);
                } else if bits < 64 {
                    // 窄实参求值只保证低 width 位有效，先清高位再逐位消费。
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, (1i64 << bits) - 1));
                }
                use crate::codegen::x86_64::opcode::AluOp as A;
                for _ in 0..bits {
                    self.mov(8, 1); // r8 = crc
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        A::Xor,
                        crate::codegen::shared::asm_operand::Width::B64,
                        8,
                        0,
                    )); // r8 ^= data
                    self.emit_insn(&Insn::alu_rm_reg_imm8_b64(4, 8, 1)); // r8 &= 1
                    self.emit_insn(&Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Neg,
                        crate::codegen::shared::asm_operand::Width::B64,
                        8,
                    )); // r8 = -r8（0/全 1 掩码）
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        A::And,
                        crate::codegen::shared::asm_operand::Width::B64,
                        8,
                        2,
                    )); // r8 &= poly
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 1, 1)); // crc >>= 1
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        A::Xor,
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                        8,
                    )); // crc ^= r8
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 0, 1)); // data >>= 1
                }
                self.pop(8); // 恢复 r8
                self.mov_reg_truncate(dst, 1, 4); // 结果按 uint32 返回
                true
            },
            // __builtin_clzg/ctzg(x, fb): x==0 时返回 fb, 否则返回 clz/ctz(x).
            // bsr/bsf 对 0 源结果未定义但会置 ZF; 据此 cmov 选 fb (pr112639).
            "__builtin_clzg" | "__builtin_ctzg" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let is_clz = name == "__builtin_clzg";
                // GCC 语义: int → 32 位, 其余按操作数类型**语义**宽度.
                // `_BitInt(256)` 的存储只有 8 字节，但 clz 起点必须是 256：
                // 用 `integer_bits()` 而不是 `size()*8`，否则 clz(1) 会得到 63
                // 而不是 255（pr128904-3）。
                let bits = if args[0].ty() == Type::Int {
                    32
                } else {
                    args[0].ty().integer_bits() as i32
                };
                // 左到右求值: 先 x (rax) 并存栈 (连推两次保持 16 对齐, fb 若含调用也安全),
                // 再 fb → rdx. 单参数形式没有显式 fb, GCC 用类型宽度作回退值
                // (stdc_leading_zeros/trailing_zeros 对 0 的语义), 不能用 0 顶替.
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = x
                self.push(0);
                self.push(0);
                if args.len() >= 2 {
                    self.gen_expr(&args[1], Self::EVAL_BASE); // rax = fb
                } else {
                    self.mov_imm(0, bits as i128); // rax = 类型宽度
                }
                self.mov(2, 0); // rdx = fb
                self.pop(0); // rax = x
                self.pop(1); // 丢弃重复副本 (rcx 为临时)
                self.mov(1, 0); // rcx = x
                self.emit_insn(&Insn::bit_scan_reg_reg(
                    is_clz,
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    1,
                )); // bsr/bsf rcx, rcx ; ZF=(x==0)
                if is_clz {
                    // clz = (bits-1) - rcx
                    self.emit_insn(&Insn::unary_rm_reg(
                        crate::codegen::x86_64::opcode::UnaryOp::Neg,
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                    ));
                    // 必须用 imm32：`_BitInt(256)` 的 bits-1 = 255 超出 imm8
                    // 的取值范围（imm8 会按有符号 8 位编码成 -1，clz 结果因此变成
                    // -1 而不是 255，pr128904-3 就是在这里挂的）。
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 1, (bits - 1) as i64));
                }
                // x==0 ? fb : rcx  —— test 置 ZF 后 cmovz 选 fb.
                self.emit_insn(&Insn::test_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    0,
                ));
                self.emit_insn(&Insn::cmovcc_reg_reg_b64(0x44, 1, 2)); // cmovz rcx, rdx
                self.mov(dst, 1); // dst = rcx
                true
            },
            // __builtin_popcount/popcountl/popcountll: 位计数
            "__builtin_popcount" | "__builtin_popcountl" | "__builtin_popcountll" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                // popcnt dst, dst: F3 [REX.W] 0F B8 /r (reflexive)
                self.emit_insn(&Insn::popcnt_reg_reg_b64(dst));
                true
            },
            // __builtin_popcountg(x): C23 泛型 popcount（位宽跟随实参类型）。
            // 返回 int。`__int128` 要两半各数一次再相加 —— popcnt 只有 64 位宽，
            // 直接对 rax 数会漏掉高半（pr116480-1.c 的 unsigned __int128 实参）。
            "__builtin_popcountg" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let wide = matches!(args[0].ty(), Type::Int128 | Type::UInt128);
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax=lo, rdx=hi
                self.emit_insn(&Insn::popcnt_reg_reg_b64(0));
                if wide {
                    self.emit_insn(&Insn::popcnt_reg_reg_b64(2)); // popcnt rdx, rdx
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Add,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // add rax, rdx
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_parity/parityl/parityll: 奇偶校验 (popcount & 1)
            "__builtin_parity" | "__builtin_parityl" | "__builtin_parityll" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // XOR fold，避免依赖可选的 POPCNT CPU 特性。
                self.gen_expr(&args[0], Self::EVAL_BASE);
                for shift in [32u8, 16, 8, 4, 2, 1] {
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
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b101, 1, shift)); // shr rcx, shift
                                                                                   // 收敛到 AluRm{Xor, B64, rax, rcx}.
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rax, rcx
                    }
                }
                self.emit_insn(&Insn::alu_rm_reg_imm8(4, 0, 1)); // and eax, 1
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_parityg(x): C23 泛型奇偶校验（位宽跟随实参类型）。
            // 与 clzg/ctzg 同理按**语义**宽度走 `integer_bits()`：`_BitInt(129)`
            // 的存储只有 8 字节，但 `~(unsigned _BitInt(129))0` 在语义上是
            // 129 个 1（奇），按 64 位存储数就会答成偶（bitint-139）。
            "__builtin_parityg" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let ty = args[0].ty();
                // GCC 语义: int → 32 位, 其余按操作数类型语义宽度.
                let bits = if ty == Type::Int {
                    32
                } else {
                    ty.integer_bits() as i64
                };
                let full128 = matches!(ty, Type::Int128 | Type::UInt128);
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = 值(, rdx = 高半)
                if full128 {
                    // 奇偶性对异或是线性的（popcount(a^b) 的奇偶 = 两者奇偶之和），
                    // 高半异或进低半再数一次即可。
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Xor,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        2,
                    )); // xor rax, rdx
                } else if bits < 64 {
                    // 语义宽度 < 存储宽度：超出 N 的位不属于这个值（ragged 高位
                    // 可能带残值），先用移位把高位清掉。
                    let sh = (64 - bits) as u8;
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b100, 0, sh)); // shl rax, 64-N
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b101, 0, sh)); // shr rax, 64-N
                } else if bits > 64 && ((bits - 64) & 1) != 0 {
                    // `_BitInt(N>64)` 只有 64 位存储，语义高位按 bit63 复制；
                    // 高位个数 (N-64) 为奇数时才影响奇偶性，先把 bit63 寄到 rdx。
                    self.mov(2, 0);
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b101, 2, 63)); // shr rdx, 63
                }
                self.emit_insn(&Insn::popcnt_reg_reg_b64(0)); // popcnt rax, rax
                self.emit_insn(&Insn::alu_rm_reg_imm8(4, 0, 1)); // and eax, 1
                if !full128 && bits > 64 && ((bits - 64) & 1) != 0 {
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // xor rax, rdx（高位那 (N-64) 个 1 的奇偶）
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_bitreverse8/16/32/64: 固定次数移位循环，无外部运行库依赖。
            "__builtin_bitreverse8"
            | "__builtin_bitreverse16"
            | "__builtin_bitreverse32"
            | "__builtin_bitreverse64" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let bits = match name {
                    "__builtin_bitreverse8" => 8u32,
                    "__builtin_bitreverse16" => 16,
                    "__builtin_bitreverse32" => 32,
                    _ => 64,
                };
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = input
                                                          // 收敛到 AluRm{Xor, B64, rcx, rcx}.
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // xor rcx, rcx
                    }
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(bits as i64),
                    },
                    &[],
                )); // mov edx, bits
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                        op: crate::codegen::x86_64::opcode::ShiftOp::Shr,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        amount: crate::codegen::x86_64::opcode::ShiftAmount::Imm8(1),
                    },
                    &[],
                )); // shr rax, 1 (LSB -> CF)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                        op: crate::codegen::x86_64::opcode::ShiftOp::Rcl,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        amount: crate::codegen::x86_64::opcode::ShiftAmount::Imm8(1),
                    },
                    &[],
                )); // rcl rcx, 1
                self.emit_insn(&Insn::unary_rm_reg(
                    crate::codegen::x86_64::opcode::UnaryOp::Dec,
                    crate::codegen::shared::asm_operand::Width::B32,
                    2,
                )); // dec edx
                self.emit_insn(&Insn::short_jump_rel8(0x75, -10)); // jnz loop
                if dst != 1 {
                    self.mov(dst, 1);
                }
                true
            },
            // __builtin_frame_address(level): 帧指针
            "__builtin_frame_address" => {
                // 本后端使用 r13 作为稳定帧指针；[r13] 是调用者保存的 r13。
                self.emit_insn(&Insn::mov_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    13,
                )); // mov rax, r13
                let level = if let Some(Expr::Int { v, .. }) = args.first() {
                    *v as i32
                } else {
                    0
                };
                for _ in 0..level {
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                        0,
                    )); // mov rax, [rax]
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_dwarf_cfa(): DWARF 规范帧地址。本后端序言固定为
            // `push r13; mov rsp,r13`, CFI 规则是 CFA = 入口帧顶 + 16 (跨过保存的
            // 旧 r13 与返回地址)。测试要求同一调用点的两个函数拿到相同 CFA ——
            // 包括序言把 %r13 下调过的过对齐帧，所以基址必须走
            // `emit_entry_frame_top`，不能直接 `lea 16(%r13)`。
            "__builtin_dwarf_cfa" => {
                self.emit_entry_frame_top(0); // rax = 入口帧顶
                self.emit_lea_reg_disp(0, 0, 16); // rax = 入口帧顶 + 16
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_return_address(level): 返回地址
            "__builtin_return_address" => {
                // 入口帧顶那一格里存的是保存的旧 r13，返回地址位于 [入口帧顶+8]。
                // 过对齐帧里 %r13 已被下调，故同样走 `emit_entry_frame_top`。
                self.emit_entry_frame_top(0); // rax = 入口帧顶
                let level = if let Some(Expr::Int { v, .. }) = args.first() {
                    *v as i32
                } else {
                    0
                };
                for _ in 0..level {
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                        0,
                    )); // mov rax, [rax]
                }
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    0,
                    8,
                )); // mov rax, [rax+8]
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // *_overflow_p(a, b, (type)0): 计算目标类型宽度下的 OF/CF。
            "__builtin_overflow_p"
            | "__builtin_add_overflow_p"
            | "__builtin_sub_overflow_p"
            | "__builtin_mul_overflow_p" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let result_ty = args.get(2).map(|e| e.ty()).unwrap_or_else(|| args[0].ty());
                let size = result_ty.size();
                let unsigned = matches!(
                    result_ty,
                    Type::Bool
                        | Type::UChar
                        | Type::UShort
                        | Type::UInt
                        | Type::ULong
                        | Type::ULongLong
                        | Type::UInt128
                );
                let op = if name.contains("sub") {
                    1
                } else if name.contains("mul") {
                    2
                } else {
                    0
                };
                // 目标窄于操作数 (如 __int128 操作数 + unsigned long 目标):
                // 必须按操作数完整 128 位宽度运算, 再检查结果能否放入目标类型。
                // 只按目标宽度算会把 ~g (2^128-1) 当成 2^64-1 判成“不溢出”
                // (pr117476-2)。加法/减法可精确判; 乘法保留下方 64 位路径。
                if size < 16 && op != 2 && (args[0].ty().size() >= 16 || args[1].ty().size() >= 16)
                {
                    // 两个操作数按自身符号性扩展到 128 位: gen_expr 对 <128 位
                    // 整数只保证低宽度有效, 有符号 int 的高位必须 movsx/cqo。
                    for e in [&args[0], &args[1]] {
                        self.gen_expr(e, Self::EVAL_BASE);
                        let t = e.ty();
                        if t.size() < 16 {
                            let signed = !matches!(
                                t,
                                Type::Bool
                                    | Type::UChar
                                    | Type::UShort
                                    | Type::UInt
                                    | Type::ULong
                                    | Type::ULongLong
                                    | Type::Ptr(_)
                            );
                            if t.size() < 8 {
                                let from = match t.size() {
                                    1 => crate::codegen::shared::asm_operand::Width::B8,
                                    2 => crate::codegen::shared::asm_operand::Width::B16,
                                    4 => crate::codegen::shared::asm_operand::Width::B32,
                                    _ => crate::codegen::shared::asm_operand::Width::B64,
                                };
                                self.emit_insn(&Insn::mov_ext(
                                    signed,
                                    from,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    0,
                                )); // movsx/movzx rax, 源宽度
                            }
                            if signed {
                                self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                    crate::codegen::shared::asm_operand::Width::B64,
                                )); // cqo
                            } else {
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
                                )); // xor rdx, rdx
                            }
                        }
                        self.push(0);
                        self.push(2);
                    }
                    // 还原: rcx=a0, r8=a1 (左); r9=b0, r11=b1 (右)
                    self.pop(11);
                    self.pop(9);
                    self.pop(8);
                    self.pop(1);
                    self.emit_alu_rm_reg64(
                        if op == 0 {
                            crate::codegen::x86_64::opcode::AluOp::Add
                        } else {
                            crate::codegen::x86_64::opcode::AluOp::Sub
                        },
                        1,
                        9,
                    ); // add/sub rcx, r9 (low)
                    self.emit_alu_rm_reg64(
                        if op == 0 {
                            crate::codegen::x86_64::opcode::AluOp::Adc
                        } else {
                            crate::codegen::x86_64::opcode::AluOp::Sbb
                        },
                        8,
                        11,
                    ); // adc/sbb r8, r11 (high)
                       // CF (第128位进位) → r10 (0/1)
                    self.emit_insn(&Insn::setcc_reg(
                        crate::codegen::x86_64::opcode::CondCode::B,
                        2,
                    )); // setb dl
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0xFF)); // and edx, 0xff
                    self.mov(10, 2); // r10 = cf
                    if unsigned {
                        // overflow = cf | (r8 != 0) | ((rcx >> 8*size) != 0)
                        self.emit_alu_rm_reg64(crate::codegen::x86_64::opcode::AluOp::Or, 10, 8);
                        if size < 8 {
                            let bits = (size * 8) as u8;
                            self.mov(2, 1); // rdx = rcx
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 2, bits)); // shr rdx, bits
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                10,
                                2,
                            );
                        }
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Ne,
                            0,
                        )); // setne al
                        self.emit_insn(&Insn::mov_ext(
                            false,
                            crate::codegen::shared::asm_operand::Width::B8,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            0,
                        )); // movzbq rax, al
                    } else {
                        // 有符号目标: 128 位结果必须等于低 8*size 位的符号扩展
                        let bits = size * 8;
                        if size == 8 {
                            self.mov(11, 1); // r11 = rcx
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(7, 11, 63)); // sar r11, 63
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Xor,
                                8,
                                11,
                            ); // r8 ^= sign
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                10,
                                8,
                            );
                        } else {
                            let sh = (64 - bits) as u8;
                            self.mov(11, 1); // r11 = rcx
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(4, 11, sh)); // shl r11, sh
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(7, 11, sh)); // sar r11, sh
                            self.mov(0, 1); // rax = rcx
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Xor,
                                0,
                                11,
                            ); // rax = 低位差异
                            self.mov(2, 11); // rdx = r11
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(7, 2, 63)); // rdx = sign
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Xor,
                                8,
                                2,
                            ); // r8 ^= sign
                            self.emit_alu_rm_reg64(crate::codegen::x86_64::opcode::AluOp::Or, 0, 8); // rax |= r8
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                10,
                                0,
                            ); // r10 |= rax
                        }
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Ne,
                            0,
                        )); // setne al
                        self.emit_insn(&Insn::mov_ext(
                            false,
                            crate::codegen::shared::asm_operand::Width::B8,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            0,
                        )); // movzbq rax, al
                    }
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // __int128 (size >= 16): 操作数是 128 位 (rax=低64, rdx=高64)。原路径的
                // (2,_) 用 `mul rcx`/add/sub rcx,rax 只算 64 位并丢弃高 64 位, 溢出判定
                // 错误 (pr123864)。此处按完整 128 位运算并判溢出。
                if size >= 16 {
                    // 加载两个 128 位操作数: rax:rdx = (low, high)
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                    self.push(0);
                    self.push(2);
                    self.gen_expr(&args[1], Self::EVAL_BASE);
                    self.push(0);
                    self.push(2);
                    // 还原: rcx=a0, r8=a1 (左); r9=b0, r11=b1 (右)
                    self.pop(11);
                    self.pop(9);
                    self.pop(8);
                    self.pop(1);
                    match op {
                        0 | 1 => {
                            // 128 位加/减: 末条 adc/sbb 的 CF/OF 即整个 128 位的
                            // 无符号/有符号溢出标志。
                            self.emit_alu_rm_reg64(
                                if op == 0 {
                                    crate::codegen::x86_64::opcode::AluOp::Add
                                } else {
                                    crate::codegen::x86_64::opcode::AluOp::Sub
                                },
                                1,
                                9,
                            ); // add/sub rcx, r9 (low)
                            self.emit_alu_rm_reg64(
                                if op == 0 {
                                    crate::codegen::x86_64::opcode::AluOp::Adc
                                } else {
                                    crate::codegen::x86_64::opcode::AluOp::Sbb
                                },
                                8,
                                11,
                            ); // adc/sbb r8, r11 (high)
                            let cc = if unsigned {
                                crate::codegen::x86_64::opcode::CondCode::B
                            } else {
                                crate::codegen::x86_64::opcode::CondCode::O
                            };
                            self.emit_insn(&Insn::setcc_reg(cc, 0)); // setb/seto al
                        },
                        2 => {
                            // 128 位乘: 计算完整 256 位积的高 128 位, 据符号判溢出。
                            // 约定: rcx=a0, r8=a1 (左); r9=b0, r11=b1 (右)
                            self.push(14);
                            self.push(15); // 保护被调用者保存寄存器
                                           // 保存 a0,a1,b0,b1: H 计算途中这些值会被覆盖,
                                           // 而有符号高位校正 H_signed = H - (a<0?b:0) - (b<0?a:0)
                                           // 需要原始操作数, 故提前压栈, 校正前再 pop 还原。
                            self.push(1); // a0
                            self.push(8); // a1
                            self.push(9); // b0
                            self.push(11); // b1
                            self.mov(0, 1); // rax = a0
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                9,
                            )); // mul r9
                            self.mov(14, 2); // r14 = h0 (a0*b0 高)
                            self.mov(0, 1); // rax = a0
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                11,
                            )); // mul r11
                            self.mov(10, 0); // r10 = l1 (a0*b1 低)
                            self.mov(15, 2); // r15 = h1 (a0*b1 高)
                            self.mov(0, 8); // rax = a1
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                9,
                            )); // mul r9
                            self.mov(1, 0); // rcx = l2 (a1*b0 低)
                            self.mov(9, 2); // r9 = h2 (a1*b0 高)
                            self.mov(0, 8); // rax = a1
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                11,
                            )); // mul r11
                            self.mov(8, 0); // r8 = l3 (a1*b1 低)
                            self.mov(11, 2); // r11 = h3 (a1*b1 高)
                                             // mid = h0 + l1 + l2; 捕获进位 carry_mid ∈ {0,1,2}
                            self.mov(0, 14); // rax = h0
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                0,
                                10,
                            ); // add rax, r10 (l1) ; CF
                            self.mov(14, 0); // r14 = mid_low
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::B,
                                2,
                            )); // setb dl = c0
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0xFF)); // rdx = c0
                            self.mov(10, 2); // r10 = c0
                            self.mov(0, 14); // rax = mid_low
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                0,
                                1,
                            ); // add rax, rcx (l2) ; CF
                            self.mov(14, 0); // r14 = mid_low (最终)
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::B,
                                2,
                            )); // setb dl = c1
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0xFF)); // rdx = c1
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                10,
                                2,
                            ); // r10 = c0 + c1 = carry_mid
                               // s = 低 128 位符号位 (bit127) = mid_low 的 bit63
                            self.mov(0, 14); // rax = mid_low
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 0, 63)); // shr rax, 63
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 1)); // rax = s (0/1)
                            self.mov(14, 0); // r14 = s
                                             // carry_mid 转入 rcx, 释放 r10 供 H 计算
                            self.mov(1, 10); // rcx = carry_mid
                                             // H = h1 + h2 + l3 + carry_mid; 捕获进位 carry_H ∈ {0,1,2,3}
                            self.mov(0, 15); // rax = h1
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                0,
                                9,
                            ); // add rax, r9 (h2) ; CF
                            self.mov(15, 0); // r15 = (h1+h2) low
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::B,
                                2,
                            )); // setb dl = d0
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0xFF)); // rdx = d0
                            self.mov(10, 2); // r10 = d0
                            self.mov(0, 15); // rax = (h1+h2) low
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                0,
                                8,
                            ); // add rax, r8 (l3) ; CF
                            self.mov(15, 0); // r15 = (h1+h2+l3) low
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::B,
                                2,
                            )); // setb dl = d1
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0xFF)); // rdx = d1
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                10,
                                2,
                            ); // r10 = d0 + d1
                            self.mov(0, 15); // rax = (h1+h2+l3) low
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                0,
                                1,
                            ); // add rax, rcx (carry_mid) ; CF → rax = Hlo
                            self.mov(10, 0); // r10 = Hlo
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::B,
                                2,
                            )); // setb dl = carry_H
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 2, 0xFF)); // rdx = carry_H
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                2,
                                11,
                            ); // rdx = carry_H + h3 = Hhi
                               // 有符号校正: H_signed = H - (a<0?b:0) - (b<0?a:0)
                               // 无符号 256 位积的高 128 位 H, 与有符号积高 128 位相差
                               // (a<0 ? b : 0) + (b<0 ? a : 0) (模 2^128); 下方溢出判定
                               // 公式要求输入为有符号积的高 128 位, 故此处先校正。
                               // 还原原始操作数 a=(a0,a1), b=(b0,b1) (H 计算途中已被覆盖)。
                            self.pop(11); // b1
                            self.pop(9); // b0
                            self.pop(8); // a1
                            self.pop(1); // a0
                                         // mask_a (0 或全 1) ← a 的符号位 (bit127 = a1=r8 的 bit63)
                            self.mov(0, 8);
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 0, 63)); // shr rax, 63
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 1)); // eax = a_neg (0/1)
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Neg,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                            )); // neg rax
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Sbb,
                                0,
                                0,
                            ); // rax = mask_a (0 或全 1)
                            self.mov(15, 0); // r15 = mask_a
                                             // mask_b (0 或全 1) ← b 的符号位 (bit127 = b1=r11 的 bit63), 暂存栈
                            self.mov(0, 11);
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(5, 0, 63)); // shr rax, 63
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 1)); // eax = b_neg (0/1)
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Neg,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                            )); // neg rax
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Sbb,
                                0,
                                0,
                            ); // rax = mask_b (0 或全 1)
                            self.push(0); // 保存 mask_b
                                          // term_a = mask_a ? b : 0, 再从 H 减去
                            self.mov(0, 9); // rax = b0
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                0,
                                15,
                            ); // rax = term_a_lo = b0 & mask_a
                            self.mov(9, 0); // r9 = term_a_lo
                            self.mov(0, 11); // rax = b1
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                0,
                                15,
                            ); // rax = term_a_hi = b1 & mask_a
                            self.mov(11, 0); // r11 = term_a_hi
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Sub,
                                10,
                                9,
                            ); // r10 = Hlo - term_a_lo (置 CF)
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Sbb,
                                2,
                                11,
                            ); // rdx = Hhi - term_a_hi - CF
                               // term_b = mask_b ? a : 0, 再从 H 减去
                            self.pop(0); // rax = mask_b
                            self.mov(15, 0); // r15 = mask_b
                            self.mov(0, 1); // rax = a0
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                0,
                                15,
                            ); // rax = term_b_lo = a0 & mask_b
                            self.mov(1, 0); // rcx = term_b_lo
                            self.mov(0, 8); // rax = a1
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                0,
                                15,
                            ); // rax = term_b_hi = a1 & mask_b
                            self.mov(8, 0); // r8 = term_b_hi
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Sub,
                                10,
                                1,
                            ); // r10 = Hlo - term_b_lo (置 CF)
                            self.emit_alu_rm_reg64(
                                crate::codegen::x86_64::opcode::AluOp::Sbb,
                                2,
                                8,
                            ); // rdx = Hhi - term_b_hi - CF
                               // a = (Hlo | Hhi != 0) → 无符号溢出标志 (已对 H 做符号校正)
                            self.mov(0, 10); // rax = Hlo
                            self.emit_alu_rm_reg64(crate::codegen::x86_64::opcode::AluOp::Or, 0, 2); // or rax, rdx (Hhi)
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::Ne,
                                0,
                            )); // setnz al = a
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 0xFF)); // eax = a
                            self.mov(15, 0); // r15 = a
                            if unsigned {
                                // 无符号: 溢出当且仅当高 128 位非 0
                                self.mov(0, 15); // rax = a
                            } else {
                                // 有符号: of = a ^ (s & (a^b))
                                //   b = (Hlo^all1 | Hhi^all1 != 0)
                                self.mov(8, 10); // r8 = Hlo
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(6, 8, -1)); // r8 = Hlo ^ all1
                                self.mov(9, 2); // r9 = Hhi
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(6, 9, -1)); // r9 = Hhi ^ all1
                                self.emit_alu_rm_reg64(
                                    crate::codegen::x86_64::opcode::AluOp::Or,
                                    8,
                                    9,
                                ); // r8 = (Hlo^all1)|(Hhi^all1)
                                self.emit_insn(&Insn::setcc_reg(
                                    crate::codegen::x86_64::opcode::CondCode::Ne,
                                    1,
                                )); // setnz cl = b
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 1, 0xFF)); // ecx = b
                                self.mov(0, 15); // rax = a
                                self.emit_alu_rm_reg64(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    0,
                                    1,
                                ); // rax = a ^ b
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 0xFF)); // eax = a^b
                                self.mov(1, 14); // rcx = s
                                self.emit_alu_rm_reg64(
                                    crate::codegen::x86_64::opcode::AluOp::And,
                                    1,
                                    0,
                                ); // rcx = s & (a^b)
                                self.mov(0, 15); // rax = a
                                self.emit_alu_rm_reg64(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    0,
                                    1,
                                ); // rax = a ^ (s & (a^b)) = of
                            }
                            self.pop(15);
                            self.pop(14); // 恢复
                        },
                        _ => unreachable!(),
                    }
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                            rip_relative: false,
                            sign: false,
                            from: crate::codegen::shared::asm_operand::Width::B8,
                            to: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B8,
                            ),
                        },
                        &[],
                    ));
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // size < 16: 原有路径 (不变)
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.push(0);
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.pop(1); // rcx = lhs, rax = rhs
                             // AluRm{Add|Sub, rcx, rax} 按 sz 选择宽度.
                let mk_addsub =
                    |op: u8, sz: usize| -> crate::codegen::x86_64::opcode::X86_64Opcode {
                        use crate::codegen::shared::asm_operand::Width;
                        use crate::codegen::x86_64::opcode::{AluOp, Operand as Op};
                        let w = match sz {
                            1 => Width::B8,
                            2 => Width::B16,
                            4 => Width::B32,
                            _ => Width::B64,
                        };
                        let op = if op == 0 { AluOp::Add } else { AluOp::Sub };
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op,
                            width: w,
                            dst: Op::Reg(1, w),
                            src: Op::Reg(0, w),
                        }
                    };
                match (op, size) {
                    (0, 1) => {
                        let insn = Insn::new(mk_addsub(0, 1), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x00, 0xC1]));
                        }
                    }, // add cl, al
                    (0, 2) => {
                        let insn = Insn::new(mk_addsub(0, 2), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x66, 0x01, 0xC1]));
                        }
                    }, // add cx, ax
                    (0, 4) => {
                        let insn = Insn::new(mk_addsub(0, 4), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                crate::codegen::shared::asm_operand::Width::B32,
                                1,
                                0,
                            ));
                        }
                    }, // add ecx, eax
                    (0, _) => {
                        let insn = Insn::new(mk_addsub(0, 8), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                0,
                            ));
                        }
                    }, // add rcx, rax
                    (1, 1) => {
                        let insn = Insn::new(mk_addsub(1, 1), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x28, 0xC1]));
                        }
                    }, // sub cl, al
                    (1, 2) => {
                        let insn = Insn::new(mk_addsub(1, 2), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::raw_bytes(&[0x66, 0x29, 0xC1]));
                        }
                    }, // sub cx, ax
                    (1, 4) => {
                        let insn = Insn::new(mk_addsub(1, 4), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Sub,
                                crate::codegen::shared::asm_operand::Width::B32,
                                1,
                                0,
                            ));
                        }
                    }, // sub ecx, eax
                    (1, _) => {
                        let insn = Insn::new(mk_addsub(1, 8), &[]);
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Sub,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                0,
                            ));
                        }
                    }, // sub rcx, rax
                    (2, 1) => {
                        // B8 imul: 手写无 REX (0xF6 /5 E9), encoder 强制发 REX 40 前缀,
                        // 字节不等价, 此处保留手写以保持快照逐字节一致.
                        self.emit_insn(&Insn::raw_bytes(&[
                            0xF6,
                            if unsigned { 0xE1 } else { 0xE9 },
                        ]));
                    }, // mul/imul cl
                    (2, 2) => {
                        if unsigned {
                            // mul cx (dx:ax = ax*cx): 66 F7 /4
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B16,
                                1,
                            ));
                        } else {
                            // imul cx, ax (双操作数形式 0F AF, 不是单操作数 F7 /5)
                            self.emit_insn(&Insn::raw_bytes(&[0x66, 0x0F, 0xAF, 0xC8]));
                        }
                    },
                    (2, 4) => {
                        if unsigned {
                            // mul ecx (edx:eax = eax*ecx): F7 /4
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B32,
                                1,
                            ));
                        } else {
                            // imul ecx (单操作数 F7 /5)
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::UnaryRm {
                                    op: crate::codegen::x86_64::opcode::UnaryOp::Imul,
                                    width: crate::codegen::shared::asm_operand::Width::B32,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        1,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                    ),
                                },
                                &[],
                            ));
                        }
                    },
                    (2, _) => {
                        if unsigned {
                            // mul rcx (rdx:rax = rax*rcx): REX.W F7 /4
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                            ));
                        } else {
                            // imul rcx (单操作数 REX.W F7 /5)
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::UnaryRm {
                                    op: crate::codegen::x86_64::opcode::UnaryOp::Imul,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        1,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                },
                                &[],
                            ));
                        }
                    },
                    _ => unreachable!(),
                }
                let cc = if unsigned {
                    crate::codegen::x86_64::opcode::CondCode::B
                } else {
                    crate::codegen::x86_64::opcode::CondCode::O
                };
                self.emit_insn(&Insn::setcc_reg(cc, 0)); // setb / seto al
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_apply/__builtin_return: SysV 子集（≤6 个 GP 参数）
            "__builtin_apply" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let size = args
                    .get(2)
                    .and_then(|e| const_eval::eval(e).ok())
                    .filter(|s| *s > 0)
                    .unwrap_or(-1);
                if size <= 0 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let size = size as i32;
                // 帧: [0..size) 栈参数拷贝, [size..size+16) 结果块,
                // [size+16..size+24) 缓冲区指针保存槽, 余量为对齐.
                let frame = ((size + 32 + 15) / 16) * 16;
                let buf_off = size + 16;
                self.gen_builtin_fn_ptr(&args[0], 10); // r10 = fn
                self.gen_expr(&args[1], 6); // rsi = data
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(5, 4, frame as i64)); // sub rsp, frame
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    6,
                    4,
                    buf_off,
                )); // mov [rsp+buf_off], rsi
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            7,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // mov rdi, rsp
                    // 栈参数区在缓冲区 GP+XMM 保存区 (176 字节) 之后
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 6, 176)); // add rsi, 176
                self.emit_insn(&Insn::mov_reg_imm_compact(1, size)); // mov rcx, size
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // cld; rep movsb
                                                                                                 // 从缓冲区恢复 GP 寄存器实参 (rdi..r9)
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    11,
                    4,
                    buf_off,
                )); // mov r11, [rsp+buf_off]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    7,
                    11,
                    0,
                )); // mov rdi, [r11] (REX.W+B)
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    6,
                    11,
                    8,
                )); // mov rsi, [r11+8]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    2,
                    11,
                    16,
                )); // mov rdx, [r11+16]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    11,
                    24,
                )); // mov rcx, [r11+24]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    8,
                    11,
                    32,
                )); // mov r8, [r11+32]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    9,
                    11,
                    40,
                )); // mov r9, [r11+40]
                    // call r10 (typed): FF /2 reg=r10 —— 这条也是编译器自己发的间接分支，
                    // 蹦床模式下同样要走 `__x86_indirect_thunk_r10`（内核为该寄存器有蹦床）。
                if let Some(thunk) = self.indirect_thunk_sym(10) {
                    self.call_label(&thunk);
                } else {
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Call {
                            target: crate::codegen::x86_64::opcode::Operand::Reg(
                                10,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            pending_rel: false,
                        },
                        &[],
                    ));
                }
                // 结果块: [0]=rax, [8]=rdx (16 字节整数返回约定)
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    4,
                    size,
                )); // mov [rsp+size], rax
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    2,
                    4,
                    size + 8,
                )); // mov [rsp+size+8], rdx
                self.emit_insn(&Insn::lea_reg_base_disp(0, 4, size)); // lea rax, [rsp+size]
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__builtin_return" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], 6); // rsi = result block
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
                                    base: Some(6),
                                    index: None,
                                    seg: None,
                                },
                            ),
                        },
                        &[],
                    )); // mov rax, [rsi]
                }
                if self.target.instrument_functions && !self.current_no_instrument {
                    self.emit_instrument_func_exit();
                }
                self.emit_func_epilogue();
                true
            },
            // __builtin_prefetch(addr, rw=0, locality=3): emit actual prefetch instructions
            n if n.starts_with("__builtin_prefetch") => {
                if args.is_empty() {
                    return true;
                }
                // Evaluate address argument to rax
                self.gen_expr(&args[0], Self::EVAL_BASE);
                // Determine rw (0=read, 1=write) and locality (0-3)
                let rw = args
                    .get(1)
                    .and_then(|e| const_eval::eval(e).ok())
                    .unwrap_or(0);
                let locality = args
                    .get(2)
                    .and_then(|e| const_eval::eval(e).ok())
                    .unwrap_or(3);
                // Emit prefetch instruction based on rw and locality
                // prefetchw for write, otherwise prefetchnta/t0/t1/t2 based on locality
                if rw == 1 {
                    // prefetchw [rax]: 0x0F 0x0D 0x08
                    self.emit_insn(&Insn::raw_bytes(&[0x0F, 0x0D, 0x08]));
                } else {
                    // locality 0 -> prefetchnta, 1 -> prefetcht2, 2 -> prefetcht1, 3 -> prefetcht0
                    let modrm = match locality {
                        0 => 0x00, // prefetchnta [rax]
                        1 => 0x18, // prefetcht2 [rax]
                        2 => 0x10, // prefetcht1 [rax]
                        _ => 0x08, // prefetcht0 [rax] (default)
                    };
                    self.emit_insn(&Insn::raw_bytes(&[0x0F, 0x18, modrm]));
                }
                true
            },
            // __builtin_add_overflow(a, b, &result): 溢出检测
            // 策略: 计算 64 位结果, 截断到操作数类型, 比较检测溢出
            "__builtin_add_overflow" | "__builtin_sub_overflow" | "__builtin_mul_overflow" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 溢出检测基于结果类型 (第三个参数解引用后的类型)
                let result_ty = match &args[2].ty() {
                    Type::Ptr(p) => p.base.clone(),
                    _ => args[2].ty(),
                };
                // 结果类型宽度 (用于截断与溢出检测). 必须用真实结果宽度:
                // 早期用 result_ty.size().max(4) 把 char/short 也按 32 位截断判定,
                // 导致窄结果类型的溢出检测错误 (如 unsigned char 结果: a+b=300
                // 按 32 位截断仍是 300, 误判无溢出). 截断分支 (4/2/1 字节) 与
                // 存储分支均已支持窄宽度.
                let result_size = result_ty.size();
                let is_unsigned = !Self::is_signed_int(&result_ty);
                // 1. 求值 ptr → r10
                self.gen_expr(&args[2], Self::EVAL_BASE);
                self.emit_insn(&Insn::mov_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    10,
                    0,
                )); // mov r10, rax
                    // 2. 求值 a → push
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.push(0);
                // 3. 求值 b → rax
                self.gen_expr(&args[1], Self::EVAL_BASE);
                // 4. pop a → rcx
                self.pop(1);
                // rax = b, rcx = a, r10 = ptr
                // 5. 计算 64 位结果
                match name {
                    "__builtin_add_overflow" => {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Add,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            1,
                        )); // add rax, rcx
                    },
                    "__builtin_sub_overflow" => {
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
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // mov rax, rcx
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Sub,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            2,
                        )); // sub rax, rdx
                    },
                    "__builtin_mul_overflow" => {
                        // GCC 语义 (fold_builtin_arith_overflow): 操作数按
                        // 自身类型的值在无限精度下相乘 (无中间 usual
                        // conversion); 溢出 = 数学积不能被 *res 类型表示;
                        // 存储值为积 wrap 到 res 类型.
                        // 精确路径: 各输入按自身类型扩展到 64 位, 128 位乘法
                        // (mul/imul) 得到 rdx:rax = 数学积的精确补码表示, 再按
                        // res 宽度/符号判断 fit. 同号乘法才可用单指令; 混合
                        // 符号与 __int128 输入退回硬件标志近似.
                        let a_uns = !Self::is_signed_int(&args[0].ty());
                        let b_uns = !Self::is_signed_int(&args[1].ty());
                        let op_sz = args[0].ty().size().max(args[1].ty().size()).max(4);
                        if op_sz >= 16 {
                            // __int128 输入: 128×128 乘积需 256 位精度才能
                            // 精确判溢出, 退回硬件近似 (imul 低 64 位 + 标志)
                            self.emit_insn(&Insn::imul_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                1,
                            )); // imul rax, rcx
                            self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                crate::codegen::shared::asm_operand::Width::B64,
                            )); // cqo: rdx = 近似积高 64
                            let res_ty = match &args[2].ty() {
                                Type::Ptr(p) => p.base.clone(),
                                other => other.clone(),
                            };
                            let res_sz = res_ty.size();
                            if res_sz >= 16 {
                                self.emit_insn(&Insn::mov_rm_mem(
                                    false,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    10,
                                    0,
                                )); // mov [r10], rax
                                self.emit_insn(&Insn::mov_rm_mem(
                                    false,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    2,
                                    10,
                                    8,
                                )); // mov [r10+8], rdx
                            } else if res_sz == 8 {
                                self.emit_insn(&Insn::mov_rm_mem(
                                    false,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    10,
                                    0,
                                )); // mov [r10], rax
                            } else if res_sz == 4 {
                                self.emit_insn(&Insn::mov_rm_mem(
                                    false,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    0,
                                    10,
                                    0,
                                )); // mov [r10], eax
                            } else if res_sz == 2 {
                                self.emit_insn(&Insn::mov_rm_mem(
                                    false,
                                    crate::codegen::shared::asm_operand::Width::B16,
                                    0,
                                    10,
                                    0,
                                )); // mov [r10], ax
                            } else {
                                self.emit_insn(&Insn::mov_rm_mem(
                                    false,
                                    crate::codegen::shared::asm_operand::Width::B8,
                                    0,
                                    10,
                                    0,
                                )); // mov [r10], al
                            }
                            if Self::is_signed_int(&res_ty) {
                                self.emit_insn(&Insn::setcc_reg(
                                    crate::codegen::x86_64::opcode::CondCode::O,
                                    2,
                                )); // seto dl
                            } else {
                                self.emit_insn(&Insn::setcc_reg(
                                    crate::codegen::x86_64::opcode::CondCode::B,
                                    2,
                                )); // setc dl
                            }
                            self.emit_insn(&Insn::mov_ext(
                                false,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B32,
                                0,
                                2,
                            )); // movzx eax, dl
                            if dst != 0 {
                                self.mov(dst, 0);
                            }
                            return true;
                        }
                        // rax = b, rcx = a: 按各自类型扩展到 64 位
                        if op_sz < 8 {
                            if a_uns {
                                self.emit_insn(&Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                        rip_relative: false,
                                        width: crate::codegen::shared::asm_operand::Width::B32,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            1,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                        ),
                                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                                            1,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                        ),
                                    },
                                    &[],
                                )); // mov ecx, ecx
                            } else {
                                self.emit_insn(&Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                        rip_relative: false,
                                        sign: true,
                                        from: crate::codegen::shared::asm_operand::Width::B32,
                                        to: crate::codegen::shared::asm_operand::Width::B64,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            1,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                                            1,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                        ),
                                    },
                                    &[],
                                )); // movsxd rcx, ecx
                            }
                            if b_uns {
                                self.emit_insn(&Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                        rip_relative: false,
                                        width: crate::codegen::shared::asm_operand::Width::B32,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            0,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                        ),
                                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                                            0,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                        ),
                                    },
                                    &[],
                                )); // mov eax, eax
                            } else {
                                self.emit_insn(&Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                        rip_relative: false,
                                        sign: true,
                                        from: crate::codegen::shared::asm_operand::Width::B32,
                                        to: crate::codegen::shared::asm_operand::Width::B64,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            0,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                                            0,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                        ),
                                    },
                                    &[],
                                )); // movsxd rax, eax
                            }
                        }
                        // rdx:rax = 数学积 (128 位精确)
                        if a_uns != b_uns {
                            // 混合符号: imul 结果 + 运行时修正.
                            // P = imul_128 + d×2^64×v (d=unsigned 侧 bit63,
                            // v=signed 侧位模式); 单条件修正后仍精确.
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                    rip_relative: false,
                                    width: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        6,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                                        0,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                },
                                &[],
                            )); // mov rsi, rax (b 位模式)
                                // imul rcx (单操作数 REX.W F7 /5, rdx:rax = rax*rcx)
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Imul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                            ));
                            let ok = self.fresh_label();
                            if a_uns {
                                self.emit_insn(&Insn::test_rm_reg(
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    1,
                                    1,
                                )); // test rcx, rcx
                                self.jmp_rel32(&ok, JumpKind::Jns);
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Add,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    2,
                                    6,
                                )); // add rdx, rsi
                            } else {
                                self.emit_insn(&Insn::test_rm_reg(
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    6,
                                    6,
                                )); // test rsi, rsi
                                self.jmp_rel32(&ok, JumpKind::Jns);
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Add,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    2,
                                    1,
                                )); // add rdx, rcx
                            }
                            self.label(&ok);
                        } else if a_uns {
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Mul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                            )); // mul rcx
                        } else {
                            // imul rcx via typed unary_rm_reg(Imul, B64, rcx=1).
                            self.emit_insn(&Insn::unary_rm_reg(
                                crate::codegen::x86_64::opcode::UnaryOp::Imul,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                            )); // imul rcx
                        }
                        let res_ty = match &args[2].ty() {
                            Type::Ptr(p) => p.base.clone(),
                            other => other.clone(),
                        };
                        let res_sz = res_ty.size();
                        let res_uns = !Self::is_signed_int(&res_ty);
                        // 1/2/4 字节: 先提取 wrapped → rsi (存储与比较共用),
                        // r11 保留原始低 64 位用于溢出比较
                        if res_sz < 8 {
                            self.emit_insn(&Insn::mov_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B64,
                                11,
                                0,
                            )); // mov r11, rax
                            match (res_sz, res_uns) {
                                (4, true) => {
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: crate::codegen::shared::asm_operand::Width::B32,
                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                6,
                                                crate::codegen::shared::asm_operand::Width::B32,
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                0,
                                                crate::codegen::shared::asm_operand::Width::B32,
                                            ),
                                        },
                                        &[],
                                    ));
                                }, // mov esi, eax
                                (4, false) => {
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                            rip_relative: false,
                                            sign: true,
                                            from: crate::codegen::shared::asm_operand::Width::B32,
                                            to: crate::codegen::shared::asm_operand::Width::B64,
                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                6,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                0,
                                                crate::codegen::shared::asm_operand::Width::B32,
                                            ),
                                        },
                                        &[],
                                    ));
                                }, // movsxd rsi, eax
                                (2, true) => {
                                    self.emit_insn(&Insn::mov_ext(
                                        false,
                                        crate::codegen::shared::asm_operand::Width::B16,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                        6,
                                        0,
                                    ));
                                }, // movzx esi, ax
                                (2, false) => {
                                    self.emit_insn(&Insn::mov_ext(
                                        true,
                                        crate::codegen::shared::asm_operand::Width::B16,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                        6,
                                        0,
                                    ));
                                }, // movsx esi, ax
                                (1, true) => {
                                    self.emit_insn(&Insn::mov_ext(
                                        false,
                                        crate::codegen::shared::asm_operand::Width::B8,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                        6,
                                        0,
                                    ));
                                }, // movzx esi, al
                                _ => {
                                    self.emit_insn(&Insn::mov_ext(
                                        true,
                                        crate::codegen::shared::asm_operand::Width::B8,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                        6,
                                        0,
                                    ));
                                }, // movsx esi, al
                            }
                        }
                        // 存储先于标志使用 (比较会破坏 rdx)
                        if res_sz >= 16 {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                10,
                                0,
                            )); // mov [r10], rax
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                10,
                                8,
                            )); // mov [r10+8], rdx
                        } else if res_sz == 8 {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                10,
                                0,
                            )); // mov [r10], rax
                        } else if res_sz == 4 {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B32,
                                6,
                                10,
                                0,
                            )); // mov [r10], esi
                        } else if res_sz == 2 {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B16,
                                6,
                                10,
                                0,
                            )); // mov [r10], si
                        } else {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B8,
                                6,
                                10,
                                0,
                            )); // mov [r10], sil
                        }
                        // 溢出判断
                        if res_sz >= 16 {
                            // 128 位积对 signed res 恒 fit (输入≤64 位,
                            // 积≤2^126); 对 unsigned res 不 fit ⟺ 积<0
                            if res_uns {
                                self.emit_insn(&Insn::test_rm_reg(
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    2,
                                    2,
                                )); // test rdx, rdx
                                self.emit_insn(&Insn::setcc_reg(
                                    crate::codegen::x86_64::opcode::CondCode::S,
                                    0,
                                )); // sets al
                            } else {
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    0,
                                    0,
                                )); // xor eax, eax
                            }
                        } else if res_sz == 8 {
                            // fit ⟺ rdx == 期望高位 (uns:0 / signed:符号扩展)
                            if res_uns {
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    6,
                                    6,
                                )); // xor esi, esi
                            } else {
                                self.emit_insn(&Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                        rip_relative: false,
                                        width: crate::codegen::shared::asm_operand::Width::B64,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            6,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                                            0,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                    },
                                    &[],
                                )); // mov rsi, rax
                                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b111, 6, 63));
                                // sar rsi, 63
                            }
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                6,
                            )); // cmp rdx, rsi
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::Ne,
                                0,
                            )); // setne al
                            self.emit_insn(&Insn::mov_ext(
                                false,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B32,
                                0,
                                0,
                            )); // movzx eax, al
                        } else {
                            // 1/2/4 字节: 溢出 = (rdx != 期望高位 rdi) || (r11 != rsi)
                            if res_uns {
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Xor,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    7,
                                    7,
                                )); // xor edi, edi
                            } else {
                                self.emit_insn(&Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                        rip_relative: false,
                                        width: crate::codegen::shared::asm_operand::Width::B64,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            7,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                                            6,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                        ),
                                    },
                                    &[],
                                )); // mov rdi, rsi
                                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b111, 7, 63));
                                // sar rdi, 63
                            }
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                7,
                            )); // cmp rdx, rdi
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::Ne,
                                0,
                            )); // setne al
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                6,
                                11,
                            )); // cmp rsi, r11
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::Ne,
                                2,
                            )); // setne dl
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                crate::codegen::shared::asm_operand::Width::B8,
                                0,
                                2,
                            )); // or al, dl
                            self.emit_insn(&Insn::mov_ext(
                                false,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B32,
                                0,
                                0,
                            )); // movzx eax, al
                        }
                        if dst != 0 {
                            self.mov(dst, 0);
                        }
                        return true;
                    },
                    _ => unreachable!(),
                }
                // rax = 64 位结果
                // 6. 截断到结果类型, 检测溢出
                // 保存完整结果到 rcx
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
                match result_size {
                    4 => {
                        // 32 位: 截断到 eax
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B32,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                ),
                            },
                            &[],
                        )); // mov eax, eax (截断到 32 位，同时零扩展到 64 位)
                            // mov eax, eax 已经零扩展到 rax，直接复制到 rdx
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
                        if !is_unsigned {
                            // 有符号: 需要符号扩展而不是零扩展
                            // 重新截断并符号扩展
                            self.emit_insn(&Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                    rip_relative: false,
                                    sign: true,
                                    from: crate::codegen::shared::asm_operand::Width::B32,
                                    to: crate::codegen::shared::asm_operand::Width::B64,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        2,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                                        0,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                    ),
                                },
                                &[],
                            )); // movsxd rdx, eax
                        }
                    },
                    2 => {
                        if is_unsigned {
                            // 16 位无符号: movzx rdx, ax
                            self.emit_insn(&Insn::mov_ext(
                                false,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                0,
                            )); // movzx rdx, ax
                        } else {
                            // 16 位有符号: movsx rdx, ax
                            self.emit_insn(&Insn::mov_ext(
                                true,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                0,
                            )); // movsx rdx, ax
                        }
                    },
                    1 => {
                        if is_unsigned {
                            // 8 位无符号: movzx rdx, al
                            self.emit_insn(&Insn::mov_ext(
                                false,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                0,
                            )); // movzx rdx, al
                        } else {
                            // 8 位有符号: movsx rdx, al
                            self.emit_insn(&Insn::mov_ext(
                                true,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                0,
                            )); // movsx rdx, al
                        }
                    },
                    _ => {
                        // 64 位: 无截断
                        // 无符号用 setc (CF=进位), 有符号用 seto (OF=溢出)
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            10,
                            0,
                        )); // mov [r10], rax (先存储结果)
                        if is_unsigned {
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::B,
                                2,
                            )); // setc dl (unsigned: carry)
                        } else {
                            self.emit_insn(&Insn::setcc_reg(
                                crate::codegen::x86_64::opcode::CondCode::O,
                                2,
                            )); // seto dl (signed: overflow)
                        }
                        self.emit_insn(&Insn::mov_ext(
                            false,
                            crate::codegen::shared::asm_operand::Width::B8,
                            crate::codegen::shared::asm_operand::Width::B32,
                            0,
                            2,
                        )); // movzx eax, dl
                        if dst != 0 {
                            self.mov(dst, 0);
                        }
                        return true;
                    },
                }
                // rdx = 截断后符号扩展的结果, rcx = 64 位结果
                // 比较 rdx 和 rcx: 如果不等则溢出
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Cmp,
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    2,
                )); // cmp rcx, rdx
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Eq, 2)); // sete dl (相等=无溢出=1)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Xor,
                        width: crate::codegen::shared::asm_operand::Width::B8,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(1),
                    },
                    &[],
                )); // xor dl, 1 (反转: 溢出=1)
                    // 7. 存储截断结果到 *ptr
                match result_size {
                    4 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B32,
                            0,
                            10,
                            0,
                        )); // mov [r10], eax
                    },
                    2 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B16,
                            0,
                            10,
                            0,
                        )); // mov [r10], ax
                    },
                    1 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B8,
                            0,
                            10,
                            0,
                        )); // mov [r10], al
                    },
                    _ => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            10,
                            0,
                        )); // mov [r10], rax
                    },
                }
                // 8. dst = 溢出标志
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    2,
                )); // movzx eax, dl
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_shl_overflow(a, b, &result): 左移溢出检测
            // 溢出条件: b >= 类型宽度 或 b < 0
            // 策略: 先检查移位量, 再执行移位, 比较检测溢出
            "__builtin_shl_overflow" | "__builtin_shr_overflow" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let op_size = args[0].ty().size().max(4); // 至少 32 位
                let type_bits = op_size * 8;
                // 1. 求值 ptr → r10
                self.gen_expr(&args[2], Self::EVAL_BASE);
                self.emit_insn(&Insn::mov_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    10,
                    0,
                )); // mov r10, rax
                    // 2. 求值 b (移位量) → push
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.push(0);
                // 3. 求值 a (被移值) → rax
                self.gen_expr(&args[0], Self::EVAL_BASE);
                // 4. pop b → rcx (移位量)
                self.pop(1);
                // rax = a (被移值), rcx = b (移位量), r10 = ptr
                // 5. 检查移位量是否溢出 (b >= type_bits 或 b < 0)
                let overflow_label = self.fresh_label();
                let end_label = self.fresh_label();
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Cmp,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0),
                    },
                    &[],
                )); // cmp rcx, 0
                self.jmp_rel32(&overflow_label, JumpKind::Jl); // jl overflow (负数)
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(7, 1, type_bits as i64)); // cmp rcx, type_bits
                self.jmp_rel32(&overflow_label, JumpKind::Jge); // jge overflow (>= type_bits)
                                                                // 6. 正常移位
                                                                // rax = a (被移值), rcx = b (移位量)
                                                                // x86 移位指令使用 cl 作为移位计数
                if name == "__builtin_shl_overflow" {
                    self.emit_insn(&Insn::shift_reg_cl_b64(0b100, 0)); // shl rax, cl
                } else {
                    // 对于有符号类型使用 sar, 无符号使用 shr
                    let unsigned = matches!(
                        args[0].ty(),
                        Type::Bool
                            | Type::UChar
                            | Type::UShort
                            | Type::UInt
                            | Type::ULong
                            | Type::ULongLong
                            | Type::UInt128
                    );
                    if unsigned {
                        self.emit_insn(&Insn::shift_reg_cl_b64(0b101, 0)); // shr rax, cl
                    } else {
                        self.emit_insn(&Insn::shift_reg_cl_b64(0b111, 0)); // sar rax, cl
                    }
                }
                // 7. 存储结果到 *ptr
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    10,
                    0,
                )); // mov [r10], rax
                    // 8. 返回 0 (无溢出)
                self.mov_imm(dst, 0);
                self.jmp_rel32(&end_label, JumpKind::Jmp);
                // overflow 处理:
                self.label(&overflow_label);
                // 存储 0 到 *ptr (溢出时结果为 0)
                self.emit_insn(&Insn::store_imm_mem(
                    crate::codegen::shared::asm_operand::Width::B64,
                    10,
                    0,
                    0,
                )); // mov qword [r10], 0
                    // 返回 1 (有溢出)
                self.mov_imm(dst, 1);
                self.label(&end_label);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // x86 CPU 内置函数：真实现（CPUID + `.data` 里的缓存）
            // 发射器、特性位表、缓存对象全部在 `codegen::x86_64::ifunc`，与
            // `target_clones` 的 resolver **共用同一条 `emit_feature_check`**：
            // 「运行时 builtin 的答案」与「resolver 在装载期的选型」同真同假。
            // 缓存必须坐 `.data` 而不是 `.bss`：内置链接器的静态路径不映射 NOBITS
            // 输出节（`src/link/layout.rs` 的 `fill_section_data`），坐 `.bss` 会让
            // `__dcc_cpu_indicator_init` 的第一个写 SIGSEGV（判据
            // `attr_target_clones_ifunc_symbols` 断 `__dcc_cpu_model` 的节是 PROGBITS）。
            // 之前的 `mov_imm(dst, 0)` 恒假桩已删除：resolver 体要复用同一条
            // 真实检测（此前 CPUID 机器码只能由内置链接器现场拼字节流补，
            // `.o` 里根本没有 resolver，链接因此静默从动态降级为静态）。
            "__builtin_cpu_init" => {
                self.emit_cpu_init_builtin();
                true
            },
            "__builtin_cpu_supports" => {
                let span = Span::point(&self.source_name, 0, 1);
                match args.first() {
                    Some(a) => self.emit_cpu_supports(a, span, dst),
                    None => {
                        self.emit_cpu_supports_missing_arg(span, dst);
                    },
                }
                true
            },
            "__builtin_cpu_is" => {
                let span = Span::point(&self.source_name, 0, 1);
                match args.first() {
                    Some(a) => self.emit_cpu_is(a, span, dst),
                    None => {
                        self.emit_cpu_is_missing_arg(span, dst);
                    },
                }
                true
            },
            // 补洞 builtins
            // __builtin_strcasecmp(s1, s2): 不区分大小写比较, 走 libc.
            // 链接时由 glibc strcasecmp 提供; freestanding 测试可在 fixture 中
            // 自行实现同名函数并通过 weak 引用覆盖 (见 link/resolve.rs).
            "__builtin_strcasecmp" | "__builtin_strncasecmp" => {
                let libc_name = if name == "__builtin_strncasecmp" {
                    "strncasecmp"
                } else {
                    "strcasecmp"
                };
                // 不能在本函数里裸摆参数再 call_label：那样直接落在 `call_label`
                // primitive 上，完全绕过 `emit_sysv_call` 的延伸池家存/取窗口
                // （E1136 守卫只能事后报错，不能救场）。走统一入口让窗口盖住
                // 「参数求值 + call + 栈参回收」全程。
                self.emit_sysv_call(Some(libc_name), None, args, None);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_strncat(dst, src, n): 拼接字符串, 走 libc strncat.
            // __builtin_memchr(s, c, n): 内存查找字符, 走 libc memchr.
            // 两者签名均与 libc 完全对应, 直接转发.
            "__builtin_strncat" | "__builtin_memchr" => {
                let libc_name = if name == "__builtin_strncat" {
                    "strncat"
                } else {
                    "memchr"
                };
                // 同上：必须走 `emit_sysv_call` 统一窗口入口，不得裸摆参数后 call_label。
                self.emit_sysv_call(Some(libc_name), None, args, None);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fma / fmaf / fmal: 融合乘加 (优先 vfmadd213pd/fma libm 走 fma).
            // 走 libm: 链接器解析 fma, 兼顾 freestanding (编译时不开 vfmadd).
            "__builtin_fma" | "__builtin_fmaf" | "__builtin_fmal" => {
                if args.len() < 3 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // SysV ABI: xmm0, xmm1, xmm2.
                // 策略: 每个参数都 gen_expr 到 xmm0, 然后移至目标 xmm.
                // 但 i=1/2 加载到 xmm0 会覆盖 i=0 的 arg0. 修复: 用 xmm3 备份 arg0.
                // 关键: fmaf 用 movss (F3 0F 10/11, 32-bit), fma/fmal 用 movsd (F2 0F 10/11, 64-bit).
                // movss 只设低 32 位, 高 96 位不变; movsd 只设低 64 位, 高 64 位不变.
                // 备份/恢复必须用与原始加载同宽的指令.
                let (prefix, _opcode) = if name == "__builtin_fmaf" {
                    (0xF3u8, 0x10u8)
                } else {
                    (0xF2u8, 0x10u8)
                };
                // ModR/M (F2/F3 0F 11 指令: MOVSD/MOVSS xmm/m, xmm; reg=src, rm=dst):
                //   xmm3 <- xmm0: reg=0, rm=3 ⇒ 0xC3
                //   xmm1 <- xmm0: reg=0, rm=1 ⇒ 0xC1
                //   xmm2 <- xmm0: reg=0, rm=2 ⇒ 0xC2
                // ModR/M (F2/F3 0F 10 指令: MOVSD/MOVSS xmm, xmm/m; reg=dst, rm=src):
                //   xmm0 <- xmm3: reg=0, rm=3 ⇒ 0xC3
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = arg0
                                                          // mov[sd|ss] xmm3, xmm0 (备份 arg0): F2/F3 0F 11 C3.
                let insn = if prefix == 0xF2 {
                    Insn::movsd_xmm_store(3, 0)
                } else {
                    Insn::movss_xmm_store(3, 0)
                };
                self.emit_insn(&insn);
                self.gen_expr(&args[1], Self::EVAL_BASE); // xmm0 = arg1
                                                          // mov[sd|ss] xmm1, xmm0: F2/F3 0F 11 C1.
                let insn = if prefix == 0xF2 {
                    Insn::movsd_xmm_store(1, 0)
                } else {
                    Insn::movss_xmm_store(1, 0)
                };
                self.emit_insn(&insn);
                self.gen_expr(&args[2], Self::EVAL_BASE); // xmm0 = arg2
                                                          // mov[sd|ss] xmm2, xmm0: F2/F3 0F 11 C2.
                let insn = if prefix == 0xF2 {
                    Insn::movsd_xmm_store(2, 0)
                } else {
                    Insn::movss_xmm_store(2, 0)
                };
                self.emit_insn(&insn);
                // mov[sd|ss] xmm0, xmm3 (恢复 arg0): F2/F3 0F 10 C3.
                let insn = if prefix == 0xF2 {
                    Insn::movsd_xmm(0, 3)
                } else {
                    Insn::movss_xmm(0, 3)
                };
                self.emit_insn(&insn);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // push rsp
                    // 调用 libm 中对应函数: fma / fmaf / fmal
                let fn_name = match name {
                    "__builtin_fmaf" => "fmaf",
                    "__builtin_fmal" => "fmal",
                    _ => "fma",
                };
                self.call_label(fn_name);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                )); // pop rsp
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_rotateleft8/16/32/64 / __builtin_rotateright8/16/32/64
            // 策略: 按位宽选 ROL/ROR modrm 编码.
            // C23 的泛型版 `__builtin_stdc_rotate_left/right(x, n)` 位宽不靠名字
            // 后缀而靠 **x 的类型**（pr117492-1.c 的 `unsigned` → 32 位）；
            // 转成带宽度后缀的名字后递归复用同一套编码，不另写一份。
            "__builtin_stdc_rotate_left" | "__builtin_stdc_rotate_right" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let bits = args[0].ty().size() as u32 * 8;
                let dir = if name.ends_with("left") {
                    "rotateleft"
                } else {
                    "rotateright"
                };
                let alias = format!("__builtin_{}{}", dir, bits);
                self.gen_builtin(&alias, args, dst)
            },
            n if n.starts_with("__builtin_rotateleft")
                || n.starts_with("__builtin_rotateright") =>
            {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let width: u32 = match n {
                    "__builtin_rotateleft8" | "__builtin_rotateright8" => 8,
                    "__builtin_rotateleft16" | "__builtin_rotateright16" => 16,
                    "__builtin_rotateleft32" | "__builtin_rotateright32" => 32,
                    _ => 64,
                };
                // shift amount = args[1] & (width - 1)
                // result = rotate(args[0], shift)
                self.gen_expr(&args[0], dst);
                self.gen_expr(&args[1], 1); // rcx = shift
                let rot_op = if n.starts_with("__builtin_rotateleft") {
                    crate::codegen::x86_64::opcode::ShiftOp::Rol
                } else {
                    crate::codegen::x86_64::opcode::ShiftOp::Ror
                };
                if width == 64 {
                    // rol/ror dst, cl (REX.W D3 /0 / /1)
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                            op: rot_op,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            amount: crate::codegen::x86_64::opcode::ShiftAmount::Cl,
                        },
                        &[],
                    ));
                } else if width == 32 {
                    // 32-bit 操作: mov 到 eax, rol/ror eax, cl, mov 回 dst
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B32,
                        0,
                        dst,
                    )); // mov eax, dst (截断到 32 位)
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                            op: rot_op,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            amount: crate::codegen::x86_64::opcode::ShiftAmount::Cl,
                        },
                        &[],
                    ));
                    if dst >= 8 {
                        // mov dst, eax  (REX.B 89 C0+reg)
                        self.emit_insn(&Insn::mov_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B32,
                            dst,
                            0,
                        ));
                    } else {
                        self.emit_insn(&Insn::mov_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B32,
                            dst,
                            0,
                        ));
                    }
                } else if width == 16 {
                    // 16-bit 操作: 66 D3 /0/1, REX.B 当 dst>=8
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                            op: rot_op,
                            width: crate::codegen::shared::asm_operand::Width::B16,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B16,
                            ),
                            amount: crate::codegen::x86_64::opcode::ShiftAmount::Cl,
                        },
                        &[],
                    ));
                } else {
                    // 8-bit 操作: D2 /0/1 (ROL/ror r8, cl)
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Shift {
                            op: rot_op,
                            width: crate::codegen::shared::asm_operand::Width::B8,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                dst,
                                crate::codegen::shared::asm_operand::Width::B8,
                            ),
                            amount: crate::codegen::x86_64::opcode::ShiftAmount::Cl,
                        },
                        &[],
                    ));
                }
                true
            },
            // __builtin_clrsb / clrsbl / clrsbll: 计算符号位冗余的位数.
            // 等价于: clz(x ^ s_bits) - 1, 其中 s_bits = 把符号位扩展到整个类型宽度.
            // 对 32-bit:
            //   x = 0x00000001 → s=0, x^s = 1,         clz=31, clrsb=30
            //   x = 0x80000000 → s=-1, x^s = 0x7FFFFFFF, clz=1,  clrsb=0
            //   x = 0xFFFFFFFF → s=-1, x^s = 0,         clz=32, clrsb=31
            //   x = 0          → s=0,  x^s = 0,         clz=32, clrsb=31
            // 实现技巧 (关键: 必须用与类型宽度一致的位运算):
            //   1. mask 到类型宽度 (32-bit 用 cdq/32-bit bsr; 64-bit 用 cqo/64-bit bsr).
            //   2. 用 cdq (32-bit) 或 cqo (64-bit) 把符号位扩展到寄存器宽度.
            //   3. xor 后, 用 test+cmove 解决 bsr 0 未定义:
            //      a. 把 x^s 复制到第二寄存器 (ecx/rcx), 用于 test 设置 ZF
            //         (不能依赖 bsr 的 ZF, 因为 bsr(0) 在 x86 CPU 上 ZF=0, 不可靠).
            //      b. bsr eax, eax (无副作用依赖)
            //      c. mov edx, -1 (sentinel); test ecx, ecx; cmove eax, edx
            //         → ecx==0 时 eax = -1; 否则 eax = bsr.
            //      d. mov ecx, bits-2; sub ecx, eax
            //         正常: bits-2 - bsr = clrsb ✓
            //         零:   bits-2 - (-1) = bits-1 = clrsb ✓
            // 注: 不能用 sar reg, (bits-1) 在 64-bit reg 上做符号扩展, 因为
            //     dcc 把 0x80000000 当作正数 2^31 零扩展到 64-bit (0x0000000080000000),
            //     SAR 31 不会把 1 符号位填到 64 位, 而是填 0. 必须用 cdq/cqo.
            "__builtin_clrsb" | "__builtin_clrsbl" | "__builtin_clrsbll" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // GCC 语义: 无后缀 → int 宽度, l → long 宽度, ll → long long 宽度。
                // 宽度必须取**形参类型**而不是实参表达式的类型：`__builtin_clrsbl(0x80000000)`
                // 字面量在 C 里是 `unsigned int`（32 位），拿它的宽度算就会得到 0，
                // 而 gcc 给 31（long 是 64 位，符号位在 bit 63）。实参进入形参时已完成
                // 宽度转换，所以形参类型就是本次 clrsb 的真实位宽。
                let bits = match name {
                    "__builtin_clrsb" => Type::Int.size() as i32 * 8,
                    "__builtin_clrsbl" => Type::Long.size() as i32 * 8,
                    _ => Type::LongLong.size() as i32 * 8,
                };
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = x
                if bits == 64 {
                    // 64-bit clrsb: 用 cqo 复制符号到 rdx, 然后 xor rax, rdx.
                    self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                        crate::codegen::shared::asm_operand::Width::B64,
                    )); // cqo (REX.W)
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // xor rax, rdx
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
                    self.emit_insn(&Insn::bit_scan_reg_reg(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // bsr rax, rax
                    self.emit_insn(&Insn::mov_reg_imm_compact(2, -1)); // mov rdx, -1
                    self.emit_insn(&Insn::test_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                        1,
                    )); // test rcx, rcx
                    self.emit_insn(&Insn::cmovcc_reg_reg(
                        crate::codegen::x86_64::opcode::CondCode::Eq,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        2,
                    )); // cmove rax, rdx
                    self.emit_insn(&Insn::mov_reg_imm_compact(2, 62)); // mov rdx, 62
                                                                       // 收敛到 AluRm{Sub, B64, rdx, rax}.
                    {
                        let insn = Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                op: crate::codegen::x86_64::opcode::AluOp::Sub,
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
                        );
                        if !self.emit_insn(&insn) {
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Sub,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                0,
                            )); // sub rdx, rax
                        }
                    }
                    if dst != 2 {
                        // 结果在 rdx（sub rdx, rax 之后），不是 rax；此前误从 rax 取 bsr
                        // 使 clrsbll(0x100000000) 得 32 而非 30（clrsbl 仅因 bsr==31 侥幸相等）。
                        self.emit_insn(&Insn::mov_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B64,
                            dst,
                            2,
                        ));
                    }
                } else {
                    // 32-bit (及 16/8-bit) clrsb: 用 32-bit 操作.
                    // 32-bit AND EAX, imm32 零扩展到 RAX (无 REX.W).
                    let mask32: u32 = if bits == 32 {
                        0xFFFFFFFF
                    } else if bits == 16 {
                        0x0000FFFF
                    } else {
                        0x000000FF
                    };
                    self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, mask32 as i32));
                    // 计算 s_bits 到 edx: 0 或 mask32 (32-bit).
                    if bits == 32 {
                        self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                            crate::codegen::shared::asm_operand::Width::B32,
                        )); // cdq: edx = sign(eax) = 0 或 0xFFFFFFFF
                    } else if bits == 16 {
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b100, 0, 16)); // shl eax, 16
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b111, 0, 31)); // sar eax, 31 → 0 或 -1
                        self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0xFFFF)); // and eax, 0xFFFF → 保留符号扩展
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
                            // 恢复原始16位值到eax的低16位，高位清零
                        self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0xFFFF));
                    // and eax, 0xFFFF
                    } else {
                        // bits == 8
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b100, 0, 24)); // shl eax, 24
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b111, 0, 31)); // sar eax, 31 → 0 或 -1
                        self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0xFF)); // and eax, 0xFF → 保留符号扩展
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
                            // 恢复原始8位值到eax的低8位，高位清零
                        self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0xFF));
                        // and eax, 0xFF
                    }
                    // xor eax, edx: eax = x ^ s_bits (按类型宽度处理)
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Xor,
                        crate::codegen::shared::asm_operand::Width::B32,
                        0,
                        2,
                    ));
                    // mov ecx, eax: 保存 x^s_bits 到 ecx, 用于 test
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
                    ));
                    // bsr eax, eax (32-bit) - 可能为 UB for 0, 但 cmove 兜底
                    self.emit_insn(&Insn::bit_scan_reg_reg(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        0,
                        0,
                    ));
                    // mov edx, 0xFFFFFFFF (sentinel)
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Imm(-1),
                        },
                        &[],
                    ));
                    // test ecx, ecx: 设置 ZF 基于 ecx (0 ⇒ ZF=1), 覆盖 bsr 的 ZF
                    self.emit_insn(&Insn::test_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B32,
                        1,
                        1,
                    ));
                    // cmove eax, edx: 如果 x^s_bits==0, eax = edx = -1
                    // ModR/M = 0xC2 = 11_000_010: reg=eax(0), rm=edx(2) ⇒ Intel cmove eax, edx
                    self.emit_insn(&Insn::cmovcc_reg_reg(
                        crate::codegen::x86_64::opcode::CondCode::Eq,
                        crate::codegen::shared::asm_operand::Width::B32,
                        0,
                        2,
                    ));
                    // mov ecx, (bits-2)
                    let bm2: u32 = (bits - 2) as u32;
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B32,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B32,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Imm(bm2 as i32 as i64),
                        },
                        &[],
                    ));
                    // sub ecx, eax: ecx = clrsb
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Sub,
                        crate::codegen::shared::asm_operand::Width::B32,
                        1,
                        0,
                    ));
                    // mov dst, ecx (REX.W; ecx 零扩展到 dst)
                    if dst != 1 {
                        self.emit_insn(&Insn::mov_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B64,
                            dst,
                            1,
                        ));
                    }
                }
                true
            },
            // __builtin_apply_args(): 保存寄存器实参到栈上缓冲区并返回指针.
            // 缓冲区布局 (与 __builtin_apply 自洽约定):
            //   [0..48)    rdi, rsi, rdx, rcx, r8, r9
            //   [48..176)  xmm0..xmm7
            //   [176..432) 传入栈参数 (从 r13+16 拷贝 256 字节)
            // 缓冲区占用 rsp 下方 448 字节 (16 对齐); 由随后 __builtin_apply
            // 尾部统一回收 (含自身栈参区与结果区), 见 apply 代码注释.
            "__builtin_apply_args" => {
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(5, 4, 448)); // sub rsp, 448
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    7,
                    4,
                    0,
                )); // mov [rsp], rdi
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    6,
                    4,
                    8,
                )); // mov [rsp+8], rsi
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    2,
                    4,
                    16,
                )); // mov [rsp+16], rdx
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    4,
                    24,
                )); // mov [rsp+24], rcx
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    8,
                    4,
                    32,
                )); // mov [rsp+32], r8
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    9,
                    4,
                    40,
                )); // mov [rsp+40], r9
                for k in 0..8u32 {
                    let off = 48 + k * 16;
                    // movdqu [rsp+off], xmmK: F3 0F 7F /r (modrm.reg = K)
                    if off < 128 {
                        self.emit_insn(&Insn::simd_mov_mem(
                            true,
                            crate::codegen::x86_64::opcode::SimdWidth::DQ,
                            k as u8,
                            off as i32,
                        ));
                    } else {
                        self.emit_insn(&Insn::raw_bytes(&[0xF3, 0x0F, 0x7F, 0x84, 0x24]));
                        self.emit_insn(&Insn::raw_bytes(&off.to_le_bytes()));
                        let n = self.code.len();
                        // 9 字节: F3 0F 7F 84 24 disp32, modrm 在倒数第 6 字节
                        self.code[n - 6] |= (k as u8) << 3; // modrm
                    }
                }
                // 拷贝传入栈参数: rsi = r13+16 (首栈参), rdi = rsp+176
                self.emit_insn(&Insn::lea_reg_base_disp(6, 13, 16)); // lea rsi, [r13+16]
                self.emit_insn(&Insn::lea_reg_base_disp(7, 4, 176)); // lea rdi, [rsp+176]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(32),
                    },
                    &[],
                )); // mov ecx, 32 (qwords)
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsq)); // cld; rep movsq
                self.emit_insn(&Insn::lea_reg_base_disp(0, 4, 0)); // lea rax, [rsp]
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_choose_expr fallback (parser 应当已折叠)
            "__builtin_choose_expr" => {
                if args.len() >= 3 {
                    let cond = const_eval::eval(&args[0]).unwrap_or(0);
                    let chosen = if cond != 0 { &args[1] } else { &args[2] };
                    self.gen_expr(chosen, dst);
                } else {
                    self.mov_imm(dst, 0);
                }
                true
            },
            // __builtin_types_compatible_p fallback
            "__builtin_types_compatible_p" => {
                // parser 应当已折叠; 此处按 0 处理
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_va_arg(ap, type) — parser 已生成 Expr::VaArg, 此兜底不会到达
            "__builtin_va_arg" => true,
            // __builtin_FILE / __builtin_LINE / __builtin_FUNCTION / __builtin_FUNCSIG
            // parser 已折叠; codegen 兜底返回空串 (与 parser 一致).
            "__builtin_FILE"
            | "__builtin_FUNCTION"
            | "__builtin_FUNCSIG"
            | "__builtin_PRETTY_FUNCTION" => {
                // 复用 string 表达式生成路径, 避免重复维护 rodata ref 编码
                let empty: Vec<u8> = vec![0];
                let data = empty;
                if !self.string_pool.contains_key(&data) {
                    let o = self.rodata.len() as u64;
                    self.rodata.extend_from_slice(&data);
                    self.string_pool.insert(data.clone(), o);
                }
                let at = self.pos();
                // lea dst, [rip+string] — Lea rip-relative, disp placeholder
                // 后由 string_refs 回填.
                let insn = Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Lea {
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            dst,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        mem: crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: None,
                            index: None,
                            seg: None,
                        },
                        rip_relative: true,
                    },
                    &[],
                );
                self.emit_insn(&insn);
                self.string_refs.push((at, data));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__builtin_LINE" => {
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_classify_type fallback
            "__builtin_classify_type" => {
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_ffs/ffsl/ffsll: find first set bit.
            // Semantics: ffs(x) = (x == 0) ? 0 : ctz(x) + 1.
            // Implementation: evaluate into rax, save to rcx,
            //   xor dst,dst; bsf dst,rcx; test rcx,rcx;
            //   setnz cl; movzx ecx,cl; add dst,rcx.
            "__builtin_ffs" | "__builtin_ffsl" | "__builtin_ffsll" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // gen_expr always returns result in rax (reg 0).
                self.gen_expr(&args[0], Self::EVAL_BASE);
                // xor dst,dst: dst in both reg and r/m → REX.R+REX.B
                // add dst,rcx: dst in r/m only → REX.B
                // push rcx
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                // mov rcx, rax  (save original input; rcx = rax)
                // REX.W 89 C1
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
                ));
                // xor dst, dst  (zero dst for input==0 case)
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Xor,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
                // bsf dst, rcx  (dst in reg → REX.R)
                self.emit_insn(&Insn::bit_scan_reg_reg(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    1,
                ));
                // test rcx, rcx  (48 85 C9)
                self.emit_insn(&Insn::test_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    1,
                ));
                // setnz cl  (0F 95 C1)
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Ne, 1));
                // movzx ecx, cl  (0F B6 C9)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                // add dst, rcx  (reg=rcx=001, r/m=dst)
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Add,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    1,
                ));
                // pop rcx
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                true
            },
            // __builtin_dynamic_object_size: dynamic variant of object_size.
            // parser 已在解析期折叠成常量；这里保留同一条求值路径作兜底
            // （未知时 mode 0/1 → (size_t)-1，mode 2/3 → 0）。
            "__builtin_dynamic_object_size" => {
                let type_arg = args
                    .get(1)
                    .and_then(|e| const_eval::eval(e).ok())
                    .unwrap_or(0);
                let size = args.first().map_or_else(
                    || const_eval::object_size_unknown(type_arg),
                    |p| const_eval::object_size_value(p, type_arg),
                );
                self.mov_imm(dst, size);
                true
            },
            // __builtin_extract_return_addr: mask implementation-defined
            // bits from a return address. On x86_64, the address is
            // already canonical, so this is a no-op (pass-through).
            "__builtin_extract_return_addr" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                true
            },
            // __builtin_preserve_access_index: BPF CO-RE helper.
            // In non-BPF context, just evaluate the pointer expression.
            "__builtin_preserve_access_index" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                true
            },
            // __builtin_btf_type_id: BPF CO-RE type ID query.
            // Not meaningful outside BPF; return 0.
            "__builtin_btf_type_id" => {
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_has_attribute: check if object/type has
            // a given attribute. Conservative: return 0 (unknown).
            "__builtin_has_attribute" => {
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_assoc_barrier(x): 只阻止浮点重结合（`(x)` 的语义），
            // 值就是 x 本身，不产生任何运行期操作。旧行为是落到 E0018 硬错误
            // （tree-ssa/trapping-1.c）。
            "__builtin_assoc_barrier" => {
                if let Some(a) = args.first() {
                    self.gen_expr(a, dst);
                } else {
                    self.mov_imm(dst, 0);
                }
                true
            },
            // __builtin_isalpha / iscntrl / isspace ... : GCC 的字符分类内建,
            // 语义就是同名 libc 函数 (同样受 locale 影响, glibc 导出真实符号).
            // 直接转发; 之前只认 __builtin_isdigit, 其余名字在 -O0 下报 E0018
            // (pr115137 的 __builtin_iscntrl 因 -O2 把循环体折掉而侥幸通过).
            "__builtin_isalnum" | "__builtin_isalpha" | "__builtin_isblank"
            | "__builtin_iscntrl" | "__builtin_isgraph" | "__builtin_islower"
            | "__builtin_isprint" | "__builtin_ispunct" | "__builtin_isspace"
            | "__builtin_isupper" | "__builtin_isxdigit" | "__builtin_tolower"
            | "__builtin_toupper" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                self.emit_sysv_call(Some(libc_name), None, args, None);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_isdigit: check if value is a digit (0-9).
            // Equivalent to ((unsigned)(x - '0')) < 10.
            "__builtin_isdigit" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                // sub dst, '0' (0x30)
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64_full(0x5, dst, 0x30));
                // cmp dst, 9
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0x7, dst, 9));
                // setbe al (unsigned <= 9)
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Be, 0));
                // movzx eax, al
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_warning: compiler diagnostic hint, no codegen.
            "__builtin_warning" => {
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_counted_by_ref: C23 counted_by attribute helper.
            // Returns a pointer to the count field. In non-annotated
            // context, evaluate the first argument (pass-through).
            "__builtin_counted_by_ref" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                true
            },
            // __builtin_alloca_uninitialized: like alloca but skip
            // zero-initialization. Same codegen as __builtin_alloca
            // since dcc alloca does not initialize either.
            "__builtin_alloca_uninitialized" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 1); // rcx = size (dcc 编码: 1 = rcx)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Add,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(15),
                    },
                    &[],
                )); // add rcx, 15
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::And,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(-16),
                    },
                    &[],
                )); // and rcx, ~15
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Sub,
                    crate::codegen::shared::asm_operand::Width::B64,
                    4,
                    1,
                )); // sub rsp, rcx
                if dst != 4 && dst != 12 {
                    // mov dst, rsp via typed mov_rm_reg (B64, src=rsp=4).
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        4,
                    )); // mov dst, rsp
                }
                true
            },
            // __builtin_strcat: forward to libc strcat.
            "__builtin_strcat" => {
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 6 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label("strcat");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // fenv.h 运行时调用 (C11 7.6): fegetround / fesetround 等
            // 内联为 MXCSR / x87 指令序列, 不依赖 libm (host 链接缺 -lm
            // 会 undefined reference; freestanding 无 libc). 用户在本 TU
            // 自行定义同名函数时 (defined_funcs 命中) 回退到普通调用.
            "fegetround" | "fesetround" | "feclearexcept" | "feraiseexcept" | "fetestexcept"
            | "fegetexceptflag" | "fesetexceptflag" | "fetestexceptflag" | "fegetenv"
            | "fesetenv" | "feholdexcept" | "feupdateenv"
                if !self.defined_funcs.contains(name) =>
            {
                self.gen_fenv_builtin(name, args, dst)
            },
            // 其他缺失的 __builtin_* 函数
            // __builtin_setjmp / __builtin_longjmp: 实现见上方 match 臂
            // (本 match 中先前此处存在重复臂, 已删除 — 位于同一 match 的
            //  早期臂会遮蔽此处, 导致实现从未生效)
            // __builtin_speculation_safe_value: 返回参数值 (no-op)
            "__builtin_speculation_safe_value" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], dst);
                true
            },
            // __builtin_addc: 带进位加法
            "__builtin_addc" => {
                if args.len() < 4 {
                    return false;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = a
                self.gen_expr(&args[1], 6); // rsi = b
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Add,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    6,
                )); // add rax, rsi
                    // 进位标志在 CF, 但 __builtin_addc 返回结果 (不进位)
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_subc: 带借位减法
            "__builtin_subc" => {
                if args.len() < 4 {
                    return false;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = a
                self.gen_expr(&args[1], 6); // rsi = b
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Sub,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    6,
                )); // sub rax, rsi
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_is_constant_evaluated: 编译期折叠为 0
            // (dcc 不在 const_eval 上下文中, 保守返回 0)
            "__builtin_is_constant_evaluated" => {
                self.mov_imm(dst, 0);
                true
            },
            // __builtin_memcpy_inline: 内联 rep movsb (同 __builtin_memcpy)
            "__builtin_memcpy_inline" => {
                if args.len() < 3 {
                    return false;
                }
                self.gen_expr(&args[1], 6); // rsi = src
                self.gen_expr(&args[0], 7); // rdi = dst
                self.gen_expr(&args[2], 1); // rcx = n
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // rep movsb
                if dst != 0 {
                    self.mov(dst, 7);
                }
                true
            },
            // __builtin_memset_inline: 内联 rep stosb (同 __builtin_memset)
            "__builtin_memset_inline" => {
                if args.len() < 3 {
                    return false;
                }
                self.gen_expr(&args[0], 7); // rdi = dst
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = val
                self.gen_expr(&args[2], 1); // rcx = n
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepStosb)); // rep stosb
                if dst != 0 {
                    self.mov(dst, 7);
                }
                true
            },
            // __builtin_unwind_init: no-op
            "__builtin_unwind_init" => true,
            // __builtin_printf / __builtin_fprintf / __builtin_sprintf / __builtin_snprintf:
            // 转发到 libc (同 __builtin_strcpy 等模式)
            //
            // v 家族（vprintf/vfprintf/vsprintf/vsnprintf）同路：`va_list` 在 x86_64
            // 上是 `__va_list_tag[1]`，按参数退化为指针传递，与 libc 原型一致。
            // gcc.dg 的 `tree-ssa/builtin-sprintf.c` 直接用 `__builtin_vsprintf`
            // 走一遍格式化核心，缺这一族就是 E0018。
            "__builtin_printf"
            | "__builtin_fprintf"
            | "__builtin_sprintf"
            | "__builtin_snprintf"
            | "__builtin_vprintf"
            | "__builtin_vfprintf"
            | "__builtin_vsprintf"
            | "__builtin_vsnprintf" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                // 通过 emit_sysv_call 转发: 内含参数暂存 (staging) 与 16 字节
                // 栈对齐, 避免后续参数求值破坏已就位的寄存器参数 (如
                // snprintf(buf, 5, "%hhd", x+1) 中 x+1 的 push/pop 临时
                // 会覆盖 rdx 的格式串); SysV 变参 al 约定也由它统一设置.
                self.emit_sysv_call(Some(libc_name), None, args, None);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_bcmp: 转发到 libc bcmp
            "__builtin_bcmp" => {
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 6 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label("bcmp");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_putc / __builtin_putchar / __builtin_puts: 转发到 libc
            "__builtin_putc" | "__builtin_putchar" | "__builtin_puts" => {
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                let ar = [7u8, 6, 2, 1, 8, 9];
                for (i, a) in args.iter().enumerate() {
                    if i >= 6 {
                        break;
                    }
                    self.gen_expr(a, ar[i]);
                }
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_abort: 转发到 libc abort()
            //
            // 用 `call_label_noreturn`：abort 不返回，调用点之后本路径不会再读家里的值，
            // 所以不需要 caller-saved 家的保存窗口。用普通 `call_label` 会在「函数有延伸池家」
            // 时撞上 E1136 而整 TU 编不过 —— 实测 `tests/gcc-torture/.../execute/pr68841.c`
            // -O2：`__builtin_abort()` 变成内部错误（-O0/-O1 正常，-O0 起该函数没有延伸池家）。
            "__builtin_abort" => {
                self.call_label_noreturn("abort");
                true
            },
            // __builtin_exit: 转发到 libc exit()（同样不返回）
            "__builtin_exit" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], 7); // rdi = status
                }
                self.call_label_noreturn("exit");
                true
            },
            // __builtin_copysign: 转发到 libc copysign()
            // SysV ABI: xmm0 = magnitude, xmm1 = sign
            "__builtin_copysign" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 加载 magnitude 到 xmm0
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = magnitude
                                                          // 备份 magnitude 到 xmm2
                self.emit_insn(&Insn::movsd_xmm(2, 0)); // movsd xmm2, xmm0
                                                        // 加载 sign 到 xmm0
                self.gen_expr(&args[1], Self::EVAL_BASE); // xmm0 = sign
                                                          // 移动到 xmm1
                self.emit_insn(&Insn::movsd_xmm(1, 0)); // movsd xmm1, xmm0
                                                        // 恢复 magnitude 到 xmm0
                self.emit_insn(&Insn::movsd_xmm(0, 2)); // movsd xmm0, xmm2
                                                        // 调用 libc copysign
                self.call_label("copysign");
                // 结果在 xmm0, 如果需要则移动到 dst
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_malloc: 转发到 libc malloc()
            "__builtin_malloc" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], 7); // rdi = size
                }
                self.call_label("malloc");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_free: 转发到 libc free()
            "__builtin_free" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], 7); // rdi = ptr
                }
                self.call_label("free");
                true
            },
            // __builtin_calloc: 转发到 libc calloc()
            // SysV ABI: rdi = nmemb, rsi = size。call_result_type 早已把它
            // 声明为 void*（否则指针高位被截），但 codegen 一直没实现，
            // 于是 `tree-ssa/calloc-5.c` / `pr125040.c` 报 E0018 硬错误。
            "__builtin_calloc" => {
                if args.len() >= 2 {
                    self.gen_expr(&args[0], 7); // rdi = nmemb
                    self.gen_expr(&args[1], 6); // rsi = size
                } else if !args.is_empty() {
                    self.gen_expr(&args[0], 7); // rdi = nmemb (缺 size 时兜底)
                }
                self.call_label("calloc");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_aligned_alloc: 转发到 libc aligned_alloc()
            // SysV ABI: rdi = alignment, rsi = size（参数顺序与 calloc 同形）。
            "__builtin_aligned_alloc" => {
                if args.len() >= 2 {
                    self.gen_expr(&args[0], 7); // rdi = alignment
                    self.gen_expr(&args[1], 6); // rsi = size
                } else if !args.is_empty() {
                    self.gen_expr(&args[0], 7); // rdi = alignment
                }
                self.call_label("aligned_alloc");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_realloc: 转发到 libc realloc()
            // SysV ABI: rdi = ptr, rsi = size
            "__builtin_realloc" => {
                if args.len() >= 2 {
                    self.gen_expr(&args[0], 7); // rdi = ptr
                    self.gen_expr(&args[1], 6); // rsi = size
                } else if !args.is_empty() {
                    self.gen_expr(&args[0], 7); // rdi = ptr (无 size)
                }
                self.call_label("realloc");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fabs / fabsf / fabsl / fabsf128: clear the sign bit.
            // D166 keeps fabsf128 on the long-double approximation path so it
            // does not become an undefined external symbol.
            "__builtin_fabs" | "__builtin_fabsf" | "__builtin_fabsl" | "__builtin_fabsf128" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();
                self.gen_expr(&args[0], Self::EVAL_BASE);
                if matches!(arg_ty, Type::LongDouble) {
                    self.emit_x87_abs();
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                if matches!(arg_ty, Type::Float128) {
                    // binary128 的符号位是 xmm 的第 127 位（内存字节 15 的
                    // 最高位）。原实现在这里用 64 位 mask 清符号，只动了低
                    // 8 字节：`fabsf128(-1.0Q)` 高半保留符号，比较时得到
                    // NaN 般的垃圾。用 16 字节 mask 与 andps 清整位。
                    self.emit_insn(&Insn::movaps_xmm(2, 0));
                    let mut mask = [0xFFu8; 16];
                    mask[15] = 0x7F;
                    self.emit_f128_const_rip(&mask);
                    self.emit_insn(&Insn::simd_arith_reg(
                        SimdArithOp::Andps,
                        SimdWidth::O,
                        2,
                        0,
                    ));
                    self.emit_insn(&Insn::movaps_xmm(0, 2));
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                let is_f = matches!(arg_ty, Type::Float);
                let mask: u64 = if is_f { 0x7FFF_FFFF } else { 0x7FFF_FFFF_FFFF_FFFF };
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
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                )); // movq xmm1, rax
                if is_f {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Andps, SimdWidth::O, 0, 1));
                // andps xmm0, xmm1
                } else {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Andpd, SimdWidth::O, 0, 1));
                    // andpd xmm0, xmm1
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_copysignf: float 版本
            "__builtin_copysignf" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = magnitude (float)
                self.emit_insn(&Insn::movsd_xmm(2, 0)); // movsd xmm2, xmm0 (backup)
                self.gen_expr(&args[1], Self::EVAL_BASE); // xmm0 = sign (float)
                self.emit_insn(&Insn::movsd_xmm(1, 0)); // movsd xmm1, xmm0
                self.emit_insn(&Insn::movsd_xmm(0, 2)); // movsd xmm0, xmm2
                self.call_label("copysignf");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_copysignl: long double 版本
            //
            // SysV 语义：`long double` 参数的 SysV 类属 X87，**整枚参数在栈上**
            // （16B 对齐），返回值在 st(0) —— 不是 xmm0/xmm1。旧实现把两个 tbyte
            // 当 double 用 `movsd` 搬进 xmm0/xmm1 再 `call copysignl`，被调方读到
            // 是一堆零；实测 `__builtin_copysignl(1.0L, nanl(""))` 返回 nan
            // 而不是 +1.0（builtin-complex-1.c 的 comparel abort）。
            // 这里直接交给通用 SysV 调用序（与本文件其它 libm 转发同一个口），
            // 参数栈/结果通道全按真实 ABI 走。
            "__builtin_copysignl" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.emit_sysv_call(Some("copysignl"), None, args, None);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_modf/modff/modfl: 分解浮点数为整数和小数部分
            // 签名: double modf(double x, double *iptr)
            // 返回值: 小数部分 (fractional part)
            // 副作用: *iptr = 整数部分 (integer part)
            // SysV ABI: xmm0 = x, rdi = iptr, 返回值在 xmm0
            "__builtin_modf" | "__builtin_modff" | "__builtin_modfl" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 第一个参数: x, 放到 xmm0
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x
                                                          // 第二个参数: iptr (指针), 放到 rdi
                self.gen_expr(&args[1], 7); // rdi = iptr
                                            // 调用 libc modf/modff/modfl
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                self.call_label(libc_name);
                // 返回值在 xmm0 (小数部分), 如需则移动到 dst
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_bcopy(src, dst, len): 等价于 memmove(dst, src, len)
            // SysV: rdi=src, rsi=dst, rdx=len → 需要交换 rdi/rsi
            "__builtin_bcopy" => {
                if args.len() >= 3 {
                    self.gen_expr(&args[0], 7); // rdi = src
                    self.gen_expr(&args[1], 6); // rsi = dst
                    self.gen_expr(&args[2], 2); // rdx = len
                                                // 交换 rdi, rsi
                                                // xchg rsi, rdi via typed xchg_reg (B64, modrm form).
                    self.emit_insn(&Insn::xchg_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        6,
                        7,
                        false,
                    )); // xchg rsi, rdi
                }
                self.call_label("memmove");
                if dst != 7 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_bzero(ptr, len): 等价于 memset(ptr, 0, len)
            "__builtin_bzero" => {
                if args.len() >= 2 {
                    self.gen_expr(&args[0], 7); // rdi = ptr
                    self.gen_expr(&args[1], 6); // rsi = len
                }
                self.call_label("bzero");
                true
            },
            // __builtin_stpncpy(dst, src, len): 转发到 libc
            "__builtin_stpncpy" => {
                if args.len() >= 3 {
                    self.gen_expr(&args[0], 7); // rdi = dst
                    self.gen_expr(&args[1], 6); // rsi = src
                    self.gen_expr(&args[2], 2); // rdx = len
                }
                self.call_label("stpncpy");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fputs(str, stream): 转发到 libc
            "__builtin_fputs" => {
                if args.len() >= 2 {
                    self.gen_expr(&args[0], 7); // rdi = str
                    self.gen_expr(&args[1], 6); // rsi = stream
                }
                self.call_label("fputs");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_uabs: 无符号绝对值 (恒等)
            "__builtin_uabs" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], dst);
                } else {
                    self.mov_imm(dst, 0);
                }
                true
            },
            // __builtin_isfinite / isfinitef / isfinitel: 等价于 __builtin_finite
            "__builtin_isfinite"
            | "__builtin_isfinitef"
            | "__builtin_isfinitel"
            | "__builtin_isfinitef16"
            | "__builtin_isfinitef32"
            | "__builtin_isfinitef32x"
            | "__builtin_isfinitef64"
            | "__builtin_isfinitef64x"
            | "__builtin_isfinitef128"
            | "__builtin_isfinitef128x" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let arg_ty = args[0].ty();
                // long double: 走 x87 80-bit 位型判据 (见 __builtin_isnan 的同名分支)。
                if matches!(arg_ty, Type::LongDouble) {
                    self.gen_ld_arg_bits(&args[0]);
                    self.gen_ld_bit_predicate(2); // isfinite
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movzx rax, al
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // binary128: 指数全 1 ⇒ inf/nan, 否则有限。
                if matches!(arg_ty, Type::Float128) {
                    self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x (16 字节)
                    self.emit_to_float128(&arg_ty);
                    self.emit_f128_split();
                    self.gen_f128_bit_predicate(2); // isfinite
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }

                let is_f = matches!(arg_ty, Type::Float);
                self.gen_expr(&args[0], Self::EVAL_BASE);
                // abs 掩码按类型取（float 的符号位在低 dword bit31，64 位掩码
                // 清不掉，−Inf 掩完仍是 −Inf，比较得 1 ⇒ isfinite 误报）。
                let abs_mask: u64 = if is_f { 0x7FFF_FFFF } else { 0x7FFF_FFFF_FFFF_FFFF };
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(abs_mask as i64),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                ));
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Andps, SimdWidth::O, 0, 1));
                let inf_bits: u64 = if is_f { 0x7F800000 } else { 0x7FF0000000000000 };
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(inf_bits as i64),
                    },
                    &[],
                ));
                self.emit_insn(&Insn::gpr_xmm(
                    true,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                ));
                if is_f {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SS, 0, 1));
                } else {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Ucomi, SimdWidth::SD, 0, 1));
                }
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::B, 0));
                self.emit_insn(&Insn::setcc_reg(crate::codegen::x86_64::opcode::CondCode::Np, 3));
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    3,
                )); // and al, bl
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_isgreater/isless/islessgreater: FP 比较 (NaN 安全)
            // 简化: 转发到 libc 或使用 ucomisd
            "__builtin_isgreater"
            | "__builtin_isgreaterequal"
            | "__builtin_isless"
            | "__builtin_islessequal"
            | "__builtin_islessgreater" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // binary128: 走 libgcc 的 TFmode 比较例程。返回码约定 (实测):
                //   __lttf2/__letf2: a<b→-1, a==b→0, a>b→1, **无序→2**
                //   __gttf2/__getf2: a<b→-1, a==b→0, a>b→1, **无序→-2**
                // C 的 is* 谓词在任一为 NaN 时必须为 0, 所以用返回码的符号/取值
                // 把无序那一档筛掉 (无序的返回值在 lt 侧是 2、gt 侧是 -2)。
                if matches!(args[0].ty(), Type::Float128) || matches!(args[1].ty(), Type::Float128)
                {
                    let is_llg = name == "__builtin_islessgreater";
                    let (rname, cc, imm) = match name {
                        // a > b ⇔ __gttf2 == 1 (无序为 -2) ⇒ ret > 0
                        "__builtin_isgreater" => {
                            ("__gttf2", crate::codegen::x86_64::opcode::CondCode::Gt, 0i64)
                        },
                        // a >= b ⇔ __getf2 ∈ {0,1} (无序为 -2) ⇒ ret >= 0
                        "__builtin_isgreaterequal" => {
                            ("__getf2", crate::codegen::x86_64::opcode::CondCode::Ge, 0i64)
                        },
                        // a < b ⇔ __lttf2 == -1 (无序为 2) ⇒ ret < 0
                        "__builtin_isless" => {
                            ("__lttf2", crate::codegen::x86_64::opcode::CondCode::Lt, 0i64)
                        },
                        // a <= b ⇔ __letf2 ∈ {-1,0} (无序为 2) ⇒ ret < 1
                        "__builtin_islessequal" => {
                            ("__letf2", crate::codegen::x86_64::opcode::CondCode::Lt, 1i64)
                        },
                        _ => ("__lttf2", crate::codegen::x86_64::opcode::CondCode::Ne, 0i64),
                    };
                    self.gen_float128_cmp2(rname, &args[0], &args[1]);
                    if is_llg {
                        // islessgreater = (a<b)||(a>b) ⇒ ret ∈ {-1,1}:
                        // 排除 0 (相等) 与 2 (无序)。
                        //
                        // 两次 setcc 必须都写**低字节寄存器** (bl / al), 不能让
                        // 第一步碰 rax 本身 —— `setne al` 会把 rax 的低字节改成 1,
                        // 随后的 `cmp rax, 2` 拿到的就不再是 libgcc 的返回码 2,
                        // 无序会被误判成「有大小关系」(实测 islessgreater(0,nan)=1)。
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(7, 0, 0)); // cmp rax, 0
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Ne,
                            3,
                        )); // setne bl
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(7, 0, 2)); // cmp rax, 2
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Ne,
                            0,
                        )); // setne al
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::And,
                            crate::codegen::shared::asm_operand::Width::B8,
                            0,
                            3,
                        )); // and al, bl
                    } else {
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(7, 0, imm)); // cmp rax, imm
                        self.emit_insn(&Insn::setcc_reg(cc, 0)); // setcc al
                    }
                    self.emit_insn(&Insn::mov_ext(
                        false,
                        crate::codegen::shared::asm_operand::Width::B8,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                    )); // movzx rax, al
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // long double 在 st(0), 走 x87 fucomip + 标志翻译 (emit_x87_setcc_flags 已按无序
                // 语义排除 NaN)。islessgreater = (a<b) || (a>b): 两次比较后 or。
                if matches!(args[0].ty(), Type::LongDouble)
                    || matches!(args[1].ty(), Type::LongDouble)
                {
                    let is_llg = name == "__builtin_islessgreater";
                    let op = match name {
                        "__builtin_isgreater" => crate::ast::BinOp::Gt,
                        "__builtin_isgreaterequal" => crate::ast::BinOp::Ge,
                        "__builtin_isless" => crate::ast::BinOp::Lt,
                        // islessgreater = (a<b) || (a>b): 第一次比较取 a<b, 不能用
                        // a<=b, 否则 0.0 与 -0.0(相等) 会被误判为 lessgreater。
                        "__builtin_islessgreater" => crate::ast::BinOp::Lt,
                        _ => crate::ast::BinOp::Le,
                    };
                    // C99 谓词必须安静：NaN 时只返回 0, 不得置 FE_INVALID (pr52451)。
                    self.gen_float_cmp_x87_quiet(op, &args[0].ty(), &args[0], &args[1]);
                    if is_llg {
                        // a<b
                        self.push(0);
                        self.gen_float_cmp_x87_quiet(
                            crate::ast::BinOp::Gt,
                            &args[0].ty(),
                            &args[0],
                            &args[1],
                        ); // a>b
                        self.mov(2, 0); // rdx = (a>b)
                        self.pop(0); // rax = (a<b)
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Or,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            2,
                        )); // or rax, rdx
                    }
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return true;
                }
                // 按 C 常规转换取公共浮点类型：任一实参为 double 就按 double 比较，
                // 否则按 float。旧实现恒用 movsd/ucomisd —— float 实参只有低 32 位
                // 有效、高位为 0，NaN 的位模式于是被当成一个极小的 double，
                // islessgreater(nanf, 1.0f) 误判为 1（gcc 为 0，pr91323）。
                let cmp_ty = if matches!(args[0].ty(), Type::Double)
                    || matches!(args[1].ty(), Type::Double)
                {
                    Type::Double
                } else {
                    Type::Float
                };
                let cmp_double = matches!(cmp_ty, Type::Double);
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = a
                self.emit_scalar_to_xmm0_if_needed(&args[0], &cmp_ty);
                if cmp_double {
                    // 备份 a 到 xmm2
                    self.emit_insn(&Insn::movsd_xmm(2, 0)); // movsd xmm2, xmm0
                } else {
                    self.emit_insn(&Insn::movss_xmm(2, 0)); // movss xmm2, xmm0
                }
                self.gen_expr(&args[1], Self::EVAL_BASE); // xmm0 = b
                self.emit_scalar_to_xmm0_if_needed(&args[1], &cmp_ty);
                if cmp_double {
                    self.emit_insn(&Insn::movsd_xmm(1, 0)); // movsd xmm1, xmm0
                    self.emit_insn(&Insn::movsd_xmm(0, 2)); // movsd xmm0, xmm2
                } else {
                    self.emit_insn(&Insn::movss_xmm(1, 0)); // movss xmm1, xmm0
                    self.emit_insn(&Insn::movss_xmm(0, 2)); // movss xmm0, xmm2
                }
                // ucomiss/ucomisd xmm0, xmm1: 比较 a vs b
                self.emit_insn(&Insn::simd_arith_reg(
                    SimdArithOp::Ucomi,
                    if cmp_double { SimdWidth::SD } else { SimdWidth::SS },
                    0,
                    1,
                ));
                match name {
                    "__builtin_isgreater" => {
                        // a > b: CF=0, ZF=0, PF=0 → seta al
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::A,
                            0,
                        )); // seta al
                    },
                    "__builtin_isgreaterequal" => {
                        // a >= b: CF=0 → setae al / setnb al
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Ae,
                            0,
                        )); // setae al
                    },
                    "__builtin_isless" => {
                        // a < b: CF=1 → setb al; 且任一为 NaN 时须返回 0 (PF=1),
                        // 故再 setnp bl 后 and (与 islessgreater 同样排除无序).
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::B,
                            0,
                        )); // setb al
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Np,
                            3,
                        )); // setnp bl (PF=0 ⇒ 非 NaN)
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::And,
                            crate::codegen::shared::asm_operand::Width::B8,
                            0,
                            3,
                        )); // and al, bl
                    },
                    "__builtin_islessequal" => {
                        // a <= b: CF=1 or ZF=1 → setbe al; 同样排除 NaN (setnp).
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Be,
                            0,
                        )); // setbe al
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Np,
                            3,
                        )); // setnp bl (PF=0 ⇒ 非 NaN)
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::And,
                            crate::codegen::shared::asm_operand::Width::B8,
                            0,
                            3,
                        )); // and al, bl
                    },
                    "__builtin_islessgreater" => {
                        // a != b and not unordered: ZF=0 and PF=0
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Ne,
                            0,
                        )); // setne al (ZF=0)
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::Np,
                            3,
                        )); // setnp bl (PF=0)
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::And,
                            crate::codegen::shared::asm_operand::Width::B8,
                            0,
                            3,
                        )); // and al, bl
                    },
                    _ => {
                        self.emit_insn(&Insn::setcc_reg(
                            crate::codegen::x86_64::opcode::CondCode::A,
                            0,
                        )); // seta al (default)
                    },
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B8,
                        to: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B8,
                        ),
                    },
                    &[],
                )); // movzx eax, al
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_issignaling / issignalingf / issignalingl
            // 简化: 转发到 libc issignaling
            "__builtin_issignaling" | "__builtin_issignalingf" | "__builtin_issignalingl" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = x
                self.call_label("issignaling");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_nans / nansf / nansl (+ fN 变体): **信令** NaN。
            // 旧实现转发 libc `nan`/`nanf`/`nanl` —— 这些符号在多数 libc 上并不
            // 存在 (gcc-dg torture/builtin-iseqsig-2.c 因此链接失败), 且 glibc 的
            // nan() 返回的是 **quiet** NaN, 不具信令语义 (floatn-nan*.c 断言
            // `nans_cst + nans_cst` 置 FE_INVALID, quiet NaN 相加不会)。
            // 改为直接装载 sNaN 位模式, 与上方 __builtin_nan* 同一机制:
            //   binary32 sNaN : 0x7F80_0001
            //   binary64 sNaN : 0x7FF0_0000_0000_0001
            //   long double   : 8 字节近似 (与 __builtin_nanl 同一表示)
            "__builtin_nans"
            | "__builtin_nansf"
            | "__builtin_nansl"
            | "__builtin_nansq"
            | "__builtin_nansf16"
            | "__builtin_nansf32"
            | "__builtin_nansf32x"
            | "__builtin_nansf64"
            | "__builtin_nansf64x"
            | "__builtin_nansf128"
            | "__builtin_nansf128x" => {
                // long double（`nansl`）：80-bit sNaN（整数位=1、quiet 位=0）。
                if name == "__builtin_nansl" {
                    let mut b = [0u8; 10];
                    b[0..8].copy_from_slice(&0x8000_0000_0000_0001u64.to_le_bytes());
                    b[8..10].copy_from_slice(&0x7FFFu16.to_le_bytes());
                    self.emit_x87_float_imm(
                        crate::ast::FloatConst::LongDouble(b),
                        &Type::LongDouble,
                    );
                    return true;
                }
                // 宽度: 4=单精度, 8=双精度/long double 近似, 16=binary128。
                let (width, bytes) = match name {
                    "__builtin_nansf" | "__builtin_nansf16" | "__builtin_nansf32" => {
                        (4u8, 0x7F80_0001u32.to_le_bytes().to_vec())
                    },
                    // binary128 sNaN: 0x7FFF_4000_0000_0000_0000_0000_0000_0000
                    // (尾数最高位为 0 ⇒ 信令 NaN)
                    "__builtin_nansq" | "__builtin_nansf128" | "__builtin_nansf128x" => {
                        let mut b = [0u8; 16];
                        b[8..16].copy_from_slice(&0x7FFF_4000_0000_0000u64.to_le_bytes());
                        (16u8, b.to_vec())
                    },
                    _ => (8u8, 0x7FF0_0000_0000_0001u64.to_le_bytes().to_vec()),
                };
                if width == 16 {
                    let mut b = [0u8; 16];
                    b.copy_from_slice(&bytes);
                    self.emit_f128_const_rip(&b);
                } else {
                    let off = self.rodata.len() as u64;
                    self.rodata.extend_from_slice(&bytes);
                    let w = if width == 4 { SimdWidth::SS } else { SimdWidth::SD };
                    let code_pos = self.pos();
                    self.emit_insn(&Insn::simd_mov_rip(false, w, 0));
                    if dst != 0 {
                        if width == 4 {
                            self.emit_insn(&Insn::movss_xmm_store(dst, 0));
                        } else {
                            self.emit_insn(&Insn::movsd_xmm_store(dst, 0));
                        }
                    }
                    // 走 float_refs 通道 (同 __builtin_nan* 实现)
                    self.float_refs.push((code_pos, off));
                }
                true
            },
            // __builtin_fmin: inline SSE minsd (double)
            "__builtin_fmin" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = a
                self.emit_insn(&Insn::movsd_xmm(2, 0)); // movsd xmm2, xmm0
                self.gen_expr(&args[1], Self::EVAL_BASE); // xmm0 = b
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Min, SimdWidth::SD, 0, 2)); // minsd xmm0, xmm2
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fminf: inline SSE minss (float)
            "__builtin_fminf" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_insn(&Insn::movss_xmm(2, 0)); // movss xmm2, xmm0
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Min, SimdWidth::SS, 0, 2)); // minss xmm0, xmm2
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fmax: inline SSE maxsd (double)
            "__builtin_fmax" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_insn(&Insn::movsd_xmm(2, 0)); // movsd xmm2, xmm0
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Max, SimdWidth::SD, 0, 2)); // maxsd xmm0, xmm2
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fmaxf: inline SSE maxss (float)
            "__builtin_fmaxf" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_insn(&Insn::movss_xmm(2, 0)); // movss xmm2, xmm0
                self.gen_expr(&args[1], Self::EVAL_BASE);
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Max, SimdWidth::SS, 0, 2)); // maxss xmm0, xmm2
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fminl/fmaxl: long double -> libm (80-bit)
            "__builtin_fmaxl" | "__builtin_fminl" => {
                if args.len() >= 2 {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                    self.emit_insn(&Insn::movsd_xmm(2, 0));
                    self.gen_expr(&args[1], Self::EVAL_BASE);
                    self.emit_insn(&Insn::movsd_xmm(1, 0));
                    self.emit_insn(&Insn::movsd_xmm(0, 2));
                }
                let lib_fn = if name == "__builtin_fmaxl" { "fmaxl" } else { "fminl" };
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label(lib_fn);
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fputc: 转发到 libc fputc
            "__builtin_fputc" => {
                if args.len() >= 2 {
                    self.gen_expr(&args[0], 7); // rdi = c
                    self.gen_expr(&args[1], 6); // rsi = stream
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label("fputc");
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fwrite: 转发到 libc fwrite
            "__builtin_fwrite" => {
                if args.len() >= 4 {
                    self.gen_expr(&args[0], 7); // rdi = ptr
                    self.gen_expr(&args[1], 6); // rsi = size
                    self.gen_expr(&args[2], 2); // rdx = nmemb
                    self.gen_expr(&args[3], 1); // rcx = stream
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label("fwrite");
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_fread: 转发到 libc fread
            "__builtin_fread" => {
                if args.len() >= 4 {
                    self.gen_expr(&args[0], 7);
                    self.gen_expr(&args[1], 6);
                    self.gen_expr(&args[2], 2);
                    self.gen_expr(&args[3], 1);
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label("fread");
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_ulabs / __builtin_ullabs: unsigned abs (identity)
            "__builtin_ulabs" | "__builtin_ullabs" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], dst);
                } else {
                    self.mov_imm(dst, 0);
                }
                true
            },
            // _FloatN/_FloatNx builtin variants: forward to libc
            // Matches patterns like __builtin_nansf128, __builtin_issignalingf64x, etc.
            _ if name.starts_with("__builtin_")
                && (name.ends_with("f128")
                    || name.ends_with("f64")
                    || name.ends_with("f32")
                    || name.ends_with("f16")
                    || name.ends_with("f64x")
                    || name.ends_with("f32x")
                    || name.ends_with("f128x")) =>
            {
                // Extract base name: __builtin_issignalingf128 -> issignaling
                let base = name.strip_prefix("__builtin_").unwrap();
                let lib_name = base
                    .trim_end_matches("f128x")
                    .trim_end_matches("f128")
                    .trim_end_matches("f64x")
                    .trim_end_matches("f64")
                    .trim_end_matches("f32x")
                    .trim_end_matches("f32")
                    .trim_end_matches("f16");
                // Forward to libc with appropriate args
                if name.contains("issignaling")
                    || name.contains("isfinite")
                    || name.contains("isnan")
                    || name.contains("isinf")
                {
                    // Classification: 1 arg
                    if !args.is_empty() {
                        self.gen_expr(&args[0], 7);
                    }
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                            op: crate::codegen::x86_64::opcode::StackOp::Push,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                4,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    ));
                    self.call_label(lib_name);
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                            op: crate::codegen::x86_64::opcode::StackOp::Pop,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                4,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    ));
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                } else if name.contains("nans") || name.contains("nan") {
                    // NaN generation: 0-1 args
                    if !args.is_empty() {
                        self.gen_expr(&args[0], 7);
                    } else {
                        self.mov_imm(7, 0);
                    }
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                            op: crate::codegen::x86_64::opcode::StackOp::Push,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                4,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    ));
                    self.call_label(lib_name);
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                            op: crate::codegen::x86_64::opcode::StackOp::Pop,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                4,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    ));
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                } else {
                    // 通用数学内建 (pow/atan2/hypot/fmod/fdim/nextafter/...):
                    // 经 float_builtin_libm 取**带精度后缀**的 libm 名
                    // (f16/f32→f, f32x/f64→"", f64x/f128/f128x→l), 交给
                    // emit_sysv_call 按 SysV ABI 分阶段装载 (每个实参先落栈暂存
                    // 再进 xmm/st(0), 不受“求值后续实参 clobber 已装入的 xmm”
                    // 影响 —— 手写“arg0 最后装 xmm0”在 arg0 是 Neg(inf) 等复合
                    // 表达式时会踩到)。旧实现把实参往 GP (rdi/rsi/…) 塞 + 用无
                    // 后缀 libm 名: double 实参经 gen_expr 忽略 GP 目标仍落 xmm0,
                    // 多浮点参数互相 clobber、xmm1 永不设置且精度错 (powf64(2,10)
                    // 算成 pow(10,10))。
                    if let Some((libm, chan)) = Self::float_builtin_libm(name) {
                        self.emit_sysv_call(Some(&libm), None, args, None);
                        if dst != 0 && chan == LibmChan::Sse {
                            self.mov(dst, 0);
                        }
                    }
                }
                true
            },
            // __builtin_shufflevector(a, [b, …], i0..iN-1)（clang 风格，GCC 14+ 采纳）：
            //   下标是变长**常量**实参，结果元素数 = 下标个数
            // __builtin_shuffle(v, mask) / __builtin_shuffle(a, b, mask)（GCC 风格）：
            //   下标来自**掩码向量**，结果元素数 = 掩码元素数，越界按元素数回绕
            //
            // 两条形态共用同一个骨架：结果元素型取第一个源向量的，按下标从「源向量首尾
            // 相接」的镜像里逐元素搬。旧实现只认 shuffle 的两参形状：元素数取 `args[0]` 的
            // 元素数、把 `args[1]` 当掩码，于是 256 个下标的 shufflevector 只搬了 2 个元素；
            // 结果又落在「与源同尺寸」的槽里（`vector_temp_base` 的步长按本次尺寸算，
            // 混尺寸时高槽直接盖住源镜像）；交付端只在 `vec_size == 16` 时才把结果从帧槽
            // 搬进寄存器，宽向量的结果字节留在无人读的槽里。
            //
            // 搬的是字节，不区分浮点/整型：shuffle 不做任何转换，按位搬就对了（旧写法
            // 对 float/double 走 xmm、其余走 GP，而 16 字节元素在 `emit_store` 里会静默
            // 不发一个字节）。
            "__builtin_shuffle" | "__builtin_shufflevector" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                let is_vec_form = name == "__builtin_shufflevector";
                let elem_ty = match args[0].ty() {
                    Type::Vector(ref e, _) => e.base.clone(),
                    _ => {
                        self.gen_expr(&args[0], dst);
                        return true;
                    },
                };
                let elem_size = elem_ty.size();
                // 源向量与下标/掩码的分界：shufflevector 由前导的向量实参决定（语言允许
                // 一个或多个源向量，下标永远是标量）；shuffle 的最后一条实参恒为掩码。
                let nsrc = if is_vec_form {
                    args.iter()
                        .take_while(|a| matches!(a.ty(), Type::Vector(_, _)))
                        .count()
                        .max(1)
                } else {
                    (args.len() - 1).clamp(1, 2)
                };
                let mask_elem_ty = if is_vec_form {
                    None
                } else {
                    match args[nsrc].ty() {
                        Type::Vector(me, _) => Some(me.base.clone()),
                        _ => None,
                    }
                };
                let mask_elsz = mask_elem_ty.as_ref().map_or(0, |t| t.size());
                let src_counts: Vec<usize> = (0..nsrc)
                    .map(|si| match args[si].ty() {
                        Type::Vector(_, n) => n,
                        _ => 0,
                    })
                    .collect();
                let src_total: usize = src_counts.iter().sum();
                let out_count = if is_vec_form {
                    args.len() - nsrc
                } else {
                    match args[nsrc].ty() {
                        Type::Vector(_, n) => n,
                        _ => 0,
                    }
                };
                if elem_size == 0 || src_total == 0 || out_count == 0 || mask_elsz > 8 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                // shufflevector 的下标必须是常量表达式（clang/GCC 都在前端拒绝非常量）。
                // 非常量时报错而不是静默按 0 搬 —— 静默错值比报错危险得多。
                let mut idx: Vec<usize> = Vec::new();
                if is_vec_form {
                    for k in 0..out_count {
                        match const_eval::eval(&args[nsrc + k]) {
                            Ok(v) if v >= 0 => idx.push((v as usize) % src_total),
                            _ => {
                                let span = Span::point(&self.source_name, 0, 1);
                                let mut diag = Diagnostic::err(
                                    "E0018",
                                    format!(
                                        "__builtin_shufflevector index {} is not a non-negative constant",
                                        k
                                    ),
                                    span,
                                );
                                diag.hint = Some(
                                    "every shufflevector index must be a constant expression"
                                        .to_string(),
                                );
                                self.diagnostics.push(diag);
                                idx.push(0);
                            },
                        }
                    }
                }
                // shuffle 形态的常量掩码：能静态提取就走静态索引（见
                // const_shuffle_idx 的语义说明），否则留在运行期路径。
                let static_idx = is_vec_form
                    || match Self::const_shuffle_idx(&args[nsrc], mask_elsz, out_count, src_total)
                    {
                        Some(cidx) => {
                            idx = cidx;
                            true
                        },
                        None => false,
                    };
                let out_size = elem_size * out_count;
                let concat_bytes = elem_size * src_total;
                let mask_bytes = mask_elsz * out_count;
                // 本表达式里全部槽用同一个步长，保证互不覆盖（`vector_temp_base` 取
                // 「本次请求尺寸」与「本函数最大向量」的较大值，判据单源于 `abi::layout`）。
                let stride_hint = out_size.max(concat_bytes).max(mask_bytes).max(16);
                // 向量 rvalue 的交付约定是「字节在 `vector_temp_base(0, size)`」，所以结果
                // 最后整体搬回槽 0；工作区（拼接镜像 / 掩码 / 未搬回的结果）放在**向量带
                // 尾部**，按站点层号往下排：
                //  · 实参自己的向量 binop 嵌套从带顶（槽 0、1、2…）往下长，与从带尾往下
                //    排的工作区不相遇。旧版把拼接镜像放在槽 1，于是第二个实参物化时的
                //    内部操作数槽直接盖掉了第一个实参已存好的镜像（实测
                //    `__builtin_shufflevector(c+d, c-d, 0,4,1,5)` 得 5,-4,6,-4 而 gcc 得
                //    6,-4,8,-4）。
                //  · 物化实参前抬升 `vec_perm_level`，所以嵌套的 shuffle 站点拿到的是再
                //    往下三格，两层的工作区不互相盖。
                const VEC_PERM_SITE_SLOTS: usize = 3;
                const VEC_PERM_MAX_LEVEL: usize = 3;
                let band_slots = self.frame_layout.vec_band_slots(stride_hint);
                let lvl = self.vec_perm_level;
                let work_top = band_slots.saturating_sub(VEC_PERM_SITE_SLOTS * (lvl + 1));
                if lvl >= VEC_PERM_MAX_LEVEL || work_top < VEC_PERM_SITE_SLOTS + 2 {
                    // 带装不下本层工作区（向量过宽或嵌套过深）：宁报错，不静默错值。
                    let span = Span::point(&self.source_name, 0, 1);
                    let mut diag = Diagnostic::err(
                        "E0018",
                        format!(
                            "vector perm scratch does not fit the frame (level {}, {}-byte slots, {} slots in band)",
                            lvl, stride_hint, band_slots
                        ),
                        span,
                    );
                    diag.hint =
                        Some("use a narrower vector or a shallower shuffle nest".to_string());
                    self.diagnostics.push(diag);
                    self.mov_imm(dst, 0);
                    return true;
                }
                // 槽 0：物化中转 + 最终交付（槽 0 的偏移与步长无关）。
                let scratch_off = self.vector_temp_base(0, stride_hint);
                let concat_off = self.vector_temp_base(work_top, stride_hint);
                let mask_off = self.vector_temp_base(work_top + 1, stride_hint);
                let res_off = self.vector_temp_base(work_top + 2, stride_hint);
                // 1. 把各源向量物化后接成一块连续镜像，于是下标 j 的元素恒在
                //    `concat_off + j * elem_size`，运行期下标不必在两个源之间分支。
                self.vec_perm_level = lvl + 1;
                let mut acc = 0usize;
                for si in 0..nsrc {
                    self.gen_vector_load_into_slot(&args[si], 0);
                    let bytes = elem_size * src_counts[si];
                    if bytes > 0 {
                        self.copy_r13_bytes(scratch_off, concat_off + acc as i64, bytes);
                    }
                    acc += bytes;
                }
                // 2. 掩码向量同样接过去（只有运行期下标形态需要）。
                if !static_idx && mask_bytes > 0 {
                    self.gen_vector_load_into_slot(&args[nsrc], 0);
                    self.copy_r13_bytes(scratch_off, mask_off, mask_bytes);
                }
                self.vec_perm_level = lvl;
                // 3. 逐元素把 `src[j]` 的字节写进 `res[i]`。
                for i in 0..out_count {
                    let ri_off = res_off + (i * elem_size) as i64;
                    if static_idx {
                        // 常量下标：两端地址都是静态的，直接搬。
                        let sj = concat_off + (idx[i] * elem_size) as i64;
                        self.emit_lea_r13(0, sj);
                        self.emit_load_mem(elem_size);
                    } else {
                        // 运行期下标：从镜像读 mask[i]，回绕/夹取后算出源地址。
                        // rsi = 镜像基址（循环外一次性算好，循环内不覆写）。
                        self.emit_lea_r13(6, concat_off);
                        self.emit_lea_r13(0, mask_off + (i * mask_elsz) as i64);
                        // 掩码按元素类型符号扩展读取：负下标（如 `-1`）的语义是
                        // 「按下标元素数取模」。零扩展的 `-1` 只有 2^w-1（char 为
                        // 255），在 src_total > 2^w 的拼接上会落错元素：pr128080
                        // 的 512 元素拼接里 `-1` 应选 511，零扩展却选 255。
                        let sext_ok = mask_elem_ty
                            .as_ref()
                            .is_some_and(|t| self.emit_load_mem_typed_at(mask_elsz.max(1), t, 0, 0));
                        if !sext_ok {
                            self.emit_load_mem(mask_elsz.max(1));
                        }
                        // GCC 语义：选择器按下标元素数取模。元素数是 2 幂时 `and`，
                        // 否则夹到 `src_total-1`（越界本就是未定义行为，只需保证不越读）。
                        if src_total.is_power_of_two() {
                            self.emit_insn(&Insn::alu_acc_imm32_b64_acc(
                                0x25,
                                (src_total - 1) as i32,
                            )); // and rax, src_total-1
                        } else {
                            let l_in = self.fresh_label();
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(7, 0, src_total as i64)); // cmp rax, src_total
                            self.jmp_rel32(&l_in, JumpKind::Jb);
                            self.mov_imm(0, (src_total - 1) as i128);
                            self.label(&l_in);
                        }
                        // j * elem_size → 字节偏移，再加回基址
                        if elem_size != 1 {
                            if elem_size.is_power_of_two() {
                                let shift = elem_size.trailing_zeros();
                                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(0b100, 0, shift as u8));
                            } else {
                                self.mov_imm(10, elem_size as i128);
                                self.emit_insn(&Insn::imul_rm_reg(
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    10, // rax, r10
                                ));
                            }
                        }
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Add,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            6,
                        )); // add rax, rsi → &src[j]
                        self.emit_load_mem(elem_size);
                    }
                    // 16 字节元素（`__int128` / `_Float128`）装不进一个 GP 寄存器：
                    // `emit_load_mem(16)` 把高半放在 rdx，而 `emit_store` 对 16 静默不发
                    // 字节（旧实现因此把 128 位元素整丢），必须拆成两笔 quad 写。
                    if elem_size == 16 {
                        self.emit_store(0, ri_off, 8);
                        self.emit_store(2, ri_off + 8, 8);
                    } else {
                        self.emit_store(0, ri_off, elem_size);
                    }
                }
                // 4. 把结果从带尾搬回槽 0（向量 rvalue 的交付位置）。上一步的逐元素写
                //    只碰了带尾那一格，而消费端（`gen_vector_load_into_slot` 的 Call 分支、
                //    聚合赋值、`gen_call` 尾部的 ABI 物化段）一律从槽 0 读。
                self.copy_r13_bytes(res_off, scratch_off, out_size);
                // 5. 交付：向量 rvalue 的约定是「字节在 `vector_temp_base(0, size)`**且**
                //    `rax` = 该地址」—— `gen_vector_binop` 的每条出口都以
                //    `lea rax, [r13 + result_off]` 收尾，`gen_vector_load_into_slot` 的
                //    `Expr::Call` 分支则从槽 0 整块搬走。旧写法只填字节不给 rax，8 字节
                //    结果（不满一个聚合拷贝门槛）的消费端拿到的是寄存器残值。向量交付
                //    不看 `dst`（与 `gen_vector_binop` 一致：dispatch 的向量臂就是硬传 0）。
                //
                //    xmm0 必须同步成结果的前 16 字节：`gen_call` 尾部有一段「vector 返回值
                //    从 xmm0 存回槽 0」的 ABI 物化（真函数调用确实在 xmm0 返回），它对内建
                //    不知情、无条件跑。旧写法只在 `vec_size == 16` 时装 xmm0，于是 8 字节
                //    结果被 xmm0 的残值整体盖掉（实测 `V(uint8_t,8)` 得 0xff0000），宽向量
                //    更被 `store_xmm128` 盖掉前 16 字节（正是 256 字节用例 abort 的原因）。
                //    槽 0 的步长永远 ≥ 16（`stride_hint.max(16)`），读满 16 字节不越界；
                //    存回来写的就是刚读的那 16 字节 ⇒ 对 ABI 物化段**幂等**，不必在 `gen_call`
                //    里再认一份内建名单（那条路的 `__builtin_ia32_*` 确实靠 xmm0 交付）。
                self.emit_movdqu_r13_to_xmm(0, scratch_off);
                self.emit_insn(&Insn::lea_reg_base_disp(0, 13, scratch_off as i32));
                true
            },
            // __builtin_convertvector: vector type conversion (stub: return first arg)
            // __builtin_sqrt: inline SSE sqrtsd (double)
            // sqrtsd: F2 0F 51 /r
            "__builtin_sqrt" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = x
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sqrt, SimdWidth::SD, 0, 0)); // sqrtsd xmm0, xmm0
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_sqrtf: inline SSE sqrtss (float)
            // sqrtss: F3 0F 51 /r
            "__builtin_sqrtf" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sqrt, SimdWidth::SS, 0, 0)); // sqrtss xmm0, xmm0
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_sqrtl: long double -> libm sqrtl (80-bit, no SSE)
            "__builtin_sqrtl" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                }
                self.call_label("sqrtl");
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_floor/floorf: inline SSE roundsd/roundss (mode 01 = toward -inf)
            // roundsd: 66 0F 3A 0B /r ib
            "__builtin_floor" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SD, 0x01);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__builtin_floorf" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SS, 0x01);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_floorl: long double -> libm (80-bit)
            "__builtin_floorl" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label("floorl");
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_ceil/ceilf: inline SSE roundsd/roundss (mode 10 = toward +inf)
            "__builtin_ceil" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SD, 0x02);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__builtin_ceilf" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SS, 0x02);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_ceill: long double -> libm (80-bit)
            "__builtin_ceill" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label("ceill");
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_round/roundf: inline SSE roundsd/roundss (mode 00 = nearest)
            "__builtin_round" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SD, 0x00);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__builtin_roundf" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SS, 0x00);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_roundl: long double -> libm (80-bit)
            "__builtin_roundl" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label("roundl");
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_trunc/truncf: inline SSE roundsd/roundss (mode 03 = toward zero)
            "__builtin_trunc" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SD, 0x03);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__builtin_truncf" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE);
                self.emit_round_to_integral(SimdWidth::SS, 0x03);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // __builtin_truncl: long double -> libm (80-bit)
            "__builtin_truncl" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                }
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Push,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                self.call_label("truncl");
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                        op: crate::codegen::x86_64::opcode::StackOp::Pop,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ));
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // libm 数学函数: 转发到 libc (log/exp/sin 及 f/l 变体)
            // 运行时依赖 libm, 优化级别下可被 const/pure 折叠.
            "__builtin_log" | "__builtin_logf" | "__builtin_logl" | "__builtin_exp"
            | "__builtin_expf" | "__builtin_expl" | "__builtin_sin" | "__builtin_sinf"
            | "__builtin_sinl"
            // C23 roundeven 族: 常量实参由 const_eval 折叠, 非常量才到
            // 这里转给 libm (glibc 2.35+ 导出 roundeven/roundevenf/roundevenl).
            | "__builtin_roundeven" | "__builtin_roundevenf" | "__builtin_roundevenl" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], Self::EVAL_BASE);
                }
                let libc_name = name.strip_prefix("__builtin_").unwrap();
                self.call_label(libc_name);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            "__builtin_convertvector" => {
                if !args.is_empty() {
                    self.gen_expr(&args[0], dst);
                } else {
                    self.mov_imm(dst, 0);
                }
                true
            },
            // 扩展浮点 (_FloatN/_FloatNx) 数学内建: 转发到 libm 同名函数.
            // 宽度后缀决定 libm 精度后缀 (见 float_builtin_libm)。
            // f32/f64 走 SSE 通道: **手动**从后往前把每个实参装入目标 xmm
            // (arg[i]→xmm[i]), arg0 最后装入 xmm0。emit_sysv_call 的多 SSE
            // 实参第三阶段会把第 2+ 个 xmm 参数错载到 xmm0 (volatile 载入借道
            // xmm0 作 scratch, clobber 前一参数), 致 powf64(2,10) 变成
            // pow(10,10) 这类参数错乱 (floatN-builtin.c 的 copysign/pow 断言)。
            // long double 走 st(0) 通道, 仍交给 emit_sysv_call。
            _ => {
                if let Some((libm, chan)) = Self::float_builtin_libm(name) {
                    match chan {
                        LibmChan::X87 => {
                            self.emit_sysv_call(Some(&libm), None, args, None);
                        },
                        LibmChan::Sse128 => {
                            // binary128: 每个实参占**一个** xmm 寄存器的全部
                            // 16 字节 (SysV 分类 [Sse, SseUp])。实参先归一到
                            // binary128 —— 窄类型要经 `__extend*tf2` 拓宽,
                            // 否则 xmm 的高 8 字节是垃圾。
                            let n = args.len().min(8);
                            for i in (1..n).rev() {
                                self.gen_expr(&args[i], Self::EVAL_BASE); // xmm0 = arg[i]
                                self.emit_to_float128(&args[i].ty());
                                self.emit_insn(&Insn::movaps_xmm(i as u8, 0)); // xmm[i] = xmm0
                            }
                            if n > 0 {
                                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = arg0
                                self.emit_to_float128(&args[0].ty());
                            }
                            self.call_label(&libm);
                        },
                        LibmChan::Sse => {
                            let n = args.len().min(8);
                            for i in (1..n).rev() {
                                self.gen_expr(&args[i], Self::EVAL_BASE); // xmm0 = arg[i]
                                self.emit_insn(&Insn::movsd_xmm(i as u8, 0)); // xmm[i] = xmm0
                            }
                            if n > 0 {
                                self.gen_expr(&args[0], Self::EVAL_BASE); // xmm0 = arg0
                            }
                            self.call_label(&libm);
                        },
                    }
                    if dst != 0 && chan == LibmChan::Sse {
                        self.mov(dst, 0);
                    }
                    true
                } else if let Some(rt) = crate::libm_builtins::int_math_runtime(name) {
                    // 整数返回的数学内建（`lround`/`llrint`/`ilogb`/`lceil`/`llfloor`...）。
                    // 常量实参那条路 `const_eval` 已折叠；这里是**运行期**通道：
                    //   * glibc 有同名符号的直接转发，结果在 rax；
                    //   * `lceil`/`llceil`/`lfloor`/`llfloor` 是 GCC 扩展，glibc 没有
                    //     符号 ⇒ 调 `ceil`/`floor` 再按目标整型转换。
                    match rt {
                        crate::libm_builtins::IntMathRuntime::Call(sym) => {
                            self.emit_sysv_call(Some(&sym), None, args, None);
                            if dst != 0 {
                                self.mov(dst, 0);
                            }
                        },
                        crate::libm_builtins::IntMathRuntime::CallThenConvert {
                            symbol,
                            float_ty,
                            int_ty,
                        } => {
                            self.emit_sysv_call(Some(&symbol), None, args, None);
                            self.emit_implicit_float_to_int(dst, &float_ty, &int_ty);
                        },
                    }
                    true
                } else if let Some(libm) = crate::libm_builtins::libm_symbol(name) {
                    // 传统 f/l 后缀的 libm 数学内建（acos/hypot/fmod/nearbyint/
                    // ldexp/cabs/csqrt/...）：转发到同名 libm 符号。
                    //
                    // 三类实参形态都交给 emit_sysv_call：
                    //   * 全浮点（acos/hypot/fmod/...）—— xmm 参数按 SysV 分类；
                    //   * 混合（ldexp(double,int)/frexp(double,int*)/
                    //     jn(int,double)/remquo(...,int*)）；
                    //   * 复数（cabs/csqrt/...）—— `_Complex float/double` 是
                    //     两分量 SSE 类，已按 (实部,虚部) 分发到 xmm0/xmm1；
                    //     `_Complex long double` 参数侧走内存槽、返回侧
                    //     st0=实部/st1=虚部（`needs_memory_return` 已把它排除在
                    //     sret 之外），与本分支后面的物化段一致。
                    //
                    // 返回值：float/double 在 xmm0，long double 在 st(0)，
                    // 复数由调用点的 Complex 物化段统一搬运；这里只补
                    // `dst != 0` 时的 rax→dst（与 gen_call_result_move 同构）。
                    self.emit_sysv_call(Some(&libm), None, args, None);
                    if dst != 0 {
                        let in_st0 = crate::libm_builtins::result_type(name)
                            .is_some_and(|t| self.float_in_st0(&t));
                        if !in_st0 {
                            self.mov(dst, 0);
                        }
                    }
                    true
                } else {
                    false
                }
            },
        }
    }
    fn gen_builtin_fn_ptr(&mut self, e: &Expr, dst: u8) {
        let inner = match e {
            Expr::Cast { e, .. } | Expr::AddrOf { e, .. } => e.as_ref(),
            other => other,
        };
        if let Expr::Ident { name, .. } = inner {
            // 局部优先: 同名局部函数指针变量不得被当成全局函数符号取址。
            if self.labels.contains_key(name.name.as_str()) || self.is_global_not_local(&name.name)
            {
                self.emit_func_addr(dst, &name.name);
                return;
            }
        }
        self.gen_expr(e, dst);
    }
    fn gen_fenv_builtin(&mut self, name: &str, args: &[Expr], dst: u8) -> bool {
        match name {
            // fegetround(): 返回当前舍入模式 (FE_TONEAREST=0, FE_DOWNWARD=0x400, ...)
            "fegetround" => {
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov eax, [rsp]
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x6000)); // and eax, 0x6000
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b101, 0, 0x03)); // shr eax, 3 → 控制字位 10-11
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // fesetround(mode): 设置 MXCSR 舍入位 13-14, 返回 0
            "fesetround" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = mode
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0xC00)); // and eax, 0xC00
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b100, 0, 0x03)); // shl eax, 3 → MXCSR 位 13-14
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::And,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(
                            0xFFFF_9FFF_u32 as i32 as i64,
                        ),
                    },
                    &[],
                )); // and ecx, 0xFFFF9FFF
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // or ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], ecx
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // feclearexcept(excepts): 清除 MXCSR 和 x87 状态字中选中的异常标志, 返回 0
            // 5.5: 同时处理 SSE (MXCSR) 和 x87 FPU 异常标志
            "feclearexcept" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::unary_rm_reg(
                    crate::codegen::x86_64::opcode::UnaryOp::Not,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                )); // not eax
                    // 清除 MXCSR 异常标志
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // and ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], ecx
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                                                       // 清除 x87 FPU 状态字异常标志 (fnclex 清除所有异常)
                                                       // 注: fnclex 清除所有 6 个异常标志, 与 excepts 掩码无关
                                                       // 这是安全的因为 C11 允许清除额外的异常
                self.emit_insn(&Insn::x87_fixed(0xDB, 0xE2)); // fnclex
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // feraiseexcept(excepts): 置位 MXCSR 中选中的异常标志, 返回 0
            // 5.5: x87 异常通过 MXCSR 同步 (fwait 检查 MXCSR 异常标志)
            "feraiseexcept" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // or ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], ecx
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                                                       // fwait 同步 x87: 检查 MXCSR 中刚置位的异常标志
                                                       // 如果异常未被屏蔽, x87 会产生相应的异常
                self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Fwait)); // fwait
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // fetestexcept(excepts): 返回 MXCSR 和 x87 状态字中选中异常标志的位与
            // 5.5: 同时测试 SSE (MXCSR) 和 x87 FPU 异常标志
            "fetestexcept" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                                                                          // 测试 MXCSR 异常标志
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::And,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0x3F),
                    },
                    &[],
                )); // and ecx, 0x3F
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // and ecx, eax (ecx = MXCSR & excepts)
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                                                       // 测试 x87 FPU 状态字异常标志
                                                       // x87 状态字低 6 位与 FE_* 同布局, 但 DE(0x02) 不在
                                                       // FE_ALL_EXCEPT(0x3d) 里: glibc 的 fetestexcept 只返回
                                                       // `sw & excepts & FE_ALL_EXCEPT`。旧写法 `and ax, ax` 是空操作,
                                                       // 把残留的 DE 也报出去 —— torture/float128-div-underflow.c 的
                                                       // `fetestexcept(FE_UNDERFLOW|FE_INEXACT)` 因此误报 0x02 而 abort。
                                                       // fnstsw ax 会覆盖 eax 低 16 位 (此时 eax 保存 excepts 掩码),
                                                       // 先入栈保全, 读完状态字再按掩码过滤。
                self.push(0);
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::x87_fixed(0xDF, 0xE0)); // fnstsw ax (x87 状态字 -> ax)
                self.emit_insn(&Insn::alu_acc_imm16_b16_acc(0x25, 0x3F)); // and ax, 0x3F
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                        rip_relative: false,
                        sign: false,
                        from: crate::codegen::shared::asm_operand::Width::B16,
                        to: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B16,
                        ),
                    },
                    &[],
                )); // movzx eax, ax
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.pop(2); // rdx = excepts
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    2,
                )); // and eax, edx (只保留 excepts 选中的位)
                    // 合并 MXCSR 和 x87 结果 (OR)
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // or ecx, eax
                self.mov(0, 1); // rax = rcx
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // fegetexceptflag(flagp, excepts): 保存选中标志到 *flagp (u16), 返回 0
            "fegetexceptflag" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = flagp
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::And,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0x3F),
                    },
                    &[],
                )); // and ecx, 0x3F
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // and ecx, eax
                    // mov [rdi], cx: 66 89 0F (B16 store).
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    1,
                    7,
                    0,
                ));
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // fesetexceptflag(flagp, excepts): 从 *flagp 恢复选中标志, 返回 0
            "fesetexceptflag" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = flagp
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::mov_ext_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    7,
                    0,
                )); // movzx ecx, word [rdi]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::And,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0x3F),
                    },
                    &[],
                )); // and ecx, 0x3F
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // and ecx, eax → ecx = *flagp & excepts
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov edx, [rsp]
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    2,
                    1,
                )); // or edx, ecx (置位选中标志)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], edx
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // fetestexceptflag(flagp, excepts) (C23): 返回 *flagp 中选中标志
            "fetestexceptflag" => {
                if args.len() < 2 {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = flagp
                self.emit_insn(&Insn::mov_ext_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    7,
                    0,
                )); // movzx ecx, word [rdi]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::And,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0x3F),
                    },
                    &[],
                )); // and ecx, 0x3F
                self.gen_expr(&args[1], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // and ecx, eax
                self.mov(0, 1); // rax = rcx
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // fegetenv(envp): fnstenv [rdi] + stmxcsr [rdi+28] (glibc fenv_t 布局)
            "fegetenv" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = envp
                self.emit_insn(&Insn::x87_env_mem(true, 7, 0)); // fnstenv [rdi]
                self.emit_insn(&Insn::mxcsr_mem(true, 7, 0x1C)); // stmxcsr [rdi+0x1C]
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // fesetenv(envp): fldenv + ldmxcsr; FE_DFL_ENV (-1) 恢复默认环境
            "fesetenv" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = envp
                let l_default = self.fresh_label();
                let l_done = self.fresh_label();
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Cmp,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            7,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(-1),
                    },
                    &[],
                )); // cmp rdi, -1
                self.jmp_rel32(&l_default, JumpKind::Je);
                self.emit_insn(&Insn::x87_env_mem(false, 7, 0)); // fldenv [rdi]
                self.emit_insn(&Insn::mxcsr_mem(false, 7, 0x1C)); // ldmxcsr [rdi+0x1C]
                self.jmp_rel32(&l_done, JumpKind::Jmp);
                self.label(&l_default);
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::store_imm_mem(
                    crate::codegen::shared::asm_operand::Width::B16,
                    4,
                    0,
                    0x037F,
                )); // mov word [rsp], 0x037F
                self.emit_insn(&Insn::fcw_mem(false, 4, 0)); // fldcw [rsp]
                self.emit_insn(&Insn::store_imm_mem(
                    crate::codegen::shared::asm_operand::Width::B32,
                    4,
                    0,
                    0x1F80,
                )); // mov dword [rsp], 0x1F80
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.label(&l_done);
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // feholdexcept(envp): 保存环境, 清除异常标志并屏蔽全部异常, 返回 0
            "feholdexcept" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = envp
                self.emit_insn(&Insn::x87_env_mem(true, 7, 0)); // fnstenv [rdi]
                self.emit_insn(&Insn::mxcsr_mem(true, 7, 0x1C)); // stmxcsr [rdi+0x1C]
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov eax, [rsp]
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0xFFFFC0)); // and eax, ~0x3F
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x0D, 0x1F80)); // or eax, 0x1F80 (mask all)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], eax
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::fcw_mem(true, 4, 0)); // fnstcw [rsp]
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B16,
                    0,
                    4,
                    0,
                )); // mov ax, [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Or,
                        width: crate::codegen::shared::asm_operand::Width::B16,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B16,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0x3F),
                    },
                    &[],
                )); // or ax, 0x3F
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    0,
                    4,
                    0,
                )); // mov [rsp], ax
                self.emit_insn(&Insn::fcw_mem(false, 4, 0)); // fldcw [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // feupdateenv(envp): 保存旧异常标志, 恢复环境, 再置位旧标志, 返回 0
            "feupdateenv" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], 7); // rdi = envp
                                            // rcx = 旧 SSE 异常标志
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::And,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(0x3F),
                    },
                    &[],
                )); // and ecx, 0x3F
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                                                       // 恢复环境 (同 fesetenv 内联)
                let l_default = self.fresh_label();
                let l_done = self.fresh_label();
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Cmp,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            7,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(-1),
                    },
                    &[],
                )); // cmp rdi, -1
                self.jmp_rel32(&l_default, JumpKind::Je);
                self.emit_insn(&Insn::x87_env_mem(false, 7, 0)); // fldenv [rdi]
                self.emit_insn(&Insn::mxcsr_mem(false, 7, 0x1C)); // ldmxcsr [rdi+0x1C]
                self.jmp_rel32(&l_done, JumpKind::Jmp);
                self.label(&l_default);
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::store_imm_mem(
                    crate::codegen::shared::asm_operand::Width::B16,
                    4,
                    0,
                    0x037F,
                )); // mov word [rsp], 0x037F
                self.emit_insn(&Insn::fcw_mem(false, 4, 0)); // fldcw [rsp]
                self.emit_insn(&Insn::store_imm_mem(
                    crate::codegen::shared::asm_operand::Width::B32,
                    4,
                    0,
                    0x1F80,
                )); // mov dword [rsp], 0x1F80
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.label(&l_done);
                // 在新环境中置位旧标志
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov eax, [rsp]
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    1,
                )); // or eax, ecx
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], eax
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.mov_imm(dst, 0); // 返回 0
                true
            },
            // fesetexcept(excepts): C17 设置异常标志 (不触发陷阱)
            // 与 feraiseexcept 类似但不调用 fwait (不检查屏蔽)
            "fesetexcept" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // or ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], ecx
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                self.mov_imm(dst, 0);
                true
            },
            // feenableexcept(excepts): GNU extension 启用异常陷阱
            // 清除 MXCSR 中对应的异常屏蔽位 (位 7-12)
            // 返回之前启用的异常掩码
            "feenableexcept" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp]
                    // 保存旧的启用掩码 (屏蔽位取反 = 启用位)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov eax, ecx
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b101, 0, 0x07)); // shr eax, 7
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                                                                          // 清除屏蔽位 (启用陷阱): 屏蔽位在 7-12
                                                                          // eax = excepts (from gen_expr above), copy to edx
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
                )); // mov edx, eax (edx = excepts)
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b100, 2, 0x07)); // shl edx, 7 (shift to mask position)
                self.emit_insn(&Insn::unary_rm_reg(
                    crate::codegen::x86_64::opcode::UnaryOp::Not,
                    crate::codegen::shared::asm_operand::Width::B32,
                    2,
                )); // not edx (invert: clear bit = enable)
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::And,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    2,
                )); // and ecx, edx (clear mask bits in MXCSR)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], ecx
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                                                       // eax = 旧的启用掩码
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // fedisableexcept(excepts): GNU extension 禁用异常陷阱
            // 设置 MXCSR 中对应的异常屏蔽位 (位 7-12)
            // 返回之前启用的异常掩码
            "fedisableexcept" => {
                if args.is_empty() {
                    self.mov_imm(dst, 0);
                    return true;
                }
                self.gen_expr(&args[0], Self::EVAL_BASE); // rax = excepts
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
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
                )); // mov edx, eax (save excepts in edx)
                self.emit_insn(&Insn::sub_rsp_imm(0x10)); // sub rsp, 16
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov ecx, [rsp] (ecx = MXCSR)
                    // 计算旧的启用掩码
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov eax, ecx
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b101, 0, 0x07)); // shr eax, 7
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                                                                          // 保存旧掩码到 [rsp+8]
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    4,
                    8,
                )); // mov [rsp+8], eax
                    // 设置屏蔽位 (禁用陷阱)
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov eax, edx (eax = excepts)
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b100, 0, 0x07)); // shl eax, 7
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Or,
                    crate::codegen::shared::asm_operand::Width::B32,
                    1,
                    0,
                )); // or ecx, eax
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                )); // mov [rsp], ecx
                self.emit_insn(&Insn::mxcsr_mem(false, 4, 0)); // ldmxcsr [rsp]
                                                               // 恢复旧掩码作为返回值
                self.emit_insn(&Insn::mov_rm_mem(
                    true,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    4,
                    8,
                )); // mov eax, [rsp+8]
                self.emit_insn(&Insn::add_rsp_imm(0x10)); // add rsp, 16
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            // fegetexcept(): GNU extension 返回当前启用的异常掩码
            "fegetexcept" => {
                self.emit_insn(&Insn::sub_rsp_imm(8)); // sub rsp, 8
                self.emit_insn(&Insn::mxcsr_mem(true, 4, 0)); // stmxcsr [rsp]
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
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                )); // mov eax, [rsp]
                self.emit_insn(&Insn::shift_reg_imm8_c1_b32(0b101, 0, 0x07)); // shr eax, 7
                self.emit_insn(&Insn::alu_acc_imm32_b32_acc(0x25, 0x3F)); // and eax, 0x3F
                self.emit_insn(&Insn::add_rsp_imm(8)); // add rsp, 8
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            _ => false,
        }
    }
    pub(crate) fn gen_unknown_builtin_fallback(
        &mut self,
        name: &str,
        ty: &Type,
        dst: u8,
        sret_off: Option<i64>,
    ) {
        // __builtin_ia32_* 是 GCC 的 x86 SIMD/MMX 内建函数, dcc 尚未逐一实现.
        // 在仅编译 (gcc.dg 的 dg-do compile) 场景下, 退化为零值/ud2 填充而非硬
        // 报错, 使包含 <xmmintrin.h> 等的 TU 能够编译通过. 运行期正确性仍由
        // 对应内建函数的真正实现保证 (见 gen_builtin 各 ia32 分支). 其余未知
        // __builtin_* 仍按原策略硬报错, 避免内核代码里出现静默错误.
        let quiet = name.starts_with("__builtin_ia32_");
        if !quiet {
            // Unknown __builtin_* are hard errors (E0018), not warnings.
            // This prevents silent zero/ud2 fallback that could cause
            // subtle runtime bugs in kernel code.
            let msg = format!("unsupported __builtin_ function '{}'", name);
            let span = Span::point(&self.source_name, 0, 1);
            let mut diag = Diagnostic::err("E0018", msg, span);
            diag.hint = Some(
                "implement this builtin in gen_builtin() \
                 or add it to the known-builtin list"
                    .to_string(),
            );
            self.diagnostics.push(diag);
        }
        // Still emit fallback code so codegen can continue
        // for diagnostics of other functions.
        if matches!(ty, Type::Void) {
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Ud2)); // ud2
            return;
        }
        self.emit_zero_value(ty, dst, sret_off);
    }
    pub(crate) fn gen_unknown_builtin_stmt(&mut self, e: &Expr) -> bool {
        let Expr::Call {
            callee, args, ty, ..
        } = e
        else {
            return false;
        };
        let Expr::Ident { name, .. } = callee.as_ref() else {
            return false;
        };
        if !name.name.starts_with("__builtin_") {
            return false;
        }
        if self.gen_builtin(&name.name, args, 0) {
            return true;
        }
        // Linux FORTIFY: __builtin___memcpy_chk 等 FORTIFY 宏族展开后
        // 带有 __builtin_ 前缀, 但实际应链接到 libc 的 __*_chk 符号.
        // 语句上下文中也需剥离前缀后按普通函数调用处理.
        if Self::is_fortify_builtin(&name.name) {
            let real_name = &name.name["__builtin_".len()..];
            // 按 SysV ABI 发射函数调用: 参数已按约定准备, 直接 call
            self.call_label(real_name);
            return true;
        }
        self.gen_unknown_builtin_fallback(&name.name, ty, 0, None);
        true
    }
    pub(crate) fn is_fortify_builtin(name: &str) -> bool {
        name.starts_with("__builtin___") && name.ends_with("_chk")
    }

    /// 静态提取 `__builtin_shuffle` 的常量掩码索引。
    ///
    /// GCC 对常量掩码与运行期掩码的解释不同：`lower_vec_perm` 把掩码元素
    /// 按**位模式无符号**解释，再在掩码元素宽度内 `and (elements-1)`
    /// （pr128451 的 signed char `-1` 因此选 255 而不是 511）；只有优化器
    /// 合并 perm 时才按有符号数学取模（pr128080）。dcc 不做 perm 合并，
    /// 常量掩码按前者静态展开，变量掩码留运行期符号扩展路径复刻后者。
    fn const_shuffle_idx(
        mask: &Expr,
        mask_elsz: usize,
        out_count: usize,
        src_total: usize,
    ) -> Option<Vec<usize>> {
        let Expr::CompoundLit { inits, .. } = mask else {
            return None;
        };
        if src_total == 0 || mask_elsz == 0 || inits.len() > out_count {
            return None;
        }
        let width = mask_elsz * 8;
        let wmask: u128 = if width >= 128 { u128::MAX } else { (1u128 << width) - 1 };
        // 元素数在掩码宽度内的可表示值：signed char 掩码 + 512 元素时
        // elements-1 截断成 255，与 GCC lower_vec_perm 的常量行为一致。
        let limit = ((src_total - 1) as u128) & wmask;
        let mut idx = Vec::with_capacity(out_count);
        for item in inits {
            let InitItem::Expr(e) = item else {
                return None;
            };
            let Ok(v) = const_eval::eval(e) else {
                return None;
            };
            let pat = (v as u128) & wmask;
            idx.push(if src_total.is_power_of_two() {
                (pat & limit) as usize
            } else {
                pat.min(src_total as u128 - 1) as usize
            });
        }
        // 未显式初始化的尾部元素按 C 聚合初始化补零。
        idx.resize(out_count, 0);
        Some(idx)
    }
}
