// src/codegen/x86_64/emit/stmt.rs
// Statement code generation for x86_64 backend.
// 本文件由 mod.rs 逐字搬迁而来 (batch 2): `gen_stmt` 原样剪切至 `impl Codegen`,
// 语义 diff 为 0。

use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::{AbiClass, AggDst, Codegen, JumpKind};

use crate::const_eval;

impl Codegen {
    /// 记录「本条语句的起始 PC ↔ 源码行」，供 `.debug_line` 用（Phase 6.2 收尾）。
    ///
    /// 为什么以前没有：x86_64 后端只在内联 asm 的发射路径里记过行号（`asm/emit.rs` 那两张
    /// 表），于是纯 C 函数交给 `src/debug.rs` 的 `line_entries` 恒空，行表退到「每函数
    /// 一行（声明行）」的兜底形态：函数断点能绑（靠 `.debug_info` 的 low_pc/high_pc），
    /// 而 `break file.c:5` 这种语句级断点必然报 `No line 5 in file`。
    ///
    /// 只在 `-g` 下攒表：`debug_level == 0` 时这张表没有消费者，白白多一堆 push。
    /// 行号为 0（合成语句、`Span::unknown()`）不记：0 不是合法源码行，绑上去只会让 gdb
    /// 停在一个屏幕上看不到的位置。
    pub(crate) fn note_stmt_line(&mut self, s: &Stmt) {
        self.note_src_line(stmt_src_line(s));
    }

    /// `note_stmt_line` 的底层：行号已取好，只负责守卫与去重。
    ///
    /// 单独拆出来是因为局部声明（`int t = sink(0);`）不是 `Stmt`，而是
    /// `BlockItem::Decl(Decl::Var(..))`：不给它记一条，声明行上仍然绑不上断点。
    pub(crate) fn note_src_line(&mut self, line: u32) {
        if self.debug_level == 0 {
            return;
        }
        if line == 0 {
            return;
        }
        let pc = self.code.len() as u64;
        // 同一 PC 上同一行再记一次没有信息量（外层语句紧接着内层首条语句），而
        // 同 PC 不同行是合法的语句重叠，必须保留。
        //
        // 去重键**必须含 PC**，只看行号会把「相邻两个不同地址上的同一行」也吞掉：
        // 这张表在串行侧是跨函数累积的，而函数克隆（`__attribute__((target_clones))`
        // / multiversioning）与相邻函数很容易落在同一行上 ⇒ 串行少行、并行（每个 worker
        // 一张新表）不少行，`-O2 -g` 的 `.debug_line`/`.rela.debug_line`/`.BTF.ext`
        // 三节对不上（实测 4 个 clone 夹具）。那处差异不在 PC 上，按行号去重无法区分，
        // 也就守不住「并行不改产物」这条不变式。
        if let Some(&(last_pc, last_line)) = self.stmt_line_entries.last() {
            if last_line == line && last_pc == pc {
                return;
            }
        }
        self.stmt_line_entries.push((pc, line));
    }

    pub fn gen_stmt(&mut self, s: &Stmt) {
        self.note_stmt_line(s);
        match s {
            Stmt::Return { val, .. } => {
                if let Some(e) = val {
                    // 数组表达式在返回值上下文中衰减为指针
                    // (int *f() { int a[4]; return a; } → 返回 &a)。
                    // 若不衰减, 12B+ 数组会误走聚合按值返回路径 (读内容)。
                    let ret_ty = match e.ty() {
                        Type::Array(elem, _) => Type::Ptr(elem),
                        t => t,
                    };
                    let ret_sz = ret_ty.size();
                    // A1: 内存返回 (sret) — 聚合/长双精度整体写入 rdi 指向的缓冲区.
                    // 函数声明返回 long double 时, 即使表达式类型是 int/double
                    // (隐式转换), 也必须走 sret 写回 (调用方从 sret 槽读值).
                    let func_ret_is_ld = matches!(self.current_func_ret_ty, Type::LongDouble);
                    // P4 V4: `_Imaginary long double` 与 `long double` 对称 — rvalue
                    // 已在 st(0), 不需要任何中转 (emit_operand_to_st0 对 LD 是 no-op)。
                    let func_ret_is_imag_ld = matches!(
                        &self.current_func_ret_ty,
                        Type::Imaginary(i) if matches!(&i.base, Type::LongDouble)
                    );
                    if (func_ret_is_ld || func_ret_is_imag_ld) && self.current_sret_offset.is_none()
                    {
                        // D10-3（已简化）：SysV 规定标量 `long double` 返回值在 **st(0)**。
                        // 本后端 `long double` 的 rvalue 值通道已经就是 st(0)，所以
                        // 返回表达式本身就是 `fldt`/x87 运算的终点，**不需要任何中转**。
                        // 只有当被返回的表达式类型不是 st(0) 通道（整型 / f32 / f64）
                        // 时才需要一次精确拓宽：整数走 `fild`（80-bit 有 64 位显式
                        // 尾数，任意 int64/u64 无损），f32/f64 走内存中转 `fld`（同样是
                        // 子集拓宽，不引入舍入）。旧实现无条件 spill xmm0→`fld qword`，
                        // 那是在适配“ld 内部只有 f64 精度”的旧不变量，会把真 80-bit
                        // 返回值重新舍回 53 位尾数。
                        let e_ty = e.ty();
                        self.gen_expr(e, Self::EVAL_BASE);
                        self.emit_operand_to_st0(&e_ty, 0);
                    } else if matches!(self.current_func_ret_ty, Type::Complex(_))
                        && self.current_sret_offset.is_none()
                    {
                        // 复数返回的**交付与隐式转换都按声明类型决定**: `ret_ty`
                        // 只是表达式类型, `cd f(int n){ return n; }` 的它是 int ——
                        // 若按表达式判分就会把 int 的位模式当复数对交回 (实测
                        // 分量全 0/垃圾), 且遗漏 C6.3.1.8p1 的标量→复数与
                        // p4 的异内型逐分量转换。两者都住在 `gen_complex_return`
                        // 里 (与形参侧共用 `complex_src_needs_convert` 单一真源)。
                        let cx_ty = self.current_func_ret_ty.clone();
                        self.gen_complex_return(e, &cx_ty);
                    } else if (Self::needs_memory_return(&ret_ty)
                        || func_ret_is_ld
                        || Self::needs_memory_return(&self.current_func_ret_ty))
                        && self.current_sret_offset.is_some()
                    {
                        // 同样按**声明**返回类型判分: 整数内型 `_Complex` 被
                        // `leaf_abi_class` force 成 Memory 类, 而 `cd`/`cf` 的表达式
                        // 类型可能是标量 (`ci f(int n){return n;}` 的 ret_ty 是 int),
                        // 只看表达式会整条 sret 臂落空。缓冲区尺寸/转换在
                        // `gen_sret_return` 内按声明类型处理。
                        self.gen_sret_return(e, &ret_ty);
                    } else {
                        // _Complex float (8B) 同样走 SSE 寄存器返回
                        // (xmm0=实部, xmm1=虚部), 不适用 >8B 门槛;
                        // 否则落入 gen_expr 整数路径, xmm0/xmm1 为垃圾
                        let is_agg_ret = if matches!(&ret_ty, Type::Complex(_))
                            // D336: 「按复数对交付」是**声明**返回类型要复数对时的
                            // 事, 不是表达式类型的事。这条判据原先只看表达式, 于是
                            // `bool f(void){ return vc; }` / `int f(void){ return vc; }`
                            // 都走进 xmm0/xmm1 复数交付分支, 标量返回寄存器里躺的是
                            // 复数配对地址（实测 4207752 / 4207616, gcc 给真值 0/1 与
                            // 实部截断值 1）。与上面「复数返回的交付按声明类型决定」
                            // 同源：声明要复数对的两形（有/无 sret）已各自在前面截走,
                            // 走到这里还带复数表达式的, 只有「标量目标 + 复数源」这一形。
                            && matches!(self.current_func_ret_ty, Type::Complex(_))
                        {
                            true
                        } else {
                            matches!(
                                &ret_ty,
                                Type::Struct(_, _, _, _)
                                    | Type::Union(_, _, _, _)
                                    | Type::Array(_, ArraySize::Const(_))
                                    | Type::Atomic(_)
                                    | Type::Vector(_, _)
                            ) && ret_sz > 8
                        };
                        if is_agg_ret {
                            if let Type::Complex(_) = &ret_ty {
                                // 交付与隐式转换一并交给复数返回总入口
                                // (`gen_complex_return`): 返回上下文的标量→复数 /
                                // 异内型复数→复数转换 (C6.3.1.8) 必须在此发生,
                                // 否则 callee 把源的位模式当成目标分量交付。
                                self.gen_complex_return(e, &ret_ty);
                            } else {
                                // 16B [Sse, SseUp] 聚合返回值 (独立向量或含
                                // 16B 向量字段/对齐填充的小结构体): SysV ABI
                                // 全在 xmm0, 不走 rax/rdx → xmm0/xmm1 拆分.
                                // 直接 movups 16B 到 xmm0.
                                if Self::is_sseup_128_aggregate(&ret_ty) {
                                    // 动作只有一个: 把返回表达式的 16 字节**对象表示**
                                    // 整体装进 xmm0。先物化到一个帧内缓冲, 再一条
                                    // `movups` 读回 —— 物化契约 (Ident/Member/Index/
                                    // Deref 取地址、Call 走 ABI 返值、Vector 走
                                    // `vector_temp_base` 约定) 全部复用聚合赋值的同
                                    // 一真源 `gen_aggregate_assign_to`, 本站点不得重
                                    // 写任何形态判据或帧偏移。
                                    //
                                    // 旧写法在这里硬编码 `-frame_size + 8` 当作“向量
                                    // 临时槽”, 并从该处 movups。那只是一个巧合: 非变参
                                    // 函数的 `vec_temp_off` 历史上恰好等于 `-frame_size
                                    // + 8`。该巧合如今被两处正规改动打破 (帧规划为复数
                                    // rvalue 划出 `CX_FRAME_BAND` 固定带、变参函数再另加
                                    // 176 字节 save area), 硬编码因此变成读复数物化带的
                                    // 残值 —— `return (v4f){...}` / `return s;` 全栈垃圾。
                                    // 而 `-frame_size + 8` 的**真**契约是复数内存对, 更不
                                    // 能说向量临时槽。
                                    let buf_off = self.alloc_sret_slot(ret_sz.max(16));
                                    let dst = AggDst::Local {
                                        off: buf_off,
                                        vla: None,
                                    };
                                    self.gen_aggregate_assign_to(&dst, &ret_ty, e);
                                    // movups xmm0, [r13 + buf_off]
                                    self.load_xmm128_stack(0, buf_off);
                                } else {
                                    // D135 f9 返工: 返回端的分发**只按剥掉 no-op `Cast`
                                    // 后的形态**分类 (与 `skip_noop_casts` / 新判据
                                    // `agg_retval_src_is_lvalue` 同一条轴)。旧写法里
                                    // Ident 臂与 CompoundLit/InitList 臂都不剥壳, 于是同型
                                    // 包装 (`return (struct P)y;` / `return (struct P)(struct
                                    // P){7,8,9};`) 会绕过正确臂直落 catch-all, 而 catch-all
                                    // 对「rax = 缓冲区地址」的交付只认 VaArg —— 实测包装后的
                                    // 复合字面量/链式赋值/语句表达式返回把栈地址字节当数据
                                    // 交出去 (`castcompound/stmtexpr/assignret` 三形全错值、
                                    // 且不报错)。口径统一后形态分类与包装层数无关。
                                    let ecl = Self::skip_noop_casts(e);
                                    // struct 返回: 加载到 rax[:rdx]
                                    if let Expr::Ident { name, .. } = ecl {
                                        if self.is_global_not_local(&name.name) {
                                            // 全局结构体变量: 用 RIP-relative 寻址加载
                                            self.emit_global_addr(0, &name.name); // rax = 全局变量地址
                                            if ret_sz <= 8 {
                                                match ret_sz {
                                                    8 => {
                                                        self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
        rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0, crate::codegen::shared::asm_operand::Width::B64
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0, base: Some(0), index: None, seg: None,
                        }
                    ),
                },
                &[],
            ));
                                                    }, // mov rax, [rax]
                                                    4 => {
                                                        self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
        rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0, crate::codegen::shared::asm_operand::Width::B32
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0, base: Some(0), index: None, seg: None,
                        }
                    ),
                },
                &[],
            ));
                                                        self.emit_insn(&Insn::new(crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
        rip_relative: false,
                                                            sign: false,
                                                            from: crate::codegen::shared::asm_operand::Width::B16,
                                                            to: crate::codegen::shared::asm_operand::Width::B64,
                                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B64),
                                                            src: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B16),
                                                        }, &[]));
                                                    }, // movzx
                                                    2 => {
                                                        self.emit_insn(&Insn::mov_rm_mem(
                                                            true,
                                                            crate::codegen::shared::asm_operand::Width::B16,
                                                            0,
                                                            0,
                                                            0,
                                                        ));
                                                        self.emit_insn(&Insn::new(crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
        rip_relative: false,
                                                            sign: false,
                                                            from: crate::codegen::shared::asm_operand::Width::B16,
                                                            to: crate::codegen::shared::asm_operand::Width::B64,
                                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B64),
                                                            src: crate::codegen::x86_64::opcode::Operand::Reg(0, crate::codegen::shared::asm_operand::Width::B16),
                                                        }, &[]));
                                                    },
                                                    1 => {
                                                        self.emit_insn(&Insn::mov_ext_mem(
                                                            false,
                                                            crate::codegen::shared::asm_operand::Width::B8,
                                                            crate::codegen::shared::asm_operand::Width::B32,
                                                            0,
                                                            0,
                                                            0,
                                                        ));
                                                    }, // movzx al, [rax]
                                                    _ => {},
                                                }
                                            } else {
                                                // >8 字节: 先用地址取高 8 字节, 再取低 8 字节
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    2,
                                                    0,
                                                    8,
                                                )); // mov rdx, [rax+8]
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    0,
                                                    0,
                                                    0,
                                                )); // mov rax, [rax]
                                            }
                                        } else {
                                            let off = self.var_offset(&name.name);
                                            self.load_stack(0, off); // rax = 前 8 字节
                                            if ret_sz > 8 {
                                                self.load_stack(2, off + 8); // rdx = 后 8 字节
                                            }
                                        }
                                    } else {
                                        // CompoundLit/InitList: gen_expr 对 CompoundLit
                                        // 返回地址、对 InitList 只发 `ud2` (初始化器不是可求值
                                        // 表达式), 两者都必须先物化再装载 rax/rdx.
                                        if Self::agg_retval_src_is_init_form(e) {
                                            // D135 f9 返工: 物化槽改经 `alloc_sret_slot` 正规
                                            // 分配。旧写法硬编码 `-frame_size + 8`, 而同文件
                                            // 上方 SSE-16B 臂的注释已经论证过该偏移的**真**契约
                                            // 是复数内存对 (CX_FRAME_BAND / 变参 save area 之后
                                            // 「向量临时槽恰好等于它」的巧合已破) —— 于是
                                            // `return {1,2,3};` (C++ braced-init 返回) 实测
                                            // SIGILL/SIGSEGV (rc=139)。本站点与此处同一条
                                            // 「先按目标类型落地、再按分类装寄存器」的机制。
                                            let temp_off = self.alloc_sret_slot(ret_sz.max(16));
                                            let inits = match ecl {
                                                Expr::CompoundLit { inits, .. } => Some(inits),
                                                Expr::InitList { inits, .. } => Some(inits),
                                                _ => None,
                                            };
                                            if let Some(inits) = inits {
                                                self.gen_init_list_at(temp_off, &ret_ty, inits);
                                            }
                                            self.load_stack(0, temp_off); // rax = 前 8 字节
                                            if ret_sz > 8 {
                                                self.load_stack(2, temp_off + 8);
                                                // rdx = 后 8 字节
                                            }
                                        } else if Self::agg_retval_src_is_lvalue(e) {
                                            // D135: >8B 聚合以 Integer-class (rax[:rdx])
                                            // 交付时, 若返回表达式是聚合 **lvalue**
                                            // (解引用 / 成员 / 下标 —— 如 `return *p`、
                                            // `return w.m`、`return arr[i]`, 以及经引用参数
                                            // 落地的 `return o`), 旧写法直落下方 catch-all 的
                                            // `gen_expr(e, 0)`: 它只按标量做 8 字节 load, O DX
                                            // (高半) 从不设, 于是第三字段起是栈残值/垃圾
                                            // (实测 `copy_ref` 的 `x.c` 与 `return w.m`/`arr[i]`
                                            // 全错)。这里按 SysV「先按目标类型落地、再按分类
                                            // 装载寄存器」的既有单一真源, 复用上方 SSE-16B 分支
                                            // 同款 `materialize_value_slot` (内部走
                                            // `gen_aggregate_assign_to` 的整块物化, 已含 Deref/
                                            // Index/Member 源分支), 再分两半装载 rax/rdx。本站
                                            // 点不得重写任何形态判据或帧偏移。
                                            let slot = self.materialize_value_slot(&ret_ty, e);
                                            self.load_stack(0, slot); // rax = 前 8 字节
                                            if ret_sz > 8 {
                                                self.load_stack(2, slot + 8); // rdx = 后 8 字节
                                            }
                                        } else {
                                            // D4: 聚合 rvalue 以「rax = 缓冲区地址」交付
                                            // (`va_arg` 聚合走 `gen_expr_va_arg` 的
                                            // `alloc_sret_slot` 路径)。本分支的交付目标
                                            // 是 SysV **寄存器**返回（[Integer,..] →
                                            // rax[:rdx]，下方再把 Sse 类 movq 进 xmm0/xmm1），
                                            // 必须按内容装载；不装载则调用方把地址字节当
                                            // 数据用（实测 `return va_arg(ap, struct Pair64)`
                                            // 的 `p.a` = 临时槽地址、`p.b` = 残留 rdx）。
                                            // D135 f9 返工: 「rax 里是数据还是缓冲区地址」
                                            // 只准问单一真源 `rvalue_is_buffer_addr` (覆盖
                                            // Call / VaArg / Assign / StmtExpr / CompoundLit),
                                            // 不得在返回端另立一份只认 VaArg 的形态队集 ——
                                            // 实测漏掉的 `return *d = s;` 与 `return ({y;})`
                                            // 都把缓冲区地址当数据交付 (静默错值)。
                                            let rax_is_agg_addr = Self::rvalue_is_buffer_addr(e);
                                            self.gen_expr(e, 0);
                                            if rax_is_agg_addr {
                                                // 先取高 8 再取低 8: 后一条会覆写 rax
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    2,
                                                    0,
                                                    8,
                                                )); // mov rdx, [rax+8]
                                                self.emit_insn(&Insn::mov_rm_mem(
                                                    true,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                    0,
                                                    0,
                                                    0,
                                                )); // mov rax, [rax]
                                            }
                                        }
                                    }
                                    // SysV: SSE/SSEUP 类 eightbyte 返回在 xmm0/xmm1 (而非 rax/rdx),
                                    // 如 struct {double,double}. _Complex float/double 已由
                                    // gen_complex_sse_return 直接填充返回寄存器。
                                    let ret_classes = Self::abi_classes(&ret_ty);
                                    for (c, cls) in ret_classes.iter().enumerate() {
                                        if matches!(cls, AbiClass::Sse | AbiClass::SseUp) {
                                            let src = if c == 0 { 0u8 } else { 2u8 };
                                            self.emit_movq_gp_to_xmm(c as u8, src);
                                        }
                                    }
                                } // end else (non-Vector agg return)
                            }
                        } else {
                            self.gen_expr(e, Self::EVAL_BASE);
                            // Small vector (<=8B) return: gen_expr puts the
                            // vector data in temp slot 0 on the stack.  SysV
                            // ABI classifies <=16B vectors as SSE, so the
                            // return value must be in xmm0 (xmm1 for the
                            // upper 8B of 16B vectors, handled by is_agg_ret
                            // path above).  Load from temp slot 0 into xmm0.
                            if matches!(&ret_ty, Type::Vector(_, _)) && ret_sz <= 8 {
                                let toff = self.vector_temp_base(0, ret_sz);
                                // vector < 8B 不能读穿自身槽位。
                                // 按真实字节宽度加载，再把零扩展位型移入 xmm0。
                                self.load_stack_xmm(0, toff, ret_sz, false);
                            }
                            // __int128 返回值: 若函数返回 __int128 但表达式非 __int128, rdx 未设置
                            let func_ret_ty_for_128 = self.current_func_ret_ty.clone();
                            if matches!(&func_ret_ty_for_128, Type::Int128 | Type::UInt128)
                                && !matches!(e.ty(), Type::Int128 | Type::UInt128)
                            {
                                if matches!(func_ret_ty_for_128, Type::UInt128)
                                    || matches!(
                                        e.ty(),
                                        Type::Bool
                                            | Type::UChar
                                            | Type::UShort
                                            | Type::UInt
                                            | Type::ULong
                                            | Type::ULongLong
                                    )
                                {
                                    // P11: xor rdx, rdx via typed opcode.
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
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B64,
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
                                } else {
                                    self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                    )); // cqo
                                }
                            }
                            // Small struct (<=8B) returned as value in rax.
                            // CompoundLit/InitList gen_expr returns an ADDRESS
                            // in rax; we must load the VALUE from that address.
                            //
                            // D152: 这条形态判断**必须问单一真源**
                            // `agg_retval_src_is_init_form` (其内部先 `skip_noop_casts`
                            // 再认 CompoundLit/InitList), 不得在此留一份**不剥壳**的
                            // `matches!(e, ...)`: `return (struct S)(struct S){…}` 的复
                            // 合字面量外裹一层同型 no-op `Cast`, 旧判据因此判假、省掉
                            // 「从 rax 地址回读值」这一步, rax 停在 `lea 槽,%rax` 上 ——
                            // 实测把复合字面量临时槽的**栈地址当返回值**交出 (rc=0、
                            // 0 警告, 尺寸 ∈ {1,2,4,8} 时逐次可变)。同文件的 >8 侧在
                            // D135 f9 返工就统一到剥壳口径 (先算一次 `ecl` 再问该真源),
                            // 本行是同一轴上最后一处未归一的重复判据。
                            if matches!(&ret_ty, Type::Struct(_, _, _, _) | Type::Union(_, _, _, _))
                                && ret_sz <= 8
                                && Self::agg_retval_src_is_init_form(e)
                            {
                                match ret_sz {
                                    1 => {
                                        // movzbq (%rax),%rax: 48 0F B6 00
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B8,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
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
                                    }, // movzbq (%rax),%rax
                                    2 => {
                                        // movzwq (%rax),%rax: 48 0F B7 00
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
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
                                    }, // movzwq (%rax),%rax
                                    4 => {
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                                rip_relative: false,
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B32,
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
                                    }, // mov (%rax),%eax
                                    8 => {
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                                rip_relative: false,
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B64,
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
                                    }, // mov (%rax),%rax
                                    _ => {},
                                }
                            }
                            // Integer → float return conversion:
                            // `return int_expr` in a function returning
                            // float/double. The integer result is in rax;
                            // convert to xmm0.
                            let func_ret_ty = self.current_func_ret_ty.clone();
                            // D336：标量返回类型 + 复数表达式 ⇒ 先按唯一出处取**实部**，
                            // `expr_ty` 此后就是那个内型，下面每一步（整型↔浮点、
                            // 精度转换、宽度截断）都按它判分。`bool` 目标被那一轴
                            // 自己排除在外（它按两个分量判真值，见下面
                            // `convert_implicit_value_in_reg` 用的 `e.ty()`）。
                            let expr_ty = self
                                .complex_to_scalar_take_real(
                                    Self::EVAL_BASE,
                                    &e.ty(),
                                    &func_ret_ty,
                                );
                            if matches!(&func_ret_ty, Type::Float | Type::Double | Type::LongDouble)
                                && Self::is_integer_type(&expr_ty)
                            {
                                self.emit_scalar_to_xmm0_if_needed(e, &func_ret_ty);
                            }
                            // Float/double return type mismatch:
                            // convert expression type to the declared
                            // return type.  E.g. `return float_var`
                            // in a function returning double needs
                            // cvtss2sd.
                            if matches!(&expr_ty, Type::Float)
                                && matches!(&func_ret_ty, Type::Double | Type::LongDouble)
                            {
                                // cvtss2sd xmm0, xmm0
                                self.emit_insn(&Insn::simd_arith_reg(
                                    crate::codegen::x86_64::opcode::SimdArithOp::CvtSdSs,
                                    crate::codegen::x86_64::opcode::SimdWidth::SS,
                                    0,
                                    0,
                                ));
                            } else if matches!(&expr_ty, Type::Double | Type::LongDouble)
                                && matches!(&func_ret_ty, Type::Float)
                            {
                                // cvtsd2ss xmm0, xmm0
                                self.emit_insn(&Insn::simd_arith_reg(
                                    crate::codegen::x86_64::opcode::SimdArithOp::CvtSdSs,
                                    crate::codegen::x86_64::opcode::SimdWidth::SD,
                                    0,
                                    0,
                                ));
                            } else if matches!(&expr_ty, Type::LongDouble)
                                && matches!(&func_ret_ty, Type::Double)
                            {
                                // long double 在 st(0), 函数返回 double 需 80→64 舍入.
                                self.emit_x87_to_xmm0();
                            }
                            // Float/double -> integer return:
                            // convert xmm0 to integer in rax.
                            //
                            // 直接复用 `emit_implicit_float_to_int` 这一单一真源:
                            // 旧代码在这里又手写了一遍 cvtt*/cvttsd2si 编码, 并把
                            // `long double` 当作「已在 xmm0」—— 而它的值通道是 x87
                            // st(0), 于是 `int f(void){ return ld; }` 读到陈旧 xmm0
                            // 得 0 (与隐式截断同一根因)。
                            // D332: `bool` 返回型**不能**先走「浮点→整型」再归一 ——
                            // 那等于用 cvttsd2si 的 UB 结果当真值 (实测 `return 0.0L`
                            // 从 x87 栈上取走后被我后面的真值判据读成残留)。
                            // [conv.bool]/1 要的是「与该类型自己的零不相等」, 一步到位。
                            if matches!(&expr_ty, Type::Float | Type::Double | Type::LongDouble)
                                && func_ret_ty.is_int()
                                && !matches!(func_ret_ty, Type::Bool)
                            {
                                self.emit_implicit_float_to_int(0, &expr_ty, &func_ret_ty);
                            }
                            // D332 [conv.bool]: `bool f(void){ return d; }` 过去只走
                            // 上面那条「浮点→整型」, 于是 3.5 → 3 直接当成 bool 交付
                            // (实测 `return vd` 得 3, gcc 得 1; `_Complex` 源更糟,
                            // 交的是内存对地址的低位 —— 实测 4207752)。真值归一与
                            // 实参/返回共用同一个出口 `convert_implicit_value_in_reg`,
                            // 它内部再问唯一那份判据 `emit_truth_flags_in`。
                            if matches!(&func_ret_ty, Type::Bool) {
                                let expr_ty_for_bool = e.ty();
                                self.convert_implicit_value_in_reg(
                                    0,
                                    &func_ret_ty,
                                    &expr_ty_for_bool,
                                );
                            }
                            // Truncate return value to the function's
                            // declared return type width. For types smaller
                            // than int, the BinOp result may have extra bits
                            // in the register that must be cleared.
                            let ret_bits = func_ret_ty.size() * 8;
                            if func_ret_ty.is_int() && ret_bits < 64 {
                                let is_signed = Self::is_signed_int(&func_ret_ty);
                                match ret_bits {
                                    8 if is_signed => {
                                        // movsbl %al, %rax (sign-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: true,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B8,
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
                                    },
                                    8 => {
                                        // movzbq %al, %rax (zero-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B8,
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
                                    },
                                    16 if is_signed => {
                                        // movswq %ax, %rax (sign-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: true,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                ),
                                            },
                                            &[],
                                        ));
                                    },
                                    16 => {
                                        // movzwq %ax, %rax (zero-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: false,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                to: crate::codegen::shared::asm_operand::Width::B64,
                                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B64,
                                                ),
                                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                    0,
                                                    crate::codegen::shared::asm_operand::Width::B16,
                                                ),
                                            },
                                            &[],
                                        ));
                                    },
                                    32 if is_signed => {
                                        // movsxd %eax, %rax (sign-extend to 64-bit)
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovExt {
                                                rip_relative: false,
                                                sign: true,
                                                from:
                                                    crate::codegen::shared::asm_operand::Width::B32,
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
                                        ));
                                    },
                                    32 => {
                                        // mov %eax, %eax (zero-extend to 64-bit)
                                        self.emit_insn(&Insn::raw_with_gas(
                                            &[0x89, 0xC0],
                                            "mov %eax, %eax",
                                        ));
                                    },
                                    _ => {},
                                }
                            }
                        }
                    }
                    // __attribute__((returns_nonnull)): 返回前检查 rax 非空.
                    // 若为 0 触发 UD2 (执行未定义指令) 立即 abort.
                    if self.current_returns_nonnull
                        && matches!(ret_ty, Type::Ptr(_) | Type::Func(_, _))
                    {
                        // test rax, rax; jnz .ok; ud2; .ok:
                        self.emit_insn(&Insn::test_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            0,
                        )); // test rax, rax
                        let ok_label = self.fresh_label();
                        self.jmp_rel32(&ok_label, JumpKind::Jne);
                        self.emit_insn(&Insn::raw_with_gas(&[0x0f, 0x0b], "ud2")); // ud2 - undefined instruction trap
                        self.label(&ok_label);
                    }
                } else {
                    self.emit_insn(&Insn::raw_with_gas(&[0x31, 0xc0], "xor %eax, %eax"));
                }
                // return 语句: 在 epilogue 前先插入函数退出插桩
                if self.target.instrument_functions && !self.current_no_instrument {
                    self.emit_instrument_func_exit();
                }
                self.emit_func_epilogue();
            },
            Stmt::Expr { e, .. } => {
                if !self.gen_unknown_builtin_stmt(e) {
                    self.gen_expr(e, Self::EVAL_BASE);
                }
            },
            Stmt::If {
                cond, then_, else_, ..
            } => {
                // 常量条件优化: if (1) 只生成 then, if (0) 只生成 else
                // 这对 __compiletime_assert 等内核宏至关重要:
                // 条件为真时不应生成对 __compiletime_assert_N 的调用
                //
                // 注意: 不能简单跳过死分支, 因为其中可能包含 goto 目标标签.
                // 如果死分支含有标签, 必须正常生成该分支代码.
                if let Ok(cv) = const_eval::eval(cond) {
                    let has_labels_in_then = Self::stmt_contains_label(then_);
                    let has_labels_in_else = else_
                        .as_ref()
                        .map_or(false, |s| Self::stmt_contains_label(s));
                    if cv != 0 {
                        // condition is true
                        self.gen_stmt(then_);
                        // else 分支里可能含被 then 分支 goto 跳转的标签（如 20030503-1.c:
                        // `if (1) goto foo; else { foo: ... }`），必须也发射 else 分支。
                        if has_labels_in_else {
                            if let Some(el) = else_ {
                                self.gen_stmt(el);
                            }
                        }
                    } else if has_labels_in_then {
                        // condition is false but then-body has labels that
                        // external gotos may target — must generate it
                        self.gen_stmt(then_);
                    } else if let Some(el) = else_ {
                        // condition is false, no labels in then-body
                        self.gen_stmt(el);
                    }
                    // else: condition is false, no labels, no else → skip
                } else {
                    self.gen_expr(cond, Self::EVAL_BASE);
                    self.emit_truth_flags(&cond.ty());
                    let le = self.fresh_label();
                    let lend = self.fresh_label();
                    self.jmp_rel32(&le, JumpKind::Je);
                    self.gen_stmt(then_);
                    // Skip dead jmp when then-body ends with return
                    let then_ends_ret = Self::stmt_ends_with_return(then_);
                    if !then_ends_ret {
                        self.jmp_rel32(&lend, JumpKind::Jmp);
                    }
                    self.label(&le);
                    if let Some(el) = else_ {
                        self.gen_stmt(el);
                    }
                    self.label(&lend);
                }
            },
            Stmt::While { cond, body, .. } => {
                let ls = self.fresh_label();
                let le = self.fresh_label();
                let (sc, sb) = (self.loop_continue.clone(), self.loop_break.clone());
                self.loop_continue = Some(ls.clone());
                self.loop_break = Some(le.clone());
                self.break_targets.push((le.clone(), false));
                self.maybe_align_loop();
                self.label(&ls);
                self.gen_expr(cond, Self::EVAL_BASE);
                self.emit_truth_flags(&cond.ty());
                self.jmp_rel32(&le, JumpKind::Je);
                self.gen_stmt(body);
                self.jmp_rel32(&ls, JumpKind::Jmp);
                self.label(&le);
                self.loop_continue = sc;
                self.loop_break = sb;
                self.break_targets.pop();
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(i) = init {
                    self.gen_stmt(i);
                }
                let ls = self.fresh_label();
                let le = self.fresh_label();
                let lst = self.fresh_label();
                let (sc, sb) = (self.loop_continue.clone(), self.loop_break.clone());
                self.loop_continue = Some(lst.clone());
                self.loop_break = Some(le.clone());
                self.break_targets.push((le.clone(), false));
                self.maybe_align_loop();
                self.label(&ls);
                if let Some(c) = cond {
                    self.gen_expr(c, Self::EVAL_BASE);
                    self.emit_truth_flags(&c.ty());
                    self.jmp_rel32(&le, JumpKind::Je);
                }
                self.gen_stmt(body);
                self.label(&lst);
                if let Some(s) = step {
                    self.gen_expr(s, Self::EVAL_BASE);
                }
                self.jmp_rel32(&ls, JumpKind::Jmp);
                self.label(&le);
                self.loop_continue = sc;
                self.loop_break = sb;
                self.break_targets.pop();
            },
            Stmt::Do { body, cond, .. } => {
                let ls = self.fresh_label();
                let lc = self.fresh_label();
                let le = self.fresh_label();
                let (sc, sb) = (self.loop_continue.clone(), self.loop_break.clone());
                // do { body; cond } while(cond); 里的 continue 语义上跳到
                // 条件表达式求值处, 而不是循环体开头. 若跳到 body 开头,
                // 循环体内 `continue; ++i;` 中的 ++i 会被跳过, 造成死循环.
                self.loop_continue = Some(lc.clone());
                self.loop_break = Some(le.clone());
                self.break_targets.push((le.clone(), false));
                self.maybe_align_loop();
                self.label(&ls);
                self.gen_stmt(body);
                self.label(&lc);
                self.gen_expr(cond, Self::EVAL_BASE);
                self.emit_truth_flags(&cond.ty());
                self.jmp_rel32(&ls, JumpKind::Jne);
                self.label(&le);
                self.loop_continue = sc;
                self.loop_break = sb;
                self.break_targets.pop();
            },
            Stmt::Block { b, .. } => {
                let cleanup_base = self.begin_cleanup_scope();
                self.gen_block_items(&b.items);
                // P2-9: 块结束时逆序调用 cleanup 函数（与语句表达式共用同一份实现）
                self.end_cleanup_scope(cleanup_base);
                // 含 VLA 的块 fall-through 退出: 恢复动态栈基,
                // 丢弃本块及更深层已退出的动态分配 (见 emit_vla_restore)
                if Self::block_contains_vla(&b.items) {
                    self.emit_vla_restore();
                }
            },
            Stmt::Break { .. } => {
                // break 跳到最近封闭的 switch / 循环出口。switch 的
                // 出口标签 l_break 会统一弹出 switch 值 (add rsp, 8),
                // 因此这里只发跳转, 不重复弹栈。
                self.emit_vla_restore();
                if let Some((l, _)) = self.break_targets.last().cloned() {
                    self.jmp_rel32(&l, JumpKind::Jmp);
                }
            },
            Stmt::Continue { .. } => {
                // 回跳前恢复动态栈基: continue 丢弃本轮迭代内的 VLA
                self.emit_vla_restore();
                if let Some(l) = self.loop_continue.clone() {
                    self.jmp_rel32(&l, JumpKind::Jmp);
                }
            },
            Stmt::Goto { target, .. } => {
                // goto 可能跳出含 VLA 的块或回跳到声明前, 跳转前统一
                // 恢复动态栈基, 防止回跳循环累积泄漏 (栈耗尽段错误)
                self.emit_vla_restore();
                // Non-local goto: 嵌套函数 goto 到父函数中的标签.
                // 标签不在当前函数体内定义 → 需要恢复父帧指针.
                // r10 (静态链) 指向父帧, 将其加载到 r13 (帧指针).
                let is_nonlocal =
                    self.current_func_is_nested && !self.local_labels.contains(&target.name);
                if is_nonlocal {
                    // mov r13, r10  (恢复父帧指针)
                    self.emit_insn(&Insn::mov_rm_reg(
                        crate::codegen::shared::asm_operand::Width::B64,
                        13,
                        10,
                    ));
                }
                // non-local goto: label 定义在父函数里, 必须用父函数名作为命名空间,
                // 否则 c_label_to_asm 生成 `.Ll_<child>_<label>` 而父函数发射
                // `label:` 时生成 `.Ll_<parent>_<label>`, 两者不匹配 (E1102)。
                // 统一走 c_label_to_asm_resolve_nested: 对非嵌套/本函数内标签
                // 走原 c_label_to_asm, 对嵌套且非本函数的标签走父函数命名空间。
                let lbl = self.c_label_to_asm_resolve_nested(&target.name);
                self.jmp_rel32(&lbl, JumpKind::Jmp);
            },
            Stmt::Label { name, stmt, .. } => {
                let lbl = self.c_label_to_asm(&name.name);
                self.label(&lbl);
                self.gen_stmt(stmt);
            },
            // C++ 零成本异常: 受保护调用。LSDA call-site 区间就是被包装调用语句
            // 的地址范围 —— 表驱动展开以 PC 为键, 区间越接近「一条调用指令」,
            // 落地垫能做出的清理决定就越精确 (少算则泄漏, 多算则重复析构)。
            Stmt::Invoke {
                call,
                landing_pad,
                actions,
                ..
            } => {
                let start = self.pos();
                self.gen_stmt(call);
                let end = self.pos();
                self.eh_sites
                    .push(crate::codegen::x86_64::eh_tables::EhSite {
                        start,
                        end,
                        landing_pad: landing_pad
                            .as_ref()
                            .map(|pad| self.c_label_to_asm(&pad.name)),
                        actions: actions.clone(),
                    });
            },
            // C++ 零成本异常: 落地垫序言。unwinder 把 IP 直接交到标签处, 此时按
            // x86-64 C++ ABI: %rax = 异常对象指针, %rdx = type selector。
            // 这两个寄存器值只在本序列之后仍然有效, 因此贴完标签就立即溢出到槽位;
            // 剩下的清理 / 按 selector 分派 / `__cxa_begin_catch` 都是普通语句。
            Stmt::EhLandingPad {
                label,
                object,
                selector,
                ..
            } => {
                let lbl = self.c_label_to_asm(&label.name);
                self.label(&lbl);
                let slots = match (&**object, &**selector) {
                    (Expr::Ident { name: o, .. }, Expr::Ident { name: s, .. }) => {
                        Some((o.name.clone(), s.name.clone()))
                    },
                    _ => None,
                };
                let Some((o_name, s_name)) = slots else {
                    self.diagnostics.push(crate::diagnostics::Diagnostic {
                        sev: crate::diagnostics::Severity::Error,
                        code: "E1121",
                        msg: "exception landing pad slots must be named local variables"
                            .to_string(),
                        span: crate::diagnostics::Span::point("<eh>", 0, 0),
                        hint: Some("后端只能在落地垫第一条指令把 rax/rdx 存入具名栈槽".into()),
                        source_line: None,
                    });
                    return;
                };
                // rax = 0, rdx = 2; 两个槽都是指针/整数宽度 (8 字节)
                let obj_off = self.var_offset(&o_name);
                self.store_stack(0, obj_off);
                let sel_off = self.var_offset(&s_name);
                self.store_stack(2, sel_off);
            },
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                // switch: 计算表达式, 比较链跳转到对应 case 体.
                // 布局: 所有比较集中在开头 (相等跳 l_case_i), 无匹配
                // 跳 default / break 出口; case 体按源码顺序物理排列,
                // fall-through (case 体末尾无 break) 自然落入下一 case 体.
                let l_end = self.fresh_label();
                let l_default = self.fresh_label();
                let l_break = self.fresh_label();
                let mut has_default = false;
                // break 目标栈: switch 压入 (l_break, false)。switch 值
                // 保存在帧内槽, break 跳转无需额外清理。
                self.break_targets.push((l_break.clone(), false));
                // 计算switch表达式到rax
                self.gen_expr(expr, Self::EVAL_BASE);
                let switch_is_int128 = matches!(expr.ty(), Type::Int128 | Type::UInt128);
                // switch 值保存到 r13 帧内槽而非 push 栈槽: case 体中
                // 可能含函数调用, push 跨越调用会使 rsp 错位 8, 违反
                // 16 字节栈对齐 ABI (pr44575: case 体中 call printf
                // 时 libc 内 movaps 对齐崩溃)。
                let sw_slot = self.alloc_sret_slot(16); // int128 需低/高 16 字节
                let sw_lo_slot = self.alloc_sret_slot(8); // 范围比较 low 暂存
                if switch_is_int128 {
                    // __int128: gen_expr 已正确加载 rax(low) + rdx(high)
                    self.store_stack(0, sw_slot); // low
                    self.store_stack(2, sw_slot + 8); // high
                } else {
                    self.store_stack(0, sw_slot); // 保存switch值
                }
                // 判断 switch 表达式是否有符号类型 (决定范围比较使用
                // 有符号 jl/jg 还是无符号 jb/ja 跳转指令).
                let switch_is_signed = match expr.ty() {
                    Type::Enum(_, _, Some(inner)) => Self::is_signed_int(&inner.base),
                    ref ty => Self::is_signed_int(ty),
                };
                let mut clause_bodies: Vec<(&crate::ast::Case, Option<String>)> = Vec::new();
                for case in cases {
                    if let Some(ref val) = case.val {
                        let l_case = self.fresh_label();
                        if let Some(ref hi) = case.range_end {
                            // GNU case low ... high: 范围匹配
                            // 保存 low 到临时栈槽, 防止 gen_expr(hi) 求值时
                            // 将 rdx 用作临时寄存器导致 low 值被覆盖.
                            let l_next = self.fresh_label();
                            self.gen_expr(val, 2); // rdx = low
                            self.store_stack(2, sw_lo_slot);
                            self.gen_expr(hi, 8); // r8 = high
                                                  // Bug fix: gen_expr 可能将 rcx 用作临时寄存器,
                                                  // 每次比较前从帧内槽重新加载 switch 值到 rcx.
                            self.load_stack(1, sw_slot); // rcx = switch 值
                            self.load_stack(2, sw_lo_slot); // rdx = low
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                2,
                            )); // cmp rcx, rdx
                                // 有符号用 jl (skip if < low), 无符号用 jb
                            let jk_lo = if switch_is_signed { JumpKind::Jl } else { JumpKind::Jb };
                            self.jmp_rel32(&l_next, jk_lo);
                            // 重新加载 switch 值 (gen_expr(hi) 可能覆写 rcx)
                            self.load_stack(1, sw_slot); // rcx = switch 值
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                8,
                            )); // cmp rcx, r8
                                // 有符号用 jg (skip if > high), 无符号用 ja
                            let jk_hi = if switch_is_signed { JumpKind::Jg } else { JumpKind::Ja };
                            self.jmp_rel32(&l_next, jk_hi);
                            self.jmp_rel32(&l_case, JumpKind::Jmp);
                            self.label(&l_next);
                        } else {
                            // case N: 比较 rcx == N, 相等跳 case 体
                            if switch_is_int128 {
                                // __int128 case 比较: 纯寄存器方式
                                // [sw_slot] = switch low, [sw_slot+8] = switch high
                                let case_low: i64 = if let Ok(cv) = const_eval::eval(val) {
                                    cv as i64
                                } else {
                                    0
                                };
                                let case_high: i64 = if let Ok(cv) = const_eval::eval(val) {
                                    (cv >> 64) as i64
                                } else {
                                    0
                                };
                                // 比较低 64 位: switch_low vs case_low
                                self.load_stack(0, sw_slot); // rax = switch low
                                if case_low == 0 {
                                    self.emit_insn(&Insn::test_rm_reg(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        0,
                                        0,
                                    )); // test rax, rax
                                } else {
                                    // mov rdx, case_low; cmp rax, rdx
                                    self.emit_insn(&Insn::movabs_reg_imm64(2, case_low as u64));
                                    self.emit_insn(&Insn::alu_rm_reg_reg(
                                        crate::codegen::x86_64::opcode::AluOp::Cmp,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        0,
                                        2,
                                    )); // cmp rax, rdx
                                }
                                let l_nomatch = self.fresh_label();
                                self.jmp_rel32(&l_nomatch, JumpKind::Jne);
                                // 低 64 位匹配, 检查高 64 位
                                self.load_stack(9, sw_slot + 8); // r9 = switch high
                                if case_high == 0 {
                                    self.emit_insn(&Insn::test_rm_reg(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        9,
                                        9,
                                    )); // test r9, r9
                                } else {
                                    // mov r8, case_high; cmp r9, r8
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: crate::codegen::shared::asm_operand::Width::B64,
                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                8,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Imm(
                                                case_high as i64,
                                            ),
                                        },
                                        &[],
                                    ));
                                    self.emit_insn(&Insn::alu_rm_reg_reg(
                                        crate::codegen::x86_64::opcode::AluOp::Cmp,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        9,
                                        8,
                                    )); // cmp r9, r8
                                }
                                self.jmp_rel32(&l_case, JumpKind::Je);
                                self.label(&l_nomatch);
                            } else {
                                self.gen_expr(val, 2);
                                // gen_expr 可能覆写 rcx, 比较前重新加载
                                self.load_stack(1, sw_slot); // rcx = switch 值
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Cmp,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    1,
                                    2,
                                ));
                                self.jmp_rel32(&l_case, JumpKind::Je);
                            }
                        }
                        clause_bodies.push((case, Some(l_case)));
                    } else {
                        // default: 记录标签, 体留在源码位置
                        has_default = true;
                        clause_bodies.push((case, None));
                    }
                }
                // 没有 case 匹配: 跳 default 或 break 出口 (出口统一弹栈)
                if has_default {
                    self.jmp_rel32(&l_default, JumpKind::Jmp);
                } else {
                    self.jmp_rel32(&l_break, JumpKind::Jmp);
                }
                // 发射前驱段: `switch(x){ foo: case 1: ... }` 中 foo: 等出现在
                // 第一个 case 之前的普通语句/标签。按 C 语义它们物理排在第一个
                // case 体之前 (fall-through 到第一个 case), 同时也能被 goto 直接命中。
                // 发射点在分派链之后、第一个 l_case 标签之前: 分派链永远不会落到
                // 这里, 只有 goto 或 (理论上) 落入 switch 的执行才会走到。
                if !prelude.is_empty() {
                    self.gen_block_items(prelude);
                }
                // 子句体按源码顺序物理排列, default 也留在它的源码位置上:
                // 物理相邻 == C 的 fall-through 语义。把 default 排到全部
                // case 之后会让末尾 case 误落入 default 体, 同时丢掉
                // default 自身向下落入后继子句的边 (sqlite OP_MakeRecord
                // 的 default-first switch 即因此只写入 8 字节中的 2 字节)。
                for (case, l_case) in &clause_bodies {
                    match l_case {
                        Some(l) => self.label(l),
                        None => self.label(&l_default),
                    }
                    // 子句体完整生成 (含局部变量声明), 与普通块一致
                    self.gen_block_items(&case.body.items);
                }
                // break 出口: switch 值保存在帧内槽, 无需弹栈
                self.label(&l_break);
                self.jmp_rel32(&l_end, JumpKind::Jmp);
                self.label(&l_end);
                self.break_targets.pop();
            },
            Stmt::GotoIndirect { expr, .. } => {
                // goto *expr: 计算目标地址并跳转
                self.gen_expr(expr, Self::EVAL_BASE); // rax = 目标地址
                                                      // 步骤 3: 走类型化 Jmp{target: Reg(0=rax), pending_rel: false} → FF /4 rax.
                                                      // 原手写字节: 0xFF, 0xE0 (= FF /4 r/m=rax).
                let insn = Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Jmp {
                        target: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        pending_rel: false,
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::jmp_rm_reg(0)); // jmp rax
                }
            },
            Stmt::Fallthrough { .. } => {},
            Stmt::AsmGoto {
                asm_str,
                outputs,
                output_names,
                output_constraints,
                inputs,
                input_names,
                input_constraints,
                clobbers,
                goto_labels,
                volatile: _,
                span,
            } => {
                // 记录 asm 语句的源行号, 使 mini-asm 警告能附带源位置
                self.current_asm_src_line = span.line;
                // 将 GCC 的 %lN / %l[name] / %c[label] 占位符解析为 C 标签名。
                // 使用数字边界检查防止 %l1 错误匹配 %l10 等多位索引。
                // 标签名前缀 .Ll_ 以避免与函数符号名冲突。
                let mut resolved_asm = asm_str.clone();
                let label_base = outputs.len() + inputs.len();
                for (i, label) in goto_labels.iter().enumerate().rev() {
                    let prefixed = self.c_label_to_asm_resolve_nested(&label.name);
                    resolved_asm = Self::asm_replace_label_idx(&resolved_asm, i, &prefixed);
                    resolved_asm =
                        Self::asm_replace_label_idx(&resolved_asm, label_base + i, &prefixed);
                    resolved_asm = resolved_asm.replace(&format!("%l[{}]", label.name), &prefixed);
                    // %c[label]: strip immediate prefix, resolve to label
                    resolved_asm = resolved_asm.replace(&format!("%c[{}]", label.name), &prefixed);
                    // Also replace literal label definitions in asm text:
                    // "labelname:" -> ".Ll_labelname:" so they match the
                    // prefixed label names used by the codegen.
                    resolved_asm = resolved_asm
                        .replace(&format!("{}:", label.name), &format!("{}:", prefixed));
                }
                // 跨函数标签地址 + asm goto 混用警告:
                // &&label 产生的地址仅在当前函数内有效; 若作为输入操作数
                // 传给 asm goto, 跨函数边界使用会导致未定义行为。
                for inp in inputs.iter() {
                    if matches!(inp, Expr::LabelAddr { .. }) {
                        self.asm_reject(
                            "label address used in asm goto may be invalid \
                             if the label is in a different function",
                        );
                        break;
                    }
                }
                // GCC 语义: asm goto 输出约束写回仅 fall-through 路径生效;
                // 跳转分支保留原值。
                self.emit_inline_asm_goto(
                    &resolved_asm,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                );
            },
        }
    }

    pub fn gen_block_items(&mut self, items: &[BlockItem]) {
        for it in items {
            // 每个 block-item 从当前水位开始, 结束时回收其新增槽位
            // (与 max_sret_bytes 静态扫描的 item 边界一一对应)。
            let mark = self.save_sret_watermark();
            self.gen_block_item(it);
            self.restore_sret_watermark(mark);
        }
    }

    /// [dcl.init.string]: 字符数组以字符串字面量初始化 —— 逐字节落镜像, 其余元素补零。
    ///
    /// 真源只此一份: 函数体顶层 (`compile_func`) 与嵌套块 (`gen_block_item`) 共用。
    /// 嵌套块以前没有这一支, `Expr::String` 落到聚合整块拷贝, 把 .rodata 的**地址**
    /// 当数据拷进数组 (实测 `if (...) return 1;` 之后的 `char s[] = "ab"` 读回
    /// `8 32 64`, g++ 是 `97 98 0`)。
    ///
    /// 返回 `false` = 目标不是数组: 指针初始化 (`char *p = "str"`) 走普通求值。
    pub(crate) fn gen_char_array_string_init(&mut self, name: &str, ty: &Type, data: &[u8]) -> bool {
        if !matches!(ty, Type::Array(_, _)) {
            return false;
        }
        let arr_size = ty.size();
        let off = self.var_offset(name);
        let copy_len = data.len().min(arr_size);
        for (i, &byte) in data[..copy_len].iter().enumerate() {
            self.mov_imm(0, byte as i128);
            self.emit_store(0, off + i as i64, 1);
        }
        for i in copy_len..arr_size {
            self.mov_imm(0, 0i128);
            self.emit_store(0, off + i as i64, 1);
        }
        true
    }

    /// 块作用域的 cleanup 登记边界：进来时记水位。
    ///
    /// 为什么要成对地抽出来：`__attribute__((cleanup))` 的**登记**在 `gen_block_item` 里，
    /// 而**发出**在 `Stmt::Block` 臂里；语句表达式 `({...})` 走的是 `gen_block_item` 的一份
    /// 副本（`emit/expr/dispatch.rs`），它既有自己的登记点又没有这个收尾点 —— 于是写在
    /// 语句表达式里的 cleanup 从来不会执行（实测 `hits=0`，gcc 是 4）。把两端收成一个
    /// 成对入口，副本忘了哪一端都会当场可见。
    pub fn begin_cleanup_scope(&mut self) -> usize {
        self.cleanup_vars.len()
    }

    /// 出块：按 LIFO 发出本作用域内登记的 cleanup 调用。
    pub fn end_cleanup_scope(&mut self, base: usize) {
        while self.cleanup_vars.len() > base {
            if let Some((var_name, fn_name)) = self.cleanup_vars.pop() {
                // 发射: lea rdi, [r13 + offset]; call fn_name
                let off = self.var_offset(&var_name);
                self.emit_lea_r13(7, off); // rdi = &var
                self.call_label(&fn_name);
            }
        }
    }

    fn gen_block_item(&mut self, it: &BlockItem) {
        if let BlockItem::Decl(Decl::Var(v)) = it {
            self.note_src_line(v.span.line);
        }
        match it {
            BlockItem::Stmt(s) => self.gen_stmt(s),
            BlockItem::Decl(Decl::Var(v)) => {
                // extern 声明不分配栈槽, 仅作为全局符号引用标记
                if v.is_extern && v.init.is_none() {
                    return;
                }
                // static 局部变量已在全局数据段分配,
                // 跳过栈分配 (与函数顶层遍历 L6970 一致)
                if v.is_static
                    && self
                        .static_local_map
                        .is_static_local(&self.current_func_name, &v.name.name)
                    && !self
                        .static_local_map
                        .needs_runtime_init(&self.current_func_name, &v.name.name)
                {
                    return;
                }
                // 声明处的绑定走唯一入口（与 `compile_func` 那侧同一份判据，
                // 以前是两个拷贝，改一处漏一处）。
                self.bind_decl_home(v);
                // P2-9: cleanup 属性变量注册
                if let Some(ref fn_name) = v.cleanup_fn {
                    self.cleanup_vars
                        .push((v.name.name.clone(), fn_name.clone()));
                }
                // 定义+声明一体的 struct/union 类型: 变量声明点即类型
                // 声明点, 触发 VM 槽绑定/静态清除 (parser 不产生独立
                // StructDef BlockItem)
                if matches!(v.ty, Type::Struct(_, _, _, _) | Type::Union(_, _, _, _)) {
                    self.gen_vm_type_bind(&v.ty);
                }
                // static local 需要运行时初始化: 发射初始化代码到全局地址
                if v.is_static
                    && self
                        .static_local_map
                        .needs_runtime_init(&self.current_func_name, &v.name.name)
                {
                    if let Some(init) = &v.init {
                        // 数组型 static local (如 `static const void *l[] = {&&a, &&b};`):
                        // InitList 中的每个元素都要逐元素写入对应偏移,
                        // 不能用 gen_expr(EVAL_BASE) + 单次 store (只写第一个元素).
                        if let Expr::InitList { inits, .. } = init {
                            if let Type::Array(elem_ty, _) = &v.ty {
                                let elem_size = elem_ty.size();
                                let mut off: i32 = 0;
                                for item in inits.iter() {
                                    if let InitItem::Expr(e) = item {
                                        self.gen_expr(e, Self::EVAL_BASE);
                                        self.emit_global_store_offset(0, &v.name.name, off);
                                        off += elem_size as i32;
                                    }
                                }
                            } else {
                                self.gen_expr(init, Self::EVAL_BASE);
                                self.emit_global_store(0, &v.name.name);
                            }
                        } else {
                            self.gen_expr(init, Self::EVAL_BASE);
                            self.emit_global_store(0, &v.name.name);
                        }
                    }
                    return;
                }
                self.register_var(&v.name.name, &v.ty);
                if Self::type_has_vla(&v.ty) {
                    self.gen_vla_alloc(v);
                } else if let Some(init) = &v.init {
                    if let Expr::String { data: str_data, .. } = init {
                        // 与函数体顶层同一条 [dcl.init.string] 真源: 分支后的声明落在
                        // 嵌套块里, 以前这里落到聚合整块拷贝 (拷的是指针, 不是字节)。
                        if !self.gen_char_array_string_init(&v.name.name, &v.ty, str_data) {
                            self.gen_expr(init, Self::EVAL_BASE);
                            self.mov_to_stack(0, &v.name.name);
                        }
                    } else if let Expr::InitList { inits, .. } = init {
                        self.gen_init_list(&v.name.name, &v.ty, inits);
                    } else {
                        // D154: 「这次声明初始化必须整块拷贝吗」一律问 D136 立好的单一真源。
                        // 本站点历史上自写 `v.ty.size() > 8` 阈值, 且**完全没有**复合字面量
                        // 条款 (函数体顶层那条路径有 `needs_compound_copy`, 只是不剥壳),
                        // 于是内层块里 `struct S v = (struct S){...}` 且 `sizeof(S) <= 8`
                        // 落回下面的标量 store 阶梯 —— 而复合字面量是按**地址**交付的,
                        // 结果把临时槽的栈地址字节当数据存进变量 (rc=0、0 警告的静默错值,
                        // 裸形与裹壳形都坏)。真源自己 `skip_noop_casts` 后看形态, 故本行
                        // 同时消掉了尺寸阈值分叉与「裹不裹壳」口径分叉。
                        // `Type::Vector` 仍在本轴之外单独拦截 (真源的队集刻意不含它,
                        // 见 `agg_store_is_whole_copy` 的注释), 保持原有 SIMD 路径不变。
                        if matches!(&v.ty, Type::Vector(_, _))
                            || Self::agg_assign_is_whole_copy(&v.ty, init)
                        {
                            let dst_ty = v.ty.clone();
                            let dst_name = v.name.name.clone();
                            self.gen_aggregate_assign(&dst_name, &dst_ty, init);
                        } else if matches!(&v.ty, Type::Complex(_)) {
                            self.gen_complex_decl_init(&v.name.name, &v.ty, init);
                        } else if let Type::Imaginary(ref inner) = &v.ty {
                            self.gen_imaginary_init(&v.name.name, &inner.base, init);
                        } else if matches!(&v.ty, Type::Float | Type::Double | Type::LongDouble) {
                            // 浮点: xmm0 结果必须用 movsd/movss 存回栈, 不能用整数 mov rax
                            self.gen_expr(init, Self::EVAL_BASE);
                            // int 常量初始化浮点变量: 先转换到 xmm0 (double x = 1;)
                            self.emit_scalar_to_xmm0_if_needed(init, &v.ty);
                            self.gen_float_store(&v.name.name, &v.ty);
                        } else {
                            self.gen_expr(init, Self::EVAL_BASE);
                            // D332: 「浮点→整型」与 `bool` 真值归一不再在这里各写一份;
                            // 声明初始化走自己的出口 (目的槽紧接着按对象宽度存, 所以
                            // 不需要赋值那侧的宽度归约 —— 见 `convert_implicit_init_value_in_reg`)。
                            let init_ty = init.ty();
                            self.convert_implicit_init_value_in_reg(0, &v.ty, &init_ty);
                            // D7: `__int128` 是 16 字节对象，且 dcc 的值模型把它
                            // 按 rdx:rax 双寄存器交付。`mov_to_stack` 对任何
                            // sz >= 8 都只写一个 8 字节 store，于是高半从未落槽：
                            // 循环体内 `__int128 v = va_arg(...)` 后的 `v >> 64`
                            // 读到的是栈残值（实测三次迭代全部返回同一个个值）。
                            // 只在“目标与源都是 128 位整型值”时补高半 store，
                            // 避开 float→__int128 转换只备 rax 的情形。
                            let store_hi = matches!(&v.ty, Type::Int128 | Type::UInt128)
                                && matches!(&init_ty, Type::Int128 | Type::UInt128)
                                && !self.homes.contains_key(&v.name.name);
                            self.mov_to_stack(0, &v.name.name);
                            if store_hi {
                                let off = self.var_offset(&v.name.name);
                                self.store_stack(2, off + 8); // rdx = 高 8 字节
                            }
                        }
                    }
                }
            },
            // 局部 struct/union 定义声明: 含 VLA 字段时在声明点
            // 求值总大小存入绑定槽 (C11 6.2.4p7), 供 sizeof(类型)
            // 读槽 (20041218-2: 声明后 n++ 不影响 sizeof)。
            // 静态类型 (重)声明则清除残留绑定。
            BlockItem::Decl(Decl::StructDef(sd)) => {
                self.gen_vm_struct_bind(sd, false);
            },
            BlockItem::Decl(Decl::UnionDef(sd)) => {
                self.gen_vm_struct_bind(sd, true);
            },
            _ => {},
        }
    }
}

/// `Stmt` → 源码行（1-based，0 表示无位置信息）。
///
/// 为什么本模块自带一份：`src/opt.rs` 的 `StmtSpan`、`src/loop_opt.rs` 与
/// `src/profile/gcov.rs` 的 `stmt_span` 都是各自模块的 private 辅助，跨不过；
/// 把它们合并到 `src/ast.rs` 的 `impl Stmt { pub fn span(&self) -> &Span }` 是
/// 下一步该做的事（那会改十几个调用点），不在本次行表接线范围内。这里先保证
/// 行号只有一个入口：上面的 `note_stmt_line` 是本文件唯一的调用者。
fn stmt_src_line(s: &Stmt) -> u32 {
    let span = match s {
        Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Do { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Block { span, .. }
        | Stmt::Break { span, .. }
        | Stmt::Continue { span, .. }
        | Stmt::Goto { span, .. }
        | Stmt::GotoIndirect { span, .. }
        | Stmt::Label { span, .. }
        | Stmt::Switch { span, .. }
        | Stmt::AsmGoto { span, .. }
        | Stmt::Invoke { span, .. }
        | Stmt::EhLandingPad { span, .. }
        | Stmt::Fallthrough { span } => span,
    };
    span.line
}
