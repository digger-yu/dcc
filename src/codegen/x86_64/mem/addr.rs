// src/codegen/x86_64/mem/addr.rs
// L-value address calculation and expression decay for x86_64 backend.
// 本文件由 mod.rs 逐字搬迁而来 (batch 1): 原样剪切 `gen_lvalue_addr` / `gen_expr_decay`
// 到 `impl Codegen` 块内, 语义 diff 为 0。

use crate::ast::*;
use crate::codegen::shared::asm_operand::Width;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{MemOperand, Operand, X86_64Opcode};
use crate::codegen::x86_64::Codegen;

impl Codegen {
    /// 计算任意 lvalue 表达式的地址到 rax (dst != 0 时再 mov).
    /// 支持 Ident / Member / Index / Deref / Cast / CompoundLit 递归组合，例如
    /// `s.i[k]`, `p->arr[i].f`, `(*q).buf[n]`. 返回 false 表示无法处理.
    pub fn gen_lvalue_addr(&mut self, e: &Expr, dst: u8) -> bool {
        match e {
            Expr::Ident { name, ty, .. } => {
                // 嵌套函数 upvar: 对象在定义父帧中 (VLA 二次加载基址,
                // 其余取父帧+off 地址), 详见 emit_ident_base_addr 注释
                if self.current_func_is_nested
                    && self.upvar_offsets.contains_key(name.name.as_str())
                {
                    let parent_off = self
                        .upvar_offsets
                        .get(name.name.as_str())
                        .copied()
                        .unwrap_or(0);
                    let intermediates: Vec<i64> = self
                        .upvar_intermediate_offsets
                        .get(name.name.as_str())
                        .cloned()
                        .unwrap_or_default();
                    self.load_stack(dst, self.static_chain_offset);
                    for &ioff in &intermediates {
                        if Self::fits_disp32(ioff) {
                            let rex = 0x48u8 | if dst >= 8 { 0x05u8 } else { 0 };
                            let modrm = 0x83 | ((dst & 7) << 3);
                            self.emit_insn(&Insn::raw_bytes(&[rex, 0x8B, modrm]));
                            self.emit_insn(&Insn::raw_bytes(&(ioff as i32).to_le_bytes()));
                        } else {
                            self.mov_imm(10, ioff as i128);
                            // lea r11, [r11+r10] — typed Lea SIB.
                            let insn = Insn::new(
                                X86_64Opcode::Lea {
                                    dst: Operand::Reg(11, Width::B64),
                                    mem: MemOperand {
                                        disp: 0,
                                        base: Some(11),
                                        index: Some((10, 1)),
                                        seg: None,
                                    },
                                    rip_relative: false,
                                },
                                &[],
                            );
                            if !self.emit_insn(&insn) {
                                self.emit_insn(&Insn::raw_bytes(&[0x4F, 0x8D, 0x1C, 0xD3]));
                                // 兜底
                            }
                        }
                    }
                    if Self::type_has_vla(ty) {
                        // VLA/VM struct: 起源帧 [parent_off] 是元数据槽, 槽内容才是
                        // 数据基址 (二次加载): mov dst, [dst + parent_off]。
                        // 旧写法 `modrm = 0x03 | (dst<<3)` 是 mod=00/rm=rbx, 把本条
                        // 编成 `mov dst,[rbx]`, 紧随的 disp32 又被当独立指令执行 ——
                        // 嵌套函数读外层 VM struct (pr8081/nest1) 直接 SIGSEGV。
                        // 与 `emit_ident_base_addr` 的同类分支同一个口径 (typed 构造,
                        // 由编码器按偏移量选 disp8/disp32)。
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            Width::B64,
                            dst,
                            dst,
                            parent_off as i32,
                        ));
                    } else {
                        if parent_off != 0 {
                            // add dst, imm32: 走 alu_rm_reg_imm32_b64 (恒 0x81 id)
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, parent_off));
                        }
                    }
                    return true;
                }
                if self.is_global_not_local(&name.name) {
                    self.emit_global_addr(dst, &name.name);
                } else if self.vla_offsets.contains_key(name.name.as_str()) {
                    // VLA: 基址存储在变量栈槽中
                    let off = self.stack_home_off(&name.name);
                    self.load_stack(dst, off);
                } else {
                    let off = self.stack_home_off(&name.name);
                    self.emit_lea_r13(dst, off);
                }
                true
            },
            Expr::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                if *is_arrow {
                    self.gen_expr(expr, dst);
                } else if !self.gen_lvalue_addr(expr, dst) {
                    // **D142**: 基址不是 lvalue —— 典型是「对函数按值返回的聚合取
                    // 成员」`mkw().m` (xvalue)。过去直接 `return false`, 调用方
                    // 落到通用回退, 把 `gen_expr` 交回的 rax 当对象本体/地址,
                    // 返回端于是读出栈地址字节 (实测 gcc `1 2 3` / dcc
                    // `1405610968 32766 3`、`1 2 3 4` / `162210264 32767 3 4`)。
                    // 按临时量语义先把**基址对象**按值物化到帧内槽
                    // (`materialize_value_slot` 复用聚合赋值单一真源, 已含 Call
                    // 的 SysV 返值装载), 再把槽地址当基址; 字段偏移由下方同一段
                    // 加法施加。只对聚合基址补这条路: 标量 rvalue 不该在这里
                    // 变成可取址对象, 保持原样返回 false。
                    let base_ty = Self::skip_noop_casts(expr).ty();
                    if !Self::is_aggregate_shape(&base_ty) {
                        return false;
                    }
                    let slot = self.materialize_value_slot(&base_ty, expr);
                    self.emit_lea_r13(dst, slot);
                }
                // 注意: `->` 时 expr.ty() 是指针类型, 须解引用后再查字段偏移
                let expr_ty = expr.ty();
                let target_ty =
                    self.resolve_complete_struct_ty(Self::member_target_ty(expr_ty, *is_arrow));
                let field_off = match &target_ty {
                    Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, false, _) => {
                        find_field(fields, &field.name).map(|(f, extra)| f.offset + extra)
                    },
                    _ => None,
                };
                // VM struct 运行时成员偏移 (目标字段在首 VLA 字段之后,
                // pr82210): 偏移已加到 dst, 跳过静态偏移加法
                let vm_off_done = matches!(&target_ty, Type::Struct(_, _, _, _, _))
                    && self.gen_vm_member_offset(&target_ty, &field.name, dst);
                if vm_off_done {
                    return true;
                }
                if let Some(off) = field_off {
                    // 字段偏移可能超过 disp32 (超大结构体, 991014-1):
                    // 统一走 add_reg_byte_offset —— imm32 放得下时字节与旧
                    // 手写路径一致 (81 /0 id), 放不下时 movabs+add。
                    self.add_reg_byte_offset(dst, off as i64);
                }
                true
            },
            Expr::Index {
                arr,
                idx,
                ty: elem_ty,
                ..
            } => {
                // 语义层路径: compute_lvalue_address + TakeAddress
                use crate::semantics::{compute_lvalue_address, AddressContext, MaterializeAction};

                let ctx = AddressContext {
                    is_nested: self.current_func_is_nested,
                };

                // 描述符自描述多维下标链 (`ByteOffset::Runtime.terms` 逐项
                // 携带自己的下标表达式), 旧的「嵌套运行时索引」浅层试探已
                // 删除: 无法表达的形状由 materialize_address 返回 false,
                // 落到下面旧路径。
                {
                    let desc = compute_lvalue_address(self, e, &ctx);

                    if self.materialize_address(
                        &desc,
                        MaterializeAction::TakeAddress,
                        Some(idx),
                        e,
                        Some(arr),
                        dst,
                    ) {
                        return true;
                    }
                }

                // Fallback: 旧路径
                let es = elem_ty.size().max(1) as i32;
                let arr_ty = arr.ty();
                if matches!(arr_ty, Type::Array(_, _) | Type::Vector(_, _)) {
                    match &**arr {
                        Expr::Ident { .. } | Expr::Index { .. } => {
                            if !self.gen_lvalue_addr(arr, Self::EVAL_BASE) {
                                self.gen_expr(arr, Self::EVAL_BASE);
                            }
                        },
                        _ => {
                            self.gen_expr(arr, Self::EVAL_BASE);
                        },
                    }
                } else {
                    self.gen_expr(arr, Self::EVAL_BASE);
                }
                // 同 `emit/expr/lvalue.rs::gen_expr_index_rvalue`：下标求值只写
                // 自己的落点（`rcx`）时基址无需押栈。判据单源 `rhs_only_writes_stage`。
                if Self::rhs_only_writes_stage(idx) {
                    self.gen_expr(idx, 1); // rcx = index，rax 不动
                } else {
                    self.push(0); // 保存基址 (gen_expr(idx) 可能破坏 rax)
                    self.gen_expr(idx, 1); // rcx = index
                    self.pop(0);
                }
                self.emit_index_scale(es, arr, elem_ty, idx);
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Add,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                )); // add rax, rcx
                if dst != 0 {
                    self.mov(dst, 0);
                }
                true
            },
            Expr::Deref { e: inner, .. } => {
                self.gen_expr(inner, dst);
                true
            },
            Expr::Cast { e: inner, .. } => self.gen_lvalue_addr(inner, dst),
            // 逗号：插桩（ASan/UBSan）会把 lvalue 的**基座**包成
            // `Comma{检查, 原表达式}`（见 `sanitizer.rs::instrument_expr` 的
            // Index/Deref 臂）。取地址必须看穿这层逗号：左半是必须发生的副作用
            // （只发生一次，且先于地址计算），右半才是要算地址的 lvalue。
            // 不接这一臂就退回调用方的 `gen_expr` **右值**约定：8 字节的 `A[0]`
            // 被当指针读出来再解引用，`-fsanitize=address` 下 `A[0].f = 10`
            // 实测把 10 写到空指针（多出的正是 `movq (%rax),%rax`）。
            Expr::Comma { l, r, .. } => {
                self.gen_expr(l, Self::EVAL_BASE);
                self.gen_lvalue_addr(r, dst)
            },
            // 复合字面量的 rvalue 按约定就是「它在栈上那个槽的地址」（
            // `gen_expr_compound_lit` 以 `lea dst, [r13 + base]` 收尾），所以取址直接
            // 走 `gen_expr`。以前本函数没有这一臂，`gen_lvalue_addr(Member{CompoundLit})`
            // 返回 false ⇒ 聚合赋值只能退回「先物化到向量槽 0 再 rep movsb」那条臂，
            // 而那条臂对复合字面量成员什么都没发射，于是把未填充的槽 0 整体拷进目标
            // （实测 `V0 = ((union { V src; W dst; }){ .src = s }).dst` 恒得 0）。
            Expr::CompoundLit { .. } => {
                self.gen_expr(e, dst);
                true
            },
            // 结构体/联合返回的调用作成员访问基址 (`f().a`, `f().a.b.c`):
            // 被调方按 SysV 把 <=16B 的聚合放在 rax[:rdx], >16B 放 sret
            // 缓冲 (rax 已指向它)。这里一次性物化到帧临时区并交出地址。
            //
            // 为什么必须有这一臂: 少了它, `gen_lvalue_addr(Call)` 返回 false,
            // 成员链每一层都落到 `gen_expr_member_rvalue` 的回退分支 ——
            // 回退先 `gen_expr(expr)` 求值 (聚合 rvalue 约定: 地址已在
            // dst), 却仍按"值在寄存器"再 spill 一次, 把**临时区地址本身**
            // 写回结果槽 (pr117423: `f3(x).DATA.var_0._0._0` 读回垃圾)。
            // 非聚合返回 (标量/浮点/复数/向量) 一律返回 false, 走原路径。
            Expr::Call { .. } => {
                let ty = e.ty();
                if matches!(ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)) {
                    self.gen_expr(e, dst);
                    let struct_size = ty.size();
                    // 空聚合（GNU `struct {}`，size 0）没有字节可搬，也无可访问成员：
                    // 求值（完成调用副作用）后直接交一个「已取到地址」的答复即可。
                    // 不得落到下面的物化带 —— 帧规划不会为它留复数带（见
                    // `aggregate.rs::value_is_whole_copy` 的 size 0 早返），
                    // 920928-5 的 `struct empty d = f();`（f 为函数指针参数）
                    // 正是在这里 panic。
                    if struct_size == 0 {
                        return true;
                    }
                    if struct_size > 16 {
                        // MEMORY 类: rax 已是被调方写入的 sret 缓冲地址
                        return true;
                    }
                    // <=8B 全值在 rax; >8B 且 <=16B 在 rax:rdx
                    let result_off = self.complex_result_off();
                    self.emit_store(0, result_off, 8);
                    if struct_size > 8 {
                        self.emit_store(2, result_off + 8, 8);
                    }
                    // dst = 指向物化后的 struct 值
                    self.emit_lea_r13(dst, result_off);
                    return true;
                }
                false
            },
            // 聚合 **rvalue** 作成员/下标基址（`(<stmt-expr>).w[0]` —— 表单级内联
            // 把 `f.w[0]` 里的 `f` 换成 StmtExpr 后的常见形）：交付形态只问
            // `rvalue_is_buffer_addr`，成立时 `gen_expr` 的结果就是对象缓冲地址，
            // 直接当基址用。少了这一臂，成员 rvalue 的回退分支会把**缓冲地址本身**
            // 当数据存回结果槽、再取槽地址，读回的是一个栈指针（夹具 rc=31）。
            _ if Self::rvalue_is_buffer_addr(e) => {
                self.gen_expr(e, dst);
                true
            },
            _ => false,
        }
    }
    // 生成表达式值, 数组标识符衰减为指针 (arr → &arr[0])
    pub fn gen_expr_decay(&mut self, e: &Expr, dst: u8) {
        if let Expr::Ident { name, ty, .. } = e {
            if matches!(ty, Type::Array(_, _)) {
                if self.is_global_not_local(&name.name) {
                    // 全局数组: RIP-relative LEA 取地址
                    self.emit_global_addr(dst, &name.name);
                } else {
                    let off = self.stack_home_off(&name.name);
                    // REX.W + REX.B (r13) + REX.R (dst >= 8 → r10/r11/...)
                    let rex = 0x48u8 | 0x01 | (if dst >= 8 { 0x04 } else { 0 });
                    use crate::codegen::x86_64::emit::gas::mem_disp as gas_mem_disp;
                    use crate::codegen::x86_64::emit::gas::REG64 as GAS_REG64;
                    let gas = format!(
                        "lea {}, {}",
                        gas_mem_disp(13, off),
                        GAS_REG64[(dst & 15) as usize]
                    );
                    let mut bytes = vec![rex, 0x8D];
                    if off.abs() < 128 {
                        bytes.push(0x45 | ((dst & 7) << 3));
                        bytes.push(off as i8 as u8);
                    } else {
                        bytes.push(0x85 | ((dst & 7) << 3));
                        bytes.extend_from_slice(&(off as i32).to_le_bytes());
                    }
                    self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
                }
                return;
            }
        }
        // C11 6.3.2.1p3: 复合数组表达式 (*p / s.arr / p[i]) 的值上下文
        // 衰减为首元素地址. gen_expr 对部分形态按数组大小加载内容,
        // 故非 Ident 数组 lvalue 先取地址.
        if matches!(e.ty(), Type::Array(_, _)) && self.gen_lvalue_addr(e, dst) {
            return;
        }
        self.gen_expr(e, dst);
    }
    /// gen_expr 取地址分支 (batch F6 逐字搬迁: Expr::AddrOf arm, 188 行)。
    /// &var / &struct.field / &ptr->field / *ptr: 计算地址到 dst。
    pub fn gen_expr_addrof(&mut self, e: &Expr, dst: u8) {
        if let Expr::AddrOf { e, .. } = e {
            // &var / &struct.field / &ptr->field / *ptr: 计算地址到 dst
            if let Expr::Ident {
                name, ty: id_ty, ..
            } = e.as_ref()
            {
                if matches!(id_ty, Type::Func(_, _))
                    && !self.var_map.contains_key(name.name.as_str())
                {
                    // &func: 函数地址
                    // 沿作用域链解析嵌套函数引用 (支持兄弟/祖先定义)
                    if let Some((unique, hops, offs)) = self.resolve_nested_func_ref(&name.name) {
                        self.load_trampoline_addr(dst, &unique, hops, &offs);
                    } else {
                        let effective_name = self
                            .nested_func_renames
                            .get(&self.current_func_name)
                            .and_then(|m| m.get(name.name.as_str()))
                            .cloned()
                            .unwrap_or_else(|| name.name.to_string());
                        self.emit_func_addr(dst, &effective_name);
                    }
                } else if self.is_global_not_local(&name.name) {
                    self.emit_global_addr(dst, &name.name);
                } else if let Some(&off) = self.vla_offsets.get(name.name.as_str()) {
                    // VLA/VM struct 变量: 取地址 = 数据区基址 (元数
                    // 据槽), 与数组名衰减语义一致 (C11 6.5.3.2: &
                    // 返回对象首地址, 非元数据槽)
                    self.load_stack(dst, off);
                } else {
                    let off = self.stack_home_off(&name.name);
                    // REX.W + REX.B (r13) + REX.R (当 dst >= 8, 编码 r10/r11/r12/...)
                    let rex = 0x48u8 | 0x01 | (if dst >= 8 { 0x04 } else { 0 });
                    use crate::codegen::x86_64::emit::gas::mem_disp as gas_mem_disp;
                    use crate::codegen::x86_64::emit::gas::REG64 as GAS_REG64;
                    let gas = format!(
                        "lea {}, {}",
                        gas_mem_disp(13, off),
                        GAS_REG64[(dst & 15) as usize]
                    );
                    let mut bytes = vec![rex, 0x8D];
                    if off.abs() < 128 {
                        bytes.push(0x45 | ((dst & 7) << 3));
                        bytes.push(off as i8 as u8);
                    } else {
                        bytes.push(0x85 | ((dst & 7) << 3));
                        bytes.extend_from_slice(&(off as i32).to_le_bytes());
                    }
                    self.emit_insn(&Insn::raw_with_gas(&bytes, &gas));
                }
            } else if let Expr::Member {
                expr,
                field,
                is_arrow,
                ..
            } = e.as_ref()
            {
                // &struct.field: 基址 + 字段偏移 (不加载值)
                if *is_arrow {
                    self.gen_expr(expr, dst);
                } else if let Expr::Ident { name, .. } = expr.as_ref() {
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(dst, &name.name);
                    } else {
                        let off = self.stack_home_off(&name.name);
                        // 同一件事的另一份手抄本：dst>=8 时缺 REX.R ⇒ lea 的目的被
                        // 编成低 8 号。改走单源入口 `emit_lea_r13`（它已经在算 REX.R）。
                        self.emit_lea_r13(dst, off);
                    }
                } else {
                    // 通用路径: 基址来自任意 lvalue (如 &s.a.b, &s.i[k].f)
                    if !self.gen_lvalue_addr(expr, dst) {
                        self.gen_expr(expr, dst);
                    }
                }
                // 注意: `->` 时 expr.ty() 是指针类型, 须解引用后再查字段偏移
                let expr_ty = expr.ty();
                let target_ty =
                    self.resolve_complete_struct_ty(Self::member_target_ty(expr_ty, *is_arrow));
                let field_info = match &target_ty {
                    Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, false, _) => {
                        find_field(fields, &field.name).map(|(f, extra)| {
                            let mut fc = f.clone();
                            fc.offset += extra;
                            fc
                        })
                    },
                    _ => None,
                };
                if let Some(ref f) = field_info {
                    // 同 gen_lvalue_addr 的 Member arm: 偏移 > disp32 时
                    // 必须走 movabs+add, `as i32` 截断会算错成员地址。
                    self.add_reg_byte_offset(dst, f.offset as i64);
                }
            } else if let Expr::Deref { e: inner, .. } = e.as_ref() {
                // *ptr: 地址就是指针值
                self.gen_expr(inner, dst);
            } else if let Expr::Index {
                arr,
                idx,
                ty: elem_ty,
                ..
            } = e.as_ref()
            {
                // &arr[i]: 基址 + i * elem_size
                let es = elem_ty.size() as i32;
                if let Expr::Ident {
                    name: arr_name,
                    ty: arr_ty,
                    ..
                } = arr.as_ref()
                {
                    if self.is_global_not_local(&arr_name.name) {
                        // 全局数组 → 取地址; 全局指针 → 加载值
                        if matches!(arr_ty, Type::Array(_, _) | Type::Vector(_, _)) {
                            self.emit_global_addr(0, &arr_name.name);
                        } else {
                            self.emit_global_load(0, &arr_name.name);
                        }
                    } else if self.vla_offsets.contains_key(arr_name.name.as_str()) {
                        let off = self.stack_home_off(&arr_name.name);
                        self.load_stack(0, off);
                    } else if matches!(arr_ty, Type::Array(_, _) | Type::Vector(_, _)) {
                        // 局部数组: LEA 取地址
                        let off = self.stack_home_off(&arr_name.name);
                        self.emit_lea_r13(0, off);
                    } else {
                        // 局部指针: 加载指针值
                        let off = self.stack_home_off(&arr_name.name);
                        self.load_stack(0, off);
                    }
                } else {
                    // 通用路径: 基址来自任意 lvalue/指针表达式 (如 &s.i[k])
                    let arr_ty = arr.ty();
                    if matches!(arr_ty, Type::Array(_, _) | Type::Vector(_, _)) {
                        if !self.gen_lvalue_addr(arr, Self::EVAL_BASE) {
                            self.gen_expr(arr, Self::EVAL_BASE);
                        }
                    } else {
                        self.gen_expr(arr, Self::EVAL_BASE);
                    }
                }
                self.push(0);
                self.gen_expr(idx, 1);
                self.pop(0);
                self.emit_index_scale(es, arr, elem_ty, idx);
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Add,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                )); // add rax, rcx
                if dst != 0 {
                    self.mov(dst, 0);
                }
            } else if matches!(e.as_ref(), Expr::CompoundLit { .. }) {
                // &CompoundLit: 复合字面量的值已经是地址, 直接使用
                self.gen_expr(e, dst);
            } else if let Expr::Real { e: inner, .. } = e.as_ref() {
                // &(__real expr): 实部地址 = 复数变量地址 (实部在偏移 0)
                if let Expr::Ident { name, .. } = inner.as_ref() {
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(dst, &name.name);
                    } else {
                        let off = self.stack_home_off(&name.name);
                        self.emit_lea_r13(dst, off);
                    }
                } else if !self.gen_lvalue_addr(inner, dst) {
                    self.gen_expr(inner, dst);
                }
                // 实部在偏移 0, 无需加偏移
            } else if let Expr::Imag { e: inner, .. } = e.as_ref() {
                // &(__imag expr): 虚部地址 = 复数变量地址 + inner_size
                let inner_ty = inner.ty();
                let inner_sz = match &inner_ty {
                    Type::Complex(ref c) => c.base.size() as i64,
                    _ => inner_ty.size() as i64,
                };
                if let Expr::Ident { name, .. } = inner.as_ref() {
                    if self.is_global_not_local(&name.name) {
                        self.emit_global_addr(dst, &name.name);
                    } else {
                        let off = self.stack_home_off(&name.name);
                        self.emit_lea_r13(dst, off);
                    }
                } else if !self.gen_lvalue_addr(inner, dst) {
                    self.gen_expr(inner, dst);
                }
                // 加上虚部偏移
                if inner_sz != 0 {
                    // add dst, inner_sz: 走 alu_rm_reg_imm32_b64 (恒 0x81 id)
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, inner_sz));
                }
            }
        }
    }

    /// gen_expr `&&label` 标签地址分支 (batch F10 逐字搬迁: Expr::LabelAddr arm)。
    pub fn gen_expr_label_addr(&mut self, e: &Expr, dst: u8) {
        if let Expr::LabelAddr { label, .. } = e {
            // &&label: 加载标签地址到 dst (GNU 扩展)
            // 使用 LEA dst, [RIP + disp32] + label_addr_refs 延迟解析
            // 前缀标签名以避免与函数符号名冲突
            // 嵌套函数内 &&父标签: 走 resolve_nested, 与 Stmt::Goto 保持一致
            let label_name = self.c_label_to_asm_resolve_nested(&label.name);
            self.emit_insn(&Insn::lea_rip(dst));
            let disp32_pos = self.pos() - 4;
            self.label_addr_refs.push((disp32_pos, label_name));
        }
    }
}
