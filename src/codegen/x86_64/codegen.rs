// src/codegen/x86_64/codegen.rs - x86_64 Codegen 结构体定义

use crate::ast::{AddrSpace, Decl, Designator, Expr, Field, Program, Type};
use crate::codegen::shared::elf;
use crate::codegen::shared::elf::{ComdatGroup, ElfRela, ElfSection, ElfSym, ExtraRelaSection};
use crate::codegen::x86_64::elf::attr_diag::AttrDiagFn;
use crate::codegen::x86_64::elf::init_list::InitSlot;
use crate::codegen::x86_64::ifunc;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::mem::global;
use crate::codegen::x86_64::FuncDecl;
use crate::const_eval;
use crate::diagnostics::Diagnostic;
use crate::preproc::LineSpan;
use crate::static_locals::StaticLocalMap;
use crate::target::Target;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 待外置的冷分支。发射器是单遍直写，所以下沉一条冷边只能「先记下，
/// 到函数尾再发」——但 `break`/`continue` 要靠发射现场的目标栈才能解对，所以必须连同
/// 三个栈一起快照，而不是到 flush 时再用当前值。
///
/// `join` = 冷块跑完要回到的汇合标签；`None` = 体 自己以 return 结束（此时不再发 jmp）。
pub(crate) struct ColdArm {
    pub entry: String,
    pub body: crate::ast::Stmt,
    pub join: Option<String>,
    pub loop_continue: Option<String>,
    pub loop_break: Option<String>,
    pub break_targets: Vec<(String, bool)>,
}

/// x86_64 代码生成器主结构体
///
/// 包含代码生成过程中的所有状态信息，包括：
/// - 生成的机器码 (code) 和数据段 (data_section, rodata)
/// - ELF 符号表和重定位信息
/// - 当前函数上下文和局部变量映射
/// - TLS、嵌套函数、优化等特殊功能支持
pub struct Codegen {
    pub code: Vec<u8>,
    pub entry: u64,
    pub target: Target,
    pub labels: HashMap<String, u64>,
    pub current_asm_line: usize,
    pub current_asm_src_line: u32,
    /// 正在发射的那条内联汇编行**替换完操作数之后的原文**。
    /// 只给报障用（`DCC_ASM_TRACE`）：编码器的拒收消息里只有操作数形态，
    /// 没有锚回源码的线索时只能靠猜测（`%gs:` 前缀 / `%c` 立即数 / 无基址符号……）。
    pub current_asm_text: String,
    pub diagnostics: Vec<Diagnostic>,
    /// 预处理输出行号 → 源文件位置的映射 (诊断定位用)
    pub line_map: std::sync::Arc<[LineSpan]>,
    pub pending: Vec<PendingJump>,
    pub next_label: u32,
    pub var_map: HashMap<crate::symbol::Sym, (i64, Type)>,
    pub loop_continue: Option<String>,
    pub loop_break: Option<String>,
    /// break 跳转目标栈：(标签，是否在 switch 内需先弹出 switch 值).
    /// switch 压入 (l_break, true), 循环压入 (le, false); break 语句
    /// 总是跳到栈顶目标 (最近封闭的 switch / 循环).
    pub break_targets: Vec<(String, bool)>,
    /// 冷格外置队列（`DCC_COLD_OUTLINE=1` 才写入；默认空 ⇒ 产物逐字节不变）。
    /// `pub(crate)`：`ColdArm` 是 crate 内类型，挂在 `pub` 字段上会触发
    /// private_interfaces（向外暴露一个外部拿不到的类型）。
    pub(crate) cold_arms: Vec<ColdArm>,
    /// 本函数被指纹合并掉的外置块数（不进产物字节）。
    ///
    /// 为什么单独计数而不从「函数变小了」倒推：一个变小的函数可能同时吃了外置与合并，
    /// 也可能只是nop 填充重排；合并次数是唯一能回答「到底有多少对冷尾真的全等」的读数。
    pub(crate) cold_merged: u64,
    // .rodata: 字符串池 + 待修补引用
    pub rodata: Vec<u8>,
    pub string_pool: HashMap<Vec<u8>, u64>, // data -> offset in rodata
    pub string_refs: Vec<(u64, Vec<u8>)>,   // (code_pos, data)
    pub float_refs: Vec<(u64, u64)>,        // (code_pos, rodata_offset) - SSE 浮点字面量引用
    pub x87_float_refs: Vec<(u64, u64)>,    // (code_pos, rodata_offset) - x87 fld RIP-relative 引用
    /// -fbounds-check ubsan 诊断数据：LEA rdi, [rip+disp32] 的 code_pos 与
    /// OutOfBoundsData 偏移。ET_EXEC: 偏移在 rodata, resolve() 修补 disp32;
    /// ET_REL: 偏移在 .data, compile_rel 生成 PC32 重定位 (.data 节符号)。
    pub ubsan_lea_refs: Vec<(u64, u64)>,
    /// -fbounds-check ubsan 诊断数据：OutofBoundsData 内绝对指针槽
    /// (data_off, field_off, target_rodata_off), 目标均为 rodata 内
    /// TypeDescriptor / 文件名字符串。ET_EXEC: resolve() 补绝对地址;
    /// ET_REL: 生成 R_X86_64_64 重定位 (.rodata 节符号)。
    pub ubsan_ptr_refs: Vec<(u64, u64, u64)>,
    // 全局变量 (通过 lookup_global_info / lookup_global_by_key 受控访问)
    pub globals_raw: std::sync::Arc<HashMap<String, GlobalVar>>,
    /// 符号 → 段地址空间（`__seg_fs` / `__seg_gs` 加在**对象本体**上）。
    ///
    /// 存在理由：对象本体的段不属于任何一个表达式的类型（它是**符号**的属性），
    /// 而访存发射点是 `emit_global_addr/load/store` 这一族中央入口（66 个调用点）。
    /// 把「哪个符号属于哪个段」记成一张表，前缀就只需要在那三个入口贴一次 ——
    /// 若在调用点各贴各的，就是项目规范禁止的分阶段缺口。
    ///
    /// 与 pointee 一侧的段限定（`int __seg_gs *p`）是两条独立的轴：那条走类型系统
    /// `QualType::addr_space`（见 `abi::tyclass::ptr_seg_prefix`），这张表只管符号本体。
    pub global_seg: std::sync::Arc<HashMap<String, AddrSpace>>,
    /// 局部**槽** → 该槽里的指针值所指向对象所在的段（`%gs`=0x65 / `%fs`=0x64）。
    ///
    /// 为什么必须有它（`-O2` 才出现的形，判据
    /// `seg_qualifier_on_object_body_emits_segment_prefixes` 两档都跑）：`-O2` 的 SSA
    /// 降把「对象本体带段限定的全局」的访问拆成两条语句 `t = &gv; *t = v;`（真源见
    /// `src/ssa/build.rs` 的 `named_addr_operand`），而 `AddrOf` 造出的指针类型是就地新建的
    /// `Ptr(QualType::new(obj_ty))`，**不带地址空间** —— `ptr_seg_prefix` 那条轴到这里
    /// 必然为空。段信息只能在 codegen 侧按赋值流补回来：登记只发生在
    /// 「左值是单个标识符」的赋值点（一处），查询只发生在
    /// `abi::tyclass::seg_prefix_of_base`（一处）。
    ///
    /// 保守方向：任何其它赋值都会清除该槽的登记（宁可漏发也不误发）。
    ///
    /// **不进并行快照**：它是「一个函数体内推导出来的」逐函数状态，在
    /// `compile_func` 入口清空、只由本函数体的赋值语句重新登记；并行 worker 里
    /// 新造的 `Codegen` 从空表开始，与串行路径得到同一结果（快照反而会引入
    /// 「跳函数残留」这条不一致）。
    pub local_addr_seg: HashMap<String, u8>,
    // CompoundLit 去重缓存：同一 AST 节点只物化一次
    // key = (节点地址, 对象字节数), value = (anon_name, rodata_offset)
    //
    // 键**不能**用 `format!("{:?}", Expr)` 序列化内容：内核结构体经指针互相
    // 引用，`Type` 的派生 Debug 会展开字段形成爆炸（etnaviv_perfmon.c 的 6 项
    // 复合字面量单个键就要 >2.75GB，被 OOM killer 杀）。节点地址在一次 TU
    // 编译内唯一且稳定，去重语义（同节点重复到访）完全满足。
    pub compound_lit_cache: HashMap<(usize, usize), (String, u64)>,
    /// 本函数帧布局的**解算结果**。
    ///
    /// 搬迁前这里同时有 `frame_size` / `vec_temp_off` 两个裸字段，与各消费者现场
    /// 推算的算式构成「同一个帧坐标有多个理解」（实测 42 处 `-self.frame_size + 8`、
    /// 10 处 `48 + temp_slots*8`）。现在帧里**解算后不再变**的坐标只有本表这一个出处；
    /// 而 `sret_region_base` / `var_map_total_slots` / `sret_watermark` 仍是 Codegen 字段，
    /// 因为它们是**生成期会往下压的游标**，不是布局读数。
    ///
    /// 初值取 `unresolved()`：它等于「旧公式喂旧零镜像」的结果，所以下游即使在
    /// 解算之前读帧底坐标（串行/并行首函数、`naked` 早返）也与搬迁前逐字相同。
    pub frame_layout: crate::codegen::x86_64::abi::layout::LayoutMap,
    pub expr_depth: u32, // 当前表达式嵌套深度 (用于帧临时槽分配)
    /// 晚分配站点的**发射序**计数（见 `Codegen::next_late_site`）。
    /// 逐函数复位（与 `expr_depth` 同处）。
    pub late_site_seq: u32,
    /// 规划期为「发射期才会冒出来的帧内对象」预扣的槽数上界。
    /// 由 `plan_late_slot_budget()` 一次写下，逐函数复位。
    pub late_slot_budget: i64,
    /// 本函数出现过的最大向量字节数（向量临时槽带的尺寸输入，单源于
    /// `abi::layout::vec_band_reserve`）。与 `late_slot_budget` 同一趟规划写下，逐函数复位。
    pub max_vec_bytes: usize,
    /// 本函数是否需要帧底那条 complex / 聚合 rvalue 物化带（尺寸单源于
    /// `abi::layout::cx_band_reserve`，判据来源见 `LateNeed::needs_cx_band`）。
    /// 与 `max_vec_bytes` 同一趟规划写下，逐函数复位。
    pub needs_cx_band: bool,
    /// 本函数出现过的最宽复数/虚数字节数（`cx_band_reserve` 的定尺输入，
    /// 判据来源见 `LateNeed::max_cx_bytes`）。与 `max_vec_bytes` 同一趟规划写下。
    pub max_cx_bytes: usize,
    /// 本函数里嵌套最深的位域 RMW 链层数（BF RMW 带的尺寸输入，单源于
    /// `abi::layout::bf_rmw_band_reserve`）。与 `max_vec_bytes` 同一趟规划写下。
    pub bf_rmw_max_depth: usize,
    /// 帧槽 CSE 缓存：在基本块内，从同一帧槽装载后的后续装载直接复用寄存器，
    /// 避免重复 `mov disp(%r13), %reg`。键是帧槽偏移，值是已缓存的寄存器号。
    /// 该缓冲在 `emit` 入口处被清零，保证跨块不泄漏。
    pub frame_slot_cache: HashMap<i32, u8>,
    /// `__builtin_shuffle` / `__builtin_shufflevector` 的**站点嵌套层号**（0 起）。
    /// 内层站点在外层实参物化期间跑，两边的拼接镜像/掩码/结果必须各用自己的
    /// 槽；层号乘上每站槽数从向量带尾部往下定位（实参表达式自己的 binop 嵌套从带
    /// 顶往下长，两个方向不相遇，除非带整体溢出——那是本后端已有的限度）。
    /// 与 `late_site_seq` 同口径逐函数复位。
    pub vec_perm_level: usize,
    /// 发射期**实际**新增的槽数（只统计 `frame_planned` 之后的新名字 `register_var`）。
    /// 它与 `late_slot_budget` 的差就是静态扫描的余量；超出即 `E1133`。
    pub late_slot_used: i64,
    /// 晚分配带的**字节游标**：带顶往下已吃了多少。它取代了
    /// 「晚分配挤在变量区水位里 + `min_used` 夹逼」那套现场让步，逐函数复位。
    pub late_var_cursor: i64,
    /// 本函数的帧规划是否已经走完（`plan_late_slot_budget()` 的最后一件事）。
    /// 只有在此之后的 `register_var` 新名字才算「晚分配」，才进 `late_slot_used`。
    pub frame_planned: bool,
    /// `DCC_FRAME_SKIP_HOMED` 打开时，本函数里**已有寄存器家**（`VarDecl::home == Reg`）
    /// 名字集合。`ScopedVarAlloc` 不给它们留槽，`plan_late_slot_budget` 末尾的
    /// `collect_free_idents` → `register_var` 补登记也必须跳过它们 —— 否则那一步
    /// 会把刚省下的槽原样捡回来（实测 `decay_load`：peak=1，帧里仍是 8 槽）。
    /// 逐函数复位；关闭该开关时恒为空。
    pub reg_homed_names: std::collections::HashSet<String>,
    /// 本函数**体内声明过**的局部名（含形参、含块作用域声明，不含 static local /
    /// 纯 `extern` 声明）。
    ///
    /// 为什么不能只靠 `var_map` 判「是不是局部」：`DCC_FRAME_SKIP_HOMED` 打开时
    /// 有寄存器家的局部**不占帧槽**，`var_map` 里就没有这个名字；而 `is_global_not_local`
    /// 只看 `var_map`，于是「局部遮蔽了同名文件作用域符号」的写法（内核
    /// `kernel/power/main.c` 的 `char *last_failed_dev = NULL;` 遮蔽后面的
    /// `static struct kobj_attribute last_failed_dev`）会被判成全局，赋值直接写进全局
    /// 对象 —— 实测把 56B 的 `struct kobj_attribute` 当标量存（现在由
    /// `emit_global_store` 的 fail-closed 断言拦下）。C11 6.2.1p4 里块作用域声明
    /// 遮蔽外层名字，与「有没有帧槽」无关，所以判据另存成这张集合。
    /// 逐函数复位（`plan_late_slot_budget`）。
    pub local_scope_names: std::collections::HashSet<String>,
    /// 最近一次「求值到基址」留下的**持有记录**：`Some(号)` 意思是「那个号里现在就是刚
    /// 求出来的值」。
    ///
    /// 为什么它可以被信任：失效点只有一个 —— `Codegen::emit`，即「又发了一条指令出去」。
    /// 已把函数体内所有绕开 `emit` 的直接追写收进 `emit`（nop 填充、`mov r13,r10`、
    /// 内联 asm 的 `push_code`），所以「发了新指令但记录仍声称有效」这个形状在结构上不成立。
    /// 写入点在 `gen_expr_value` 里、发生在它内部所有发射**之后**，顺序不能反。
    pub eval_holding: Option<crate::location::RegId>,
    /// 发射层窥孔的「上一条已发指令」（见 `instructions.rs::PeepLast`）。
    ///
    /// 只用来削**相邻两条即可证明等价**的 mov（重复 / 64 位往返 / 同槽转发），
    /// 不做活性分析。任何 `emit`（裸字节）、标签定义或函数边界都必须把它清空 ——
    /// 「上一条」一旦跨过控制流汇合点，结论就不再成立。
    pub(crate) peep_last: Option<crate::codegen::x86_64::instructions::PeepLast>,
    /// 「上一条已发指令的**前一条**」：只服务于「`mov base,dst` + 自反装载」
    /// 的两级回撤（见 `instructions.rs::fold_copy_base_into_load`）。失效点与
    /// `peep_last` 完全相同 —— 任何裸字节 / 标签 / 函数边界都会把它一起清空。
    pub(crate) peep_prev: Option<crate::codegen::x86_64::instructions::PeepLast>,
    /// 「最后一条已发字节就是这条无条件跳转」（见 `instructions.rs::TailJmp`）。
    ///
    /// 唯一用途：`label(L)` 到来时若这条跳转的目标正是 `L`，整条削掉 —— 那是
    /// `jmp L; L:` 形状，落空边逐位等价。失效点与 `peep_last` 同一个（`emit_bytes`），
    /// 所以「中间夹了任何字节（含对齐 NOP）」⇒ 记录已清，不会跨过别的指令乱删。
    pub(crate) tail_jmp: Option<crate::codegen::x86_64::instructions::TailJmp>,
    /// 「这条比较的结果只用来决定分支」的**令牌**（分支发射点发出，Binop 臂消费）。
    ///
    /// 是拿走而不是读取：`if (x + (a<b))` 里外层 Add 一进臂就把令牌拿走，内层 `a<b`
    /// 再也看不到它 —— 只有真正直接流向分支的那一次比较才被允许「只留 flags、
    /// 不材料化 0/1」。带返回值的语境（赋值、`!!x`、函数实参）不会发令牌。
    pub(crate) cmp_flags_token: bool,
    /// 「这条表达式的值根本没人要」（`ValueUse::Discarded`）。
    ///
    /// 今天赋值臂末尾总要把结果归约到左值类型（`reduce_assign_value_to_lvalue`），因为
    /// 那条归约同时是「赋值表达式的值」的语义（C11 6.5.16p3）。但归约后的寄存器只有在
    /// 值**真被人读**时才必需：内存左值的 store 本身就按左值宽度截断。语句级表达式
    /// （`i = i + 1;`、`for` 的 step、逗号运算数的左侧）上这一条恒等的
    /// `movslq %eax,%eax` 就是白发的（实测 luaV_execute 里 `movsxd rax,eax` 有 243 条）。
    ///
    /// 与 `cmp_flags_token` 同一条纪律：在 `gen_expr` 入口被**消费**，所以 `f(a = 1)` 里
    /// `a = 1` 的值要交给实参，看到的是 `false`。
    pub(crate) value_is_dead: bool,
    /// 本次 `binop` / `emit_cmp_imm` 调用**可以**把条件码交给 `last_cmp`（由 Binop 臂
    /// 紧贴调用点置位/复位，中间不发射任何指令，所以不会溢出到别的表达式）。
    pub(crate) cmp_flags_granted: bool,
    /// **求值树里正被外层表达式占着的暂存号**（位图，按寄存器号）。
    ///
    /// 为什么需要：`pick_rhs_stage` 只排除「已经被家/钉住的号」与本次的 `dst`，它看不见
    /// 外层表达式**还没用完**的值。于是三层嵌套就会自己吃自己：
    ///
    /// ```text
    /// get_argv(av,i) != (u32)('a' + 3 * i)
    ///   外层 stage = %r8  ← 常量 97 落在 %r8
    ///   内层 dst = %r8, stage = %r9 ← 3*i 落在 %r9
    ///   再内层 dst = %r9, stage = pick(9) = %r8 ← `movsxd i,%r8` 把 97 踩掉
    /// ```
    ///
    /// 以前这条洞被「内层的 `need_save_lhs` 一定把左值溅进帧槽」掩盖着；`rhs_pure`
    /// （右值只写 stage 时不溅）一开就露出来：`nested_subscript_over_pointer_field`
    /// 的 `get_argv(av,i) != 'a'+3*i` 从此恒假。根因在**取号**而不在保存策略，
    /// 所以修在取号这一侧：外层把 `dst`/`stage` 记进来，深层取号必须绕开它们。
    ///
    /// 纪律与 `cmp_flags_granted` 相同：由 Binop 臂在 `gen_expr_decay(r, stage)` 前后
    /// 存取（保存/恢复旧值，天然支持嵌套）。
    pub(crate) stage_reserved: u16,
    /// 「上一条指令就是 cmp/test，且没人动过 flags」的条件码。
    ///
    /// 生命周期与 `peep_last` 同一条纪律：任何一次 `emit`（含 push/pop、裸字节）与任何
    /// 标签定义都把它清空 —— 标签是控制流汇合点，从别处跳进来时 flags 是另一条边上的。
    /// 写入只发生在比较臂发完 cmp 之后（顺序不能反，否则自己把自己清掉）。
    pub(crate) last_cmp: Option<crate::codegen::x86_64::opcode::CondCode>,
    /// **块内**机器级等价的当前状态（见 `blockopt`）。
    ///
    /// 与 `peep_last` 同一条纪律：`label()` / 裸字节 `emit()` / 函数边界都整体清空。
    /// 它只记录「本块内可证明的等价」，任何认不得的形态一律全杀。
    pub(crate) block_state: crate::codegen::x86_64::blockopt::BlockState,
    /// L1 预演/重放的重入深度。0 = 顶层函数，1 = 正在预演或正在重放。
    pub(crate) l1_depth: u8,
    /// 本函数（含嵌套体）在预演产物里**从未被读过**的帧槽字节区间。
    /// 重放时落入这些区间的纯存储不再发字节；槽事实仍按原样记账，保证后续
    /// 前递/窥孔看到的指令流与预演逐条一致。
    pub(crate) l1_dead_ranges: Vec<(i64, i64)>,
    /// 本函数被 L1 删掉的存储条数（调试读数，不进产物）。
    pub(crate) l1_dropped: u64,
    /// 串行发射下复用的预演 Codegen。逐函数重建会把 `string_pool`/`rodata`/
    /// 全局符号表整份复制一遍，sqlite 上实测把编译时间从 9 s 拉到 120 s；
    /// 复用一个实例后只多付一遍函数体发射的钱。
    pub(crate) l1_dry: Option<Box<crate::codegen::x86_64::Codegen>>,
    /// 本函数内 `emit_insn` 的调用序号（含未落地的调用）。重放按这个序号查表，
    /// 不按 pc：L1 删掉的上一条存储会让后续 pc 全部前移。
    pub(crate) l1_ordinal: usize,
    /// 预演实例上收集的 (调用序号, 最终指令)，只用于建跨块前递表。
    pub(crate) l1_trace: Vec<(usize, crate::codegen::x86_64::insn::Insn)>,
    /// 重放时的跨块前递表：调用序号 -> (预演里的原指令, 替换后的寄存器搬运)。
    pub(crate) l1_forward: std::collections::HashMap<
        usize,
        (crate::codegen::x86_64::insn::Insn, crate::codegen::x86_64::insn::Insn),
    >,
    /// L1 指令级消除集合（`emit_insn` 调用序号）：单使用 `lea` 地址临时量、
    /// 以及消费者是窄存且目的号之后不再被读的 `movslq`。重放时跳过这些指令的
    /// 字节，但照常记账窥孔/块内事实，保证后续规则看到同一条指令流。
    pub(crate) l1_lea_drop: std::collections::HashSet<usize>,
    /// P3 movslq 消除集合。与 `l1_lea_drop` 分开存:产物遍的 ordinal 因
    /// `l1_forward` 未作用于预演而与预演漂移,重放时必须按指令形态二次确认,
    /// 否则会误删同序号的无关指令(实测踩中 `movl $0,(%rax)` 造成坏库)。
    pub(crate) l1_movslq_drop: std::collections::HashSet<usize>,
    pub(crate) l1_mem_replace: std::collections::HashMap<usize, crate::codegen::x86_64::insn::Insn>,
    /// 预演实例置 true，收集 `l1_trace`；产物实例保持 false。
    pub(crate) l1_collect: bool,
    /// 本函数里 **volatile / 段限定** 局部对象的帧偏移（8 字节槽粒度）。
    ///
    /// `var_map` 只存 `Type`（限定符在 `QualType` 上），所以「这个槽能不能被转发」
    /// 这条事实必须在声明处单独记一笔。逐函数清空；块内优化对它只读。
    pub(crate) volatile_frames: HashSet<i64>,
    /// **本函数的控制流护栏**（清槽四条件与家绑定的护栏必须同源）。
    ///
    /// 与 `volatile_frames` 的分工：那张表是**偏移粒度**的屏障（哪些槽永不被事实穿过），
    /// 本字段是**函数粒度**的结论（帧槽事实能不能活过一次 `call`、区域家能不能开工）。
    /// 两者都必须逐函数重算；泄漏到下一个函数就是拿别人的控制流形状给本帧开绿灯。
    /// 算式在 `crate::frame_guard`，本模块不写第二份判据。
    pub(crate) frame_guard: crate::frame_guard::FrameGuard,
    /// 本函数有自标（`goto *p` / `asm goto`）或有内联 asm ⇒ 整个函数的标签汇合放宽都关掉：
    /// 间接跳转的落点在运行时才知道，而 `%l0` 形式与 asm 文本里的 `jmp` 都是本模块
    /// 数不到的边；单遍发射无法证明「L 只有一个前驱」。
    pub(crate) a2_no_inherit: bool,
    /// 每个标签在 AST 里被多少条跳转指着（先验真源：`frame_guard::jump_edges`）。
    ///
    /// 多前驱取交拿它答「到 `label(L)` 为止，本 pass 是否已经把 L 的
    /// 前驱**看全**」：只数到已经发出的跳转，所以要与 AST 给的应发条数比。两者相等才
    /// 说明剩下的都是落空边；不等（少 = 有回边或死代码里的边、多 = 发射器拆了条）一律
    /// 退回整体清。
    pub(crate) a2_incoming: HashMap<crate::symbol::Sym, u32>,
    /// 每个标签已经收了多少条前驱边（`jmp_rel32` 发射时累加）。
    pub(crate) a2_seen: HashMap<String, u32>,
    /// 某个标签的已知前驱出口事实**交集**。逐边在 `a2_contribute` 里取交，
    /// `label()` 只把它并进当前状态。
    pub(crate) a2_snap: HashMap<String, crate::codegen::x86_64::blockopt::BlockState>,
    /// **区内家状态**。
    ///
    /// 逐函数重建：`RegionState` 里每一张表都是本帧坐标（槽位移）或本函数集合
    /// （heat/blacklisted），泄漏到下一个函数就是拿别人的槽号当自己的家——那是直接错值。
    pub(crate) region: crate::codegen::x86_64::region::RegionState,
    /// 一段 PC 区间上的位置（loclist 生产点）。
    ///
    /// 今天只有一种生产者：延伸池（caller-saved）家在 call 序列里被存进保存槽、回来时
    /// 再装载 —— 那段区间里真值在槽里而不在号里，而单 `DW_AT_location` 只能说一个位置
    /// （说号就是让调试器在函数调用期间读一个callee 己破坏的寄存器）。
    /// `(变量名, begin_pc, end_pc, 位置)`，按名交给 `collect_debug_var_facts`。
    pub debug_loc_windows: Vec<(String, u64, u64, crate::location::Location)>,
    /// 本函数里「地址被取走过的」局部/形参占的帧偏移（8 字节槽粒度，槽级屏障）。
    ///
    /// 与 `volatile_frames` 同一形态、不同含义：那张表上的槽「永不可被事实穿过」（volatile
    /// 每一次访问都是可观察事件）；本表上的槽「不可活过一次 call、不可把存出推迟到区尾」
    /// （callee 拿着逃逸出去的指针可以写它，而那份写不在事实表的视野里）。
    /// 同一个偏移可能在两张表上，取并集就是对的。
    pub(crate) escaped_frames: HashSet<i64>,
    /// 尾部悬空的 legacy 前缀字节数（段前缀 0x64/0x65/… 与 0x66/0x67 那一族）。
    ///
    /// 为什么要记它：段前缀是以「单独一笔 `emit_insn`」发的（`emit_global_seg` 与
    /// `lvalue_seg_prefix` 那几处都是这个形状），字节流里因此会出现一段「前缀已落、
    /// 被它修饰的那条还没落」的间隙。任何在本条之前插入字节的变换插进这个间隙，前缀就
    /// 贴到了插入的那条上：实测就是 `percpu_offset.c` / `seg_object_body.c` 的 SIGILL ——
    /// 插入的存出吃了 `%gs:`，真正的访问丢了前缀，指令流从中间错位。
    ///
    /// 区内家已经改成零插入，不再需要绕这段间隙；本字段留下来是因为它是
    /// 「不得在发射入口插字节」那条约束的**证据**（用例：`region_home_is_gated_off_and_live_when_on`）。
    #[allow(dead_code)]
    pub(crate) dangling_prefix: usize,
    /// 本函数里「帧槽读写不得被等价事实穿过」的局部变量名 → 占用的槽数。
    ///
    /// 与 `volatile_frames` 的分工：这张表在**声明处**建成，此时晚分配变量的偏移还
    /// 不存在；`register_var` 定下偏移时据它把具体偏移登记进 `volatile_frames`。名字
    /// 口径与 `collect_frame_var_decls` 同源，`for` 的 init、`({...})` 块、标号语句里
    /// volatile 局部都不会漏。
    pub(crate) volatile_locals: HashMap<String, i64>,
    /// 本函数是否有「槽数大到不值得枚举」的 volatile / 段限定局部。
    ///
    /// `volatile_frames` 是**枚举**出来的屏障：一个字节数组局部占多少槽就要插多少条。
    /// 大对象（实测 `volatile char big[0x100000000UL]` 的 VLA，`var_alloc_slots` 给出
    /// 5.4 亿槽）按槽枚举会把编译器拖死（实测 6 分钟、5.9 GB RSS，`perf_regression`
    /// 30 秒上限直接超时）。槽枚举不完时唯一安全的方向是**整体关掉本函数的槽事实**：
    /// 少削几条只是丢优化，漏登记一条 volatile 槽就是静默错值。
    pub(crate) volatile_slots_overflow: bool,
    /// **程序点级家覆盖**：名字 → 「在这一段里它其实住在哪里」。
    ///
    /// 声明级的家（`homes`）只能回答「这个变量的家是哪个号」，而这里需要的恰好是它的
    /// 反面：在一段代码里（一个 call 序列）那个号**会被毁掉**，值暂时只在内存里。没有
    /// 这一层，参数装载就会在「已存下、尚未取回」的窗口里读到被自己盖掉的号（形状与
    /// 成因见 `abi/call.rs` 与 `src/ssa/regalloc.rs::AUTO_EXT_POOL` 的注释）。
    ///
    /// 只有一个读入口能看到它：`home_for`。地址类消费点也走同一个入口，所以「先查覆盖
    /// 再查家表」的优先级在全后端只有一份。
    pub home_overrides: HashMap<crate::symbol::Sym, crate::location::Location>,
    /// 延伸池家的保存槽（存/取两头都要的那个内存位置）。
    ///
    /// 在**规划期**建好（家在发射前定完），内容不随发射变化；每个条目就是一个
    /// 住在 caller-saved 号里的自动绑定变量：它的号、它的槽偏移与它的宽度。
    pub ext_home_saves: Vec<ExtHomeSave>,
    /// 当前正开着的「内联 asm 体内 `call`」守护层数。
    ///
    /// `call_label` 的 E1136 守卫用得上它：那条守卫防的是「延伸池家静默被一次调用毁掉」，
    /// 而 asm 体内的 call 已由 `asm/emit.rs` 的 push/pop 守护区间（或本条 asm 自己的操作数
    /// 写回路）接手，不是静默毁。只有每个家都有着落时才计数（见
    /// `Codegen::asm_call_homes_covered`），否则守卫照常报。
    pub asm_call_window: usize,
    pub max_expr_depth: u32, // 最大表达式嵌套深度
    pub temp_slots: i32,     // 帧临时槽数量 (用于变量偏移计算)
    /// 本函数帧头里 callee-saved 保存槽的**位图**（按需化，逐函数定稿）。
    ///
    /// 由 `compute_callee_plan` 在序言之前写下（homes ∪ 局部声明的家 ∪ asm 固定约束
    /// ∪ 含 asm 时的 r12 兜底），同时喂给两处：帧解算的 `cs_slots`（= `count_ones()`）
    /// 与 `RegBank::set_plan_mask`（发射期发号器只能在这个集合里取号）。
    pub callee_plan: u8,
    /// 已注册固定栈对象占用的 8 字节槽数。
    /// 只记录真实布局用量，不再为大数组创建 __pad_ 占位项。
    pub var_map_total_slots: i64,
    pub vla_offsets: HashMap<String, i64>,
    pub vla_total_size: i64,
    /// 局部 variable-sized struct (含 VLA 字段) 的声明时绑定总大小槽:
    /// 类型名 → 槽偏移。类型声明语句执行时求值一次 (C11 6.2.4p7:
    /// VM 类型在声明时绑定维度，后续 sizeof 读槽不重算，20041218-2:
    /// 声明后 n++ 不影响 sizeof(struct s))。循环内重复声明同名类型
    /// 每次迭代重写槽 (重新绑定)。
    pub vm_struct_size_slots: HashMap<String, i64>,
    /// VM struct 成员偏移的运行时 scratch 槽池（`__vmoff_<i>`），按序号复用。
    ///
    /// `gen_vm_member_offset` 阶段 1 要把前置 VLA 字段的 `sizeof` 暂存到帧里
    /// （`gen_sizeof_runtime` 会破坏寄存器, 不能直接累加）。旧实现每个成员访问都
    /// `alloc_sret_slot(8)`，同一表达式树里十几次成员访问就把 sret 带撑爆 ——
    /// 而 sret 水位在语句边界会 restore，槽不能在语句之间复用。这里改成按序号
    /// 懒注册的**真正局部变量**（走晚分配带，帧内持久），全函数最多 `i` 个槽，
    /// 与成员访问次数无关。`i` 的上界由 `func_setup::LateNeed::vm_off_slots` 扫描。
    pub vm_off_scratch: Vec<i64>,
    // 当前函数体含 VLA 声明：goto/break/continue 跳转前需恢复动态栈基，
    // 否则循环内重复进入 VLA 作用域会累积泄漏直至栈耗尽 (vla-dealloc-1)
    pub cur_func_has_vla: bool,
    /// 当前函数体含 `alloca` / `__builtin_alloca` 调用：运行期会下推 rsp，
    /// 因此所有尾声都必须从帧基恢复（不能用 `add $帧长,%rsp`）。
    /// 与 `cur_func_has_vla` 分开：alloca 的生存期是**整个函数**，goto/break/
    /// continue 之前不得像 VLA 那样丢弃它，所以 `emit_vla_restore` 只认 VLA。
    pub cur_func_has_alloca: bool,
    /// 阶段 6 批 4：本函数把**哪张**跳表的基址常驻 `%rbp`（None = 不常驻）。
    ///
    /// 存在理由：computed goto 解释器的分派尾部今天是三条 `lea 表基址,%r11` +
    /// `mov (%r11,%rcx,8),%rax` + `jmp *%rax`，而表是一个**静态局部**（地址是符号，
    /// 函数范围内不变）。基址进寄存器后塌成一条 `jmp *(%rbp,%rcx,8)`。
    /// 实测 gcc -O2 在同一个位置用的就是这条（它的基址号是 `%r12`）。
    ///
    /// 为什么是 `%rbp` 而不是池里的第五个号：`POOL=[rbx,r12,r14,r15]` 是分配器可发的
    /// 家号（luaV_execute 四个全被变量家占了），而 `%rbp` 不由自动分配器发号（帧基址是
    /// `%r13`），默认档（`-fomit-frame-pointer`）下也不参与寻址。显式文件作用域绑定会
    /// 否决本优化；其余冲突见 `decide_disptab_base_reg`。代价是序言/尾声多存复一次，
    /// 存槽用帧里已经预留但只有金丝雀会用的 `%r13-8`。
    pub disptab_base_reg_sym: Option<String>,
    /// 当前函数是 `__attribute__((naked))`：没有序言/尾声，也没有帧，函数体就是用户的汇编。
    ///
    /// 两个读取方靠它区分形态：
    ///   * 内联 asm 的「保存/恢复守护」不得在 naked 函数里插 `push`/`pop` —— 栈是用户在管；
    ///   * 而且这条路径上 `reset_reg_tracker()` 根本没跑，`RegBank` 的两个位图还是上一个
    ///     函数的残值（那是旧代码就有的行为，本阶段不顺手改），据它算出的守护集合不可信。
    pub cur_func_is_naked: bool,
    pub bf_rmw_depth: u32, // 位域 read-modify-write 嵌套深度 (动态帧槽分配)
    /// 未配平的 `push`/`pop` 字节数 (push +8 / pop -8, 由 emit_insn 按
    /// 类型化 Stack 指令累计)。SysV ABI 要求 **call 指令处** rsp 16 对齐;
    /// 函数序章对齐后, 中途为"保存左值地址跨调用"而 push 的值会让 rsp
    /// 偏离 8, 调用点的 sub frame_bytes 必须补回同样偏移, 否则被调方把
    /// 第一个栈参按 16 对齐取 (va_arg 的 overflow 对齐、align>16 的
    /// MEMORY 聚合), 整体错位 (pr92904: `v.b = f1(4,...)` 的 __int128
    /// 高半读成栈上垃圾)。
    pub stack_shift: i64,
    /// 单口径的「本函数体内 rsp 比**帧线**低了多少字节」的账（正 = 更低；帧线 =
    /// 序言分配完帧之后的 rsp，即 `%r13 - frame_size`）。
    ///
    /// 为什么不复用 [`Self::stack_shift`]：那张账对 `push` 记 +8、对 `sub rsp,N` 记
    /// `-N`（见 `rsp_imm_delta` 与上面的字段注释），两个方向是反的。它只被用来判
    /// 「call 点 rsp 是否 ≡ 0 (mod 16)」，而 8 与 16 的倍数在那个判据下同余，所以符号
    /// 混着也没出事；这里要判的是**绝对等于零**，符号不能混。
    /// `None` = 不在记账（序言/尾声期间），或已经证不了（遇到无法归类的发射、
    /// 或在账不为 0 时跨过标号/跳转 —— 线性累加对跨越窗口的控制流不设防）。
    pub rsp_below_frame_line: Option<i64>,
    /// 本函数里是否出现过「把方向标志置位」的内联汇编（模板含 `std` 这个词），或本函数
    /// 自己发过 `std`（`memmove` 反向拷贝那条路）。
    /// 判据来自 [`crate::ast_asm::collect_asm_facts`]，在 `compile_func` 入口**按函数复位**
    /// 后并入本函数的 asm 事实，所以「一个函数一份 Codegen」的并行分块与整 TU 一份
    /// Codegen 的串行路径给出同一结果（以前是整实例单调 OR，串行会比并行多发 `cld`）。
    ///
    /// 它只服务一件事：决定 `rep movs`/`rep stos` 前面那条 `cld` 还要不要发。按
    /// x86-64 SysV（与内核入口代码）的约定 DF 恒为 0，gcc 就是照这个约定发的
    /// —— 实测 gcc 参照树 120 个 `.o` 里 266 条 `rep movs/stos`、**0** 条 `cld`，
    /// 而我们同形状发 126 条 `cld`（objtool 因此报 `redundant CLD`）。
    /// 所以「本函数体内没有任何 asm 能弄脏 DF」时这条 `cld` 是多余的一条指令。
    pub asm_sets_direction: bool,
    /// 向量 binop 操作数物化槽号。嵌套向量 binop 时每层结果槽 R 的
    /// 操作数物化到 R+1 (XMM 快速路径 R+1/R+2), 避免内层子表达式
    /// 结果覆盖外层已写入的结果槽 (pr23135: 链式 k0+k1+k3+...
    /// 低层元素被内层重物化覆盖)。非 binop 上下文默认槽 1。
    pub vector_op_slot: usize,
    /// 本函数局部变量的最大过对齐值 (`__attribute__((aligned(N)))` 或 alignas,
    /// N>16)。0 表示无过对齐局部。仅用于栈帧动态对齐 (pr16660)。
    pub cur_func_over_align: usize,
    /// 过对齐帧里保存「对齐前帧顶 rsp」的 r13 相对槽偏移 (`-hdr`)。
    /// 仅 `cur_func_do_align` 为真时有效。
    pub cur_func_anchor_off: i64,
    /// 本函数是否真的在序言里把 %r13 动态对齐到 `cur_func_over_align`。
    /// 仅当「有过对齐局部 + 非变参 + 无栈传参」时为真。
    pub cur_func_do_align: bool,
    /// 本函数是否真的发栈金丝雀（存/验两处共用这一个读数）。
    ///
    /// 为什么要逐函数定而不能读 `target.stack_protector`：`-fstack-protector-strong`
    /// 在 GCC 那里不是「所有函数都插」，只有数组局部 / 取局部地址 / VLA 的函数才插。
    /// 内核 `native_write_cr4()`（只有标量局部）在 GS 基址建立之前就被
    /// `x86_64_start_kernel()` 调用，被插桩就会读 `%gs:0x28` → 线性地址 0x28 →
    /// #PF → #DF（实测 PVH 启动卡在这里）。判定值在 `compile_func` 入口算一次，
    /// 序言、尾声、跳表基址判据三处都读它。
    pub func_canary: bool,
    // 可重定位模式 (.o)
    pub relocatable: bool,
    pub function_sections: bool, // -ffunction-sections：每函数独立 .text.<name> 节
    pub patchable_function_entry: Option<(usize, usize)>,
    pub symbols: Vec<ElfSym>,
    pub sym_index: HashMap<String, u32>,
    /// 发射早于 ELF 符号表的构建。PIC 取址时据此区分本地绑定与可抢占符号。
    pub pic_local_symbols: Arc<HashSet<String>>,
    pub relocations: Vec<ElfRela>,
    pub pending_func_rels: Vec<(u64, String)>, // (code_offset, func_name) - 延迟到符号表构建后解析
    pub pending_code_rels: Vec<PendingCodeRel>, // asm 数据伪指令/外部跳转：通用 code relocation
    pub pending_func_addr_rels: Vec<(u64, String, bool)>, // (code_offset, func_name, is_lea: true=PC32, false=GOTPCREL)
    pub defined_funcs: std::sync::Arc<HashSet<String>>,   // 本 TU 中有函数体的函数名
    pub error_attr_fns: std::sync::Arc<HashSet<String>>, // __attribute__((error)) 函数名 (调用时发射 ud2)
    pub pending_data_rels: Vec<(u64, String)>,           // (disp32_pos, var_name) - 全局变量重定位
    /// `pending_data_rels` 里 disp32 **不是指令最后一个字段**的那些条目的尾字节数
    /// （`addl $imm, sym(%rip)` 的 imm8/imm32 = 1/4）。PC32 的 addend 是
    /// `off - 4 - tail`：CPU 取 RIP 的位置在指令尾，不是 disp32 尾。
    pub pending_data_rel_tails: HashMap<u64, u8>,
    pub pending_data_rels_with_off: Vec<(u64, String, i32)>, // (disp32_pos, var_name, elem_off) - 带元素偏移的全局重定位(数组 static local 逐元素初始化)
    pub pending_sib_data_rels: Vec<(u64, String)>, // SIB base=101 (disp32 绝对寻址) - 需要 R_X86_64_32S
    /// MIR 全局地址折叠的无变址访问（`mov sym+disp(%rip), reg` 一族）：
    /// `(disp32_pos, 符号, 符号内位移, disp32 之后的尾字节数)`。
    ///
    /// 为什么与 `pending_data_rels` 分开：那条表不带符号内位移（`pending_data_rels_with_off`
    /// 又不管尾立即数），而折叠后的访问两样都要。`R_X86_64_PC32` 的 addend 是
    /// `disp - 4 - tail`（CPU 取 RIP 在指令尾）。
    ///
    /// 只收**无变址**的形态：带变址时 x86-64 没有 `sym(%rip,%index,scale)` 这种编码，
    /// 只能走 SIB base=101 的绝对 disp32（`R_X86_64_32S`）—— 与 gcc 在 `-no-pie`/默认
    /// 非 PIE 下对 `arr[i]` 的做法逐字节一致。无变址时 gcc 发的是 `sym(%rip)`，这条
    /// 路径与之同形：比绝对 SIB 短 1 字节（省掉 SIB 字节），且保持 `-c` 产物可被
    /// PIE 链接（绝对 32S 对 `-pie` 会被 ld 拒绝）。
    pub pending_sym_rip_rels: Vec<(u64, String, i32, u8)>,
    pub data_section: Vec<u8>,                     // .data 节 (已初始化全局变量)
    pub bss_size: u64,                             // .bss 大小
    pub tdata_section: Vec<u8>,                    // .tdata (TLS 初始化)
    pub tbss_size: u64,                            // .tbss (TLS 未初始化)
    pub tdata_align: u64,
    pub tbss_align: u64,
    pub exec_text_size: u64, // ET_EXEC 模式下 .text 大小
    pub pending_tls_rels: Vec<(u64, String, i32)>, // (disp32/imm32 位置, 符号, addend) - TLS fs 相对引用
    pub text_align: u64,
    pub data_align: u64,
    pub bss_align: u64,
    pub extra_sections: Vec<ElfSection>, // 自定义节 (section 属性)
    pub custom_sec_indices: HashMap<String, usize>, // section name → index in extra_sections
    pub func_sizes: std::sync::Arc<HashMap<String, u64>>, // 函数名 → 代码大小 (用于符号 size)
    /// `.skip <表达式>` 的「测距遍」标志：为真的那一份 Codegen 只为量标签距离，
    /// 自己不再递归开测（见 `asm/emit_lines.rs::emit_resolved_asm_lines`）。
    pub asm_measuring: bool,
    /// 本次 inline asm 块里「数字标签内部名 → 字节位置」的测距表（由测距遍填），
    /// 只在做 `.skip` 前向引用求值时有内容。
    pub asm_skip_measure: HashMap<String, u64>,
    /// C++ 零成本异常: 当前函数已生成的**受保护调用点** (`Stmt::Invoke` 时追加)。
    /// 函数结束时整体搬进 `eh_funcs`。
    pub eh_sites: Vec<crate::codegen::x86_64::eh_tables::EhSite>,
    /// C++ 零成本异常: 已完成函数的 EH 归档, 由 ELF 组装阶段用来发射
    /// `.gcc_except_table` 与 FDE 的 LSDA 字段。Vec 而非 HashMap: 发射序必须
    /// 稳定可复现。
    pub eh_funcs: Vec<crate::codegen::x86_64::eh_tables::EhFuncInfo>,
    /// C++ 零成本异常: 每个函数的 **CFI 事实** (序言长度 + 实际使用的
    /// callee-saved 掩码)。表驱动展开完全依赖 FDE 的 CFA 规则, 猜值会让
    /// unwinder 走不出本帧 (旧实现对所有函数发同一段常量 ops)。
    pub func_cfi: HashMap<String, crate::codegen::x86_64::eh_tables::FuncCfi>,
    /// 序言结束位置 (自函数起点计): `DW_CFA_advance_loc` 的目标
    pub cur_prologue_end: u64,
    /// C++ 零成本异常: 函数名 → 其 LSDA 在本模块 `.gcc_except_table` 里的偏移。
    /// 由 `assemble_eh_lsda` 在**符号表定稿之前**填好 (FDE 的 LSDA 字段需要
    /// `.gcc_except_table` 节符号, 而局部符号必须在全局符号之前入表)。
    pub eh_lsda_offsets: HashMap<String, u64>,
    /// 类型表待解析的重定位: `(.gcc_except_table 内绝对偏移, 符号名)`。
    pub eh_lsda_relocs: Vec<(u64, String)>,
    /// `.gcc_except_table` 在 `extra_sections` 里的下标 (None = 本模块无 EH)。
    pub eh_except_sec_idx: Option<usize>,
    pub variadic_funcs: std::sync::Arc<HashMap<String, bool>>, // 函数名 → 是否可变参数
    pub old_style_funcs: std::sync::Arc<std::collections::HashSet<String>>, // K&R 风格定义函数名
    pub variadic_named_params: i32,                            // 当前可变参数函数的命名参数数量
    pub variadic_named_gp: i32,
    pub variadic_named_fp: i32,
    pub variadic_overflow_offset: i64,
    pub variadic_reg_save_offset: i64,
    pub current_sret_offset: Option<i64>,
    /// 当前 sret/物化槽区已用字节水位 (自 `sret_region_base` 向下累计,
    /// 16 字节对齐)。替换旧的"按调用次数计数、步长取当前尺寸"的 bump:
    /// 旧实现混合 8/16/32B 分配时槽位互相重叠, 且随调用次数单调增长
    /// 越过 frame_size 覆盖动态 call outgoing 区。
    pub sret_watermark: i64,
    /// 诊断专用：本函数内每次 `alloc_sret_slot` 的（分配前水位, 请求字节, 发射站点 file:line）。
    ///
    /// 帧预算的两侧口径不同——规划期 `max_sret_bytes` 是「逐条语句取最大值」，
    /// 发射期是一个**只增不减的 bump**（只有三处 save/restore）。两者对不上时报的就是
    /// E1128，而以前只能告诉你「越了帧底」，不能告诉你是**哪个发射站点**没被扫描登记（实测
    /// `block/blk-mq.o` 的 `blk_mq_extract_queue_requests`：`sret_need=0` 而生成期已分了一个
    /// 16B 槽，只能猜）。`#[track_caller]` 把调用点变成编译期常量，不产任何产物字节差异；
    /// `alloc_local` 也标同一个属性，否则日志里只会看到中转函数自己。
    pub sret_site_log: Vec<(i64, usize, &'static str, u32)>,
    /// sret/物化槽区顶界 (r13 相对偏移, 紧邻变量区底)。槽自该地址
    /// 向下分配, 帧规划保证下界不越过 vec/bf/帧底固定区顶界。
    pub sret_region_base: i64,
    /// 本条内联 asm 预计算的写回地址槽占用的 sret 水位（模板之前记、写回之后还原）。
    /// 内联 asm 的操作数求值里可以再嵌一条 asm，所以这个值只能在 `build_asm_operand_map`
    /// 末尾（嵌套 asm 已收尾）写入，由发射侧在写回完成后取出还原。
    pub asm_pending_sret_mark: Option<i64>,
    // 嵌套函数静态链
    pub nested_funcs: std::sync::Arc<HashMap<String, Vec<(String, i64)>>>, // 嵌套函数名 → upvars (name, parent_offset)
    // 嵌套函数重命名：(父函数名，原名) → 唯一名 (避免同名嵌套函数符号冲突)
    pub nested_func_renames: std::sync::Arc<HashMap<String, HashMap<String, String>>>,
    // 唯一名 → 定义父函数名 (静态链上溯解析兄弟/祖先嵌套函数引用)
    pub nested_func_parent: std::sync::Arc<HashMap<String, String>>,
    // 唯一名 → 该帧静态链槽偏移 (多层静态链上溯需要逐帧偏移)
    pub nested_tramp_offsets: std::sync::Arc<HashMap<String, i64>>,
    // 唯一名 → 定义父帧中 trampoline 槽偏移 (后代引用经静态链定位)
    pub nested_chain_offsets: std::sync::Arc<HashMap<String, i64>>,
    pub nested_func_rename_counter: u32,
    pub current_func_name: String, // 当前正在编译的函数名
    /// 预注册 static local 期间该变量的**属主函数名**：`&&label` 初始化式的标签
    /// 命名空间（见 `c_label_to_asm`）。只在 `register_static_global` 调用期间非空。
    pub static_local_label_owner: Option<String>,
    /// 正在为其发射初始化式的 static local 自身：(源码名, mangled 名)。
    ///
    /// 与 `static_local_label_owner` 同窗口（`register_static_global` 期间）。
    /// 存在理由：C11 6.2.1p7 —— 声明符的作用域在声明符**结束处**开始，因此
    /// 初始化式里的同名标识符指的就是**这个正在定义的对象**。而
    /// `static_local_map.resolve()` 只会「同名取最后一个」：内核
    /// `register_nmi_handler()` 的语句表达式宏在 `kgdb_arch_init()` 里展开两次，
    /// 两份 `static struct nmiaction kgdb_nmi_handler_na` 的初始化式
    /// `.list = LIST_HEAD_INIT(kgdb_nmi_handler_na.list)` 都自引用，结果第一份的
    /// `list.next/prev` 指到了**第二份**头上 ⇒ `list_empty()` 恒假，启动期
    /// `__register_nmi_handler` 发 WARN，链表随后串错对象。
    pub static_local_init_self: Option<(String, String)>,
    pub current_func_ret_ty: Type,   // 当前函数的返回类型
    pub current_no_instrument: bool, // 当前函数标了 __attribute__((no_instrument_function))
    /// 静态局部变量分析 pass 的结果 (由 compile() 预计算，后端消费)
    pub static_local_map: std::sync::Arc<StaticLocalMap>,
    /// 当前**可见**的 static local 绑定: 函数名 → (源码名 → mangled 名)。
    ///
    /// 为什么不能只靠 `static_local_map.resolve()`: 那张表是全函数预扫描的,
    /// 查法是「同名取最后一个」—— 而 C 的块作用域是**位置相关**的。同一个
    /// 函数里两个块各有一份 `static const char *TTYPES[]` 时, 表里两条都对,
    /// 却无法判断「此处引用的是哪一份」, 于是所有引用都落到最后一个, 前一张
    /// 表成了无人引用的死数据 (sqlite trace3.test: trace_v2 的类型表被解析成
    /// transaction 那张, 报错文本与索引越界全错, 整套 fixture abort)。
    /// 这里按**发射序**在声明点绑定、出块还原, 与 `var_map` 的作用域同构。
    /// 外层 key 是函数名: 嵌套函数在本函数体内就地编译, 不能互相清表。
    pub static_visible: HashMap<String, HashMap<String, String>>,
    /// 块作用域的还原记录 (每个 `push_static_scope` 压一帧):
    /// (函数名, 源码名, 该名字在本帧之前的绑定)。
    pub static_scope_undo: Vec<Vec<(String, String, Option<String>)>>,
    pub real_global_names: std::collections::HashSet<String>, // 真实全局变量名 (不含 static local), 用于避免 static local 覆盖真实全局
    /// 函数形参类型表（SysV 实参按形参类型分类）
    pub func_param_types: std::sync::Arc<HashMap<String, Vec<Type>>>,
    pub current_func_is_nested: bool, // 当前编译的函数是否是嵌套函数
    pub local_labels: std::collections::HashSet<String>, // 当前函数体内定义的标签名集合
    /// 嵌套函数里做**非局部 goto** 时，目标标签所在父函数的帧长。
    ///
    /// 父函数的尾声是 `add $帧长,%rsp; pop %r13; ret`（objtool 要的形态），
    /// 从子函数跳进去前必须把 `%rsp` 拉回父帧底，否则那句 `add` 加完就跑到
    /// 帧外、`pop` 拿到垃圾。父帧长在父函数序言处已解算好，子函数就地编译
    /// （`functions.rs` 的嵌套声明分派）时把它记在这里。
    pub nonlocal_parent_frame: Option<i64>,
    /// 当前函数标了 __attribute__((returns_nonnull)): 返回时需检查 rax 非空
    pub current_returns_nonnull: bool,
    /// 当前函数标了 __attribute__((noreturn)) / _Noreturn:
    /// 函数末尾插入 trap 指令 (ud2), 防止执行流落入后续代码
    pub current_is_noreturn: bool,
    pub static_chain_offset: i64,            // 静态链在当前帧中的偏移
    pub upvar_offsets: HashMap<String, i64>, // upvar 名称 → 在起源帧中的偏移
    // upvar 名称 → 需要走多少层静态链到达起源帧 (1=父，2=祖父，...)
    pub upvar_chain_depth: HashMap<String, u32>,
    // upvar 名称 → 中间嵌套帧的 static_chain_offset 列表
    // 对深度 1 为空; 对深度 2 包含 [父帧的 static_chain_offset]
    pub upvar_intermediate_offsets: HashMap<String, Vec<i64>>,
    // &&label 地址引用：(disp32_pos, label_name)
    pub label_addr_refs: Vec<(u64, String)>,
    /// 变量名 → **家** + 声明类型。这张表就是「哪些变量住物理寄存器」的唯一答案
    /// （改成携带 `Location` 是为了能表达 `Spill` 而不必再造第二张表）。
    ///
    /// 类型必须与家**同表携带**：绑定路径的读写要按声明宽度截断/扩展，与栈槽路径同一
    /// 口径，否则同一个变量在两条通路下会给出不同的值（实测）。
    pub homes: HashMap<crate::symbol::Sym, (crate::location::Location, Type)>,
    // file-scope 绑定的家：每个函数入口恢复
    pub global_homes:
        std::sync::Arc<HashMap<crate::symbol::Sym, (crate::location::Location, Type)>>,
    /// 本函数「后端自己挑的」家：名字 → 号。
    ///
    /// 只给**没走 SSA**的函数用（`VarDecl::home` 全空）。这类函数拿不到分配器的
    /// 结果，于是每个局部变量的每次读写都过栈 —— 实测 `luaV_execute` 的静态栈引用
    /// 是 gcc 的 10 倍，而 fib(32) 的耗时比恰好等于静态指令数比。这张表与
    /// `homes` 分开存，是因为 `bind_decl_home` 只在「本表命中」时才把声明绑上；
    /// 直接查 `homes` 会把同名全局绑定的号误当成局部变量的家。
    pub auto_homes: HashMap<crate::symbol::Sym, crate::location::Location>,
    /// 全程序里「地址被取走」的对象根名；只有 `addr_escaped_done` 为真时才参与判定
    /// （区分「扫过且为空」与「还没扫」）。判据本身在 `ast_gvn::addr_escaped_names`。
    pub addr_escaped: std::sync::Arc<std::collections::HashSet<String>>,
    pub addr_escaped_done: bool,
    /// 全程序里被**内联汇编操作数**引用过的名字。消费方是 `resolve_asm_reg`：
    /// `register asm("rN")` 的绑定只在 asm 操作数处是可观察约定（GCC 的 supported use），
    /// 未被引用、又有初值的声明按普通变量处理。判据在 `ast_asm::program_asm_operand_names`。
    pub asm_operand_names: std::sync::Arc<std::collections::HashSet<String>>,
    pub asm_operand_names_done: bool,
    // data 节 64 位符号引用重定位：(data_section_offset, symbol_name)
    /// (data_off, symbol, slot_sec, rel_type, addend) — addend 用于 &arr[i] 等
    pub pending_data64_rels: Vec<(u64, String, SlotSec, u32, i64)>,
    /// data 节里指向**本 TU 文本标号**（`&&label`）的 64 位槽：
    /// `(data_off, label_asm_name, addend)`。
    ///
    /// 为什么不走 `pending_data64_rels`：那些名字要进 symtab，而 `.Ll_*` 按 GAS/ELF
    /// 约定**不进** symtab（`referenced_reloc_symbols` 显式排除 `.L` 前缀）。文本标号
    /// 正确形状是「`.text` **节符号** + 节内偏移 addend」——与
    /// `pending_data_rodata_rels` 对字符串字面量用的手法同源。ET_EXEC 下由
    /// `resolve()` 用 `self.labels` 就地回填；ET_REL 下由 `emit_rel_relocations`
    /// 发 `R_X86_64_64`（符号 = `.text`）。
    ///
    /// 存在理由：computed-goto 解释器（Lua `luaV_execute` 的 `disptab`）此前走
    /// 「static local + 运行时初始化」，每次函数调用都重发 ~120 条 `lea+mov` 把表填
    /// 一遍（fib(32) ~7M 次调用 ≈ 8.4 亿条指令，实测占 dcc/gcc 差距的 ~1/4）。
    pub pending_data_textlabel_rels: Vec<(u64, String, i64)>,
    // rodata 节内部重定位：rodata 里的 CompoundLit 结构体指针字段
    // 引用另一个 rodata 里的匿名 CompoundLit。(offset_in_rodata, symbol_name, rel_type, addend)
    pub pending_rodata_rels: Vec<(u64, String, u32, i64)>,
    // data 节内 label 地址差值：表达式 `&&A - &&B` 在静态初始化式中
    // 出现时，编译器尚未知 label 偏移，先写占位并在函数编译完后
    // 用 self.labels 里的已知偏移回填。 (data_off, label_A, label_B, width_bytes)
    pub pending_label_diff_rels: Vec<(u64, String, String, usize)>,
    // data 节最终重定位条目
    pub data_relocations: Vec<ElfRela>,
    // cleanup 属性变量：(变量名，清理函数名)
    pub cleanup_vars: Vec<(String, String)>,
    // 额外 .rela 节 (用于 .init_array/.fini_array 等)
    pub extra_rela_sections: Vec<ExtraRelaSection>,
    // COMDAT group 定义
    pub comdat_groups: Vec<ComdatGroup>,
    // .debug_info relocations: (offset_in_section, symbol_name)
    pub pending_debug_info_relocs: Vec<(u64, String)>,
    /// 逐函数采集的「局部 → 帧内位置」表（函数名 → 条目），只在 `-g` 下填。
    /// 它存在的理由与 `SymbolFacts` 同类：那是一张**函数级**事实表，而 DWARF 在
    /// 整个 TU 编译完之后才拼，当时单函数的 `homes`/`var_map` 早已被下一个函数复位。
    pub debug_var_facts: Vec<(String, Vec<DebugVarLoc>)>,
    // .pushsection 非文本节数据收集
    pub pushsection_stack: Vec<usize>,
    /// .section/.previous 节切换栈 (独立于 pushsection_stack)
    pub section_stack: Vec<usize>,
    /// 标记当前节上下文是否由 .section 创建 (用于 .previous 正确区分 .pushsection)
    pub section_active: bool,
    pub pending_custom_sec_rels: Vec<CustomSecRel>,
    /// 可执行 pushsection (.fixup / .altinstr_replacement) 栈：
    /// (sec_idx, self.code 起始偏移, 该区间内定义的标号 `(标号名, self.code 位置)`)
    ///
    /// 第三项是必需的：区间关闭时才知道它搬到了目标节的哪个偏移，标号的节内坐标
    /// 只能在那一刻结算。区间边界的 `self.code` 位置是共享的（内层的 `775:` 与外层的
    /// `774:` 常常是同一个发射位置），事后按位置反查搬迁表必然二义。
    pub pushsection_exec_stack: Vec<(usize, u64, Vec<(String, u64)>)>,
    /// 可执行 pushsection 代码区间：(text 起始偏移，size, extra_sections 索引，节内偏移)
    pub pushsection_code_ranges: Vec<(u64, u64, usize, u64)>,
    /// 自定义节函数搬迁区间：(text 发射起点, 发射长度, extra_sections 索引, 节内偏移)。
    ///
    /// 与 `pushsection_code_ranges` 同一口径，但覆盖的是「整个函数被搬到
    /// `.init.text`/`.noinstr.text`/`.text.<name>`」这一类区间。
    /// `pushsection_sym_loc` 靠它把函数体内的 asm 标号定位到搬迁后的节：
    /// 没有这张表时标号仍指 `.text` 原址，而那里只剩 0x90 填充 ——
    /// `__jump_table` 的 `code` 字段引用函数体内的 `1:` 时因此指向 NOP 洞，
    /// 运行时 `insn_decode` 读到 `length=1`，`arch_jump_entry_size` 触发 BUG_ON。
    pub custom_func_move_ranges: Vec<(u64, u64, usize, u64)>,
    /// pushsection 内标号在它**最终所在节**里的坐标：标号名 → (extra_sections 索引, 节内偏移).
    ///
    /// 为什么需要独立一张表: `self.labels` 一律用 `self.code.len()` (text 坐标) 登记,
    /// 而 pushsection 里的标号最终不在 `.text`: 非执行 pushsection
    /// (`.discard.call_table` / `.altinstructions` 等) 的内容从来不在 `self.code`;
    /// 可执行 pushsection (`.altinstr_replacement` / `.fixup`) 是先发进 `self.code` 再整段
    /// 搬走的. 两种情况都只能在登记那一刻直接记下节内偏移, 事后拿 `.text` 位置去反查
    /// 搬迁区间会在「区间首尾相接」时选错区间 (实测嵌套 ALTERNATIVE 的
    /// `.byte 775f-774f` 因此从 3 变成 16). 这张表同时供 symtab 构建把标号编码成
    /// STT_SECTION + offset 本地符号.
    pub pushsection_label_offsets: HashMap<String, (usize, u64)>,
    /// 延迟解析：pushsection 数据中标签差值表达式 (前向引用)
    pub deferred_pushsection_fixups: Vec<DeferredPushsectionFixup>,
    /// 内联 asm 里 RIP-relative 引用**编译器自造标号**的待结算表：
    /// `(disp32 位置, 标号名)`。
    ///
    /// 为什么不直接进 `pending_data_rels`：`.L` 前缀标号按 GAS/ELF 约定不进
    /// symtab 的未定义名单（`referenced_reloc_symbols` 显式排除），发 PC32 只能
    /// 落到 STN_UNDEF。GAS 对 `(2f)(%rip)` 的口径是「目标节符号 + 节内偏移
    /// addend」；同节时它就地写位移。本表在 `patch_local_jumps` 里统一结算 ——
    /// 那时全部标号与 pushsection 搬迁区间都已定稿。内核实测形状：
    /// `__WARN_bug_entry()` 的 `lea (2f)(%%rip), %[addr]`，`2:` 在 `__bug_table` 段。
    pub pending_asm_internal_symdisp_rels: Vec<(u64, String)>,
    /// 内联 asm「符号位移 + 寄存器基址」操作数（`sym(%rax)`、`16+sym(%rax)`、
    /// `sym(,%rdi,8)`）的 disp32 待结算表：`(disp32 位置, 符号名, 用户加数)`。
    ///
    /// GAS 对这类操作数发的是符号的**绝对地址**（`R_X86_64_32S`），不是 RIP 相对
    /// PC32。旧解析把符号位移一律折成 `SymDisp`，base/index 被丢掉 ——
    /// `arch/x86/kernel/kvm.c` 的 `movq __per_cpu_offset(,%rdi,8), %rax` 与
    /// `cmpb $0, 16+steal_time(%rax)` 被编成两条 `0x0(%rip)`，`-smp 2` 启动时
    /// 在 `mark_readonly` 阶段 #PF panic。外部符号在这里直接进 `pending_code_rels`
    /// （32S）；编译器自造标号则在 `patch_local_jumps` 末尾按「节符号 + 节内偏移」结算。
    pub pending_asm_abs32_rels: Vec<(u64, String, i32)>,
    pub emit_asm_text: bool,
    pub debug_level: u8,
    /// `-O0..-O3`。发射侧读它不是为了「要不要优化」，而是护栏：区内家与
    /// 标签汇合在 -O0 下必须整体关——那一档不跑活性分析，「本区内这个槽会不会
    /// 再被写」没有依据。
    pub opt_level: u8,
    pub emit_cfi: bool,
    // 编译选项：运行时检查 (-fbounds-check / -ftrapv / -fsanitize=address)
    pub bounds_check: bool,
    pub trapv: bool,
    /// KASAN: 栈/全局变量红区插桩
    pub kasan: bool,
    /// KSTACK_ERASE (`-fsanitize-coverage=stack-depth`): 帧大小达到阈值的函数在
    /// 序言后调 `__sanitizer_cov_stack_depth()`；`None` = 本 TU 不插桩。
    pub stack_depth_min: Option<u32>,
    /// #pragma STDC FENV_ACCESS: 浮点环境访问模式.
    /// true 时浮点操作不得被重排或消除 (volatile 语义).
    pub fenv_access: bool,
    /// #pragma STDC FP_CONTRACT: true 时允许融合乘加收缩.
    pub fp_contract: bool,
    /// #pragma STDC CX_LIMITED_RANGE: true 时 complex 除法使用有限范围公式.
    pub cx_limited_range: bool,
    pub asm_directives: Vec<String>,
    pub asm_directives_at: Vec<(u64, String)>,
    pub disasm_calls: HashMap<u64, String>,
    pub disasm_data: HashMap<u64, String>,
    pub global_asm_exports: HashSet<String>,
    pub asm_func_symbols: HashSet<String>,
    pub asm_last_text_label: Option<(String, u64)>,
    pub func_asm_layout: HashMap<String, FuncAsmLayout>,
    pub source_name: String,
    /// TU-wide MIR facts (computed once by `mir::prepare_tu`).
    pub(crate) mir_program_sigs:
        Option<std::sync::Arc<crate::codegen::x86_64::mir::lower::ProgramSigs>>,
    pub(crate) ssa_pass_funcs: Option<std::sync::Arc<HashSet<String>>>,
    pub(crate) mir_tu_eligible: Option<bool>,
    /// Used by `compile_func_l1` to run only the MIR attempt before deciding
    /// whether the legacy L1 dry/replay path is needed.
    pub(crate) mir_probe_only: bool,
    pub(crate) mir_probe_succeeded: bool,
    pub(crate) mir_suppress: bool,
    pub parallel_codegen: bool,
    /// asm 块 DWARF 行号记录：(pc_start, pc_end, src_line)
    /// 用于在 -g 下生精确的.debug_line 条目
    pub asm_line_entries: Vec<(u64, u64, u32)>,
    /// asm 块内逐指令 DWARF 调试记录：(pc, src_line, discriminator)
    /// 用于在 -g 下生成 per-instruction.debug_line 条目，
    /// 使 GDB 能单步进入 asm 块内部每条指令 (类似 GCC.debug_insn 效果)
    pub asm_insn_debug_entries: Vec<(u64, u32, u16)>,
    /// 内联汇编每条指令的 (起始 pc, 包装好的 Raw Insn) 日志。
    /// -S 渲染时按 pc 区间切片读这张表, 不再对这些字节跑 disasm 反汇编。
    /// 原生 C 代码发射的指令不进这张表 (步骤 6 另起 self.insns)。
    /// 当前只是"事后观察 self.code 增量"写入, 尚未有读取方 —— 步骤 6 起消费。
    pub(crate) asm_insn_log: Vec<(u64, Insn)>,
    /// 原生 C 代码每条发射指令的 (起始 pc, Insn) 记录.
    /// -S 渲染器按 pc 遍历这张表直接输出 Insn.gas_text, 不再走 disasm 反推.
    /// 与 asm_insn_log 分两张表的原因: asm_insn_log 只覆盖内联汇编块,
    /// 原生 C 路径走 emit_insn → 这里. 两张表在 build_asm_output_v2 合并.
    pub(crate) insn_records: Vec<(u64, Insn)>,
    /// 临时统计: DCC_GAS_STATS=1 时记录每个发射点的调用频率.
    pub(crate) emit_insn_stats: std::collections::HashMap<String, usize>,
    /// 临时统计: (has_gas, count).
    pub(crate) emit_insn_gas_hits: std::collections::HashMap<bool, usize>,
    /// 普通 C 语句的 DWARF 行号记录：(语句起始 PC, 源码行)。
    ///
    /// 为什么单开一张表：上面两张只覆盖内联 asm 块，它们的 PC 区间是「整块」且带
    /// discriminator 语义（`backend.rs` 拼表时按「同址时语句边界优先」的规则喂进去）。把
    /// C 语句塞进同一条通道会让那套规则失真。本表填上之前，纯 C 单元的
    /// `CompileUnit::line_entries` 恒空，`src/debug.rs` 只能退到「每函数一行（声明行）」的
    /// 兜底表 —— 症状是 gdb 里 `break file.c:5` 报 `No line 5 in file`（语句级断点绑不上）。
    /// aarch64 / riscv 后端早就在语句发射入口记这一条（`src/codegen/aarch64/emit/block.rs`）。
    pub stmt_line_entries: Vec<(u64, u32)>,
    /// dcc 编不出、必须透传给 GAS 的内联汇编行 (TU 级降级判据的唯一真源)。
    pub asm_passthrough: Vec<crate::codegen::shared::asm_source::AsmPassthroughRecord>,
    /// 透传语句在 .text 内的起点与其原始行 (降级文本按位置插入)。
    pub asm_passthrough_regions: Vec<(u64, Vec<String>)>,
    /// 当前 asm 行被本后端编码器拒收的标记 (由 `emit_asm_line` 消费)。
    pub asm_line_rejected: bool,
    pub rodata_string_init_globals: Vec<String>,
    pub rodata_string_slots: Vec<u64>,
    pub pending_data_rodata_rels: Vec<(u64, u64, SlotSec)>,
    pub mcount_loc_entries: Vec<u64>,
    pub asm_label_map: HashMap<String, String>,
    pub tls_var_models: HashMap<String, String>,
    pub func_alignments: HashMap<String, usize>,
    // 寄存器占用真源：池定义 + 两个位图 + 钉住集合，全在 `RegBank` 里
    // 见 `abi/regbank.rs` 头注释与 docs/architecture/p12-physreg-spill-design.md。
    // 旧的 `callee_saved_pool` / `reg_allocated` / `callee_saved_used` 三个裸字段
    // 已收进本类型：位图仍是内部表示，但外部只能经查询方法读，写路径只剩
    // `claim`/`alloc_temp`/`release`/`reset` 四条。
    pub reg_bank: crate::codegen::x86_64::abi::regbank::RegBank,
    pub callee_save_patch_sites: Vec<(u64, u8)>,
    // 嵌套函数 trampoline
    pub trampoline_slots: HashMap<String, i64>,
    pub trampoline_total_size: i32,
    pub complete_struct_types: std::sync::Arc<HashMap<String, Type>>,
    // IFUNC / CPUID 合成（见 `ifunc.rs`）
    /// 本 TU 合成出来的函数清单（`__dcc_cpu_indicator_init` + 每个 `<f>.resolver`）。
    /// 它们不在 `prog.decls` 里，所 `elf/rel_symbols.rs` 需要这份显式清单才能给它们
    /// 发「已定义」符号。
    pub ifunc_synth: Vec<ifunc::SynthFunc>,
    /// IFUNC 基符号清单（`st_value`/`st_size` 取自 `resolver` 的合成体）。
    pub ifunc_defs: Vec<ifunc::IfuncDef>,
    /// 本 TU 是否用过 `__builtin_cpu_*`（决定要不要合成 CPUID 部分）。
    /// 由 `special/builtins.rs` 的分支置位，合成 pass 在函数发射全部结束后跑。
    pub cpu_builtin_used: bool,
    /// `__dcc_cpu_model` 是否已登记进 `.data` 布局（只登记一次；为何用 `.data` 而非
    /// `.bss` 见 `ifunc.rs::ensure_cpu_model`）。
    pub cpu_model_registered: bool,
}
/// `D822`：一条初值槽落在**哪一节** —— `pending_data64_rels` / `pending_data_rodata_rels`
/// 与 `rel` 的第二格用它当目标标签。此前那一格是 `Option<usize>`：`None` = `.data`、
/// `Some(i)` = `extra_sections[i]`，**摆不下 `.tdata`** ⇒ 带地址的 TLS 初值只能把条目记到
/// `.rela.data` 上（实测 `ld.bfd` 要么拒：`bad reloc offset (0 > 0x4) for section '.data'`，
/// 要么把同一枚偏移落到**活的 `.data` 对象**上 —— `int d[4] = {1,2,3,4};` 被改写成
/// `4202504 0 3 4`）。类型化之后「记错节」在这一圈写不出来，而不是靠注释提醒。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SlotSec {
    /// `.data`（`data_relocations` → `.rela.data`）
    Data,
    /// `.tdata`（→ `.rela.tdata`，目标节索引 `TDATA_SEC_IDX`）
    Tdata,
    /// `extra_sections[i]`（`#[section]` / `#[used]` 那类独立节）
    Extra(usize),
    /// `.rodata` 内部（`pending_rodata_rels` → `.rela.rodata`）。
    /// 读数（`.work_tmp/st_d822/b/c1.sh`）：这一档**没有任何构造者** ——
    /// 旧写法是 `Some(usize::MAX)` 这一枚魔数，全仓一处都不构造 ⇒ 本枚只把魔数换成名字，
    /// 不新增构造（新增就是替 `.rela.rodata` 造一条没量过的臂）。空臂另登 ⚪。
    Rodata,
}
/// `.tdata` 在 relocatable 布局里的固定节索引（`src/codegen/shared/elf.rs` 的节索引表：
/// `[3] .data / [4] .bss / [5] .tdata / [6] .tbss`；`GlobalVar::section` 的 `5`/`6` 也读这一格）。
pub const TDATA_SEC_IDX: u32 = 5;

#[derive(Clone)]
pub struct GlobalVar {
    pub offset: u64,
    pub size: usize,
    pub ty: Type,
    pub init: Option<Vec<u8>>,
    pub section: u16,
    pub is_tls: bool,
    pub in_data_section: bool,
}

#[derive(Clone)]
pub struct PendingJump {
    /// 原始 self.code 中的指令起始偏移。
    pub at: u64,
    pub target: String,
    pub kind: JumpKind,
    /// disp32/imm32 字段在原始 self.code 中的偏移。
    pub disp_offset: u64,
    /// PC-relative 指令的下一条指令偏移。
    pub next_ip: u64,
    /// push $label: imm32 = absolute address (not PC-relative)
    pub is_push_imm: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JumpKind {
    Jmp,
    Je,
    Jne,
    Jl,
    Jle,
    Jg,
    Jge,
    Jb,
    Jae,
    Ja,
    Jbe,
    Jns,
    Jo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiClass {
    NoClass,
    Integer,
    Sse,
    SseUp,
    X87,
    X87Up,
    ComplexX87,
    Memory,
}

#[derive(Clone, Copy)]
pub enum ArgLoc {
    Gp(u8),
    Xmm(u8),
    Stack(usize),
}

#[derive(Clone)]
pub struct CustomSecRel {
    pub sec_idx: usize,
    pub offset: u64,
    pub symbol: String,
    pub rel_type: u32,
    pub addend: i64,
}

pub struct DeferredPushsectionFixup {
    pub sec_idx: usize,
    pub data_offset: usize,
    pub left_label: String,
    pub right_label: String,
    pub byte_size: usize, // 1 for .byte, 2 for .short
}

pub struct FuncAsmLayout {
    pub section: String,
    pub bytes: Vec<u8>,
    pub text_start: u64,
}
#[derive(Clone)]
pub struct PendingCodeRel {
    pub offset: u64,
    pub symbol: String,
    pub rel_type: u32,
    pub addend: i64,
}

pub enum VaListAddress {
    /// 命名变量 (局部或全局). codegen 内部按 is_global_not_local 分派.
    Named(String),
    /// va_list 地址已在寄存器 rcx 中 (来自指针解引用或参数退化).
    InReg,
    /// va_list 地址在 [r13 + offset] (来自结构体成员或数组下标).
    Lvalue(i32),
}

/// 聚合赋值**目标**的寻址方式。
///
/// 旧实现把目标固定成「一个有名字的变量」(``dst_name`` + ``dst_off`` 两个隐式
/// 参数), 于是 ``s.f = g()`` / ``a[i] = g()`` / ``*p = g()`` 这类**运行时地址**
/// 目标在 ``Expr::Assign`` 分发里根本进不到聚合路径, 落入恒 8 字节的标量 store。
/// 而聚合 rvalue 的值模型是**地址** (sret 缓冲 / 物化槽), 结果第一字被写成源
/// 地址、其余字保留栈上残值 —— 协程 awaiter 帧槽 >8 字节失效 (「多 quad 聚合值
/// 加载漏第二字」) 即此根因。
///
/// 把目标寻址方式收进枚举后, 目标只剩「怎么把地址放进寄存器」一个问题, 源侧的
/// 物化契约 (Call/sret/va_arg/_Complex/Vector/整体拷贝) 保持单一实现, 不再随
/// 目标形态分叉。
pub enum AggDst {
    /// 具名局部变量。``off`` = 帧槽 (历史 ``dst_off``); ``vla`` = VM struct/VLA
    /// 元数据槽 (其内容才是数据区基址, 历史 ``vla_offsets.get(name)``)。
    Local { off: i64, vla: Option<i64> },
    /// 全局变量: 只有符号名, 无帧偏移。
    Global(String),
    /// 运行时地址, 已由调用方存进帧槽 ``addr_slot`` (即 ``[r13 + addr_slot]``)。
    /// 与 [`Self::Global`] 同属「不可按帧偏移直接定址」一类, 因此所有
    /// 「先物化到临时缓冲再整块写回」的路径都对它们开放。
    Indirect { addr_slot: i64 },
}

impl AggDst {
    /// 可直接按帧偏移定址的目标 (只有 [`Self::Local`])。
    pub fn frame_off(&self) -> Option<i64> {
        match self {
            AggDst::Local { off, .. } => Some(*off),
            _ => None,
        }
    }

    /// 目标无法按帧偏移直接写: 必须先物化到临时缓冲, 再整块拷贝到真实地址。
    pub fn needs_staged(&self) -> bool {
        self.frame_off().is_none()
    }
}

#[derive(Clone)]
pub struct ParallelGlobalSnap {
    pub offset: u64,
    pub size: usize,
    pub section: u16,
    pub is_tls: bool,
    /// 声明类型。**必须跟着快照走**：worker 里拿 `Type::Int` 占位就是把「全局变量的
    /// 符号性/宽度」这个程序级事实丢在了并行路径外——实测 `_Bool g; … = g;` 在串行下发
    /// movzbl、在并行下发 movsbl。
    pub ty: Type,
    /// 已机化好的初始化字节（与 `GlobalVar::init` 同形）。少了它，worker 就无法像串行
    /// 那样从初值折叠。
    pub init: Option<Vec<u8>>,
    /// 该变量是否已经在数据段里有实体。发射点的分派读它，不能拿默认值凑。
    pub in_data_section: bool,
}

#[derive(Clone)]
pub struct ParallelEmitCtx {
    pub pic_local_symbols: Arc<HashSet<String>>,
    pub target: Target,
    pub relocatable: bool,
    pub function_sections: bool,
    pub emit_asm_text: bool,
    pub debug_level: u8,
    /// 优化档。并行发射下**必须**跟着快照下行：护栏读它，worker 里丢了它
    /// 就是「同一个源文件在并行/不并行两条路上产出不同字节」。
    pub opt_level: u8,
    pub emit_cfi: bool,
    pub bounds_check: bool,
    pub trapv: bool,
    pub kasan: bool,
    pub stack_depth_min: Option<u32>,
    pub fenv_access: bool,
    pub fp_contract: bool,
    pub cx_limited_range: bool,
    pub source_name: String,
    pub mir_program_sigs: Option<std::sync::Arc<crate::codegen::x86_64::mir::lower::ProgramSigs>>,
    /// Unified SSA→MIR handoff from optimizer (`Some(set)` = functions whose
    /// inner SSA passes run inside MIR; `None` = legacy AST-roundtrip path).
    pub(crate) ssa_pass_funcs: Option<std::sync::Arc<HashSet<String>>>,
    pub mir_tu_eligible: Option<bool>,
    pub line_map: std::sync::Arc<[LineSpan]>,
    pub globals_raw: std::sync::Arc<HashMap<String, GlobalVar>>,
    /// 静态局部变量的程序级地图（名字 mangle / 需运行时初始化集合）。
    /// 不下行时 worker 里 `is_static` 的局部走不了「实体在 data/bss」那条路，同一个
    /// 函数的字节比串行一大截（实测 `static_local_arrays.c` 串行 1458B /
    /// 并行 1610B）。主 cg 在 `pre_register_static_locals()` 回填之后才取本快照，
    /// 所以 worker 拿到的就是发射点实际读到的那一份。
    pub static_local_map: std::sync::Arc<crate::static_locals::StaticLocalMap>,
    /// 符号 → 段地址空间。并行发射下**必须**跟着快照走：否则 worker 里的
    /// `emit_global_load/store/addr` 查不到段，同一个源文件在“并行/不并行”两条路上
    /// 产出不同的字节 —— 那是比不发前缀更难查的错。
    pub global_seg: std::sync::Arc<HashMap<String, AddrSpace>>,
    pub variadic_funcs: std::sync::Arc<HashMap<String, bool>>,
    pub old_style_funcs: std::sync::Arc<std::collections::HashSet<String>>,
    pub nested_funcs: std::sync::Arc<HashMap<String, Vec<(String, i64)>>>,
    pub nested_func_renames: std::sync::Arc<HashMap<String, HashMap<String, String>>>,
    pub nested_func_parent: std::sync::Arc<HashMap<String, String>>,
    pub nested_tramp_offsets: std::sync::Arc<HashMap<String, i64>>,
    pub nested_chain_offsets: std::sync::Arc<HashMap<String, i64>>,
    pub nested_func_rename_counter: u32,
    pub func_param_types: std::sync::Arc<HashMap<String, Vec<Type>>>,
    /// 程序级符号事实的下行快照（与 `FuncEmitChunk::facts` 同一张字段表）。
    pub facts: SymbolFacts,
    pub error_attr_fns: std::sync::Arc<HashSet<String>>,
    pub global_homes:
        std::sync::Arc<HashMap<crate::symbol::Sym, (crate::location::Location, Type)>>,
    pub rodata: Vec<u8>,
    pub string_pool: HashMap<Vec<u8>, u64>,
    pub text_align: u64,
    /// 完整 struct/union 定义表（名字 → 字段内联的完整类型）。worker 用
    /// `Codegen::new` 重建时不带这张表，遇到「先前向声明、后定义」产生的不透明
    /// 命名 struct（字段为空）就无法补全成员偏移，`->field` 会静默退化为偏移 0。
    /// 故与 global_seg / static_local_map 一样必须跟着快照下行。
    pub complete_struct_types: std::sync::Arc<HashMap<String, Type>>,
    /// 本 worker 的 `.L` 内部标号命名空间基址。
    ///
    /// `Codegen::next_label` 是 `.L<n>` 唯一的号源 (见 `instructions::fresh_label`),
    /// 而 worker 用 `Codegen::new` 重建 ⇒ 默认全从 0 起号 ⇒ 合并时同名覆盖。
    /// 由 `emit_functions_parallel` 按 **slot 下标** 静态分配互不重叠的区间。
    pub label_base: u32,
    /// 本 worker 可消耗的标号数; 高水位 = `label_base + label_span`。
    pub label_span: u32,
    /// TU-wide 程序事实集（Arc 共享，worker 安装进线程局部后不再逐函数重算）。
    pub module_facts: Option<std::sync::Arc<crate::facts::ModuleFacts>>,
    /// 主实例已算好的程序级地址逸出集合，worker 直接继承。
    pub addr_escaped: std::sync::Arc<std::collections::HashSet<String>>,
    pub asm_operand_names: std::sync::Arc<std::collections::HashSet<String>>,
}

/// 一个住在 caller-saved 号里的自动绑定变量，它在帧内的**保存槽**。
///
/// 为什么存的是偏移而不是 `Spill(slot)`：发射侧存/取用的就是 `store_stack`/`load_stack`
/// 这两个按帧内偏移工作的函数（它们也是 `Location::Stack` 走的那两个），拿偏移就不必
/// 再造一个「谁会把槽序号翻译成偏移」的第二知道。翻译仍只有 `LayoutMap::spill_off` 一处。
#[derive(Debug, Clone)]
pub struct ExtHomeSave {
    /// 变量名（覆盖表与存/取都用它作键）
    pub name: String,
    /// 它的家（一定在 `AUTO_EXT_POOL` 里，否则不会进本表）
    pub reg: u8,
    /// 帧内保存槽偏移
    pub slot_off: i64,
    /// 存取宽度（按该变量的类型，不是按 8 字节默认）
    pub size: usize,
}

/// 一个局部变量在**本帧**里的位置（交给 DWARF 的唯一读数）。
///
/// 为什么需要它与它的采集点：以前 `-g` 下一个变量 DIE 都不发（`local_vars` 恒空），
/// 而 `src/ssa/regalloc.rs` 因此必须在 `-g` 下禁止寄存器家（DWARF 只能发栈槽位置，
/// 绑上去就是让调试器读一个从未写过的槽）。取消那条限制的前提就是本结构：
/// 「每个局部住在哪」由发射器在函数体生成完之后交付（那时 `homes` 与 `var_map`
/// 都是最终值），而不让 debug 侧自己再推一遍帧坐标 —— 那是第六个现场推算偏移的人。
#[derive(Debug, Clone)]
pub struct DebugVarLoc {
    pub name: String,
    /// 与 DWARF 的偏移基准无关：这里就是 `%r13 + off`（`Stack`）、物理寄存器（`Reg`）
    /// 或溢出槽序号（`Spill`）；换算（CFA 关系、DWARF 寄存器号）只发生在 `debug.rs` 那一侧。
    pub loc: crate::location::Location,
    /// 分段位置（loclist）：`[begin_pc, end_pc)` 这段 PC 上对象其实在 `loc` 里说的地方。
    ///
    /// 为什么必须能分段：区内家推迟一次存出时，那段区间里**真值在号里而不是在
    /// 栈槽上**；单 `loc` 会让调试器读一个从未写过的槽（点名的就是这件事）。
    /// 空表 ⇒ 本函数只有一个位置，与木结构存在前的产物逐字节相同。
    pub ranges: Vec<DebugVarRange>,
    pub ty: crate::ast::Type,
    pub decl_line: u32,
}

/// 一段 PC 区间上的位置（与 `debug::DwarfLocRange` 同形状，但不拿 DWARF 的注册号：
/// 发射侧只知道硬件号，换算只在 `debug.rs` 那一侧发生）。
#[derive(Debug, Clone, Copy)]
pub struct DebugVarRange {
    pub begin_pc: u64,
    pub end_pc: u64,
    pub loc: crate::location::Location,
}

#[derive(Clone)]
pub struct FuncEmitChunk {
    pub name: String,
    /// Diagnostics emitted while compiling this function in a parallel worker.
    /// Merged back into the main Codegen so e.g. MIR rejection errors (E0323)
    /// are not silently dropped by parallel codegen.
    pub diagnostics: Vec<crate::diagnostics::Diagnostic>,
    pub code: Vec<u8>,
    pub entry_offset: u64,
    pub size: u64,
    pub labels: HashMap<String, u64>,
    pub pending: Vec<PendingJump>,
    pub string_refs: Vec<(u64, Vec<u8>)>,
    pub float_refs: Vec<(u64, u64)>,
    pub x87_float_refs: Vec<(u64, u64)>,
    pub pending_func_rels: Vec<(u64, String)>,
    pub pending_code_rels: Vec<PendingCodeRel>,
    pub pending_func_addr_rels: Vec<(u64, String, bool)>,
    pub pending_data_rels: Vec<(u64, String)>,
    /// TLS（`__thread`）变量的 TPOFF32 引用（同 `Codegen` 同名字段）。
    ///
    /// **必须随 chunk 合并**: `-O2` 起默认走并行发射，worker 里的
    /// `emit_tls_rel_*` 把 disp32 位置记在自己的 `pending_tls_rels` 上；
    /// 不回程就是「指令已经是 `%fs:` 绝对寻址、重定位却丢了」—— disp32
    /// 停在占位 0，所有 TLS 变量都读写线程指针偏移 0（实测 `-O2` 下
    /// `__thread int a=5` 读回的是 TLS 块头部，多线程测试全红）。
    /// 尾字节表的具体形状见 `Codegen::pending_data_rel_tails`；chunk 合并时要跟着
    /// 基址重定位走，漏掉它等于让 `addl $imm, sym(%rip)` 又写偏一个立即数长度。
    pub pending_data_rel_tails: Vec<(u64, u8)>,
    pub pending_sib_data_rels: Vec<(u64, String)>,
    /// 带元素偏移的全局重定位 (数组型 static local 逐元素运行时初始化,
    /// 如 Lua 的 `static const void *disptab[] = {&&L_OP_*, ...}` 计算跳转表)。
    ///
    /// **必须随 chunk 合并**: 漏了它, 并行发射 (-O2 起) 里 worker 为跳转表各元素发的
    /// store 的重定位就永远回不到主 Codegen, disp32 停留在 `elem_off` 占位值上, 于是一条
    /// `mov %rax, disp32(%rip)` 落到 `rip + elem_off` —— 函数自己的 .text 里, 写只读文本
    /// 直接段错误 (Lua `luaV_execute` 的 disptab 初始化即此形状)。
    pub pending_data_rels_with_off: Vec<(u64, String, i32)>,
    /// MIR 全局地址折叠的无变址 RIP 相对访问（同 `Codegen` 同名字段）。
    /// **必须随 chunk 合并**：`-O2` 起默认并行发射，漏了它 worker 里折叠出的
    /// `mov sym+disp(%rip)` 的 disp32 永远停在编码期占位 0，读写的就不是符号了。
    pub pending_sym_rip_rels: Vec<(u64, String, i32, u8)>,
    /// TLS（local-exec）引用。**必须随 chunk 合并**（`D795`）：漏了它，worker 发的
    /// `movq %fs:0` / `addq $sym@tpoff` / `mov %reg, %fs:sym@tpoff` 的重定位回不到主
    /// Codegen，imm32/disp32 字段停在占位 0 上 ⇒ 所有 TLS 访问都落到「线程指针 + 0」，
    /// 读回的是 TCB 而不是一般对象（值错，不报错）。
    pub pending_tls_rels: Vec<(u64, String, i32)>,
    pub label_addr_refs: Vec<(u64, String)>,
    pub pending_custom_sec_rels: Vec<CustomSecRel>,
    pub pushsection_code_ranges: Vec<(u64, u64, usize, u64)>,
    /// pushsection 标号的节内坐标，必须在合并 chunk 时按 `sec_map` + 数据尾偏移重映射。
    ///
    /// 不带回主 Codegen 的话，并行发射（`-O2` 起）里 `.altinstr_replacement` 的 `774:`/`775:`
    /// 就查不到节内坐标，`.long 774f - .` 的重定位加数只能退回 `.text` 反查，ALTERNATIVE
    /// 条目会指到替换代码以外的字节上。
    pub pushsection_label_offsets: HashMap<String, (usize, u64)>,
    /// 内联 asm RIP-relative 引用内部标号的待结算表（同 `Codegen` 同名字段）。
    pub pending_asm_internal_symdisp_rels: Vec<(u64, String)>,
    /// 内联 asm「符号位移 + 寄存器基址」的 disp32 待结算表（同 `Codegen` 同名字段）。
    /// **必须随 chunk 合并**，且位置在 chunk 内已基址重定位。
    pub pending_asm_abs32_rels: Vec<(u64, String, i32)>,
    pub extra_sections: Vec<elf::ElfSection>,
    pub custom_sec_indices: HashMap<String, usize>,
    /// C++ 零成本异常: 本 chunk 函数的 **CFI 事实**。
    ///
    /// 必须随 chunk 一并合并: 不合并则主 Codegen 没有该函数的序言/寄存器信息,
    /// `cfi_ops_for` 只能退回旧的同一段常量 CFA 规则 —— 并行与串行产物因此
    /// 字节不同 (不可复现), 且错规则会让 unwinder 走不出本帧。
    pub func_cfi: Option<crate::codegen::x86_64::eh_tables::FuncCfi>,
    /// C++ 零成本异常: 本 chunk 函数的受保护调用点归档 (`compile_func` 已在
    /// worker 内归档, 偏移相对 chunk 代码起点, 合并时加上落位基址)。
    pub eh_funcs: Vec<crate::codegen::x86_64::eh_tables::EhFuncInfo>,
    pub disasm_calls: HashMap<u64, String>,
    /// 本 chunk 函数的「局部 → 位置」表（只在 `-g` 下非空）。不随 chunk
    /// 带回，并行 `-g` 构建里由 worker 发的那些函数就一个变量 DIE 都没有 ——
    /// 函数级事实只存在于主 Codegen，所以必须带。
    pub debug_var_facts: Vec<(String, Vec<DebugVarLoc>)>,
    /// 本 chunk 采集的**行号条目**（只在 `-g` 下非空），PC 相对 chunk 代码起点。
    ///
    /// 三张表都必须带回：`-O2` 起默认走并行发射（`cli.rs` 的 `opt >= 2`），而
    /// `.debug_line` 只由主 Codegen 的这三张表拼装（`backend.rs::build_debug_sections`）。
    /// 不带回就是「`-g -O0` 有语句行、`-g -O2` 整张表退化成每函数一行」——`break file.c:N`
    /// 在被放开寄存器家的那一档（`-g -O2`）里全部绑不上，与 `debug_var_facts`
    /// 同一族（函数级事实只存在于 worker，没有回程）。
    pub stmt_line_entries: Vec<(u64, u32)>,
    pub asm_line_entries: Vec<(u64, u64, u32)>,
    pub asm_insn_debug_entries: Vec<(u64, u32, u16)>,
    /// worker 采集的内联汇编指令日志 (chunk 相对 pc), 回主 Codegen 合并。
    pub(crate) asm_insn_log: Vec<(u64, Insn)>,
    /// worker 发射的内联汇编「编不出」透传记录 (文件/行级事实, 无需坐标换算)。
    ///
    /// 不带回就是静默误编译：`--asm-fallback=error`（默认）靠 `asm_passthrough`
    /// 非空才报 E0311，worker 里丢掉的记录不会上行，于是一整行汇编被默默当作
    /// 0 字节，产物照发、退出码照 0。实测内核 `arch/x86/kernel/fpu/core.c`：
    /// `xsave64`/`xsaveopt64` 未被后端认识时，ALTERNATIVE 条目的原文长/替换长
    /// 都算成 0，要到 `ld -r vmlinux.o` 之后的 objtool 才暴光。
    pub asm_passthrough: Vec<crate::codegen::shared::asm_source::AsmPassthroughRecord>,
    /// 透传文本区 (chunk 相对 pc)，合并时按 `base` 平移。
    pub asm_passthrough_regions: Vec<(u64, Vec<String>)>,
    /// worker 采集的原生 C 指令记录 (chunk 相对 pc), 合并时加 base。
    pub(crate) insn_records: Vec<(u64, Insn)>,
    /// 临时统计 (worker 副本).
    pub(crate) emit_insn_stats: std::collections::HashMap<String, usize>,
    pub(crate) emit_insn_gas_hits: std::collections::HashMap<bool, usize>,
    /// rodata 增量：chunk 编译期间新增的 rodata 数据
    pub new_rodata: Vec<u8>,
    /// chunk 开始时的 rodata 大小 (用于计算增量)
    pub rodata_base: u64,
    /// 本 chunk **新登记**的内部化条目 `(内容键, chunk 局部 rodata 偏移)`，按偏移升序。
    ///
    /// 串行发射下「谁第一次写到这个键，谁就定字节位置」，
    /// 而 worker 只看见自己的 `string_pool` 快照 ⇒ 跨 worker 重复的字符串各自落一份
    /// 字节、并且主 Codegen 的 `string_pool` 根本不知道有这回事（于是 `compile_rel`
    /// 末尾那趟「把 `string_refs` 里的键补进 rodata」又加第三份）。回传这张表，
    /// 合并阶段就能按 **源码序重放**「字节落位 + 按内容键去重」这件事本身，
    /// 并把引用里那些按偏移的读数从 chunk 局部坐标映射到最终坐标（N10）。
    /// 必须按偏移升序：`HashMap` 的迭代序随运行变化，直接遍历它会让产物依赖哈希随机度。
    pub pool_add: Vec<(Vec<u8>, u64)>,
    /// `-mrecord-mcount`: 本 chunk 内的 `__fentry__` 调用点 (chunk 相对 pc)。
    ///
    /// **必须随 chunk 合并**: `-O2` 起默认走并行发射, worker 里的
    /// `emit_mcount_loc_entry` 把位置记在自己的 `mcount_loc_entries` 上;
    /// 不回程就是「插了桩、`__mcount_loc` 却是空的」—— ftrace 一个站点也没有
    /// (`recordmcount`/`static_call` 都靠这张表), 而链接期不会报错，故障直到
    /// 运行时才显形。合并时按 `base` 平移，与 `stmt_line_entries` 同一换算。
    pub mcount_loc_entries: Vec<u64>,
    /// 本 chunk 内联 asm 里 `.globl`/`.global` 点名的符号（同 `Codegen` 同名字段）。
    ///
    /// **必须随 chunk 回程**：内核 `arch/x86/include/asm/xen/hypercall.h:97`
    /// `__ADDRESSABLE_xen_hypercall` 把 `.global __SCK__xen_hypercall` 写在
    /// **函数内联 asm** 里，而 `-O2` 起默认走并行发射 —— worker 的这张表不回程
    /// 就等于那条 `.global` 被静默吃掉，objtool 的 static_call 校验查不到键
    /// （`can't find static_call_key symbol`，实测 arch/x86/xen/time.o）。
    pub global_asm_exports: std::collections::HashSet<String>,
    /// 本 chunk 内联 asm 里 `.type name,@function` 声明过的符号（同上，必须回程）。
    pub asm_func_symbols: std::collections::HashSet<String>,
    /// 本 chunk 的 `.L` 标号区间基址 / 容量 / 实际用量。
    ///
    /// `label_used > label_span` 意味着本函数越进了下一个 slot 的命名空间,
    /// 合并后两个函数的同名 `.L<n>` 会互相覆盖 —— 必须报错, 不能静默降级。
    pub label_base: u32,
    pub label_span: u32,
    pub label_used: u32,
    /// worker 侧新增的程序级符号事实（上行回传）。
    ///
    /// 不回传 ⇒ 主 Codegen 的 `defined_funcs` 里没有嵌套函数，ELF 侧把它当外部
    /// 符号发成 UND，链接期 `undefined reference to 'inner_parent.0'`；`func_sizes`
    /// 缺失则符号 size 退回 `compute_func_size_fallback`。
    pub facts: SymbolFacts,
}

/// 跨函数共享、且在 `compile_func` 期间还会**新增**的程序级符号事实。
///
/// 为什么收成一张表而不是散字段：并行发射的病根就是「worker 新增的事实没有
/// 回程」，而散字段意味着下行快照、worker 重建、chunk 结构、合并四处各自记住一份
/// 「哪几个字段算程序级」。下行与上行共用这一个类型，将来新增一条事实只有一处可漏。
#[derive(Clone, Default)]
pub struct SymbolFacts {
    /// 本 TU 中有函数体的函数名（含嵌套函数的唯一名）
    pub defined_funcs: std::sync::Arc<HashSet<String>>,
    /// 函数名 → 代码大小（嵌套函数的 size 只有编译它的那个 worker 知道）
    pub func_sizes: std::sync::Arc<HashMap<String, u64>>,
}

impl Codegen {
    /// 取当前程序级符号事实的快照（并行发射下行的那一份）。
    pub(in crate::codegen::x86_64) fn capture_symbol_facts(&self) -> SymbolFacts {
        SymbolFacts {
            defined_funcs: self.defined_funcs.clone(),
            func_sizes: self.func_sizes.clone(),
        }
    }

    /// 合并 worker 带回的程序级符号事实：**只插缺的**。
    ///
    /// 这个语义成立的前提是「所有 worker 都从同一份快照出发，且每个函数只会被
    /// 一个 worker 编译」⇒ 两侧同名键的值必然相同，谁先落表都一样。
    pub(in crate::codegen::x86_64) fn merge_symbol_facts(&mut self, facts: &SymbolFacts) {
        for name in facts.defined_funcs.iter() {
            std::sync::Arc::make_mut(&mut self.defined_funcs).insert(name.clone());
        }
        for (name, size) in facts.func_sizes.iter() {
            std::sync::Arc::make_mut(&mut self.func_sizes)
                .entry(name.clone())
                .or_insert(*size);
        }
    }
}

impl Codegen {
    pub fn new(target: Target) -> Self {
        // 自 monolith 恢复: -fpatchable-function-entry 的 (N,M) 来自 target 描述,
        // 迁移期间此处丢失导致函数符号 value 不再跳过 patchable 前缀。
        let patchable_function_entry = target.patchable_function_entry;
        Self {
            code: vec![],
            entry: 0,
            target,
            labels: Default::default(),
            pending: vec![],
            next_label: 0,
            var_map: HashMap::new(),
            loop_continue: None,
            loop_break: None,
            break_targets: Vec::new(),
            rodata: vec![],
            string_pool: HashMap::new(),
            string_refs: vec![],
            float_refs: vec![],
            x87_float_refs: vec![],
            ubsan_lea_refs: vec![],
            ubsan_ptr_refs: vec![],
            globals_raw: std::sync::Arc::new(HashMap::new()),
            global_seg: std::sync::Arc::new(HashMap::new()),
            local_addr_seg: HashMap::new(),
            compound_lit_cache: HashMap::new(),
            frame_layout: crate::codegen::x86_64::abi::layout::LayoutMap::unresolved(),
            expr_depth: 0,
            late_site_seq: 0,
            late_slot_budget: 0,
            max_vec_bytes: 0,
            needs_cx_band: false,
            max_cx_bytes: 0,
            bf_rmw_max_depth: 0,
            frame_slot_cache: HashMap::new(),
            vec_perm_level: 0,
            late_slot_used: 0,
            late_var_cursor: 0,
            frame_planned: false,
            reg_homed_names: std::collections::HashSet::new(),
            local_scope_names: std::collections::HashSet::new(),
            eval_holding: None,
            peep_last: None,
            peep_prev: None,
            tail_jmp: None,
            cmp_flags_token: false,
            value_is_dead: false,
            cmp_flags_granted: false,
            stage_reserved: 0,
            last_cmp: None,
            block_state: Default::default(),
            l1_depth: 0,
            l1_dead_ranges: Vec::new(),
            l1_dropped: 0,
            l1_dry: None,
            l1_ordinal: 0,
            l1_trace: Vec::new(),
            l1_forward: std::collections::HashMap::new(),
            l1_lea_drop: std::collections::HashSet::new(),
            l1_movslq_drop: std::collections::HashSet::new(),
            l1_mem_replace: std::collections::HashMap::new(),
            l1_collect: false,
            volatile_frames: HashSet::new(),
            frame_guard: crate::frame_guard::FrameGuard::default(),
            a2_no_inherit: false,
            a2_incoming: HashMap::new(),
            a2_seen: HashMap::new(),
            a2_snap: HashMap::new(),
            region: Default::default(),
            escaped_frames: HashSet::new(),
            dangling_prefix: 0,
            volatile_locals: HashMap::new(),
            volatile_slots_overflow: false,
            auto_homes: HashMap::new(),
            home_overrides: HashMap::new(),
            ext_home_saves: Vec::new(),
            asm_call_window: 0,
            max_expr_depth: 0,
            temp_slots: 0,
            callee_plan: 0x0F,
            var_map_total_slots: 0,
            vla_offsets: HashMap::new(),
            vla_total_size: 0,
            vm_struct_size_slots: HashMap::new(),
            vm_off_scratch: Vec::new(),
            cur_func_has_vla: false,
            cur_func_has_alloca: false,
            disptab_base_reg_sym: None,
            cur_func_is_naked: false,
            bf_rmw_depth: 0,
            stack_shift: 0,
            rsp_below_frame_line: None,
            asm_sets_direction: false,
            vector_op_slot: 1,
            cur_func_over_align: 0,
            cur_func_anchor_off: 0,
            cur_func_do_align: false,
            func_canary: false,
            relocatable: false,
            function_sections: false,
            patchable_function_entry,
            symbols: vec![],
            sym_index: HashMap::new(),
            pic_local_symbols: Arc::default(),
            relocations: vec![],
            pending_func_rels: vec![],
            pending_code_rels: vec![],
            pending_func_addr_rels: vec![],
            defined_funcs: std::sync::Arc::new(HashSet::new()),
            error_attr_fns: std::sync::Arc::new(HashSet::new()),
            pending_data_rels: vec![],
            pending_data_rel_tails: HashMap::new(),
            pending_data_rels_with_off: vec![],
            pending_sib_data_rels: vec![],
            pending_sym_rip_rels: vec![],
            data_section: vec![],
            bss_size: 0,
            tdata_section: vec![],
            tbss_size: 0,
            tdata_align: 8,
            tbss_align: 8,
            exec_text_size: 0,
            pending_tls_rels: vec![],
            text_align: 16,
            data_align: 8,
            bss_align: 8,
            extra_sections: vec![],
            custom_sec_indices: HashMap::new(),
            func_sizes: std::sync::Arc::new(HashMap::new()),
            asm_measuring: false,
            asm_skip_measure: HashMap::new(),
            eh_sites: Vec::new(),
            eh_funcs: Vec::new(),
            func_cfi: HashMap::new(),
            cur_prologue_end: 0,
            eh_lsda_offsets: HashMap::new(),
            eh_lsda_relocs: Vec::new(),
            eh_except_sec_idx: None,
            variadic_funcs: std::sync::Arc::new(HashMap::new()),
            old_style_funcs: std::sync::Arc::new(std::collections::HashSet::new()),
            variadic_named_params: 0,
            variadic_named_gp: 0,
            variadic_named_fp: 0,
            variadic_overflow_offset: 16,
            variadic_reg_save_offset: 0,
            current_sret_offset: None,
            sret_watermark: 0,
            sret_site_log: Vec::new(),
            sret_region_base: 0,
            asm_pending_sret_mark: None,
            nested_funcs: std::sync::Arc::new(HashMap::new()),
            nested_func_renames: std::sync::Arc::new(HashMap::new()),
            nested_func_parent: std::sync::Arc::new(HashMap::new()),
            nested_tramp_offsets: std::sync::Arc::new(HashMap::new()),
            nested_chain_offsets: std::sync::Arc::new(HashMap::new()),
            nested_func_rename_counter: 0,
            current_func_name: String::new(),
            static_local_label_owner: None,
            static_local_init_self: None,
            current_func_ret_ty: Type::Int,
            static_local_map: std::sync::Arc::new(crate::static_locals::StaticLocalMap::default()),
            static_visible: HashMap::new(),
            static_scope_undo: Vec::new(),
            real_global_names: std::collections::HashSet::new(),
            func_param_types: std::sync::Arc::new(HashMap::new()),
            current_func_is_nested: false,
            local_labels: std::collections::HashSet::new(),
            nonlocal_parent_frame: None,
            current_returns_nonnull: false,
            current_is_noreturn: false,
            current_no_instrument: false,
            static_chain_offset: 0,
            upvar_offsets: HashMap::new(),
            upvar_chain_depth: HashMap::new(),
            upvar_intermediate_offsets: HashMap::new(),
            label_addr_refs: vec![],
            homes: HashMap::new(),
            addr_escaped: std::sync::Arc::new(std::collections::HashSet::new()),
            addr_escaped_done: false,
            asm_operand_names: std::sync::Arc::new(std::collections::HashSet::new()),
            asm_operand_names_done: false,
            global_homes: std::sync::Arc::new(HashMap::new()),
            pending_data64_rels: vec![],
            pending_data_textlabel_rels: vec![],
            pending_rodata_rels: vec![],
            pending_label_diff_rels: vec![],
            data_relocations: vec![],
            cleanup_vars: vec![],
            cold_arms: vec![],
            cold_merged: 0,
            extra_rela_sections: vec![],
            comdat_groups: vec![],
            pending_debug_info_relocs: vec![],
            debug_var_facts: Vec::new(),
            debug_loc_windows: Vec::new(),
            pushsection_stack: vec![],
            section_stack: vec![],
            section_active: false,
            pending_custom_sec_rels: vec![],
            pushsection_exec_stack: vec![],
            pushsection_code_ranges: vec![],
            custom_func_move_ranges: vec![],
            pushsection_label_offsets: HashMap::new(),
            deferred_pushsection_fixups: vec![],
            pending_asm_internal_symdisp_rels: vec![],
            pending_asm_abs32_rels: vec![],
            emit_asm_text: false,
            debug_level: 0,
            opt_level: 0,
            emit_cfi: false,
            bounds_check: false,
            trapv: false,
            kasan: false,
            stack_depth_min: None,
            fenv_access: false,
            fp_contract: false,
            cx_limited_range: false,
            asm_directives: vec![],
            asm_directives_at: vec![],
            disasm_calls: HashMap::new(),
            disasm_data: HashMap::new(),
            global_asm_exports: HashSet::new(),
            asm_func_symbols: HashSet::new(),
            asm_last_text_label: None,
            func_asm_layout: HashMap::new(),
            asm_line_entries: Vec::new(),
            asm_insn_debug_entries: Vec::new(),
            asm_insn_log: Vec::new(),
            insn_records: Vec::new(),
            emit_insn_stats: std::collections::HashMap::new(),
            emit_insn_gas_hits: std::collections::HashMap::new(),
            stmt_line_entries: Vec::new(),
            asm_passthrough: Vec::new(),
            asm_passthrough_regions: Vec::new(),
            asm_line_rejected: false,
            current_asm_line: 0,
            current_asm_src_line: 0,
            current_asm_text: String::new(),
            diagnostics: Vec::new(),
            line_map: std::sync::Arc::from(Vec::<LineSpan>::new()),
            source_name: String::new(),
            mir_program_sigs: None,
            ssa_pass_funcs: None,
            mir_tu_eligible: None,
            mir_probe_only: false,
            mir_probe_succeeded: false,
            mir_suppress: false,
            parallel_codegen: false,
            rodata_string_init_globals: vec![],
            rodata_string_slots: vec![],
            pending_data_rodata_rels: vec![],
            mcount_loc_entries: vec![],
            asm_label_map: HashMap::new(),
            tls_var_models: HashMap::new(),
            // 寄存器占用真源（逐函数复位见 `reset_reg_tracker`）
            reg_bank: crate::codegen::x86_64::abi::regbank::RegBank::new(),
            callee_save_patch_sites: vec![],
            // 嵌套函数 trampoline
            trampoline_slots: HashMap::new(),
            trampoline_total_size: 0,
            // Function Alignment lookup for __alignof__(func)
            func_alignments: HashMap::new(),
            // 完整 struct/union 定义映射 (前向引用解析)
            complete_struct_types: std::sync::Arc::new(HashMap::new()),
            // IFUNC / CPUID 合成：展开产物在 `compile_rel` 尾部消费
            ifunc_synth: Vec::new(),
            ifunc_defs: Vec::new(),
            cpu_builtin_used: false,
            cpu_model_registered: false,
        }
    }

    pub fn compile_module(&mut self, module: &crate::ir::Module) {
        let prog = module.source();
        self.ssa_pass_funcs = module
            .ssa_pass_funcs
            .as_ref()
            .map(|s| std::sync::Arc::new(s.clone()));
        self.fenv_access = prog.fenv_access;
        self.fp_contract = prog.fp_contract;
        self.cx_limited_range = prog.cx_limited_range;
        // 构建完整 struct/union 定义映射 (用于解析前向引用导致的不完整类型)
        std::sync::Arc::make_mut(&mut self.complete_struct_types).clear();
        for decl in &prog.decls {
            match decl {
                Decl::StructDef(sd) if !sd.fields.is_empty() => {
                    let fields: Arc<Vec<Field>> = Arc::new(sd.fields.clone());
                    let align = Type::aggregate_align_from_offsets(&sd.fields);
                    std::sync::Arc::make_mut(&mut self.complete_struct_types).insert(
                        sd.name.name.to_string(),
                        Type::Struct(
                            crate::symbol::Sym::intern(&sd.name.name),
                            fields,
                            align,
                            false,
                            sd.may_alias,
                        ),
                    );
                },
                Decl::UnionDef(sd) if !sd.fields.is_empty() => {
                    let fields: Arc<Vec<Field>> = Arc::new(sd.fields.clone());
                    let align = Type::aggregate_align_from_offsets(&sd.fields);
                    std::sync::Arc::make_mut(&mut self.complete_struct_types).insert(
                        sd.name.name.to_string(),
                        Type::Union(
                            crate::symbol::Sym::intern(&sd.name.name),
                            fields,
                            align,
                            false,
                            sd.may_alias,
                        ),
                    );
                },
                Decl::Typedef { ty, .. } => {
                    // typedef struct S { ... } S; 形式: 提取内层 struct/union
                    if let Type::Struct(name, fields, align, reverse_sso, may_alias) = ty {
                        if !fields.is_empty() {
                            std::sync::Arc::make_mut(&mut self.complete_struct_types).insert(
                                name.to_string(),
                                Type::Struct(
                                    *name,
                                    fields.clone(),
                                    *align,
                                    *reverse_sso,
                                    *may_alias,
                                ),
                            );
                        }
                    } else if let Type::Union(name, fields, align, reverse_sso, may_alias) = ty {
                        if !fields.is_empty() {
                            std::sync::Arc::make_mut(&mut self.complete_struct_types).insert(
                                name.to_string(),
                                Type::Union(
                                    *name,
                                    fields.clone(),
                                    *align,
                                    *reverse_sso,
                                    *may_alias,
                                ),
                            );
                        }
                    }
                },
                _ => {},
            }
        }
        // 检查 __attribute__((error/warning/deprecated)): 扫描所有函数声明
        // 如果函数体中调用了这些函数，发射诊断信息
        let diag_fns: Vec<AttrDiagFn> = prog
            .decls
            .iter()
            .filter_map(|d| {
                if let Decl::Func(f) = d {
                    if f.error_msg.is_some()
                        || f.warning_msg.is_some()
                        || f.deprecated_msg.is_some()
                    {
                        return Some((
                            f.name.name.as_str(),
                            f.error_msg.as_deref(),
                            f.warning_msg.as_deref(),
                            f.deprecated_msg.as_deref(),
                        ));
                    }
                }
                None
            })
            .collect();
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                // 扫描函数体对被标记 error/warning/deprecated 函数的调用
                // (自 monolith 3604 恢复: 迁移期间此行丢失, diag_fns 闲置)
                if let Some(body) = &f.body {
                    Self::check_attr_diagnostics(&body.items, &diag_fns, &f.name.name);
                }
                // 记录 __attribute__((error)) 函数名，调用时发射 ud2
                if f.error_msg.is_some() {
                    std::sync::Arc::make_mut(&mut self.error_attr_fns)
                        .insert(f.name.name.to_string());
                }
            }
        }
        // 预扫描：收集函数对齐信息 for __alignof__(func)
        self.func_alignments.clear();
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                self.func_alignments
                    .insert(f.name.name.to_string(), f.alignment.unwrap_or(8).max(1));
            }
        }
        // 预扫描: 记录每个函数的变参性。
        //
        // 为什么现在也要记 `false`：调用序列里那句 `mov $N, %al` 是 SysV 给**变参**被调方
        // 用的（告诉它几个 xmm 寄存器装了参数）。只知道「查不到」时不能省，而本表以前只存
        // `true` 条目，等于「所有已知非变参函数也被当成可能读 %al」。实测 `luaV_execute`
        // 因此多了 250 条两字节指令，全在分派热路径上。
        //
        // 但「记 `false`」的门槛必须是**看过原型**：
        //   * 有体（定义）⇒ 参数表就是真的；
        //   * 无体但 params 非空 ⇒ 带原型的声明；
        //   * 无体且 params 为空 ⇒ 可能是 K&R 风格的 `int foo();`（参数 unspecified，
        //     旧代码里这种被调方可以读 %al）⇒ **不记**，退回照旧发那条 mov。
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                Self::register_func_sig(f, std::sync::Arc::make_mut(&mut self.func_param_types));
                if f.is_variadic {
                    std::sync::Arc::make_mut(&mut self.variadic_funcs)
                        .insert(f.name.name.to_string(), true);
                } else if !f.is_old_style && (f.body.is_some() || !f.params.is_empty()) {
                    std::sync::Arc::make_mut(&mut self.variadic_funcs)
                        .insert(f.name.name.to_string(), false);
                }
                if f.is_old_style {
                    std::sync::Arc::make_mut(&mut self.old_style_funcs)
                        .insert(f.name.name.to_string());
                }
                if let Some(body) = &f.body {
                    let mut nested = Vec::new();
                    Self::collect_nested_funcs(&body.items, &mut nested);
                    for nf in nested {
                        Self::register_func_sig(
                            &nf,
                            std::sync::Arc::make_mut(&mut self.func_param_types),
                        );
                        if nf.is_old_style {
                            std::sync::Arc::make_mut(&mut self.old_style_funcs)
                                .insert(nf.name.name.to_string());
                        }
                    }
                    // 嵌套函数的唯一符号名在此一次性预分配（以**唯一名**进
                    // `nested_funcs`），发射期只查不分配：并行下 worker 改不了全局
                    // 计数，也不把新登记的事实带回来。
                    self.prescan_nested_names(&body.items, &f.name.name);
                }
            }
        }
        if self.target.pic {
            self.pic_local_symbols = Arc::new(
                prog.decls
                    .iter()
                    .filter_map(|decl| {
                        let (name, local, vis) = match decl {
                            Decl::Var(v) => (&v.name.name, v.is_static, &v.visibility),
                            Decl::Func(f) => (&f.name.name, f.is_static, &f.visibility),
                            _ => return None,
                        };
                        (local || Self::parse_visibility(vis) != elf::STV_DEFAULT)
                            .then(|| name.to_string())
                    })
                    .collect(),
            );
        }
        // 预扫描: 收集 GNU asm label 映射 (C 名 → asm("label"))
        // 同时收集 TLS 变量访问模型
        for decl in &prog.decls {
            match decl {
                Decl::Func(f) => {
                    if let Some(ref label) = f.asm_label {
                        self.asm_label_map
                            .insert(f.name.name.to_string(), label.clone());
                    }
                },
                Decl::Var(v) => {
                    if let Some(ref label) = v.asm_label {
                        self.asm_label_map
                            .insert(v.name.name.to_string(), label.clone());
                    }
                    if v.is_thread_local {
                        if let Some(ref model) = v.tls_model {
                            self.tls_var_models
                                .insert(v.name.name.to_string(), model.clone());
                        }
                    }
                    // 段寄存器限定符加在**对象本体**上（`__seg_gs int gv;`）：那是符号的
                    // 属性，不挂在任何表达式的类型上，所以只能在此处进表。与 TLS 是两条
                    // 独立的轴（上面 `is_thread_local` 那支不干涉本支）。
                    if v.addr_space.is_segment() {
                        std::sync::Arc::make_mut(&mut self.global_seg)
                            .insert(v.name.name.to_string(), v.addr_space);
                    }
                },
                _ => {},
            }
        }
        // `register asm` 的绑定判据要读这张表，而 `compile_rel` 里就要给定 file-scope
        // 家 —— 必须早于它收齐（并行 worker 由 `compile_func` 自己补收）。
        self.collect_asm_operand_names(prog);
        if self.relocatable {
            self.compile_rel(prog);
        } else {
            self.compile_exec(prog);
        }
    }

    /// 收集函数体内 `static` 局部变量的段限定，以 **mangled 名**进 `global_seg`。
    ///
    /// 为什么不能走上面那个 file-scope 循环：函数体里的 `static __seg_fs int x;` 在
    /// `globals_raw` / 发射侧都以 `.Lsl<N>.<func>.<x>` 登记（`resolve_global_key` 把源名
    /// 映到 mangled 名），用源名进表永远查不到 —— 那是“看起来接了、其实没接”。
    /// 本 pass 必须跑在 `analyze_static_locals` 之后（要靠它提供 mangled 名）。
    fn collect_static_local_segments(&mut self, prog: &Program) {
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                if let Some(body) = &f.body {
                    let found = Self::collect_seg_statics(body);
                    for (src, addr) in found {
                        // 同名 static 在本函数里可以有多份: **每一份**都要登记段限定。
                        // 只按「最后声明」那一份登记的话, 前面那张表的寻址会丢掉
                        // 段前缀 —— 段限定是逐符号属性, 不是逐名字属性。
                        let names: Vec<String> = self
                            .static_local_map
                            .func_static_locals(&f.name.name)
                            .iter()
                            .filter(|i| i.source_name == src)
                            .map(|i| i.mangled_name.clone())
                            .collect();
                        for m in names {
                            std::sync::Arc::make_mut(&mut self.global_seg).insert(m, addr);
                        }
                    }
                }
            }
        }
    }

    /// 递归收集一个块（含 switch 分支与嵌套函数体）里带段限定的 `static` 声明。
    /// 只读 AST，返回 (源名, 地址空间)；避开 `&mut self` 重入借用的同时少一处可变状态。
    fn collect_seg_statics(b: &crate::ast::Block) -> Vec<(String, AddrSpace)> {
        let mut out = Vec::new();
        for item in &b.items {
            match item {
                crate::ast::BlockItem::Decl(Decl::Var(v)) => {
                    if v.is_static && v.addr_space.is_segment() {
                        out.push((v.name.name.to_string(), v.addr_space));
                    }
                },
                crate::ast::BlockItem::Decl(Decl::Func(nf)) => {
                    // 嵌套函数体里的 static 同样要 cover（发射时归属那个嵌套函数）
                    if let Some(body) = &nf.body {
                        out.extend(Self::collect_seg_statics(body));
                    }
                },
                crate::ast::BlockItem::Stmt(s) => out.extend(Self::collect_seg_statics_of_stmt(s)),
                // StructDef/UnionDef/EnumDef/Typedef 等声明不含对象本体
                _ => {},
            }
        }
        out
    }

    /// 语句里的子块/子语句递归（非块状语句包一层不会找到声明，直接返回空）。
    fn collect_seg_statics_of_stmt(s: &crate::ast::Stmt) -> Vec<(String, AddrSpace)> {
        use crate::ast::Stmt;
        match s {
            Stmt::Block { b, .. } => Self::collect_seg_statics(b),
            Stmt::Switch { cases, .. } => {
                let mut out = Vec::new();
                for c in cases {
                    out.extend(Self::collect_seg_statics(&c.body));
                }
                out
            },
            Stmt::If { then_, else_, .. } => {
                let mut out = Self::collect_seg_statics_of_stmt(then_);
                if let Some(e) = else_ {
                    out.extend(Self::collect_seg_statics_of_stmt(e));
                }
                out
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                Self::collect_seg_statics_of_stmt(body)
            },
            Stmt::Label { stmt, .. } => Self::collect_seg_statics_of_stmt(stmt),
            _ => Vec::new(),
        }
    }

    /// 文件作用域同名对象的声明合并（C11 6.9.2p2）：同一 TU 里一个对象可以有
    /// 任意多个 tentative definition（`int g;`），外加至多一个带初始化器的定义。
    /// 它们描述的是同一个对象——只分配一次存储，初值取那个真定义。
    ///
    /// 旧实现逐个 `Decl::Var` 分配存储并 `insert` 到 `globals_raw`：后者覆盖前者，
    /// 存储槽也跟着换。于是 `static int g; static int g = 1; static int g;` 落成两份
    /// 存储，符号指向最后那个零初始化槽，`g` 读到 0（gcc 读到 1）。TLS 版同理，
    /// 对应 GCC 用例 torture/tls/thr-init-2.c。
    ///
    /// 返回「该由哪一次声明分配存储」的下标集合。规则：带初始化器的定义优先；
    /// 都只是 tentative 时取最后一个（与旧行为一致，避免无谓的布局漂移）。
    fn effective_global_defs(prog: &Program) -> HashSet<usize> {
        let mut chosen: HashMap<&str, usize> = HashMap::new();
        for (i, decl) in prog.decls.iter().enumerate() {
            let Decl::Var(v) = decl else { continue };
            // 纯声明（`extern int x;`）不分配存储，两条路径都另有处理，不参与挑选。
            if v.is_extern && v.init.is_none() {
                continue;
            }
            let seen = chosen.get(v.name.name.as_str()).copied();
            match seen {
                None => {
                    chosen.insert(v.name.name.as_str(), i);
                },
                Some(pi) => {
                    // 前一次已带初始化器时保留它（重复定义由诊断负责），否则后者接管：
                    // tentative→tentative 取最后一个，tentative→真定义 必须取真定义。
                    let prev_has_init = matches!(&prog.decls[pi], Decl::Var(p) if p.init.is_some());
                    if !prev_has_init {
                        chosen.insert(v.name.name.as_str(), i);
                    }
                },
            }
        }
        chosen.values().copied().collect()
    }

    /// 把变量别名登记到目标的 GlobalVar 名下：别名的偏移/段/尺寸就是目标的。
    ///
    /// `globals_raw` 是全局对象地址与尺寸的唯一真源，别名缺席时函数体里的
    /// 访问会退化成隐式局部（栈槽），读到栈垃圾。别名链（A→B→a）迭代到
    /// 不动点；目标不在本 TU（外部符号）的别名仍按外部引用登记。
    fn resolve_var_aliases(&mut self, aliases: Vec<(String, String, Type)>) {
        let mut pending = aliases;
        while !pending.is_empty() {
            let mut progress = false;
            pending.retain(|(alias, target, _)| {
                let Some(g) = self.globals_raw.get(target).cloned() else {
                    return true;
                };
                std::sync::Arc::make_mut(&mut self.globals_raw).insert(alias.clone(), g);
                progress = true;
                false
            });
            if !progress {
                break;
            }
        }
        for (alias, _, ty) in pending {
            self.register_extern_object(&alias, &ty);
        }
    }

    /// ET_EXEC 模式: 生成可直接执行的 ELF
    fn compile_exec(&mut self, prog: &Program) {
        // IFUNC / CPUID 合成只在 ET_REL 路径实现（resolver 需要重定位与动态链接器
        // R_X86_64_IRELATIVE 机制）。这里绝不能“继续但发一个指向实现体的 IFUNC”
        // —— 那正是要修的静默降级缺陷的源头：符号表看上去有 IFUNC，实际没有
        // resolver，链接期只能挑一条路径，而且很可能是一条错的路径。
        if ifunc::needs_ifunc_synthesis(prog) {
            self.report_no_exec_ifunc_support();
            return;
        }
        self.entry = 0x400000 + 64 + 56;
        // 收集本 TU 中有函数体的函数名
        std::sync::Arc::make_mut(&mut self.defined_funcs).clear();
        // 逐 TU 采集的调试信息表也逐 TU 清空：不准则上一次的局部会被当成这一次的名字
        // （同一进程里跑两次编译、或串行/串行对比时都会露）。
        self.debug_var_facts.clear();
        self.debug_loc_windows.clear();
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                if f.body.is_some() {
                    std::sync::Arc::make_mut(&mut self.defined_funcs)
                        .insert(f.name.name.to_string());
                }
            }
        }
        // 收集全局变量 → rodata / .tdata(TLS)
        let effective = Self::effective_global_defs(prog);
        // 变量别名（`__attribute__((alias("target")))`）不分配存储：待目标登记
        // 完成后把它的 GlobalVar 克隆到别名名下（循环后的不动点解析）。
        let mut alias_vars: Vec<(String, String, Type)> = Vec::new();
        for (decl_idx, decl) in prog.decls.iter().enumerate() {
            if let Decl::Var(v) = decl {
                if v.is_extern {
                    continue;
                }
                // 别名只是同一存储的另一个名字。照分配路径走会给它一块自己的
                // 零区，代码里对别名的访问读到的是零而不是目标（tree-ssa/ssa-fre-42）。
                if let Some(target) = &v.alias_name {
                    alias_vars.push((v.name.name.to_string(), target.clone(), v.ty.clone()));
                    continue;
                }
                // 同一对象的另一次声明：存储已由选中的那次（带初值的那次）分配。
                if !effective.contains(&decl_idx) {
                    continue;
                }
                let sz_raw = v.ty.size().max(1);
                // 超大数组 (>1GB) 可能导致内存分配失败，视为外部声明不分配存储
                if sz_raw > (1 << 30) {
                    continue;
                }
                let sz = sz_raw;
                let align = v.alignment.unwrap_or(v.ty.align()).max(1);
                if v.is_thread_local {
                    self.tdata_align = self.tdata_align.max(align as u64);
                    // ET_EXEC: 所有 TLS 数据（含 .tbss）都在单一 TLS 模板中
                    let off = (self.tdata_section.len() + align - 1) & !(align - 1);
                    while self.tdata_section.len() < off {
                        self.tdata_section.push(0);
                    }
                    let offset = self.tdata_section.len() as u64;
                    let init_data = Self::eval_global_init(self, v, sz, InitSlot::ExecTdata);
                    if let Some(ref data) = init_data {
                        self.tdata_section.extend_from_slice(data);
                        for _ in data.len()..sz {
                            self.tdata_section.push(0);
                        }
                    } else {
                        for _ in 0..sz {
                            self.tdata_section.push(0);
                        }
                    }
                    let sec = if v.init.is_some() { 5u16 } else { 6u16 };
                    if v.init.is_none() {
                        self.tbss_size = self.tbss_size.max(offset + sz as u64);
                    }
                    std::sync::Arc::make_mut(&mut self.globals_raw).insert(
                        v.name.name.to_string(),
                        GlobalVar {
                            offset,
                            size: sz,
                            ty: v.ty.clone(),
                            init: init_data,
                            section: sec,
                            is_tls: true,
                            in_data_section: false,
                        },
                    );
                    continue;
                }
                let off = (self.rodata.len() + align - 1) & !(align - 1);
                while self.rodata.len() < off {
                    self.rodata.push(0);
                }
                let offset = self.rodata.len() as u64;
                // 字符串字面量初始化指针 (char *s = "hello" / void *p = &"hello"):
                // 字符串进 rodata 池, 指针槽写入字符串 rodata 偏移 (占位),
                // resolve 阶段修补为绝对地址。`&"x"` 与退化后的 `"x"` 是同一
                // 地址 (C11 6.5.3.2p3)，静态槽里必须写同一个 rodata 偏移；
                // 内核 `STATIC_LOCKDEP_MAP_INIT` 的 `.key = &"file:line"` 依赖它。
                let init_str = v
                    .init
                    .as_ref()
                    .map(crate::const_eval::unwrap_string_cast)
                    .and_then(|e| match e {
                        Expr::String { data, .. } => Some(data),
                        _ => None,
                    });
                if matches!(&v.ty, Type::Ptr(_)) {
                    if let Some(data) = init_str {
                        // 1. 预留 8 字节指针槽 (offset 处)
                        self.rodata.extend_from_slice(&[0u8; 8]);
                        // 2. 字符串追加到 rodata 末尾 (池化去重)
                        let data = data.clone();
                        if !self.string_pool.contains_key(&data) {
                            let o = self.rodata.len() as u64;
                            self.rodata.extend_from_slice(&data);
                            self.string_pool.insert(data.clone(), o);
                        }
                        let str_off = *self.string_pool.get(&data).unwrap();
                        // 3. 指针槽写入字符串 rodata 偏移 (resolve 修补)
                        let slot = offset as usize;
                        self.rodata[slot..slot + 8].copy_from_slice(&str_off.to_le_bytes());
                        // 4. 记录待修补变量
                        self.rodata_string_init_globals
                            .push(v.name.name.to_string());
                        std::sync::Arc::make_mut(&mut self.globals_raw).insert(
                            v.name.name.to_string(),
                            GlobalVar {
                                offset,
                                size: sz,
                                ty: v.ty.clone(),
                                init: None,
                                section: 1,
                                is_tls: false,
                                in_data_section: false,
                            },
                        );
                        continue;
                    }
                }
                let init_data = Self::eval_global_init(self, v, sz, InitSlot::ExecRodata);
                if let Some(ref data) = init_data {
                    self.rodata.extend_from_slice(data);
                    for _ in data.len()..sz {
                        self.rodata.push(0);
                    }
                } else {
                    for _ in 0..sz {
                        self.rodata.push(0);
                    }
                }
                std::sync::Arc::make_mut(&mut self.globals_raw).insert(
                    v.name.name.to_string(),
                    GlobalVar {
                        offset,
                        size: sz,
                        ty: v.ty.clone(),
                        init: init_data,
                        section: 1,
                        is_tls: false,
                        in_data_section: false,
                    },
                );
                // KASAN 全局变量红区: 追加 32 字节零填充
                if self.kasan {
                    for _ in 0..32 {
                        self.rodata.push(0);
                    }
                }
            }
        }
        self.resolve_var_aliases(alias_vars);
        let _rodata_size = self.rodata.len();
        // D324 的第二枚缺陷: 这一处原先是 `.expect("no main()")` —— 一条 **panic**。
        //
        // 判据先摆出来: `prog` 这里已经是一枚**完整的前端产物**, 「有没有 main」是
        // 输入程序的性质, 不是编译器内部不变量。panic 会把一次用户可见的失败变成
        // `SIGABRT` + core dump (实测 `dcc -static nomain.c` 与 D324 的
        // `dcc -std=c++14 d324.cpp` 都是 rc=134), 而 `-C panic=abort` 之下连「正在
        // 编哪一枚输入」这条现场都留不下。故**不该**保留 `.expect`: 它既不是内部
        // 不变量断言, 也不是用户可恢复的错误通道, 而是把「输入没有入口符号」这种
        // 完全正常的拒绝当成编译器 bug 上报。
        //
        // 为什么这一形可达 (实测, 修复前): C 路径不会走到这里 —— `driver.rs` 对
        // 单一输入的默认可执行请求改道宿主 `cc` (`run_with_host_link`), 于是缺 main
        // 由宿主链接器给出 `undefined reference to 'main'` 并 rc=1 (**有界**)。而
        //  (a) C++ 前端在 `needs_host_cc_link` 之前返回 (`run_cpp_driver`),
        //      直接吃 ET_EXEC codegen;
        //  (b) C 侧 `-static` / `-fbuiltin-linker` 之类同样落在非 relocatable 分支。
        // `-shared` / `-pie` 不受影响: 它们走 `run_builtin_linker`, 不经过本函数
        // (实测两枚都 rc=0), 所以这里**不放宽**成「没有 main 就默默发个空入口」,
        // 也不收紧成「所有非 relocatable 产物都必须有 main」。判据只针对本函数实际
        // 发的那条起步序列: `self.label("_start")` 之后 `self.call_label("main")`
        // (见本函数尾部), 目标符号不存在时 ET_EXEC 无处可重定位 —— 与宿主链接器的
        // 「undefined reference to main」是同一条语义, 只是这里由我们自己发声。
        //
        // 拒绝的姿态取 `report_internal_bug` 同一条通道 (Severity::Error → driver
        // 统一非零退出), 换一个新号 E1138 而非复用 E1127 (那条是 IFUNC 专用, 语义
        // 不同, 混用会让「为什么我的程序没有 main 却报 IFUNC」无从解释)。
        // 「声明了 main 但没有定义」也一并拦: 旧代码的 find_map 不查 `body`, 那种
        // 输入会一路走到 `call_label("main")` 变成另一枚 `unresolved label` panic ——
        // 同一枚缺陷的第二个入口, 故判据按「有体」而非「有名」。
        let has_main_definition = prog.decls.iter().any(|d| match d {
            Decl::Func(f) => f.name.name == "main" && f.body.is_some(),
            _ => false,
        });
        if !has_main_definition {
            let declared_only = prog.decls.iter().any(|d| match d {
                Decl::Func(f) => f.name.name == "main",
                _ => false,
            });
            let msg = if declared_only {
                "no executable entry point: `main` is declared but not defined in this translation unit"
                    .to_string()
            } else {
                "no executable entry point: this translation unit has no definition of `main`"
                    .to_string()
            };
            self.report_internal_bug(
                "E1138",
                msg,
                "an executable needs `main`; compile with -c and link the objects, or provide a \
                 definition of `main` (host `cc` reports the same condition as `undefined \
                 reference to 'main'`)",
            );
            return;
        }
        // 收集 constructor/destructor 函数 (按 priority 排序)
        let mut ctors: Vec<(u16, String)> = prog
            .decls
            .iter()
            .filter_map(|d| {
                if let Decl::Func(f) = d {
                    if f.is_constructor && f.body.is_some() {
                        Some((f.ctor_priority.unwrap_or(65535), f.name.name.to_string()))
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect();
        let mut dtors: Vec<(u16, String)> = prog
            .decls
            .iter()
            .filter_map(|d| {
                if let Decl::Func(f) = d {
                    if f.is_destructor && f.body.is_some() {
                        Some((f.dtor_priority.unwrap_or(65535), f.name.name.to_string()))
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect();
        ctors.sort_by_key(|(p, _)| *p);
        dtors.sort_by_key(|(p, _)| *p);
        self.label("_start");
        self.emit_insn(&Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B64, 12, 4)); // mov r12, rsp (保存原始 rsp, 用于 leave 后恢复)
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                op: crate::codegen::x86_64::opcode::StackOp::Push,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    5,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
            },
            &[],
        )); // push rbp
        if !self.has_global_rbp_binding() {
            self.emit_insn(&Insn::mov_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                5,
                4,
            )); // mov rbp, rsp
        }
        for (_p, ctor) in &ctors {
            // xor rax, rax via typed opcode (no variadic args)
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
                    )); // xor rax, rax (no variadic args)
                }
            }
            self.call_label(ctor);
        }
        // xor rax, rax via typed opcode (main call)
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
        self.call_label("main");
        // 保存 main 返回值
        self.emit_insn(&Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B32, 13, 0)); // mov r13d, eax
                                                                                                   // 调用 destructor 函数
        for (_p, dtor) in &dtors {
            // xor rax, rax via typed opcode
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
            self.call_label(dtor);
        }
        self.emit_insn(&Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B64, 4, 12)); // mov rsp, r12 (恢复原始 rsp)
        self.emit_insn(&Insn::mov_rm_reg(crate::codegen::shared::asm_operand::Width::B32, 7, 13)); // mov edi, r13d (main 返回值)
                                                                                                   // mov eax, 0x3c
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                rip_relative: false,
                width: crate::codegen::shared::asm_operand::Width::B32,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B32,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Imm(0x3c),
            },
            &[],
        ));
        self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Syscall));
        self.emit_insn(&Insn::short_jump_rel8(0xEB, -2)); // jmp self
                                                          // 静态局部变量分析 pass + 预注册到 data/bss
        self.static_local_map =
            std::sync::Arc::new(crate::static_locals::analyze_static_locals(prog));
        crate::static_locals::refresh_static_inits(
            std::sync::Arc::make_mut(&mut self.static_local_map),
            prog,
        );
        self.pre_register_static_locals();
        self.collect_static_local_segments(prog);
        self.emit_functions(prog);
        // 修补 data_section 里的 label 地址差值
        // (`&&A - &&B` 在静态初始化式中出现, 编译期 label 未知,
        // 函数编译完后 self.labels 已填充, 用 offset 差值回填).
        self.patch_label_diff_rels();
        // 对齐 code 到 8 字节 (ELF 的 .rodata 也按 8 对齐)
        while !self.code.len().is_multiple_of(8) {
            self.code.push(0);
        }
        self.exec_text_size = self.code.len() as u64;
        let rodata_start = self.entry + self.exec_text_size;
        self.code.extend_from_slice(&self.rodata);
        self.code.extend_from_slice(&self.tdata_section);
        // Static 局部变量: 注册到 data_section, 需追加到可执行文件
        // 对齐 data_section 到 8 字节边界
        while !self.data_section.len().is_multiple_of(8) {
            self.data_section.push(0);
        }
        let data_start = self.entry
            + self.exec_text_size
            + self.rodata.len() as u64
            + self.tdata_section.len() as u64;
        self.code.extend_from_slice(&self.data_section);
        // BSS: 仅记录大小, 不写入文件内容
        self.code
            .extend_from_slice(&vec![0u8; self.bss_size as usize]);
        self.collect_exec_symbols(prog);
        self.resolve(rodata_start, data_start);
    }

    fn compile_rel(&mut self, prog: &Program) {
        // 收集本 TU 中有函数体的函数名 (用于 emit_func_addr 区分内部/外部)
        std::sync::Arc::make_mut(&mut self.defined_funcs).clear();
        // 逐 TU 采集的调试信息表也逐 TU 清空：不准则上一次的局部会被当成这一次的名字
        // （同一进程里跑两次编译、或串行/串行对比时都会露）。
        self.debug_var_facts.clear();
        self.debug_loc_windows.clear();
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                if f.body.is_some() {
                    std::sync::Arc::make_mut(&mut self.defined_funcs)
                        .insert(f.name.name.to_string());
                }
            }
        }
        // 生成代码, 收集数据
        // 收集全局变量 → .data / .bss (或自定义 section)
        let effective = Self::effective_global_defs(prog);
        // 变量别名不分配存储，循环后按目标已登记的 GlobalVar 克隆（见
        // `resolve_var_aliases`）。
        let mut alias_vars: Vec<(String, String, Type)> = Vec::new();
        for (decl_idx, decl) in prog.decls.iter().enumerate() {
            if let Decl::Var(v) = decl {
                // __attribute__((alias("target"))) 只是**符号别名**，不分配存储
                // （GCC 语义）。内核 MODULE_DEVICE_TABLE 展开为
                //   static typeof(name) sym __attribute__((used, alias("name")));
                // 照 used 分支走会给它造一个 `.bss.<sym>` 实体，同一 TU 里
                // 既有实体又有别名；若 static 的别名符号再被发成 GLOBAL，
                // 跨 TU 就是 multiple definition（msm.o 链接失败：
                // dsi.o 与 adreno_device.o 各一份 __mod_device_table__...）。
                // 但 `extern int alias_var __attribute__((alias("real_var")))`
                // 这类外部别名声明仍需登记成外部引用：函数体里对 alias_var 的
                // 访问要按全局符号走，否则会退化成隐式局部（读到栈上旧值）。
                if let Some(target) = &v.alias_name {
                    if v.is_extern && v.init.is_none() {
                        self.register_extern_object(&v.name.name, &v.ty);
                    } else {
                        alias_vars.push((v.name.name.to_string(), target.clone(), v.ty.clone()));
                    }
                    continue;
                }
                // 判据读 `v.home`（IR 位置表已解析出来的家），不再独立判
                // `register_name.is_some()` —— 同一事实只有一处。用户文本名仍由
                // `resolve_asm_reg` 这一份解析器翻译；没拿到家（非法名/保留号）就继续往下
                // 走正常存储分配，与 rel_symbols 那侧（`global_homes.contains_key`）同源。
                if let Some(loc) = v.home.or_else(|| self.resolve_asm_reg(v, true)) {
                    // 文件作用域是唯一需要这句话的地方：与局部绑定不同，全局对象看起来
                    // 「应该住在某处」，而绑到一个会被调用毁掉的号上时这个期望正是错的。
                    self.diag_call_clobbered_global_binding(v, &loc);
                    std::sync::Arc::make_mut(&mut self.global_homes)
                        .insert(v.name.name, (loc, v.ty.clone()));
                    continue;
                }
                let sz_raw = v.ty.size().max(1);
                // 超大数组 (>1GB) 可能导致内存分配失败，视为外部声明不分配存储
                if sz_raw > (1 << 30) {
                    continue;
                }
                let sz = sz_raw;
                let align = v.alignment.unwrap_or(v.ty.align()).max(1);
                if v.is_extern && v.init.is_none() {
                    // `extern int x;` 写在 `int x = 1;` **之后**是合法重声明（C11 6.9.2p4
                    // tentative/external 链接规则 + 6.2.2p5：重复声明不改变对象的定义与
                    // 存储）。旧实现在这里无条件 insert，于是这条纯声明把**已经分配好存储**
                    // 条目覆盖成 SHN_UNDEF：符号退化成未定义引用，重定位也指向 0。SQLite
                    // amalgamation 的 `sqlite3_io_error_pending`（27675 行定义、62858 行再
                    // extern）就是被这一步吃掉，testfixture 链接不过。
                    // 登记口径与块作用域 extern 声明共用一份（`register_extern_object`）。
                    self.register_extern_object(&v.name.name, &v.ty);
                    continue;
                }
                // 同一对象的另一次声明：存储已由选中的那次（带初值的那次）分配。
                if !effective.contains(&decl_idx) {
                    continue;
                }
                if v.is_thread_local {
                    let initialized = v.init.is_some();
                    if initialized {
                        self.tdata_align = self.tdata_align.max(align as u64);
                    } else {
                        self.tbss_align = self.tbss_align.max(align as u64);
                    }
                    let offset = if initialized {
                        let off = (self.tdata_section.len() + align - 1) & !(align - 1);
                        while self.tdata_section.len() < off {
                            self.tdata_section.push(0);
                        }
                        self.tdata_section.len() as u64
                    } else {
                        let off = self.tbss_size.div_ceil(align as u64) * align as u64;
                        self.tbss_size = off + sz as u64;
                        off
                    };
                    // `D821`：这一圈从前只叫 scalar 那一份 `global::global_init_bytes` ⇒ 聚合体初值
                    // （`Expr::InitList`）交 `None`：字节不进 `.tdata`、长度也不按 `sz` 补齐 ⇒ 后面每一枚
                    // TLS 对象的偏移都叠在同一块上（实测带初值的 `struct`/数组/`union` 读回的是垃圾，
                    // 跨线程那一形直接 `139`）。`ET_EXEC` 那一侧（`…:1296`）走的是 `eval_global_init`
                    // ⇒ 两本账并成一本，标量那一条分支它本来也落回同一份字节编码。
                    // 只叫 `initialized` 那一支： relocatable 的 `.tdata`/`.tbss` 是**两节**，
                    // 不带初值的对象往 `.tdata` 补零会把 TLS 块撑大（形状本 M3 当场照出）。
                    // `D822`：并进来的那座是**按 `ET_EXEC` 的算法**算地址的（`entry + g.offset` 那种
                    // 绝对虚地址只在自联那一档成立）⇒ relocatable 的 TLS 槽改叫 `d822_tdata_slot_bytes`：
                    // 字节编码器还是那几座（`global_init_bytes` / `gen_global_init_list` /
                    // `eval_const_expr`），换了「槽在哪一节」这一格 —— 地址落成 `.rela.tdata` 的条目。
                    let init_data = if initialized {
                        v.init
                            .as_ref()
                            .and_then(|init| Self::d822_tdata_slot_bytes(self, &v.ty, init, sz))
                    } else {
                        None
                    };
                    match &init_data {
                        Some(bytes) => {
                            self.tdata_section.extend_from_slice(bytes);
                            for _ in bytes.len()..sz {
                                self.tdata_section.push(0);
                            }
                        },
                        None if initialized => {
                            for _ in 0..sz {
                                self.tdata_section.push(0);
                            }
                        },
                        None => {},
                    }
                    std::sync::Arc::make_mut(&mut self.globals_raw).insert(
                        v.name.name.to_string(),
                        GlobalVar {
                            offset,
                            size: sz,
                            ty: v.ty.clone(),
                            init: None,
                            section: if initialized { 5 } else { 6 },
                            is_tls: true,
                            in_data_section: false,
                        },
                    );
                    continue;
                }
                // attribute((used)): 路由到独立节并标记 SHF_GNU_RETAIN
                if v.is_used_attr && !v.is_thread_local {
                    // `__used__` 只说「别丢掉这个对象」，节名仍由 `section` 属性定；
                    // 只有没写 section 时才用 `.data.<var>`/`.bss.<var>` 的独立节命名。
                    // 旧路无条件自己造名，于是 `__attribute__((section(".init.data"), used))`
                    // 这类写法把发往 `.init.data` 的对象塞进了 `.data.<var>`：内核启动后
                    // 释放 `.init.*` 时它不会被回收，而 `.data..percpu` 那种写法会直接
                    // 把 per-CPU 变量放到普通 `.data` 里，%gs 偏移全错。
                    let sec_name = match &v.section {
                        Some(s) => s.clone(),
                        None => {
                            if v.init.is_some() {
                                format!(".data.{}", v.name.name)
                            } else {
                                format!(".bss.{}", v.name.name)
                            }
                        },
                    };
                    let is_writable = true;
                    let sec_idx = self.ensure_custom_section(&sec_name, false, is_writable);
                    // 标记 SHF_GNU_RETAIN 防止 gc-sections 移除
                    self.extra_sections[sec_idx].flags |=
                        crate::codegen::shared::elf::SHF_GNU_RETAIN;
                    self.extra_sections[sec_idx].align =
                        self.extra_sections[sec_idx].align.max(align as u64);
                    // 与下面「自定义 section 变量」同一条判据：只有 `.bss`/`.bss.*` 是 NOBITS。
                    self.extra_sections[sec_idx].ty = if Self::is_bss_section_name(&sec_name) {
                        crate::codegen::shared::elf::SHT_NOBITS
                    } else {
                        crate::codegen::shared::elf::SHT_PROGBITS
                    };
                    let sec = &mut self.extra_sections[sec_idx];
                    let off = (sec.data.len() + align - 1) & !(align - 1);
                    while sec.data.len() < off {
                        sec.data.push(0);
                    }
                    let offset = sec.data.len() as u64;
                    let mut has_init = false;
                    if let Some(init) = &v.init {
                        match init {
                            Expr::String { data, .. } => {
                                // 指针类型 (char *s = "hello"): 字符串进 rodata 池,
                                // 指针槽通过 pending_data_rodata_rels 生成
                                // R_X86_64_64 重定位 (符号 = .rodata, addend = str_off)。
                                if matches!(&v.ty, Type::Ptr(_)) {
                                    let data = data.clone();
                                    if !self.string_pool.contains_key(&data) {
                                        let o = self.rodata.len() as u64;
                                        self.rodata.extend_from_slice(&data);
                                        self.string_pool.insert(data.clone(), o);
                                    }
                                    let str_off = *self.string_pool.get(&data).unwrap();
                                    let cur = self.extra_sections[sec_idx].data.len();
                                    self.extra_sections[sec_idx].data.resize(cur + 8, 0);
                                    self.pending_data_rodata_rels.push((
                                        cur as u64,
                                        str_off,
                                        SlotSec::Extra(sec_idx),
                                    ));
                                    has_init = true;
                                } else {
                                    self.extra_sections[sec_idx].data.extend_from_slice(data);
                                    for _ in data.len()..sz {
                                        self.extra_sections[sec_idx].data.push(0);
                                    }
                                    has_init = true;
                                }
                            },
                            Expr::InitList { inits, .. } => {
                                let base = self.extra_sections[sec_idx].data.len() as u64;
                                if let Some(init_data) = self.gen_global_init_list(
                                    &v.ty,
                                    inits,
                                    Some((base, SlotSec::Extra(sec_idx))),
                                    false,
                                ) {
                                    self.extra_sections[sec_idx]
                                        .data
                                        .extend_from_slice(&init_data);
                                    for _ in init_data.len()..sz {
                                        self.extra_sections[sec_idx].data.push(0);
                                    }
                                    has_init = true;
                                } else {
                                    let inits =
                                        Self::static_brace_list(init).expect("guard 已证明");
                                    let base = self.extra_sections[sec_idx].data.len() as u64;
                                    if let Some(init_data) = self.gen_global_init_list(
                                        &v.ty,
                                        inits,
                                        Some((base, SlotSec::Extra(sec_idx))),
                                        false,
                                    ) {
                                        self.extra_sections[sec_idx]
                                            .data
                                            .extend_from_slice(&init_data);
                                        for _ in init_data.len()..sz {
                                            self.extra_sections[sec_idx].data.push(0);
                                        }
                                        has_init = true;
                                    }
                                }
                            },
                            Expr::AddrOf { e, .. } => {
                                // 自定义 section 中的符号引用
                                if let Expr::Ident { name: ref_name, .. } = e.as_ref() {
                                    let ref_off = self.extra_sections[sec_idx].data.len() as u64;
                                    let width = if sz <= 4 { 4 } else { 8 };
                                    self.extra_sections[sec_idx]
                                        .data
                                        .resize(ref_off as usize + sz.max(width), 0);
                                    let rel_type = if width == 4 {
                                        crate::codegen::shared::elf::R_X86_64_32
                                    } else {
                                        crate::codegen::shared::elf::R_X86_64_64
                                    };
                                    self.pending_data64_rels.push((
                                        ref_off,
                                        ref_name.name.to_string(),
                                        SlotSec::Extra(sec_idx),
                                        rel_type,
                                        0,
                                    ));
                                    has_init = true;
                                } else if let Expr::Index {
                                    arr,
                                    idx,
                                    ty: elem_ty,
                                    ..
                                } = e.as_ref()
                                {
                                    if let (Expr::Ident { name: ref_name, .. }, Ok(i)) =
                                        (arr.as_ref(), const_eval::eval(idx))
                                    {
                                        let ref_off =
                                            self.extra_sections[sec_idx].data.len() as u64;
                                        let width = if sz <= 4 { 4 } else { 8 };
                                        self.extra_sections[sec_idx]
                                            .data
                                            .resize(ref_off as usize + sz.max(width), 0);
                                        let rel_type = if width == 4 {
                                            crate::codegen::shared::elf::R_X86_64_32
                                        } else {
                                            crate::codegen::shared::elf::R_X86_64_64
                                        };
                                        let addend = (i as i64) * elem_ty.size().max(1) as i64;
                                        self.pending_data64_rels.push((
                                            ref_off,
                                            ref_name.name.to_string(),
                                            SlotSec::Extra(sec_idx),
                                            rel_type,
                                            addend,
                                        ));
                                        has_init = true;
                                    }
                                }
                            },
                            _ => {
                                // 静态地址常量（数组名退化为首元素地址 / 函数名 /
                                // `arr + n` 等）：与 .data 路径同一口径。
                                // `static char *p = arr;` 的 init 是 Expr::Ident（类型
                                // Array），不是 Expr::AddrOf；只认 AddrOf 会让这里落进
                                // global_init_bytes 的 None 分支 → 槽位补零。
                                // kernel/panic.c 的 `taint_buf = init_taint_buf` 即此形状：
                                // 链接后指针为 0，print_tainted() 在 seq_buf_init 里写
                                // 空指针（CR2=0）。
                                if let Some((base_name, byte_off)) = Self::static_addr_parts(init) {
                                    let ref_off = self.extra_sections[sec_idx].data.len() as u64;
                                    let width = if sz <= 4 { 4 } else { 8 };
                                    self.extra_sections[sec_idx]
                                        .data
                                        .resize(ref_off as usize + sz.max(width), 0);
                                    let rel_type = if width == 4 {
                                        crate::codegen::shared::elf::R_X86_64_32
                                    } else {
                                        crate::codegen::shared::elf::R_X86_64_64
                                    };
                                    self.pending_data64_rels.push((
                                        ref_off,
                                        base_name,
                                        SlotSec::Extra(sec_idx),
                                        rel_type,
                                        byte_off,
                                    ));
                                    has_init = true;
                                } else {
                                    // 浮点目标: eval_full 取位模式 (double x = 1 / 1.5;)
                                    let is_float = v.ty.is_real_float();
                                    if let Some(bytes) =
                                        global::global_init_bytes(init, sz, is_float, &v.ty)
                                    {
                                        self.extra_sections[sec_idx].data.extend_from_slice(&bytes);
                                        has_init = true;
                                    }
                                }
                            },
                        }
                    }
                    if !has_init {
                        for _ in 0..sz {
                            self.extra_sections[sec_idx].data.push(0);
                        }
                    }
                    std::sync::Arc::make_mut(&mut self.globals_raw).insert(
                        v.name.name.to_string(),
                        GlobalVar {
                            offset,
                            size: sz,
                            ty: v.ty.clone(),
                            init: None,
                            section: (sec_idx + 7) as u16,
                            is_tls: false,
                            in_data_section: false,
                        },
                    );
                    continue;
                }
                // 自定义 section 变量: 路由到 extra_sections
                if let Some(sec_name) = &v.section {
                    let is_writable = !matches!(&v.init, Some(Expr::String { .. }));
                    let sec_idx = self.ensure_custom_section(sec_name, false, is_writable);
                    self.extra_sections[sec_idx].align =
                        self.extra_sections[sec_idx].align.max(align as u64);
                    // **只有 `.bss`/`.bss.*` 才是不占文件空间的 NOBITS**：
                    //
                    // `__attribute__((section(".data..percpu"))) int x;` 这类无初始化的
                    // 自定义节变量，gcc 发的是 PROGBITS + 零填充（它的 `!has_init` 分支也
                    // 会补 `sz` 字节 0，与下面 2361 行一致）。旧写法一律改成 SHT_NOBITS，
                    // 后果不只是链接器那句 `section '.data..percpu' type changed to
                    // PROGBITS` 警告：内核 `setup_per_cpu_areas` 是
                    // `memcpy(__per_cpu_start, …, __per_cpu_end - __per_cpu_start)` 复制整段
                    // 初始化模板，NOBITS 那部分在文件里不存在，复制到的就是相邻节的字节
                    // （percpu 变量初值随机）。
                    self.extra_sections[sec_idx].ty = if Self::is_bss_section_name(sec_name) {
                        crate::codegen::shared::elf::SHT_NOBITS
                    } else {
                        crate::codegen::shared::elf::SHT_PROGBITS
                    };
                    let sec = &mut self.extra_sections[sec_idx];
                    let off = (sec.data.len() + align - 1) & !(align - 1);
                    while sec.data.len() < off {
                        sec.data.push(0);
                    }
                    let offset = sec.data.len() as u64;
                    let mut has_init = false;
                    if let Some(init) = &v.init {
                        match init {
                            Expr::String { data, .. } => {
                                // 指针类型 (char *s = "hello"): 字符串进 rodata 池,
                                // 指针槽通过 pending_data_rodata_rels 生成
                                // R_X86_64_64 重定位 (符号 = .rodata, addend = str_off)。
                                if matches!(&v.ty, Type::Ptr(_)) {
                                    let data = data.clone();
                                    if !self.string_pool.contains_key(&data) {
                                        let o = self.rodata.len() as u64;
                                        self.rodata.extend_from_slice(&data);
                                        self.string_pool.insert(data.clone(), o);
                                    }
                                    let str_off = *self.string_pool.get(&data).unwrap();
                                    let cur = self.extra_sections[sec_idx].data.len();
                                    self.extra_sections[sec_idx].data.resize(cur + 8, 0);
                                    self.pending_data_rodata_rels.push((
                                        cur as u64,
                                        str_off,
                                        SlotSec::Extra(sec_idx),
                                    ));
                                } else {
                                    self.extra_sections[sec_idx].data.extend_from_slice(data);
                                    for _ in data.len()..sz {
                                        self.extra_sections[sec_idx].data.push(0);
                                    }
                                }
                                has_init = true;
                            },
                            Expr::InitList { inits, .. } => {
                                let base = self.extra_sections[sec_idx].data.len() as u64;
                                if let Some(init_data) = self.gen_global_init_list(
                                    &v.ty,
                                    inits,
                                    Some((base, SlotSec::Extra(sec_idx))),
                                    false,
                                ) {
                                    self.extra_sections[sec_idx]
                                        .data
                                        .extend_from_slice(&init_data);
                                    for _ in init_data.len()..sz {
                                        self.extra_sections[sec_idx].data.push(0);
                                    }
                                    has_init = true;
                                } else {
                                    let inits =
                                        Self::static_brace_list(init).expect("guard 已证明");
                                    let base = self.extra_sections[sec_idx].data.len() as u64;
                                    if let Some(init_data) = self.gen_global_init_list(
                                        &v.ty,
                                        inits,
                                        Some((base, SlotSec::Extra(sec_idx))),
                                        false,
                                    ) {
                                        self.extra_sections[sec_idx]
                                            .data
                                            .extend_from_slice(&init_data);
                                        for _ in init_data.len()..sz {
                                            self.extra_sections[sec_idx].data.push(0);
                                        }
                                        has_init = true;
                                    }
                                }
                            },
                            Expr::AddrOf { e, .. } => {
                                // .data 节中的符号引用
                                // Handle &ident, &a[i], &a[i][j], &s.field, etc.
                                if let Some((base_name, byte_off)) =
                                    global::eval_global_lvalue_offset(e, &self.globals_raw)
                                {
                                    let ref_off = self.extra_sections[sec_idx].data.len() as u64;
                                    let width = if sz <= 4 { 4 } else { 8 };
                                    self.extra_sections[sec_idx]
                                        .data
                                        .resize(ref_off as usize + sz.max(width), 0);
                                    let rel_type = if width == 4 {
                                        crate::codegen::shared::elf::R_X86_64_32
                                    } else {
                                        crate::codegen::shared::elf::R_X86_64_64
                                    };
                                    self.pending_data64_rels.push((
                                        ref_off,
                                        base_name,
                                        SlotSec::Extra(sec_idx),
                                        rel_type,
                                        byte_off,
                                    ));
                                    has_init = true;
                                } else if let Expr::Ident { name: ref_name, .. } = e.as_ref() {
                                    // Fallback for function pointers and other symbols not in globals
                                    let ref_off = self.extra_sections[sec_idx].data.len() as u64;
                                    let width = if sz <= 4 { 4 } else { 8 };
                                    self.extra_sections[sec_idx]
                                        .data
                                        .resize(ref_off as usize + sz.max(width), 0);
                                    let rel_type = if width == 4 {
                                        crate::codegen::shared::elf::R_X86_64_32
                                    } else {
                                        crate::codegen::shared::elf::R_X86_64_64
                                    };
                                    self.pending_data64_rels.push((
                                        ref_off,
                                        ref_name.name.to_string(),
                                        SlotSec::Extra(sec_idx),
                                        rel_type,
                                        0,
                                    ));
                                    has_init = true;
                                } else if let Some((anon_name, _off)) =
                                    global::materialize_compound_literal(self, e)
                                {
                                    // &(struct A){42,43} — C99 合法的文件地址常量
                                    let ref_off = self.extra_sections[sec_idx].data.len() as u64;
                                    let width = if sz <= 4 { 4 } else { 8 };
                                    self.extra_sections[sec_idx]
                                        .data
                                        .resize(ref_off as usize + sz.max(width), 0);
                                    let rel_type = if width == 4 {
                                        crate::codegen::shared::elf::R_X86_64_32
                                    } else {
                                        crate::codegen::shared::elf::R_X86_64_64
                                    };
                                    self.pending_data64_rels.push((
                                        ref_off,
                                        anon_name,
                                        SlotSec::Extra(sec_idx),
                                        rel_type,
                                        0,
                                    ));
                                    has_init = true;
                                } else {
                                    // No compound literal match
                                }
                            },
                            _ => {
                                // 静态地址常量（数组名退化为首元素地址 / 函数名 /
                                // `arr + n` 等）：与 .data 路径同一口径。
                                // `static char *p = arr;` 的 init 是 Expr::Ident（类型
                                // Array），不是 Expr::AddrOf；只认 AddrOf 会让这里落进
                                // global_init_bytes 的 None 分支 → 槽位补零。
                                // kernel/panic.c 的 `taint_buf = init_taint_buf` 即此形状：
                                // 链接后指针为 0，print_tainted() 在 seq_buf_init 里写
                                // 空指针（CR2=0）。
                                if let Some((base_name, byte_off)) = Self::static_addr_parts(init) {
                                    let ref_off = self.extra_sections[sec_idx].data.len() as u64;
                                    let width = if sz <= 4 { 4 } else { 8 };
                                    self.extra_sections[sec_idx]
                                        .data
                                        .resize(ref_off as usize + sz.max(width), 0);
                                    let rel_type = if width == 4 {
                                        crate::codegen::shared::elf::R_X86_64_32
                                    } else {
                                        crate::codegen::shared::elf::R_X86_64_64
                                    };
                                    self.pending_data64_rels.push((
                                        ref_off,
                                        base_name,
                                        SlotSec::Extra(sec_idx),
                                        rel_type,
                                        byte_off,
                                    ));
                                    has_init = true;
                                } else {
                                    // 浮点目标: eval_full 取位模式 (double x = 1 / 1.5;)
                                    let is_float = v.ty.is_real_float();
                                    if let Some(bytes) =
                                        global::global_init_bytes(init, sz, is_float, &v.ty)
                                    {
                                        self.extra_sections[sec_idx].data.extend_from_slice(&bytes);
                                        has_init = true;
                                    }
                                }
                            },
                        }
                    }
                    if !has_init {
                        for _ in 0..sz {
                            self.extra_sections[sec_idx].data.push(0);
                        }
                    }
                    std::sync::Arc::make_mut(&mut self.globals_raw).insert(
                        v.name.name.to_string(),
                        GlobalVar {
                            offset,
                            size: sz,
                            ty: v.ty.clone(),
                            init: None,
                            section: (sec_idx + 7) as u16,
                            is_tls: false,
                            in_data_section: false,
                        },
                    );
                    continue;
                }
                let initialized = v.init.is_some();
                if initialized {
                    self.data_align = self.data_align.max(align as u64);
                } else {
                    self.bss_align = self.bss_align.max(align as u64);
                }
                let mut offset = if initialized {
                    let off = (self.data_section.len() + align - 1) & !(align - 1);
                    while self.data_section.len() < off {
                        self.data_section.push(0);
                    }
                    self.data_section.len() as u64
                } else {
                    self.bss_size = self.bss_size.div_ceil(align as u64) * align as u64;
                    self.bss_size
                };
                // 静态地址常量优先: &x / (T*)&x / &((arr+i)->f) / arr + n
                // 统一由 const_eval 折叠为 (符号, 字节偏移) 重定位,
                // 覆盖旧 AddrOf/Cast 分支无法表达的形式
                let static_addr_handled = if let Some(init) = &v.init {
                    if let Some((base_name, byte_off)) = Self::static_addr_parts(init) {
                        let ref_off = self.data_section.len() as u64;
                        let width = if sz <= 4 { 4 } else { 8 };
                        self.data_section
                            .resize(ref_off as usize + sz.max(width), 0);
                        let rel_type = if width == 4 {
                            crate::codegen::shared::elf::R_X86_64_32
                        } else {
                            crate::codegen::shared::elf::R_X86_64_64
                        };
                        self.pending_data64_rels.push((
                            ref_off,
                            base_name,
                            SlotSec::Data,
                            rel_type,
                            byte_off,
                        ));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                let has_init = if static_addr_handled {
                    true
                } else if let Some(init) = &v.init {
                    match const_eval::unwrap_string_cast(init) {
                        Expr::String { data, .. } => {
                            // 指针类型 (char *s = "hello"): 字符串进 rodata 池,
                            // data 节指针槽通过 .rodata section 符号 + R_X86_64_64
                            // 重定位指向字符串 (链接时写入 rodata 基址 + 偏移)。
                            if matches!(&v.ty, Type::Ptr(_)) {
                                let data = data.clone();
                                if !self.string_pool.contains_key(&data) {
                                    let o = self.rodata.len() as u64;
                                    self.rodata.extend_from_slice(&data);
                                    self.string_pool.insert(data.clone(), o);
                                }
                                let str_off = *self.string_pool.get(&data).unwrap();
                                let ref_off = self.data_section.len() as u64;
                                self.data_section.resize(ref_off as usize + 8, 0);
                                self.pending_data_rodata_rels.push((
                                    ref_off,
                                    str_off,
                                    SlotSec::Data,
                                ));
                            } else {
                                self.data_section.extend_from_slice(data);
                                for _ in data.len()..sz {
                                    self.data_section.push(0);
                                }
                            }
                            true
                        },
                        Expr::InitList { inits, .. } => {
                            // `D738` 同一枚事实的第二格：**先占住本枚声明符自己的槽**，再算初始化列。
                            // 初始化列里每物化一枚匿名对象都会把 `.data` 撑长，「先算后放」会让本枚
                            // 符号与元素位偏移一起停在匿名对象头上（实测 `struct T t = {&(int){3}};`
                            // ⇒ `t` 与 `.L.compound.0` 的 `st_value` 同为 0，`.data` 只有 12 字节，
                            // 跑起来 `rc=139`；gcc 同形 16 字节、跑值 `t 8`）。
                            let base = offset;
                            self.data_section.resize(base as usize + sz, 0);
                            match self.gen_global_init_list(
                                &v.ty,
                                inits,
                                Some((base, SlotSec::Data)),
                                false,
                            ) {
                                Some(init_data) => {
                                    let n = init_data.len().min(sz);
                                    self.data_section[base as usize..base as usize + n]
                                        .copy_from_slice(&init_data[..n]);
                                    if init_data.len() > sz {
                                        self.data_section.extend_from_slice(&init_data[sz..]);
                                    }
                                    true
                                },
                                None => {
                                    // 没算出初值 ⇒ 退占的槽还回去，交给下面 `!has_init` 那一格
                                    self.data_section.truncate(base as usize);
                                    false
                                },
                            }
                        },
                        Expr::AddrOf { e, .. } => {
                            // .data 节中的符号引用
                            // Handle &ident, &a[i], &a[i][j], &s.field, etc.
                            if let Some((base_name, byte_off)) =
                                global::eval_global_lvalue_offset(e, &self.globals_raw)
                            {
                                let ref_off = self.data_section.len() as u64;
                                let width = if sz <= 4 { 4 } else { 8 };
                                self.data_section
                                    .resize(ref_off as usize + sz.max(width), 0);
                                let rel_type = if width == 4 {
                                    crate::codegen::shared::elf::R_X86_64_32
                                } else {
                                    crate::codegen::shared::elf::R_X86_64_64
                                };
                                self.pending_data64_rels.push((
                                    ref_off,
                                    base_name,
                                    SlotSec::Data,
                                    rel_type,
                                    byte_off,
                                ));
                                true
                            } else if let Expr::Ident { name: ref_name, .. } = e.as_ref() {
                                // Fallback for function pointers and other symbols not in globals
                                let ref_off = self.data_section.len() as u64;
                                let width = if sz <= 4 { 4 } else { 8 };
                                self.data_section
                                    .resize(ref_off as usize + sz.max(width), 0);
                                let rel_type = if width == 4 {
                                    crate::codegen::shared::elf::R_X86_64_32
                                } else {
                                    crate::codegen::shared::elf::R_X86_64_64
                                };
                                self.pending_data64_rels.push((
                                    ref_off,
                                    ref_name.name.to_string(),
                                    SlotSec::Data,
                                    rel_type,
                                    0,
                                ));
                                true
                            } else if let Some((anon_name, _off)) =
                                global::materialize_compound_literal(self, e)
                            {
                                // &(struct A){42,43} — C99 合法的文件地址常量
                                // `D738`：物化已经把 `.data` 撑长，本枚声明符的槽在**新尾部**；
                                // 沿用上面捕获的 `offset` 会让符号指向匿名对象自己。
                                let ref_off = self.data_section.len() as u64;
                                offset = ref_off;
                                let width = if sz <= 4 { 4 } else { 8 };
                                self.data_section
                                    .resize(ref_off as usize + sz.max(width), 0);
                                let rel_type = if width == 4 {
                                    crate::codegen::shared::elf::R_X86_64_32
                                } else {
                                    crate::codegen::shared::elf::R_X86_64_64
                                };
                                self.pending_data64_rels.push((
                                    ref_off,
                                    anon_name,
                                    SlotSec::Data,
                                    rel_type,
                                    0,
                                ));
                                true
                            } else {
                                false
                            }
                        },
                        // 函数指针 / 外部符号初始化: T *fp = other_fn; 或
                        // static T (*fp)(...) = other_fn;
                        // 这里 init 直接是 Expr::Ident (不是 &ident), 需要发出
                        // R_X86_64_64 重定位, 在链接时填入符号地址。
                        Expr::Ident { name: ref_name, .. } => {
                            if matches!(&v.ty, Type::Ptr(_) | Type::Func(..)) {
                                let ref_off = self.data_section.len() as u64;
                                let width = if sz <= 4 { 4 } else { 8 };
                                self.data_section
                                    .resize(ref_off as usize + sz.max(width), 0);
                                let rel_type = if width == 4 {
                                    crate::codegen::shared::elf::R_X86_64_32
                                } else {
                                    crate::codegen::shared::elf::R_X86_64_64
                                };
                                self.pending_data64_rels.push((
                                    ref_off,
                                    ref_name.name.to_string(),
                                    SlotSec::Data,
                                    rel_type,
                                    0,
                                ));
                                true
                            } else {
                                false
                            }
                        },
                        _ => {
                            // 浮点目标: eval_full 取位模式 (double x = 1 / 1.5;)
                            let is_float = v.ty.is_real_float();
                            if let Some(bytes) =
                                global::global_init_bytes(init, sz, is_float, &v.ty)
                            {
                                self.data_section.extend_from_slice(&bytes);
                                true
                            } else {
                                false
                            }
                        },
                    }
                } else {
                    false
                };
                if !has_init {
                    if initialized {
                        self.data_section.resize(self.data_section.len() + sz, 0);
                    } else {
                        self.bss_size += sz as u64;
                    }
                }
                std::sync::Arc::make_mut(&mut self.globals_raw).insert(
                    v.name.name.to_string(),
                    GlobalVar {
                        offset,
                        size: sz,
                        ty: v.ty.clone(),
                        init: None,
                        section: if initialized { 3 } else { 4 },
                        is_tls: false,
                        in_data_section: false,
                    },
                );
            }
        }
        self.resolve_var_aliases(alias_vars);

        // 文件级 asm 先发射到 .text
        for decl in &prog.decls {
            if let Decl::GlobalAsm {
                asm_str,
                outputs,
                output_names,
                output_constraints,
                inputs,
                input_names,
                input_constraints,
                clobbers,
                ..
            } = decl
            {
                self.emit_global_asm(
                    asm_str,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                );
            }
        }

        // 静态局部变量分析 pass + 预注册到 data/bss
        let mut lap = std::time::Instant::now();
        self.static_local_map =
            std::sync::Arc::new(crate::static_locals::analyze_static_locals(prog));
        crate::static_locals::refresh_static_inits(
            std::sync::Arc::make_mut(&mut self.static_local_map),
            prog,
        );
        self.pre_register_static_locals();
        self.collect_static_local_segments(prog);
        crate::debug::dbg_rss("cg-static-locals");
        crate::debug::dbg_lap("cg-static-locals", &mut lap);
        // 生成函数代码 (无 _start)
        self.emit_functions(prog);
        crate::debug::dbg_rss("cg-emit-functions");
        crate::debug::dbg_lap("cg-emit-functions", &mut lap);
        // 修补 data_section 里的 label 地址差值 (同 compile_exec 路径)
        self.patch_label_diff_rels();
        crate::debug::dbg_rss("cg-patch-label-diff");
        crate::debug::dbg_lap("cg-patch-label-diff", &mut lap);

        // 填充反汇编符号表 (全局变量 RIP-relative 引用)
        for (p, name) in &self.pending_data_rels {
            self.disasm_data.insert(*p, name.clone());
        }
        for (p, name) in &self.pending_sib_data_rels {
            self.disasm_data.insert(*p, name.clone());
        }
        // MIR 全局地址折叠的两族（无变址 RIP 相对、变址绝对 SIB）同样带符号名，
        // 否则 `-S` 文本渲染成裸位移（`mov %edi, 0`），回炸 `as` 后写地址 0。
        for (p, sym, disp, _) in &self.pending_sym_rip_rels {
            self.disasm_data
                .insert(*p, super::elf::resolve::sym_disp_name(sym, *disp));
        }
        for (p, sym, disp) in &self.pending_asm_abs32_rels {
            self.disasm_data
                .insert(*p, super::elf::resolve::sym_disp_name(sym, *disp));
        }

        // 后处理: 将自定义 section 函数的代码从 .text 提取到 extra_sections
        // 记录函数在自定义 section 内的偏移 (用于符号表)
        let mut custom_func_offsets: HashMap<String, (u16, u64)> = HashMap::new(); // func_name → (section_idx+5, symbol_offset)
        let mut custom_func_ranges: Vec<(u64, u64, usize, u64, u64)> = vec![];
        // 字段依次是：func_start(u64)、emitted_start(u64)、emitted_size(usize)、
        // sec_idx(u64)、sec_off(u64)。拿错字段时编译不报错只会静默错值，所以把含义写在
        // 声明旁边而不是一行行尾注释里。
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                if f.body.is_none() {
                    continue;
                }
                let effective_section = f.section.clone().or_else(|| {
                    if f.is_cold {
                        Some(".text.unlikely".to_string())
                    } else if f.is_hot {
                        Some(".text.hot".to_string())
                    } else {
                        None
                    }
                });
                if let Some(sec_name) = effective_section.as_ref() {
                    if sec_name.is_empty() {
                        continue;
                    }
                    if let Some(&func_start) = self.labels.get(f.name.name.as_str()) {
                        let func_size = self
                            .func_sizes
                            .get(f.name.name.as_str())
                            .copied()
                            .unwrap_or_else(|| {
                                self.compute_func_size_fallback(&f.name.name, func_start)
                            });
                        if func_size == 0 {
                            continue;
                        }
                        let emitted_start = self.function_emitted_start(func_start);
                        let emitted_size = func_size + (func_start - emitted_start);
                        let sec_idx = self.ensure_custom_section(sec_name, true, false);
                        // 与 `emit/functions.rs` 里「函数入口对齐」同一口径：节对齐是
                        // 对内容的声明，拿一个代码里没做到的更大对齐去写 sh_addralign，
                        // 链接期只会多垫一段没用的 nop。`-falign-functions=N`（内核 16）
                        // 把两者一起抬到 N，于是 `.noinstr.text`/`.init.text` 与 gcc 一致。
                        let func_align = f
                            .alignment
                            .unwrap_or(1)
                            .max(self.target.align_functions.max(1) as usize)
                            .max(1);
                        self.extra_sections[sec_idx].align =
                            self.extra_sections[sec_idx].align.max(func_align as u64);
                        let aligned = (self.extra_sections[sec_idx].data.len() + func_align - 1)
                            & !(func_align - 1);
                        self.pad_custom_section_to(sec_idx, aligned);
                        let sec_off = self.extra_sections[sec_idx].data.len() as u64;
                        // 从 .text 拷贝代码到自定义节，包含 patchable entry 前缀。
                        let code_slice = self.code
                            [emitted_start as usize..(emitted_start + emitted_size) as usize]
                            .to_vec();
                        self.extra_sections[sec_idx]
                            .data
                            .extend_from_slice(&code_slice);
                        // 暂时保留 .text 原代码；resolve() 修补本地跳转后会重新复制。
                        custom_func_ranges.push((
                            func_start,
                            emitted_start,
                            emitted_size as usize,
                            sec_idx as u64,
                            sec_off,
                        ));
                        custom_func_offsets.insert(
                            f.name.name.to_string(),
                            ((sec_idx + 7) as u16, sec_off + (func_start - emitted_start)),
                        );
                    }
                }
            }
        }

        // -ffunction-sections：将普通函数拆到 .text.<name>，供链接期 --gc-sections 剔除
        if self.function_sections {
            let mut per_func: Vec<FuncDecl> = vec![];
            for decl in &prog.decls {
                if let Decl::Func(f) = decl {
                    if f.body.is_some() && f.section.is_none() && !f.is_cold {
                        per_func.push(f.as_ref().clone());
                    }
                    if let Some(body) = &f.body {
                        Self::collect_nested_funcs(&body.items, &mut per_func);
                    }
                }
            }
            for f in &per_func {
                if custom_func_offsets.contains_key(f.name.name.as_str()) {
                    continue;
                }
                if f.section.is_some() || f.is_cold {
                    continue;
                }
                if let Some(&func_start) = self.labels.get(f.name.name.as_str()) {
                    let func_size = self
                        .func_sizes
                        .get(f.name.name.as_str())
                        .copied()
                        .unwrap_or_else(|| {
                            self.compute_func_size_fallback(&f.name.name, func_start)
                        });
                    if func_size == 0 {
                        continue;
                    }
                    let emitted_start = self.function_emitted_start(func_start);
                    let emitted_size = func_size + (func_start - emitted_start);
                    let sec_name = format!(".text.{}", f.name.name);
                    let sec_idx = self.ensure_custom_section(&sec_name, true, false);
                    // attribute((used)): 标记 SHF_GNU_RETAIN 防止 gc-sections 移除
                    if f.is_used_attr {
                        self.extra_sections[sec_idx].flags |=
                            crate::codegen::shared::elf::SHF_GNU_RETAIN;
                    }
                    let func_align = f
                        .alignment
                        .unwrap_or(1)
                        .max(self.target.align_functions.max(1) as usize)
                        .max(1);
                    self.extra_sections[sec_idx].align =
                        self.extra_sections[sec_idx].align.max(func_align as u64);
                    let aligned = (self.extra_sections[sec_idx].data.len() + func_align - 1)
                        & !(func_align - 1);
                    self.pad_custom_section_to(sec_idx, aligned);
                    let sec_off = self.extra_sections[sec_idx].data.len() as u64;
                    let code_slice = self.code
                        [emitted_start as usize..(emitted_start + emitted_size) as usize]
                        .to_vec();
                    self.extra_sections[sec_idx]
                        .data
                        .extend_from_slice(&code_slice);
                    custom_func_ranges.push((
                        func_start,
                        emitted_start,
                        emitted_size as usize,
                        sec_idx as u64,
                        sec_off,
                    ));
                    custom_func_offsets.insert(
                        f.name.name.to_string(),
                        ((sec_idx + 7) as u16, sec_off + (func_start - emitted_start)),
                    );
                }
            }
        }

        // 字符串引用 → rodata 定址的前置条件：每个被引用过的内容键都已在池里。
        //
        // 这里原本是一趟「兜底补拷贝」—— 把 `string_refs` 里还没进池的键再
        // `extend` 进 `rodata`。它把并行发射的「漏登记」掩盖成「产物看起来合法但
        // `.rodata` 多存一份」：旧 `merge_func_chunk` 从不把 chunk 的新键写回主
        // `string_pool`，于是每个被引用过的字符串都会在这里再落一份字节（实测
        // `tests/fixtures/c/main.c` 的 `.rodata` 28B → 56B，符号地址随之改变）。
        // 现在合并期按内容键重放已经保证「每个内部化条目在池里恰好一份字节、
        // 引用必然命中」，命中不了就是后端内部不变量破坏：只能报 E1105，绝不
        // 能再静默补一份（补一份就是把本缺陷写回产物）。
        // 保留补拷贝本身只为诊断可继续（否则会走到 `string_pool[&data]` 直接
        // panic），但报了 E1105 就是硬错，产物不会被当作合法输出交付。
        let string_data_list: Vec<Vec<u8>> =
            self.string_refs.iter().map(|(_, d)| d.clone()).collect();
        for data in &string_data_list {
            if !self.string_pool.contains_key(data) {
                self.report_internal_bug(
                    "E1105",
                    format!(
                        "string reference at .text+{:#x} has no interned rodata entry for {:?} \
                         (pool has {} entries, .rodata is {} bytes)",
                        self.string_refs
                            .iter()
                            .find(|(_, d)| *d == *data)
                            .map(|(p, _)| *p)
                            .unwrap_or(0),
                        data,
                        self.string_pool.len(),
                        self.rodata.len()
                    ),
                    "rodata 内部化条目的登记与引用必须同时到达主 Codegen; \
                     不要用 DCC_NO_PARALLEL / -j1 绕过, 请修 merge_chunk_rodata",
                );
                let off = self.rodata.len() as u64;
                self.rodata.extend_from_slice(data);
                self.string_pool.insert(data.clone(), off);
            }
        }

        // 搬迁区间表的四个字段必须是 `(发射起点, 发射长度, 目标节下标, 目标节内起点)`：
        // `final_text_loc` 就是按这个含义读它的（`pos >= start && pos < start + size`，
        // 节号取 `sec_idx + 7`）。以前这里写的是 `(func_start, emitted_start, emitted_size,
        // sec_idx)` —— 整行往后错了一格：起点用了函数起点、长度用了发射起点、节号用了
        // **发射长度**、节内偏移用了节号。于是 `final_text_loc` 算出来的「最终节」是一堆
        // 不存在的节号（探针里看到的 `sec 359`/`sec 353` 就是 `emitted_size + 7`），两边
        // 又总是「相等」⇒ 跨节的跳转被当成同节而**写死位移**，也不发重定位。链接期表现为
        // objtool `can't find jump dest instruction`（实测 `arch/x86/kernel/traps.o` 的
        // `.altinstr_replacement+0x2f/0x34/0x39/0x3e`，与 bugs.o/events core.o/xstate.o 同一根因）。
        let move_ranges: Vec<(u64, u64, usize, u64)> = custom_func_ranges
            .iter()
            .map(|(_, emitted_start, emitted_size, sec_idx, sec_off)| {
                (*emitted_start, *emitted_size as u64, *sec_idx as usize, *sec_off)
            })
            .chain(self.pushsection_code_ranges.iter().copied())
            .collect();
        // 同一张表留给 `pushsection_sym_loc`：符号表阶段还要用「函数搬去了哪个节」
        // 把函数体内的 asm 标号定节（见该函数注释）。
        self.custom_func_move_ranges = move_ranges
            .iter()
            .take(custom_func_ranges.len())
            .copied()
            .collect();
        crate::debug::dbg_lap("cg-move-sections", &mut lap);

        // IFUNC / CPUID 合成体：必须晚于上面那个 `move_ranges` 快照（自定义节搬迁只
        // 覆盖用户函数区间，合成代码不能被搬走），又必须早于 `patch_local_jumps`
        // （resolver 里的 `.L` 前向跳转要和其他函数一起回填，未定义即 E1102）与
        // `collect_rel_symbols`（resolver / IFUNC / `__dcc_cpu_model` 要进 symtab）。
        self.emit_ifunc_synthesis(prog);
        crate::debug::dbg_rss("cg-ifunc");
        crate::debug::dbg_lap("cg-ifunc", &mut lap);
        // 所有标签已发射完成后, 先修补本地跳转, 并把最终仍未解析
        // asm 符号跳转转换为 pending code relocation。符号表收集
        // 依赖 pending_code_rels 中的外部符号, 所以必须先于符号表收集。
        self.patch_local_jumps(&move_ranges);

        // C++ 零成本异常: LSDA 必须在符号表定稿之前落位 —— FDE 的 LSDA 字段要
        // 引用 `.gcc_except_table` 节符号, 而局部符号只能排在全局符号之前。
        self.assemble_eh_lsda();
        crate::debug::dbg_lap("cg-patch-jumps", &mut lap);
        // 收集所有符号 (STN_UNDEF → LOCAL → GLOBAL)。
        // 自 monolith 恢复的完整 ET_REL symtab 构建 (elf/rel_symbols.rs)：
        // 含 asm 函数符号、alias/target_clones 变体、嵌套函数、__mcount_loc、
        // pushsection 标签符号、section 符号与 implicit UND。迁移期间曾被
        // 降级为复用 exec 路径的 collect_exec_symbols (仅剩死代码变量循环)。
        self.collect_rel_symbols(prog, &custom_func_offsets);
        crate::debug::dbg_rss("cg-collect-symbols");
        crate::debug::dbg_lap("cg-collect-symbols", &mut lap);
        // 符号表定稿后发射 ET_REL 重定位、
        // init/fini_array 节与自定义节重定位搬迁。
        self.emit_rel_relocations(prog, &custom_func_ranges);
        crate::debug::dbg_rss("cg-rel-relocations");
        crate::debug::dbg_lap("cg-rel-relocations", &mut lap);
        // C++ 零成本异常: 类型表重定位按符号名查索引, 因此必须在符号表定稿后。
        self.emit_eh_relocations();
        crate::debug::dbg_lap("cg-eh-relocations", &mut lap);
    }

    /// `.bss` / `.bss.*` 才是「不占文件空间的 NOBITS」。
    ///
    /// `__attribute__((section))` 的未初始化变量**不能**按「有没有 init」决定节类型：
    /// 内核 `DEFINE_PER_CPU` 就是 `.data..percpu`（无初值），而 `setup_per_cpu_areas`
    /// 靠文件里的零模板整段 `memcpy(__per_cpu_start, …, __per_cpu_end - __per_cpu_start)`
    /// 初始化每个 CPU 的区域 —— 发成 NOBITS 那部分在文件里不存在，复制到的就是相邻
    /// 节的字节（percpu 变量初值随机）。gcc 对带 section 属性的无初值变量发 PROGBITS。
    fn is_bss_section_name(name: &str) -> bool {
        name == ".bss" || name.starts_with(".bss.")
    }

    /// 静态地址常量折叠: &x / (T*)&x / &((arr + i)->f) / arr + n 等
    /// 统一走 const_eval 的 ConstValue::Addr (符号 + 字节偏移)。
    pub(crate) fn static_addr_parts(init: &Expr) -> Option<(String, i64)> {
        match const_eval::eval_full(init, false) {
            Ok(const_eval::ConstValue::Addr { name, offset }) => Some((name, offset as i64)),
            _ => None,
        }
    }

    pub(crate) fn compute_func_size_fallback(&self, _name: &str, func_start: u64) -> u64 {
        // 收集所有函数起始位置，找到当前函数之后的下一个函数
        let mut all_starts: Vec<u64> = self.labels.values().copied().collect();
        all_starts.sort();
        // 找到 func_start 之后的下一个起始位置
        let next_start = all_starts
            .iter()
            .find(|&&s| s > func_start)
            .copied()
            .unwrap_or(self.code.len() as u64);
        next_start.saturating_sub(func_start)
    }

    fn function_emitted_start(&self, func_start: u64) -> u64 {
        let prefix_len = self
            .patchable_function_entry
            .map(|(n, m)| m.min(n) as u64)
            .unwrap_or(0);
        func_start.saturating_sub(prefix_len)
    }

    pub(crate) fn pad_custom_section_to(&mut self, sec_idx: usize, len: usize) {
        let section = &mut self.extra_sections[sec_idx];
        let fill = if section.flags & crate::codegen::shared::elf::SHF_EXECINSTR != 0 {
            0x90
        } else {
            0
        };
        section.data.resize(len, fill);
    }

    fn final_text_loc(pos: u64, move_ranges: &[(u64, u64, usize, u64)]) -> (u16, u64) {
        // 区间会**嵌套**：可执行 pushsection 的代码是嵌在函数发射流里的，`at` 同时落在
        // 「函数搬到 .init.text」和「这段代码搬到 .altinstr_aux」两个区间内。必须取最内层
        // （长度最小）那一层，否则 `.altinstr_aux` 里的 `jnz %l[t_yes]` 会被当成与目标
        // 同节（都算到 .init.text）而写死位移，等真正的代码被搬到 aux 后位移全错 ——
        // 实测 map_kernel.o 的 aux 只有 `jnz +5 / jmp +0x15`，两个目的地址都在节外，
        // objtool 报 `can't find jump dest instruction at .altinstr_aux+0x2c`。
        move_ranges
            .iter()
            .filter(|(start, size, _, _)| pos >= *start && pos < *start + *size)
            .min_by_key(|(_, size, _, _)| *size)
            .map(|(start, _size, sec_idx, sec_off)| {
                ((*sec_idx + 7) as u16, *sec_off + (pos - *start))
            })
            .unwrap_or((1u16, pos))
    }

    /// 后端内部不变量破坏的统一上报通道。
    ///
    /// 这类诊断与用户代码无关 (不是前端错误), 但绝不能再往下降级成静默产物。
    /// 走既有的 `Diagnostic` / `Severity::Error` 通道 (与 E1100 同一条路径),
    /// 由 driver 统一以非零退出码终止编译。
    pub(in crate::codegen::x86_64) fn report_internal_bug(
        &mut self,
        code: &'static str,
        msg: String,
        hint: &str,
    ) {
        self.diagnostics.push(Diagnostic {
            sev: crate::diagnostics::Severity::Error,
            code,
            msg,
            span: crate::diagnostics::Span::point("<codegen>", 0, 0),
            hint: Some(hint.to_string()),
            source_line: None,
        });
    }

    fn patch_local_jumps(&mut self, move_ranges: &[(u64, u64, usize, u64)]) {
        let pending = std::mem::take(&mut self.pending);
        for p in pending {
            let Some(&dst) = self.labels.get(&p.target) else {
                // 缺陷 D: 只能降级「合法外部符号」。编译器自己造的 `.L` 标号不进
                // symtab, 把它的跳转当成一条 PC32 重定位发出去, 链接期只能解析成
                // 空符号 / 未定义全局 —— 静默误编译。
                if Self::is_internal_label(&p.target) {
                    self.report_internal_bug(
                        "E1102",
                        format!(
                            "jump at .text+{:#x} targets internal label '{}' which is never defined \
                             in this TU",
                            p.at, p.target
                        ),
                        "do not fall back to an external relocation for a compiler-generated .L label",
                    );
                    continue;
                }
                if self.relocatable {
                    // `push $sym` 的 imm32 是**绝对地址**（GAS: R_X86_64_32S），不是
                    // 相对位移。旧代码把它和跳转混在同一个 `!p.is_push_imm` 闸门后面，
                    // ET_REL 下未命中的符号直接落到 E1100。
                    let rel_type = if p.is_push_imm {
                        crate::codegen::shared::elf::R_X86_64_32S
                    } else {
                        crate::codegen::shared::elf::R_X86_64_PC32
                    };
                    let rel_off = p.disp_offset;
                    self.pending_code_rels.push(PendingCodeRel {
                        offset: rel_off,
                        symbol: p.target,
                        rel_type,
                        addend: if p.is_push_imm { 0 } else { -4 },
                    });
                    continue;
                }
                self.pending.push(p);
                continue;
            };
            let off = p.disp_offset as usize;
            if p.is_push_imm {
                // push $label: imm32 = 标签的**绝对地址**（低 32 位），不是节内偏移。
                //
                // 旧实现直接写 `dst`（`self.code` 里的发射坐标），既不判断 relocatable、
                // 也不加节基址、更不发重定位：ET_REL 产物里 `pushq $1f` 就成了
                // `push $0x86dc`（`1:` 在本 TU .text 的偏移）。现场是
                // arch/x86/include/asm/sync_core.h 的 iret_to_self()：iretq 从栈上
                // 弹出这个“地址”当 CS/RIP，QEMU 立刻 #GP(e=2020)，随后栈指针被
                // 弹成垃圾、异常打印二次 #PF。
                //
                // 正确口径与 GAS 一致：ET_REL 发 `R_X86_64_32S`，符号取标签**最终
                // 所在节**的 STT_SECTION（`.text` 或被 pushsection 搬走的自定义节），
                // addend = 节内偏移；链接期 S + A 才是运行期绝对地址。
                if self.relocatable {
                    let (sec, sec_off) = Self::final_text_loc(dst, move_ranges);
                    let symbol = match sec {
                        1 => Some(".text".to_string()),
                        n if n >= 7 => self
                            .extra_sections
                            .get((n - 7) as usize)
                            .map(|s| s.name.clone()),
                        _ => None,
                    };
                    match symbol {
                        Some(symbol) => self.pending_code_rels.push(PendingCodeRel {
                            offset: p.disp_offset,
                            symbol,
                            rel_type: crate::codegen::shared::elf::R_X86_64_32S,
                            addend: sec_off as i64,
                        }),
                        None => self.report_internal_bug(
                            "E1106",
                            format!(
                                "push-immediate at .text+{:#x} targets label '{}' in reserved \
                                 section {}",
                                p.at, p.target, sec
                            ),
                            "push $label 只能指向 .text 或自定义节的标号",
                        ),
                    }
                } else {
                    // ET_EXEC: 代码偏移 0 对应虚拟地址 `self.entry`。
                    let addr = self.entry + dst;
                    self.code[off..off + 4].copy_from_slice(&(addr as i32).to_le_bytes());
                }
            } else {
                let (src_sec, src_at) = Self::final_text_loc(p.at, move_ranges);
                let src_next = src_at + (p.next_ip - p.at);
                let (dst_sec, dst_pos) = Self::final_text_loc(dst, move_ranges);
                // 报障用的逐跳决策（`DCC_DBG_XJUMP=1`）：每条待回填的本地跳转都打一行，
                // 重点是「两边命中哪个区间、走了写死位移还是发重定位」。靠它
                // 抓到 `move_ranges` 字段错位的（两边总是被算成同一个不存在的节号，
                // 于是跨节跳转全被写死位移），靶子是 `arch/x86/kernel/traps.o` 的
                // `.altinstr_replacement+0x2f/0x34/0x39/0x3e`。只读不改产物字节。
                if std::env::var_os("DCC_DBG_XJUMP").is_some() {
                    let in_range = move_ranges
                        .iter()
                        .position(|(s, z, _, _)| p.at >= *s && p.at < *s + *z);
                    let dst_in = move_ranges
                        .iter()
                        .position(|(s, z, _, _)| dst >= *s && dst < *s + *z);
                    eprintln!(
                        "XJUMP target={} at={:#x} src={:#x}(sec {}) dst={:#x} dst_pos={:#x}(sec {}) disp={:#x} 命中区间={:?}/{:?} 分支={} relocatable={}",
                        p.target,
                        p.at,
                        src_next,
                        src_sec,
                        dst,
                        dst_pos,
                        dst_sec,
                        (dst_pos as i64) - (src_next as i64),
                        in_range,
                        dst_in,
                        if src_sec == dst_sec { "写死位移" } else { "发重定位" },
                        self.relocatable
                    );
                }
                let rel_off = p.disp_offset as usize;
                if src_sec == dst_sec {
                    let rel = (dst_pos as i64) - (src_next as i64);
                    self.code[rel_off..rel_off + 4].copy_from_slice(&(rel as i32).to_le_bytes());
                } else if self.relocatable {
                    // 跨节跳转**不能**用标号名当符号：`.L` 内部标号不进 symtab
                    // （`reloc_sym_index` 会报 E1103 并丢弃），连 C 标签的内部名也一样。
                    // GAS 的口径是「目标节符号 + 节内偏移」：`.text` 或被 pushsection
                    // 搬走的自定义节，addend = 节内偏移 - 4（PC32 的 P 是 disp32 字段）。
                    let symbol = match dst_sec {
                        1 => Some(".text".to_string()),
                        n if n >= 7 => self
                            .extra_sections
                            .get((n - 7) as usize)
                            .map(|s| s.name.clone()),
                        _ => None,
                    };
                    match symbol {
                        Some(symbol) => self.pending_code_rels.push(PendingCodeRel {
                            offset: p.disp_offset,
                            symbol,
                            rel_type: crate::codegen::shared::elf::R_X86_64_PC32,
                            addend: dst_pos as i64 - 4,
                        }),
                        None => self.report_internal_bug(
                            "E1107",
                            format!(
                                "cross-section jump at .text+{:#x} targets label '{}' in reserved \
                                 section {}",
                                p.at, p.target, dst_sec
                            ),
                            "jump targets must live in .text or a .pushsection section",
                        ),
                    }
                } else {
                    let rel = (dst as i64) - (p.next_ip as i64);
                    self.code[rel_off..rel_off + 4].copy_from_slice(&(rel as i32).to_le_bytes());
                }
            }
        }

        // 内联 asm `lea (2f)(%rip)` / `mov 2f(%rip), %reg` 一类「RIP-relative 引用本 TU
        // 内部标号」的操作数。GAS 的结算口径是「目标节符号 + 节内偏移」，绝不把 `.L`
        // 标号本身当外部符号发重定位（它不进 symtab）。这里是唯一结算点：全部标号与
        // pushsection 搬迁区间都已定稿。
        //   * 目标在 `.text`（含被搬进自定义节的可执行 pushsection 区间）→
        //     `final_text_loc` 折成最终节号；
        //   * 目标在 pushsection 数据节（`__bug_table` / `.discard.*` …）→
        //     `pushsection_label_offsets` 里已有“节内偏移”的真身坐标 —— `self.labels`
        //     对它们只有 `.text` 发射坐标，是错的那一份。
        // addend = 节内偏移 - 4：PC32 的 P 是 disp32 字段本身，下一指令在 P+4。
        for (disp_pos, label) in std::mem::take(&mut self.pending_asm_internal_symdisp_rels) {
            let target: Option<(u16, u64)> = self
                .pushsection_label_offsets
                .get(&label)
                .map(|&(sec_idx, off)| ((sec_idx + 7) as u16, off))
                .or_else(|| {
                    self.labels
                        .get(&label)
                        .map(|&pos| Self::final_text_loc(pos, move_ranges))
                });
            let Some((target_sec, target_off)) = target else {
                self.report_internal_bug(
                    "E1102",
                    format!(
                        "inline asm RIP-relative operand at .text+{:#x} references internal \
                         label '{}' which is never defined in this TU",
                        disp_pos, label
                    ),
                    "a compiler-generated .L label must be defined by the asm block emitter; \
                     do not turn it into a relocation against an external symbol",
                );
                continue;
            };
            let section = match target_sec {
                1 => ".text".to_string(),
                n if n >= 7 => self.extra_sections[(n - 7) as usize].name.clone(),
                _ => {
                    self.report_internal_bug(
                        "E1102",
                        format!(
                            "internal label '{}' resolves to reserved section index {}",
                            label, target_sec
                        ),
                        "internal asm labels must live in .text or a .pushsection section",
                    );
                    continue;
                },
            };
            self.pending_code_rels.push(PendingCodeRel {
                offset: disp_pos,
                symbol: section,
                rel_type: crate::codegen::shared::elf::R_X86_64_PC32,
                addend: target_off as i64 - 4,
            });
        }

        // 内联 asm「符号位移 + 寄存器基址」（`sym(%rax)` / `16+sym(%rax)` /
        // `sym(,%rdi,8)`）的 disp32：符号的**绝对地址**，与 GAS 一致发
        // `R_X86_64_32S`（PC32 是 RIP 相对的语义，在这里全错）。
        //   * 外部符号：直接进 `pending_code_rels`，addend = 用户加数；
        //   * 编译器自造标号：按「目标节符号 + 节内偏移 + 用户加数」结算
        //     （`.L` 不进 symtab，同 `pending_asm_internal_symdisp_rels` 口径，
        //     只是没有 PC32 的 -4）。
        for (disp_pos, sym, user_addend) in std::mem::take(&mut self.pending_asm_abs32_rels) {
            if self.globals_raw.get(&sym).is_some_and(|g| !g.is_tls) {
                // Defined data/rodata/bss symbol (including `.Lsl...` static
                // locals whose names look like internal labels).  Emit a normal
                // R_X86_64_32S relocation against the object symbol.
                self.pending_code_rels.push(PendingCodeRel {
                    offset: disp_pos,
                    symbol: sym,
                    rel_type: crate::codegen::shared::elf::R_X86_64_32S,
                    addend: user_addend as i64,
                });
            } else if Self::is_internal_label(&sym) || self.pushsection_label_offsets.contains_key(&sym) {
                let target: Option<(u16, u64)> = self
                    .pushsection_label_offsets
                    .get(&sym)
                    .map(|&(sec_idx, off)| ((sec_idx + 7) as u16, off))
                    .or_else(|| {
                        self.labels
                            .get(&sym)
                            .map(|&pos| Self::final_text_loc(pos, move_ranges))
                    });
                let Some((target_sec, target_off)) = target else {
                    self.report_internal_bug(
                        "E1102",
                        format!(
                            "inline asm ABS32 operand at .text+{:#x} references internal label \
                             '{}' which is never defined in this TU",
                            disp_pos, sym
                        ),
                        "a compiler-generated .L label must be defined by the asm block emitter",
                    );
                    continue;
                };
                let section = match target_sec {
                    1 => ".text".to_string(),
                    n if n >= 7 => self.extra_sections[(n - 7) as usize].name.clone(),
                    _ => {
                        self.report_internal_bug(
                            "E1102",
                            format!(
                                "internal label '{}' resolves to reserved section index {}",
                                sym, target_sec
                            ),
                            "internal asm labels must live in .text or a .pushsection section",
                        );
                        continue;
                    },
                };
                self.pending_code_rels.push(PendingCodeRel {
                    offset: disp_pos,
                    symbol: section,
                    rel_type: crate::codegen::shared::elf::R_X86_64_32S,
                    addend: target_off as i64 + user_addend as i64,
                });
            } else {
                self.pending_code_rels.push(PendingCodeRel {
                    offset: disp_pos,
                    symbol: sym,
                    rel_type: crate::codegen::shared::elf::R_X86_64_32S,
                    addend: user_addend as i64,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Abi, Arch, Os, TargetTriple};
    use crate::diagnostics::Severity;

    fn x86() -> Codegen {
        Codegen::new(Target::resolve(&TargetTriple {
            arch: Arch::X86_64,
            vendor: "unknown".into(),
            os: Os::Linux,
            abi: Abi::Gnu,
            x86_bits: TargetTriple::NATIVE_BITS,
        }))
    }

    fn jump(target: &str) -> PendingJump {
        PendingJump {
            at: 0,
            target: target.to_string(),
            kind: JumpKind::Jmp,
            disp_offset: 1,
            next_ip: 5,
            is_push_imm: false,
        }
    }

    fn err_codes(cg: &Codegen) -> Vec<&'static str> {
        cg.diagnostics
            .iter()
            .filter(|d| d.sev == Severity::Error)
            .map(|d| d.code)
            .collect()
    }

    /// 槽数超过上限的 volatile 局部不得按槽枚举。
    ///
    /// `volatile char big[0x100000000UL]` 的 VLA 在 `var_alloc_slots` 里是 5.4 亿槽，
    /// 逐槽插入实测把编译拖到 6 分钟 / 5.9 GB RSS（`perf_regression` 的 30 秒上限
    /// 直接超时）。溢出时唯一的正确方向是整体关闭本函数的槽事实：少削几条只丢优化，
    /// 漏登记一条 volatile 槽就是静默错值。
    #[test]
    fn huge_volatile_object_disables_slot_facts_instead_of_enumerating_them() {
        let mut cg = x86();
        cg.volatile_locals.insert("big".into(), 536_870_912);
        cg.note_volatile_var_slots("big", -64);
        assert!(cg.volatile_slots_overflow, "超大 volatile 必须触发整体关闭");
        assert!(cg.volatile_frames.is_empty(), "溢出时不得留下一半屏障");
    }

    /// 反向守卫：普通大小的 volatile 局部仍要逐槽登记（否则块内优化会把它的槽
    /// 当成普通槽转发，那次访问就凭空少了一次）。
    #[test]
    fn ordinary_volatile_object_still_enumerates_every_slot() {
        let mut cg = x86();
        cg.volatile_locals.insert("v".into(), 2);
        cg.note_volatile_var_slots("v", -64);
        assert!(!cg.volatile_slots_overflow);
        assert!(cg.volatile_frames.contains(&-64));
        assert!(cg.volatile_frames.contains(&-56));
    }

    /// 缺陷 D: `patch_local_jumps` 只能把「合法外部符号」降级成一条 PC32 重定位。
    /// 编译器自己造的 `.L` 标号不进 symtab, 降级后链接期只能解析成空符号,
    /// 而 `jmp_rel32` 留下的 `0,0,0,0` 占位若不回填语义等于「跳下一条」。
    #[test]
    fn undefined_internal_label_jump_is_not_downgraded_to_a_relocation() {
        let mut cg = x86();
        cg.relocatable = true;
        cg.code = vec![0xE9, 0, 0, 0, 0];
        cg.pending.push(jump(".Lnope"));
        cg.patch_local_jumps(&[]);
        assert!(cg.pending_code_rels.is_empty(), "内部标号不得变成外部重定位");
        assert_eq!(err_codes(&cg), vec!["E1102"]);
        assert!(cg.diagnostics[0].msg.contains(".Lnope"));
    }

    /// 反向守卫: 外部符号在 `-c` 下仍必须降级成重定位, 不得误报。
    /// 把这一条误报成后端 bug 等于封死所有 `-c` 外部跳转。
    #[test]
    fn external_jump_still_downgrades_to_pc32_relocation() {
        let mut cg = x86();
        cg.relocatable = true;
        cg.code = vec![0xE9, 0, 0, 0, 0];
        cg.pending.push(jump("printf"));
        cg.patch_local_jumps(&[]);
        assert_eq!(cg.pending_code_rels.len(), 1);
        assert_eq!(cg.pending_code_rels[0].symbol, "printf");
        assert!(cg.diagnostics.is_empty(), "unexpected: {:?}", err_codes(&cg));
    }

    /// 已定义的内部标号仍须就地回填 (本改动不得改变正常路径的任何字节)。
    #[test]
    fn defined_internal_label_is_patched_in_place() {
        let mut cg = x86();
        cg.relocatable = true;
        cg.code = vec![0xE9, 0, 0, 0, 0, 0x90, 0x90];
        cg.labels.insert(".L0".to_string(), 6);
        cg.pending.push(jump(".L0"));
        cg.patch_local_jumps(&[]);
        assert!(cg.pending_code_rels.is_empty());
        assert!(cg.diagnostics.is_empty(), "unexpected: {:?}", err_codes(&cg));
        let disp = i32::from_le_bytes(cg.code[1..5].try_into().unwrap());
        assert_eq!(disp, 6 - 5, "disp32 必须等于 dst - next_ip");
    }

    /// **`Spill(槽号)` 与「同一个偏移的 `Stack` 家」必须发出逐字节相同的指令**。
    ///
    /// 这条对拍就是「翻译只发生在一处」的证据：三个消费臂（取地址 / 读 / 写）如果此哪个
    /// 自己拿槽号当偏移用（少翻译一次）或翻译两次（多减一层），字节流当场分叉。比直接匹配
    /// 位移字节好：它不依赖宽度/寻址形式，将来改 `load_stack` 的编码不会把用例弄假。
    ///
    /// 最后一句钉住「不是靠回退到 var_map 旧槽凑上的」：同一个名字没有家时算出来的
    /// 坐标必须与带里那个不同（否则本用例三个臂可以全部走回退而照样绿）。
    #[test]
    fn spill_home_goes_through_the_single_translation_point() {
        use crate::codegen::x86_64::abi::layout::{
            FramePlan, LayoutMap, CX_FRAME_BAND, TRAMP_RESERVE, VEC_RESERVE,
        };
        use crate::location::Location;
        let mut cg = x86();
        cg.frame_layout = LayoutMap::resolve(&FramePlan {
            temp_slots: 2,
            cs_slots: 4,
            top_cell: true,
            var_bytes: 512,
            // 晚分配带与本用例无关（测的是 spill 翻译点），传 0 保持原有坐标
            late_slots: 0,
            sret_need: 64,
            sret_ptr_slot: 0,
            va_slots: 0,
            static_chain_slot: 0,
            bf_rmw_reserve: 0,
            // 两条带在本用例里都给「历史上恒给」的尺寸，以免坐标平移掺进被测的那件事。
            cx_band: CX_FRAME_BAND,
            vec_reserve: VEC_RESERVE,
            tramp_reserve: TRAMP_RESERVE,
            stack_reserve: 48,
            spill_slots: 3,
        });
        assert_eq!(cg.frame_layout.spill_band_bytes, 24, "本用例需要一个非零 band");
        let want = cg.frame_layout.spill_off(1);
        cg.homes
            .insert(crate::symbol::Sym::intern("v"), (Location::Spill(1), Type::Long));
        // Spill 家的声明不占变量槽 —— 三个消费臂拿到的坐标都来自 spill band，
        // `var_map` 里不应再有同名条目（否则就是同一对象双份计费）。
        assert!(!cg.var_map.contains_key("v"), "Spill 家不得同时登记变量槽");
        assert_eq!(cg.stack_home_off("v"), want, "取地址必须走 spill_off");

        // `code.clear()` 只是测试的隔离手法；窥孔窗口记在 `peep_last` 里，不跟着
        // 字节一起清。不清就会把「上一次清空前同地址的 load」当成相邻重复而删掉
        // （规则 1），下面两条等式就变成空跑的相等。
        cg.code.clear();
        cg.peep_last = None;
        cg.peep_prev = None;
        cg.block_state.reset();
        cg.mov_from_stack(0, "v");
        let read_spill = cg.code.clone();
        cg.code.clear();
        cg.peep_last = None;
        cg.peep_prev = None;
        cg.block_state.reset();
        cg.mov_to_stack(0, "v");
        let write_spill = cg.code.clone();

        // 换成显式 `Stack(want)`（同一个坐标）：两条发射序列必须逐字节相同
        cg.homes
            .insert(crate::symbol::Sym::intern("v"), (Location::Stack(want), Type::Long));
        cg.code.clear();
        cg.peep_last = None;
        cg.peep_prev = None;
        cg.block_state.reset();
        cg.mov_from_stack(0, "v");
        let read_stack = cg.code.clone();
        cg.code.clear();
        cg.peep_last = None;
        cg.peep_prev = None;
        cg.block_state.reset();
        cg.mov_to_stack(0, "v");
        let write_stack = cg.code.clone();
        assert_eq!(read_spill, read_stack, "读路的 spill_off 与 Stack 家发的字节不一样");
        assert_eq!(write_spill, write_stack, "写路的 spill_off 与 Stack 家发的字节不一样");
        assert!(
            !read_spill.is_empty() && !write_spill.is_empty(),
            "两侧都是空字节流 ⇒ 上面两条等式是空跑的相等"
        );

        // 没家时走 var_map：坐标与带里那个不同（排除「靠回退凑绿」）。这里**显式**
        // `register_var` 而不是拿 `var_offset` 的兜底：那条兜底已是
        // `E1134` 后端不变量破坏，本用例不得依赖一个错路才能成立。
        cg.homes.remove("v");
        cg.register_var("v", &crate::ast::Type::Long);
        assert_ne!(cg.stack_home_off("v"), want, "本用例必须真的在比较两个不同的坐标");
        // 而带外的家（Imm）仍得走点名报错，不得静默当成帧内坐标
        cg.homes
            .insert(crate::symbol::Sym::intern("w"), (Location::Imm(7), Type::Long));
        cg.stack_home_off("w");
        assert!(
            err_codes(&cg).contains(&"E1129"),
            "Imm 家必须仍报 E1129（没接线的家要可见地失败），实得 {:?}",
            err_codes(&cg)
        );
    }

    /// **发射期晚分配只能住在自己的带里**。
    ///
    /// 本用例把布局解算、预算、账面、到位判据四件事拉在一起对拍，因为它们只要有一件
    /// 与实际不一致，产物就会静默重叠（旧写法靠 `min_used` 夹逼避免那一幕，但夹逼本身
    /// 就是在已发射出去的 `sub rsp` 之下现场推坐标）：
    /// * 两个对象从带顶往下排，第三个就出带 ⇒ `E1133`；
    /// * 带里用掉的字节不得再压变量区水位（`var_map_total_slots` 不动），也不得
    ///   压低 `sret_region_base` 锚点（解算完它就不再动）；
    /// * 预算不足但位置还在帧内 ⇒ 仍要报 `E1133`（账面判据与到位判据两条独立）。
    #[test]
    fn late_allocation_lands_in_the_band_and_rejects_overrun() {
        use crate::codegen::x86_64::abi::layout::{
            FramePlan, LayoutMap, CX_FRAME_BAND, TRAMP_RESERVE, VEC_RESERVE,
        };
        let mut cg = x86();
        cg.frame_layout = LayoutMap::resolve(&FramePlan {
            temp_slots: 2,
            cs_slots: 4,
            top_cell: true,
            var_bytes: 128,
            late_slots: 2,
            sret_need: 64,
            sret_ptr_slot: 0,
            va_slots: 0,
            static_chain_slot: 0,
            bf_rmw_reserve: 0,
            // 两条带在本用例里都给「历史上恒给」的尺寸，以免坐标平移掺进被测的那件事。
            cx_band: CX_FRAME_BAND,
            vec_reserve: VEC_RESERVE,
            tramp_reserve: TRAMP_RESERVE,
            stack_reserve: 48,
            spill_slots: 0,
        });
        // 本用例需要非零带：带顶/带底不得重合，否则「在带内」是空条件
        assert_eq!(cg.frame_layout.late_band_bytes, 16, "需要一个两槽的带");
        // 预算与「规划已结束」由 `plan_late_slot_budget()` 写下，这里给同形的值
        cg.late_slot_budget = 2;
        cg.frame_planned = true;
        let sret_anchor_before = cg.sret_region_base;
        let var_slots_before = cg.var_map_total_slots;

        let a = cg.register_var("__compound_lit_1", &crate::ast::Type::Long);
        let b = cg.register_var("__compound_lit_2", &crate::ast::Type::Long);
        assert_eq!(a, cg.frame_layout.late_band_top - 8, "第一槽从带顶开始");
        assert_eq!(b, cg.frame_layout.late_band_top - 16, "第二槽接着往下");
        assert_eq!(b, cg.frame_layout.late_band_bottom(), "第二槽的最低字节恰在带底");
        assert_eq!(cg.late_slot_used, 2, "账面必须逐笔累加");
        assert!(cg.diagnostics.is_empty(), "带内分配不得报错: {:?}", err_codes(&cg));
        // 晚分配不得再动变量区水位与 sret 锚点（那两段现场推坐标的代码就是被删掉的）
        assert_eq!(cg.var_map_total_slots, var_slots_before, "带里的对象不占变量区");
        assert_eq!(cg.sret_region_base, sret_anchor_before, "锚点不再被晚分配压低");

        // 第三个：带里没地方了 ⇒ 账面与到位两条判据都得响
        let c = cg.register_var("__compound_lit_3", &crate::ast::Type::Long);
        assert_eq!(c, cg.frame_layout.late_band_bottom() - 8);
        assert!(
            err_codes(&cg).contains(&"E1133"),
            "超出预算的晚分配必须报 E1133，实得 {:?}",
            err_codes(&cg)
        );
        assert_eq!(cg.late_slot_used, 3, "报错后仍分配一个槽，只为后续流程不崩");
    }

    /// 「刚求出来的值在哪」必须是一条**可作废的记录**，而不是一个永远声称成立的常量。
    /// 本用例同时钉三件事：两种写法字节全等（不改产物）、记得到、任何新指令出去就作废。
    #[test]
    fn eval_holding_is_recorded_and_invalidated_by_the_single_sink() {
        use crate::location::{RegBank as RBank, RegId};
        let e = Expr::Int {
            v: 7,
            span: crate::diagnostics::Span::point("t.c", 1, 1),
            ty: Type::Int,
        };
        let mut a = x86();
        let mut b = x86();
        let held = a.gen_expr_value(&e);
        b.gen_expr(&e, Codegen::EVAL_BASE);
        assert_eq!(a.code, b.code, "持有记录不是只读事实：它改了发射字节");
        assert_eq!(
            held,
            RegId {
                bank: RBank::Gp,
                n: Codegen::EVAL_BASE
            },
            "落点必须由求值基址给出，而不是用例里手写一个 0"
        );
        assert_eq!(a.eval_held(), Some(held), "刚求完就应该查得到");
        // 核心语义：失效点就是唯一的追写出口。
        a.emit(&[0x90]);
        assert_eq!(a.eval_held(), None, "发了新指令后记录还声称有效 —— 那是陈旧值");
    }

    /// 持有记录不得活过一个函数：不准则新函数开头的 `eval_held()` 会拿到上一个函数留下的号。
    #[test]
    fn eval_holding_is_reset_per_function() {
        use crate::location::{RegBank as RBank, RegId};
        let (prog, _d) = crate::parser::parse(b"int q(void) { return 1; }", "t.c");
        let (m, _w) = crate::ir::lower(prog).unwrap();
        let src = m.source();
        let f = src
            .decls
            .iter()
            .find_map(|d| match d {
                crate::ast::Decl::Func(f) if f.name.name == "q" => Some(f.clone()),
                _ => None,
            })
            .expect("源里没有带体的 q");
        let mut cg = x86();
        cg.eval_holding = Some(RegId {
            bank: RBank::Gp,
            n: 3,
        });
        cg.compile_func(&f, src);
        assert_eq!(cg.eval_holding, None, "compile_func 必须复位持有记录");
    }

    /// `D738` 尺：把一段 C 走到 `-c` 的收集阶段，返回可直接读事实的 Codegen。
    fn d738_rel(src: &str) -> Codegen {
        let mut cg = x86();
        cg.relocatable = true;
        let (prog, _pd) = crate::parser::parse(src.as_bytes(), "d738.c");
        let (module, _ld) = crate::ir::lower(prog).expect("D738: 降到 IR");
        cg.compile_module(&module);
        cg
    }

    /// symtab 里那一枚符号 —— 链接期真正读的是它，不是 `globals_raw`。
    fn d738_sym<'a>(cg: &'a Codegen, name: &str) -> &'a crate::codegen::shared::elf::ElfSym {
        cg.symbols
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("D738: symtab 里没有 {name}"))
    }

    /// 本 TU 里所有复合字面量匿名对象的名字（键名由 `next_label` 决定，按前缀收）。
    fn d738_anon_names(cg: &Codegen) -> Vec<String> {
        cg.globals_raw
            .keys()
            .filter(|k| k.starts_with(".L.compound"))
            .cloned()
            .collect()
    }

    /// `D738` 行为本：**文件作用域的复合字面量是可写的静态对象**（gcc 实测把
    /// `__compound_literal.N` 发在 `.data`）。旧形状发在只读映像里 —— 写穿 ⇒
    /// `SIGSEGV`（退出码 139），且 `w` 的符号偏移被物化撑长的节冲掉后，指针槽里
    /// 装的是匿名对象自己的字节。钉四件：匿名对象所在节、它的初值字节跟着搬、
    /// 声明符自己的槽偏移与重定位同源、只读形的控制不许被搬。
    #[test]
    fn d738_file_scope_compound_literal_anon_object_lives_in_writable_data() {
        // A1 指针吃数组复合字面量
        let cg = d738_rel("int *w = (int[]){5, 6};\nint main(void){return 0;}\n");
        let anon = cg
            .globals_raw
            .get(".L.compound.0")
            .expect("A1: 匿名对象要进符号表");
        assert_eq!(anon.section, 3, "A1: 复合字面量发在 .data；.rodata(2)/.tdata(5) 都写不进去");
        assert!(anon.in_data_section, "A1: 地址换算也按可写节那一侧算");
        let off = anon.offset as usize;
        assert_eq!(
            &cg.data_section[off..off + 8],
            &[5, 0, 0, 0, 6, 0, 0, 0],
            "A1: 初值字节跟着搬进可写节"
        );
        let w = cg.globals_raw.get("w").expect("A1: 声明符自己也要有名字");
        assert_ne!(
            w.offset, anon.offset,
            "A1: 声明符的槽不许指到匿名对象身上（旧形把 5,6 当指针解引用 ⇒ 段错误）"
        );
        // 链接期真正读的是 symtab + rela：两枚符号各自的节与偏移都要对，
        // 且槽上的重定位必须指向匿名对象那一枚。
        assert_eq!(
            (d738_sym(&cg, ".L.compound.0").section, d738_sym(&cg, ".L.compound.0").value),
            (3, anon.offset),
            "A1: 匿名符号的节与偏移必须与它自己的字节同处一地"
        );
        assert_eq!(
            (d738_sym(&cg, "w").section, d738_sym(&cg, "w").value),
            (3, w.offset),
            "A1: `w` 的符号要指回自己的槽，不许停在匿名对象的偏移上"
        );
        assert!(
            cg.data_relocations.iter().any(|r| {
                r.offset == w.offset
                    && r.rel_type == crate::codegen::shared::elf::R_X86_64_64
                    && cg
                        .symbols
                        .get(r.sym_index as usize)
                        .is_some_and(|s| s.name.starts_with(".L.compound"))
            }),
            "A1: 槽偏移与重定位必须同源，实测 {:?}",
            cg.data_relocations
        );

        // A2 标量复合字面量取地址
        let cg = d738_rel("int *s = &(int){7};\nint main(void){return 0;}\n");
        let anon = cg
            .globals_raw
            .get(".L.compound.0")
            .expect("A2: 标量形同样物化");
        assert_eq!(anon.section, 3, "A2: 标量形也发在 .data");
        assert_eq!(
            &cg.data_section[anon.offset as usize..anon.offset as usize + 4],
            &[7, 0, 0, 0],
            "A2: 标量初值"
        );
        assert_ne!(cg.globals_raw.get("s").unwrap().offset, anon.offset, "A2: 槽偏移同样不重叠");

        // A3 结构体复合字面量取地址
        let cg = d738_rel(
            "struct S { int a; int b; };\nstruct S *p = &(struct S){9, 10};\nint main(void){return 0;}\n",
        );
        let anon = cg
            .globals_raw
            .get(".L.compound.0")
            .expect("A3: 结构形同样物化");
        assert_eq!(anon.section, 3, "A3: 结构形也发在 .data");
        assert_eq!(
            &cg.data_section[anon.offset as usize..anon.offset as usize + 8],
            &[9, 0, 0, 0, 10, 0, 0, 0],
            "A3: 结构初值字节"
        );

        // 总闸：任何一形都不许有匿名对象留在只读节 / TLS 映像里
        for src in [
            "int *w = (int[]){5, 6};\nint main(void){return 0;}\n",
            "int *s = &(int){7};\nint main(void){return 0;}\n",
            "struct S { int a; };\nstruct S *p = &(struct S){1};\nint main(void){return 0;}\n",
            "struct T { int *q; };\nstruct T t = { (int[]){3} };\nint main(void){return 0;}\n",
        ] {
            let cg = d738_rel(src);
            for name in d738_anon_names(&cg) {
                let g = &cg.globals_raw[&name];
                assert_eq!(
                    g.section, 3,
                    "总闸: {name} 落在节 {} —— 只读映像/ .tdata 都写不进去 ({src})",
                    g.section
                );
                assert!(g.in_data_section, "总闸: {name} 的地址换算走错侧 ({src})");
            }
        }

        // 控制 A4：字符串字面量的指针槽 —— 本体仍须在只读节，不许被顺手搬走
        let cg = d738_rel("char *g = \"abc\";\nint main(void){return 0;}\n");
        assert!(
            d738_anon_names(&cg).is_empty(),
            "A4: 字符串字面量不是复合字面量，不该有匿名对象"
        );
        assert!(cg.rodata.windows(3).any(|w| w == b"abc"), "A4: 字符串本体仍发在 .rodata");

        // 控制 A5：具名全局数组的字节本来就在 .data
        let cg = d738_rel("int arr[2] = {1, 2};\nint main(void){return 0;}\n");
        let arr = cg.globals_raw.get("arr").expect("A5: 具名数组有符号");
        assert_eq!(arr.section, 3, "A5: 具名对象本就在可写节，本站不许扰动它");
        assert_eq!(
            &cg.data_section[arr.offset as usize..arr.offset as usize + 8],
            &[1, 0, 0, 0, 2, 0, 0, 0],
            "A5: 具名初值不变"
        );

        // A6/A7 嵌套取地址形（初值列里的 `&(T){}`）：走座三那一枚方法
        d738_expect_cl_in_data(
            &d738_rel(
                "struct T { int *q; };\nstruct T t = { &(int){3} };\nint main(void){return 0;}\n",
            ),
            "A6",
            &[3, 0, 0, 0],
            Some("t"),
        );
        d738_expect_cl_in_data(
            &d738_rel("int *a[1] = { &(int){7} };\nint main(void){return 0;}\n"),
            "A7",
            &[7, 0, 0, 0],
            Some("a"),
        );

        // A8 自带链接（ET_EXEC）那一格：座二在 `-c` 尺上量不到，只能直接问它自己
        let mut cg = x86();
        cg.relocatable = false;
        let (prog, _pd) = crate::parser::parse(
            "int *w = (int[]){5, 6};\nint main(void){ return w[1]; }\n".as_bytes(),
            "d738.c",
        );
        let (module, _ld) = crate::ir::lower(prog).expect("A8: 降到 IR");
        cg.compile_module(&module);
        // 声明符那一格在 exec 侧不在 `data_section` 里（自有池），本站尺量不到 ⇒ 只钉
        // 「匿名对象住进可写池」这一格；重叠那一格由 A1/A6/A7 在 `-c` 侧守。
        d738_expect_cl_in_data(&cg, "A8", &[5, 0, 0, 0, 6, 0, 0, 0], None);
    }

    /// 一本「匿名对象的初值字节必须住在可写节、且声明符的槽是它自己那一格」的通用尺：
    /// 节、换算侧、字节落点、`.rodata` 里不许还留着同一串字节、声明符符号不许停在匿名对象头上。
    fn d738_expect_cl_in_data(cg: &Codegen, tag: &str, bytes: &[u8], owner: Option<&str>) {
        let names = d738_anon_names(cg);
        assert!(!names.is_empty(), "{tag}: 这一形要真的物化出匿名对象");
        for name in names {
            let g = &cg.globals_raw[&name];
            assert_eq!(g.section, 3, "{tag}: {name} 落在节 {} —— 只读映像写不进去", g.section);
            assert!(g.in_data_section, "{tag}: {name} 的地址换算走错侧");
            let off = g.offset as usize;
            assert_eq!(
                &cg.data_section[off..off + bytes.len()],
                bytes,
                "{tag}: 初值字节要在 .data 里"
            );
            assert!(
                !cg.rodata.windows(bytes.len()).any(|w| w == bytes),
                "{tag}: 同一串初值字节不许还留在 .rodata"
            );
            let Some(owner) = owner else { continue };
            let own = &cg.globals_raw[owner];
            assert_ne!(
                own.offset, g.offset,
                "{tag}: `{owner}` 的槽与匿名对象重叠（旧形：`st_value` 同为 0）"
            );
            assert_eq!(
                d738_sym(cg, owner).value,
                own.offset,
                "{tag}: `{owner}` 的符号要指回自己的槽"
            );
        }
    }

    /// `D739` 行为本：**一枚字符串字面量摊开成数组的元素**（省略边界时大小按摊开算，
    /// 明写边界时内容也照样摊开）—— gcc 实测 `sizeof((char[]){"xy"}) == 3`、
    /// `(char[]){"xy"}` 的内容是 `x y \0`，本站旧形两处都交 `1` 且内容只有 `'x'`（静默错值 ⇒
    /// 只看 `rc` 与报文量不出来，所以钉在跑值尺上；本尺从物化后的字节与符号大小读同一枚事实）。
    #[test]
    fn d739_string_literal_initializer_spreads_into_the_char_array_it_builds() {
        // ① 省略边界：大小 = 摊开的元素数（含收尾 0），内容 = 摊开的字节
        let cg = d738_rel("char *cp = (char[]){\"xy\"};\nint main(void){return 0;}\n");
        let g = &cg.globals_raw[".L.compound.0"];
        assert_eq!(g.size, 3, "D739: `(char[]) 带 xy` 的大小是 3，不是条目数 1");
        let off = g.offset as usize;
        assert_eq!(&cg.data_section[off..off + 3], b"xy\0", "D739: 内容要摊开");

        let cg = d738_rel("char *cp = (char[]){\"x\"};\nint main(void){return 0;}\n");
        let g = &cg.globals_raw[".L.compound.0"];
        assert_eq!(g.size, 2, "D739: 一枚字符也是 2（含收尾 0）");
        assert_eq!(&cg.data_section[g.offset as usize..g.offset as usize + 2], b"x\0");

        // ② 明写边界那一形：大小本来就对，**内容**仍要摊（两格独立）
        let cg = d738_rel("char *cp = (char[4]){\"xy\"};\nint main(void){return 0;}\n");
        let g = &cg.globals_raw[".L.compound.0"];
        assert_eq!(g.size, 4, "D739: 明写的边界不许被推断那一臂改写");
        assert_eq!(
            &cg.data_section[g.offset as usize..g.offset as usize + 4],
            b"xy\0\0",
            "D739: 余下的位补零"
        );

        // 控制：逐枚元素的形不许被摊开那一臂扰动
        let cg = d738_rel("char *cp = (char[]){'a', 'b', 0};\nint main(void){return 0;}\n");
        let g = &cg.globals_raw[".L.compound.0"];
        assert_eq!(g.size, 3, "控制: 三枚元素 ⇒ 3");
        assert_eq!(&cg.data_section[g.offset as usize..g.offset as usize + 3], b"ab\0");

        // 控制：整型数组仍按条目数
        let cg = d738_rel("int *w = (int[]){5, 6};\nint main(void){return 0;}\n");
        assert_eq!(cg.globals_raw[".L.compound.0"].size, 8, "控制: int[2] ⇒ 8 字节");

        // `sizeof` 那一臂也读同一座：`sizeof (char[]){"xyz"} == 4`
        let cg = d738_rel("int n = sizeof (char[]){\"xyz\"};\nint main(void){return 0;}\n");
        let g = cg
            .globals_raw
            .get("n")
            .expect("D739: sizeof 臂的读者要有符号");
        assert_eq!(
            &cg.data_section[g.offset as usize..g.offset as usize + 4],
            &[4, 0, 0, 0],
            "D739: `sizeof` 那一臂不许另算一份条目数"
        );

        // 具名声明符那一臂（`char sq[] = \"xy\"`）本来就对 ⇒ 改读同一座后不许退化
        let cg = d738_rel("char sq[] = \"xy\";\nint main(void){return 0;}\n");
        let g = cg.globals_raw.get("sq").expect("D739: 具名形要有符号");
        assert_eq!(g.size, 3, "D739: 具名形与字面量形必须答同一枚大小");
        assert_eq!(&cg.data_section[g.offset as usize..g.offset as usize + 3], b"xy\0");
    }

    /// `D738` 形状本：物化复合字面量共有**三座**（`global.rs` 的自由函数、
    /// `utils.rs` 的两枚方法），每一座都必须写死「可写节」，不许留只读臂；
    /// 声明符槽偏移的那一次复位只许在物化那一格出现一次。
    #[test]
    fn d738_three_seats_all_write_data_and_the_slot_offset_is_reset_once() {
        let strip = |s: &str| -> String {
            s.lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let free = strip(include_str!("mem/global.rs"));
        let util = strip(include_str!("emit/expr/utils.rs"));
        let init = strip(include_str!("elf/init_list.rs"));
        let own = strip(
            include_str!("codegen.rs")
                .split("\n#[cfg(test)]")
                .next()
                .unwrap_or(""),
        );

        // 座一：自由函数 —— 只读臂整个删掉（参数也不留，否则调用方还能选只读）
        assert_eq!(
            free.matches("pub fn materialize_compound_literal(cg: &mut Codegen, e: &Expr)")
                .count(),
            1,
            "D738: 文件作用域那一座只许一枚签名（带 `use_rodata` 的旧形等于留一只指读节的把手）"
        );
        assert_eq!(
            free.matches("cg.rodata").count(),
            0,
            "D738: 座一不许有只读臂（字符串字面量另有它自己的节，不归本站）"
        );
        assert_eq!(
            free.matches("tdata_section").count(),
            0,
            "D738: 自由函数不许再往 TLS 映像里写 —— 那是只读运行期"
        );
        assert_eq!(free.matches("let section = (base, 3u16);").count(), 1, "D738: 座一钉 .data");

        // 座二/座三：utils 的两枚方法
        assert_eq!(util.matches("self.rodata").count(), 0, "D738: 座二/座三同样不许有只读臂");
        assert_eq!(util.matches("tdata_section").count(), 0, "D738: 两枚方法都不许有 TLS 臂");
        assert_eq!(
            util.matches("let section = (base, 3u16);").count(),
            1,
            "D738: 座二（ET_EXEC）钉 .data"
        );
        assert_eq!(
            util.matches("section: 3,").count(),
            1,
            "D738: 座三（ET_REL）登记一笔 .data；座二用 `let section = (base, 3u16)` 那一形，\
             两处相加只许一笔 `section: 3,` —— 第二次登记（`AddrOf` 臂里再 insert 一份）由腿 L4/L6 \
             量过无牙 ⇒ 已删，登记归物化那一座"
        );
        assert_eq!(
            init.matches("self.materialize_compound_literal(").count(),
            1,
            "D738: 取地址臂只读一座，且不再自记一份事实"
        );
        assert_eq!(init.matches("section: 3,").count(), 0, "D738: 那一枚重复登记删了就别留壳");

        // 声明符自己的槽：物化撑长节之后，偏移只许在此复位一次
        assert_eq!(
            own.matches("offset = ref_off;").count(),
            1,
            "D738: 复位只在这一格；多一处等于第二个读者在自算槽偏移"
        );
        assert_eq!(
            own.matches("let mut offset = if initialized").count(),
            1,
            "D738: 捕获槽偏移的那一枚声明符只许一处可变"
        );
        assert_eq!(
            own.matches("let base = offset;").count(),
            1,
            "D738: 初始化列那一臂改用「先占槽再算」，基址只许从捕获的 `offset` 来"
        );
    }
}
