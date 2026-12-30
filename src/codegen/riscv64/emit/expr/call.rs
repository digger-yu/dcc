// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::codegen::riscv64::codegen::{
    agg_pass_plan, aggregate_size, classify_rv_hfa, float_bits, hfa_pass_plan, is_aggregate,
    HfaPass, Riscv64Codegen,
};
use crate::ir::{ExprKind, ExprLiteral, TypedExpr, ValueType};

impl Riscv64Codegen {
    pub(crate) fn gen_call(&mut self, expr: &TypedExpr) {
        // 识别 __builtin_va_start / __builtin_va_end / __builtin_va_copy
        // 内置函数, 不生成实际 jal 调用.
        let callee = match expr.children[0].kind {
            ExprKind::Local(ref n) => n.clone(),
            _ => "unknown".to_string(),
        };
        if callee == "__builtin_va_start" || callee == "__builtin_c23_va_start" {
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

        // 位操作内建 (clz/ctz/popcount/ffs/parity/clrsb/bswap/abs/rotate):
        // 有 B 扩展走 Zbb 单指令, 否则走 RV64I 可移植序列, 不产生外部符号。
        if callee.starts_with("__builtin_") && self.gen_bitops_builtin(&callee, args) {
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
                if is_double {
                    self.emit_fsgnj_d(11, 10, 10);
                } else {
                    self.mv_fa1_fa0();
                }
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
                if is_double {
                    self.emit_fsgnj_d(11, 10, 10);
                } else {
                    self.mv_fa1_fa0();
                }
                self.gen_expr(&args[1]);
            }
            if is_double {
                self.emit_fmax_d(10, 11, 10);
            } else {
                self.emit_fmax_s(10, 11, 10);
            }
            return;
        }

        // dcc 内部 ABI: 聚合类型返回统一走 sret (隐藏 a0 = 目标缓冲区指针),
        // caller 与 callee 对任意大小聚合都采用同一约定。
        // 隐藏指针必须在实参求值之后、jal 之前才写入 a0, 因为实参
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

        // ── 调用形态判定 ────────────────────────────────────────────
        // callee 是本地变量（函数指针形参/局部）→ 间接调用；
        // 是任意其它表达式（解引用、成员、下标、强制转换）→ 间接调用；
        // 只有在 locals 里查不到的名字才视为函数符号，走 `jal` 直调。
        let callee_name = match &expr.children[0].kind {
            ExprKind::Local(n) => n.clone(),
            _ => String::new(),
        };
        let indirect = callee_name.is_empty() || self.locals.contains_key(callee_name.as_str());
        let fnptr_slot = if indirect {
            // callee 指针必须在实参求值之前算出并落栈：
            // 每个实参求值都会把结果写进 a0 作 scratch。
            let slot = self.alloc_local("<fnptr>", 8);
            self.gen_expr(&expr.children[0]);
            self.emit_sd(10, 2, slot);
            Some(slot)
        } else {
            None
        };

        // 聚合类型参数 by-ref; > 8 args 走栈 (varargs 基础)
        // 编码: add aN, sp, #off   (RV64I 形式: addi + 大常量走 mv + addi)
        //       sw t0, off(sp)     => S-type, imm[11:5]|rs2|rs1|010|imm[4:0]|0100011
        // 限制: 偏移 12-bit 对齐, 否则需 auipc 序列
        // 栈上实参必须落在"调用时 sp"的 [0, n*8)，即帧底的预留区
        let mut stack_arg_off = if self.out_args_base >= 0 {
            self.out_args_base
        } else {
            self.frame_bytes
        };
        // ── psABI 实参分类 ──────────────────────────────────────────
        // 1) 整数与浮点**分别**编号：整数用 a0..a7，浮点用 fa0..fa7。
        //    旧实现用同一个下标 `sret + i` 同时决定两者，于是
        //    `f(int, double)` 的 double 进了 fa1（应为 fa0），
        //    与 libc/gcc 的签名全不对齐。
        // 2) 变参调用时浮点实参走**整数**寄存器（riscv-elf-psabi 规定，
        //    gcc 实测 `printf("%f", 2.5)` → `ld a1,.LC0`）。
        let variadic_named = self.variadic_fns.get(callee_name.as_str()).copied();
        // 声明参数类型: C 的隐式实参转换（`d2(1, 2)` 里 1 要变成 1.0）在 IR 里
        // 不一定有 Cast 节点，这里按被调函数的形参类型兜底。
        let decl_params: Vec<ValueType> = match &expr.children[0].ty {
            ValueType::Function { params, .. } => params.clone(),
            _ => Vec::new(),
        };
        #[derive(Clone, Copy)]
        enum Place {
            Gp(usize),
            Fp(usize),
            /// 按值传的 HFA: fa[first..first+count] 逐字段装载；
            /// spill 槽里存的是**对象地址**。
            FpAgg {
                first: usize,
                hfa: crate::codegen::riscv64::codegen::HfaInfo,
            },
            /// fa 不够时退到整数寄存器: 8 字节块打包进 a[first..]
            GpAgg {
                first: usize,
                chunks: u8,
                size: usize,
            },
            /// 整数寄存器也不够 → **对象本体**拷进栈上实参区。
            StackAgg {
                off: i32,
                size: usize,
            },
            Stack(i32),
        }
        let mut places: Vec<Place> = Vec::with_capacity(args.len());
        let mut int_idx = sret_reg_idx;
        let mut fp_idx = 0usize;
        for (i, arg) in args.iter().enumerate() {
            // 变参调用: 只有**匿名**实参中的浮点改走整数寄存器；命名参数
            // 仍按普通约定（gcc 实测 `g(int,double,...)` 的 double 在 fa0）。
            let anonymous = variadic_named.map(|n| i >= n).unwrap_or(false);
            let eff_ty = decl_params.get(i).unwrap_or(&arg.ty);
            let is_fp_class = matches!(eff_ty, ValueType::Float { .. }) && !anonymous;
            // psABI: 同构浮点聚合按值放进 fa0..fa7（与 callee 的
            // `emit_param_save` 镜像）。变参匿名实参不走这条。
            if !is_fp_class && !anonymous {
                if let Some(h) = classify_rv_hfa(eff_ty, &self.aggregate_fields) {
                    match hfa_pass_plan(&h, fp_idx, int_idx) {
                        HfaPass::Fp { count } => {
                            places.push(Place::FpAgg {
                                first: fp_idx,
                                hfa: h,
                            });
                            fp_idx += count as usize;
                            continue;
                        },
                        HfaPass::Gp { chunks } => {
                            places.push(Place::GpAgg {
                                first: int_idx,
                                chunks,
                                size: h.total_size,
                            });
                            int_idx += chunks as usize;
                            continue;
                        },
                        HfaPass::Stack { bytes } => {
                            places.push(Place::StackAgg {
                                off: stack_arg_off,
                                size: bytes,
                            });
                            stack_arg_off += bytes as i32;
                            continue;
                        },
                        // 大小 > 2*XLEN: 落回下面的按引用约定
                        HfaPass::ByRef => {},
                    }
                }
            }
            // 普通（非 HFA）聚合: `size <= 2*XLEN` 摊进整数寄存器，溢出则
            // 对象本体进栈上实参区 —— 与 gcc 一致（`agg_pass_plan`）。
            // 变参的**匿名**聚合仍按引用（`va_arg(ap, struct S)` 读的就是指针）。
            if !is_fp_class && !anonymous && is_aggregate(&arg.ty) {
                if let Some(size) = aggregate_size(&arg.ty) {
                    match agg_pass_plan(size, int_idx) {
                        HfaPass::Gp { chunks } => {
                            places.push(Place::GpAgg {
                                first: int_idx,
                                chunks,
                                size,
                            });
                            int_idx += chunks as usize;
                            continue;
                        },
                        HfaPass::Stack { bytes } => {
                            places.push(Place::StackAgg {
                                off: stack_arg_off,
                                size: bytes,
                            });
                            stack_arg_off += bytes as i32;
                            continue;
                        },
                        _ => {},
                    }
                }
            }
            if is_fp_class {
                if fp_idx < 8 {
                    places.push(Place::Fp(fp_idx));
                    fp_idx += 1;
                } else {
                    places.push(Place::Stack(stack_arg_off));
                    stack_arg_off += 8;
                }
            } else if int_idx < 8 {
                places.push(Place::Gp(int_idx));
                int_idx += 1;
            } else {
                places.push(Place::Stack(stack_arg_off));
                stack_arg_off += 8;
            }
        }

        // 两趟放置: gen_expr 恒把结果放 a0 (scratch) 且可能算坏 a0..a7, 若把
        // 已就位的实参留在目标寄存器里再求值下一个会被覆写 (arg0 在 a0 时尤甚)。
        // 因此先把每个实参 spill 到独立栈槽, 全部求值完再统一装入目标位置。
        let spill_base = self.alloc_local("<cspill>", (args.len() as i32) * 8 + 8);
        for (i, arg) in args.iter().enumerate() {
            let slot = spill_base + (i as i32) * 8;
            if is_aggregate(&arg.ty) {
                // 聚合: 先把**对象地址**求到 a0（溢出/摊开两条路径都以它为源）。
                if let ExprKind::Local(ref n) = arg.kind {
                    if let Some(&off) = self.locals.get(n) {
                        self.mov_a_reg_sp_off(10, off); // a0 = &local
                    } else {
                        // 全局数组/结构体作实参: 同样要**地址**。原来在这里给
                        // 0，`printf("%s", msg)` 于是收到 NULL。
                        self.gen_expr(arg);
                    }
                } else {
                    self.gen_expr(arg); // 其它形态: gen_expr 把地址放 a0
                }
                let size = aggregate_size(&arg.ty).unwrap_or(8);
                let anonymous = variadic_named.map(|n| i >= n).unwrap_or(false);
                // >2*XLEN（以及变参匿名聚合）按引用：先拷一份副本再传地址，
                // 与 gcc 的按值语义一致（callee 改形参不该改到调用方对象）。
                if anonymous || size > 16 {
                    let tmp = self.alloc_local("<argcopy>", size as i32);
                    self.copy_ptrreg_to_sp(tmp, 10, size);
                    self.mov_a_reg_sp_off(10, tmp);
                }
                self.emit_sd(10, 2, slot);
            } else if let Some(ValueType::Float { bits }) = decl_params.get(i).or(Some(&arg.ty)) {
                if matches!(arg.ty, ValueType::Float { .. }) {
                    self.gen_expr(arg); // 结果在 fa0
                } else {
                    // 整数实参喂给浮点形参: 先按形参格式转成浮点
                    self.gen_float_operand(arg, float_bits(&decl_params[i]));
                }
                if variadic_named.map(|n| i >= n).unwrap_or(false) {
                    // 变参: C 的默认实参提升把 float 提为 double，再把位型
                    // 原样放进整数寄存器。
                    if *bits <= 32 {
                        self.emit_fcvt_d_s(10, 10);
                    }
                    self.emit_fmv_x_d(10, 10); // a0 = fa0 的位型
                    self.emit_sd(10, 2, slot);
                } else if *bits <= 32 {
                    self.emit_fsw(10, 2, slot);
                } else {
                    self.emit_fsd(10, 2, slot);
                }
            } else {
                self.gen_expr(arg); // 结果在 a0
                                    // 形参更宽且无符号时补零扩展（`void f(unsigned long)` 收到
                                    // 32 位 `unsigned` 实参的情形）。
                let want = decl_params.get(i).unwrap_or(&arg.ty);
                self.widen_int_a0_to(&arg.ty, want);
                self.emit_sd(10, 2, slot);
            }
        }
        // pass2: 把 spill 槽装入目标寄存器/溢出区 (此后无 gen_expr 覆写)。
        for (i, arg) in args.iter().enumerate() {
            let slot = spill_base + (i as i32) * 8;
            match places[i] {
                Place::Gp(r) => {
                    let tr = (10 + r) as u8;
                    self.emit_ld(tr, 2, slot);
                },
                Place::Fp(r) => {
                    let tr = (10 + r) as u8;
                    if let ValueType::Float { bits } = &arg.ty {
                        if *bits <= 32 {
                            self.emit_flw(tr, 2, slot);
                        } else {
                            self.emit_fld(tr, 2, slot);
                        }
                    } else {
                        self.emit_fld(tr, 2, slot);
                    }
                },
                Place::FpAgg { first, hfa } => {
                    // t3 = 对象地址；逐字段把值装进 fa[first..]
                    self.emit_ld(28, 2, slot);
                    for k in 0..hfa.count as usize {
                        let fr = (10 + first + k) as u8;
                        if hfa.elem_bits == 32 {
                            self.emit_flw(fr, 28, hfa.offsets[k]);
                        } else {
                            self.emit_fld(fr, 28, hfa.offsets[k]);
                        }
                    }
                },
                Place::GpAgg {
                    first,
                    chunks,
                    size,
                } => {
                    // t3 = 对象地址；按 8 字节块装进 a[first..]（末块 4 字节）
                    self.emit_ld(28, 2, slot);
                    for k in 0..chunks as usize {
                        let tr = (10 + first + k) as u8;
                        if (k + 1) * 8 <= size {
                            self.emit_ld(tr, 28, (k * 8) as i32);
                        } else {
                            self.emit_lw(tr, 28, (k * 8) as i32);
                        }
                    }
                },
                Place::StackAgg { off, size } => {
                    // t3 = 对象地址，逐 8/4/1 字节写到溢出区
                    self.emit_ld(28, 2, slot);
                    let mut c = 0usize;
                    while c + 8 <= size {
                        self.emit_ld(29, 28, c as i32);
                        self.emit_sd(29, 2, off + c as i32);
                        c += 8;
                    }
                    while c + 4 <= size {
                        self.emit_lw(29, 28, c as i32);
                        self.emit_sw(29, 2, off + c as i32);
                        c += 4;
                    }
                },
                Place::Stack(off) => {
                    // 临时寄存器必须是**没有实参角色**的: t1 就是 a2，
                    // 用它会把已装好的第 3 个实参覆盖成栈上实参的值。
                    self.emit_ld(28, 2, slot); // t3 = 实参
                    self.emit_sd(28, 2, off);
                },
            }
        }

        // 实参已全部就位 (各自 target 寄存器), 现在才把隐藏 sret 指针放入 a0。
        if needs_sret {
            self.mov_a0_sp_off(sret_off);
        }
        match fnptr_slot {
            // 间接调用: jalr ra, 0(t0)，t0 由事先落栈的 callee 指针载入
            Some(slot) => {
                self.emit_ld(5, 2, slot);
                self.emit_jalr(1, 5, 0); // jalr ra, 0(t0)
            },
            // 直接调用: jal ra, <符号>
            None => self.emit_jal_to(&callee_name),
        }
    }
}
