// src/codegen/x86_64/emit/expr/cast.rs
// Expr::Cast arm 的 codegen (gen_expr 中的显式类型转换分支, 含 vector
// 复合字面量、同宽 bitcast、指针/数组 decay、整数/浮点窄扩展等)。
// 本文件由 mod.rs 逐字搬迁而来 (batch 4f): arm body 原样剪切进 `impl Codegen`
// 新方法 `gen_expr_cast`, 语义 diff 为 0。旧影子 `gen_cast_expr` 自由函数一并作废。

use crate::ast::{BinOp, Expr, FloatConst, Type};
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::{AggDst, Codegen};

impl Codegen {
    /// [conv.bool]/1 的**运行期唯一实现**：把任意标量折成 0/1。
    ///
    /// 这里不写第四条「判零」序列 —— 把转换**表示成一次与同类型零的 `Ne`**，于是
    /// 整型、指针、SSE 浮点、x87 `long double` 全部复用既有的比较通路（C++ 降级层的
    /// `IrLowerer::normalize_truth` 说的是同一条规则，两侧都不另立宽度表）。
    /// 形状不认识（`_Complex` / `Vector` / 聚合）返回 `false`，由调用方维持原路径 ——
    /// 绝不猜。
    fn gen_bool_convert(&mut self, e: &Expr, dst: u8) -> bool {
        let span = Self::expr_span(e).clone();
        let src = e.ty();
        let zero = match &src {
            Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Char16
            | Type::Char32
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::Int128
            | Type::UInt128
            | Type::BitInt { .. }
            | Type::Enum(..) => Expr::Int {
                v: 0,
                span: span.clone(),
                ty: src.clone(),
            },
            Type::Ptr(to) => Expr::Int {
                v: 0,
                span: span.clone(),
                ty: Type::Ptr(to.clone()),
            },
            Type::Float => Expr::Float {
                c: FloatConst::F32(0.0),
                span: span.clone(),
                ty: Type::Float,
            },
            Type::Double => Expr::Float {
                c: FloatConst::F64(0.0),
                span: span.clone(),
                ty: Type::Double,
            },
            Type::LongDouble => Expr::Float {
                c: FloatConst::LongDouble(crate::float80::from_f64(0.0)),
                span: span.clone(),
                ty: Type::LongDouble,
            },
            _ => return false,
        };
        let cmp = Expr::Binop {
            op: BinOp::Ne,
            l: Box::new(e.clone()),
            r: Box::new(zero),
            span: span.clone(),
            ty: Type::Int,
        };
        self.gen_expr(&cmp, dst);
        true
    }

    /// gen_expr 中 Expr::Cast arm 的搬迁体, 逐字复制, 未改逻辑。
    pub fn gen_expr_cast(&mut self, ty: &Type, e: &Expr, dst: u8) {
        // 转型到 `void`：值被丢弃，只需为副作用求值。
        //
        // 以前没有这条分支，`((void)0)`（`lua_assert` 在 NDEBUG 下的展开、
        // `cast_void(x)` 里那个常量尾巴）会一路走到通用路径，发一条 `mov rax, 0`
        // 然后丢掉 —— lvm.c 的 `luaV_execute` 里这种死 `mov` 有 1300+ 条，
        // 每条 VM 指令的取指路径上都挂着三条。
        //
        // 内层是常量时整条不发（常量求值没有副作用）；其余照旧求值，
        // 因为 `(void)f()` 必须真的调用 f。**不用** `expr_has_side_effects`
        // 做这个判断：它把 `StmtExpr` 与内置函数当无副作用，而那两类里
        // 完全可能有 call。
        //
        // 以前这里换过 `semantics::discarded_value_needs_code`（结构性黑名单），**已退回**：
        // 发射器只拿得到表达式，拿不到**声明**（`VarDecl::quals`），而「这条读是不是
        // volatile」只能由声明定。实测后果：`(void)(vglob_token)` 这种丢弃值的 volatile 读
        // 被误删（新用例在 -O0 红：对 `vglob_token` 的引用从 1 条变成 0 条）。所以这条规则
        // 住在 AST 层（声明完备的那一层）：`opt.rs` 的 `prune_dead_stores` 另走
        // `discarded_statement_is_dead`，详见。
        if matches!(*ty, Type::Void) {
            if !matches!(e, Expr::Int { .. } | Expr::Char { .. } | Expr::Float { .. }) {
                self.gen_expr(e, dst);
            }
            return;
        }
        // (v4si){...} 复合字面量：parser 降级为 Cast + InitList
        if let (Type::Vector(elem_ty, n), Expr::InitList { inits, .. }) = (ty, e) {
            self.gen_vector_init_rvalue(inits, &elem_ty.base, *n, 0);
            // rax 指向临时槽, 供后续 aggregate_assign 或向量操作使用
            let vec_size = elem_ty.base.size() * n;
            let temp_off = self.vector_temp_base(0, vec_size);
            self.emit_lea_r13(0, temp_off);
            return;
        }
        // `_BitInt(N)`（N < 64）目标：值模型是承载整型，但**语义宽度是 N**。
        // 承载整型的窄化不够（`(signed char)7 == 7`，而 `(_BitInt(3))7 == -1`），
        // 所以整数源先求值到 dst，再按 N 位截断扩回。浮点源仍走下面的承载类型
        // 机械路径（那是 libgcc 浮点→整型转换的入口，暂不在这里二次截断）。
        if let Type::BitInt { bits, unsigned } = ty {
            if *bits < 64 && Self::is_integer_type(&e.ty()) {
                self.gen_expr(e, dst);
                self.gen_bitint_truncate(dst, *bits, !*unsigned);
                return;
            }
        }
        // `_BitInt(N)` 在**类型系统**里保留语义精度（`_Generic`/`wb` 字面量需要），
        // 但值表示就是后端承载它的标准整型（见 `Type::bitint_base`）。这里把两侧
        // 都降级到承载类型后再走既有标量转换机械路径：窄化/符号扩展、浮点转换、
        // 同尺寸 no-op 全部复用，不另开一套。
        let src_ty_base = e.ty().bitint_base().unwrap_or_else(|| e.ty().clone());
        let dst_ty_base = ty.bitint_base().unwrap_or_else(|| ty.clone());
        let src_ty = &src_ty_base;
        let ty = &dst_ty_base;
        // 同内型的 `_Complex` → `_Complex` 不改变值表示: 源已按 complex rvalue
        // 约定交付 (`rax = 分量对地址`), 直接转发。**不能**落
        // `gen_same_size_bitcast` —— 那条把 rax 当**标量值**抄进临时槽, 于是把
        // 地址写进分量对 (`(__complex__ int)4i` 的实部会变成栈地址, 实测
        // `complex_inner_matrix.c` 的 BACK-CX-I 打出 0x7ffc…)。
        if let Type::Complex(dc) = ty {
            if let Type::Complex(sc) = &src_ty {
                if sc.base == dc.base {
                    self.gen_expr(e, dst);
                    return;
                }
            }
        }
        // [conv.bool]/1：到 `bool` 的转换**只有一条实现** —— 与「该类型的零」做不等比较。
        // 过去这条由下面两个通用臂代管：整型/指针走窄化 (`and dst,0xFF`)，浮点走
        // `emit_float_to_unsigned`（截断再 `and 0xFF`），于是 `(bool)3.5` 得 3、
        // `(bool)5` 得 5、`(bool)p` 得地址低字节 —— C 与 C++ 同一实测。
        if matches!(ty, Type::Bool) && self.gen_bool_convert(e, dst) {
            return;
        }
        // 标量整数→向量 (同尺寸): 直接用 movq 将 GP 寄存器值移入 XMM
        // 然后存到临时槽, 供后续 aggregate assign 使用
        if let Type::Vector(_, _) = ty {
            if src_ty.size() == ty.size() && src_ty.size() <= 8 && src_ty.is_int() {
                self.gen_expr(e, dst);
                if dst != 0 {
                    self.mov(0, dst);
                }
                // movq xmm0, rax: 66 REX.W 0F 6E C0
                self.emit_movq_gp_to_xmm(0, 0);
                // 存 xmm0 到临时槽, 供后续 aggregate assign 从内存读
                let vec_size = ty.size();
                let temp_off = self.vector_temp_base(0, vec_size);
                // movq [r13+temp_off], xmm0: 66 REX.B 0F D6 /r (store)
                // 位移可能超出 8 位, 用 mod=10 (32-bit disp)
                // ModRM: mod=10, reg=xmm0(000), r/m=100(SIB)
                // SIB: scale=00, index=100(none), base=101(r13) + REX.B
                let rex = 0x41; // REX.B for r13
                self.emit_insn(&Insn::raw_bytes(&[0x66, rex, 0x0F, 0xD6, 0x84, 0x25]));
                self.emit_insn(&Insn::raw_bytes(&(temp_off as i32).to_le_bytes()));
                // rax = 临时槽地址 (供后续使用)
                self.emit_lea_r13(0, temp_off);
                return;
            }
        }
        // 向量→标量整数 (同尺寸): 从向量内存加载到 GP 寄存器
        // 关键: vector 可能 < 8B, 不能固定 movq 读 8 字节 (读到垃圾).
        // 改为按 vector 实际 size 直接 load 到 GP, 再 zero-extend 到 64 位.
        if let Type::Vector(_, _) = src_ty {
            if src_ty.size() == ty.size() && ty.size() <= 8 && ty.is_int() {
                // 取 vector 地址到 rax (rvalue 先物化到临时槽)
                if !self.gen_lvalue_addr(e, Self::EVAL_BASE) {
                    self.gen_expr(e, Self::EVAL_BASE);
                    let toff = self.vector_temp_base(0, src_ty.size());
                    self.emit_lea_r13(0, toff);
                }
                // rax = vector 内存地址, 按实际 size 加载到 rax
                let sz = src_ty.size();
                match sz {
                    1 => {
                        // movzx eax, byte [rax] via MovExt mem typed.
                        self.emit_insn(&Insn::mov_ext_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B8,
                            crate::codegen::shared::asm_operand::Width::B32,
                            0,
                            0,
                            0,
                        ));
                    },
                    2 => {
                        // movzx eax, word [rax] via MovExt mem typed.
                        self.emit_insn(&Insn::mov_ext_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B16,
                            crate::codegen::shared::asm_operand::Width::B32,
                            0,
                            0,
                            0,
                        ));
                    },
                    4 => {
                        // mov eax, dword [rax] (自动 zero-extend 到 64 位)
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
                        // mov rax, qword [rax] (64 位无 truncation)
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
                    _ => {
                        // 更大? 不可能, 条件已限定 <= 8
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
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
                return;
            }
        }
        // 标量 → _Complex (C6.3.1.8p1): 实部 = 转换后的标量, 虚部 = +0
        // 旧实现在这条轴上没有任何臂, 两种坏法:
        //   1) 源与目标恰好同宽 (`double` → `_Complex float` 都是 8B) 被
        //      [`Self::gen_same_size_bitcast`] 当成对象表示重铸接走 —— 语义是
        //      数值转换而非位拷贝, 且该路径要向量临时带, 在没有向量带的函数里
        //      直接触发 `vec_temp` 断言 (实测 `f((CF)d)` 编译期 panic);
        //   2) 其余尺寸落末尾 `_ => {}` 什么也不发, 消费端去读
        //      `complex_result_off()` 里从未写过的带 (实测 `(T)1` 作实参:
        //      `_Complex float/double` 实部恒 0, `_Complex long double` 读到
        //      x87 indefinite `-nan`)。
        // compat/struct-by-value-18 的 `checkScld1 (g1sScld1, (Sclcd1)1)` 即此。
        // 动作与下面 `_Complex → _Complex` 同源: 按目标复数类型赋值一次
        // (标量源的虚部补 +0 由 `gen_aggregate_assign_to` 承担, 与 `=` 共用),
        // 再按 complex rvalue 约定交付 (rax = 复数结果带地址)。
        if let Type::Complex(ref _dst_c) = ty {
            // 标量 → 复数对所有内型同一条轴（含整数内型 `_Complex short/int`）：
            // 值语义都是「实部 = 转换后的标量、虚部 = +0」，交付都是同一份
            // complex rvalue 约定（`result_off` + rax = 带地址，见 aggregate.rs
            // 整数内型分支）。旧写法只接管浮点内型，整数内型落到
            // `gen_same_size_bitcast`：它只是把标量的字节抄进临时槽再按 2×inner
            // 宽读回 —— 虚部是槽里的残值（`(_Complex short)1` 实部 1、虚部垃圾），
            // 且该路径要向量临时带，在没有向量类型的函数里直接 panic
            // （compat/struct-by-value-12_x 的 `init(&g, (_Complex short)1)` 即此）。
            let src_is_scalar = (Self::is_integer_type(src_ty)
                && !matches!(src_ty, Type::Int128 | Type::UInt128))
                || matches!(src_ty, Type::Float | Type::Double | Type::LongDouble);
            if src_is_scalar {
                // 目标直接就是帧底的**复数结果带** (`complex_result_off`): 它本来
                // 就是本函数内 complex rvalue 的交付位置 (binop/字面量/Call 返回
                // 都写这里), 不需要再申请一个临时槽再搬一次。
                // 帧预算的静态扫描 (`sret_bytes_expr` 的 leaf 登记) 只按「一次
                // 复杂物化」32B 给这条叶子记账 —— 多申请一个槽会当场 E1128
                // (实测 `CL h = (CL)d;` 预算 32B、实际要 96B)。
                let band_off = self.complex_result_off();
                let cdst = AggDst::Local {
                    off: band_off,
                    vla: None,
                };
                self.gen_aggregate_assign_to(&cdst, ty, e);
                // 收尾与 `_Complex → _Complex` 同一约定 (f/d 把实部重载回
                // xmm0、rax = 复数带地址); `dst` 已在带上, 那次 rep movsb 是
                // 源==目的的空搬, 保留它避免另开一条交付路径。
                self.finish_complex_assign_value(&cdst, ty);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                return;
            }
        }
        // _Complex → _Complex: 逐分量算术转换 (C6.3.1.8p4)
        // 复数的**元素类型参与值表示**, 不像对象表示那样可整体位拷贝/位重铸:
        // `_Complex float` 拓宽到 `_Complex double` 必须对实部、虚部各做一次
        // cvtss2sd。旧实现在这条轴上没有任何臂: 同宽 (如 `_Complex int` →
        // `_Complex float`) 落 `gen_same_size_bitcast` 做位重铸, 不同宽落末尾
        // `_ => {}` 空操作 —— 两者都是「把源分量的位模式当成目标分量的位模
        // 式」, 于是 `cimag(zf)` (libm 形参是 `_Complex double`) 把 1.25f 与
        // 2.5f 的位模式读成一个 double (5.39e-315)。
        // 动作只有一个: 按目标复数类型**赋值**一次。分量宽度与精度转换全部
        // 委托 `gen_aggregate_assign_to` (复数分量转换的单一真源, 与 `=` 运算
        // 共用), 本站点不重复实现任何宽度/精度判据; 交付沿用 complex rvalue
        // 统一约定 (`finish_complex_assign_value`: 实部 @ `complex_result_off`、
        // 虚部 @ +inner、rax = 该带地址、f/d 再按目标内型重载实部到 xmm0)。
        //
        // D344 —— 判据只有 `complex_src_needs_convert` 一份 (标量源也返回 true)。
        // 本站之前这里就地重写了一张「源内型 ≠ 目标内型」的表, 于是**标量 →
        // `_Complex` 的显式转换** (`(__complex__ double)5`, GNU 的实部取该值、
        // 虚部取 0) 整个从这条门漏掉: 同宽的落 `gen_same_size_bitcast` 位重铸,
        // 不同宽的落末尾空操作, 实测 `_Complex double a = (__complex__ double)5;`
        // 交 `0.00000 0.00000` (隐式同形 `= 5` 一直是对的 —— 它走的是赋值那侧的
        // 同一个判据), 而 `int x = (__complex__ int)3;` 因为带着一个从未物化的
        // 复数对继续走取实部那条轴, 当场 `rc=139`。
        //
        // 但「同宽的聚合/向量源」不在这条轴上: `(float _Complex) v2si_var` 是
        // **位模式**交付 (两个 4 字节元素就是复数那两个分量, gcc 实测给 3.0/4.0),
        // 不是值转换 —— 交 `gen_same_size_bitcast`。判据按源的类别划, 不按尺寸猜。
        let src_is_value = !matches!(
            src_ty,
            Type::Vector(_, _)
                | Type::Array(_, _)
                | Type::Struct(..)
                | Type::Union(..)
                | Type::Func(_, _)
        );
        if src_is_value && Self::complex_src_needs_convert(ty, src_ty.clone()) {
            let (Some(dst_c), Some(si)) = (
                match ty {
                    Type::Complex(ref c) | Type::Imaginary(ref c) => Some(c),
                    _ => None,
                },
                match src_ty {
                    Type::Complex(ref c) | Type::Imaginary(ref c) => Some(c.base.clone()),
                    _ => None,
                },
            ) else {
                let slot = self.alloc_sret_slot(ty.size().max(16));
                let cdst = AggDst::Local {
                    off: slot,
                    vla: None,
                };
                self.gen_aggregate_assign_to(&cdst, ty, e);
                self.finish_complex_assign_value(&cdst, ty);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                return;
            };
            {
                if si == dst_c.base {
                    // 同一内型: 无需任何转换, 直接按 complex rvalue 约定交付
                    // (gen_expr 已把分量写到 result_off、rax = 带地址)。
                    // 旧写法落到 `gen_same_size_bitcast`: 那里拿**向量临时带**
                    // 当重铸槽, 在没有向量类型的函数里直接触发 `vec_temp`
                    // 断言 (实测 `(CI)(6+8i)` 编译期 panic)。
                    self.gen_expr(e, dst);
                    return;
                }
                if si != dst_c.base {
                    let slot = self.alloc_sret_slot(ty.size().max(16));
                    let cdst = AggDst::Local {
                        off: slot,
                        vla: None,
                    };
                    self.gen_aggregate_assign_to(&cdst, ty, e);
                    self.finish_complex_assign_value(&cdst, ty);
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                    return;
                }
            }
            return;
        }
        // D336：`_Complex` → 标量的**显式**转换与隐式交付同一条轴、同一个出处
        // （`complex_to_scalar_take_real`：按 GCC 扩展取实部，此后源就是那个内型）。
        // 站上之前这条只有一支 `(Complex, Int|Long|Char|Short)`，它按表达式**形状**
        // 猜实部躺在哪：`Expr::Ident` 用 `var_offset(name)`（全局复数变量在帧里没有
        // 槽，读到的是别的变量的字节）、`Expr::Binop` 假设「实部已在 xmm0」、其余
        // 读 `complex_result_off`；而 `(unsigned)z` / `(double)z` / `(long double)z`
        // 干脆在 IR 校验层就发 `E1008 unsupported cast involving complex type`
        // （gcc 四形全收：实测 `(int)vc=3`、`(double)vc=3.7`、`(long double)vc=3.7`）。
        if matches!(&src_ty, Type::Complex(_))
            && (ty.is_int() || matches!(ty, Type::Float | Type::Double | Type::LongDouble))
        {
            // 求值一次：lvalue 直接取地址，其余按 complex rvalue 约定物化到带里 ——
            // 两种都把「那对内存分量的地址」交付在求值基址上（与
            // `emit_truth_flags_in` 的复数臂、`finish_complex_assign_value` 同一条约定）。
            if !self.gen_lvalue_addr(e, Self::EVAL_BASE) {
                self.gen_expr(e, Self::EVAL_BASE);
            }
            // `bool` 目标是另一条规则：[conv.bool] 用**两个分量**一起判（实测
            // `vc = 0.0+2.5i` 时 gcc `(int)vc=0` 而 `(bool)vc=1`），且上面
            // `gen_bool_convert` 对复数源返回 false（它只会造「与零做 Ne」的整型/
            // 浮点零值），所以这一形必须在这里接进那份唯一判据。
            if matches!(ty, Type::Bool) {
                self.convert_implicit_value_in_reg(0, ty, src_ty);
                if dst != 0 {
                    self.mov(dst, 0);
                }
                return;
            }
            let eff = self.complex_to_scalar_take_real(Self::EVAL_BASE, src_ty, ty);
            if matches!(ty, Type::Float | Type::Double | Type::LongDouble) {
                // 内型 → 目标浮点精度（含 x87↔SSE 换轨），单一真源。
                self.emit_scalar_to_xmm0_if_needed_ty(&eff, ty);
                return;
            }
            if matches!(eff, Type::Float | Type::Double | Type::LongDouble) {
                self.emit_implicit_float_to_int(0, &eff, ty);
            }
            self.reduce_assign_value_to_lvalue(0, ty, &eff);
            if dst != 0 {
                self.mov(dst, 0);
            }
            return;
        }
        // binary128 转换（单一真源）
        // `__float128` 的值通道是 xmm0 的 16 字节，与任何其它浮点类型都不共
        // 通道：x87 只有 80 位、SSE 只有 64 位，都装不下 113 位尾数。因此只要
        // 源或目标之一是 Float128，整条转换就在这里一次完成 —— 由
        // `emit_to_float128` 归一到 xmm0、再由 `emit_from_float128` 落到目标
        // 通道，中间不经过任何中间格式（避免双重舍入）。
        //
        // 必须排在 `gen_same_size_bitcast` **之前**：Float128 与 LongDouble
        // 同为 16 字节，否则会被当成同宽位重铸直接memcpy，把 x87 80-bit 的
        // 位型当成 binary128 读出（静默垃圾）。
        if matches!(src_ty, Type::Float128) || matches!(ty, Type::Float128) {
            self.gen_expr(e, dst);
            self.emit_to_float128(src_ty);
            self.emit_from_float128(ty);
            // 整数结果落在 rax；若调用方要的是别的 GP 寄存器，搬过去。
            // 浮点结果恒在 xmm0 / st(0)，与 `dst` 无关。
            if dst != 0
                && !matches!(ty, Type::Float128 | Type::Float | Type::Double | Type::LongDouble)
            {
                self.mov(dst, 0);
            }
            return;
        }
        if self.gen_same_size_bitcast(e, ty, dst) {
            return;
        }
        // 数组在 cast 中 decay 为首元素地址, 如 (const __m128i *) buf.
        // 直接 gen_expr 会误读数组内容 (mov 而非 lea).
        if matches!(src_ty, Type::Array(_, _)) && self.gen_lvalue_addr(e, dst) {
            return;
        }
        // `long double` 交界转换集中分流（单一真源）
        // 值通道判据只有 `float_in_st0` 一个；st(0) ↔ xmm0 / GP 寄存器的搬运
        // 全部经 special/x87_floating_point.rs 的 Layer0 原语。下面既有的
        // `(LongDouble, 整型)` 分支按 xmm0 取值，所以那一类先收窄再落回原分支。
        let src_is_ld = matches!(src_ty, Type::LongDouble);
        let dst_is_ld = matches!(ty, Type::LongDouble);
        let src_is_num = (Self::is_integer_type(src_ty)
            && !matches!(src_ty, Type::Int128 | Type::UInt128))
            || matches!(src_ty, Type::Float | Type::Double);
        let dst_is_num = (Self::is_integer_type(ty) && !matches!(ty, Type::Int128 | Type::UInt128))
            || matches!(ty, Type::Float | Type::Double);
        let mut src_materialized = false;
        if dst_is_ld && !src_is_ld && src_is_num {
            // → long double：整数 / float / double 精确拓宽到 st(0)（80-bit 是
            // 它们的真超集，不存在舍入）。结果交付在 st(0)，`dst` 寄存器不承载。
            self.gen_expr(e, dst);
            self.emit_operand_to_st0(src_ty, dst);
            return;
        }
        if src_is_ld && !dst_is_ld && dst_is_num {
            self.gen_expr(e, dst); // st(0) = 80-bit 值
            src_materialized = true;
            match ty {
                // 80→64 / 80→32 都是单步舍入，不经中间格式
                Type::Double => {
                    self.emit_x87_to_xmm0();
                    return;
                },
                Type::Float => {
                    self.emit_x87_to_xmm0_f32();
                    return;
                },
                // ld → 整型：先落 f64 到 xmm0，再走下面按 xmm0 取值的既有分支。
                // （80→64→int 存在罕见双舍入边界差，见迁移文档“仍未解决”清单）
                // 例外：64 位 (有/无符号) 直接走 x87 精确整数转换，必须保持
                // st(0) 不动——经 f64 会丢掉 >= 2^52 的精度。
                _ => {
                    if !matches!(ty, Type::ULong | Type::ULongLong | Type::Long | Type::LongLong) {
                        self.emit_x87_to_xmm0();
                    }
                },
            }
        }
        if !src_materialized {
            self.gen_expr(e, dst);
        }
        // 类型转换
        match (&src_ty, ty) {
            // __int128 → 浮点（显式转换）：128 位无法单条 cvtsi2sd，拆分高低
            // 64 位会双重舍入，交 libgcc soft-fp helper 保证全舍入模式正确。
            (
                src @ (Type::Int128 | Type::UInt128),
                Type::Float | Type::Double | Type::LongDouble,
            ) => {
                self.emit_int128_to_float(src, ty);
            },
            (src, Type::Int128 | Type::UInt128) if !matches!(src, Type::Int128 | Type::UInt128) => {
                if dst != 0 {
                    self.mov(0, dst);
                }
                if matches!(
                    src,
                    Type::Bool
                        | Type::UChar
                        | Type::UShort
                        | Type::UInt
                        | Type::ULong
                        | Type::ULongLong
                ) {
                    // xor rdx, rdx via typed opcode.
                    let insn = Insn::new(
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
                    );
                    if !self.emit_insn(&insn) {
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
                    }
                } else {
                    // `DCC_INT32`：`cqo` 只看 rax 的 bit63。4 字节有符号源在新模型里
                    // 只保证低 32 位，负数（bit31=1、bit63=0）会被当成正数 ⇒ 先把
                    // 值符号扩展到 rax，再取高半（`__int128 x = i;` 的 O0 通道）。
                    if super::int32_model() && Self::is_signed_int(src) && src.size() == 4 {
                        self.emit_insn(
                            &Insn::mov_ext(
                                true,
                                crate::codegen::shared::asm_operand::Width::B32,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                            )
                            .with_gas("movsxd %eax, %rax".to_string()),
                        );
                    }
                    self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                        crate::codegen::shared::asm_operand::Width::B64,
                    ));
                }
                if dst != 0 {
                    self.mov(dst, 0);
                }
            },
            // unsigned → signed same-size integer cast:
            // The value in dst is zero-extended (from loading
            // unsigned), but the signed consumer (e.g. idiv)
            // needs sign-extension.  Emit movsxd / movswx /
            // movsbw to re-interpret.
            (Type::UInt, Type::Int) => {
                // movsxd dst, dst (sign-extend 32→64) via MovExt typed.
                use crate::codegen::x86_64::emit::gas::REG32 as GAS_REG32;
                use crate::codegen::x86_64::emit::gas::REG64 as GAS_REG64;
                let gas = format!(
                    "movsxd {}, {}",
                    GAS_REG32[(dst & 15) as usize],
                    GAS_REG64[(dst & 15) as usize]
                );
                let insn = Insn::mov_ext(
                    true,
                    crate::codegen::shared::asm_operand::Width::B32,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                )
                .with_gas(gas);
                self.emit_insn(&insn);
            },
            // signed → unsigned same-size: 截断到类型宽度并零扩展
            // 如 (unsigned int)(signed_expr) 需要确保高位为 0
            (Type::Int, Type::UInt)
            | (Type::Long, Type::ULong)
            | (Type::LongLong, Type::ULongLong) => {
                // mov dst32, dst32 (零扩展 32→64) 或 mov dst64, dst64
                let sz = ty.size();
                if sz <= 4 {
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B32,
                        dst,
                        dst,
                    ));
                }
                // 64-bit: 无需处理 (已经是 64 位)
            },
            (Type::UShort, Type::Short) => {
                // movswl dst, dst (sign-extend 16→32, zero-extend to 64)
                self.emit_insn(&Insn::mov_ext(
                    true,
                    crate::codegen::shared::asm_operand::Width::B16,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
            },
            (Type::UChar, Type::SChar | Type::Char) => {
                // movsbl dst, dst (sign-extend 8→32, zero to 64)
                self.emit_insn(&Insn::mov_ext(
                    true,
                    crate::codegen::shared::asm_operand::Width::B8,
                    crate::codegen::shared::asm_operand::Width::B64,
                    dst,
                    dst,
                ));
            },
            // int → float/double
            // 源整数值由 gen_expr(e, dst) 求值到 dst 寄存器,
            // 转换指令必须读取 dst (而非固定 rax), 否则嵌套在
            // Binop 右操作数 (dst=rcx 等) 时会读到错误寄存器.
            (
                src @ (Type::Int
                | Type::Long
                | Type::LongLong
                | Type::Char
                | Type::SChar
                | Type::Short),
                Type::Float,
            ) => {
                // cvtsi2ss xmm0, dst via typed Cvt2Sd. 字节与 disasm 输出均与
                // 手写 raw_with_gas 路径逐条等价 (encoder 只在 wide||dst>=8 时发 REX).
                let wide = matches!(src, Type::Long | Type::LongLong);
                if wide {
                    self.emit_insn(&Insn::cvt2sd_reg(
                        true,
                        crate::codegen::x86_64::opcode::SimdWidth::SS,
                        0,
                        dst,
                    ));
                } else {
                    self.emit_insn(&Insn::cvt2sd_reg_b32(
                        true,
                        crate::codegen::x86_64::opcode::SimdWidth::SS,
                        0,
                        dst,
                    ));
                }
            },
            (
                src @ (Type::Int
                | Type::Long
                | Type::LongLong
                | Type::Char
                | Type::SChar
                | Type::Short),
                Type::Double | Type::LongDouble,
            ) => {
                // cvtsi2sd xmm0, dst via typed Cvt2Sd. 同上字节等价.
                let wide = matches!(src, Type::Long | Type::LongLong);
                if wide {
                    self.emit_insn(&Insn::cvt2sd_reg(
                        true,
                        crate::codegen::x86_64::opcode::SimdWidth::SD,
                        0,
                        dst,
                    ));
                } else {
                    self.emit_insn(&Insn::cvt2sd_reg_b32(
                        true,
                        crate::codegen::x86_64::opcode::SimdWidth::SD,
                        0,
                        dst,
                    ));
                }
                // long double 的值通道是 st(0), 不是 xmm0。cvtsi2sd 只把 (double)int
                // 放进 xmm0; 若不搬到 st(0), 消费端 emit_store_scalar_float_at 见
                // src_ty==LongDouble 会以为值已在 st(0) 而跳过搬运, 随后 fstp tbyte
                // 从**空** x87 栈弹寄存器 → indefinite QNaN (局部 `ld = (ld)int`
                // 静默变 NaN, 实测 fp-int-convert 的 (signed char)0→_Float64x=-nan)。
                // 补一步 xmm0→st(0) (double 精度, 与 dcc 的 long double 运算精度一致)。
                if matches!(ty, Type::LongDouble) {
                    self.emit_xmm0_to_st0(&Type::Double);
                }
            },
            // float/double → int
            // 浮点值按约定在 xmm0, 转换结果必须写入 dst 寄存器,
            // 否则嵌套在 Binop 右操作数 (dst=rcx) 时结果被覆盖.
            (
                Type::Float,
                Type::Int | Type::Long | Type::LongLong | Type::Char | Type::SChar | Type::Short,
            ) => {
                // cvttss2si dst, xmm0 (F3 0F 2C /r)
                let wide = matches!(ty, Type::Long | Type::LongLong);
                // cvt 的 REX 只在真的扩了字段时才发：`0x40 | 0 | 0` 是什么也不扩的裸前缀，
                // 多占一字节并被 objdump 标成 `rex cvttsd2si`（多余位的唯一读数）。
                let rex = (if wide { 0x08 } else { 0 }) | (if dst >= 8 { 0x04 } else { 0 });
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(
                    dst,
                    if wide { 64 } else { 32 },
                )
                .unwrap_or_else(|| "%eax".to_string());
                let gas = format!("cvttss2si %xmm0, {}", dst_name);
                if rex != 0 {
                    self.emit_insn(&Insn::raw_with_gas(
                        &[0xF3, 0x40 | rex, 0x0F, 0x2C, 0xC0 | ((dst & 7) << 3)],
                        &gas,
                    ));
                } else {
                    self.emit_insn(&Insn::raw_with_gas(
                        &[0xF3, 0x0F, 0x2C, 0xC0 | ((dst & 7) << 3)],
                        &gas,
                    ));
                }
                self.emit_float_to_int_saturate(dst, &Type::Float, wide);
            },
            (
                Type::Double,
                Type::Int | Type::Long | Type::LongLong | Type::Char | Type::SChar | Type::Short,
            ) => {
                // cvttsd2si dst, xmm0 (F2 0F 2C /r)
                let wide = matches!(ty, Type::Long | Type::LongLong);
                // cvt 的 REX 只在真的扩了字段时才发：`0x40 | 0 | 0` 是什么也不扩的裸前缀，
                // 多占一字节并被 objdump 标成 `rex cvttsd2si`（多余位的唯一读数）。
                let rex = (if wide { 0x08 } else { 0 }) | (if dst >= 8 { 0x04 } else { 0 });
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(
                    dst,
                    if wide { 64 } else { 32 },
                )
                .unwrap_or_else(|| "%eax".to_string());
                let gas = format!("cvttsd2si %xmm0, {}", dst_name);
                if rex != 0 {
                    self.emit_insn(&Insn::raw_with_gas(
                        &[0xF2, 0x40 | rex, 0x0F, 0x2C, 0xC0 | ((dst & 7) << 3)],
                        &gas,
                    ));
                } else {
                    self.emit_insn(&Insn::raw_with_gas(
                        &[0xF2, 0x0F, 0x2C, 0xC0 | ((dst & 7) << 3)],
                        &gas,
                    ));
                }
                self.emit_float_to_int_saturate(dst, &Type::Double, wide);
            },
            (
                Type::LongDouble,
                Type::Int | Type::Long | Type::LongLong | Type::Char | Type::SChar | Type::Short,
            ) => {
                let wide = matches!(ty, Type::Long | Type::LongLong);
                // 64 位有符号走精确 x87 整数转换：值仍在 st(0)（上面已跳过
                // emit_x87_to_xmm0），经 f64 会丢掉 >= 2^52 的精度。
                if wide {
                    self.emit_x87_long_double_to_int64(dst);
                    return;
                }
                // long double → 窄整型：值已由上面落成 f64 到 xmm0
                // cvttsd2si dst, xmm0
                // cvt 的 REX 只在真的扩了字段时才发：`0x40 | 0 | 0` 是什么也不扩的裸前缀，
                // 多占一字节并被 objdump 标成 `rex cvttsd2si`（多余位的唯一读数）。
                let rex = (if wide { 0x08 } else { 0 }) | (if dst >= 8 { 0x04 } else { 0 });
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(
                    dst,
                    if wide { 64 } else { 32 },
                )
                .unwrap_or_else(|| "%eax".to_string());
                let gas = format!("cvttsd2si %xmm0, {}", dst_name);
                if rex != 0 {
                    self.emit_insn(&Insn::raw_with_gas(
                        &[0xF2, 0x40 | rex, 0x0F, 0x2C, 0xC0 | ((dst & 7) << 3)],
                        &gas,
                    ));
                } else {
                    self.emit_insn(&Insn::raw_with_gas(
                        &[0xF2, 0x0F, 0x2C, 0xC0 | ((dst & 7) << 3)],
                        &gas,
                    ));
                }
                self.emit_float_to_int_saturate(dst, &Type::LongDouble, wide);
            },
            // float ↔ double
            (Type::Float, Type::Double | Type::LongDouble) => {
                // cvtss2sd xmm0, xmm0 (F3 0F 5A C0)
                self.emit_insn(&Insn::simd_arith_reg(
                    crate::codegen::x86_64::opcode::SimdArithOp::CvtSdSs,
                    crate::codegen::x86_64::opcode::SimdWidth::SS,
                    0,
                    0,
                ));
            },
            (Type::Double | Type::LongDouble, Type::Float) => {
                // cvtsd2ss xmm0, xmm0 (F2 0F 5A C0)
                self.emit_insn(&Insn::simd_arith_reg(
                    crate::codegen::x86_64::opcode::SimdArithOp::CvtSdSs,
                    crate::codegen::x86_64::opcode::SimdWidth::SD,
                    0,
                    0,
                ));
            },
            // unsigned int (<=32bit) → float/double:
            // 零扩展到 64 位后值一定落在 signed int64 正半轴,
            // 可直接用 cvtsi2ss/cvtsi2sd (与 signed 路径相同指令).
            (src @ (Type::Bool | Type::UChar | Type::UShort | Type::UInt), Type::Float) => {
                // 零扩展: 截断到源宽度, 高 32 位自动清零
                self.emit_zero_extend(dst, src);
                // cvtsi2ss xmm0, dst via Cvt2Sd typed (REX.W=0x48|B when dst>=8).
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(dst, 64)
                    .unwrap_or_else(|| "%rax".to_string());
                let gas = format!("cvtsi2ss {}, %xmm0", dst_name);
                let insn =
                    Insn::cvt2sd_reg(true, crate::codegen::x86_64::opcode::SimdWidth::SS, 0, dst)
                        .with_gas(gas);
                self.emit_insn(&insn);
            },
            (
                src @ (Type::Bool | Type::UChar | Type::UShort | Type::UInt),
                Type::Double | Type::LongDouble,
            ) => {
                self.emit_zero_extend(dst, src);
                // cvtsi2sd xmm0, dst via Cvt2Sd typed.
                let dst_name = crate::codegen::x86_64::abi::regnames::att_name_of_num(dst, 64)
                    .unwrap_or_else(|| "%rax".to_string());
                let gas = format!("cvtsi2sd {}, %xmm0", dst_name);
                let insn =
                    Insn::cvt2sd_reg(true, crate::codegen::x86_64::opcode::SimdWidth::SD, 0, dst)
                        .with_gas(gas);
                self.emit_insn(&insn);
            },
            // unsigned long/longlong → float/double:
            // 64 位无符号值可能超过 signed int64 范围.
            // 策略: 检查符号位, 正数直接 cvtsi2ss/sd;
            // 负数 (bit63=1) 先 shr 1, 转换后乘 2.0.
            (Type::ULong | Type::ULongLong, Type::Float) => {
                self.emit_ulong_to_float(dst, false);
            },
            (Type::ULong | Type::ULongLong, Type::Double) => {
                self.emit_ulong_to_float(dst, true);
            },
            // u64 → long double: 直接走 emit_int_to_st0 的 u64 拆半路径 (x87 fild 64位)
            // —— 这是唯一能精确表达整个 u64 范围的通道 (xmm0-f64 只有 53 位尾数).
            (Type::ULong | Type::ULongLong, Type::LongDouble) => {
                self.emit_int_to_st0(ty, dst);
            },
            // float/double → unsigned int (<=32bit):
            // 单一真源 `emit_float_to_unsigned` —— 用 64 位有符号截断转换再按
            // 目标宽度截断 (旧实现在此手写 32 位 cvtt + 饱和, 会把 [2^31,2^32)
            // 夹成 INT_MAX), 负源值钳 0。
            (src @ (Type::Float | Type::Double | Type::LongDouble), Type::Bool) => {
                // 浮点 → _Bool 是 `(value != 0)`（NaN 算真），不是「先截断成整数」：
                // `(_Bool)0.5` 必须为真（gcc 为真，夹具 `boolwide.c`）。
                // 值已在 xmm0（LongDouble 在 `src_is_ld` 段已落 f64，不做二次弹出）。
                self.emit_xmm0_to_bool(dst, src);
            },
            (
                src @ (Type::Float | Type::Double | Type::LongDouble),
                Type::UChar | Type::UShort | Type::UInt,
            ) => {
                // long double 内部为 double, 值已在 xmm0
                self.emit_float_to_unsigned(dst, src, ty);
            },
            // float/double → ulong/ulonglong:
            // cvttss2si/cvttsd2si 结果若为非负即正确;
            // 若为负 (说明原值 > INT64_MAX), 加 2^64 校正.
            (
                src @ (Type::Float | Type::Double | Type::LongDouble),
                Type::ULong | Type::ULongLong,
            ) => {
                // long double 内部为 double, 值已在 xmm0
                self.emit_float_to_unsigned(dst, src, ty);
            },
            // 整数窄化转换: 源类型宽度 > 目标类型宽度时需要截断
            (src, dst_ty) if src.size() > dst_ty.size() => {
                // 目标为无符号小类型: 截断到目标宽度 (零扩展语义)
                // 目标为有符号小类型: 截断后符号扩展
                match dst_ty {
                    Type::Bool => {
                        // `_Bool` 不是「无符号 1 字节整数」：C11 6.3.1.2p1 要求
                        // `(value != 0)` 归一化，而 `and $0xFF` 把 0x200 抹成 0
                        // (: `(_Bool)0x200` 实测得 0，gcc 得 1)。
                        self.emit_normalize_bool(dst);
                    },
                    Type::UChar => {
                        // and dst64, 0xFF via AluRm B64 imm32 typed (REX.W=0x48|B).
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(
                            0x4, /* /4=and */
                            dst, 0xFF,
                        ));
                    },
                    Type::Char | Type::SChar | Type::Short => {
                        // 截断到 8/16 位后符号扩展
                        let bits = dst_ty.size() * 8;
                        if bits == 8 {
                            // movsbq dst, dst (sign-extend 8→64)
                            self.emit_insn(&Insn::mov_ext(
                                true,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                dst,
                            ));
                        } else {
                            // movswq dst, dst (sign-extend 16→64)
                            self.emit_insn(&Insn::mov_ext(
                                true,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                dst,
                            ));
                        }
                    },
                    Type::UShort => {
                        // and dst64, 0xFFFF via AluRm B64 imm32 typed.
                        self.emit_insn(&Insn::alu_rm_reg_imm32_b64(
                            0x4, /* /4=and */
                            dst, 0xFFFF,
                        ));
                    },
                    Type::UInt => {
                        // mov eax, eax (32位零扩展到64位)
                        // via MovRm B32 typed (self-MODRM, REX.R+B=0x05 when dst>=8).
                        use crate::codegen::x86_64::emit::gas::REG32 as GAS_REG32;
                        let gas = format!(
                            "mov {}, {}",
                            GAS_REG32[(dst & 15) as usize],
                            GAS_REG32[(dst & 15) as usize]
                        );
                        let insn = Insn::mov_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B32,
                            dst,
                            dst,
                        )
                        .with_gas(gas);
                        self.emit_insn(&insn);
                    },
                    Type::Int => {
                        // movsxd dst, dst (sign-extend 32→64)
                        // 截断到 32 位后符号扩展, 供后续有符号运算
                        // (如 idiv, cmp) 使用正确的 64 位值.
                        // via MovExt typed (REX.W=1, REX.R+B self-MODRM).
                        use crate::codegen::x86_64::emit::gas::REG32 as GAS_REG32;
                        use crate::codegen::x86_64::emit::gas::REG64 as GAS_REG64;
                        let gas = format!(
                            "movsxd {}, {}",
                            GAS_REG32[(dst & 15) as usize],
                            GAS_REG64[(dst & 15) as usize]
                        );
                        let insn = Insn::mov_ext(
                            true,
                            crate::codegen::shared::asm_operand::Width::B32,
                            crate::codegen::shared::asm_operand::Width::B64,
                            dst,
                            dst,
                        )
                        .with_gas(gas);
                        self.emit_insn(&insn);
                    },
                    _ => {},
                }
            },
            // 整数缩小转换: 截断到目标类型宽度并符号/零扩展.
            // 例如 (char)0xff: Int 值 255 需截断为 8 位再符号扩展为 -1.
            // 前面已处理的特定转换 (Int128/浮点/复数等) 不会到达此处.
            (src, dst_ty) if Self::is_int_narrow(src, dst_ty) => {
                self.gen_int_narrow_cast(dst, dst_ty);
            },
            // 整数宽度提升但符号性改变 (sign-change widening).
            // 小类型 (< int) 在寄存器中以符号/零扩展形式存在于 64 位中.
            // 当 Cast 到不同符号性的类型时, 需重新做扩展.
            (src, dst_ty)
                if Self::is_integer_type(src)
                    && Self::is_integer_type(dst_ty)
                    && src.size() < 4 =>
            {
                let src_signed = Self::is_signed_int(src) || matches!(src, Type::Char);
                let dst_signed = Self::is_signed_int(dst_ty) || matches!(dst_ty, Type::Char);
                if src_signed && !dst_signed {
                    // 有符号源 → 无符号目标: 寄存器中是符号扩展值,
                    // 需截断到目标宽度 (零扩展语义).
                    let dst_bits = dst_ty.size() * 8;
                    match dst_bits {
                        8 => {
                            // movzbl %al, %eax (截断到 8 位, 零扩展到 32 位)
                            // MovExt encode 自动处理 REX (dst>=8 → REX.R+B=0x04+0x01=0x05).
                            let insn = Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                    rip_relative: false,
                                    sign: false,
                                    from: crate::codegen::shared::asm_operand::Width::B8,
                                    to: crate::codegen::shared::asm_operand::Width::B32,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        dst,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                                        dst,
                                        crate::codegen::shared::asm_operand::Width::B8,
                                    ),
                                },
                                &[],
                            );
                            self.emit_insn(&insn);
                        },
                        16 => {
                            // movzwl %ax, %eax (截断到 16 位, 零扩展到 32 位)
                            let insn = Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                    rip_relative: false,
                                    sign: false,
                                    from: crate::codegen::shared::asm_operand::Width::B16,
                                    to: crate::codegen::shared::asm_operand::Width::B32,
                                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                        dst,
                                        crate::codegen::shared::asm_operand::Width::B32,
                                    ),
                                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                                        dst,
                                        crate::codegen::shared::asm_operand::Width::B16,
                                    ),
                                },
                                &[],
                            );
                            self.emit_insn(&insn);
                        },
                        32 => {
                            // mov dst32, dst32 (截断到 32 位, 零扩展到 64 位)
                            // via MovRm B32 typed (self-MODRM, REX.R+B=0x05 when dst>=8).
                            self.emit_insn(&Insn::mov_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B32,
                                dst,
                                dst,
                            ));
                        },
                        _ => {},
                    }
                } else if !src_signed && dst_signed && dst_ty.size() <= src.size() {
                    // 无符号源 → 有符号目标, 目标不比源宽:
                    // 寄存器中是零扩展值, 需截断到目标宽度并符号扩展.
                    let dst_bits = dst_ty.size() * 8;
                    match dst_bits {
                        8 => {
                            // movsbq %al, %rax (截断到 8 位, 符号扩展)
                            self.emit_insn(&Insn::mov_ext(
                                true,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                dst,
                            ));
                        },
                        16 => {
                            // movswq %ax, %rax (截断到 16 位, 符号扩展)
                            self.emit_insn(&Insn::mov_ext(
                                true,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                dst,
                            ));
                        },
                        _ => {},
                    }
                }
                // 注: 无符号源 → 有符号目标, 目标更宽时, 零扩展值
                // 已正确表示非负有符号值, 无需转换.
            },
            // `DCC_INT32`：4 字节有符号源 → 8 字节目标（整型/指针）。旧模型靠
            // 「int 值在 64 位寄存器里已符号扩展」把这一步当恒等；新模型只保证低
            // 32 位，必须显式 `movsxd`（`(long)i` / `(long long)i` / `(char*)i`）。
            (src, dst_ty)
                if super::int32_model()
                    && dst_ty.size() == 8
                    && (Self::is_integer_type(dst_ty) || matches!(dst_ty, Type::Ptr(_)))
                    && Self::is_signed_int(src)
                    && src.size() == 4 =>
            {
                use crate::codegen::x86_64::emit::gas::{REG32 as GAS_REG32, REG64 as GAS_REG64};
                let gas = format!(
                    "movsxd {}, {}",
                    GAS_REG32[(dst & 15) as usize],
                    GAS_REG64[(dst & 15) as usize]
                );
                self.emit_insn(
                    &Insn::mov_ext(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        dst,
                    )
                    .with_gas(gas),
                );
            },
            // 其他情况: 不转换 (同类型/指针/聚合等无需转换)
            _ => {},
        }
    }
}
