//! emit/expr/aggregate.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::BoolExpect;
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
impl Codegen {
    pub(crate) fn emit_zero_value(&mut self, ty: &Type, dst: u8, sret_off: Option<i64>) {
        if let Some(off) = sret_off {
            self.mov_imm(0, 0);
            self.zero_mem(off, ty.size().max(1));
            self.emit_lea_r13(0, off);
            if dst != 0 {
                self.mov(dst, 0);
            }
            return;
        }
        match ty {
            Type::Void => {},
            Type::Float | Type::Double | Type::LongDouble => {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0)); // xorps xmm0, xmm0
                if dst != 0 {
                    self.mov_imm(dst, 0);
                }
            },
            Type::Complex(inner) if matches!(&inner.base, Type::Float | Type::Double) => {
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 0, 0)); // xorps xmm0, xmm0
                self.emit_insn(&Insn::simd_arith_reg(SimdArithOp::Xorps, SimdWidth::PS, 1, 1)); // xorps xmm1, xmm1
                let result_off = self.complex_result_off();
                let pfx = if matches!(&inner.base, Type::Float) {
                    0xF3u8
                } else {
                    0xF2u8
                };
                let inner_sz = inner.size() as i64;
                self.emit_xmm_r13_disp(pfx, 0x11, 0, result_off);
                self.emit_xmm_r13_disp(pfx, 0x11, 1, result_off + inner_sz);
                if dst != 0 {
                    self.mov_imm(dst, 0);
                }
            },
            Type::Vector(_, _) => {
                let off = self.vector_temp_base(0, ty.size());
                self.mov_imm(0, 0);
                self.mov_imm(2, 0);
                self.zero_mem(off, ty.size().max(1));
                if dst != 0 {
                    self.mov_imm(dst, 0);
                }
            },
            Type::Int128 | Type::UInt128 | Type::Complex(_) => {
                self.mov_imm(dst, 0);
                self.mov_imm(2, 0);
            },
            _ => self.mov_imm(dst, 0),
        }
    }
    pub(crate) fn gen_agg_elem_store(&mut self, r: &Expr, elem_ty: &Type, es: i32, dst: u8) {
        self.push(1); // 保存目标地址 (rcx)
        self.gen_agg_src_addr(r, 6); // rsi = 源地址
        self.pop(7); // rdi = 目标地址
                     // rcx = 拷贝大小: VM struct/union 运行时 (声明点绑定槽优先,
                     // C11 6.2.4p7), 其余编译期元素大小
        if elem_ty.has_vla() {
            if let Some(slot) = self.vm_size_slot(elem_ty) {
                self.emit_mov_mem_r13(1, slot);
            } else {
                self.gen_sizeof_runtime(elem_ty, 11);
                self.mov(1, 11);
            }
        } else {
            self.mov_imm(1, es.max(1) as i128);
        }
        // r11 = 目标地址, 必须在 `rep movsb` 之前取: rep 会把 rdi 前进到目标末尾,
        // 之后读 rdi 得到的是 &elem+n (20070919-1: a = ({... p[3] = b;}) 的块值
        // 变成 p[3]+8, 源读到数组外全 0); rdi/rsi/rcx 都是 rep 的隐式操作数,
        // 只有 r11 既不被 rep 触碰也不与拷贝大小冲突 —— 但必须排在上面
        // `gen_sizeof_runtime(_, 11)` **之后** (它把结果写在 r11)。
        self.mov(11, 7);
        self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
        // rep movsb 走类型化发射：`f3 a4` 才是正确编码。旧的裸字节 `f3 48 a4` 给
        // 字符串指令多挂一枚 REX.W —— 字节粒度由 opcode A4 决定，REX.W 在此纯属
        // 冗余位（objdump 打成 `rep rex.W movsb`），被 rex-hygiene 判据 A 点名。
        self.emit_insn(&Insn::noarg(
            crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
        )); // rep movsb
        self.emit_agg_assign_value(dst, 11, elem_ty, r);
    }

    /// **D136 单一真源 (整体拷贝臂的源地址交付)**: 把聚合 RHS 的**值所在地址**取到
    /// `src` (站点统一用 rsi)。`gen_lvalue_addr` 能处理的形态 (Ident / Member / Index /
    /// Deref / 其 Cast 组合) 地址即本体; 其余是 rvalue, 交付形态由
    /// [`Self::agg_src_is_buffer_addr`] 判定, **不得**一律 `mov src, rax`:
    /// 寄存器返回的小聚合 (如 3 字节 `struct` 按 Integer 类在 rax 交付) 的 rax 是
    /// **数据**, 当地址解引用即段错误 (实测 `a3[0] = sidemake()`, rax = 0x0d0c0b)。
    ///
    /// 已知**未覆盖**的交付形态 (与历史一致, 本站不拓): SSE/向量返回的 ≥16 字节聚合
    /// 的值在 xmm0(:xmm1) 而非 rax(:rdx), 下面的 spill 取不到 —— 由 `init.rs` /
    /// `dispatch.rs` 的 Vector 顶拦截与 [`Self::gen_aggregate_assign_to`] 的按
    /// `abi_classes` 装载路径负责 (向量字段赋值另有 §0.3 D143)。
    pub(crate) fn gen_agg_src_addr(&mut self, r: &Expr, src: u8) {
        if self.gen_lvalue_addr(r, src) {
            return;
        }
        let rv = Self::skip_noop_casts(r);
        self.gen_expr(rv, 0);
        if Self::agg_src_is_buffer_addr(rv) {
            self.mov(src, 0); // rax = 缓冲区地址
            return;
        }
        // 寄存器交付: rax(:rdx) 是数据本体, 先落到帧内临时槽再以槽地址为源
        self.agg_spill_reg_src(rv.ty().size(), src);
    }

    /// [`Self::gen_agg_src_addr`] 的「寄存器交付」分量: 把 rax(:rdx) 里的聚合数据
    /// 落到帧内临时槽, 再把槽地址放进 `src`。RHS **已经**求值过 (不得在这里
    /// 重跑 `gen_expr`, 否则带副作用的 rvalue 被执行两次), 所以下方
    /// [`Self::gen_aggregate_assign_to`] 的两条臂都直接复用本函数:
    ///  · 链式赋值 / 语句表达式臂 (`Assign` / `StmtExpr`);
    ///  · 通用尾路径 (逗号 / 条件等**非 lvalue 源**) —— 该臂历史上自写
    ///   `dst.frame_off() - padded(sz)` 当暂存区, 而本仓帧槽按 8 字节递减连续
    ///   分配, 那段空间正是**紧邻的另一个活变量** (实测 `x = (bump(), src);`
    ///   把 victim 覆写成 x 的副本, 静默错值), 且恒发 8 字节 store 对 sz < 8
    ///   还多写。f10 归一到本函数后, 「暂存落槽」在全仓只有一份实现。
    /// 槽宽 `sz.max(16)` 是下限而非尺寸队集: 它只保证 `rep movsb` 读 sz 字节
    /// 时不会越出 own 槽, 不对目标宽度作任何假定。
    pub(crate) fn agg_spill_reg_src(&mut self, sz: usize, src: u8) {
        let off = self.alloc_sret_slot(sz.max(16));
        self.store_stack(0, off);
        if sz > 8 {
            self.store_stack(2, off + 8); // rdx = 第二部分
        }
        self.emit_lea_r13(src, off);
    }

    /// **D136 单一真源 (整体拷贝臂的源交付形态)**: 求值聚合 RHS 后 rax 里是
    /// **缓冲地址**还是**数据**。默认沿用 [`Self::rvalue_is_buffer_addr`]
    /// (「装不进寄存器 ⇒ 内存交付」这条 ABI 轴), 只补一条本仓自己的物化约定:
    ///  · `CompoundLit` **与尺寸无关**地在栈上建好后交地址 —— `value_is_whole_copy`
    ///   的 `size() > 8` 阈值描述的是「调用/返回时值装不装得进寄存器」, 而复合
    ///   字面量从来不走寄存器 (`gen_expr_compound_lit` 恒 `lea` 临时槽)。
    ///   不补这一条, `qa[0] = (struct Q4){7,9};` (size 4) 会把临时槽地址当数据
    ///   灌进目标 (实测交出指针字节)。
    ///  · `Assign` / `StmtExpr` 刻意**不**在这里放行: 它们作为本函数的调用者,
    ///   交付形态正是 [`Self::emit_agg_assign_value`] 刚定下的「与
    ///   `assign_needs_whole_copy` 同轴」的回答, 与 `rvalue_is_buffer_addr` 一致,
    ///   所以按原轴问即可。
    pub(crate) fn agg_src_is_buffer_addr(e: &Expr) -> bool {
        if matches!(Self::skip_noop_casts(e), Expr::CompoundLit { .. }) {
            return true;
        }
        Self::rvalue_is_buffer_addr(e)
    }

    /// **D136 单一真源 (整体拷贝臂的表达式值交付)**: 拷贝完成后把「该赋值表达式的
    /// 值」放进 `dst`, 目标地址由未受 `rep movsb` 影响的 `addr_reg` 提供。
    ///
    /// 判据与 [`Self::rvalue_is_buffer_addr`] 对 `Assign` 的回答**同一条**:
    /// [`Self::assign_needs_whole_copy`] 成立 ⇒ **目标地址**即值 (链式整体拷贝
    /// `a = (b = c)` 与语句表达式块值靠它传递); 否则 ⇒ **数据** (与标量臂
    /// 「store 后 rax 仍是值」、以及消费者 `lvalue.rs::gen_expr_member_rvalue` 把
    /// ≤8 聚合 rvalue 当数据物化的假定一致)。
    ///
    /// 旧写法只读 [`Self::value_is_whole_copy`] (尺寸轴), 于是「因**交付轴**才进
    /// 拷贝臂」的小聚合赋值被交成数据: `c1 = (c2 = ({ …; t; }))` (2 字节) 里内层
    /// 赋值交出的是 `c2` 的字节, 外层按 `rvalue_is_buffer_addr` 的同一回答把它当
    /// 地址解引用 —— 段错误, 或地址若像指针就把垃圾拷进 c1 (small_agg_rvalue 夹具
    /// 轴 6, 实测 rc=6)。尺寸 ∈{3,5,6,7} 且 RHS 是具名 lvalue 的那种赋值仍交数据:
    /// 那一形状的 `assign_needs_whole_copy` 本来就不成立 (拷贝只因存储宽度轴而发)。
    /// ≤8 时按 8 字节读回目标: 与修前标量臂按 8 字节**写**同一宽度, 不比修前更越界。
    pub(crate) fn emit_agg_assign_value(
        &mut self,
        dst: u8,
        addr_reg: u8,
        ty: &Type,
        rhs: &Expr,
    ) {
        if Self::assign_needs_whole_copy(ty, rhs) {
            if dst != addr_reg {
                self.mov(dst, addr_reg);
            }
        } else {
            self.emit_load_qword_indirect(dst, addr_reg); // mov dst, [addr]
        }
    }
    /// 聚合**形态**判据: 结构体/联合体/数组/原子/向量。与「值模型」判据
    /// [`Self::value_is_whole_copy`] 分开, 两者一起构成聚合赋值分发的全部知识,
    /// 不允许在调用方重写形状队集。
    pub(crate) fn is_aggregate_shape(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Struct(_, _, _, _, _)
                | Type::Union(_, _, _, _, _)
                | Type::Array(_, ArraySize::Const(_))
                | Type::Atomic(_)
                | Type::Vector(_, _)
        )
    }

    /// 聚合**值模型**判据: 该类型的值必须整块拷贝, 不能用恒 8 字节的标量
    /// store 承载 (尺寸装不进一个寄存器, 或者尺寸是运行时值)。这也是
    /// `va_arg` 缓冲区交付 (`va_arg_result_in_memory`) 与内存返回
    /// (`needs_memory_return`) 共用的同一条「装不进寄存器」轴。
    ///
    /// 「装得进」的判据是标量 store 的**编码宽度集** {1,2,4,8}, 不是 `<= 8`:
    /// packed 位域结构体可以只有 3 字节 (`struct __attribute__((packed))
    /// { int b : 24; }`), 标量路径没有 3 字节宽度, 会退到 8 字节 store ——
    /// 多写的 5 字节把紧随其后的全局/栈槽清零, 实测 `f = c[46] = h;` 的
    /// 外层循环计数器被反复清 0 而挂死 (pr89111)。
    pub(crate) fn value_is_whole_copy(ty: &Type) -> bool {
        if !Self::is_aggregate_shape(ty) {
            return false;
        }
        let sz = ty.size();
        // 空聚合（GNU 空结构体，size 0）没有字节：标量 store 与整块拷贝都无事
        // 可做。若按「尺寸不在 {1,2,4,8}」把它判成整块拷贝，`struct b d = f();`
        // 会去要 f() 的物化缓冲地址（f 是函数指针参数时走不到调用快路径，
        // 落到 `gen_lvalue_addr(Call)` 的 `complex_result_off`）—— 920928-5.c
        // 在没有复数物化带的函数里直接 panic。
        if sz == 0 && !ty.has_vla() {
            return false;
        }
        // ABI 轴只有「装不进寄存器」(size > 8) 与 VLA 两种；{3,5,6,7} 的定宽
        // store 问题属于 §230 的存储宽度轴（`agg_store_is_whole_copy`），
        // 合并时曾被并进来，导致 3 字节聚合被当成 ABI 内存类（D136/D531）。
        ty.has_vla() || sz > 8
    }

    /// **D136 单一真源 (存储宽度轴)**: 该聚合类型被整体赋值时, 存储是否**必须逐字节
    /// 整体搬运** (`rep movsb`) 而不能发一条定宽标量 store。
    ///
    /// 与 [`Self::value_is_whole_copy`] 是**两条正交轴, 不得合并放宽**:
    ///  · `value_is_whole_copy` 问的是 ABI 的「值**装不装得进寄存器**」 (返回 / 实参 /
    ///    `va_arg` 交付都靠它), 阈值 `size() > 8` 是 SysV 的整定;
    ///  · 本判据问的是「一条 store 必须**恰好触达多少字节**」, 与能否进寄存器无关。
    /// 后端定宽标量 store 阶梯只会发 `1 / 2 / 4 / 8` 字节 (见 `dispatch.rs` /
    /// `init.rs` 各处的 `match size(){1,2,4,_ => movq}`), `_` 臂对**任何**其它尺寸恒发
    /// 8 字节: 尺寸 ∈ {3,5,6,7} 的聚合因此**越界写 5~1 字节**踩坏紧邻对象, 而前几个
    /// 载荷字节常「碰巧对」⇒ 静默写坏内存且不报错 (实测 `struct S3 { char v[3]; }` 经
    /// `*dp = src;` / `arr[0] = src;`, canary 被清脏; 无需 `__attribute__((packed))`,
    /// 也无需 VLA —— 故可达性不依赖任何类型扩展属性)。
    ///
    /// 队集刻意**不含 `Type::Vector`**: SIMD 向量 (尺寸只可能是 2/4/8/16/32…, 永不是奇数)
    /// 有自己的物化+整体拷贝路径 (`dispatch.rs` / `init.rs` 的 Vector 顶拦截), 把它纳进来
    /// 会在 `gen_lvalue_addr` 失败的回退里把这些路径改向 `rep movsb` 按地址读源。
    /// 队集取 `Type::Array(_, _)` (含 VLA 数组, 与 Deref 臂历史一致, 比
    /// [`Self::is_aggregate_shape`] 的 `Array(_, Const)` 宽): VLA 数组的 `size()` 是运行时
    /// 值, 定宽阶梯根本无法表达它该触达多少字节。
    ///
    /// 尺寸 0 (C 的 `struct {}` 扩展) 也归本判据: `_` 臂会发 8 字节 `movq` 越界写,
    /// 而整体拷贝臂按 `sizeof` 搬运 (`gen_agg_elem_store` 的 `es.max(1)` 下限是既有
    /// 实现, 早于本站)。
    ///
    /// 不得在站点内联重写尺寸判据; 承载「聚合整体赋值分发」的十处内联判据一律问
    /// [`Self::agg_assign_is_whole_copy`] (其中五处是零调用者孪生, 见下)。
    pub(crate) fn agg_store_is_whole_copy(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Struct(_, _, _, _, _)
                | Type::Union(_, _, _, _, _)
                | Type::Array(_, _)
                | Type::Atomic(_)
        ) && (ty.has_vla() || !matches!(ty.size(), 1 | 2 | 4 | 8))
    }

    /// **D136 单一真源 (聚合整体赋值的总分发)**: 该次赋值是否必须走整块拷贝臂。
    /// 三条正交轴的**并**, 缺一即回到本站取证过的判据分叉:
    ///  · [`Self::agg_store_is_whole_copy`] —— 存储宽度轴 (尺寸 ∈ {3,5,6,7,…} 时定宽
    ///    阶梯越界写, 本站主症状);
    ///  · [`Self::value_is_whole_copy`] —— ABI「装不进寄存器」轴 (>8B / VM 类型), 也是
    ///    Vector 唯一在此出现的方式 (与两处历史 Ident 臂等价);
    ///  · RHS 是 `CompoundLit` —— 聚合 rvalue 按**地址**交付, 定宽阶梯会把地址当数据
    ///    写入 (既有 Ident 臂条款; 实测 Index/Deref 形历史上漏了它: `qa[0] = (struct Q)
    ///    {1,2};` size 4 交出指针字节)。**该分量只看剥掉 no-op `Cast` 后的形态**, 且
    ///    自 f11 起**由本函数自己剥** —— 旧签名收一个 `rhs_is_compound_lit: bool`, 于是
    ///    「剥不剥壳」这件事又回到站点手里: 实测五个活站点里只有 Member 臂传剥壳后的值
    ///    (`q = (struct Q4)(struct Q4){14,15};` 尺寸 8 完全靠 CL 条款路由), Ident / Index /
    ///    Deref / 通用回退 四臂传未剥壳的值 ⇒ 同一形状的赋值在四臂上静默错值 rc=0
    ///    (交出临时槽地址字节), 而取源那半 (`gen_agg_src_addr` / `agg_src_is_buffer_addr`)
    ///    一直是剥壳的 —— 一次决策的两半互相矛盾。判据既然立为单一真源, RHS 就必须由它
    ///    自己看, 站点无从再写第二份口径 (与返回端 `stmt.rs` 的 `ecl` 同一条仓库级约定)。
    /// 消费点: 本函数在码上共有 **10 处** 调用, 但只有 dispatch.rs 的 **5 个站点是活的**
    /// (Ident / Index / Deref / **Member** / 通用 lvalue 回退, 均走 `gen_expr` 一侧);
    /// init.rs 那 5 处的孪生宿主 `gen_expr_assign` **实测零调用者** (全仓 grep 只有
    /// 定义与本注释), 修它只为阻止两份孪生各自漂移, 不构成第二组端到端证据。
    /// 首登时说的「八个站点」两头都报错: 漏了 Member 臂, 又把死的孪生当活的。
    pub(crate) fn agg_assign_is_whole_copy(ty: &Type, rhs: &Expr) -> bool {
        Self::agg_store_is_whole_copy(ty)
            || Self::value_is_whole_copy(ty)
            || (matches!(Self::skip_noop_casts(rhs), Expr::CompoundLit { .. })
                && Self::is_aggregate_shape(ty))
            // 上游 §5.15 的**交付轴**与上面三条存储/形态轴正交：StmtExpr / 链式
            // 赋值 / 物化过的聚合三元在 rax 里交的是缓冲地址，与对象大小无关。
            // 缺这一轴，8 字节聚合（内核 `guard(mutex)` 的 `class_mutex_t`）会被
            // `mov_to_stack` 把地址写进变量。两条轴只在这里并一次：站点仍只问
            // 本函数；`assign_needs_whole_copy` 的非冲突区调用点保持原样，且它
            // 经 `rvalue_is_buffer_addr` 的递归只收内层 `r`，不会绕回本函数。
            // Vector 仍按本地约定留给自己那条物化+整体拷贝路径：上游
            // `is_aggregate_shape` 含 Vector，不挡一下会把小尺寸 SIMD 改向
            // `rep movsb` 按地址读源（见 `agg_store_is_whole_copy` 的注释）。
            || (!matches!(ty, Type::Vector(_, _)) && Self::assign_needs_whole_copy(ty, rhs))
    }

    /// **D135 单一真源**: 聚合按值返回 (ret_sz > 8 且未走 Memory 类 sret / SSE-128
    /// 合并返回, 即 Integer-class `rax:rdx` 两半装载) 时, 返回表达式若是聚合
    /// **lvalue** —— 解引用 (`*p`) / 成员 (`w.m`) / 下标 (`arr[i]`), 含经引用参数
    /// 落地的 `return o` —— 必须先整块物化到帧内槽、再按两半装载寄存器, **不得**
    /// 落入只按标量做 8 字节 load 的返回端 catch-all (那样高半 `rdx` 从不设, 第三
    /// 字段起是栈残值 / 垃圾, 实测 `copy_ref` 的 `x.c` 与 `return w.m` / `arr[i]`
    /// 全错)。
    ///
    /// 判据只看**剥掉 no-op `Cast` 后的源形态** (与 [`Self::skip_noop_casts`] 同源;
    /// f9 返工后返回端**整条**分发链同口径, 见 `stmt.rs` 的 `ecl`):
    ///  · `Call` / `VaArg` 由 rvalue 通道 (`rvalue_is_buffer_addr` / `needs_memory_return`)
    ///    交付, 不在此列;
    /// · `CompoundLit` / `InitList` 由返回端的初始化物化臂 (`gen_init_list_at` +
    ///    `alloc_sret_slot`) 接住, 不在此列;
    /// · `Assign` / `StmtExpr` 同上走 `rvalue_is_buffer_addr` 的「rax = 缓冲区地址」
    ///    装载, 不在此列;
    /// · `Ident` 走直接 rax:rdx 两半装载 (具名局部即对象本体)。
    /// 返回端 (`stmt.rs` 的 `is_agg_ret` 非向量分支) 是本站点唯一消费者, 不得
    /// 在别处重写形态队集。
    pub(crate) fn agg_retval_src_is_lvalue(e: &Expr) -> bool {
        matches!(
            Self::skip_noop_casts(e),
            Expr::Deref { .. } | Expr::Member { .. } | Expr::Index { .. }
        )
    }

    /// **D135 f9 返工 (单一真源)**: 聚合按值返回的源是否是**初始化器形态**
    /// (`CompoundLit` / `InitList`) —— 两者都不能经 `gen_expr` 求值 (CompoundLit
    /// 交地址、InitList 根本只发 `ud2`), 必须由返回端的 `gen_init_list_at` 物化臂
    /// 接住。与 [`Self::agg_retval_src_is_lvalue`] 同一条「剥掉 no-op `Cast` 后看
    /// 形态」的轴; 旧写法在 `stmt.rs` 里内联 `matches!(e, ...)` **不剥壳**, 于是
    /// `return (struct P)(struct P){7,8,9};` 绕过物化臂直落 catch-all, 实测交出的
    /// 是栈地址字节 (静默错值)。返回端只准问本函数。
    ///
    /// **牙齿范围 (D135 收口时实测, 不得误读)**: 本判据对 `CompoundLit` **没有**独立的
    /// 端到端牙齿 —— 把它中和 (`false &&`) 后 C 侧 `compound`/`cast_compound` 仍然正确,
    /// 因为 [`Self::rvalue_is_buffer_addr`] 已把 `CompoundLit` 列为「rax = 缓冲地址」,
    /// catch-all 的同一条单一真源能独立完成交付。保留本臂是为了给 `InitList` 一个出口
    /// (它不在 `rvalue_is_buffer_addr` 队集里, 落到 catch-all 会发 `ud2`), 因此本判据的
    /// 牙齿只有纯函数直测 (`d135_agg_retval_src_is_init_form_strips_noop_cast_and_is_exclusive`),
    /// 不在 `d135_agg_return_delivery` 夹具里。C++ 的花括号 / 复合字面量返值**根本不进
    /// 本臂** (实测反汇编: 目标地址经 `mov -0x40(%r13),%rax` 从槽里取, 与 C 侧的直接帧
    /// 偏移存法不同一条路径) —— 见 §0.3 D141。
    pub(crate) fn agg_retval_src_is_init_form(e: &Expr) -> bool {
        matches!(Self::skip_noop_casts(e), Expr::CompoundLit { .. } | Expr::InitList { .. })
    }

    /// 这条聚合赋值是否走「先把目标地址物化到一个 sret 帧槽、再整块 `rep movsb`」那一形
    /// （发射侧在 `dispatch.rs` 的 `AggDst::Indirect` 分支，每次多占一个 8 字节地址槽）。
    ///
    /// 为什么要把这条判据从发射侧抽出来：规划期的 sret 预算扫描 (`emit/func_setup.rs` 的
    /// `sret_bytes_expr`) 必须与发射侧用**同一个谓词**，否则两边口径不一致就是 E1128。
    /// 实测 `block/blk-mq.o` 的 `blk_mq_extract_queue_requests`：`*queue_rqs = matched_rqs;`
    /// 就是这一形（目标地址运行时可得、不是 `Ident`），发射侧要 8B（步长 16）而规划算出
    /// `sret_need=0` ⇒ 第一个槽就压穿 spill 带顶。发射侧还多一个 `gen_lvalue_addr` 能否成功的
    /// 条件，那个在扫描期不可知（它会发指令），所以本谓词只描述形状；形状成立时**保守地当成要
    /// 槽**（宁可多留 16B 也不能少留 —— 多留只花帧字节，少留是硬错）。
    pub(crate) fn assign_needs_addr_slot(lv: &Expr, ty: &Type, rhs: &Expr) -> bool {
        !matches!(lv, Expr::Ident { .. }) && Self::assign_needs_whole_copy(ty, rhs)
    }

    /// 整数内型 `_Complex`（`_Complex short/int/long` 等，非浮点内型）的 **rvalue**：
    /// `gen_expr` 交付的是帧底复数带的**地址**（值在 `[rax]`），而不是值对。
    ///
    /// 这是 complex 值模型与聚合值模型的交叉点：浮点内型复数走 xmm0/xmm1 值通道，
    /// 整数内型复数没有 SSE 通道，而两个 GP 分量又无法用一条标量 store 承载，
    /// 统一落到 `complex_result_off()` 的帧带（见本文件整数内型 Complex 分支与
    /// `finish_complex_assign_value`）。消费侧（传参 / 聚合赋值源 / 返回）必须
    /// 按「内存交付」读值；当成 rax=值对使用会拿到带地址本身
    /// （compat/struct-by-value-12 的 `check(g, (_Complex short)1)` 即此）。
    ///
    /// lvalue 形态（Ident/Member/Index/Deref）不在此列：调用点的 lvalue 分支
    /// 直接按变量槽取地址，不经过复数带。
    pub(crate) fn is_int_complex_rvalue(e: &Expr) -> bool {
        let e = Self::skip_noop_casts(e);
        matches!(e.ty(), Type::Complex(ref c)
            if !matches!(c.base, Type::Float | Type::Double | Type::LongDouble | Type::Float128))
            && !matches!(
                e,
                Expr::Ident { .. } | Expr::Member { .. } | Expr::Index { .. } | Expr::Deref { .. }
            )
    }

    /// 这条聚合赋值是否必须走「整块拷贝」通道（而不是把 rax 低 8 字节标量 store 进目标）。
    ///
    /// 两条轴只要有一条成立就必须整块搬:
    ///  * **类型轴** [`Self::value_is_whole_copy`] —— 对象装不进一个寄存器（尺寸 > 8 或运行时尺寸）；
    ///  * **交付轴** [`Self::rvalue_is_buffer_addr`] —— 右值本身在 rax 里交付的是**缓冲地址**
    ///    (复合字面量 / 语句表达式 / 已被整块拷贝的链式赋值 / 物化过的聚合三元)，
    ///    与对象大小无关。
    ///
    /// 交付轴是那条错误：旧写法在**每个站点**各自把「小尺寸 + CompoundLit」
    /// 硬写一遍（`dispatch.rs` 的 `is_aggregate`、本文件的 `assign_needs_addr_slot`、
    /// `abi/call.rs` 的两处实参分类），于是 `g = ({ struct s t; …; t; })`（语句表达式，
    /// 2 B 结构）三条都不命中，rax 里的**地址**被当 8 字节数据写进 `g`。现在两条轴各自
    /// 只有一个真源，站点只问本函数。
    pub(crate) fn assign_needs_whole_copy(ty: &Type, rhs: &Expr) -> bool {
        Self::is_aggregate_shape(ty)
            && (Self::value_is_whole_copy(ty) || Self::rvalue_is_buffer_addr(rhs))
    }

    /// 聚合 **rvalue 的交付形态**: `true` = 求值后 rax 里是**缓冲地址**
    /// (内存交付), `false` = rax(:rdx) 就是**数据** (寄存器交付)。
    ///
    /// 判据按**发射端的实际交付**逐形给答案, 而不是先按大小一刀切 ——
    /// 只有 `Call`/`VaArg`/`Cond` 三形的交付位置真正由尺寸决定 (SysV 分类 /
    /// `gen_expr_cond` 的物化门), 其余三形的发射端**恒**交付缓冲地址:
    ///
    /// | 形态 | 发射端 | 交付 |
    /// |---|---|---|
    /// | `CompoundLit` | `gen_expr_compound_lit` 尾部 `lea -off(%r13), dst` | 恒地址 |
    /// | `StmtExpr` | `gen_stmt_expr_value` 先整块拷进 sret 槽再 `lea` | 恒地址 |
    /// | `Assign` | 赋值路由 [`Self::assign_needs_whole_copy`] 一旦成立, dst = 目标地址 | 与路由同判据 |
    /// | `Call` / `VaArg` | 按 SysV 类 / `va_arg` 缓冲交付 | 由尺寸决定 |
    /// | `Cond` | [`Self::cond_materializes_aggregate`] | 由尺寸决定 |
    ///
    /// 旧写法把 `value_is_whole_copy`（尺寸轴）放在最前面当总门, 于是**小聚合**的
    /// 上述前/后三形一律被报成「寄存器交付」: `g = ({ struct s t; …; t; })` 把
    /// 物化槽地址当 8 字节数据写进 `g`。
    ///
    /// 调用侧按值存实参、下标/成员基址、返值转发等所有「拿 rvalue 当源」
    /// 地方都只准问本函数, 不得各自重写形态队集 —— 否则会出现
    /// 「把缓冲地址当数据存槽」同型错误 (被调方读出指针字节)。
    pub(crate) fn rvalue_is_buffer_addr(e: &Expr) -> bool {
        // 复数这一位取**剥壳之前**的类型: no-op `Cast` 的内层可能是 lvalue
        // (`(CI)ci`), 但 `gen_expr` 对这条 Cast 仍按 complex rvalue 约定交**地址**
        // (cast.rs 的同内型直通臂)。先剥壳再看会让它被当成 lvalue 数据 —
        // 实参路径因此把地址字节当值存槽 (实测 `complex_inner_matrix.c` 的
        // CASTARG-ii 打出指针值)。
        let complex_by_addr = matches!(e.ty(), Type::Complex(_) | Type::Imaginary(_));
        // 同内型的 `_Complex` → `_Complex` 转换在 cast.rs 是**直通臂**, 不管内层
        // 是 lvalue 还是字面量, `gen_expr` 都按 complex rvalue 约定交地址 ——
        // 所以这里不能剥壳后按内层形态回答 (剥成 Ident 会得到 false)。
        if complex_by_addr && matches!(e, Expr::Cast { .. }) {
            return true;
        }
        let e = Self::skip_noop_casts(e);
        let ty = e.ty();
        // D340 —— `_Complex` / `_Imaginary` rvalue 的交付与**尺寸**无关: 求值后 rax
        // 一直是「那对分量的地址」(结果带 / 物化缓冲), 实部另在 xmm0/st(0)。
        // `value_is_whole_copy` 只看 >8 的聚合, 于是 8 字节的 `_Complex int`
        // 被报成寄存器交付: 调用端把缓冲地址当 8 字节**数据**存槽, 被调方读出一个栈
        // 地址 (实测 `show_i(f())` 的 `f` 返回 `_Complex int` 交 0x7ffc…, 而 gcc 交
        // 6/7); 同一条约定在 `_Complex double` (16B) 上因为尺寸碰巧 >8 才是对的。
        // lvalue 形态 (Ident/Member/Index/Deref) 仍归各自的取址分支, 不走这里。
        // 门取两侧的**并**：上游 `is_aggregate_shape` 不能漏（2 字节 struct 的
        // StmtExpr 也走交付轴，§5.15），本地复数轴同样不能漏；只按本地的
        // `value_is_whole_copy` 会把小尺寸聚合整批挡在门外。
        if !complex_by_addr && !Self::is_aggregate_shape(&ty) {
            return false;
        }
        match e {
            Expr::Call { .. } => Self::needs_memory_return(&ty) || complex_by_addr,
            Expr::VaArg { .. } => Self::va_arg_result_in_memory(&ty) || complex_by_addr,
            // 复合字面量：ABI 轴只在「装不进寄存器」时才算地址交付；小尺寸
            // 复合字面量的「恒交缓冲地址」条款专属 `agg_src_is_buffer_addr`
            // （D136 的补充分量），不能并进这条原轴 —— 并进来会让 3 字节形在
            // 这里是 `true`，补条款就再也验不出来。
            Expr::CompoundLit { .. } => complex_by_addr || Self::value_is_whole_copy(&ty),
            // 上游：StmtExpr 只在聚合对象上按地址交付。
            Expr::StmtExpr { .. } => matches!(&ty, Type::Struct(..) | Type::Union(..)),
            // 上游：链式赋值的交付位置就是内层赋值走的那条路由。
            Expr::Assign { r, .. } => Self::assign_needs_whole_copy(&ty, r),
            // 跨类型的 Cast 会另建物化缓冲 (`skip_noop_casts` 已把同类型的 no-op 壳剥掉),
            // 复数那一形由 `gen_expr_cast` 交分量带的地址 (上面的同源约定)。
            Expr::Cast { .. } => complex_by_addr,
            // 聚合三元 `c ? s1 : s2`: 值是选中那一整个对象, `gen_expr_cond`
            // 把两支都物化进一个帧内临时槽后交付其地址 (与上面同一条约定)。
            // 报告成寄存器交付会让消费端把 rax 当数据存槽 —— sqlite3 lemon
            // parser 的 `tok = (a.n==0 ? a : b);` 因此只写对 `Token.z`,
            // `Token.n` 留残值, CREATE TRIGGER 算出 7.9MB 的拷贝长度。
            Expr::Cond { .. } => {
                Self::cond_materializes_aggregate(&ty) || complex_by_addr
            },
            // 具名变量 / 成员 / 下标 / 解引用等 lvalue 形态由各自的源分支
            // (取地址后按块装载) 处理, 不走 rvalue 通道。
            _ => false,
        }
    }

    /// 聚合三元是否走「两支各整块拷进帧内临时槽、交付槽地址」那一形。
    ///
    /// 这条判据有两个读者, 必须是同一个答案: `gen_expr_cond` 用它**选发射路径**,
    /// [`Self::rvalue_is_buffer_addr`] 用它**报告交付形态**。两边一旦分叉,
    /// 消费端与发射端对同一个 rax 的解释就不同 (地址 vs 数据)。
    ///
    /// 判据**只看形态, 不看尺寸**。旧写法带 `value_is_whole_copy(ty)` (尺寸轴),
    /// 于是 ≤16 B 的聚合三元掉进标量路径, 两支各自 `gen_expr(then_/else_, dst)`;
    /// 而两支的交付位置由**各自表达形态**决定, 不由尺寸决定 ——
    /// `StmtExpr` (`__always_inline` 展开) 与 `CompoundLit` 都恒交付缓冲地址。
    /// 实测现场 (7.1 `vm_brk_flags`):
    ///   `const vma_flags_t v = is_exec ? mk_vma_flags(VMA_EXEC_BIT) : EMPTY_VMA_FLAGS;`
    /// `vma_flags_t` 是 8 B 结构体 (bitmap word), dcc 把临时量的**栈地址**
    /// 写进 `v` 再按值传给 `do_brk_flags`, 于是匿名 BSS VMA 的 `vm_flags`
    /// 成了 `0xffffc900…`（一个内核栈指针）: bit 3 (7.1 的 `VM_SHARED`)
    /// 被偶地址置位, `do_anonymous_page` 对 `VM_SHARED` 的检查直接返回
    /// `VM_FAULT_SIGBUS` —— 用户态写 `__environ` 即被 SIGBUS 打死。
    pub(crate) fn cond_materializes_aggregate(ty: &Type) -> bool {
        matches!(ty, Type::Struct(..) | Type::Union(..))
    }

    /// 形态分类视图: 剥掉**同类型** (no-op) 的 `Cast` 包装。
    ///
    /// 判据与值模型同源: 类型完全相同的转换既不改变位模式也不改变交付位置
    /// (`gen_expr_cast` 对它是转发内层), 因此「它是地址还是数据」这个问题
    /// 只能问剥壳后的真实形态。C++ 的类拷贝/成员赋值会在 rvalue 上留一层
    /// `Cast{同一类}`, 不剥壳便落入恒 16 字节的通用物化路径, 把 `gen_expr`
    /// 交付的**缓冲地址**当数据写进目标 (`d = s.f` 第一 quad 是指针字节)。
    /// 跨类型的转换 (派生→基类、复合字面量重建) 会另建物化缓冲, 包装必须
    /// 保留 —— 它的地址才是值。
    pub(crate) fn skip_noop_casts(mut e: &Expr) -> &Expr {
        while let Expr::Cast { ty, e: inner, .. } = e {
            if inner.ty() == *ty {
                e = inner;
            } else {
                break;
            }
        }
        e
    }

    /// 聚合目标地址 → 指定寄存器。[`AggDst`] 四种寻址方式的唯一解释器
    /// (旧写法在函数内四处重复 `if is_global_dst { global } else { lea }`)。
    pub(crate) fn emit_agg_dst_addr(&mut self, dst: &AggDst, reg: u8) {
        match dst {
            AggDst::Global(name) => self.emit_global_addr(reg, name),
            // VM struct/VLA: 帧槽存的是数据区基址, 不是数据本体
            AggDst::Local {
                vla: Some(slot), ..
            } => self.load_stack(reg, *slot),
            AggDst::Local { off, .. } => self.emit_lea_r13(reg, *off),
            // 运行时地址: 调用方已把它存进帧槽
            AggDst::Indirect { addr_slot } => self.load_stack(reg, *addr_slot),
        }
    }

    /// 具名变量目标入口 (历史签名)。目标寻址方式一律解析成 [`AggDst`]。
    pub(crate) fn gen_aggregate_assign(&mut self, dst_name: &str, dst_ty: &Type, r: &Expr) {
        let is_global = self.is_global_not_local(dst_name);
        let dst_off = if is_global {
            0 // placeholder, not used for global dest
        } else {
            self.var_offset(dst_name)
        };
        let vla = if is_global {
            None
        } else {
            self.vla_offsets.get(dst_name).copied()
        };
        let dst = if is_global {
            AggDst::Global(dst_name.to_string())
        } else {
            AggDst::Local { off: dst_off, vla }
        };
        self.gen_aggregate_assign_to(&dst, dst_ty, r);
    }

    /// `_Complex` 目标的源是否**不是**同内型的复数对象表示 —— 唯一判据点。
    ///
    /// C6.3.1.8p1/p4: 任何算术类型都可隐式转成复数类型 (实部 = 转换后的标量,
    /// 虚部 = +0), 复数→复数则是**逐分量**的。只有「源已经是目标的对象表示」
    /// (同内型 `_Complex`) 才允许按分量直读或整体字节搬运; 标量源与异内型源
    /// 一律要先经 [`Self::gen_aggregate_assign_to`] 转换。
    /// 赋值 / 实参 / 返回三类站点共用本函数, 不得在站点重写宽度或内型判据
    /// (旧写法在 call.rs 只认 `Complex→Complex` 一条轴, 标量实参 `take(11)`
    /// 于是按复数对直读物化区, 分量全 0; 返回端同类缺失见
    /// [`Codegen::gen_complex_return`])。
    ///
    /// `_Imaginary` 源: 同内型时沿用既有交付约定 (分量路径各自补零实部),
    /// 内型不同时同样需要逐分量转换。
    pub(crate) fn complex_src_needs_convert(dst: &Type, src: Type) -> bool {
        match dst {
            Type::Complex(d) => match src {
                Type::Complex(s) => s.base != d.base,
                Type::Imaginary(s) => s.base != d.base,
                _ => true,
            },
            _ => false,
        }
    }

    /// 把任意表达式按目标类型物化到一个帧内临时槽, 返回槽偏移。
    /// 这是 [`Self::gen_aggregate_assign_to`] 的「目标是帧内临时槽」特例,
    /// 供返回 / 实参这类「先按目标类型落地、再按 SysV 分类装载寄存器」的
    /// 站点复用 —— 转换语义仍然只有 `gen_aggregate_assign_to` 一处。
    pub(crate) fn materialize_value_slot(&mut self, ty: &Type, r: &Expr) -> i64 {
        let slot = self.alloc_sret_slot(ty.size().max(16));
        self.gen_aggregate_assign_to(
            &AggDst::Local {
                off: slot,
                vla: None,
            },
            ty,
            r,
        );
        slot
    }

    /// D340 —— 声明初始化的复数目的只有这一个入口: 需要**内型转换**的源交分量臂
    /// (`gen_aggregate_assign_to`, 与 `=` 同一份实现), 其余沿用 `gen_complex_init`
    /// 的字面量 / LD 物化臂。站上之前这一形整个由 `gen_complex_init` 自己判, 于是同一个
    /// 源在两形里结果不同 —— `w_f = s_i;` 对而 `_Complex float w_f = s_i;` 交 0/0, 这与
    /// D94/D95/D342 是同一味: 一条规则被抄成数份, 改一份＝没改。
    /// `_Imaginary` 源不在这里接管 (它只有单个分量, 仍归 `gen_complex_init` 的补零臂)。
    pub(crate) fn gen_complex_decl_init(&mut self, name: &str, dst_ty: &Type, init: &Expr) {
        let inner = match dst_ty {
            Type::Complex(c) => c.base.clone(),
            _ => return,
        };
        if matches!(init.ty(), Type::Complex(_))
            && Self::complex_src_needs_convert(dst_ty, init.ty())
        {
            let dst = AggDst::Local {
                off: self.var_offset(name),
                vla: None,
            };
            self.gen_aggregate_assign_to(&dst, dst_ty, init);
            return;
        }
        self.gen_complex_init(name, &inner, init);
    }

    pub(crate) fn gen_aggregate_assign_to(&mut self, dst: &AggDst, dst_ty: &Type, r: &Expr) {
        // **D148**: 逗号表达式的值就是右操作数的值, 左半只求副作用。此前整枚
        // `Comma` 落进 `got_src` 的 `_ => false`, 被通用 rax:rdx 物化路径按 16
        // 字节截断 —— 尺寸 ∈ (8,16] 的聚合只有前 8 字节是真数据, 高半是从未
        // 装载的 rdx 残值 (实测 `x = (0, g);` 得 `1 2 562555912`, gcc `1 2 3`)。
        // 剥掉逗号壳后, 交付形态由那一枚真实源决定 (`Ident` 直接取全局/帧地址、
        // `Cond` 取已物化的临时槽地址), 一条 `rep movsb` 覆盖全部字节。求值次数
        // 与 `gen_expr_comma` 同轴: 左半一次、右半一次, 不重跑。
        if let Expr::Comma { l, r: tail, .. } = Self::skip_noop_casts(r) {
            self.gen_expr(l, Self::EVAL_BASE);
            return self.gen_aggregate_assign_to(dst, dst_ty, tail);
        }
        // 分类与求值都按剥掉 no-op `Cast` 后的形态进行 (单一轴, 见
        // [`Self::skip_noop_casts`]): no-op 转换对两者都完全透明。
        let r: &Expr = Self::skip_noop_casts(r);
        let sz = dst_ty.size();
        // 语义与历史 `is_global_dst` 一致; 新增的 `Indirect` (运行时地址) 与全局
        // 同属「不可按帧偏移直存」一类。`dst_off` 对这两类是没意义的占位 0,
        // 只在 `frame_off()` 为 Some 的分支上才会被读。
        let staged_dst = dst.needs_staged();
        let dst_off = dst.frame_off().unwrap_or(0);
        // `_Complex` 目标能否按**对象表示**整体搬运, 只由一个轴决定: 源的值
        // 表示是否与目标同宽同型。判据单点在此, 下面 Ident / Deref / Index /
        // Member 各源形态分支与上方 Call 的 ABI 返回快路径共用同一份
        // (旧写法只拦得住标量 RHS 一种形态):
        //  · 标量 RHS (`c = i`): 从 &i 拷 16 字节会把标量的栈上高位垃圾灌进虚部;
        //  · 内型不同的复数 RHS (`zdd = zff`、`f(zfloat)` 里 `_Complex float` 实参
        //    → `_Complex double` 形参): C6.3.1.8p4 的复数算术转换是**逐分量**的,
        //    元素类型参与值表示。整体字节拷贝 (以及按**源**类型 ABI 分类把返回
        //    寄存器直存) 等于拿源分量的位模式当目标分量的位模式 —— `_Complex
        //    float` 的两个 float 被当成 `_Complex double` 的低那个 double (实部
        //    读出 8.0000018961727619171), 虚部则越界读到隔壁槽。
        // 两者都必须绕到下方 got_src==false 的物化分量转换分支。
        let complex_needs_component_convert = Self::complex_src_needs_convert(dst_ty, r.ty());
        // 特殊处理: 源是函数调用 (走完整 SysV ABI: 参数分类/暂存/返回值)
        let mut call_sret_handled = false;
        if let Expr::Call {
            callee,
            args,
            ty: call_ty,
            ..
        } = r
        {
            // callee 的 `Ident` 只有解析为**链接期函数符号**才走得下本 ABI 快路径
            // (按符号名发 `emit_sysv_call`)。持有函数地址的**变量**必须在这里就
            // 排除 (判据单一真源 `is_fn_pointer_var`, D136), 让它落到下方的通用
            // 求值路径、由 `gen_expr_call` 走间接调用 —— 否则发出 `call f3` 而
            // `f3` 是个局部变量, 链接期 `undefined reference to 'f3'` (实测
            // `struct S3 (*f3)(void) = mk3; x3 = f3();`)。
            let callee_fn_sym: Option<&String> = match callee.as_ref() {
                Expr::Ident { name, .. } if !self.is_fn_pointer_var(&name.name) => Some(&name.name),
                _ => None,
            };
            if complex_needs_component_convert {
                // 本块的返回端快路径按**源** (`call_ty`) 的 ABI 分类存寄存器,
                // 而复数分量转换需要的是按**目标**内型重新物化: `_Complex float`
                // 返回值是打包在一个 8 字节 eightbyte 里的两个 float, 与
                // `_Complex double` 的 [double, double] 不是同一对象表示,
                // 直存即位模式误读 (`my_cimag_d(reassemble_fc(7.5f,8.5f))` 得 3
                // 而 gcc 得 8.5)。落到下方分量物化路径 (只求值一次)。
            } else if let Some(name) = callee_fn_sym {
                // 本臂按符号名直调: `callee_fn_sym` 已把「Ident 但是函数指针变量」
                // 排除在外 (见上方单一真源), 故这里只能是链接期符号。`name` 是
                // `&String`, 与 `emit_sysv_call(direct: Option<&str>)` 同一口径
                // （上游那侧直接绑 `Expr::Ident { name, .. }` 拿到的是 `&Ident`，
                // 不能原样传进下面的 `Some(name)`）。
                if name.starts_with("__builtin_") && !Self::is_fortify_builtin(name) {
                    // 编译器内建不能当外部符号 `call`：一律跳过下方 SysV 调用段，
                    // 落到函数尾部的通用物化路径 —— 那条路径用 `gen_expr` 求 RHS，
                    // 会走 `gen_builtin` 的内建实现（向量 rvalue 交付在
                    // `vector_temp_base(0, size)`，复数在 result_off + xmm0）。
                    //
                    // 旧写法在这里硬列了 conj 三个名字作为唯一例外，其余 `__builtin_*`
                    // 一律当「未实现」直接 `gen_unknown_builtin_fallback` 报错。那份名单
                    // 与 `gen_builtin` 的 `match name` 是同一个事实的两处副本，内建加进了
                    // `gen_builtin` 而这里没同步就会把已实现的内建误判成不支持：实测
                    // `c = __builtin_shuffle(x, y, m)`（返回 16 字节向量 ⇒ 走聚合赋值）报
                    // E0018，而同一内建在标量交付路径上工作正常。真正未实现的内建仍会在
                    // `gen_expr` → `emit_call` 里得到 E0018，不损失任何诊断。
                } else if Self::needs_memory_return(call_ty) {
                    if call_ty.has_vla() {
                        // VM 聚合的尺寸是运行时的，装不进按 `Type::size()`（VLA 只算
                        // 8B）分配的定长 sret 槽：被调方按真实尺寸写回时会踩掉相邻
                        // `__vmsize_*` 槽（实测 `a = copy_b()` 把 10 字节写进 8 字节
                        // 槽，随后 `-0x80` 从 10 变成 0x0a09，`a = ...` 的重复拷贝
                        // 长度变成 2569，一路碾过 b 的元数据）。
                        // 直接把目标的运行时地址当隐藏返回缓冲交给被调方。
                        let ptr_slot = self.alloc_sret_slot(8);
                        self.emit_agg_dst_addr(dst, 7);
                        self.store_stack(7, ptr_slot);
                        self.emit_sysv_call_sret_ptr_slot(name, args, ptr_slot);
                        self.emit_agg_dst_addr(dst, 0);
                        return;
                    }
                    // sret 返回: 分配隐藏指针槽, 调用后从槽拷贝到目标变量
                    let sret_off = self.alloc_sret_slot(call_ty.size());
                    self.emit_sysv_call(Some(name), None, args, Some(sret_off));
                    self.emit_lea_r13(6, sret_off); // rsi = 源 (sret 槽)
                    self.emit_agg_dst_addr(dst, 7); // rdi = 目标地址
                    call_sret_handled = true;
                } else if Self::abi_classes(call_ty).iter().any(|cls| {
                    matches!(
                        cls,
                        AbiClass::X87 | AbiClass::X87Up | AbiClass::ComplexX87 | AbiClass::Memory
                    )
                }) {
                    // 返回值不在 rax/xmm 上: 下面那个按分类存寄存器的循环只
                    // 认识 Integer / Sse / SseUp, 碰上 X87 家族直接 `unreachable!()`
                    // ICE (`_Complex long double g; g = f();` 的分类是
                    // [X87, X87Up, ComplexX87, X87Up], 经 st0/st1 交付而
                    // `needs_memory_return` 对它是 false)。落到函数尾部的通用
                    // 复数物化路径 —— 那边按 x87 st(0)/st(1) → 内存对处理。
                    // 判据只问 `abi_classes` 这个真源, 不在此重写形状枚举。
                } else {
                    // 寄存器返回: 按 abi_classes 存储
                    // (INTEGER→rax:rdx, SSE/SSEUP→xmm0:xmm1)
                    self.emit_sysv_call(Some(name), None, args, None);
                    // 128-bit 单寄存器 SSE 聚合: abi_classes 生成 [Sse, SseUp] 两个
                    // eightbyte, 但 SysV 把完整 16 字节放在**同一个** xmm0 里返回
                    // （`SseUp` 是同一寄存器的高半延续，不是第二个寄存器）。
                    // 不得拆成 store_xmm64(xmm0)+store_xmm64(xmm1) —— 那会从
                    // 从未赋值的 xmm1 取高半（pr92618）。必须用 store_xmm128_stack
                    // 一次性存 128bit。
                    //
                    // 判据直接用被调方 stmt.rs 返回端用的同一个
                    // `is_sseup_128_aggregate`，而不是自己重写形状队集：旧写法限定
                    // `Type::Vector`，于是 `struct { v4f v; }` 这种**含向量的聚合**
                    // 漏判而落入逐 chunk 存储（实测 4 元素返回 `1 2 2 0`）。
                    // 两侧共用单一真源后，这类错配不可能再发生。
                    let is_sse_128_single_reg = Self::is_sseup_128_aggregate(call_ty);
                    if staged_dst {
                        // 不可按帧偏移直存的目标 (全局 / 运行时地址):
                        // dst_off=0 对 store_stack 非法 (会踩返回地址)。
                        // 先存进 sret 临时槽, 再 rep movsb 到真实地址。
                        let temp_off = self.alloc_sret_slot(call_ty.size());
                        if is_sse_128_single_reg {
                            self.store_xmm128_stack(0, temp_off);
                        } else {
                            let ret_classes = Self::abi_classes(call_ty);
                            for (c, cls) in ret_classes.iter().enumerate() {
                                let off = temp_off + (c as i64) * 8;
                                match cls {
                                    AbiClass::Integer => {
                                        let reg = if c == 0 { 0u8 } else { 2u8 };
                                        self.store_stack(reg, off);
                                    },
                                    AbiClass::Sse | AbiClass::SseUp => {
                                        self.store_xmm64_stack(c as u8, off);
                                    },
                                    _ => unreachable!(),
                                }
                            }
                        }
                        self.emit_lea_r13(6, temp_off); // rsi = src
                        self.emit_agg_dst_addr(dst, 7); // rdi = dst
                                                        // rep movsb handled below
                        call_sret_handled = true;
                    } else {
                        if is_sse_128_single_reg {
                            self.store_xmm128_stack(0, dst_off);
                            return;
                        }
                        let ret_classes = Self::abi_classes(call_ty);
                        for (c, cls) in ret_classes.iter().enumerate() {
                            let off = dst_off + (c as i64) * 8;
                            match cls {
                                AbiClass::Integer => {
                                    let reg = if c == 0 { 0u8 } else { 2u8 };
                                    self.store_stack(reg, off);
                                },
                                AbiClass::Sse | AbiClass::SseUp => {
                                    self.store_xmm64_stack(c as u8, off);
                                },
                                AbiClass::Memory
                                | AbiClass::X87
                                | AbiClass::X87Up
                                | AbiClass::ComplexX87 => {
                                    unreachable!()
                                },
                                AbiClass::NoClass => unreachable!(),
                            }
                        }
                        return;
                    }
                }
            }
        }
        // SysV va_arg 聚合读取: 按 abi 分类从寄存器保存区/溢出区读出,
        // 直接写入目标变量缓冲 (rdi)。通用 rax/rdx 物化路径只覆盖 16 字节,
        // >16B 聚合会截断/污染, 必须绕开。
        //
        // 判据只准问 `va_arg_result_in_memory`（交付约定的单一真源），不得在此
        // 重写书写形态枚举：旧式 `Struct|Union && size > 8` 把 16 字节裸向量
        // (`__m128d`) 漏给下方通用 Vector 分支, 而该分支的源固定取
        // `vector_temp_base(0, sz)` —— `gen_expr_va_arg` 却把装载结果写进
        // `alloc_sret_slot` 的槽 (`vec_temp_off + 600`), 两者不是同一处, 于是
        // 装载器填好的值被一个错误源整体覆盖 (sseup_shares_one_slot rc=3)。
        // 走本分支既消除该错配, 也省掉「临时槽 → 目标」的多余一次拷贝。
        if let Expr::VaArg { ap, ty: arg_ty, .. } = r {
            if Self::va_arg_result_in_memory(arg_ty) {
                let va_addr = self.resolve_va_list_addr(ap);
                // 设置 rdi = 目标地址 (resolve 之后, 避免被 scratch 覆盖)
                self.emit_agg_dst_addr(dst, 7);
                if let VaListAddress::Named(ref name) = va_addr {
                    self.gen_va_arg_struct(name, arg_ty);
                } else {
                    // rcx 仍有 va_list 指针 (emit_lea_r13/emit_global_addr
                    // 只写 rdi, 不覆盖 rcx)
                    self.gen_va_arg_ptr_struct(arg_ty);
                }
                return;
            }
        }
        // 1. 获取源地址到 rsi (复数分量转换判据见函数开头的
        // `complex_needs_component_convert`, 与上方 Call 快路径同源)
        let trace_agg = std::env::var_os("DCC_TRACE_AGG").is_some();
        if trace_agg {
            let dst_desc = match dst {
                AggDst::Local { off, .. } => format!("Local({off})"),
                AggDst::Global(n) => format!("Global({n})"),
                AggDst::Indirect { addr_slot } => format!("Indirect({addr_slot})"),
            };
            let r_name = match r {
                Expr::Ident { name, .. } => format!(" name={}", name.name),
                Expr::Member { field, .. } => format!(" field={}", field.name),
                _ => String::new(),
            };
            eprintln!(
                "[agg] dst={} dst_ty={:?} sz={} r_disc={:?} r_ty={:?}{} ident={} deref={} index={} member={} assign={} stmt={} cond={} call={}",
                dst_desc,
                dst_ty,
                sz,
                std::mem::discriminant(r),
                r.ty(),
                r_name,
                matches!(r, Expr::Ident { .. }),
                matches!(r, Expr::Deref { .. }),
                matches!(r, Expr::Index { .. }),
                matches!(r, Expr::Member { .. }),
                matches!(r, Expr::Assign { .. }),
                matches!(r, Expr::StmtExpr { .. }),
                matches!(r, Expr::Cond { .. }),
                matches!(r, Expr::Call { .. }),
            );
        }
        let got_src = if call_sret_handled {
            true
        } else if complex_needs_component_convert {
            false
        } else {
            match r {
                Expr::Ident { name: src_name, .. } => {
                    // 局部优先：参数/局部变量可以遮蔽同名全局变量。
                    // 裸 `is_global_var` 只看全局表，`struct S num` 参数同名
                    // 全局 `S num` 时把 `orig = num` 绑到全局符号
                    // (ipa/20040703-wpa.c -O2 错值)。判据与 lvalue 路径
                    // 统一走 `is_global_not_local`。
                    if self.is_global_not_local(&src_name.name) {
                        self.emit_global_addr(6, &src_name.name); // rsi = 全局变量地址
                    } else if let Some(&off) = self.vla_offsets.get(&src_name.name) {
                        // VM struct/VLA 变量: 源地址 = 数据区基址槽
                        self.load_stack(6, off);
                    } else {
                        let src_off = self.var_offset(&src_name.name);
                        self.emit_lea_r13(6, src_off); // rsi = 源地址 (reg 6 = rsi)
                    }
                    true
                },
                // *ptr: evaluate ptr to get address, use directly as source.
                // This avoids the rax/rdx temp path which only handles 16 bytes.
                Expr::Deref { e: inner, .. } => {
                    self.gen_expr(inner, Self::EVAL_BASE); // rax = ptr
                    self.mov(6, 0); // rsi = rax (source address)
                    true
                },
                // 聚合 lvalue 源 (p[i] / s.f): 直接取地址。通用回退路径
                // 把 rax:rdx 当前 16 字节内容物化, 对聚合 rvalue (地址
                // 约定) 会拷成地址字节 (20070919-1)
                Expr::Index { .. } | Expr::Member { .. } => self.gen_lvalue_addr(r, 6),
                // 链式聚合赋值 / 语句表达式块值: gen_expr 约定返回聚合
                // 目标地址, 直接作源 (20070919-1: a = ({ ...; p[3] = b; }))
                //
                // 向量目标不走本臂: 向量的值交付约定是「值物化在向量临时槽 0」,
                // 不是 `rax = 缓冲地址`。`gen_expr` 对向量求值后 rax 只是逐元素
                // 装载残留的**最后一个元素值** (gen_vector_load_into_slot 的
                // Ident 分支末尾不设 rax), 把残值当源地址会拿它当指针 rep movsq
                // —— torture pr94482: 内联后的 `v = ({ ...; z.j; })` 即此形状,
                // rsi 取到末元素 1729 当地址, SIGSEGV。落到下方 `!got_src` 的
                // Vector 分支, 由那里统一按「gen_expr + 槽 0」取源。
                // 交付形态必须由 [`Self::rvalue_is_buffer_addr`] 回答, 不能见形态就
                // 当地址: 3 字节聚合的赋值走宽度轴整块拷贝, 但表达式值仍按
                // `emit_agg_assign_value` 的 ≤8 约定在 rax 里交**数据**
                // (`packed_3byte_bitfield_struct_assign_keeps_neighbor_global`
                // 的 `f = c[46] = h;` 若把数据当 rsi 会 rep movsb 到段错误)。
                // `StmtExpr` 在聚合上恒交块值地址, 所以同一判据对它恒真。
                Expr::Assign { .. } | Expr::StmtExpr { .. }
                    if !matches!(dst_ty, Type::Vector(_, _))
                        && Self::rvalue_is_buffer_addr(r) =>
                {
                    self.gen_expr(r, Self::EVAL_BASE);
                    self.mov(6, 0); // rsi = rax (聚合源地址)
                    true
                },
                // 聚合三元 `c ? s1 : s2`: `gen_expr_cond` 已按同一条内存交付约定
                // 把选中支整块物化进帧内临时槽, rax = 槽地址, 直接当源拷贝。
                // 落到下面通用物化分支只会拷到 rax:rdx 的前 16 字节 (其中
                // rdx 从未装载), sqlite3 的 `tok = (a.n==0 ? a : b);` 即此。
                // 向量目标同上一臂, 一律交给 `!got_src` 的 Vector 分支。
                Expr::Cond { .. }
                    if !matches!(dst_ty, Type::Vector(_, _)) && Self::rvalue_is_buffer_addr(r) =>
                {
                    self.gen_expr(r, Self::EVAL_BASE);
                    self.mov(6, 0); // rsi = rax (临时槽地址)
                    true
                },
                _ => false,
            }
        };
        if trace_agg {
            eprintln!("[agg] got_src={}", got_src);
        }
        if !got_src {
            if matches!(dst_ty, Type::Vector(_, _)) {
                self.gen_expr(r, Self::EVAL_BASE);
                let temp_off = self.vector_temp_base(0, sz);
                self.emit_lea_r13(6, temp_off);
            } else {
                // _Complex 浮点 rvalue (非 Call/Ident): 求值后实部在 xmm0,
                // 虚部在 [r13+result_off+inner_sz] (binop/取负/字面量物化
                // 位置), 直接分存两分量, 不走 rax 单槽 + rep movsb 通用路径
                if let Type::Complex(ref inner) = dst_ty {
                    let dst_float =
                        matches!(&inner.base, Type::Float | Type::Double | Type::LongDouble);
                    let src_complex = matches!(r.ty(), Type::Complex(_) | Type::Imaginary(_));
                    let src_inner = match r.ty() {
                        Type::Complex(ref c) | Type::Imaginary(ref c) => Some(c.base.clone()),
                        Type::Float | Type::Double | Type::LongDouble => Some(r.ty()),
                        _ => None,
                    };
                    let src_float = src_inner.as_ref().is_some_and(|b| {
                        matches!(b, Type::Float | Type::Double | Type::LongDouble)
                    });
                    // ── 内型不同的 `_Complex` 源 → 复数目标: 逐分量 (D340) ──
                    // C6.3.1.8p4 的复数算术转换是**逐分量**的: 元素类型参与值表示,
                    // 所以 4×4 内型 (float/double/long double/整型) 的每一格都是
                    // 「按源 stride 读一个分量 → 换成目标内型 → 按目标 stride 写」。
                    // 这条臂站上之前只有「整数内型源 → float/double 目标」一格
                    // (`int_cx_src`), 其余各格落到下面按「分量已在 xmm0」猜的浮点臂与
                    // 「cvttsd2si 恒按 SD」的整数臂里, 实测症状是实部丢 (`-0.00000`)、
                    // 虚部来自邻槽 (`1.5 -0`)、整对为 0, 或把 float 位模式当整数读
                    // (`_Complex int x = cf;` 交 1069547520)。
                    // 两个轴各有唯一出处, 本站不重写:
                    //  · **源那对分量的地址** = D336 已立的 complex rvalue 约定 —— lvalue
                    //    交对象自己的地址, 其余交 `gen_expr` 物化后的带地址, 两者都在求值
                    //    基址上。旧写法无条件按 `complex_result_off` 猜槽, 对「源是个变量」
                    //    这一形读的就是邻槽 (`_Complex double dl = cl;`)。
                    //  · **分量的换轨** = 标量那两条出口, 按**目标**通道二选一:
                    //    目标在浮点通道 → `emit_scalar_to_xmm0_if_needed_ty` (整数→浮点
                    //    含无符号 64 位; x87↔SSE 两个方向都在它里面);
                    //    目标在 GP 通道 → `convert_assign_rhs_in_reg` ([conv.fpint] 截断
                    //    与宽度归约的同一份, 与 `=` 的标量臂共享)。
                    // `_Imaginary` 源不接 (它只有单个分量、实部恒 0, 仍归下面补零的臂)。
                    let cx_src_inner = match r.ty() {
                        Type::Complex(ref c) if complex_needs_component_convert => {
                            Some(c.base.clone())
                        },
                        _ => None,
                    };
                    if let Some(si) = cx_src_inner {
                        // 只求值一次。源对基址存进 rsi: `emit_load_mem_typed_disp` 的
                        // 基址约定恒为 rax, 而它的整数臂会用 rax 覆盖它, 故每轮
                        // `mov rax, rsi` 重取。
                        if !self.gen_lvalue_addr(r, Self::EVAL_BASE) {
                            self.gen_expr(r, Self::EVAL_BASE);
                        }
                        self.mov(6, 0); // rsi = 源对基址
                        let src_isz = si.size() as i64;
                        let d_isz = inner.base.size() as i64;
                        let dst_int = Self::is_integer_type(&inner.base);
                        // 目标地址: staged (全局/运行时地址) 走寄存器间接, 局部
                        // 走 r13 相对帧槽。两臂之间没有 call, 故 rcx 无需入栈
                        // 保护 (`store_complex_at_rcx` 的 push/pop 约定只在跨
                        // 嵌套求值时才必需)。
                        if staged_dst {
                            self.emit_agg_dst_addr(dst, 1); // rcx = 目标地址
                        }
                        for part in 0..2i64 {
                            self.mov(0, 6); // rax = 源对基址
                            self.emit_load_mem_typed_disp(si.size(), &si, part * src_isz);
                            if dst_int {
                                // 整数内型目标: 标量赋值用的同一条出口
                                // ([conv.fpint] 截断 + 宽度归约都在里面)。
                                self.convert_assign_rhs_in_reg(0, &inner.base, &si);
                            } else {
                                self.emit_scalar_to_xmm0_if_needed_ty(&si, &inner.base);
                            }
                            if staged_dst {
                                if dst_int {
                                    let w = match d_isz {
                                        1 => crate::codegen::shared::asm_operand::Width::B8,
                                        2 => crate::codegen::shared::asm_operand::Width::B16,
                                        4 => crate::codegen::shared::asm_operand::Width::B32,
                                        _ => crate::codegen::shared::asm_operand::Width::B64,
                                    };
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: w,
                                            dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                                crate::codegen::x86_64::opcode::MemOperand {
                                                    disp: (part * d_isz) as i32,
                                                    base: Some(1),
                                                    index: None,
                                                    seg: None,
                                                },
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                0, w,
                                            ),
                                        },
                                        &[],
                                    ));
                                } else if matches!(inner.base, Type::LongDouble) {
                                    // fstp tbyte [rcx + disp8]
                                    self.emit_x87_fstp_at(1, (part * d_isz) as i32, &inner.base);
                                } else {
                                    // movss/movsd [rcx + disp8], xmm0
                                    let swidth = if matches!(inner.base, Type::Float) {
                                        crate::codegen::x86_64::opcode::SimdWidth::SS
                                    } else {
                                        crate::codegen::x86_64::opcode::SimdWidth::SD
                                    };
                                    self.emit_insn(&Insn::simd_mov_mem_base(
                                        true,
                                        swidth,
                                        0,
                                        1,
                                        (part * d_isz) as i32,
                                    ));
                                }
                            } else if dst_int {
                                self.emit_store(0, dst_off + part * d_isz, d_isz as usize);
                            } else {
                                self.gen_float_store_at(dst_off + part * d_isz, &inner.base);
                            }
                        }
                        self.finish_complex_assign_value(dst, dst_ty);
                        return;
                    }
                    if dst_float || src_float {
                        if staged_dst {
                            // 不可按帧偏移直存的目标: 分量路径的 gen_float_store_at 是
                            // r13 栈槽相对, 必须先取真实地址再按连续布局写入。
                            if matches!(&inner.base, Type::LongDouble) {
                                // LD 不走 SSE: store_complex_at_rcx 内部单次
                                // 物化（这里不预 gen_expr，否则带副作用
                                // rvalue 被求值两次）。
                                self.emit_agg_dst_addr(dst, 1); // rcx = dst
                                self.push(1);
                                self.store_complex_at_rcx(r, &inner.base);
                            } else {
                                // f/d 与 int 截断臂: 先 gen_expr 再寻址。
                                self.gen_expr(r, Self::EVAL_BASE);
                                self.emit_agg_dst_addr(dst, 1); // rcx = dst
                                                                // [`store_complex_at_rcx`] 的交付约定是「调用方把
                                                                // 目标地址 push 入栈, 内部自行 pop」(见其注释) ——
                                                                // 地址不能只在寄存器里。`gf` 这类 **全局** `_Complex
                                                                // float` 目标经 `emit_agg_dst_addr` 用的是 RIP 相对
                                                                // lea, 不碰栈, 少这一次 push 就让 pop 从rsp 上捞出
                                                                // 一个与目标毫无关系的值当地址, `movss (%rcx)` 直接
                                                                // 段错误 (`gf = gf * 2.0f;` 整程序零输出)。
                                self.push(1);
                                if dst_float {
                                    self.store_complex_at_rcx(r, &inner.base);
                                } else {
                                    // 整数目标 + 浮点源 (C99 6.3.1.7 分量
                                    // 截断): cvttsd2si 后写 [rcx]/[rcx+isz]
                                    let isz = inner.base.size() as i64;
                                    let result_off = self.complex_result_off();
                                    self.pop(1); // rcx = dst addr
                                    if src_complex {
                                        let si = src_inner.clone().unwrap();
                                        let rpfx =
                                            if matches!(si, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                                        self.emit_xmm0_r13_disp(
                                            &[rpfx, 0x41, 0x0F, 0x10],
                                            result_off,
                                        );
                                    }
                                    // cvttsd2si rax, xmm0
                                    self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0));
                                    if isz == 4 {
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                                rip_relative: false,
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B32,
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
                                        )); // mov [rcx], eax
                                    } else {
                                        self.emit_insn(&Insn::new(
                                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                                rip_relative: false,
                                                width:
                                                    crate::codegen::shared::asm_operand::Width::B64,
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
                                        )); // mov [rcx], rax
                                    }
                                    if src_complex {
                                        let si = src_inner.clone().unwrap();
                                        self.gen_complex_imag_into_xmm0(r, &si);
                                    } else {
                                        self.emit_insn(&Insn::simd_arith_reg(
                                            SimdArithOp::Xorps,
                                            SimdWidth::PS,
                                            0,
                                            0,
                                        )); // xorps xmm0
                                    }
                                    self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0));
                                    if isz == 4 {
                                        self.emit_insn(&Insn::mov_rm_mem(
                                            false,
                                            crate::codegen::shared::asm_operand::Width::B32,
                                            0,
                                            1,
                                            4,
                                        ));
                                    } else {
                                        self.emit_insn(&Insn::mov_rm_mem(
                                            false,
                                            crate::codegen::shared::asm_operand::Width::B64,
                                            0,
                                            1,
                                            isz as i32,
                                        ));
                                    }
                                }
                            }
                        } else if matches!(&inner.base, Type::LongDouble) {
                            // 局部 LD: 不走 SSE，也不能对 complex rvalue 双
                            // 求值。单次物化成帧内一对 tbyte，再 fld/fstp
                            // 搬到 real@dst_off、imag@dst_off+16（窄源由
                            // fld 硬件无损拓宽）。
                            let src = self.gen_complex_ld_materialize(r);
                            self.emit_x87_fld_at(13, src as i32, &inner.base);
                            self.emit_x87_fstp_at(13, dst_off as i32, &inner.base);
                            self.emit_x87_fld_at(13, src as i32 + 16, &inner.base);
                            self.emit_x87_fstp_at(
                                13,
                                (dst_off + inner.size() as i64) as i32,
                                &inner.base,
                            );
                        } else {
                            // 局部 f/d 与局部 int 目标
                            self.gen_expr(r, Self::EVAL_BASE);
                            if dst_float {
                                // Convert integer RHS to float if needed
                                // (e.g., c = 0 where c is _Complex double)
                                self.emit_scalar_to_xmm0_if_needed(r, &inner.base);
                                // 实部宽度适配: 产出端 (binop 等) 按运算 inner
                                // 重载 xmm0 实部, dst inner 更窄 (Float) 时
                                // 直接 movss 取低 32 位会丢实部, 必须先
                                // cvtsd2ss (complex-6 test_float)。
                                if let Type::Complex(ref c) = r.ty() {
                                    self.emit_float_convert(&c.base, &inner.base);
                                }
                                self.gen_float_store_at(dst_off, &inner.base);
                                self.gen_complex_imag_into_xmm0(r, &inner.base);
                                let imag_base = dst_off + inner.size() as i64;
                                self.gen_float_store_at(imag_base, &inner.base);
                            } else {
                                // 整数目标 + 浮点源: 分量 cvttsd2si 截断。
                                // 旧路径按 r 自身 inner 读位模式直写整数槽
                                // → 实部取了 1.0d 低 32 位 0 (complex-6
                                // test_int)。
                                let isz = inner.base.size() as i64;
                                let result_off = self.complex_result_off();
                                if src_complex {
                                    let si = src_inner.clone().unwrap();
                                    let rpfx =
                                        if matches!(si, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                                    self.emit_xmm0_r13_disp(&[rpfx, 0x41, 0x0F, 0x10], result_off);
                                }
                                // cvttsd2si rax, xmm0
                                self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0));
                                self.emit_store(0, dst_off, isz as usize);
                                if src_complex {
                                    let si = src_inner.clone().unwrap();
                                    self.gen_complex_imag_into_xmm0(r, &si);
                                } else {
                                    self.emit_insn(&Insn::simd_arith_reg(
                                        SimdArithOp::Xorps,
                                        SimdWidth::PS,
                                        0,
                                        0,
                                    )); // xorps xmm0
                                }
                                self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0));
                                self.emit_store(0, dst_off + isz, isz as usize);
                            }
                        }
                        // 赋值表达式值 = 左值转换后的值: 按统一 complex
                        // rvalue 约定物化结果 (960512-1: if (c = f()))
                        self.finish_complex_assign_value(dst, dst_ty);
                        return;
                    }
                }
                // 整数内型 _Complex rvalue (非 Call/Ident): gen_expr 已按
                // 统一约定把结果物化到 result_off (rax=地址), 直接从
                // result_off 整体拷贝到目标; 整数标量 RHS (rax=值约定)
                // 先物化 (值, 0) 复用同一路径。
                if let Type::Complex(inner) = dst_ty {
                    if !matches!(&inner.base, Type::Float | Type::Double | Type::LongDouble) {
                        let result_off = self.complex_result_off();
                        self.gen_expr(r, Self::EVAL_BASE);
                        if !matches!(r.ty(), Type::Complex(_) | Type::Imaginary(_)) {
                            // 标量 RHS: 实部 = rax 值, 虚部清零 (物化为同宽
                            // 布局后走下方同宽整体拷贝)。必须按 inner 宽度
                            // 存储: store_stack 恒写 8 字节, _Complex int 的
                            // 标量 -1 会把 0xFFFFFFFF 同时灌进虚部 (c = -1
                            // 得 (-1,-1) 而非 (-1,0), pr56837)
                            let scalar_isz = inner.base.size();
                            if matches!(r.ty(), Type::Float | Type::Double | Type::LongDouble) {
                                // 浮点标量源: gen_expr 后值在 xmm0,
                                // 先 cvttsd2si 截断为整数 (rax 未定义)
                                self.emit_insn(&Insn::cvt2sd_reg(false, SimdWidth::SD, 0, 0));
                            }
                            self.emit_store(0, result_off, scalar_isz);
                            // 收敛到 AluRm{Xor, B64, rax, rax}.
                            {
                                let insn = Insn::new(
                                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                        op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                        width: crate::codegen::shared::asm_operand::Width::B64,
                                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                            0,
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
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                                            width: crate::codegen::shared::asm_operand::Width::B64,
                                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                                0,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                0,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                        },
                                        &[],
                                    )); // xor rax, rax
                                }
                            }
                            self.emit_store(0, result_off + scalar_isz as i64, scalar_isz);
                        }
                        let dst_isz = inner.size();
                        let src_isz = match r.ty() {
                            Type::Complex(c) | Type::Imaginary(c) => c.size(),
                            _ => dst_isz,
                        };
                        if src_isz == dst_isz {
                            // 同宽: 目标地址 → rdi, 源 result_off → rsi, 整体拷贝
                            self.emit_agg_dst_addr(dst, 7);
                            self.emit_lea_r13(6, result_off);
                            let qwords = sz / 8;
                            let remainder = sz % 8;
                            if qwords > 0 {
                                self.emit_insn(&Insn::mov_reg_imm_compact(1, qwords as i32))
                                    .expect("typed-opcode: mov_reg_imm32_b64"); // mov rcx, imm32
                                self.emit_insn(&Insn::noarg(
                                    crate::codegen::x86_64::opcode::NoArgOp::RepMovsq,
                                )); // rep movsq
                            }
                            if remainder > 0 {
                                let _ =
                                    self.emit_insn(&Insn::mov_reg_imm_compact(1, remainder as i32));
                                self.emit_insn(&Insn::noarg(
                                    crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
                                )); // rep movsb
                            }
                        } else {
                            // 跨宽分量转换 (C99 6.3.1.7): 实/虚部分别转换后
                            // 物化到 result_off 同宽布局再拷贝到目标。源 4B→
                            // 目标 8B movsxd 符号扩展 (旧实现整体拷贝 sz 字节:
                            // _Complex int 物化 8B 打包位模式直接当
                            // _Complex long 实部 + 越界读 8B 垃圾当虚部,
                            // x = 1 + 2i 得 (0x200000001, 垃圾),
                            // complex-6 test_long_int)。
                            let d_inner = &inner.base;
                            // 倒序处理 (先虚部后实部): 源物化区在 result_off
                            // 且实部写回 8B 会覆盖源虚部 (_Complex int 源总宽
                            // 8B), 先处理虚部可避免自覆盖。
                            for part in [1usize, 0] {
                                // 每轮重取物化区基址: load 会覆盖 rax,
                                // 第二轮的分量偏移不能依赖上一轮的 rax
                                self.emit_lea_r13(0, result_off);
                                self.emit_load_mem_typed_disp(
                                    src_isz,
                                    d_inner,
                                    (part * src_isz) as i64,
                                );
                                self.store_stack(0, result_off + (part * dst_isz) as i64);
                            }
                            self.emit_agg_dst_addr(dst, 7);
                            self.emit_lea_r13(6, result_off);
                            let qwords = sz / 8;
                            let remainder = sz % 8;
                            if qwords > 0 {
                                self.emit_insn(&Insn::mov_reg_imm_compact(1, qwords as i32))
                                    .expect("typed-opcode: mov_reg_imm32_b64"); // mov rcx, imm32
                                self.emit_insn(&Insn::noarg(
                                    crate::codegen::x86_64::opcode::NoArgOp::RepMovsq,
                                )); // rep movsq
                            }
                            if remainder > 0 {
                                let _ =
                                    self.emit_insn(&Insn::mov_reg_imm_compact(1, remainder as i32));
                                self.emit_insn(&Insn::noarg(
                                    crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
                                )); // rep movsb
                            }
                        }
                        // 赋值表达式值 = 左值转换后的值: result_off 已含
                        // 结果, 补齐 rax=地址约定 (960512-1: if (c = f()))
                        self.emit_lea_r13(0, result_off);
                        return;
                    }
                }
                // sret 调用返回: gen_expr 后 rax = 结果缓冲地址 (而非数据),
                // 直接以 rax 为源整体拷贝, 不能把 rax/rdx 当作前 16 字节数据物化.
                //
                // 先剥掉 SSA 重建给聚合右值套上的 `+ 0`：那一条不是算术，而是「把聚合值
                // 拷进目标」的 copy 形态（与 `expr_rebuild.rs:95` 注释里那族 `fn + 0` 同一个
                // 写法）。不剥掉它，下面所有分支看到的都不是「一个内存对象」而是「一个
                // 表达式」，于是走通用路：假定 `gen_expr` 后前 16 字节在 `rax:rdx`。而内存
                // 聚合的求值给出的是**地址**，`%rdx` 是从未装载过的垃圾；临时区又按
                // `dst_off - padded` 算，对 `y = x` 恰好落在**源对象自己身上**，于是先把
                // `x.b` 写成垃圾才开始拷贝 —— 实测形状（`struct S{long a,b;} x={1,2};
                // y=x;` gcc 给 3、dcc 给 201/249 且垃圾值随环境变）。
                let rhs: &Expr = match r {
                    Expr::Binop {
                        op: BinOp::Add,
                        l,
                        r: zero,
                        ..
                    } if matches!(**zero, Expr::Int { v: 0, .. })
                        && matches!(
                            l.ty(),
                            Type::Struct(..) | Type::Union(..) | Type::Array(..)
                        ) =>
                    {
                        l.as_ref()
                    },
                    _ => r,
                };
                if matches!(rhs, Expr::Call { .. }) && Self::needs_memory_return(&rhs.ty()) {
                    self.gen_expr(rhs, Self::EVAL_BASE);
                    self.mov(6, 0); // rsi = rax (sret 缓冲地址)
                } else if matches!(rhs, Expr::CompoundLit { .. }) {
                    // CompoundLit: gen_expr builds the struct on the stack
                    // and returns the address in rax. Use rax directly as
                    // the source address for the copy.
                    self.gen_expr(rhs, Self::EVAL_BASE);
                    self.mov(6, 0); // rsi = rax (compound lit temp address)
                } else if matches!(rhs, Expr::Assign { .. }) && Self::rvalue_is_buffer_addr(rhs) {
                    // 聚合赋值的表达式值 = 结果对象地址（交付形态由本函数的
                    // 单一真源 [`Self::emit_agg_assign_value`] 定下，与上方
                    // Assign/StmtExpr 臂同一条判据），
                    // 与 CompoundLit / sret 调用同构：直接拿 rax 当源地址。
                    // 走通用路径会把「地址的低 32 位」当值物化 ——
                    // `new->suid = new->uid = kuid` 因此把指针写进 cred。
                    // 门与上方 Assign/StmtExpr 臂同一条单一真源：尺寸 ∈{3,5,6,7}
                    // 且 RHS 是具名 lvalue 的内层赋值只因**存储宽度轴**整块拷贝,
                    // 表达式值仍按 `emit_agg_assign_value` 在 rax 里交**数据**，
                    // 这时把 rax 当源地址 `rep movsb` 即段错误
                    // (`packed_3byte_bitfield_struct_assign_keeps_neighbor_global`)。
                    // 本臂仍要保留: 上面那臂只看未剥 `+ 0` 的 `r`, SSA 重建套壳的
                    // 形状只有这里看得到。
                    self.gen_expr(rhs, Self::EVAL_BASE);
                    self.mov(6, 0); // rsi = rax (内层赋值的结果对象地址)
                } else if self.gen_lvalue_addr(rhs, 6) {
                    // 右值本身就是一个内存对象（`y = x` 剥掉 `+0` 后就是 `x`）：
                    // `gen_lvalue_addr` 已经把它的地址发到 rsi（同文件第 73 行用的同一个助手），
                    // 不需要任何物化，也就不会碰到上面那个临时区摞到源对象上的问题。
                } else {
                    // 通用路径: 求值表达式, 值落在 rax(:rdx), 物化到帧内临时槽
                    // 后以槽地址为源。落槽一律走 `agg_spill_reg_src` (D136 单一
                    // 真源, 与本函数上方 Assign/StmtExpr 臂同一份实现) ——
                    // 历史上这里自写 `dst_off - padded(sz)` 当临时区: 本仓局部帧槽
                    // 按 8 字节递减连续分配, 「目标下方 padded(sz) 字节」正是**紧邻
                    // 的另一个活变量**, 于是先把它当自己的暂存区踩掉再 rep movsb
                    // (实测 `x = (bump(), src);` 把 victim 覆写成 x 的副本, 静默
                    // 错值且不报错), 而恒发的 8 字节 store 对 sz < 8 还要越界写。
                    self.gen_expr(r, 0);
                    self.agg_spill_reg_src(sz, 6); // rsi = 物化槽地址
                }
            }
        }
        // 2. 取目标地址到 rdi
        self.emit_agg_dst_addr(dst, 7);
        // 3. rep movsq + rep movsb 拷贝
        if dst_ty.has_vla() {
            // VM struct/union: 拷贝大小是运行时值 (声明点绑定槽优先,
            // C11 6.2.4p7), 不能用编译期 size() 回退值
            if let Some(slot) = self.vm_size_slot(dst_ty) {
                self.emit_mov_mem_r13(1, slot); // rcx = 绑定大小
            } else {
                self.gen_sizeof_runtime(dst_ty, 11);
                self.mov(1, 11);
            }
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld)); // cld
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // rep movsb
            return;
        }
        let qwords = sz / 8;
        let remainder = sz % 8;
        if qwords > 0 {
            self.emit_insn(&Insn::mov_reg_imm_compact(1, qwords as i32))
                .expect("typed-opcode: mov_reg_imm32_b64"); // mov rcx, imm32 (qwords)
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsq));
            // rep movsq
        }
        if remainder > 0 {
            self.emit_insn(&Insn::mov_reg_imm_compact(1, remainder as i32))
                .expect("typed-opcode: mov_reg_imm32_b64"); // mov rcx, imm32 (remainder)
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
            // rep movsb
        }
    }
    /// 函数局部 `static` 的运行时初始化：把初始化式的**值**送进它的全局槽。
    ///
    /// 为什么需要这一个入口：同一个知识以前在三个发射点各拷了一份
    /// (`emit/stmt.rs` 的 `gen_block_item`、`emit/functions.rs` 的函数顶层
    /// 遍历、`emit/expr/dispatch.rs` 的语句表达式块), 三份都只给 `Type::Array`
    /// 打了「逐元素写」的补丁, 其余聚合一律 `gen_expr(EVAL_BASE)` + 一次标量
    /// `emit_global_store` —— 而聚合 rvalue 的交付物是**物化缓冲地址** (与
    /// [`Self::rvalue_is_buffer_addr`] 同一条约定), 于是存进去的是地址而不是值。
    /// 实测形状 (, boot 卡死的真因):
    ///
    /// ```c
    /// static DEFINE_SPINLOCK(early_pfn_lock);   // = (spinlock_t){ .raw_lock = … }
    /// ```
    /// → `mov %eax, lock(%rip)` 把 `-0x188(%r13)` 的低 32 位写进 4 字节锁字,
    /// 后续 `queued_spin_lock_slowpath` 对锁做 `cmpxchg` 就是 #PF。
    ///
    /// 现在聚合目标只走 [`Self::gen_aggregate_assign_to`] 的
    /// `AggDst::Global` 那一臂 (整块 `rep movs`), 标量保持直存。
    pub(crate) fn gen_static_local_init(&mut self, v: &VarDecl) {
        let Some(init) = &v.init else {
            return;
        };
        if Self::is_aggregate_shape(&v.ty) {
            // 裸花括号列表 `{…}` 没有 `Expr` 形态的物化入口 (`gen_expr` 对
            // 非向量/非标量的 InitList 直接发 ud2), 而它与 `(T){…}` 本来就是
            // 同一个对象表示 (判据单点在 `Codegen::static_brace_list`), 所以先
            // 归一成复合字面量, 此后「表达式值 → 聚合目标」只剩一处实现。
            let lit;
            let src = match init {
                Expr::InitList { inits, span, .. } => {
                    lit = Expr::CompoundLit {
                        ty: v.ty.clone(),
                        inits: inits.clone(),
                        span: span.clone(),
                    };
                    &lit
                },
                other => other,
            };
            self.gen_aggregate_assign_to(&AggDst::Global(v.name.name.clone()), &v.ty, src);
            return;
        }
        // 标量: `gen_expr` 后 rax 就是数据。
        self.gen_expr(init, Self::EVAL_BASE);
        self.emit_global_store(0, &v.name.name);
    }

    pub(crate) fn gen_init_list(&mut self, var_name: &str, ty: &Type, inits: &[InitItem]) {
        let var_off = self.var_offset(var_name);

        if matches!(
            ty,
            Type::Array(_, _)
                | Type::Vector(_, _)
                | Type::Struct(_, _, _, _, _)
                | Type::Union(_, _, _, _, _)
        ) {
            self.gen_init_list_at(var_off, ty, inits);
        } else if let Some(InitItem::Expr(e)) = inits.first() {
            // 标量类型的单元素初始化 (C23 大括号初始化: double x = {1})
            self.gen_expr(e, Self::EVAL_BASE);
            if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
                self.emit_scalar_to_xmm0_if_needed(e, ty);
                if matches!(ty, Type::Float) {
                    self.store_xmm32_stack(0, var_off);
                } else if matches!(ty, Type::Float128) {
                    self.store_xmm128_stack(0, var_off);
                } else {
                    self.store_xmm64_stack(0, var_off);
                }
            } else {
                self.mov_to_stack(0, var_name);
            }
        }
    }
    /// 把初始化式交付的 128 位标量（低半 rax、高半 rdx）存进 `[r13+off]` 的 16 字节目标。
    ///
    /// 这是 `__int128`/`unsigned __int128` 成员/元素初始化的**唯一** store 口径。
    /// 为什么要单列一个入口：`emit_store` 对 size 不在 {1,2,4,8} 的值**不发任何指令**
    /// （整块静默丢失，不是截断）。数组/向量分支各自拷过一份同样的补齐逻辑，
    /// struct/union 字段分支却漏了 —— 现场：内核
    /// ```c
    /// union __u128_halves o = { .full = *(_oldp) }, n = { .full = (_new) };
    /// ```
    /// 初始化式的 16 字节 store 被静默丢掉，`o`/`n` 只剩前面的零初始化，
    /// `cmpxchg16b` 的比较值/新值恒为 0:0，slub 的 `__slab_update_freelist`
    /// 永远失败并原地重试。
    /// 源不是 128 位时高半需按源有无符号扩展补齐，否则残留垃圾
    /// (q8: `__int128 a[2]={3,5}` 读 a[0] 得垃圾; pr69909 的 `U f={3,5}` 同根)。
    pub(crate) fn store_i128_from_rax_rdx(&mut self, value: &Expr, off: i64) {
        if !matches!(value.ty(), Type::Int128 | Type::UInt128) {
            let src_unsigned = matches!(
                value.ty(),
                Type::Bool
                    | Type::UChar
                    | Type::UShort
                    | Type::UInt
                    | Type::ULong
                    | Type::ULongLong
            );
            if src_unsigned {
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
                )); // xor rdx, rdx (零扩展)
            } else {
                self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                    crate::codegen::shared::asm_operand::Width::B64,
                )); // cqo (符号扩展)
            }
        }
        self.emit_store(0, off, 8);
        self.emit_store(2, off + 8, 8);
    }

    pub(crate) fn gen_init_list_at(&mut self, base: i64, ty: &Type, inits: &[InitItem]) {
        match ty {
            Type::Array(elem_ty, _) => {
                // C11 6.7.9p14 brace elision: 元素类型是聚合体但
                // 初始值不是花括号包裹时, 把标量值分组到子聚合中
                // 如 int a[2][3] = {1,2,3,4,5,6} → {{1,2,3},{4,5,6}}
                let effective_inits;
                if matches!(
                    &elem_ty.base,
                    Type::Array(_, _) | Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
                ) {
                    // 检查是否需要 brace elision: 首个值是标量 (非 `{}` / `(T){}`)
                    let needs_elision = inits
                        .iter()
                        .any(|item| matches!(item, InitItem::Expr(e) if !Self::is_braced_init(e)));
                    if needs_elision {
                        effective_inits = Self::group_for_brace_elision(&elem_ty.base, inits);
                    } else {
                        effective_inits = inits.to_vec();
                    }
                } else {
                    effective_inits = inits.to_vec();
                }
                let inits = &effective_inits;
                // 数组初始化: int a[] = {1, 2, 3}
                // 数组在栈上布局: arr[0] 在 base, arr[1] 在 base + elem_size, ...
                // 注意: 虽然栈向下增长，但数组元素地址是递增的
                let elem_size = elem_ty.size();
                // 已初始化覆盖到的最大元素下标 (C 标准: 剩余元素必须零填充)
                let mut covered = 0usize;
                for (i, item) in inits.iter().enumerate() {
                    // GNU 范围设计符 [first ... last]: 范围内每个元素写同一值
                    if let InitItem::Designated {
                        designator: Designator::Range(first, last),
                        value,
                    } = item
                    {
                        let (Ok(f), Ok(l)) = (const_eval::eval(first), const_eval::eval(last))
                        else {
                            continue;
                        };
                        let (f, l) = (f as usize, l as usize);
                        if l < f {
                            continue;
                        }
                        let mut k = f;
                        while k <= l {
                            self.gen_expr(value, Self::EVAL_BASE);
                            if matches!(
                                &elem_ty.base,
                                Type::Float | Type::Double | Type::LongDouble | Type::Float128
                            ) {
                                self.emit_scalar_to_xmm0_if_needed(value, &elem_ty.base);
                            }
                            let off = base + (k * elem_size) as i64;
                            if matches!(&elem_ty.base, Type::Float) {
                                self.store_xmm32_stack(0, off);
                            } else if matches!(&elem_ty.base, Type::Double | Type::LongDouble) {
                                self.store_xmm64_stack(0, off);
                            } else if matches!(&elem_ty.base, Type::Float128) {
                                self.store_xmm128_stack(0, off);
                            } else {
                                self.emit_store(0, off, elem_size);
                            }
                            covered = covered.max(k + 1);
                            k += 1;
                        }
                        continue;
                    }
                    let (_idx, value) = match item {
                        InitItem::Expr(e) => (i, e),
                        InitItem::Designated { designator, value } => {
                            // 链式 designator 仍可能作用在数组上 (如 [2].field)
                            if let Some((off, _, _)) = resolve_designator(ty, designator) {
                                if off == i * elem_size {
                                    (i, value)
                                } else {
                                    // 跳位设计符 (如 {[3]=7}): 覆盖到 off 之后, 避免补零误清
                                    covered = covered.max(off / elem_size + 1);
                                    continue;
                                }
                            } else {
                                continue;
                            }
                        },
                    };
                    if let Expr::InitList { inits: nested, .. }
                    | Expr::CompoundLit { inits: nested, .. } = value
                    {
                        // 嵌套数组初始化 (如 int m[2][2] = {{1,2},{3,4}}), 或
                        // 元素是整个聚合值的复合字面量 `(T){...}`: 递归展开
                        // (任意深度), 跳过 gen_expr 对聚合表达式的简化处理;
                        // 不足的尾部零填充由递归内完成
                        self.gen_init_list_at(base + (i * elem_size) as i64, &elem_ty.base, nested);
                        covered = covered.max(i + 1);
                        continue;
                    }
                    // C11 6.7.9p14 brace elision 已由循环前的
                    // group_for_brace_elision 预处理, 此处不再需要
                    if let Expr::String { data, .. } = value {
                        // 字符串字面量初始化嵌套子对象 (C11 6.7.9p14):
                        // 2D char 数组行 / struct 数组元素。
                        // gen_expr(String) 返回 rodata 指针, 直接
                        // emit_store 会把指针存入数组/字段 (原有缺陷:
                        // char t[2][8] = {"abc"} 存地址)。
                        // 目标块: 2D 时是一行 (elem_size), elision 传入
                        // 1D char 数组是整个 ty (ty.size())
                        let blk = if Self::is_char_array(&elem_ty.base) {
                            Some((base + (i * elem_size) as i64, elem_size))
                        } else if Self::is_char_array(ty) {
                            Some((base, ty.size()))
                        } else {
                            None
                        };
                        if let Some((dst_off, blk_sz)) = blk {
                            self.zero_mem(dst_off, blk_sz);
                            for (j, &b) in data.iter().enumerate() {
                                if j < blk_sz {
                                    self.mov_imm(0, b as i128);
                                    self.emit_store(0, dst_off + j as i64, 1);
                                }
                            }
                            // 字符串字面量填充的是 char 数组的多个元素, 不是 1 个.
                            // data 长度含终止符, blk_sz 是 char 数组总字节数 = 元素数.
                            // 例如 char a[3] = "12" 填充 3 个元素 (1,2,\0),
                            // covered 必须反映已覆盖的元素数, 否则 zero_fill_tail
                            // 会错误清零已写入的字符 (本 bug: '2' 被清零).
                            let filled = data.len().min(blk_sz);
                            covered = covered.max(i + filled);
                            continue;
                        }
                        if matches!(
                            &elem_ty.base,
                            Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
                        ) {
                            // brace elision (C11 6.7.9p17): 字符串初始化
                            // 聚合元素 → 递归到聚合分支的字符串字段路径
                            // (整元素零填 + 首个 char 数组字段逐字节拷贝)
                            let sub: Vec<InitItem> = vec![InitItem::Expr(value.clone())];
                            self.gen_init_list_at(
                                base + (i * elem_size) as i64,
                                &elem_ty.base,
                                &sub,
                            );
                            covered = covered.max(i + 1);
                            continue;
                        }
                    }
                    // 聚合元素被聚合 rvalue 初始化（标识符 / 语句表达式 / 复合字面量 /
                    // 链式赋值 / 聚合三元）：整块拷贝。尺寸轴在这里不够用 —— 8 字节
                    // 结构体的语句表达式在 rax 里交付的是**缓冲地址**，下面
                    // `gen_expr + emit_store` 会把地址当值存进元素。
                    if Self::is_aggregate_shape(&value.ty())
                        && Self::assign_needs_whole_copy(&elem_ty.base, value)
                    {
                        self.gen_aggregate_assign_to(
                            &AggDst::Local {
                                off: base + (i * elem_size) as i64,
                                vla: None,
                            },
                            &elem_ty.base,
                            value,
                        );
                        covered = covered.max(i + 1);
                        continue;
                    }
                    self.gen_expr(value, Self::EVAL_BASE);
                    // 浮点数组元素: int 常量需要转换到 xmm0 (double a[] = {1, 2})
                    if matches!(
                        &elem_ty.base,
                        Type::Float | Type::Double | Type::LongDouble | Type::Float128
                    ) {
                        self.emit_scalar_to_xmm0_if_needed(value, &elem_ty.base);
                    }
                    let off = base + (i * elem_size) as i64;
                    if matches!(&elem_ty.base, Type::Float) {
                        self.store_xmm32_stack(0, off);
                    } else if matches!(&elem_ty.base, Type::Double | Type::LongDouble) {
                        self.store_xmm64_stack(0, off);
                    } else if matches!(&elem_ty.base, Type::Float128) {
                        self.store_xmm128_stack(0, off);
                    } else if matches!(&elem_ty.base, Type::Int128 | Type::UInt128) {
                        // __int128 元素 (16B)：值模型与成员初始化同一条口径
                        self.store_i128_from_rax_rdx(value, off);
                    } else {
                        self.emit_store(0, off, elem_size);
                    }
                    covered = covered.max(i + 1);
                }
                // C 标准: 初始化器不足时剩余元素零填充 (int a[4] = {7,8} → a[2]=a[3]=0)
                self.zero_fill_tail(base, ty, covered);
            },
            Type::Vector(elem_ty, n) => {
                // SIMD 向量初始化: v4si a = {1, 2, 3, 4}

                let elem_size = elem_ty.size();
                let mut covered = 0usize;
                for (i, item) in inits.iter().enumerate() {
                    if i >= *n {
                        break;
                    }
                    let value = match item {
                        InitItem::Expr(e) => e,
                        _ => continue,
                    };
                    self.gen_expr(value, Self::EVAL_BASE);
                    self.emit_scalar_to_xmm0_if_needed(value, &elem_ty.base);
                    let off = base + (i * elem_size) as i64;
                    if matches!(elem_ty.base, Type::Float) {
                        self.store_xmm32_stack(0, off);
                    } else if matches!(elem_ty.base, Type::Double) {
                        self.store_xmm64_stack(0, off);
                    } else if matches!(elem_ty.base, Type::Int128 | Type::UInt128) {
                        // __int128 向量元素 (16B)：同数组/成员分支同一条口径
                        self.store_i128_from_rax_rdx(value, off);
                    } else {
                        self.emit_store(0, off, elem_size);
                    }
                    covered = covered.max(i + 1);
                }
                // C 标准: 初始化器不足时剩余元素零填充
                self.zero_fill_tail(base, ty, covered);
            },
            Type::Struct(_, fields, _, reverse_sso, _)
            | Type::Union(_, fields, _, reverse_sso, _) => {
                // struct 初始化: struct Point p = {1, 2} 或 {.x = 1, .y = 2}
                // 或链式: {.u.x = 1} / {.key.dd_key_true = ...}
                // 支持 C99 brace elision: struct { int f[4]; } s = {1,2,3,4}
                // C99: 未显式初始化的字段应零填充
                let reverse_sso = *reverse_sso;
                let struct_size = ty.size();
                // C11 6.7.9p19/p21: 初始化器未列出的成员（含填充字节）必须置零。
                // 旧写法只在 `struct_size <= 128` 时逐字节清零, >128B 的结构一个
                // 字节都不清 —— 内核 `struct vma_merge_struct`（0x90B）的
                // `VMG_MMAP_STATE` 指定初始化器因此把栈残值留在 `.target` 里,
                // `vma_expand()` 把 1 当 `vm_area_struct *` 解引用（#PF at 0x29）。
                // 清零与尺寸无关; 用 8/4/2/1 的 store 序列一次覆盖, `zero_mem`
                // 只写 rax, 不动 rcx/rdi 这些求值期活跃的寄存器。
                if struct_size > 0 {
                    self.mov_imm(0, 0i128);
                    self.zero_mem(base, struct_size);
                }
                let mut field_idx = 0;
                // 跟踪已清零的位域容器偏移, 避免重复清零
                let mut zeroed_containers: std::collections::HashSet<usize> =
                    std::collections::HashSet::new();
                let mut init_idx = 0;
                while init_idx < inits.len() {
                    let item = &inits[init_idx];
                    // 提取字段信息: (offset, size, type, value, bit_width, bit_offset)
                    let (off, sz, field_ty_opt, value, bit_w, bit_o) = match item {
                        InitItem::Expr(e) => {
                            // 跳过匿名位域 (C11 6.7.9p9: 初始化器不作用于
                            // 无名位域, 后续初始值顺延到下一个具名字段;
                            // 与全局初始化路径 gen_global_init_list 保持一致)
                            while field_idx < fields.len()
                                && fields[field_idx].name.is_empty()
                                && fields[field_idx].bit_width.is_some()
                            {
                                field_idx += 1;
                            }
                            if field_idx < fields.len() {
                                let f = &fields[field_idx];
                                // Brace elision: 如果当前字段是聚合类型 (数组/结构体/联合体)
                                // 但初始化值不是 InitList, 收集剩余标量值作为该字段的初始化器
                                let is_agg_field = matches!(
                                    &f.ty,
                                    Type::Array(_, _)
                                        | Type::Struct(_, _, _, _, _)
                                        | Type::Union(_, _, _, _, _)
                                );
                                let is_plain_value = !Self::is_braced_init(e);
                                // 字符串 ↔ char 数组字段一对一 (C11 6.7.9p14):
                                // 不能走 brace elision 的连续收集 —
                                // struct { char a[8]; char b[8]; } = {"x","y"}
                                // 会把两个字符串都吞给 a, b 全零。
                                if let (true, Expr::String { data, .. }) =
                                    (Self::is_char_array(&f.ty) && is_plain_value, e)
                                {
                                    let dst = base + f.offset as i64;
                                    self.zero_mem(dst, f.ty.size());
                                    for (j, &b) in data.iter().enumerate() {
                                        if j < f.ty.size() {
                                            self.mov_imm(0, b as i128);
                                            self.emit_store(0, dst + j as i64, 1);
                                        }
                                    }
                                    field_idx += 1;
                                    init_idx += 1;
                                    continue;
                                }
                                // 聚合字段被同类型聚合值初始化 (如 `struct A a = {2, b}` 中 b 是 struct B):
                                // 直接复制整个聚合值, 不走 brace elision (后者将 b 误作标量初始化 b.x)
                                let expr_ty = e.ty();
                                let expr_is_agg = matches!(
                                    &expr_ty,
                                    Type::Struct(_, _, _, _, _)
                                        | Type::Union(_, _, _, _, _)
                                        | Type::Array(_, _)
                                );
                                if is_agg_field && is_plain_value && !expr_is_agg {
                                    // 收集从这个字段开始的所有剩余标量 InitItem
                                    let mut collected = Vec::new();
                                    let mut j = init_idx;
                                    while j < inits.len() {
                                        if let InitItem::Expr(expr) = &inits[j] {
                                            if !Self::is_braced_init(expr) {
                                                collected.push(inits[j].clone());
                                                j += 1;
                                            } else {
                                                break;
                                            }
                                        } else {
                                            break;
                                        }
                                    }
                                    // 用收集的初始化器递归初始化该聚合字段
                                    self.gen_init_list_at(
                                        base + f.offset as i64,
                                        &f.ty,
                                        &collected,
                                    );
                                    field_idx += 1;
                                    init_idx = j;
                                    continue;
                                }
                                field_idx += 1;
                                (
                                    f.offset,
                                    f.ty.size(),
                                    Some(f.ty.clone()),
                                    e,
                                    f.bit_width,
                                    f.bit_offset,
                                )
                            } else {
                                init_idx += 1;
                                continue;
                            }
                        },
                        InitItem::Designated { designator, value } => {
                            // 链式 designator: resolve_designator 沿 .a.b.c 累积偏移
                            let resolved = match resolve_designator(ty, designator) {
                                Some(r) => r,
                                None => {
                                    init_idx += 1;
                                    continue;
                                },
                            };
                            // 位域信息：沿链式设计符下潜到**最终字段**（与全局静态
                            // 初始化路径同一真源 `designator_bitfield`）。旧写法只认
                            // 单层 `.field`，`.bits.p = 1` 于是被当成普通标量写到字段
                            // 起始字节上、丢掉单元内移位（IDT 门 p=0）。
                            let (bf_w, bf_o) = match designator_bitfield(ty, designator) {
                                Some((o, w)) => (Some(w), o),
                                None => (None, 0),
                            };
                            (resolved.0, resolved.1, Some(resolved.2), value, bf_w, bf_o)
                        },
                    };
                    if let Expr::InitList { inits: nested, .. } = value {
                        // 嵌套初始化 (数组/结构体字段, 如 { int a[3] } = {{1,2,3}}):
                        // 递归展开字段初始化器, gen_expr 对 InitList 只输出 ud2+0
                        if let Some(ft) = &field_ty_opt {
                            self.gen_init_list_at(base + off as i64, ft, nested);
                            init_idx += 1;
                            continue;
                        }
                    }
                    let store_off = base + off as i64;
                    // 字符串初始化数组字段 (char c[8] = "val" / wchar_t w[4] = L"ab"):
                    // gen_expr(String) 返回 rodata 指针, 不能 emit_store (会存指针值);
                    // 改为整段清零后逐字节写内容 (C 6.7.9p14: 剩余元素补零).
                    if let (Some(Type::Array(_, _)), Expr::String { data, .. }) =
                        (&field_ty_opt, value)
                    {
                        self.zero_mem(store_off, sz.max(1));
                        for (j, &b) in data.iter().enumerate() {
                            if j < sz {
                                self.mov_imm(0, b as i128);
                                self.emit_store(0, store_off + j as i64, 1);
                            }
                        }
                        // **必须前移**：`continue` 跳过的是循环底部的 `init_idx += 1`。
                        // 漏了这句，同一个初始化项会被无限重放 —— 每圈重发一遍字符串
                        // 逐字节 store，`(u64, Insn)` 缓冲一路翻倍到 4.8 GiB。
                        // 实测 `fs/proc/kcore.c` 的
                        // `struct elf_prpsinfo prpsinfo = { .pr_fname = "vmlinux" }`
                        // 就是这样被 OOM 杀掉的（rc=137）。位置初始化（`InitItem::Expr`
                        // 走上面的 `is_char_array` 臂）一直有前移，只有 `.field = "..."`
                        // 这条指定初始化器路径漏了。
                        init_idx += 1;
                        continue;
                    }
                    if let Some(bw) = bit_w {
                        // ── 位域字段初始化: 读-改-写 ──
                        // `Field::{offset, bit_offset}` 的语义（`BitFieldCursor` 唯一真源）是
                        // 「首个位所在**字节** + 该字节内的位号」，不是「单元起点 + 单元内位号」。
                        // 先折成绝对位，再按声明类型的自然容器求单元起点与单元内位号。
                        let declared_unit_bytes0 = if sz <= 1 {
                            1usize
                        } else if sz <= 2 {
                            2
                        } else if sz <= 4 {
                            4
                        } else {
                            8
                        };
                        // 大端 SSO 的位偏移已在布局阶段镜像，单元里靠后的字段可能落在
                        // 低位；只看本字段会把 16 位单元缩成 1 字节。扫描同 offset 的
                        // 全部位域，取 ceil(total_bits/8) 与 max_ty_size 的较大值，
                        // 再对齐到 {1,2,4,8}，作为自然容器宽度的下界。
                        let sso_min_container = {
                            let mut max_ty_size = sz;
                            let mut bits_end = bit_o + bw;
                            for nf in fields.iter() {
                                if nf.bit_width.is_some() && nf.offset == off {
                                    let ts = nf.ty.size();
                                    if ts > max_ty_size {
                                        max_ty_size = ts;
                                    }
                                    let end = nf.bit_offset + nf.bit_width.unwrap();
                                    if end > bits_end {
                                        bits_end = end;
                                    }
                                }
                            }
                            let bytes_for_container = bits_end.div_ceil(8);
                            let raw = (bytes_for_container as usize).max(max_ty_size);
                            if raw <= 1 {
                                1
                            } else if raw <= 2 {
                                2
                            } else if raw <= 4 {
                                4
                            } else {
                                8
                            }
                        };
                        let unit_bytes0 = declared_unit_bytes0.max(sso_min_container);
                        let abs_bit = (off as u64) * 8 + bit_o as u64;
                        let unit_start =
                            (abs_bit / (unit_bytes0 as u64 * 8)) * unit_bytes0 as u64;
                        let unit_bit = (abs_bit - unit_start * 8) as u32;
                        let need_bytes = ((unit_bit + bw) as usize).div_ceil(8);
                        let container_size = if need_bytes <= unit_bytes0 {
                            unit_bytes0
                        } else {
                            8
                        };
                        let store_off = base + unit_start as i64;
                        let off = unit_start as usize;
                        let bit_o = unit_bit;
                        // 首次使用此容器时先清零整个容器 (确保非本字域的位 = 0)
                        if zeroed_containers.insert(off) {
                            self.mov_imm(0, 0); // rax = 0
                            self.emit_store(0, store_off, container_size);
                        }
                        // 三个重写槽走位域 RMW 带（每层 3 槽），不再写死 -40/-24/-32。
                        // 那三个格是帧头的 callee-saved 保存区（cs 槽 j @ -(16+8j)）：
                        // 以前 cs=4 恒存，本路径写进去等于毁掉被调者寄存器——只是
                        // 大多数测试函数没用到池号、保存/恢复被 nop 掉了才没炸。
                        // 把帧头收紧到 `16+8*cs+8*temps` 后，cs=0 的函数
                        // 帧头只有 32B，这三个格直接落进变量区：实测
                        // `struct tmp a = {0x123, 0xFFF000FFF000F}` 里值槽 -0x28
                        // 与下面的结构体 b 同格、地址槽 -0x18/容器槽 -0x20 与 a 同格，
                        // 两个结构体的初始化互相覆盖（gcc.c-torture 的 bf64-1 一族）。
                        let depth = self.bf_rmw_depth as i64;
                        let addr_off = self.bf_rmw_slot(depth, 0);
                        let val_off = self.bf_rmw_slot(depth, 1);
                        let new_off = self.bf_rmw_slot(depth, 2);
                        // 生成初始化值 → rax（内部位域 RMW 用更深一层）
                        self.bf_rmw_depth += 1;
                        self.gen_expr(value, Self::EVAL_BASE);
                        self.bf_rmw_depth -= 1;
                        // 保存值到帧内新值槽
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            13,
                            new_off,
                        )); // mov [r13+new_off], rax
                            // 用 mov rax, r13 + add rax, imm32 计算地址, 保存到地址槽
                        self.emit_insn(&Insn::mov_rm_reg(
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            13,
                        )); // mov rax, r13
                        if store_off != 0 {
                            // add rax, imm32: 48 05 id (accumulator-only form)
                            let gas = format!("add ${}, %rax", store_off);
                            self.emit_insn(&Insn::alu_acc_imm32_b64_acc_gas(
                                0x05,
                                store_off as i32,
                                &gas,
                            ));
                        }
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            13,
                            addr_off,
                        )); // mov [r13+addr_off], rax
                            // 加载容器值 → rax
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
                            }, // mov eax, [rax]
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
                            }, // mov rax, [rax]
                            2 => {
                                self.emit_insn(&Insn::mov_rm_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B16,
                                    0,
                                    0,
                                    0,
                                ));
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
                                self.emit_insn(&Insn::mov_rm_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B8,
                                    0,
                                    0,
                                    0,
                                ));
                            },
                            _ => {},
                        }
                        // SSO 大端：内存中的容器按大端存放，先翻成解码值再参与
                        // 位域 RMW（位序已由 parser 在布局阶段镜像）。
                        if reverse_sso {
                            self.emit_sso_byteswap(0, container_size);
                        }
                        // 保存容器值 → 容器槽
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            13,
                            val_off,
                        )); // mov [r13+val_off], rax
                            // 加载保存的新值 → rax
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            13,
                            new_off,
                        )); // mov rax, [r13+new_off]
                            // 掩码新值: and eax, (1<<bw)-1
                        if bw < 64 {
                            let mask: u64 = (1u64 << bw) - 1;
                            if mask <= 0xFFFFFFFF {
                                // and rax, imm32 (zero-extended): 48 25 id. Preserve
                                // byte-exact emission (REX.W forced by codegen even
                                // though upper 32 bits are already 0).
                                self.emit_insn(&Insn::alu_acc_imm32_b64_acc(
                                    0x25,
                                    mask as u32 as i32,
                                ));
                            } else {
                                self.emit_insn(&Insn::movabs_reg_imm64(2, mask));
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::And,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    2,
                                ));
                            }
                        }
                        // 左移到位置: shl rax, bit_o
                        // SSO 大端的位序镜像已在 布局阶段（parser）完成，
                        // 这里直接用镜像后的 `bit_o`，不能再次反转。
                        let effective_bit_o = bit_o;
                        if effective_bit_o > 0 {
                            // shl rax, imm8: 48 C1 E0 ib (accumulator /4).
                            self.emit_insn(&Insn::shift_reg_imm8_c1_b64(
                                0b100,
                                0,
                                effective_bit_o as u8,
                            ));
                        }
                        // 加载保存的容器值 → rcx
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            13,
                            val_off,
                        )); // mov rcx, [r13+val_off]
                            // 清除目标位: and rcx, inv_mask
                        let mask: u64 = if bw >= 64 { u64::MAX } else { (1u64 << bw) - 1 };
                        let inv_mask = !(mask << effective_bit_o);
                        if (inv_mask as u32 as i32 as i64 as u64) == inv_mask {
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, 1, inv_mask as i64));
                        } else {
                            // movabs rdx, inv_mask; and rdx, rcx → wait, need and rcx, rdx.
                            self.emit_insn(&Insn::movabs_reg_imm64(2, inv_mask));
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                2,
                            ));
                        }
                        // 合并: or rcx, rax
                        // 收敛到 AluRm{Or, B64, rcx, rax}.
                        {
                            let insn = Insn::new(
                                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                                    op: crate::codegen::x86_64::opcode::AluOp::Or,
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
                            );
                            if !self.emit_insn(&insn) {
                                self.emit_insn(&Insn::alu_rm_reg_reg(
                                    crate::codegen::x86_64::opcode::AluOp::Or,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    1,
                                    0,
                                ));
                            }
                        }
                        // 保存更新后的容器值回容器槽
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            13,
                            val_off,
                        )); // mov [r13+val_off], rcx
                            // 加载地址 → rdx
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B64,
                            2,
                            13,
                            addr_off,
                        )); // mov rdx, [r13+addr_off]
                            // 存储容器
                            // SSO 大端：写回前统一把解码值翻成内存字节序。旧写法按
                            // “是否本容器最后一个位域”判断，多字段同容器时前面的
                            // 赋值只进容器槽不落内存，后续位域从内存重载时丢掉它。
                            // 每次 RMW 都从内存重载，反复翻转是自洽的。
                        if reverse_sso {
                            // 从容器槽重载解码值，翻转成内存字节序后再存
                            self.emit_insn(&Insn::mov_rm_mem(
                                true,
                                crate::codegen::shared::asm_operand::Width::B64,
                                1,
                                13,
                                val_off,
                            )); // mov rcx, [r13+val_off]
                            self.emit_sso_byteswap(1, container_size);
                            match container_size {
                                2 => {
                                    self.emit_insn(&Insn::mov_rm_mem(
                                        true,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        1,
                                        13,
                                        val_off,
                                    )); // mov rcx, [r13+val_off]
                                    self.emit_insn(&Insn::rol_reg_imm8_b16(1, 8)); // rol cx, 8
                                    self.emit_insn(&Insn::mov_rm_mem(
                                        false,
                                        crate::codegen::shared::asm_operand::Width::B16,
                                        1,
                                        2,
                                        0,
                                    )); // mov [rdx], cx
                                },
                                4 => {
                                    self.emit_insn(&Insn::mov_rm_mem(
                                        true,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        1,
                                        13,
                                        val_off,
                                    )); // mov rcx, [r13+val_off]
                                    self.emit_insn(&Insn::bswap_reg(
                                        crate::codegen::shared::asm_operand::Width::B32,
                                        1,
                                    )); // bswap ecx
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: crate::codegen::shared::asm_operand::Width::B32,
                                            dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                                crate::codegen::x86_64::opcode::MemOperand {
                                                    disp: 0,
                                                    base: Some(2),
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
                                    )); // mov [rdx], ecx
                                },
                                8 => {
                                    self.emit_insn(&Insn::mov_rm_mem(
                                        true,
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        1,
                                        13,
                                        val_off,
                                    )); // mov rcx, [r13+val_off]
                                    self.emit_insn(&Insn::bswap_reg(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        1,
                                    )); // bswap rcx
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: crate::codegen::shared::asm_operand::Width::B64,
                                            dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                                crate::codegen::x86_64::opcode::MemOperand {
                                                    disp: 0,
                                                    base: Some(2),
                                                    index: None,
                                                    seg: None,
                                                },
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                1,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                        },
                                        &[],
                                    )); // mov [rdx], rcx
                                },
                                _ => {
                                    // 1 字节容器无需字节序翻转，直接存
                                    match container_size {
                                        4 => {
                                            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
        rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B32,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(2),
                            index: None,
                            seg: None,
                        }
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        1, crate::codegen::shared::asm_operand::Width::B32
                    ),
                },
                &[],
            ));
                                        }, // mov [rdx], ecx
                                        8 => {
                                            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
        rip_relative: false,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Mem(
                        crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: Some(2),
                            index: None,
                            seg: None,
                        }
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        1, crate::codegen::shared::asm_operand::Width::B64
                    ),
                },
                &[],
            ));
                                        }, // mov [rdx], rcx
                                        2 => {
                                            self.emit_insn(&Insn::mov_rm_mem(
                                                false,
                                                crate::codegen::shared::asm_operand::Width::B16,
                                                1,
                                                2,
                                                0,
                                            ));
                                        },
                                        1 => {
                                            self.emit_insn(&Insn::mov_rm_mem(
                                                false,
                                                crate::codegen::shared::asm_operand::Width::B8,
                                                1,
                                                2,
                                                0,
                                            ));
                                        },
                                        _ => {},
                                    }
                                },
                            }
                        } else {
                            match container_size {
                                4 => {
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: crate::codegen::shared::asm_operand::Width::B32,
                                            dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                                crate::codegen::x86_64::opcode::MemOperand {
                                                    disp: 0,
                                                    base: Some(2),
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
                                    ));
                                }, // mov [rdx], ecx
                                8 => {
                                    self.emit_insn(&Insn::new(
                                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                            rip_relative: false,
                                            width: crate::codegen::shared::asm_operand::Width::B64,
                                            dst: crate::codegen::x86_64::opcode::Operand::Mem(
                                                crate::codegen::x86_64::opcode::MemOperand {
                                                    disp: 0,
                                                    base: Some(2),
                                                    index: None,
                                                    seg: None,
                                                },
                                            ),
                                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                                1,
                                                crate::codegen::shared::asm_operand::Width::B64,
                                            ),
                                        },
                                        &[],
                                    ));
                                }, // mov [rdx], rcx
                                2 => {
                                    self.emit_insn(&Insn::mov_rm_mem(
                                        false,
                                        crate::codegen::shared::asm_operand::Width::B16,
                                        1,
                                        2,
                                        0,
                                    ));
                                },
                                1 => {
                                    self.emit_insn(&Insn::mov_rm_mem(
                                        false,
                                        crate::codegen::shared::asm_operand::Width::B8,
                                        1,
                                        2,
                                        0,
                                    ));
                                },
                                _ => {},
                            }
                        }
                    } else {
                        // 聚合字段被聚合值初始化 (struct/union 复制):
                        // 用 rep movsb 整块复制, 避免 gen_expr 只加载前 8 字节
                        let val_ty = value.ty();
                        let val_is_agg = matches!(
                            &val_ty,
                            Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
                        );
                        if val_is_agg && sz > 0 {
                            let mut src_addr_ok = false;
                            if let Expr::Ident { name: src_name, .. } = value {
                                if let Some(src_off) =
                                    self.var_map.get(&src_name.name).map(|(o, _)| *o)
                                {
                                    // rdi = 目标地址
                                    self.emit_lea_r13(7, store_off); // rdi = dest
                                                                     // rsi = 源地址
                                    self.emit_lea_r13(6, src_off); // rsi = src
                                    self.mov_imm(1, sz as i128); // rcx = count
                                    self.emit_insn(&Insn::noarg(
                                        crate::codegen::x86_64::opcode::NoArgOp::Cld,
                                    )); // cld
                                    self.emit_insn(&Insn::noarg(
                                        crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
                                    )); // rep movsb
                                    src_addr_ok = true;
                                }
                            } else if matches!(value, Expr::CompoundLit { .. }) {
                                // CompoundLit: gen_expr builds on stack,
                                // rax = address of temp
                                self.gen_expr(value, Self::EVAL_BASE);
                                // rdi = dest, rsi = rax (src)
                                self.emit_lea_r13(7, store_off); // rdi = dest
                                self.mov(6, 0); // rsi = rax
                                self.mov_imm(1, sz as i128); // rcx = count
                                self.emit_insn(&Insn::noarg(
                                    crate::codegen::x86_64::opcode::NoArgOp::Cld,
                                )); // cld
                                self.emit_insn(&Insn::noarg(
                                    crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
                                )); // rep movsb
                                src_addr_ok = true;
                            } else if matches!(
                                value,
                                Expr::Member { .. } | Expr::Index { .. } | Expr::Deref { .. }
                            ) {
                                // Lvalue: get address directly
                                if self.gen_lvalue_addr(value, Self::EVAL_BASE) {
                                    self.emit_lea_r13(7, store_off); // rdi = dest
                                    self.mov(6, 0); // rsi = rax
                                    self.mov_imm(1, sz as i128); // rcx = count
                                    self.emit_insn(&Insn::noarg(
                                        crate::codegen::x86_64::opcode::NoArgOp::Cld,
                                    )); // cld
                                    self.emit_insn(&Insn::noarg(
                                        crate::codegen::x86_64::opcode::NoArgOp::RepMovsb,
                                    )); // rep movsb
                                    src_addr_ok = true;
                                }
                            }
                            if src_addr_ok {
                                init_idx += 1;
                                continue;
                            }
                        }
                        // 向量字段 (pr94482: `union U z = { .j = <vector> }`):
                        // Struct/Union 字段已由上方 val_is_agg 块处理并 continue,
                        // 旧路径落到 emit_store, 而它对 >8 字节尺寸不发任何指令
                        // —— 整个 store 静默丢失, 字段保留栈残值, pr94482 因此
                        // abort。改走聚合赋值的单一实现, 源侧物化契约
                        // (Ident/Call/CompoundLit) 由 gen_aggregate_assign_to 统一承担。
                        //
                        // 门槛只看类型不看尺寸：向量无论多宽都是同一套值模型（字节在
                        // 向量临时槽），落到下面 `gen_expr + emit_store` 存的是
                        // `gen_vector_load` 逐元素装载后留在 rax 的**最后一个元素**：
                        // 实测 `union { V(uint8_t,8) v; uint64_t x; } b = { .v = s }` 读
                        // `b.x` 得 8 而非 0x0807060504030201（`struct SV a = { .v = s }`
                        // 同样只写对首字节）。那条 `sz > 8` 是 pr94482 当时只遇到宽向量
                        // 面留的口子，不是语义判据。
                        if matches!(&field_ty_opt, Some(Type::Vector(_, _)))
                            || matches!(
                                &field_ty_opt,
                                Some(ft) if Self::assign_needs_whole_copy(ft, value)
                            )
                        {
                            let addr_slot = self.alloc_sret_slot(8);
                            self.emit_lea_r13(0, store_off);
                            self.store_stack(0, addr_slot); // [addr_slot] = &field
                            let fty = field_ty_opt.clone().unwrap();
                            self.gen_aggregate_assign_to(
                                &AggDst::Indirect { addr_slot },
                                &fty,
                                value,
                            );
                            init_idx += 1;
                            continue;
                        }
                        self.gen_expr(value, Self::EVAL_BASE);
                        if let Some(ft) = &field_ty_opt {
                            if matches!(
                                ft,
                                Type::Float | Type::Double | Type::LongDouble | Type::Float128
                            ) {
                                self.emit_scalar_to_xmm0_if_needed(value, ft);
                                if matches!(ft, Type::Float) {
                                    self.store_xmm32_stack(0, store_off);
                                } else if matches!(ft, Type::Float128) {
                                    self.store_xmm128_stack(0, store_off);
                                } else {
                                    self.store_xmm64_stack(0, store_off);
                                }
                                init_idx += 1;
                                continue;
                            }
                            // __int128 成员 (16B)：与数组/向量元素同一条 store 口径。
                            // 漏了这一臂时 `emit_store(_, _, 16)` 静默丢掉整块 store，
                            // 成员只剩前面的零初始化（内核现场）。
                            if matches!(ft, Type::Int128 | Type::UInt128) {
                                self.store_i128_from_rax_rdx(value, store_off);
                                init_idx += 1;
                                continue;
                            }
                        }
                        // SSO reversed: byte-swap scalar value before writing
                        if reverse_sso && sz > 1 {
                            match sz {
                                2 => {
                                    self.emit_insn(&Insn::rol_reg_imm8_b16(0, 8));
                                    // rol ax, 8
                                },
                                4 => {
                                    self.emit_insn(&Insn::bswap_reg(
                                        crate::codegen::shared::asm_operand::Width::B32,
                                        0,
                                    )); // bswap eax
                                },
                                8 => {
                                    self.emit_insn(&Insn::bswap_reg(
                                        crate::codegen::shared::asm_operand::Width::B64,
                                        0,
                                    )); // bswap rax
                                },
                                _ => {},
                            }
                        }
                        self.emit_store(0, store_off, sz);
                    }
                    init_idx += 1;
                }
            },
            _ => {
                // 递归路径下不可达 (elem_ty/field_ty 为标量时 value 不会是
                // InitList); 保险: 按标量单元素取首值写内存
                if let Some(InitItem::Expr(e)) = inits.first() {
                    self.gen_expr(e, Self::EVAL_BASE);
                    if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
                    {
                        self.emit_scalar_to_xmm0_if_needed(e, ty);
                        if matches!(ty, Type::Float) {
                            self.store_xmm32_stack(0, base);
                        } else if matches!(ty, Type::Float128) {
                            self.store_xmm128_stack(0, base);
                        } else {
                            self.store_xmm64_stack(0, base);
                        }
                    } else {
                        self.emit_store(0, base, ty.size().max(1));
                    }
                }
            },
        }
    }
    pub(crate) fn gen_same_size_bitcast(&mut self, from: &Expr, to: &Type, dst: u8) -> bool {
        let src_ty = from.ty();
        if src_ty.size() != to.size() {
            return false;
        }
        if !matches!(src_ty, Type::Vector(_, _) | Type::Complex(_))
            && !matches!(to, Type::Vector(_, _) | Type::Complex(_))
        {
            return false;
        }
        // 重铸中转槽: 向量参与时走向量临时带; 纯 complex 参与时走帧底复数
        // 物化带 (CX_FRAME_BAND)。complex 类型不进 `LateNeed::max_vec_bytes`,
        // 拿向量带当复合体 scratch 会触发 `vec_temp` 的 fail-closed 断言 ——
        // 实测 `(_Complex int)some_complex` 在无向量函数里编译期 panic。
        let involves_vector =
            matches!(src_ty, Type::Vector(_, _)) || matches!(to, Type::Vector(_, _));
        let slot_off = if involves_vector {
            self.vector_temp_base(2, src_ty.size().max(to.size()))
        } else {
            // 帧底复数带起点: 复杂 rvalue 单次物化 32B < 48B 带宽, 一次
            // 位重铸只用一个槽, 不与 binop 工作区重叠。
            self.complex_result_off()
        };
        self.materialize_bits_to_slot(from, slot_off);
        self.load_bits_from_slot(to, slot_off, dst);
        // 向量 bitcast 后, 结果在 slot 0 (temp slot), 需返回地址给 rax —
        // 否则 Index/Call 等后续消费者拿到垃圾 rax 会段错误 (pr70903).
        if matches!(to, Type::Vector(_, _)) {
            let vec_off = self.vector_temp_base(0, to.size());
            self.emit_lea_r13(0, vec_off);
            if dst != 0 {
                self.mov(dst, 0);
            }
        }
        true
    }
    pub(crate) fn gen_sizeof_runtime(&mut self, ty: &Type, dst: u8) {
        match ty {
            Type::Array(elem, ArraySize::Var(n)) => {
                self.gen_expr(n, dst); // dst = 元素个数 (运行时)
                if Self::type_has_vla(&elem.base) {
                    // 元素本身是 VLA: 递归求值 elem_size 到 rcx, dst *= rcx
                    self.gen_sizeof_runtime(&elem.base, 1);
                    self.imul_reg(dst, 1);
                } else {
                    let es = elem.size() as i128;
                    if es != 1 {
                        self.imul_imm(dst, es);
                    }
                }
            },
            Type::Array(elem, ArraySize::Const(c)) => {
                if Self::type_has_vla(&elem.base) {
                    self.gen_sizeof_runtime(&elem.base, 1); // rcx = elem_size
                    self.mov(dst, 1);
                    self.imul_imm(dst, *c as i128);
                } else {
                    self.mov_imm(dst, ty.size() as i128);
                }
            },
            Type::Struct(_, fields, salign, false, _) => {
                // VM struct (GCC 扩展 variable-sized struct): VLA 字段
                // 之前的偏移是编译期布局 (parser 不受 VLA fallback 影响),
                // 首个 VLA 字段起转入运行时累计: 字段偏移 =
                // align_up(上一字段末尾, 本字段对齐), 字段大小 =
                // sizeof 运行时值 (VLA 字段) 或静态值。最后圆整到
                // struct 对齐。
                // scratch 与 dst 互斥: dst=r11 时 (聚合拷贝/步长回退)
                // 改用 r10, 否则 add dst,scratch 变自加 (r11+=r11)
                let tmp: u8 = if dst == 11 { 10 } else { 11 };
                let mut acc_open = false;
                // VLA 之后的偏移是运行时算的，静态布局给出的 `offset` 对这段不可信
                // （`char d[n]` 的静态 size 不是 n，紧随其后的位域 offset 会连带漂移）。
                // 位域按**声明序分组**独立累计：容器宽度取组内最大声明类型，
                // 宽度溢出或零宽位域就开新单元。gcc 对 `char d[n]; int a:3,b:17,c:12;`
                // 只留一个 4 字节单元（n=1 ⇒ 8 字节），旧写法按静态 offset 相等
                // 判「同单元」，c 的 offset 漂到 10 后被多算一个容器 ⇒ 12 字节。
                let mut i = 0usize;
                while i < fields.len() {
                    let f = &fields[i];
                    if f.bit_width.is_some() {
                        let fa = fields[i..]
                            .iter()
                            .take_while(|g| g.bit_width.is_some())
                            .map(|g| g.field_align.unwrap_or(g.ty.align()).max(1))
                            .max()
                            .unwrap_or(1);
                        let container = fields[i..]
                            .iter()
                            .take_while(|g| g.bit_width.is_some())
                            .map(|g| g.ty.size().max(1))
                            .max()
                            .unwrap_or(4);
                        let mut unit = 0usize;
                        let mut bits = 0u32;
                        while i < fields.len() {
                            let g = &fields[i];
                            let Some(bw) = g.bit_width else { break };
                            if bw == 0 {
                                // 零宽位域：收掉当前单元，下一字段从新单元起。
                                unit += container;
                                bits = 0;
                                i += 1;
                                continue;
                            }
                            if bits + bw > (container as u32) * 8 {
                                unit += container;
                                bits = 0;
                            }
                            bits += bw;
                            i += 1;
                        }
                        if bits > 0 {
                            unit += container;
                        }
                        if acc_open {
                            if fa > 1 {
                                let m = (fa - 1) as i128;
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, m as i64));
                                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(
                                    4,
                                    dst,
                                    (!m as u64) as i64,
                                ));
                            }
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, unit as i64));
                        }
                        continue;
                    }
                    let fa = f.field_align.unwrap_or(f.ty.align()).max(1);
                    if !acc_open {
                        if !f.ty.has_vla() {
                            i += 1;
                            continue; // 静态前缀: f.offset 编译期正确
                        }
                        // 首个 VLA 字段: dst = f.offset + sizeof(f)
                        self.mov_imm(dst, f.offset as i128);
                        self.gen_sizeof_runtime(&f.ty, tmp);
                        // add dst, tmp: AluRm{Add, B64} reg-reg.
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Add,
                            crate::codegen::shared::asm_operand::Width::B64,
                            dst,
                            tmp,
                        ));
                        acc_open = true;
                    } else {
                        // 动态区: dst = align_up(dst, fa) + sizeof(f)
                        if fa > 1 {
                            // add dst, (fa-1); and dst, ~(fa-1): AluRm r64, imm32
                            let m = (fa - 1) as i128;
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, m as i64));
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, dst, (!m as u64) as i64));
                        }
                        if f.ty.has_vla() {
                            self.gen_sizeof_runtime(&f.ty, tmp);
                            // add dst, tmp
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Add,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                tmp,
                            ));
                        } else {
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, f.ty.size() as i64));
                        }
                    }
                    i += 1;
                }
                if !acc_open {
                    // 无 VLA 字段 (不应发生, has_vla 才进来): 静态大小
                    self.mov_imm(dst, ty.size() as i128);
                } else if *salign > 1 {
                    let m = (*salign - 1) as i128;
                    // add dst, (salign-1); and dst, ~(salign-1)
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, m as i64));
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, dst, (!m as u64) as i64));
                }
            },
            Type::Union(_, fields, _, false, _) => {
                // VM union: sizeof = max(字段大小)。静态字段取 size(),
                // VLA 字段运行时求值后取 64 位无符号 max。
                // scratch 与 dst 互斥 (同 Struct 分支)
                let tmp: u8 = if dst == 11 { 10 } else { 11 };
                let mut static_max = 0usize;
                let mut acc_open = false;
                for f in fields.iter() {
                    if f.ty.has_vla() {
                        self.gen_sizeof_runtime(&f.ty, tmp);
                        if acc_open {
                            // dst = max(dst, tmp): cmp dst, tmp; cmova dst, tmp
                            // cmp/cmovcc reg-reg: AluRm{Cmp, B64} + typed cmov.
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Cmp,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                tmp,
                            ));
                            // cmova dst, tmp: 0F 47 /r.
                            self.emit_insn(&Insn::cmovcc_reg_reg_b64(0x47, dst, tmp));
                        } else {
                            self.mov(dst, tmp);
                            acc_open = true;
                        }
                    } else {
                        static_max = static_max.max(f.ty.size());
                    }
                }
                if acc_open && static_max > 0 {
                    // dst = max(dst, static_max)
                    self.mov_imm(tmp, static_max as i128);
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Cmp,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        tmp,
                    ));
                    self.emit_insn(&Insn::cmovcc_reg_reg_b64(0x47, dst, tmp));
                } else if !acc_open {
                    self.mov_imm(dst, static_max as i128);
                }
            },
            _ => self.mov_imm(dst, ty.size() as i128),
        }
    }
    /// `{...}` 或 `(T){...}`：**自带花括号**的初始化值（判据单一真源）。
    ///
    /// 数组元素本身是复合字面量时，它已经是**整个元素**的初始化器，不能再被
    /// brace elision 当成扁平标量分组。旧判据只认 `Expr::InitList`，于是内核
    /// `static_calls_table` 的 `(struct lsm_static_call){…}` 元素被按「字段数」
    /// 拆散并与相邻元素合并：`capable[0].trampoline` 槽拿到 `capable[1].key`、
    /// `capable[0].hl` 拿到 `capable[1].trampoline`（非 NULL ⇒ `security_add_hooks`
    /// 跳过该槽），`capable[1].key` 拿到 static_key 地址 ⇒ boot 在
    /// `__static_call_update` 里 `mod->static_call_sites` double fault。
    pub(crate) fn is_braced_init(e: &Expr) -> bool {
        matches!(e, Expr::InitList { .. } | Expr::CompoundLit { .. })
    }

    pub(crate) fn group_for_brace_elision(elem_ty: &Type, inits: &[InitItem]) -> Vec<InitItem> {
        // 每组吞多少标量 = 填满一个**元素**所需的标量数。
        // 元素本身是数组时要下钻到叶容量: `struct S b[][1]` 的元素类型是
        // `struct S[1]`, 容量是结构体的字段数 4 —— 旧写法对 Array 只取外层
        // 维度 (1), 于是一个标量就被当成一整行 (pr80622)。
        // 但结构体/联合元素不能下钻: `struct S { char w[8]; }` 作为元素时,
        // 一个字符串字面量或聚合初始化项就已填满整个 `w` 字段 (即一个元素),
        // 必须按**字段数** (此处 1) 分组, 不能按叶标量数 (8) —— 否则
        // `struct S p[4] = {"a","b","c","d"}` 会被错误切分 (gcc.c-torture
        // execute/20070919-1.c 运行时 memcmp 失配触发 abort)。
        let sub_count = match elem_ty {
            Type::Array(_, _) => crate::ast::init_scalar_capacity(elem_ty),
            Type::Struct(_, fields, _, false, _) => {
                // 注意: 首元素是结构体名 (String), 第二个才是字段列表;
                // 匿名位域不可初始化, 不计入字段数
                fields
                    .iter()
                    .filter(|f| !(f.name.is_empty() && f.bit_width.is_some()))
                    .count()
            },
            Type::Union(_, _, _, _, _) => 1,
            _ => return inits.to_vec(),
        };
        if sub_count == 0 {
            return inits.to_vec();
        }
        let mut result = Vec::new();
        let mut idx = 0;
        while idx < inits.len() {
            if let InitItem::Expr(e) = &inits[idx] {
                if Self::is_braced_init(e) {
                    // 已有花括号（含 `(T){...}` 复合字面量）, 保持原样: 它是一个
                    // 完整的元素初始化器, 不能再拆
                    result.push(inits[idx].clone());
                    idx += 1;
                    continue;
                }
            }
            {
                // 收集 sub_count 个标量值到一个 InitList
                let mut group = Vec::new();
                for _ in 0..sub_count {
                    if idx < inits.len() {
                        if let InitItem::Expr(e) = &inits[idx] {
                            group.push(InitItem::Expr(e.clone()));
                        }
                        idx += 1;
                    }
                }
                let span = Span::point("", 0, 0);
                result.push(InitItem::Expr(Expr::InitList {
                    inits: group,
                    span: span.clone(),
                    ty: elem_ty.clone(),
                }));
            }
        }
        result
    }
    fn zero_fill_tail(&mut self, base_off: i64, arr_ty: &Type, init_count: usize) {
        let (elem_ty, n) = match arr_ty {
            Type::Array(elem_ty, ArraySize::Const(n)) => (elem_ty, *n),
            Type::Vector(elem_ty, n) => (elem_ty, *n),
            _ => return,
        };
        if init_count >= n {
            return;
        }
        let elem_size = elem_ty.size();
        self.mov_imm(0, 0); // rax = 0 (补零源)
        for i in init_count..n {
            self.zero_mem(base_off + (i * elem_size) as i64, elem_size);
        }
    }
    fn zero_mem(&mut self, off: i64, size: usize) {
        use crate::codegen::shared::asm_operand::Width as W;
        use crate::codegen::x86_64::opcode::{NoArgOp, Operand, StackOp, X86_64Opcode};
        // 大块零填充必须批量。`struct big { int i[0x10000]; } b = {};`
        // （pr28982b）逐 8B store 是 32768 条指令、目标文件 696KB，gcc 只有
        // 5.2KB（398 条指令）。`rep stosq` + 尾字节 `rep stosb` 把同一块压成
        // 两条。阈值 128B（旧实现下 16 条 store）以上才划算。
        //
        // `rep stos*` 吃 rax/rcx/rdi：此处可能位于表达式求值中间，三者都压栈
        // 保护而**不**恢复成 0 以外的假设值；期间不发 rsp 相对寻址（目标一律
        // r13 相对），push/pop 成对不影响栈上临时值。DF 由 SysV ABI 保证为 0
        // （与既有 `rep movsb` 同口径，不另发 cld）。
        const REP_STOS_MIN: usize = 128;
        if size >= REP_STOS_MIN {
            let qwords = size / 8;
            let tail = size - qwords * 8;
            for r in [0u8, 1, 7] {
                self.emit_insn(&Insn::new(
                    X86_64Opcode::Stack {
                        op: StackOp::Push,
                        width: W::B64,
                        dst: Operand::Reg(r, W::B64),
                    },
                    &[],
                ));
            }
            self.mov_imm(0, 0i128);
            self.mov_imm(1, qwords as i128);
            self.emit_lea_r13(7, off);
            self.emit_insn(&Insn::noarg(NoArgOp::RepStosq));
            if tail > 0 {
                // rdi 已由 rep stosq 前进到块尾；al=0，按字节补齐尾数。
                self.mov_imm(1, tail as i128);
                self.emit_insn(&Insn::noarg(NoArgOp::RepStosb));
            }
            for r in [7u8, 1, 0] {
                self.emit_insn(&Insn::new(
                    X86_64Opcode::Stack {
                        op: StackOp::Pop,
                        width: W::B64,
                        dst: Operand::Reg(r, W::B64),
                    },
                    &[],
                ));
            }
            return;
        }
        let mut o = off;
        let mut rem = size;
        while rem >= 8 {
            self.emit_store(0, o, 8);
            o += 8;
            rem -= 8;
        }
        if rem >= 4 {
            self.emit_store(0, o, 4);
            o += 4;
            rem -= 4;
        }
        if rem >= 2 {
            self.emit_store(0, o, 2);
            o += 2;
            rem -= 2;
        }
        if rem >= 1 {
            self.emit_store(0, o, 1);
        }
    }
}
/// 沿（可链式的）设计符解析到**最终字段**的位域信息 `(bit_offset, bit_width)`。
///
/// `resolve_designator` 只返回最终子对象的字节偏移/大小/类型；位域还需要最终
/// 字段自己的 `bit_offset` 才能把值打包进存储单元。全局静态初始化
/// （`elf/init_list.rs`）与运行时初始化（`gen_init_list`）原来都只对单层
/// `Designator::Field` 取这一对，链式设计符（`.bits.p = 1`）于是落进普通标量
/// 写：值被放在字段起始字节、单元内移位丢失。内核 `arch/x86/kernel/idt.c` 的
/// `def_idts[]` 正是这个形状 —— IDT 门的 p 位为 0，第一个 `ud2` 就
/// #GP(0x0032) → #DF → triple fault。
pub(crate) fn designator_bitfield(ty: &Type, d: &Designator) -> Option<(u32, u32)> {
    match d {
        Designator::Field(name) => {
            let fields = match ty {
                Type::Struct(_, fs, _, _, _) | Type::Union(_, fs, _, false, _) => fs.as_ref(),
                _ => return None,
            };
            let (f, extra) = find_field(fields, &name.name)?;
            f.bit_width
                .map(|bw| (f.bit_offset + (extra as u32) * 8, bw))
        },
        Designator::Chain(items) => {
            let (last, parents) = items.split_last()?;
            let mut cur = ty.clone();
            for sub in parents {
                let (_, _, next) = resolve_designator(&cur, sub)?;
                cur = next;
            }
            designator_bitfield(&cur, last)
        },
        _ => None,
    }
}

pub(crate) fn resolve_designator(ty: &Type, d: &Designator) -> Option<(usize, usize, Type)> {
    match d {
        Designator::Field(name) => {
            let fields = match ty {
                Type::Struct(_, fs, _, _, _) | Type::Union(_, fs, _, false, _) => fs.as_ref(),
                _ => return None,
            };
            // Use find_field for anonymous struct/union穿透 support
            let (f, extra_off) = find_field(fields, &name.name)?;
            Some((f.offset + extra_off, f.ty.size(), f.ty.clone()))
        },
        Designator::Index(idx_expr) => {
            let elem_ty = match ty {
                Type::Array(e, _) => e.base.clone(),
                _ => return None,
            };
            // 下标必须是编译期整数常量。此前只认 `Expr::Int` 字面量，于是
            // `['l'] = {...}` / `[FOO_ENUM] = {...}` 这类字符常量或枚举常量
            // 设计符被当成「解析失败」跳过，目标槽位保持 0。实测内核
            // lib/vsprintf.c 的 `lookup_state['s']` 整张表全零，第一个
            // printk 就在 format_decode 里报 unsupported format 并级联崩溃。
            // const_eval 已覆盖 Char / 常量表达式 / 枚举常量，统一走它。
            let idx = match const_eval::eval(idx_expr) {
                Ok(v) if v >= 0 => v as usize,
                _ => return None,
            };
            let elem_size = elem_ty.size();
            Some((idx * elem_size, elem_size, elem_ty))
        },
        // GNU 范围设计符 [first ... last]: 覆盖多个元素, 无法返回单个偏移,
        // 由 gen_init_list / gen_global_init_list 的数组分支显式展开。
        Designator::Range(_, _) => None,
        Designator::Chain(items) => {
            let mut cur_ty = ty.clone();
            let mut off = 0usize;
            for (i, sub) in items.iter().enumerate() {
                let (d_off, d_sz, new_ty) = resolve_designator(&cur_ty, sub)?;
                off += d_off;
                if i + 1 < items.len() {
                    // 中间环节使用子类型继续往下走
                    let _ = d_sz;
                    cur_ty = new_ty;
                } else {
                    // 最后一段: 返回 (累计偏移, 大小, 目标类型)
                    return Some((off, d_sz, new_ty));
                }
            }
            None
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp() -> Span {
        Span::point("t.cpp", 1, 1)
    }
    /// 12 字节聚合 (`ret_sz∈(8,16]` → Integer-class 两半返回)。
    fn agg() -> Type {
        Type::Struct("P".into(), Arc::new(Vec::<crate::ast::Field>::new()), 12, false, false)
    }
    fn id(name: &str, ty: Type) -> Expr {
        Expr::Ident {
            name: crate::ast::Ident {
                name: name.into(),
                span: sp(),
            },
            span: sp(),
            ty,
        }
    }

    /// D135 单一真源护栏: `agg_retval_src_is_lvalue` 决定聚合按值返回的**源形态**是否
    /// 必须先整块物化再分半装载。错法不报错 (旧实现只按标量 8 字节 load、高半 rdx
    /// 从不设), 端到端门禁可能全绿而掩盖, 故必须由本纯函数单测钉住路由判据:
    ///   • `Deref` / `Member` / `Index` (聚 lvalue) → `true`;
    ///   • `Ident` (具名局部) / `Call` (rvalue 通道) → `false`;
    ///   • no-op `Cast` (同类型) 包裹 `Deref` → 剥壳后仍 `true` (与 skip_noop_casts 同源)。
    #[test]
    fn d135_agg_retval_src_is_lvalue_routes_lvalue_forms_only() {
        let p = agg();
        let deref = Expr::Deref {
            e: Box::new(id("q", Type::Ptr(Box::new(QualType::new(agg()))))),
            span: sp(),
            ty: p.clone(),
        };
        assert!(Codegen::agg_retval_src_is_lvalue(&deref), "Deref{{ty:agg}} 必须物化");

        let member = Expr::Member {
            expr: Box::new(id("w", agg())),
            field: crate::ast::Ident {
                name: "m".into(),
                span: sp(),
            },
            span: sp(),
            ty: p.clone(),
            is_arrow: false,
        };
        assert!(Codegen::agg_retval_src_is_lvalue(&member), "Member{{ty:agg}} 必须物化");

        let index = Expr::Index {
            arr: Box::new(id(
                "a",
                Type::Array(Box::new(QualType::new(agg())), ArraySize::Const(2)),
            )),
            idx: Box::new(id("i", Type::Int)),
            span: sp(),
            ty: p.clone(),
        };
        assert!(Codegen::agg_retval_src_is_lvalue(&index), "Index{{ty:agg}} 必须物化");

        assert!(
            !Codegen::agg_retval_src_is_lvalue(&id("loc", p.clone())),
            "具名局部走直接 rax:rdx, 不物化"
        );

        let call = Expr::Call {
            callee: Box::new(id("f", Type::Int)),
            args: vec![],
            span: sp(),
            ty: p.clone(),
        };
        assert!(!Codegen::agg_retval_src_is_lvalue(&call), "Call 由 rvalue 通道交付, 不在此列");

        // no-op Cast (与内层同类型) 包裹 Deref → skip_noop_casts 剥壳后仍为 Deref → true。
        let cast_noop = Expr::Cast {
            ty: p.clone(),
            e: Box::new(deref),
            span: sp(),
        };
        assert!(
            Codegen::agg_retval_src_is_lvalue(&cast_noop),
            "no-op Cast 包裹聚 lvalue 仍须物化 (判据与 skip_noop_casts 同源)"
        );
    }

    /// D135 f9 返工护栏: 初始化器形态 (`CompoundLit` / `InitList`) 必须由返回端的
    /// `gen_init_list_at` 物化臂接住, 且**剥壳口径**与 lvalue 判据一致 —— 旧写法在
    /// `stmt.rs` 内联 `matches!(e, ...)` 不剥壳, 同型 `Cast` 包 CompoundLit 就绕过
    /// 物化臂落 catch-all (实测 `return (struct P)(struct P){7,8,9};` 交出栈地址字节)。
    /// 本测同时钉住「lvalue 判据对 Init 形态不得抢路由」(两臂互斥 = 返回端分发的
    /// 完备性前提)。
    #[test]
    fn d135_agg_retval_src_is_init_form_strips_noop_cast_and_is_exclusive() {
        let p = agg();
        let lit = Expr::CompoundLit {
            ty: p.clone(),
            inits: vec![],
            span: sp(),
        };
        assert!(Codegen::agg_retval_src_is_init_form(&lit), "裸 CompoundLit 归初始化物化臂");
        let lit_cast = Expr::Cast {
            ty: p.clone(),
            e: Box::new(lit),
            span: sp(),
        };
        assert!(
            Codegen::agg_retval_src_is_init_form(&lit_cast),
            "no-op Cast 包 CompoundLit 仍归初始化物化臂 (旧口径在此漏网)"
        );
        let initlist = Expr::InitList {
            inits: vec![],
            span: sp(),
            ty: p.clone(),
        };
        assert!(
            Codegen::agg_retval_src_is_init_form(&initlist),
            "InitList (C++ 花括号返回) 归初始化物化臂"
        );
        // 两臂互斥: 初始化形态不得同时被 lvalue 判据抢走, 否则分发不完备。
        assert!(
            !Codegen::agg_retval_src_is_lvalue(&initlist),
            "InitList 不得落 lvalue 物化臂 (两臂必须互斥)"
        );
        let deref = Expr::Deref {
            e: Box::new(id("q", Type::Ptr(Box::new(QualType::new(agg()))))),
            span: sp(),
            ty: p.clone(),
        };
        assert!(
            !Codegen::agg_retval_src_is_init_form(&deref),
            "Deref 归 lvalue 物化臂, 不是初始化形态"
        );
        assert!(
            !Codegen::agg_retval_src_is_init_form(&id("loc", p.clone())),
            "具名局部既不物化也不是初始化形态"
        );
    }

    // ===== D136: 存储宽度轴 / 三轴之并 / 源交付形态 =====

    fn field(name: &str, ty: Type, offset: usize) -> crate::ast::Field {
        crate::ast::Field {
            name: name.into(),
            ty,
            offset,
            bit_width: None,
            bit_offset: 0,
            quals: crate::ast::QualifierFlags::NONE,
            ptr_quals: Vec::new(),
            field_align: None,
            field_packed: false,
        }
    }

    /// 尺寸**恰好** `n` 字节的聚合: 单个 `char v[n]` 字段、对齐 1 (不走 padding)。
    /// `Type::Struct` 的第三参数是 align 而非 size, 故尺寸必须由字段推出 ——
    /// 本组单测钉的是 `size()` 的结论, 不能靠捏造 align 蒙混。
    fn agg_n(n: usize) -> Type {
        Type::Struct(format!("S{n}").into(), Arc::new(vec![field("v", char_array(n), 0)]), 1, false, false)
    }

    fn char_array(n: usize) -> Type {
        Type::Array(Box::new(QualType::new(Type::Char)), ArraySize::Const(n))
    }

    fn lit(ty: Type) -> Expr {
        Expr::CompoundLit {
            ty,
            inits: vec![],
            span: sp(),
        }
    }

    fn call(ty: Type) -> Expr {
        Expr::Call {
            callee: Box::new(id("f", Type::Int)),
            args: vec![],
            span: sp(),
            ty,
        }
    }

    /// `Expr::Assign` 的 `op` 是 `BinOp` (无 `Assign` 变体, `=` 由调用方以
    /// `op` 的其它值表达); 本组判据**根本不看** `op`, 只看变体与 `ty`。
    fn assign(ty: Type) -> Expr {
        Expr::Assign {
            op: crate::ast::BinOp::Add,
            l: Box::new(id("d", ty.clone())),
            r: Box::new(id("s", ty.clone())),
            span: sp(),
            ty,
        }
    }

    fn stmt_expr(ty: Type) -> Expr {
        Expr::StmtExpr {
            block: Box::new(crate::ast::Block {
                items: vec![],
                span: sp(),
            }),
            span: sp(),
            ty,
        }
    }

    fn cast_noop(ty: Type, inner: Expr) -> Expr {
        Expr::Cast {
            ty,
            e: Box::new(inner),
            span: sp(),
        }
    }

    /// D136 单一真源护栏 (存储宽度轴): 后端定宽 store 阶梯只发 `1/2/4/8` 字节,
    /// 因此「尺寸 ∉ {1,2,4,8} 的聚合必须逐字节整体拷贝」是**形状+尺寸**的事实,
    /// 与 ABI「装不装得进寄存器」正交。错法静默: 越界写 5~1 字节踩坏紧邻对象,
    /// 载荷前几字节常「碰巧对」⇒ 端到端可能全绿而掩盖, 故必须纯函数钉住:
    ///   • 尺寸 1/2/4/8 → `false` (宽度可表达);
    ///   • 尺寸 0/3/5/6/7/9/12/16/24 → `true` (`_` 臂恒发 8 字节 ⇒ 越界写);
    ///   • VLA (静态 `size()` 退化成 8) → `true` (`has_vla()` 分支);
    ///   • `Vector` → `false` (队集刻意不含, 各有自己的物化路径);
    ///   • 标量/指针/`long double` → `false` (不是聚合形态)。
    #[test]
    fn d136_agg_store_is_whole_copy_pins_width_axis_not_abi_axis() {
        for n in [1usize, 2, 4, 8] {
            assert!(
                !Codegen::agg_store_is_whole_copy(&agg_n(n)),
                "尺寸 {n} 定宽阶梯可表达, 不该改向整体拷贝"
            );
        }
        for n in [0usize, 3, 5, 6, 7, 9, 12, 16, 24] {
            assert!(Codegen::agg_store_is_whole_copy(&agg_n(n)), "尺寸 {n} 走 `_` 臂会越界写");
        }
        // 两轴正交 (不得合并放宽): 3 字节宽度不可表达但**装得进**寄存器;
        // 8 字节两轴都为 `false`; 12 字节两轴都为 `true`。
        assert!(
            Codegen::agg_store_is_whole_copy(&agg_n(3)) && !Codegen::value_is_whole_copy(&agg_n(3)),
            "宽度轴与 ABI 轴必须能单独为真 (3 字节是本站主症状)"
        );
        assert!(
            !Codegen::value_is_whole_copy(&agg_n(8))
                && !Codegen::agg_store_is_whole_copy(&agg_n(8))
        );
        assert!(
            Codegen::value_is_whole_copy(&agg_n(12))
                && Codegen::agg_store_is_whole_copy(&agg_n(12))
        );

        // 联合体 / 数组同样在宽度轴上。
        let u3 = Type::Union("U3".into(), Arc::new(vec![field("v", char_array(3), 0)]), 1, false, false);
        assert!(Codegen::agg_store_is_whole_copy(&u3), "Union 尺寸 3 必须整体拷贝");
        assert!(
            Codegen::agg_store_is_whole_copy(&char_array(3)),
            "Array 尺寸 3 必须整体拷贝 (队集含 Array)"
        );
        assert!(!Codegen::agg_store_is_whole_copy(&char_array(8)), "Array 尺寸 8 宽度可表达");

        // VLA: `size()` 退化为 8 (看起来宽度可表达), 靠 `has_vla()` 分支拦下。
        let vla = Type::Array(
            Box::new(QualType::new(Type::Char)),
            ArraySize::Var(Box::new(id("n", Type::Int))),
        );
        assert_eq!(vla.size(), 8, "前置事实: VLA 的静态 size() 退化 8");
        assert!(Codegen::agg_store_is_whole_copy(&vla), "VLA 尺寸是运行时值, 定宽阶梯无法表达");

        // Vector 刻意不在宽度队集里 (会被改向 `rep movsb` 按地址读源)。
        let v16 = Type::Vector(Box::new(QualType::new(Type::Int)), 4);
        assert_eq!(v16.size(), 16);
        assert!(!Codegen::agg_store_is_whole_copy(&v16), "Vector 不在此轴上 (走自己的物化路径)");
        assert!(Codegen::is_aggregate_shape(&v16), "前置事实: Vector 仍是聚合形态");

        for t in [
            Type::Int,
            Type::Ptr(Box::new(QualType::new(Type::Char))),
            Type::LongDouble,
        ] {
            assert!(!Codegen::agg_store_is_whole_copy(&t), "非聚合形态不进本轴");
        }
    }

    /// D136 单一真源护栏 (总分发 = 三轴之**并**): 各站点问的唯一入口。
    /// 任一分量被中和就回到取证过的判据分叉:
    ///   • 撤宽度轴 → 尺寸 ∈ {3,5,6,7} 回到恒 8 字节的越界写;
    ///   • 撤 ABI 轴 → >8 与 Vector 不再整体拷贝 (Vector 唯一在此出现的方式);
    ///   • 撤 `CompoundLit` 条款 → `a[0] = (struct Q4){1,2};` 把地址字节当数据写。
    /// `CompoundLit` 条款还必须被形状门拦住 (标量 RHS 不该被改向拷贝臂)。
    /// f11 起 RHS 由本判据**自己剥 no-op `Cast`** (旧签名收 bool, 站点口径分叉到
    /// 四臂不剥 / 一臂剥, 实测 `(struct Q4)(struct Q4){..}` 静默错值), 故这里喂的是
    /// 表达式而不是 bool, 并额外钉一枚「剥壳形与裸形同答案」的分叉护栏。
    #[test]
    fn d136_agg_assign_is_whole_copy_is_union_of_three_axes() {
        // 宽度轴单独生效 (RHS 不是复合字面量)
        let non_cl = id("rhs", Type::Int);
        assert!(Codegen::agg_assign_is_whole_copy(&agg_n(3), &non_cl), "宽度轴: 尺寸 3");
        assert!(
            !Codegen::agg_assign_is_whole_copy(&agg_n(4), &non_cl),
            "两轴皆可表达时不进拷贝臂"
        );
        // ABI 轴单独生效 (尺寸 8 的两半… 无; 用 12/16 与 Vector)
        assert!(
            Codegen::agg_assign_is_whole_copy(&agg_n(12), &non_cl),
            "ABI 轴: >8 装不进寄存器"
        );
        assert!(
            Codegen::agg_assign_is_whole_copy(
                &Type::Vector(Box::new(QualType::new(Type::Int)), 4),
                &non_cl
            ),
            "Vector 只能经 ABI 轴进本分发"
        );
        assert!(
            !Codegen::agg_assign_is_whole_copy(
                &Type::Vector(Box::new(QualType::new(Type::Int)), 2),
                &non_cl
            ),
            "8 字节向量宽度与 ABI 都可表达, 不进拷贝臂"
        );
        // 复合字面量轴: 与尺寸无关 (地址交付), 但必须是聚合形状
        for n in [1usize, 2, 4, 8] {
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &lit(agg_n(n))),
                "尺寸 {n} 的 CompoundLit 交地址, 不得按标量读"
            );
        }
        assert!(
            !Codegen::agg_assign_is_whole_copy(&Type::Int, &lit(Type::Int)),
            "标量 RHS 即使来自花括号也不得进拷贝臂 (形状门)"
        );
        assert!(
            !Codegen::agg_assign_is_whole_copy(
                &Type::Ptr(Box::new(QualType::new(Type::Char))),
                &non_cl
            ),
            "指针赋值不是聚合分发"
        );
        // VLA 经宽度轴 (has_vla) 进入
        assert!(
            Codegen::agg_assign_is_whole_copy(
                &Type::Array(
                    Box::new(QualType::new(Type::Char)),
                    ArraySize::Var(Box::new(id("n", Type::Int)))
                ),
                &non_cl
            ),
            "VLA 必须走整体拷贝"
        );
    }

    /// D136 单一真源护栏 (f11, CL 轴的剥壳口径): 本判据的 CL 分量**只看剥掉 no-op
    /// `Cast` 后的形态**, 且这一件事不得再回到调用点手里 —— 钉住被实测证否过的分叉:
    /// 尺寸 ∈ {1,2,4,8} (宽度轴与 ABI 轴都为假, 完全靠 CL 条款路由) 的聚合,
    /// `x = (struct T){..}` 与 `x = (struct T)(struct T){..}` 必须同答案。
    /// 旧签名收 `bool` 时五个活站点里只有 Member 臂传剥壳后的值, 其余四臂传未剥壳的
    /// 值 ⇒ 同一条真源在四个站点上被问成「不必整块拷贝」, 实测交出临时槽地址字节
    /// (rc=0 的静默错值)。尺寸 3 在旧态也不红 —— 它被宽度轴兜住, 故这里把
    /// 「宽度轴为真的尺寸」与「只靠 CL 条款的尺寸」分开钉。
    #[test]
    fn d136_agg_assign_is_whole_copy_cl_axis_strips_noop_cast_itself() {
        for n in [1usize, 2, 4, 8] {
            let bare = lit(agg_n(n));
            let wrapped = cast_noop(agg_n(n), lit(agg_n(n)));
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &bare),
                "前置事实: 裸复合字面量在尺寸 {n} 上靠 CL 条款进拷贝臂"
            );
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &wrapped),
                "尺寸 {n} 的同型 Cast 包复合字面量必须与裸形同答案 (剥壳在真源内)"
            );
        }
        // 尺寸 3: 宽度轴已为真, 剥不剥壳都红 —— 这里只钉「不因包装而掉出拷贝臂」
        assert!(
            Codegen::agg_assign_is_whole_copy(&agg_n(3), &cast_noop(agg_n(3), lit(agg_n(3)))),
            "尺寸 3 的包装形仍进拷贝臂"
        );
        // 非 Cast 的包装 (真类型转换) 不剥: 尺寸轴按目标类型回答
        assert!(
            !Codegen::agg_assign_is_whole_copy(&Type::Int, &cast_noop(Type::Int, lit(Type::Int))),
            "标量目标即使 RHS 是复合字面量也不进聚合拷贝臂 (形状门优先)"
        );
    }

    /// D136 单一真源护栏 (取源交付形态): `gen_agg_src_addr` 靠它决定 rax 是
    /// **缓冲地址**还是**数据**。钉三件事:
    ///   • `CompoundLit` 条款**与尺寸无关**且**剥 no-op `Cast`** —— 这是本判据相对
    ///     `rvalue_is_buffer_addr` 唯一的补充分量, 3 字节复合字面量在后者的
    ///     `value_is_whole_copy` 门槛下会被判成「数据」而读到指针字节;
    ///   • `Assign` / `StmtExpr` 不额外放行 (它们由 `emit_agg_assign_value` 的
    ///     >8/≤8 轴决定), 只在 >8 时经 `rvalue_is_buffer_addr` 为真;
    ///   • `Call` 只在真正内存返回 (sret) 时交地址, 12 字节两半返回交数据;
    ///   • 具名 lvalue 形态恒 `false` —— 它由 `gen_lvalue_addr` 通道回答, 不走这里。
    #[test]
    fn d136_agg_src_is_buffer_addr_compound_lit_clause_and_stripping() {
        // CompoundLit 条款 (尺寸无关) + 与 rvalue_is_buffer_addr 的差异点
        assert!(
            !Codegen::rvalue_is_buffer_addr(&lit(agg_n(3))),
            "前置事实: 原轴在 3 字节复合字面量上判成数据 (故需补条款)"
        );
        assert!(Codegen::agg_src_is_buffer_addr(&lit(agg_n(3))), "复合字面量恒交缓冲地址");
        assert!(
            Codegen::agg_src_is_buffer_addr(&cast_noop(agg_n(3), lit(agg_n(3)))),
            "no-op Cast 包复合字面量剥壳后仍交地址"
        );
        assert!(Codegen::agg_src_is_buffer_addr(&lit(agg_n(12))), ">8 复合字面量同样交地址");

        // Call: 只有真内存返回才是地址
        assert!(
            !Codegen::agg_src_is_buffer_addr(&call(agg_n(12))),
            "12 字节两半返回的 rax 是数据"
        );
        assert!(Codegen::needs_memory_return(&agg_n(24)), "前置事实: 24 字节聚合只能内存返回");
        assert!(Codegen::agg_src_is_buffer_addr(&call(agg_n(24))), "sret 返回交缓冲地址");

        // Assign / StmtExpr: 刻意不额外放行, 只在 >8 (原轴) 为真
        assert!(
            !Codegen::agg_src_is_buffer_addr(&assign(agg_n(3))),
            "≤8 赋值表达式的交付是数据 (由 emit_agg_assign_value 定轴)"
        );
        assert!(Codegen::agg_src_is_buffer_addr(&assign(agg_n(12))), ">8 赋值表达式交目标地址");
        // 合并后 StmtExpr 一律按聚合对象交地址（§5.15：块值物化在临时槽，
        // 与尺寸无关）；旧「≤8 交数据」的读法已不成立。
        assert!(Codegen::agg_src_is_buffer_addr(&stmt_expr(agg_n(3))), "语句表达式交块值地址");
        assert!(Codegen::agg_src_is_buffer_addr(&stmt_expr(agg_n(12))), ">8 语句表达式交地址");

        // lvalue 形态不进 rvalue 通道
        assert!(
            !Codegen::agg_src_is_buffer_addr(&id("loc", agg_n(3))),
            "lvalue 由 gen_lvalue_addr 回答"
        );
        assert!(
            !Codegen::agg_src_is_buffer_addr(&id("loc", agg_n(12))),
            "lvalue 由 gen_lvalue_addr 回答"
        );
    }

    /// D154 单一真源护栏 (**声明初始化端**的消费): `stmt.rs` 的 `gen_block_item` 历史上
    /// 为「块作用域变量的声明初始化」自写了一条尺寸阈值判形
    /// `matches!(Struct|Union|Array(Const)|Atomic) && ty.size() > 8`, **完全没有**复合
    /// 字面量条款 (函数体顶层那条路径有 `needs_compound_copy` 但不剥壳)。它与真源的
    /// 差集恰好落在「尺寸 <=8 的聚合 × CL 源」这一族上, 而这一族正是实测 52 条红的形
    /// (复合字面量按地址交付, 落回标量 store 便把临时槽的栈地址字节当数据存进变量,
    /// ccrc=0 且 0 警告)。本单测把该差集钉成等式, 使「谁再把尺寸阈值内联回站点」在
    /// 纯函数层就翻红:
    ///   • n ∈ {1,2,4,8} + CL: 真源 `true` / 旧阈值 `false`  ← 完全靠 CL 条款路由的分叉
    ///   • 上述形的同型 Cast 包装: 与裸形同答案 ← 站点无从再写一份剥壳口径
    ///   • n ∈ {1,2,4,8} + **Ident 具名左值**: 两边同 `false`  ← 标量拷贝不得被改向拷贝臂
    ///   • n ∈ {3,5,6,7}: 宽度轴使真源恒 `true` / 旧阈值 `false` —— 其中 **CL 源**与
    ///     **成员访问源** (`hs.m` / `p->m`) 在端到端上都有牙 (实测交出栈残值, 修法后与 gcc
    ///     逐字相同, 见夹具 ⑪ 组), 而 **Ident 源**实测不产生错值 (前件与 gcc 逐字节相同),
    ///     故本站对 Ident 源只钉「路由由真源回答」, 不宣称修好了声明端的任何越界写
    ///   • n = 12/16/24: 两边同 `true`  ← >8 侧不得被扰动
    #[test]
    fn d154_block_decl_size_threshold_diverges_from_source_only_on_compound_lit() {
        // 本站点已被替换掉的判形: 原样留在测试里作对照, 不进生产代码
        let legacy_site_predicate = |ty: &Type| {
            matches!(
                ty,
                Type::Struct(_, _, _, _, _)
                    | Type::Union(_, _, _, _, _)
                    | Type::Array(_, ArraySize::Const(_))
                    | Type::Atomic(_)
            ) && ty.size() > 8
        };
        // 完全靠 CL 条款路由的尺寸 (宽度轴与 ABI 轴都为假)
        for n in [1usize, 2, 4, 8] {
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &lit(agg_n(n))),
                "尺寸 {n} 的复合字面量初始化必须整块拷贝 (地址交付)"
            );
            assert!(
                !legacy_site_predicate(&agg_n(n)),
                "前置事实: 旧尺寸阈值在尺寸 {n} 上判假, 故声明端落回标量 store 交地址字节"
            );
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &cast_noop(agg_n(n), lit(agg_n(n)))),
                "尺寸 {n} 的同型 Cast 包复合字面量在声明端也必须进拷贝臂"
            );
            assert!(
                !Codegen::agg_assign_is_whole_copy(&agg_n(n), &id("src", agg_n(n))),
                "尺寸 {n} 的 Ident 源不属本站分叉族 (两边同假)"
            );
        }
        // 奇尺寸: 宽度轴与 CL 轴在此重叠 —— CL 源与成员访问源有端到端牙, Ident 源没有
        // (成员访问源的牙在夹具 ⑪ 组, 纯函数层只钉路由归属)
        for n in [3usize, 5, 6, 7] {
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &lit(agg_n(n))),
                "尺寸 {n} 的复合字面量初始化进拷贝臂"
            );
            assert!(
                !legacy_site_predicate(&agg_n(n)),
                "前置事实: 旧尺寸阈值在奇尺寸 {n} 上也判假 (宽度轴在声明端同样漏接)"
            );
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &id("src", agg_n(n))),
                "尺寸 {n} 的 Ident 源由宽度轴进拷贝臂 (实测仅 Ident 源修前不红, 无端到端牙)"
            );
        }
        for n in [12usize, 16, 24] {
            assert!(
                Codegen::agg_assign_is_whole_copy(&agg_n(n), &lit(agg_n(n)))
                    && legacy_site_predicate(&agg_n(n)),
                "尺寸 {n} (>8) 两边同真: 本站没有扰动既有整块拷贝侧"
            );
        }
    }
}
