// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::codegen::riscv64::codegen::{aggregate_size, is_aggregate, Riscv64Codegen};
use crate::ir::{ExprKind, ExprLiteral, TypedExpr, ValueType};

impl Riscv64Codegen {
    pub(crate) fn gen_call(&mut self, expr: &TypedExpr) {
        // M25: 识别 __builtin_va_start / __builtin_va_end / __builtin_va_copy
        // 内置函数, 不生成实际 jal 调用.
        let callee = match expr.children[0].kind {
            ExprKind::Local(ref n) => n.clone(),
            _ => "unknown".to_string(),
        };
        if callee == "__builtin_va_start" {
            if let Some(ap_expr) = expr.children.get(1) {
                if let ExprKind::Local(ref ap_name) = ap_expr.kind {
                    self.gen_va_start(ap_name);
                }
            }
            self.li_a0(0);
            return;
        }
        if callee == "__builtin_va_end" {
            self.li_a0(0);
            return;
        }
        if callee == "__builtin_va_copy" {
            if let (Some(dst), Some(src)) = (expr.children.get(1), expr.children.get(2)) {
                // 解析 dst 地址到 a0, 移动到 t0 (x5)
                let dst_is_ptr = matches!(dst.ty, ValueType::Pointer(_));
                if dst_is_ptr {
                    self.gen_expr(dst);
                } else {
                    self.gen_lvalue_addr(dst);
                }
                self.emit_mv(5, 10); // t0 = a0 = dst va_list 地址
                                     // 解析 src 地址到 a0, 移动到 t1 (x6)
                let src_is_ptr = matches!(src.ty, ValueType::Pointer(_));
                if src_is_ptr {
                    self.gen_expr(src);
                } else {
                    self.gen_lvalue_addr(src);
                }
                self.emit_mv(6, 10); // t1 = a0 = src va_list 地址
                                     // 24 字节结构体拷贝: 3 个 doubleword (寄存器间接寻址)
                                     // qword 1: gp_offset(4B) + fp_offset(4B)
                self.emit_ld(10, 6, 0); // ld a0, [t1]
                self.emit_sd(10, 5, 0); // sd a0, [t0]
                                        // qword 2: overflow_arg_area
                self.emit_ld(10, 6, 8); // ld a0, [t1+8]
                self.emit_sd(10, 5, 8); // sd a0, [t0+8]
                                        // qword 3: reg_save_area
                self.emit_ld(10, 6, 16); // ld a0, [t1+16]
                self.emit_sd(10, 5, 16); // sd a0, [t0+16]
            }
            self.li_a0(0);
            return;
        }
        // __atomic_* / __sync_* 内建函数特殊处理 (生成 RISC-V 原子指令)
        let args = &expr.children[1..];
        if (callee.starts_with("__atomic_") || callee.starts_with("__sync_"))
            && self.gen_atomic_builtin(&callee, args)
        {
            return;
        }

        // GCC 兼容内建函数: 编译期折叠, 不生成实际调用
        // __builtin_expect / __builtin_expect_with_probability:
        //   分支预测提示, 返回第一个实参的值
        if callee == "__builtin_expect" || callee == "__builtin_expect_with_probability" {
            if let Some(arg0) = args.first() {
                self.gen_expr(arg0);
            } else {
                self.li_a0(0);
            }
            return;
        }
        // __builtin_nonzero_p(x): x 为已知非常量返回 0
        if callee == "__builtin_nonzero_p" {
            let value = args
                .first()
                .and_then(|a| {
                    a.literal.as_ref().and_then(|l| match l {
                        ExprLiteral::Int(v) => Some(if *v != 0 { 1i128 } else { 0i128 }),
                        _ => None,
                    })
                })
                .unwrap_or(0);
            self.li_a0(value as i32);
            return;
        }
        // __builtin_constant_p(x): 编译期常量判断
        if callee == "__builtin_constant_p" {
            let value = args
                .first()
                .and_then(|a| a.literal.as_ref())
                .map_or(0, |_| 1);
            self.li_a0(value);
            return;
        }
        // __builtin_object_size(ptr, type): parser 已折叠成常量；IR 兜底按
        // `type & 2` 给出未知值 —— mode 0/1 → (size_t)-1，mode 2/3 → 0。
        // 极性必须与 x86_64 / aarch64 / const_eval 一致。
        if callee == "__builtin_object_size" || callee == "__builtin_dynamic_object_size" {
            let mode = args
                .get(1)
                .and_then(|a| a.literal.as_ref())
                .and_then(|l| match l {
                    ExprLiteral::Int(v) => Some(*v),
                    _ => None,
                })
                .unwrap_or(0);
            let unknown = crate::const_eval::object_size_unknown(mode);
            self.li_reg(10, unknown as i32);
            return;
        }
        // __builtin_mul_loop: 非标准, 返回 0
        if callee == "__builtin_mul_loop" {
            self.li_a0(0);
            return;
        }

        // fenv.h 运行时调用 (C11 7.6): 内联为 CSR 指令序列,
        // 不依赖 libm (freestanding 无 libc).
        match callee.as_str() {
            "fegetround" | "fesetround" | "feclearexcept" | "feraiseexcept" | "fetestexcept"
            | "fegetenv" | "fesetenv" | "feholdexcept" | "feupdateenv"
                if !self.labels.contains_key(&callee) =>
            {
                self.gen_fenv_builtin(&callee, args);
                return;
            },
            _ => {},
        }

        // D 扩展内建函数: sqrt/fmin/fmax 直接使用硬件浮点指令
        if callee == "__builtin_sqrt" || callee == "sqrt" || callee == "sqrtf" {
            let is_double = callee == "__builtin_sqrt" || callee == "sqrt";
            if let Some(arg0) = args.first() {
                self.gen_expr(arg0);
            }
            if is_double {
                self.emit_fsqrt_d(10, 10);
            } else {
                self.emit_fsqrt_s(10, 10);
            }
            return;
        }
        if callee == "__builtin_fmin" || callee == "fmin" || callee == "fminf" {
            let is_double = callee == "__builtin_fmin" || callee == "fmin";
            if args.len() >= 2 {
                self.gen_expr(&args[0]);
                self.mv_fa1_fa0();
                self.gen_expr(&args[1]);
            }
            if is_double {
                self.emit_fmin_d(10, 11, 10);
            } else {
                self.emit_fmin_s(10, 11, 10);
            }
            return;
        }
        if callee == "__builtin_fmax" || callee == "fmax" || callee == "fmaxf" {
            let is_double = callee == "__builtin_fmax" || callee == "fmax";
            if args.len() >= 2 {
                self.gen_expr(&args[0]);
                self.mv_fa1_fa0();
                self.gen_expr(&args[1]);
            }
            if is_double {
                self.emit_fmax_d(10, 11, 10);
            } else {
                self.emit_fmax_s(10, 11, 10);
            }
            return;
        }

        // M7 修复: 聚合类型返回走 sret (隐藏 a0 = 目标缓冲区指针)。
        // 阈值放宽到任意大小 (原先 >16): 小结构体同样经内存返回, caller
        // 与 callee 自洽即可 (dcc 编译的两个函数之间调用, 无需匹配 gcc)。
        // 注意: 隐藏指针必须在实参求值之后、jal 之前才写入 a0, 因为实参
        // 求值会把临时值放在 a0 (scratch), 会覆盖先写的 &sret。
        let mut sret_reg_idx = 0usize;
        let mut sret_off = 0i32;
        let needs_sret = is_aggregate(&expr.ty) && aggregate_size(&expr.ty).is_some();
        if needs_sret {
            let size = aggregate_size(&expr.ty).unwrap();
            let aligned = (size + 15) & !15;
            sret_off = self.alloc_local("<sret>", aligned as i32);
            sret_reg_idx = 1;
        }

        // M7 修复: 聚合类型参数 by-ref; > 8 args 走栈 (varargs 基础)
        // 编码: add aN, sp, #off   (RV64I 形式: addi + 大常量走 mv + addi)
        //       sw t0, off(sp)     => S-type, imm[11:5]|rs2|rs1|010|imm[4:0]|0100011
        // 限制: 偏移 12-bit 对齐, 否则需 auipc 序列
        let mut stack_arg_off = self.frame_bytes;
        // 两趟放置: gen_expr 恒把结果放 a0 (scratch) 且可能算坏 a0..a7, 若把
        // 已就位的实参留在目标寄存器里再求值下一个会被覆写 (arg0 在 a0 时尤甚)。
        // 因此先把每个寄存器实参 spill 到独立栈槽, 全部求值完再统一装入 ABI 寄存器。
        let spill_base = self.alloc_local("<cspill>", (args.len() as i32) * 8 + 8);
        for (i, arg) in args.iter().enumerate() {
            let target = sret_reg_idx + i;
            let slot = spill_base + (i as i32) * 8;
            if is_aggregate(&arg.ty) {
                // 聚合按值 (dcc 内部): 传指向调用方对象的指针, 仍占一个目标槽。
                if let ExprKind::Local(ref n) = arg.kind {
                    if let Some(&off) = self.locals.get(n) {
                        self.mov_a_reg_sp_off(10, off); // a0 = &local
                    } else {
                        self.li_a0(0);
                    }
                } else {
                    self.gen_expr(arg); // 其它形态: gen_expr 把地址放 a0
                }
                if target >= 8 {
                    self.emit_sd(10, 2, stack_arg_off);
                    stack_arg_off += 8;
                } else {
                    self.emit_sd(10, 2, slot);
                }
            } else if let ValueType::Float { bits } = &arg.ty {
                self.gen_expr(arg); // 结果在 fa0
                if target >= 8 {
                    if *bits <= 32 {
                        self.emit_fsw(10, 2, stack_arg_off);
                    } else {
                        self.emit_fsd(10, 2, stack_arg_off);
                    }
                    stack_arg_off += 8;
                } else if *bits <= 32 {
                    self.emit_fsw(10, 2, slot);
                } else {
                    self.emit_fsd(10, 2, slot);
                }
            } else {
                self.gen_expr(arg); // 结果在 a0
                if target >= 8 {
                    self.emit_sd(10, 2, stack_arg_off);
                    stack_arg_off += 8;
                } else {
                    self.emit_sd(10, 2, slot);
                }
            }
        }
        // pass2: 把 spill 槽装入目标寄存器 (此后无后续 gen_expr 覆写)。
        for (i, arg) in args.iter().enumerate() {
            let target = sret_reg_idx + i;
            if target >= 8 {
                continue; // 溢出实参已在 outgoing 区, 无需装寄存器
            }
            let slot = spill_base + (i as i32) * 8;
            let tr = (10 + target) as u8;
            if is_aggregate(&arg.ty) {
                self.emit_ld(tr, 2, slot); // 载入指针
            } else if let ValueType::Float { bits } = &arg.ty {
                if *bits <= 32 {
                    self.emit_flw(tr, 2, slot);
                } else {
                    self.emit_fld(tr, 2, slot);
                }
            } else {
                self.emit_ld(tr, 2, slot);
            }
        }

        let callee_final = match expr.children[0].kind {
            ExprKind::Local(ref n) => n.clone(),
            _ => "unknown".to_string(),
        };
        // 实参已全部就位 (各自 target 寄存器), 现在才把隐藏 sret 指针放入 a0。
        if needs_sret {
            self.mov_a0_sp_off(sret_off);
        }
        self.emit_jal_to(&callee_final);
    }
}
