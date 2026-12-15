// src/codegen/x86_64/emit/expr/increment.rs
// Increment/decrement expression code generation (++x, x--, etc.)
//
// 处理前/后自增自减操作的所有类型：整数、浮点、指针、结构体成员访问等。
// 包括位域 read-modify-write 序列、upvar 访问模式、volatile 内存序等。

use crate::ast::find_field;
use crate::ast::*;
use crate::codegen::shared::asm_operand::Width;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{
    AluOp, Operand as OpcodeOperand, SimdArithOp, SimdWidth, X86_64Opcode,
};

use crate::diagnostics::Span;

/// `DCC_INCDEC_RMW=0` 关闭死值 `++/--` 的帧/家 RMW 折叠（A/B 与回退用）。
fn incdec_rmw_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_INCDEC_RMW")
            .map(|v| v.trim() != "0")
            .unwrap_or(true)
    })
}

impl super::super::super::Codegen {
    /// `++`/`--` 的**结果没人要**时，直接对家做一次 ALU，不再「读 → 加 → 写」。
    ///
    /// 三条等价性（逐条都能落到机器码上）：
    ///   * 栈/溢出槽（4/8 字节整型、枚举、指针）：原形态是
    ///     `mov 槽→rax; add rax,step; mov rax→槽`，与 `add[lq] $step, 槽` 的
    ///     内存终值逐位相同，标志位在 C 里不可观察（与 `try_frame_rmw` 同一口径）；
    ///   * 8 字节寄存器家：原形态先 `mov 家→rax` 再 `add 家`，死值路径上那次
    ///     搬运没有读者；直接 `add[lq] $step, 家` 即可；
    ///   * 4 字节寄存器家：`addl $step, %e家` 写低 32 位并清零高 32 位 ——
    ///     这正是 `mov_from_stack`/`mov_to_stack` 约定的规范形态（见
    ///     `var_access_shape` 的注释），后续读仍是 `movsxd`/`mov` 口径。
    ///
    /// 指针的 step 在调用方已按元素大小缩放；`volatile`/`atomic`/`upvar`/`VLA`/
    /// 全局/聚合一律不收（各有自己的交付契约）。
    fn try_frame_incdec(
        &mut self,
        name: &str,
        ty: &Type,
        is_inc: bool,
        dst: u8,
        is_pre: bool,
        dead: bool,
    ) -> bool {
        if self.trapv || !incdec_rmw_enabled() {
            return false;
        }
        if !(ty.is_int() || ty.is_ptr() || matches!(ty, Type::Enum(..))) {
            return false;
        }
        if matches!(ty, Type::Bool | Type::Atomic(_))
            || self.is_global_not_local(name)
            || self.volatile_locals.contains_key(name)
            || self.upvar_offsets.contains_key(name)
            || self.vla_offsets.contains_key(name)
            || crate::ast::type_has_volatile(ty)
        {
            return false;
        }
        let (sz, _, _, is_struct) = self.var_access_shape(name);
        if is_struct || !matches!(sz, 4 | 8) {
            return false;
        }
        let step = if ty.is_ptr() {
            match ty {
                Type::Ptr(inner) => (inner.size() as i64).max(1),
                _ => 1,
            }
        } else {
            1
        };
        // 立即数只收 i8 内的 `±step`（正是 ++/-- 的步长；指针步长也常见）。
        if !(-128..=127).contains(&step) {
            return false;
        }
        let width = if sz == 4 { Width::B32 } else { Width::B64 };
        let alu = if is_inc { AluOp::Add } else { AluOp::Sub };
        let imm = step;
        // 结果仍活时，`dst` 是交付旧值/新值的目标寄存器；与寄存器家重合时
        // 先读旧值会把它覆盖，保守退回既有路径。
        let home = self.home_for(name);
        let (is_reg, reg_n, mem_off) = match home {
            crate::location::Location::Reg(r) if r.bank == crate::location::RegBank::Gp => {
                (true, r.n, 0)
            },
            crate::location::Location::Stack(off) => (false, 0, off),
            crate::location::Location::Spill(slot) => (false, 0, self.frame_layout.spill_off(slot)),
            _ => return false,
        };
        if !dead && is_reg && dst == reg_n {
            return false;
        }
        let target = if is_reg {
            OpcodeOperand::Reg(reg_n, width)
        } else {
            OpcodeOperand::Mem(crate::codegen::x86_64::opcode::MemOperand::bp_disp(
                13,
                mem_off as i32,
            ))
        };
        // 后缀结果活：先把旧值按声明宽度读进 dst，再原地更新；前缀结果活：先原地
        // 更新，再按声明宽度读回新值（4 字节的符号/零扩展与截断仍走同一读入口）。
        if !dead && !is_pre {
            self.mov_from_stack(dst, name);
        }
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: alu,
                width,
                dst: target,
                src: OpcodeOperand::Imm(imm),
            },
            &[],
        );
        self.emit_insn(&insn);
        if !dead && is_pre {
            self.mov_from_stack(dst, name);
        }
        true
    }

    /// 发射增量/减量表达式代码 (pre/post ++/-- for integer, float, pointer, member access)
    ///
    /// `dead`：本次求值的结果没人要（`Stmt::Expr` 语句与 `for` 的 step 是仅有的两个
    /// 入口，见 `emit/stmt.rs`）。此时**后缀**表达式不需要保住旧值——`push dst` /
    /// `pop dst` 这一对纯属浪费（实测 `sqlite3.o -O2` 上 `pc++` 这类形状 1426 处，
    /// 每条 2 指令 + 一次栈写一次栈读）。前缀不受影响：它交付的就是新值，虽然同样
    /// 没人要，但这条路径没有旧值要保。
    pub fn gen_inc_dec(&mut self, e: &Expr, dst: u8, is_pre: bool, is_inc: bool, dead: bool) {
        let dead_post = dead && !is_pre;
        let inner_ty = e.ty();
        // 浮点 (含 long double): 走 IEEE ±1.0 路径
        if matches!(inner_ty, Type::Float | Type::Double | Type::LongDouble | Type::Imaginary(_))
            && !inner_ty.is_ptr()
        {
            self.gen_float_inc_dec(e, dst, is_pre, is_inc, &inner_ty);
            return;
        }
        let step: i64 = if inner_ty.is_ptr() {
            if let Type::Ptr(ref inner) = inner_ty {
                // GCC/Clang 把 `sizeof(void)` 定为 1，`void *` 自增按字节前进；
                // 而 `Type::Void.size()` 是 0（其余通路靠它表示「宽度未知」）。
                // 这里必须夹到 1，否则 `void *p; p++` 发 `add $0`，指针原地不动。
                // 实测后果：mm/maccess.c 的 `strncpy_from_kernel_nofault` 循环里
                // `src++` 变成 `src += 0`，dst 一路冲过缓冲区踩穿内核栈（#121 启动
                // 20s 在 dump_mapping 的 fname[64] 上 Oops 0002）。
                // 与 x86_16 的 `incdec_step`（`...unwrap_or(1).max(1)`）同一口径。
                (inner.size() as i64).max(1)
            } else {
                1
            }
        } else {
            1
        };
        // sanitizer 插桩可能把操作数包成 Comma(check, lvalue):
        // 先执行 check 调用，再对真实 lvalue 做读 - 改 - 写，否则
        // 形态匹配失败会静默丢失自增/自减。
        let mut lv: &Expr = e;
        while let Expr::Comma {
            l: check, r: inner, ..
        } = lv
        {
            self.gen_expr(check, Self::EVAL_BASE);
            lv = inner.as_ref();
        }
        if let Expr::Ident { name, .. } = lv {
            // 全局变量：使用 RIP-relative 寻址读 - 改 - 写
            // 必须排除同名局部变量 (C 作用域：局部遮蔽全局)
            //
            // 带段限定的全局（`__seg_gs int gv; gv++`）也必须走本快路径：下面自己写死了
            // `lea` + `mov (%rax)` 字节序列，所以按单一入口 `lvalue_seg_prefix` 取到段后
            // **逐笔贴在真实访存前**（取址那一笔贴不上：LEA 不做内存访问，段前缀对它是
            // 空操作）。`[rsp]` 那两笔读的是栈上的地址副本，不属段内存，不发前缀。
            // 不带段的全局 seg = None ⇒ 一个字节都不多发，产物与改前逐字节相同。
            if self.is_global_not_local(&name.name) {
                let seg = self.lvalue_seg_prefix(lv);
                // 全局变量 inc/dec: 读 - 改 - 写 via RIP-relative
                // 注意：mov eax, [rax] 会零扩展到 rax，销毁 rax 中的地址.
                // 策略：先 push 地址，再 load 值，从栈恢复地址后递增写回.
                // 1. 保存地址到栈
                self.emit_global_addr(0, &name.name); // rax = &c
                self.push(0); // push 地址 → [rsp]
                              // 2. 加载当前值到 rax
                self.emit_global_addr(0, &name.name); // rax = &c
                self.emit_seg(seg);
                // 收敛到 typed mov_ext_mem / mov_rm_mem / mov_rm_reg.
                // 字节序列固定 (rax/rsp/rdx/rcx 都是低 8 号寄存器, 无 REX.B/R),
                // 与手写 raw_with_gas 逐字节一致.
                match inner_ty.size() {
                    1 => {
                        self.emit_insn(
                            &Insn::mov_ext_mem(false, Width::B8, Width::B64, 0, 0, 0)
                                .with_gas("movzbq (%rax), %rax".to_string()),
                        );
                    },
                    2 => {
                        self.emit_insn(
                            &Insn::mov_ext_mem(false, Width::B16, Width::B64, 0, 0, 0)
                                .with_gas("movzwq (%rax), %rax".to_string()),
                        );
                    },
                    4 => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(true, Width::B32, 0, 0, 0)
                                .with_gas("mov (%rax), %eax".to_string()),
                        );
                    },
                    _ => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(true, Width::B64, 0, 0, 0)
                                .with_gas("mov (%rax), %rax".to_string()),
                        );
                    },
                }
                // rax = 值 (零扩展), 地址在 [rsp]
                if !is_pre && !dead_post {
                    // 后缀：保存旧值到 rcx (返回用)
                    self.emit_insn(
                        &Insn::mov_rm_reg(Width::B64, 1, 0).with_gas("mov %rax, %rcx".to_string()),
                    );
                }
                // 3. 从栈恢复地址到 rax
                self.emit_insn(
                    &Insn::mov_rm_mem(true, Width::B64, 0, 4, 0)
                        .with_gas("mov (%rsp), %rax".to_string()),
                );
                // rax = 地址，加载值并递增
                self.emit_seg(seg);
                match inner_ty.size() {
                    1 => {
                        self.emit_insn(
                            &Insn::mov_ext_mem(false, Width::B8, Width::B64, 0, 0, 0)
                                .with_gas("movzbq (%rax), %rax".to_string()),
                        );
                    },
                    2 => {
                        self.emit_insn(
                            &Insn::mov_ext_mem(false, Width::B16, Width::B64, 0, 0, 0)
                                .with_gas("movzwq (%rax), %rax".to_string()),
                        );
                    },
                    4 => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(true, Width::B32, 0, 0, 0)
                                .with_gas("mov (%rax), %eax".to_string()),
                        );
                    },
                    _ => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(true, Width::B64, 0, 0, 0)
                                .with_gas("mov (%rax), %rax".to_string()),
                        );
                    },
                }
                // rax = 值 (零扩展)
                self.emit_inc_dec_reg(0, is_inc, step as i32); // rax = 新值
                                                               // 写回：地址仍在 [rsp], 用 rdx 暂存地址
                self.emit_insn(
                    &Insn::mov_rm_mem(true, Width::B64, 2, 4, 0)
                        .with_gas("mov (%rsp), %rdx".to_string()),
                );
                self.emit_seg(seg);
                match inner_ty.size() {
                    1 => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(false, Width::B8, 0, 2, 0)
                                .with_gas("mov %al, (%rdx)".to_string()),
                        );
                    },
                    2 => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(false, Width::B16, 0, 2, 0)
                                .with_gas("mov %ax, (%rdx)".to_string()),
                        );
                    },
                    4 => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(false, Width::B32, 0, 2, 0)
                                .with_gas("mov %eax, (%rdx)".to_string()),
                        );
                    },
                    _ => {
                        self.emit_insn(
                            &Insn::mov_rm_mem(false, Width::B64, 0, 2, 0)
                                .with_gas("mov %rax, (%rdx)".to_string()),
                        );
                    },
                }
                // 4. 清理栈并设置返回值
                self.pop(2); // 弹出地址 (丢弃)
                if dead_post {
                    // 值没人要：旧值从未保存，rax 里是刚写回的新值，直接结束。
                } else if !is_pre {
                    // 后缀：返回旧值 (在 rcx)
                    self.emit_insn(
                        &Insn::mov_rm_reg(Width::B64, 0, 1).with_gas("mov %rcx, %rax".to_string()),
                    );
                    if dst != 0 && dst != 1 {
                        self.mov(dst, 1);
                    } // dst = rcx
                } else {
                    // 前缀：返回新值 (已在 rax)。窄整数 (char/short) 必须把表达式值
                    // 按声明宽度归约回操作数类型, 否则 `while(++c)` (c 为 unsigned
                    // char) 在 255->256 时拿到 256 而非 0, 循环永不退出 (pr98117)。
                    // 内存写回已截断 (只写 al/ax), 这里只修正返回的 rvalue。
                    if inner_ty.size() < 4 {
                        let signed = Self::is_signed_int(&inner_ty);
                        match (inner_ty.size(), signed) {
                            (1, false) => {
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 0xFF));
                            },
                            (2, false) => {
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 0, 0xFFFF));
                            },
                            (1, true) => {
                                // shl rax,56; sar rax,56 — 符号扩展低字节
                                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(4, 0, 56));
                                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(7, 0, 56));
                            },
                            (2, true) => {
                                // shl rax,48; sar rax,48 — 符号扩展低字
                                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(4, 0, 48));
                                self.emit_insn(&Insn::shift_reg_imm8_c1_b64(7, 0, 48));
                            },
                            _ => {},
                        }
                    }
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                }
            } else if self.current_func_is_nested
                && self.upvar_offsets.contains_key(name.name.as_str())
            {
                // 嵌套函数 upvar: 通过静态链对父帧变量读 - 改 - 写。
                // 不能走 var_offset 懒分配 — 那会在本帧新建同名局部，
                // 副作用丢失 (pr22061-3 形参维度 ++N 就发生在序言)。
                let parent_off = self
                    .upvar_offsets
                    .get(name.name.as_str())
                    .copied()
                    .unwrap_or(0);
                let ty_sz = inner_ty.size().max(1);
                self.load_upvar(dst, parent_off, ty_sz, &name.name);
                if !is_pre && !dead_post {
                    self.push(dst); // 后缀：保存旧值
                }
                self.emit_inc_dec_reg(dst, is_inc, step as i32);
                self.store_upvar(dst, parent_off, ty_sz, &name.name);
                if !is_pre && !dead_post {
                    self.pop(dst); // 后缀：恢复旧值到 dst
                }
            } else if matches!(
                self.home_for(&name.name),
                crate::location::Location::Reg(r) if r.bank == crate::location::RegBank::Gp
            ) {
                // 家在 GP 寄存器上：读-改-写必须在同一个号上做。
                // 下面那个「通用」臂自己拿 `var_offset` + 手写宽度的 load/store，所以绑了
                // 寄存器的变量在这里会只改内存：实测 `for (register long i asm("rbx") = 0;
                // i < n; i++)` 无限循环（-O0/-O1）—— 循环条件读 %rbx 而 `i++` 写 -96(%r13)，
                // 同一个变量两个家。走 `mov_from_stack`/`mov_to_stack`
                //   是为了不再长出第三条读家的路，也顺带复用同一个宽度口径。
                //
                // 8 字节标量/指针的「读-改-写」直接落在家里：旧形状是
                // `mov dst,home; push dst; add dst,step; mov home,dst; pop dst` 五条，
                // 而 push/pop 唯一的作用是保住 dst 里的旧值 —— dst 从读出来到写回
                // 中间根本没被改过，在家上做一次 add 就够了（两条）。这是 `*pc++`
                // 取指路径，每条 VM 指令都走一遍。
                //
                // 只认 8 字节：4 字节及以下的值在家里的规范形态要求写回时按声明宽度
                // 截断（`mov_to_stack` 的那一步），直接 add 会让家里的高位溢出。
                if self.try_frame_incdec(&name.name, &inner_ty, is_inc, dst, is_pre, dead) {
                    return;
                }
                if inner_ty.size() == 8 {
                    let hr = match self.home_for(&name.name) {
                        crate::location::Location::Reg(r) => r.n,
                        _ => unreachable!("分支已限定家是 GP 寄存器"),
                    };
                    if is_pre {
                        self.emit_inc_dec_reg(hr, is_inc, step as i32);
                        self.mov_from_stack(dst, &name.name);
                    } else {
                        self.mov_from_stack(dst, &name.name);
                        self.emit_inc_dec_reg(hr, is_inc, step as i32);
                    }
                    return;
                }
                self.mov_from_stack(dst, &name.name);
                if !is_pre && !dead_post {
                    self.push(dst); // 后缀：保存旧值
                }
                self.emit_inc_dec_reg(dst, is_inc, step as i32);
                self.mov_to_stack(dst, &name.name);
                if is_pre && inner_ty.size().max(1) < 4 {
                    // 前缀 + 窄有符号：与内存路径同口径，把写回后的值按声明宽度读回来
                    self.mov_from_stack(dst, &name.name);
                }
                if !is_pre && !dead_post {
                    self.pop(dst); // 后缀：恢复旧值到 dst
                }
            } else {
                // 栈槽（或 spill 槽）：坐标走单一读入口 `stack_home_off`，而不是 `var_offset`。
                // 两者对「没有家的名字」完全同值（`home_for` 回退就是 `var_offset`），所以
                // 本行不是行为变更；区别只在于 `Spill` 家现在能被正确翻译。
                if self.try_frame_incdec(&name.name, &inner_ty, is_inc, dst, is_pre, dead) {
                    return;
                }
                let off = self.stack_home_off(&name.name);
                let ty_sz = inner_ty.size().max(1);
                // 读数必须走单一读入口 `mov_from_stack`（按**声明类型**取宽度与符号性）。
                // 旧写法是 `load_stack_sized(dst, off, ty_sz)` —— 那是「按宽度零扩展」，
                // 对 4 字节有符号 int 会把 -1 读成 0x00000000FFFFFFFF，而紧接着的
                // `emit_inc_dec_reg` 是 64 位 `add`，于是 `++` 得到 0x100000000：
                // 内核 `int block = -1; while (fixed_range_blocks[++block].ranges)`
                // 用该值算表元素地址，`0xffffffff87c479c8 + 0x800000000` 回绕成
                // 0x787c479cc，boot 在 `set_fixed_ranges+0x20c` 取 `movslq (%rax)` 时 #PF
                // 。这是 之后的下一个停点。
                self.mov_from_stack(dst, &name.name);
                if !is_pre && !dead_post {
                    self.push(dst);
                } // 后缀：保存旧值
                self.emit_inc_dec_reg(dst, is_inc, step as i32);
                // 按类型大小写回栈
                match ty_sz {
                    1 => {
                        // REX.W 对 8 位 mov 不存在（宽度由 0x88 决定），只需 REX.B。
                        let rex = 0x41u8 | if dst >= 8 { 0x04 } else { 0 };
                        use crate::codegen::x86_64::emit::gas::{
                            mem_disp as gas_mem_disp, REG8 as GAS_REG8,
                        };
                        let mut bytes = vec![rex, 0x88];
                        let gas = format!(
                            "mov {}, {}",
                            GAS_REG8[(dst & 15) as usize],
                            gas_mem_disp(13, off)
                        );
                        if off.abs() < 128 {
                            bytes.push(0x45 | ((dst & 7) << 3));
                            bytes.push(off as i8 as u8);
                        } else {
                            bytes.push(0x85 | ((dst & 7) << 3));
                            bytes.extend_from_slice(&(off as i32).to_le_bytes());
                        }
                        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
                    },
                    2 => {
                        // 同理：0x66 已给出 16 位宽度，REX.W 多余（`66 49 89` → `66 41 89`）。
                        let rex = 0x41u8 | if dst >= 8 { 0x04 } else { 0 };
                        use crate::codegen::x86_64::emit::gas::{
                            mem_disp as gas_mem_disp, REG16 as GAS_REG16,
                        };
                        let mut bytes = vec![0x66, rex, 0x89];
                        let gas = format!(
                            "mov {}, {}",
                            GAS_REG16[(dst & 15) as usize],
                            gas_mem_disp(13, off)
                        );
                        if off.abs() < 128 {
                            bytes.push(0x45 | ((dst & 7) << 3));
                            bytes.push(off as i8 as u8);
                        } else {
                            bytes.push(0x85 | ((dst & 7) << 3));
                            bytes.extend_from_slice(&(off as i32).to_le_bytes());
                        }
                        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
                    },
                    4 => {
                        let rex = 0x49u8 | if dst >= 8 { 0x04 } else { 0 };
                        use crate::codegen::x86_64::emit::gas::{
                            mem_disp as gas_mem_disp, REG64 as GAS_REG64,
                        };
                        let mut bytes = vec![rex, 0x89];
                        // 注意: 这里 REX.W=1 + 0x89 是 mov r/m64, r64 (存 8 字节),
                        // 即使是 int n++ 也用 8-byte store (与原字节一致).
                        let gas = format!(
                            "mov {}, {}",
                            GAS_REG64[(dst & 15) as usize],
                            gas_mem_disp(13, off)
                        );
                        if off.abs() < 128 {
                            bytes.push(0x45 | ((dst & 7) << 3));
                            bytes.push(off as i8 as u8);
                        } else {
                            bytes.push(0x85 | ((dst & 7) << 3));
                            bytes.extend_from_slice(&(off as i32).to_le_bytes());
                        }
                        self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
                    },
                    _ => self.store_stack(dst, off),
                }
                // 前缀 + sub-int: 存储后寄存器仍保留完整 64 位结果，
                // 需要重新加载截断值以匹配内存中存储的值
                if is_pre && ty_sz < 4 {
                    let signed = Self::is_signed_int(&inner_ty);
                    let rex_b = 0x41u8 | if dst >= 8 { 0x04 } else { 0 };
                    match (ty_sz, signed) {
                        (1, false) => {
                            // movzbl: zero-extend byte
                            self.emit_insn(&Insn::mov_ext_prefix_no_modrm(rex_b, 0xB6));
                        },
                        (1, true) => {
                            // movsbl: sign-extend byte
                            self.emit_insn(&Insn::mov_ext_prefix_no_modrm(rex_b, 0xBE));
                        },
                        (2, false) => {
                            // movzwl: zero-extend word
                            self.emit_insn(&Insn::mov_ext_prefix_no_modrm(rex_b, 0xB7));
                        },
                        (2, true) => {
                            // movswl: sign-extend word
                            self.emit_insn(&Insn::mov_ext_prefix_no_modrm(rex_b, 0xBF));
                        },
                        _ => {},
                    }
                    if off.abs() < 128 {
                        self.emit_insn(&Insn::raw_bytes(&[
                            0x45 | ((dst & 7) << 3),
                            off as i8 as u8,
                        ]));
                    } else {
                        self.emit_insn(&Insn::raw_bytes(&[0x85 | ((dst & 7) << 3)]));
                        self.emit_insn(&Insn::raw_bytes(&(off as i32).to_le_bytes()));
                    }
                }
                if !is_pre && !dead_post {
                    self.pop(dst);
                } // 后缀：恢复旧值到 dst
            }
        } else if matches!(lv, Expr::Deref { .. } | Expr::Index { .. } | Expr::Member { .. }) {
            // Check for bitfield member first
            let bf_info = if let Expr::Member {
                expr,
                field,
                is_arrow,
                ..
            } = lv
            {
                let expr_ty = expr.ty();
                let target_ty = if *is_arrow {
                    if let Type::Ptr(ref p) = expr_ty {
                        p.base.clone()
                    } else {
                        expr_ty
                    }
                } else {
                    expr_ty
                };
                match &target_ty {
                    Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, false, _) => {
                        find_field(fields, &field.name).and_then(|(f, extra)| {
                            f.bit_width.map(|bw| {
                                // SSO 大端：容器读写时按字节序翻转（位序已在布局阶段镜像）。
                                let sso = match &target_ty {
                                    Type::Struct(_, _, _, r, _) | Type::Union(_, _, _, r, _) => *r,
                                    _ => false,
                                };
                                (
                                    bw,
                                    f.bit_offset,
                                    f.offset + extra,
                                    f.bitfield_unit_size_in(fields),
                                    Self::is_signed_int(&f.ty),
                                    sso,
                                )
                            })
                        })
                    },
                    _ => None,
                }
            } else {
                None
            };
            if let Some((bw, bit_off, field_off, container_size, signed, sso)) = bf_info {
                // Bitfield inc/dec: read-modify-write on container
                self.gen_bitfield_inc_dec(
                    lv,
                    bw,
                    bit_off,
                    field_off,
                    container_size,
                    signed,
                    sso,
                    dst,
                    is_pre,
                    is_inc,
                );
                return;
            }
            // 内存 lvalue: (*p)++ / a[i]-- / s->f++
            let mem_sz = inner_ty.size().max(1);
            // 段前缀：不只看 `*p`，`p[i]++` / `q->a++` / `a[i].f++` 同样要带 ——
            // 基址链下潜取，单一入口见 `lvalue_seg_prefix`。
            let seg_prefix = self.lvalue_seg_prefix(lv);
            // 目标感知选择：4/8 字节整型/指针/枚举、结果仍活、无段前缀/trapv 的
            // 内存 lvalue 不展开「push 地址/旧值 → 读改写 → pop 两次 → 写回」，
            // 直接把地址留在 rax，先/后按声明宽度读值，对 `[rax]` 做一次 ALU
            // 读改写（`add[lq] $step, (%rax)`）。后缀在加载旧值后才更新，`dst`
            // 不能是 rax（否则旧值加载会把地址冲掉）。
            let fast_mem_rmw = !self.trapv
                && seg_prefix.is_none()
                && matches!(mem_sz, 4 | 8)
                && (inner_ty.is_int() || inner_ty.is_ptr() || matches!(inner_ty, Type::Enum(..)))
                && !matches!(inner_ty, Type::Bool | Type::Atomic(_))
                && !crate::ast::type_has_volatile(&inner_ty)
                && !crate::ast::type_has_volatile(&lv.ty())
                && (-128..=127).contains(&step)
                && (dead || is_pre || dst != 0);
            if fast_mem_rmw {
                if !self.gen_lvalue_addr(lv, Self::EVAL_BASE) {
                    return;
                }
                if !dead && !is_pre {
                    self.emit_load_mem_typed_at_disp(mem_sz, &inner_ty, 0, 0, dst);
                }
                let width = if mem_sz == 4 { Width::B32 } else { Width::B64 };
                let alu = if is_inc { AluOp::Add } else { AluOp::Sub };
                let mem = OpcodeOperand::Mem(crate::codegen::x86_64::opcode::MemOperand {
                    disp: 0,
                    base: Some(0),
                    index: None,
                    seg: None,
                });
                self.emit_insn(&Insn::new(
                    X86_64Opcode::AluRm {
                        op: alu,
                        width,
                        dst: mem,
                        src: OpcodeOperand::Imm(step),
                    },
                    &[],
                ));
                if !dead && is_pre {
                    self.emit_load_mem_typed_at_disp(mem_sz, &inner_ty, 0, 0, dst);
                }
                return;
            }
            if !self.gen_lvalue_addr(lv, Self::EVAL_BASE) {
                return;
            }
            self.push(0); // 保存地址
            if let Some(seg) = seg_prefix {
                self.emit_load_mem_typed_seg(mem_sz, &inner_ty, seg);
            } else {
                self.emit_load_mem_typed(mem_sz, &inner_ty); // rax = 值 (按类型符号/零扩展)
            }
            if !is_pre && !dead_post {
                self.push(0); // 后缀：保存旧值 (栈：[旧值，地址])
            }
            self.emit_inc_dec_reg(0, is_inc, step as i32);
            // 逆序恢复：旧值 (若有) → 地址
            if is_pre || dead_post {
                self.pop(1); // rcx = 地址
            } else {
                self.pop(2); // rdx = 旧值
                self.pop(1); // rcx = 地址
            }
            if let Some(seg) = seg_prefix {
                self.emit_insn(&Insn::seg_prefix(seg));
            }
            match mem_sz {
                // mov byte [rcx], al
                1 => {
                    self.emit_insn(&Insn::mov_rm_mem(false, Width::B8, 0, 1, 0));
                },
                // mov word [rcx], ax
                2 => {
                    self.emit_insn(&Insn::mov_rm_mem(false, Width::B16, 0, 1, 0));
                },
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
                }, // mov dword [rcx], eax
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
                }, // mov qword [rcx], rax
            }
            if is_pre {
                // 前缀 `++*p` / `a[i]++` / `s->f++`: 表达式的值必须是**存回内存的
                // 截断值**, 不是寄存器里的 64 位和。窄类型存回后按原类型重新加载
                // (上方标量分支对栈槽做的同一步, 内存在这里此前漏了):
                // sqlite insertCell 的 `if( (++data[hdr+4])==0 ) data[hdr+3]++;`
                // 因此在 255→256 时读到 256 而非 0, 页头 cell 计数的高字节永不
                // 进位 —— 一页超过 255 个 cell 就被后续解析读成 25 个。
                if mem_sz < 8 {
                    self.mov(0, 1); // rax = 元素地址 (仍在 rcx)
                    if let Some(seg) = seg_prefix {
                        self.emit_load_mem_typed_seg(mem_sz, &inner_ty, seg);
                    } else {
                        self.emit_load_mem_typed(mem_sz, &inner_ty);
                    }
                }
                if dst != 0 {
                    self.mov(dst, 0); // 前缀：dst = 新值
                }
            } else if dead_post {
                // 旧值没有保存，栈上只剩地址
            } else if dst != 2 {
                self.mov(dst, 2); // 后缀：dst = 旧值
            }
        }
    }

    /// 位域增量/减量：读取 - 修改 - 写入容器字。
    fn gen_bitfield_inc_dec(
        &mut self,
        lv: &Expr,
        bw: u32,
        bit_off: u32,
        field_off: usize,
        container_size: usize,
        signed: bool,
        sso: bool,
        dst: u8,
        is_pre: bool,
        is_inc: bool,
    ) {
        // Use bf_rmw_depth for frame temp slots (same as bitfield write).
        // 走 LayoutMap::bf_rmw_slot 取 BF_RMW 专用带, 不再从 -8/-16/-24 硬算.
        // 几何与 dispatch.rs 位域写 RMW 统一为 3 槽/层 (24B 对齐 32B),
        // slot 0=容器地址, slot 1=旧值, slot 2=新值.
        let depth = self.bf_rmw_depth as i64;
        let addr_slot = self.bf_rmw_slot(depth, 0);
        let old_slot = self.bf_rmw_slot(depth, 1);
        let new_slot = self.bf_rmw_slot(depth, 2);
        self.bf_rmw_depth += 1;

        // 1. Get container address, save to frame slot
        if let Expr::Member { expr, is_arrow, .. } = lv {
            if *is_arrow {
                self.gen_expr(expr, Self::EVAL_BASE);
            } else {
                self.gen_lvalue_addr(expr, Self::EVAL_BASE);
            }
        }
        if field_off != 0 {
            // 与 dispatch.rs 位域写路径同构: disp32 放得下用累加器短形式,
            // 放不下 (超大结构体字段偏移) 走 movabs+add。
            let field_off = field_off as i64;
            if Self::fits_disp32(field_off) {
                let gas = format!("add ${}, %rax", field_off);
                self.emit_insn(&Insn::alu_acc_imm32_b64_acc_gas(0x05, field_off as i32, &gas));
            } else {
                self.add_reg_byte_offset(0, field_off);
            }
        }
        // rax = container address
        self.emit_insn(&Insn::mov_rm_mem(false, Width::B64, 0, 13, addr_slot)); // [r13+addr_slot] = addr

        // 2. Load container, extract bitfield value
        match container_size {
            4 => {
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
                                base: Some(0),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                ));
            },
            8 => {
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
                ));
            },
            2 => {
                self.emit_insn(&Insn::mov_rm_mem(true, Width::B16, 0, 0, 0));
                // movzwq eax, eax
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    0,
                ));
            },
            1 => {
                // movzbq al, al
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    0,
                ));
            },
            _ => {},
        }
        // SSO 大端：容器按大端解释后再提取位域值。
        if sso {
            self.emit_sso_byteswap(0, container_size);
        }
        if bit_off > 0 {
            // shr rax, imm8 (Shift typed 总是 Some). 基线 raw_bytes 用
            // 0x48 C1 E8 ib (/5 = SHR); 位域提取先逻辑右移再按 bw 掩码.
            let insn = Insn::new(
                X86_64Opcode::Shift {
                    op: crate::codegen::x86_64::opcode::ShiftOp::Shr,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(0, Width::B64),
                    amount: crate::codegen::x86_64::opcode::ShiftAmount::Imm8(bit_off as u8),
                },
                &[],
            );
            self.emit_insn(&insn);
        }
        if bw < 64 {
            let mask = (1u64 << bw) - 1;
            if mask <= 0x7FFFFFFF {
                // 掩码可符号扩展到 32 位：and rax, imm32 (48 25 <imm32 LE>)
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::And,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(0, Width::B64),
                        src: OpcodeOperand::Imm(mask as i64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_acc_imm32_b64_acc(0x25, mask as i32));
                }
            } else if mask <= 0xFFFFFFFF {
                // 掩码 fits 32 位零扩展：mov ecx, mask; and rax, rcx
                // MovRm B64+Imm 会自动选择 48 B9 + imm32 零扩展短形式 (7 bytes).
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(mask as i64),
                    },
                    &[],
                ));
                // 收敛到 AluRm{And, B64, rax, rcx}.
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::And,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(0, Width::B64),
                        src: OpcodeOperand::Reg(1, Width::B64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::And,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        1,
                    ));
                }
            } else {
                // 掩码 > 32 位：movabs rcx, mask; and rax, rcx
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(mask as i64),
                    },
                    &[],
                ));
                // 收敛到 AluRm{And, B64, rax, rcx}.
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::And,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(0, Width::B64),
                        src: OpcodeOperand::Reg(1, Width::B64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::And,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        1,
                    ));
                }
            }
        }
        // rax = old bitfield value
        self.emit_insn(&Insn::mov_rm_mem(false, Width::B64, 0, 13, old_slot)); // save old

        // 3. Compute new value
        self.emit_inc_dec_reg(0, is_inc, 1);
        if bw < 64 {
            let mask = (1u64 << bw) - 1;
            if mask <= 0x7FFFFFFF {
                // and rax, imm32 (48 25 <imm32 LE>)
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::And,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(0, Width::B64),
                        src: OpcodeOperand::Imm(mask as i64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_acc_imm32_b64_acc(0x25, mask as i32));
                }
            } else if mask <= 0xFFFFFFFF {
                // MovRm B64+Imm 会自动选择 48 B9 + imm32 零扩展短形式.
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(mask as i64),
                    },
                    &[],
                ));
                // 收敛到 AluRm{And, B64, rax, rcx}.
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::And,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(0, Width::B64),
                        src: OpcodeOperand::Reg(1, Width::B64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::And,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        1,
                    ));
                }
            } else {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Imm(mask as i64),
                    },
                    &[],
                ));
                // 收敛到 AluRm{And, B64, rax, rcx}.
                let insn = Insn::new(
                    X86_64Opcode::AluRm {
                        op: AluOp::And,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(0, Width::B64),
                        src: OpcodeOperand::Reg(1, Width::B64),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::And,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        1,
                    ));
                }
            }
        }
        // rax = new bitfield value
        self.emit_insn(&Insn::mov_rm_mem(false, Width::B64, 0, 13, new_slot)); // save new

        // 4. Write back: RMW on container
        // Reload address into rcx
        self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, 1, 13, addr_slot)); // rcx = addr
                                                                               // Load container into rcx
        match container_size {
            4 => {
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
                                base: Some(1),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                ));
            },
            8 => {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(1),
                                index: None,
                                seg: None,
                            },
                        ),
                    },
                    &[],
                ));
            },
            2 => {
                self.emit_insn(&Insn::mov_rm_mem(true, Width::B16, 1, 1, 0));
                // movzwq ecx, ecx
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    1,
                ));
            },
            1 => {
                // movzbq cl, cl
                self.emit_insn(&Insn::mov_ext(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    1,
                ));
            },
            _ => {},
        }
        // SSO 大端：容器按大端解释（写回前面再翻回内存字节序）。
        if sso {
            self.emit_sso_byteswap(1, container_size);
        }
        // Clear target bits
        let bf_mask = if bw >= 64 { u64::MAX } else { (1u64 << bw) - 1 };
        let inv_mask = !(bf_mask << bit_off);
        if (inv_mask as u32 as i32 as i64 as u64) == inv_mask {
            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 1, inv_mask as i64));
        } else {
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                    rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        8,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Imm(inv_mask as i64),
                },
                &[],
            ));
            // AluRm{And, B64, rcx, r8} (typed 总是 Some).
            let insn = Insn::new(
                X86_64Opcode::AluRm {
                    op: AluOp::And,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(1, Width::B64),
                    src: OpcodeOperand::Reg(8, Width::B64),
                },
                &[],
            );
            self.emit_insn(&insn);
        }
        // Load new value into rdx, shift, OR
        self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, 2, 13, new_slot)); // rdx = new val
        if bit_off > 0 {
            // shl rdx, imm8 (Shift typed 总是 Some).
            let insn = Insn::new(
                X86_64Opcode::Shift {
                    op: crate::codegen::x86_64::opcode::ShiftOp::Shl,
                    width: Width::B64,
                    dst: OpcodeOperand::Reg(2, Width::B64),
                    amount: crate::codegen::x86_64::opcode::ShiftAmount::Imm8(bit_off as u8),
                },
                &[],
            );
            self.emit_insn(&insn);
        }
        // 收敛到 AluRm{Or, B64, rcx, rdx}.
        let insn = Insn::new(
            X86_64Opcode::AluRm {
                op: AluOp::Or,
                width: Width::B64,
                dst: OpcodeOperand::Reg(1, Width::B64),
                src: OpcodeOperand::Reg(2, Width::B64),
            },
            &[],
        );
        if !self.emit_insn(&insn) {
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Or,
                crate::codegen::shared::asm_operand::Width::B64,
                1,
                2,
            )); // or rcx, rdx
        }
        // Store container back. 基线 raw: addr 在 rax(0), 合并值在 rcx(1):
        //   sz=4: 89 08 = mov %ecx, (%rax);  sz=2: 66 89 01 = mov %ax,(%rcx) 特例见下
        //   sz=1: 88 08 = mov %cl,(%rax);    sz=8: 48 89 01 = mov %rcx,(%rcx) 特例见下
        // SSO 大端：写回前把解码值翻成内存字节序。
        if sso {
            self.emit_sso_byteswap(1, container_size);
        }
        self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, 0, 13, addr_slot)); // rax = addr
        match container_size {
            4 => {
                self.emit_insn(&Insn::mov_rm_mem(false, Width::B32, 1, 0, 0));
            },
            8 => {
                self.emit_insn(&Insn::mov_rm_mem(false, Width::B64, 1, 0, 0));
            },
            2 => {
                self.emit_insn(&Insn::mov_rm_mem(false, Width::B16, 1, 0, 0));
            },
            1 => {
                self.emit_insn(&Insn::mov_rm_mem(false, Width::B8, 1, 0, 0));
            },
            _ => {},
        }

        // 5. Set return value
        if is_pre {
            // Return new value
            self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, 0, 13, new_slot)); // rax = new
            if dst != 0 {
                self.mov(dst, 0);
            }
        } else {
            // Return old value
            self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, 0, 13, old_slot)); // rax = old
            if dst != 0 {
                self.mov(dst, 0);
            }
        }
        // 结果值要按 C 的规定归约到**位域类型**：`int sb:4` 的新值 8 读回是 -8，
        // 旧值 -8 参与运算时也是 -8。上面两步的 `and mask` 只是零截断（容器写回要的
        // 就是那几位），有符号位域的表达值因此差一个符号扩展。写回内存的位模式不受
        // 影响（那几位本来就一样），错的只是 `++v.sb` / `v.sb--` 这类**结果值** ——
        // 实测 `v.sb=7; r=++v.sb;` 里 dcc 给 r=8 而 gcc 给 r=-8。与 `dispatch.rs`
        // 位域读取路径的符号扩展同一口径：shl/sar 各 `64-bw`。
        if signed && bw < 64 {
            let shift = (64 - bw) as u8;
            use crate::codegen::x86_64::opcode::{ShiftAmount, ShiftOp};
            for (op, op_ext) in [
                (ShiftOp::Shl, 4u8),
                (ShiftOp::Sar, 7u8 /* sar r/m64, imm8 (C1 /7) */),
            ] {
                let insn = Insn::new(
                    X86_64Opcode::Shift {
                        op,
                        width: Width::B64,
                        dst: OpcodeOperand::Reg(dst, Width::B64),
                        amount: ShiftAmount::Imm8(shift),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::shift_reg_imm8_c1_b64(op_ext, dst, shift));
                }
            }
        }
        self.bf_rmw_depth -= 1;
    }

    /// 增量/减量单个寄存器 (ADD/SUB reg, immediate)
    /// `pub(crate)`：`lvalue.rs` 的「自增与解引用合成」那条快路径（`DCC_POSTINC_FOLD`）要
    /// 发的是**同一个** `add/sub 家号, 步进`，不能两边各写一份字节。语义未变。
    pub(crate) fn emit_inc_dec_reg(&mut self, dst: u8, is_inc: bool, step: i32) {
        let op_ext = if is_inc { 0u8 } else { 5u8 };
        use crate::codegen::x86_64::emit::gas::{dec_imm as gas_dec_imm, REG64 as GAS_REG64};
        let mnem = if is_inc { "add" } else { "sub" };
        let reg_name = GAS_REG64[(dst & 15) as usize];
        let imm = gas_dec_imm(step as i64);
        let gas = format!("{mnem} {imm}, {reg_name}");
        self.emit_insn(&Insn::alu_rm_reg_imm32_b64_full_gas(op_ext, dst, step, &gas));
    }

    /// 浮点增量/减量：x87 或 SSE 路径，把 lvalue 的值 ±1.0 写回
    fn gen_float_inc_dec(&mut self, lv: &Expr, dst: u8, is_pre: bool, is_inc: bool, ty: &Type) {
        // 展开 Imaginary 内型，与 gen_float_load / gen_float_store 保持口径。
        let eff_ty = match ty {
            Type::Imaginary(inner) => &inner.base,
            _ => ty,
        };
        // 1. 取 lvalue 地址到 rax
        if !self.gen_lvalue_addr(lv, 0) {
            return;
        }
        // 2. 分配栈 scratch：地址 8B + (前缀用) 16B 浮点临时槽（对齐 long double tbyte）
        self.emit_insn(&Insn::sub_rsp_imm(24)); // sub rsp, 24
                                                // 3. 把地址存到 [rsp+16]
        self.emit_insn(&Insn::mov_rm_mem(false, Width::B64, 0, 4, 16)); // mov [rsp+16], rax
                                                                        // 4. 从 [rax] 按类型加载当前值到 xmm0 / st(0)
        if self.float_in_st0(eff_ty) {
            // x87 路径：fld tbyte / qword / dword [rax]
            self.emit_load_scalar_float_at(eff_ty, 0); // st(0) = old
        } else {
            // SSE 路径：movss / movsd [rax], xmm0
            self.emit_load_scalar_float_at(eff_ty, 0); // xmm0 = old
        }
        // 5. 后自增/后自减：把旧值保存到 scratch 槽（[rsp..]，8 字节足够）
        if !is_pre {
            if self.float_in_st0(eff_ty) {
                // fstp tbyte / qword / dword [rsp]
                if matches!(eff_ty, Type::LongDouble) {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FstpMem { width: 10 },
                        4,
                        0,
                    )); // fstp tbyte [rsp]
                } else if matches!(eff_ty, Type::Float) {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FstpMem { width: 4 },
                        4,
                        0,
                    )); // fstp dword [rsp]
                } else {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FstpMem { width: 8 },
                        4,
                        0,
                    )); // fstp qword [rsp]
                }
                // 重新加载回 st(0)（因为 fstp 弹出栈）
                if matches!(eff_ty, Type::LongDouble) {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FldMem { width: 10 },
                        4,
                        0,
                    )); // fld tbyte [rsp]
                } else if matches!(eff_ty, Type::Float) {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FldMem { width: 4 },
                        4,
                        0,
                    )); // fld dword [rsp]
                } else {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FldMem { width: 8 },
                        4,
                        0,
                    )); // fld qword [rsp]
                }
            } else if matches!(eff_ty, Type::Float) {
                self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SS, 0, 0)); // movss [rsp], xmm0
            } else {
                self.emit_insn(&Insn::simd_mov_mem(true, SimdWidth::SD, 0, 0)); // movsd [rsp], xmm0
            }
        }
        // 6. 计算 new = old ± 1.0
        // 先把 1.0 常数加载到 xmm1 / st(1)
        if self.float_in_st0(eff_ty) {
            // x87 路径：fld1 → st(0)=1.0, st(1)=old
            self.emit_insn(&Insn::x87_fixed(0xD9, 0xE8)); // fld1
                                                          // 现在 st(0)=1.0, st(1)=old
            if is_inc {
                self.emit_insn(&Insn::x87_fixed(0xDE, 0xC1)); // faddp: st(1) += st(0), pop → st(0)=old+1
            } else {
                // fsubrp: st(1) = st(0) - st(1) = 1.0 - old, 不对。要 old - 1.0.
                // 用 fsubp: st(1) = st(1) - st(0) = old - 1.0, pop
                self.emit_insn(&Insn::x87_fixed(0xDE, 0xE9)); // fsubp: st(1) = st(1) - st(0), pop
            }
        } else {
            // SSE 路径：先把 old 移到 xmm1，再加载 1.0 到 xmm0
            self.emit_insn(&Insn::movapd_xmm(1, 0)); // movapd xmm1, xmm0 (old)
            let c = crate::ast::FloatConst::from_int(eff_ty, 1);
            self.gen_float_imm_load(c, eff_ty); // xmm0 = 1.0
                                                // 现在 xmm0=1.0, xmm1=old
            if is_inc {
                // xmm1 = xmm1 + xmm0 = old + 1.0
                if matches!(eff_ty, Type::Float) {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Add, SimdWidth::SS, 1, 0));
                    // addss xmm1, xmm0
                } else {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Add, SimdWidth::SD, 1, 0));
                    // addsd xmm1, xmm0
                }
                // 把结果移回 xmm0
                self.emit_insn(&Insn::movapd_xmm(0, 1)); // movapd xmm0, xmm1
            } else {
                // xmm1 = xmm1 - xmm0 = old - 1.0
                if matches!(eff_ty, Type::Float) {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sub, SimdWidth::SS, 1, 0));
                    // subss xmm1, xmm0
                } else {
                    self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Sub, SimdWidth::SD, 1, 0));
                    // subsd xmm1, xmm0
                }
                self.emit_insn(&Insn::movapd_xmm(0, 1)); // movapd xmm0, xmm1
            }
        }
        // 7. 写回 [rax] = new。地址在 [rsp+16]，先加载到 rax
        self.emit_insn(&Insn::mov_rm_mem(true, Width::B64, 0, 4, 16)); // rax = [rsp+16]
                                                                       // 8. 按类型存
        self.emit_store_scalar_float_at(eff_ty, eff_ty, 0); // 把 xmm0/st(0) 写到 [rax]
                                                            // x87 路径的 store 是 `fstp` (弹栈): 前缀表达式的值约定在 st(0),
                                                            // 弹空之后调用方 (如实参暂存 `fstpt (%rsp)`) 会从空 x87 栈弹出
                                                            // indefinite NaN —— `g (++v5)` 传 -nan (va-arg-pack-1 case 1)。
                                                            // 从刚写回的槽重新 fld, 让新值留在 st(0)。
        if is_pre && self.float_in_st0(eff_ty) {
            self.emit_x87_fld_at(0, 0, eff_ty); // fld tbyte [rax]
        }
        // 9. 清理栈
        self.emit_insn(&Insn::add_rsp_imm(24)); // add rsp, 24
                                                // 10. 设置返回值
        if is_pre {
            // 前缀：返回新值（已在 xmm0 / st(0)）
            // 若 dst != 0 且是 SSE 路径，值已在 xmm0，不需要 GP 搬运
            // 但若调用方期望在 GP 寄存器？ 浮点 rvalue 约定就是 xmm0/st(0)，不动
            let _ = dst;
        } else {
            // 后缀：返回旧值，需要重新加载到 xmm0 / st(0)
            // 旧值存在 [rsp-24]... 我们已经 add rsp,24 了，所以从 [rsp] 重新读会越界
            // 改为：在 add rsp 之前就把旧值搬到 xmm0 / st(0)
            // 重排：
            // 上面 step 9 提前到这里之前先处理后缀返回
            // 为了简单：对后缀路径，我们刚才把旧值存到了 [rsp]，现在把它读出来
            // 注意：上面已经 sub rsp,24 + add rsp,24 了，但 [rsp-24] 那块是红区（x86_64 上函数内部 [rsp-128] 是红区安全），
            // 直接从 [rsp-24] 读
            if self.float_in_st0(eff_ty) {
                if matches!(eff_ty, Type::LongDouble) {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FldMem { width: 10 },
                        4,
                        -24,
                    )); // fld tbyte [rsp-24]
                } else if matches!(eff_ty, Type::Float) {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FldMem { width: 4 },
                        4,
                        -24,
                    )); // fld dword [rsp-24]
                } else {
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FldMem { width: 8 },
                        4,
                        -24,
                    )); // fld qword [rsp-24]
                }
                // 此时 st(0) = old, st(1) 已被 pop（faddp/fsubp 后只剩结果，但结果已被写到内存
                // 现在 st(0) 是旧值，正是我们要的
            } else if matches!(eff_ty, Type::Float) {
                self.emit_insn(&Insn::simd_mov_mem_base(false, SimdWidth::SS, 0, 4, -24));
            // movss xmm0, [rsp-24]
            } else {
                self.emit_insn(&Insn::simd_mov_mem_base(false, SimdWidth::SD, 0, 4, -24));
                // movsd xmm0, [rsp-24]
            }
        }
    }

    /// 长双精度增量/减量：x87 FPU 路径 - 占位符
    fn gen_long_double_inc_dec(&mut self, _lv: &Expr, _dst: u8, _is_pre: bool, _is_inc: bool) {
        unimplemented!("long double inc/dec not yet implemented");
    }
}
