// src/ssa/build.rs - AST -> SSA 转换器: 唯一入口与 `Builder`
//
// 放什么: `Builder` 结构及其 `impl` (表达式/语句 → SSA 的降级政策本体)、
//   `build_from_func` / `expr_shape` / `build_ssa` —— SSA pass 的唯一入口。
// 不放什么: 左值降级细节与 phi 插入在 `lower.rs`; 进 SSA 之前的 AST 侧政策
//   与降级在 `structure.rs`; SSA -> AST 的重建在 `rebuild.rs`/`expr_rebuild.rs`。
// 注: 这里的「入口」只负责把 AST 发射成 IR, 不代表它能把任意函数
//   忠实表达 —— 无法表达时由 `bail` 让整个函数留在 AST 通道。

use crate::ast::TyBox;
use crate::common::fast_hash::{FastStrBuildHasher, FastStrMap, FastStrSet};
use std::collections::{HashMap, HashSet};
/// Builder 的变量环境/边快照表都是字符串键；用 FNV-1a 替换 SipHash，
/// 避免大函数上每读/写一个局部变量都走抗碰撞哈希。
type VarMap = HashMap<String, SsaVar, FastStrBuildHasher>;

use crate::ast::{BinOp, Block, BlockItem, Case, Decl, Expr, FuncDecl, QualType, Stmt, Type};
use crate::diagnostics::Span;

use crate::ssa::cfg::refresh_cfg;
use crate::ssa::inline_temps::is_synthetic_temp_base;
use crate::ssa::ir::{Function, Inst, InstKind, Operand, Phi, SsaVar, Terminator};
use crate::ssa::lower::{collect_local_decls, insert_label_phis, insert_loop_phis, lower_lvalue};
use crate::ssa::structure::is_structured;

/// Bit-field width of a direct member lvalue expression, matching the legacy
/// emitter's `expr_bitfield_width` (field `bit_width` non-None).
fn ast_expr_bitfield_width(e: &Expr) -> Option<u32> {
    let Expr::Member {
        expr: inner, field, ..
    } = e
    else {
        return None;
    };
    let inner_ty = inner.ty();
    let struct_ty: &Type = match &inner_ty {
        Type::Ptr(p) => &p.base,
        Type::Array(elem, _) => &elem.base,
        other => other,
    };
    match struct_ty {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, false, _) => {
            crate::ast::find_field(fields, &field.name).and_then(|(f, _)| f.bit_width)
        },
        _ => None,
    }
}

/// GCC clamps arithmetic involving a >32-bit bit-field operand to the field's
/// width.  The legacy emitter applies this in the AST emitter; the MIR path
/// consumes SSA directly, so mirror the same rule while lowering in MIR mode.
fn mir_bitfield_result_width(op: BinOp, l: &Expr, r: &Expr) -> Option<u32> {
    if matches!(
        op,
        BinOp::EqEq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Gt
            | BinOp::Le
            | BinOp::Ge
            | BinOp::AndAnd
            | BinOp::OrOr
    ) {
        return None;
    }
    let bf_l = ast_expr_bitfield_width(l);
    let bf_r = if matches!(op, BinOp::Shl | BinOp::Shr) {
        None
    } else {
        ast_expr_bitfield_width(r)
    };
    let r_is_const = matches!(r, Expr::Int { .. });
    let l_is_const = matches!(l, Expr::Int { .. });
    let width = match (bf_l, bf_r) {
        (Some(wl), Some(wr)) => Some(wl.max(wr)),
        (Some(w), None) if r_is_const || matches!(op, BinOp::Shl | BinOp::Shr) => Some(w),
        (None, Some(w)) if l_is_const => Some(w),
        _ => None,
    }?;
    (width > 32 && width < 64).then_some(width)
}

/// D65/D66: 字符串字面量的**元素类型** —— 从它自己的 AST 类型取出, 交给
/// [`Operand::Str`] (那条操作数带着元素类型, 重建出的 `Array(elem, n)` 才有正确的
/// 下标步长)。`Expr::String` 的 `ty` 在两条链上分别是 `char[N]` (C 前端) 与
/// `T*` (C++ native, 已按 [array-to-pointer] 退化); 都不认时按 `char`, 与改前一致。
fn string_elem_ty(ty: &Type) -> Type {
    match ty {
        Type::Array(q, _) | Type::Ptr(q) => q.base.clone(),
        _ => Type::Char,
    }
}

/// label BB 名的前缀。**定义只有一份**：生产点是 [`label_bb_name`]，消费点是
/// [`source_label_of`]。
pub const LABEL_BB_PREFIX: &str = "label.";

/// 源标签名 -> label BB 名。`Stmt::Label`、`Stmt::Goto` 与 `GotoIndirect` 三处都要
/// 同一个名字，所以不能各自 `format!` 一遍。
pub fn label_bb_name(source_label: &str) -> String {
    format!("{}{}", LABEL_BB_PREFIX, source_label)
}

/// label BB 名 -> 源标签名（反向）。
///
/// 以前 `label.` 这个前缀只有生产点、零个消费点，
/// 于是「从这个 BB 名读回源标签」一旦有人要做（bail 诊断、IR dump、落点归属）就得
/// 再手拼一次前缀 —— 手拼错了不是崩溃，是「静默没命中」。两侧收在同一处之后，
/// 前缀只有一个定义，而反向映射可单测。
pub fn source_label_of(bb_name: &str) -> Option<&str> {
    bb_name
        .strip_prefix(LABEL_BB_PREFIX)
        .filter(|s| !s.is_empty())
}

/// 普通汇合点是否插 join phi（默认开；`DCC_JOIN_PHI=0` 回到旧行为做 A/B）。
fn join_phi_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_JOIN_PHI")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

fn ssa_switch_analysis_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_SSA_SWITCH_ANALYSIS").as_deref() != Ok("0"))
}

fn analysis_phis_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("DCC_ANALYSIS_PHIS").as_deref() != Ok("1"))
}

/// `DCC_IF_COND_CFG`：严格通道第一次构建因「`&&`/`||`/`?:` 右操作数带副作用或
/// 可陷获」bail 时，**只对这些函数**重试一次：把这些操作数降成显式控制流。
///
/// 默认关：全部函数重试在 SQLite 上码尺寸仍明显上涨（每处短路产生独立的
/// `__dcc_sc*` 结果局部，且编译时间约翻倍）；只对无循环函数重试也曾在旧重建上
/// 回退 4~6%。循环内多块条件已由重建侧的 loop-local merge（`rebuild_bb` 在
/// 循环体内也找汇聚点，`cmpsf-1` 快照删掉 1578 行重复尾巴）支持，实测条件重试
/// 在状态机夹具上正确且尺寸受控（调用 `DCC_IF_COND_CFG=1 DCC_IF_COND_LOOPS=1`
/// 可显式打开）；但默认档仍保持关闭，等临时量收缩/整机读数通过后再开。
fn if_cond_cfg_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_IF_COND_CFG")
            .map(|v| v != "0")
            .unwrap_or(false)
    })
}

/// L3 dispatch-aware：只对含 computed goto 的函数开 cond-cfg 重试。
/// 全局开会让所有带短路的函数都降成显式 CFG（SQLite 上码尺寸 +62%），
/// 这里按函数形状收窄；平坦重建不再用它，循环展开的代价不适用。
fn if_cond_cfg_retry_for(f: &FuncDecl) -> bool {
    if if_cond_cfg_enabled() {
        return true;
    }
    crate::ssa::structure::dispatch_struct_rebuild_enabled()
        && f.body
            .as_ref()
            .is_some_and(|b| crate::ast_dispatch::collect(b).any_indirect_goto)
}

#[derive(Clone)]
enum MirAggSeg {
    Field(String, Type),
    Index(usize, Type),
}

impl MirAggSeg {
    fn ty(&self) -> &Type {
        match self {
            MirAggSeg::Field(_, t) | MirAggSeg::Index(_, t) => t,
        }
    }
}

pub(super) struct Builder {
    pub(super) func: Function,
    /// 当前 BB 名称
    cur: String,
    /// 变量名 -> 当前 SSA 版本 (per scope, 简化: 整个函数共享)
    versions: FastStrMap<u32>,
    /// 变量名 -> SSA 变量 (当前可见版本)
    current: VarMap,
    /// 待处理的 break/continue 目标 BB
    break_stack: Vec<String>,
    continue_stack: Vec<String>,
    /// 中间临时变量名计数器
    tmp_count: u32,
    /// label 名称 -> BB 名称映射
    label_bbs: FastStrMap<String>,
    /// 待解析的 goto (源 BB, 目标 label 名)
    pending_gotos: Vec<(String, String)>,
    /// `goto *expr` 的源 BB 和运行期目标操作数。目标集合是**全部 label BB**，
    /// 但 label 可能在 dispatch 之后才出现（典型就是解释器主循环：
    /// `goto *disptab[...]` 写在一堆 `L_OP_*:` 之前）。等整个函数降级完
    /// 再一次性接边；表达式本身不能丢，否则重建时发不出间接跳转。
    pending_dispatch: Vec<(String, Operand)>,
    /// 每个 label BB 入口处的变量版本快照 (label -> current 副本)
    label_var_snapshots: FastStrMap<VarMap>,
    /// 每条已发射控制流边的**入口状态** `dst[pred] → current 快照`。
    ///
    /// 汇合点的 phi 必须按**边**取值：`break`/`continue`/提前退出发生在块中间，
    /// 「块末尾的 current」已经不是那条边上的值。结构化 if/else 的合并用两臂快照
    /// 就够了；循环出口与 switch 出口有多条入边（正常落出、break、各 case），
    /// 只能靠这里记录的状态做逐边合并。Nested maps avoid allocating `(src, dst)`
    /// keys on every edge lookup/removal.
    edge_state: FastStrMap<FastStrMap<VarMap>>,
    /// `dst → [src]`：按记录到的边维护，供汇合点 O(入度) 取前驱（不再逐次扫全函数）。
    incoming_edges: HashMap<String, Vec<String>>,
    /// `return`/`break`/`goto` 之后开出的死块。它们的出口边**不记录**，因此不会
    /// 混进汇合点的 phi（死块的 `current` 是 break 之后的死代码状态）。
    dead_blocks: FastStrSet,
    /// 需要按边状态合并的汇合块（循环 `end`、switch `exit`）。只对这些目标克隆
    /// `current`；否则每个 `if`/循环回边都克隆整张变量表，大函数上建 IR 会慢 3×。
    join_targets: FastStrSet,
    /// 审计读数：本函数为边状态克隆了多少次 `current`、累计多少变量项。
    /// `DCC_MEMDBG=1` 时随函数打印，专门盯「O(边数 × 变量数)」回归。
    edge_clones: usize,
    edge_vars: usize,
    /// 本函数内**被取址**的对象根名 (由 `build_from_func` 的第一遍构建收集)。
    addr_taken: FastStrSet,
    /// 记下「该表达式无法在 SSA 里忠实表达」。非空 ⇒ `build_ssa` 放弃整个函数的
    /// SSA 化，该函数留在 AST 通道上。原因文本只在放弃这条冷路上构造。
    bail: Option<String>,
    /// 本次 bail 是否由 `&&`/`||`/`?:` 的「急切求值会改变语义」引起。
    /// 只有这一类值得用短路重试档再建一次；其他 bail 在重试档里会原样失败，
    /// 白付一次整函数构建。
    bail_cond: bool,
    /// 严格通道的**重试**档：第一次构建因短路/三元 bail 后，用显式条件 CFG
    /// 再建一次（见 `if_cond_cfg_enabled`）。
    if_cond_cfg: bool,
    /// analysis-only（`opt::run_ssa_passes` 的非结构化通道）：IR **不会被重建**，
    /// 只用来算活性/家。于是两类「急切求值」退避失效：它们的危害是重建把
    /// `Select`/右操作数发成无条件指令，而这条通道根本不重建，AST 仍是真分支。
    /// 反过来，真正会丢掉 def/use 的退避（聚合赋值、认不出的左值、无法降级的
    /// 表达式）在两条通道上都保留 —— 那些会让分析本身失真。
    analysis_only: bool,
    /// MIR 专用：允许用显式标量初始化降级聚合局部声明（不生成 PreservedDecl）。
    mir_mode: bool,
    /// 模块级 volatile 全局名集：MIR 路径直接由 AST 建 SSA 时用来给全局
    /// volatile 的读写补 `is_volatile`（legacy SSA 对含 volatile 全局的函数整函数跳过）。
    volatile_globals: HashSet<String>,
    /// Active `__attribute__((cleanup))` variables, grouped by lexical scope.
    cleanup_scopes: Vec<Vec<(String, String, Type)>>,
    break_cleanup_depth: Vec<usize>,
    continue_cleanup_depth: Vec<usize>,
    loop_depth: u32,
}

impl Builder {
    fn new(func: Function, addr_taken: FastStrSet, analysis_only: bool) -> Self {
        let cur = func.entry.clone();
        let mut b = Builder {
            func,
            cur,
            versions: FastStrMap::default(),
            current: VarMap::default(),
            break_stack: Vec::new(),
            continue_stack: Vec::new(),
            tmp_count: 0,
            label_bbs: FastStrMap::default(),
            pending_gotos: Vec::new(),
            pending_dispatch: Vec::new(),
            label_var_snapshots: FastStrMap::default(),
            edge_state: FastStrMap::default(),
            incoming_edges: HashMap::new(),
            dead_blocks: FastStrSet::default(),
            join_targets: FastStrSet::default(),
            edge_clones: 0,
            edge_vars: 0,
            if_cond_cfg: false,
            addr_taken,
            bail: None,
            bail_cond: false,
            analysis_only,
            mir_mode: false,
            volatile_globals: HashSet::new(),
            cleanup_scopes: Vec::new(),
            break_cleanup_depth: Vec::new(),
            continue_cleanup_depth: Vec::new(),
            loop_depth: 0,
        };
        b.func.blocks.get_mut(&b.cur).unwrap().term = Terminator::Unreachable;
        b
    }

    pub(super) fn fresh(&mut self, base: &str, ty: Type, span: &Span) -> SsaVar {
        // Generated temporary names must not collide with pre-existing local
        // declarations (e.g. `_tcall_1` materialised by an earlier SSA
        // rebuild).  A collision would overwrite `current[name]` and make a
        // later use of that local resolve to the synthetic temporary.
        loop {
            self.tmp_count += 1;
            let name = format!("_t{}_{}", base, self.tmp_count);
            if self.func.original_locals.contains(&name)
                || self.func.local_types.contains_key(&name)
                || self.func.globals.contains_key(name.as_str())
                || self.func.params.iter().any(|p| p.base == name)
                || self.current.contains_key(&name)
                || self.versions.contains_key(&name)
            {
                continue;
            }
            return SsaVar {
                base: name,
                version: 0,
                ty,
                span: span.clone(),
            };
        }
    }

    pub(super) fn next_version(&mut self, base: &str) -> u32 {
        if let Some(v) = self.versions.get_mut(base) {
            *v += 1;
            *v
        } else {
            self.versions.insert(base.to_string(), 1);
            1
        }
    }

    /// 为「短路/三元降级成显式 CFG」分配一个**真局部**结果名。
    ///
    /// 不能用 [`Builder::fresh`] 的 `_t…` 前缀：`is_synthetic_temp_base` 把 `_`
    /// 开头一律当合成临时值，重建时不为它发声明；而这里的结果要在两条臂里各写
    /// 一次、在汇合块里按基名读回，必须是真局部。名字以 `__dcc_sc` 开头：
    ///   * `__dcc_` 是 GVN 明确跳过的实现保留前缀（`passes::gvn` 的 `starts_with`
    ///     守卫）——否则多个 `dcc_sc = 0` 会被常数值编号跨块折叠成更早的版本，
    ///     而重建按基名塌缩，汇合点会读到 phi 重写后的值（实测 SQLite 除零）；
    ///   * `__` 是 C 保留给实现的命名空间；
    ///   * 同时避开源码里已有的同名对象。
    fn fresh_named_local(&mut self, prefix: &str, ty: &Type, span: &Span) -> SsaVar {
        loop {
            self.tmp_count += 1;
            let base = format!("__dcc_{}{}", prefix, self.tmp_count);
            if self.func.original_locals.contains(&base)
                || self.func.local_types.contains_key(&base)
                || self.func.globals.contains_key(base.as_str())
                || self.func.params.iter().any(|p| p.base == base)
                || self.current.contains_key(&base)
                || self.versions.contains_key(&base)
            {
                continue;
            }
            let v = SsaVar {
                base: base.clone(),
                version: 0,
                ty: ty.clone(),
                span: span.clone(),
            };
            self.func.original_locals.insert(base.clone());
            self.func.local_types.insert(base.clone(), ty.clone());
            self.versions.insert(base.clone(), 0);
            self.current.insert(base, v.clone());
            return v;
        }
    }

    fn fresh_sc_result(&mut self, ty: &Type, span: &Span) -> SsaVar {
        loop {
            self.tmp_count += 1;
            let base = format!("__dcc_sc{}", self.tmp_count);
            if self.func.original_locals.contains(&base)
                || self.func.local_types.contains_key(&base)
                || self.func.globals.contains_key(base.as_str())
            {
                continue;
            }
            let v = SsaVar {
                base: base.clone(),
                version: 0,
                ty: ty.clone(),
                span: span.clone(),
            };
            // 登记成**具名局部**（original_locals）而不是合成临时值：LICM 只搬
            // 「非局部对象」的纯计算，而短路种子必须每轮重新写 0；一旦被当成临时值
            // 上提到循环外，第二圈就会沿用上一圈 `x && y` 的结果（实测 SQLite
            // `sqlite3_strnicmp` 的 `while (N-- > 0 && *a && ...)` 越界）。
            self.func.original_locals.insert(base.clone());
            self.func.local_types.insert(base.clone(), ty.clone());
            self.versions.insert(base.clone(), 0);
            self.current.insert(base, v.clone());
            return v;
        }
    }

    /// 把 `value` 转成短路/三元结果基名的下一个版本（真局部赋值）。
    fn define_sc_result(&mut self, seed: &SsaVar, value: Operand, span: &Span) -> SsaVar {
        let v = SsaVar {
            base: seed.base.clone(),
            version: self.next_version(&seed.base),
            ty: seed.ty.clone(),
            span: span.clone(),
        };
        self.emit(Inst {
            dest: Some(v.clone()),
            kind: InstKind::Cast {
                ty: seed.ty.clone(),
                e: value,
            },
            span: span.clone(),
        });
        self.define(v.clone());
        v
    }

    /// `&&` / `||` 降级成**显式控制流**（只在严格通道的短路重试档启用）。
    ///
    /// 形状（`&&`；`||` 把 then/else 对调）：
    ///
    /// ```text
    ///   pre:  res = 0
    ///         br l -> rhs, join
    ///   rhs:  <r 的求值>; res = (r != 0)
    ///         jmp join
    ///   join: res = phi(res@pre, res@rhs)
    /// ```
    ///
    /// 右操作数因此只在左操作数允许时求值。`res` 是真局部（不是 phi 一次性临时
    /// 值），结构化重建在 `join` 处读的就是两条臂都写过的同一个基名 —— 不再需要
    /// `force_flat` 的 Label/Goto 直译，也就不会因为失去 while/if 布局而倒退。
    fn lower_short_circuit_cfg(
        &mut self,
        op: BinOp,
        lo: Operand,
        r: &Expr,
        ty: &Type,
        span: &Span,
    ) -> Operand {
        let pre_bb = self.cur.clone();
        let seed = self.fresh_sc_result(ty, span);
        let (init, then_rhs) = match op {
            BinOp::AndAnd => (0i128, true),
            BinOp::OrOr => (1i128, false),
            _ => unreachable!("lower_short_circuit_cfg 只处理 && / ||"),
        };
        self.emit(Inst {
            dest: Some(seed.clone()),
            kind: InstKind::Cast {
                ty: ty.clone(),
                e: Operand::Int(init),
            },
            span: span.clone(),
        });
        let pre = self.current.clone();
        let rhs_bb = self.func.unique_bb("sc.rhs");
        let join_bb = self.func.unique_bb("sc.join");
        let (t, f) = if then_rhs {
            (rhs_bb.clone(), join_bb.clone())
        } else {
            (join_bb.clone(), rhs_bb.clone())
        };
        self.set_term(Terminator::Branch { cond: lo, t, f });
        self.func.cond_regions.push(crate::ssa::ir::CondRegion {
            kind: match op {
                BinOp::AndAnd => crate::ssa::ir::CondRegionKind::AndAnd,
                BinOp::OrOr => crate::ssa::ir::CondRegionKind::OrOr,
                _ => unreachable!("lower_short_circuit_cfg 只处理 && / ||"),
            },
            pre: pre_bb.clone(),
            rhs_or_then: rhs_bb.clone(),
            else_entry: None,
            join: join_bb.clone(),
        });

        self.cur = rhs_bb.clone();
        let ro = self.lower_expr(r);
        // C 的 `&&`/`||` 结果是 int 0/1：只有右操作数不保证 0/1 时才补 `!= 0`。
        // 比较/逻辑运算本身已经产出 0/1（`if (x && a > b)` 的常见形），再套一层
        // `Ne ro, 0` 会多出 setne/movzx；先判断，避免白付。
        let bool01 = if self.operand_is_known_bool01(&ro) {
            ro
        } else {
            let cmp = self.fresh("scbool", Type::Int, span);
            self.emit(Inst {
                dest: Some(cmp.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Ne,
                    l: ro,
                    r: Operand::Int(0),
                },
                span: span.clone(),
            });
            self.define(cmp.clone());
            Operand::Var(cmp)
        };
        self.define_sc_result(&seed, bool01, span);
        let rhs_cur = self.cur.clone();
        let rhs_reaches = self.close_into(&rhs_cur, &join_bb);
        let rhs_map = self.current.clone();

        let incoming: Vec<(&str, &VarMap)> = [
            (rhs_cur.as_str(), &rhs_map, rhs_reaches),
            (pre_bb.as_str(), &pre, true),
        ]
        .into_iter()
        .filter_map(|(p, m, ok)| ok.then_some((p, m)))
        .collect();
        self.current = self.merge_join(&join_bb, &pre, &incoming);
        self.cur = join_bb;
        Operand::Var(
            self.current
                .get(&seed.base)
                .cloned()
                .unwrap_or_else(|| seed.clone()),
        )
    }

    /// `?:` 降级成显式二分支 + 汇合 phi（只在严格通道的短路重试档启用）。
    ///
    /// 两条臂各自把值写进同一个真局部 `res` 的不同 SSA 版本；汇合点用
    /// [`Builder::merge_join`] 补 phi。结构化重建在 `if` 之后读 `res` 的基名，
    /// 两条路径都写过它，因此不需要平面化直译。
    fn lower_cond_cfg(
        &mut self,
        cond: &Expr,
        then_: &Expr,
        else_: &Expr,
        ty: &Type,
        span: &Span,
    ) -> Operand {
        let co = self.lower_expr(cond);
        let seed = self.fresh_sc_result(ty, span);
        let pre = self.current.clone();
        let pre_bb = self.cur.clone();
        let t_bb = self.func.unique_bb("cond.then");
        let f_bb = self.func.unique_bb("cond.else");
        let join_bb = self.func.unique_bb("cond.join");
        self.set_term(Terminator::Branch {
            cond: co,
            t: t_bb.clone(),
            f: f_bb.clone(),
        });
        self.func.cond_regions.push(crate::ssa::ir::CondRegion {
            kind: crate::ssa::ir::CondRegionKind::Cond,
            pre: pre_bb,
            rhs_or_then: t_bb.clone(),
            else_entry: Some(f_bb.clone()),
            join: join_bb.clone(),
        });

        self.cur = t_bb.clone();
        let to = self.lower_expr(then_);
        self.define_sc_result(&seed, to, span);
        let t_cur = self.cur.clone();
        let t_reaches = self.close_into(&t_cur, &join_bb);
        let t_map = self.current.clone();

        self.cur = f_bb.clone();
        // 第二臂从**进入分支前**的可见状态开始；否则会看到 then 臂里新发的版本。
        self.current = pre.clone();
        let eo = self.lower_expr(else_);
        self.define_sc_result(&seed, eo, span);
        let f_cur = self.cur.clone();
        let f_reaches = self.close_into(&f_cur, &join_bb);
        let f_map = self.current.clone();

        let incoming: Vec<(&str, &VarMap)> = [
            (t_cur.as_str(), &t_map, t_reaches),
            (f_cur.as_str(), &f_map, f_reaches),
        ]
        .into_iter()
        .filter_map(|(p, m, ok)| ok.then_some((p, m)))
        .collect();
        self.current = self.merge_join(&join_bb, &pre, &incoming);
        self.cur = join_bb;
        Operand::Var(
            self.current
                .get(&seed.base)
                .cloned()
                .unwrap_or_else(|| seed.clone()),
        )
    }

    /// 赋值目标已知时把带副作用的 `&&`/`||` 直接降成短路两臂并 phi 落回 target：
    /// 短路臂写 0/1，右值臂写 `r != 0`，不再造 `__dcc_sc` 结果局部。
    fn lower_short_circuit_cfg_into_target(
        &mut self,
        op: BinOp,
        lo: Operand,
        r: &Expr,
        ty: &Type,
        span: &Span,
        tgt: &SsaVar,
    ) -> Option<Operand> {
        if !self.current.contains_key(&tgt.base) {
            return None;
        }
        let init = if matches!(op, BinOp::AndAnd) { 0i128 } else { 1i128 };
        let pre = self.current.clone();
        let pre_bb = self.cur.clone();
        let rhs_bb = self.func.unique_bb("sc.rhs");
        let short_bb = self.func.unique_bb("sc.short");
        let join_bb = self.func.unique_bb("sc.join");
        let (t, f) = if matches!(op, BinOp::AndAnd) {
            (rhs_bb.clone(), short_bb.clone())
        } else {
            (short_bb.clone(), rhs_bb.clone())
        };
        self.set_term(Terminator::Branch { cond: lo, t, f });
        if let Some(b) = self.func.blocks.get_mut(&rhs_bb) {
            b.preds.push(pre_bb.clone());
        }
        if let Some(b) = self.func.blocks.get_mut(&short_bb) {
            b.preds.push(pre_bb);
        }

        self.cur = rhs_bb;
        let ro = self.lower_expr(r);
        let bool01 = if self.operand_is_known_bool01(&ro) {
            ro
        } else {
            let cmp = self.fresh("scbool", Type::Int, span);
            self.emit(Inst {
                dest: Some(cmp.clone()),
                kind: InstKind::Bin {
                    op: BinOp::Ne,
                    l: ro,
                    r: Operand::Int(0),
                },
                span: span.clone(),
            });
            self.define(cmp.clone());
            Operand::Var(cmp)
        };
        let r_val = SsaVar {
            base: tgt.base.clone(),
            version: self.next_version(&tgt.base),
            ty: tgt.ty.clone(),
            span: tgt.span.clone(),
        };
        self.emit(Inst {
            dest: Some(r_val.clone()),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: bool01,
                r: Operand::Int(0),
            },
            span: span.clone(),
        });
        self.define(r_val.clone());
        let rhs_cur = self.cur.clone();
        let rhs_reaches = self.close_into(&rhs_cur, &join_bb);
        let rhs_map = self.current.clone();

        self.current = pre.clone();
        self.cur = short_bb;
        let s_val = SsaVar {
            base: tgt.base.clone(),
            version: self.next_version(&tgt.base),
            ty: tgt.ty.clone(),
            span: tgt.span.clone(),
        };
        self.emit(Inst {
            dest: Some(s_val.clone()),
            kind: InstKind::Bin {
                op: BinOp::Add,
                l: Operand::Int(init),
                r: Operand::Int(0),
            },
            span: span.clone(),
        });
        self.define(s_val.clone());
        let short_cur = self.cur.clone();
        let short_reaches = self.close_into(&short_cur, &join_bb);
        let short_map = self.current.clone();

        if let Some(b) = self.func.blocks.get_mut(&join_bb) {
            if rhs_reaches {
                b.preds.push(rhs_cur.clone());
            }
            if short_reaches {
                b.preds.push(short_cur.clone());
            }
        }
        let incoming: Vec<(&str, &VarMap)> = [
            (rhs_cur.as_str(), &rhs_map, rhs_reaches),
            (short_cur.as_str(), &short_map, short_reaches),
        ]
        .into_iter()
        .filter_map(|(p, m, ok)| ok.then_some((p, m)))
        .collect();
        let mut merged = self.merge_join(&join_bb, &pre, &incoming);
        if let Some(bb) = self.func.blocks.get_mut(&join_bb) {
            if let Some(phi) = bb.phis.iter_mut().find(|p| p.dest.base == tgt.base) {
                phi.dest = tgt.clone();
            }
        }
        merged.insert(tgt.base.clone(), tgt.clone());
        self.current = merged;
        self.cur = join_bb;
        let _ = ty;
        Some(Operand::Var(tgt.clone()))
    }

    /// 赋值目标已知时把带副作用的三元直接降成「两臂分别写目标 base 的版本，
    /// join 处 phi 落回调用方预发的 target」：省掉 `__dcc_sc` 结果局部与回写。
    fn lower_cond_cfg_into_target(
        &mut self,
        cond: &Expr,
        then_: &Expr,
        else_: &Expr,
        tgt: &SsaVar,
    ) -> Option<Operand> {
        if !self.current.contains_key(&tgt.base) {
            return None;
        }
        let co = self.lower_expr(cond);
        let pre = self.current.clone();
        let pre_bb = self.cur.clone();
        let then_bb = self.func.unique_bb("cond.then");
        let else_bb = self.func.unique_bb("cond.else");
        let join_bb = self.func.unique_bb("cond.join");
        self.set_term(Terminator::Branch {
            cond: co,
            t: then_bb.clone(),
            f: else_bb.clone(),
        });
        if let Some(b) = self.func.blocks.get_mut(&then_bb) {
            b.preds.push(pre_bb.clone());
        }
        if let Some(b) = self.func.blocks.get_mut(&else_bb) {
            b.preds.push(pre_bb);
        }
        let t_arm = SsaVar {
            base: tgt.base.clone(),
            version: self.next_version(&tgt.base),
            ty: tgt.ty.clone(),
            span: tgt.span.clone(),
        };
        self.cur = then_bb;
        let _ = self.lower_expr_into(then_, t_arm.clone());
        let t_cur = self.cur.clone();
        let t_reaches = self.close_into(&t_cur, &join_bb);
        let t_map = self.current.clone();

        self.current = pre.clone();
        self.cur = else_bb;
        let f_arm = SsaVar {
            base: tgt.base.clone(),
            version: self.next_version(&tgt.base),
            ty: tgt.ty.clone(),
            span: tgt.span.clone(),
        };
        let _ = self.lower_expr_into(else_, f_arm.clone());
        let f_cur = self.cur.clone();
        let f_reaches = self.close_into(&f_cur, &join_bb);
        let f_map = self.current.clone();

        if let Some(b) = self.func.blocks.get_mut(&join_bb) {
            if t_reaches {
                b.preds.push(t_cur.clone());
            }
            if f_reaches {
                b.preds.push(f_cur.clone());
            }
        }
        let incoming: Vec<(&str, &VarMap)> = [
            (t_cur.as_str(), &t_map, t_reaches),
            (f_cur.as_str(), &f_map, f_reaches),
        ]
        .into_iter()
        .filter_map(|(p, m, ok)| ok.then_some((p, m)))
        .collect();
        let mut merged = self.merge_join(&join_bb, &pre, &incoming);
        if let Some(bb) = self.func.blocks.get_mut(&join_bb) {
            if let Some(phi) = bb.phis.iter_mut().find(|p| p.dest.base == tgt.base) {
                phi.dest = tgt.clone();
            }
        }
        merged.insert(tgt.base.clone(), tgt.clone());
        self.current = merged;
        self.cur = join_bb;
        Some(Operand::Var(tgt.clone()))
    }

    fn lookup(&self, name: &str) -> Option<SsaVar> {
        self.current.get(name).cloned()
    }

    /// 登记一个**已经发过版本号**的定义，并让它成为该基名后续读取的当前版本。
    ///
    /// 版本号在写点发出（`Expr::Assign`、声明初始化、自增自减、内联汇编输出、
    /// `lower_lvalue` 都调用 [`Builder::next_version`]），不在这里“覆盖式发号”：
    /// 调用本函数时 `var` 已经作为 `dest` 写进刚发射的指令，事后再改版本会让
    /// 指令里的名字与 `current` 脱节。phi 的 dest 由 `insert_{loop,label}_phis`
    /// 按函数全局最大版本继续发号。因此旧版本的使用点不需要改名 —— 它们本来就
    /// 持有旧 `SsaVar` 的克隆。
    pub(super) fn define(&mut self, var: SsaVar) {
        self.current.insert(var.base.clone(), var);
    }

    /// 本表达式无法降级 ⇒ 记下原因，并返回一个**从不进产物**的占位值。
    ///
    /// 旧行为是静默 `Operand::Int(0)`：那个表达式在产物里真的变成 0，于是一批
    /// `_Complex` / `VaArg` / 复合字面量 / `&下标` `&成员` 形态在 -O2 静默误编译。
    /// 宁可整个函数不走 SSA，
    /// 也不保留「看着像优化、其实是错值」的形态。穷举的 catch-all 保证以后新增的
    /// `Expr` 变体也默认走这条路，而不是静默变 0。
    fn unsupported(&mut self, why: &str) {
        if self.bail.is_none() {
            self.bail = Some(why.to_string());
        }
    }

    /// 当前块已有的指令数（用来框出「刚降级出来的那段指令」）。
    fn cur_inst_count(&self) -> usize {
        self.func
            .blocks
            .get(self.cur.as_str())
            .map(|b| b.insts.len())
            .unwrap_or(usize::MAX)
    }

    /// 下标 `from` 之后新发射的指令是否全部**纯且不陷获** —— 把它无条件执行是否等价。
    ///
    /// 判据建在**实际发射出的指令**上而不是 AST 白名单上：这样它不会与降级代码漂移，
    /// 新增一种降级形态时默认落到「担心的一侧」。三类算不纯：
    ///   * 读内存（Load/IndexLoad/MemberLoad）：分支被提出后可能访问未映射地址（`c ? *p : 0`）；
    ///   * 除法/求余：提前执行会凭空产生 SIGFPE；
    ///   * 给**用户对象**赋值（dest 不是合成临时值）：`x++` 在本 IR 里就是一条
    ///     dest 为 `x.N` 的纯加法，但重建后它是一条用户可见的赋值，两侧都跑就是错。
    fn emitted_is_pure(&self, from: usize) -> bool {
        let Some(bb) = self.func.blocks.get(self.cur.as_str()) else {
            return false;
        };
        bb.insts.iter().skip(from).all(|i| self.inst_is_pure(i))
    }

    /// 把 `&&`/`||` 条件直接降成两条分支（`true_bb` / `false_bb` 为真/假出口；
    /// 右值不含本地 SSA 赋值时可行）。返回 true 表示已完成分支接线与谓词版本恢复，
    /// 调用方不再发普通 `lower_expr(cond)` + Branch。用于 while/do/for 的循环条件，
    /// 与 `Stmt::If` 的直降同口径，避免循环条件生成 `__dcc_sc*` 结果局部。
    fn lower_loop_cond_branch(&mut self, cond: &Expr, true_bb: &str, false_bb: &str) -> bool {
        if !self.if_cond_cfg || self.analysis_only || !join_phi_enabled() {
            return false;
        }
        match cond {
            Expr::Binop {
                op: op @ (BinOp::AndAnd | BinOp::OrOr),
                l,
                r,
                ..
            } => {
                if !Self::expr_has_no_local_writes(r.as_ref()) {
                    return false;
                }
                let lo = self.lower_expr(l.as_ref());
                let pre = self.current.clone();
                let entry_cur = self.cur.clone();
                let rhs_bb = self.func.unique_bb("cond.rhs");
                let (t, f) = if matches!(op, BinOp::AndAnd) {
                    (rhs_bb.clone(), false_bb.to_string())
                } else {
                    (true_bb.to_string(), rhs_bb.clone())
                };
                self.set_term(Terminator::Branch { cond: lo, t, f });
                if let Some(b) = self.func.blocks.get_mut(&rhs_bb) {
                    b.preds.push(entry_cur.clone());
                }
                let short_target = if matches!(op, BinOp::AndAnd) { false_bb } else { true_bb };
                if let Some(b) = self.func.blocks.get_mut(short_target) {
                    b.preds.push(entry_cur);
                }
                self.cur = rhs_bb;
                let ro = self.lower_expr(r.as_ref());
                let rhs_cur = self.cur.clone();
                self.set_term(Terminator::Branch {
                    cond: ro,
                    t: true_bb.to_string(),
                    f: false_bb.to_string(),
                });
                if let Some(b) = self.func.blocks.get_mut(true_bb) {
                    b.preds.push(rhs_cur.clone());
                }
                if let Some(b) = self.func.blocks.get_mut(false_bb) {
                    b.preds.push(rhs_cur);
                }
                self.current = pre;
                true
            },
            Expr::Cond {
                cond: c,
                then_,
                else_,
                ..
            } => {
                if !Self::expr_has_no_local_writes(then_.as_ref())
                    || !Self::expr_has_no_local_writes(else_.as_ref())
                {
                    return false;
                }
                let co = self.lower_expr(c.as_ref());
                let pre = self.current.clone();
                let entry_cur = self.cur.clone();
                let then_arm = self.func.unique_bb("cond.arm.then");
                let else_arm = self.func.unique_bb("cond.arm.else");
                self.set_term(Terminator::Branch {
                    cond: co,
                    t: then_arm.clone(),
                    f: else_arm.clone(),
                });
                if let Some(b) = self.func.blocks.get_mut(&then_arm) {
                    b.preds.push(entry_cur.clone());
                }
                if let Some(b) = self.func.blocks.get_mut(&else_arm) {
                    b.preds.push(entry_cur);
                }
                self.cur = then_arm;
                let tv = self.lower_expr(then_.as_ref());
                let tcur = self.cur.clone();
                self.set_term(Terminator::Branch {
                    cond: tv,
                    t: true_bb.to_string(),
                    f: false_bb.to_string(),
                });
                if let Some(b) = self.func.blocks.get_mut(true_bb) {
                    b.preds.push(tcur.clone());
                }
                if let Some(b) = self.func.blocks.get_mut(false_bb) {
                    b.preds.push(tcur);
                }
                self.current = pre.clone();
                self.cur = else_arm;
                let ev = self.lower_expr(else_.as_ref());
                let ecur = self.cur.clone();
                self.set_term(Terminator::Branch {
                    cond: ev,
                    t: true_bb.to_string(),
                    f: false_bb.to_string(),
                });
                if let Some(b) = self.func.blocks.get_mut(true_bb) {
                    b.preds.push(ecur.clone());
                }
                if let Some(b) = self.func.blocks.get_mut(false_bb) {
                    b.preds.push(ecur);
                }
                self.current = pre;
                true
            },
            _ => false,
        }
    }

    /// 表达式是否不含本地 SSA 赋值/自增/复合赋值（call、内存读写、算术运算允许）。
    /// 用于把 `if (l && r)` / `if (l || r)` 直接降成分支，右值先求值不会改 SSA 版本表。
    fn expr_has_no_local_writes(e: &Expr) -> bool {
        match e {
            Expr::Int { .. }
            | Expr::Float { .. }
            | Expr::ComplexLit { .. }
            | Expr::ComplexIntLit { .. }
            | Expr::String { .. }
            | Expr::Char { .. }
            | Expr::Ident { .. }
            | Expr::SizeofTy { .. }
            | Expr::SizeofExpr { .. } => true,
            Expr::Binop { l, r, .. } => {
                Self::expr_has_no_local_writes(l) && Self::expr_has_no_local_writes(r)
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::AddrOf { e, .. }
            | Expr::Deref { e, .. }
            | Expr::Member { expr: e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. } => Self::expr_has_no_local_writes(e),
            Expr::Index { arr, idx, .. } => {
                Self::expr_has_no_local_writes(arr) && Self::expr_has_no_local_writes(idx)
            },
            Expr::Call { callee, args, .. } => {
                Self::expr_has_no_local_writes(callee)
                    && args.iter().all(Self::expr_has_no_local_writes)
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::expr_has_no_local_writes(cond)
                    && Self::expr_has_no_local_writes(then_)
                    && Self::expr_has_no_local_writes(else_)
            },
            _ => false,
        }
    }

    /// 该操作数是否已经保证是 C 布尔结果 0/1（比较、逻辑运算结果或 0/1 常量）。
    /// 用于短路重试档的 `&&`/`||` 归一化，避免在比较结果上再叠一层 `!= 0`。
    fn operand_is_known_bool01(&self, o: &Operand) -> bool {
        match o {
            Operand::Int(0 | 1) => true,
            Operand::Var(v) => {
                let name = v.name();
                self.func.blocks.values().any(|bb| {
                    bb.insts.iter().any(|i| {
                        i.dest.as_ref().is_some_and(|d| d.name() == name)
                            && match &i.kind {
                                InstKind::Bin { op, .. } => matches!(
                                    op,
                                    BinOp::Lt
                                        | BinOp::Gt
                                        | BinOp::Le
                                        | BinOp::Ge
                                        | BinOp::EqEq
                                        | BinOp::Ne
                                        | BinOp::AndAnd
                                        | BinOp::OrOr
                                ),
                                InstKind::Un {
                                    op: crate::ast::UnOp::Not,
                                    ..
                                } => true,
                                _ => false,
                            }
                    })
                })
            },
            _ => false,
        }
    }

    /// AST 侧的保守纯度预判：用于 `if_cond_cfg` 重试档决定「这个 `&&`/`||`/`?:`
    /// 是否真的需要降成显式 CFG」。只有返回 true 的表达式才会走普通 SSA 路径；
    /// 判据对齐 [`Self::inst_is_pure`]（拒绝读内存、除法/取余、赋值/副作用、调用、
    /// 成员/下标/解引用），但宁可多拒（走显式 CFG，仍正确）也不放过。
    fn expr_is_pure_for_cfg(&self, e: &Expr) -> bool {
        match e {
            Expr::Int { .. }
            | Expr::Float { .. }
            | Expr::String { .. }
            | Expr::Char { .. }
            | Expr::SizeofTy { .. } => true,
            Expr::Ident { name, ty, .. } => {
                if self.is_mem_only_object(&name.name, ty)
                    || crate::ast::type_has_volatile(ty)
                    || self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false)
                {
                    return false;
                }
                (matches!(ty, Type::Bool) || ty.is_int() || ty.is_ptr())
                    && self.lookup(&name.name).is_some()
            },
            Expr::Binop { op, l, r, .. } => {
                !matches!(op, BinOp::Div | BinOp::Mod)
                    && self.expr_is_pure_for_cfg(l)
                    && self.expr_is_pure_for_cfg(r)
            },
            Expr::Unary { e, .. } | Expr::Cast { e, .. } => self.expr_is_pure_for_cfg(e),
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                self.expr_is_pure_for_cfg(cond)
                    && self.expr_is_pure_for_cfg(then_)
                    && self.expr_is_pure_for_cfg(else_)
            },
            _ => false,
        }
    }

    /// 单条指令是否**纯且不陷获**（判据见 [`Builder::emitted_is_pure`]）。
    fn inst_is_pure(&self, i: &Inst) -> bool {
        if i.dest
            .as_ref()
            .is_some_and(|d| !is_synthetic_temp_base(&self.func, &d.base))
        {
            return false;
        }
        match &i.kind {
            InstKind::Bin { op, .. } => !matches!(op, BinOp::Div | BinOp::Mod),
            InstKind::Un { .. }
            | InstKind::Cast { .. }
            | InstKind::Select { .. }
            | InstKind::AddrOf { .. } => true,
            _ => false,
        }
    }

    /// 各块**当前**已发射多少条指令的快照（跨块判定「刚降级出来的那段」用）。
    fn inst_marks(&self) -> FastStrMap<usize> {
        self.func
            .blocks
            .iter()
            .map(|(name, bb)| (name.clone(), bb.insts.len()))
            .collect()
    }

    /// 快照之后**所有块**新增的指令是否全部纯且不陷获。
    ///
    /// 为什么要跨块看（不能只看当前块）：`assert(c)` 这种「条件失败才调用」的
    /// 表达式，其**调用指令落在失败分支那个块里**（`lower_expr` 为条件表达式造块），
    /// 当前块里只剩纯的比较与转换。只看当前块 ⇒ 判成「纯」⇒ `&&` / `||` 的右
    /// 操作数被**急切求值** ⇒ **短路语义丢失**。
    ///
    /// 实测（Lua 5.5.1 `lopcodes.c` 的 `luaP_isIT`）：
    /// `testITMode(GET_OPCODE(i)) && GETARG_B(i) == 0` 里，`GETARG_B` 的
    /// `lua_assert(checkopm(i, iABC))` 被提前求值，于是对 mode≠iABC 的
    /// **合法**指令也触发断言（`-O1` 起 SIGABRT，官方套件的 ltests 路径全红，
    /// `-O0` 因为不走 SSA 而正常）。
    fn emitted_since_is_pure(&self, marks: &FastStrMap<usize>) -> bool {
        self.func.blocks.iter().all(|(name, bb)| {
            let from = marks.get(name).copied().unwrap_or(0);
            bb.insts.iter().skip(from).all(|i| self.inst_is_pure(i))
        })
    }

    /// `name` 是否是**本函数的存储** (局部变量或参数)。这是该事实的唯一判据。
    ///
    /// 为什么必须有这个判据: 构建器早期把每个 Ident 左值都当局部变量, 给它开一个
    /// `base = 名字` 的 SSA 版本并作为指令 `dest` 发射。版本名随后进入 `rebuild_block`
    /// `all_def_order` —— 那里只排除「已在 `original_locals`/参数/preserved」的名字,
    /// 于是文件作用域对象被**合成一条本地声明**, codegen 因此把全局的读写落到本帧栈槽:
    /// `-O2` 实测 `int counter; int bump(void){ counter = counter + 3; }` 读写的是
    /// `-0x48(%r13)`, 全局恒为初值 (静默误编译)。
    ///
    /// C 的作用域规则保证函数体内出现的对象名要么是本函数 (含嵌套块 / `for` init /
    /// switch case) 的局部、要么是参数、要么是文件作用域对象, 因此
    /// `original_locals ∪ params` 就是「局部」的完整真源; 前提是
    /// [`collect_local_decls`] 对语句形态的遍历是穷举的 (见其注释)。
    pub(super) fn is_volatile_object_name(&self, name: &str) -> bool {
        self.volatile_globals.contains(name)
            || self
                .func
                .local_quals
                .get(name)
                .is_some_and(|q| q.is_volatile())
            || self
                .func
                .param_quals
                .get(name)
                .is_some_and(|q| q.is_volatile())
    }

    pub(super) fn is_local_object(&self, name: &str) -> bool {
        if self.func.original_locals.contains(name) {
            return true;
        }
        self.func.params.iter().any(|p| p.base == name)
    }

    /// `name` 是否**必须用内存表示** (不能开 SSA 版本)。
    ///
    /// 两类:
    ///   * 不是本函数的存储 —— 文件作用域对象, 给全局开版本等于在重建时凭空造一条
    ///     遮蔽它的本地声明 (根因见 [`is_local_object`]);
    ///   * **被取址的标量局部** —— `int acc=0; int *p=&acc; *p=5; return acc;` 里
    ///     读 `acc` 必须读到指针那次间接写。按 SSA 版本处理就会拿到进入循环/语句块
    ///     之前的旧值 (静默错值, 实测 -O2 下 `f1()` 返回 0 而不是 5)。
    ///
    /// 数组/结构体/联合体一律排除: 它们的子访问本来就走 `IndexLoad`/`MemberLoad`
    /// (内存), 把整个对象当成一次标量 `Load` 反而会按错误宽度读内存。
    pub(super) fn is_mem_only_object(&self, name: &str, ty: &Type) -> bool {
        if !self.addr_taken.contains(name) {
            return false;
        }
        self.is_local_object(name)
            && !matches!(
                ty,
                Type::Array(_, _) | Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
            )
            && !(self.mir_mode && matches!(ty, Type::Vector(_, _)))
    }

    /// 为一个「不是局部的名字」发出取址指令, 返回它的地址操作数。
    ///
    /// 与 volatile 局部走的是同一条 `AddrOf` + `Load`/`Store` 形态: 重建结果是
    /// `*(&sym) = v`, 后端按符号表解析 `sym` 并拿到真实对象宽度 —— 静态存储的
    /// 既有通路, 不新增形态。
    fn named_addr_operand(&mut self, name: &str, obj_ty: &Type, span: &Span) -> Operand {
        let addr = self.fresh("naddr", Type::Ptr(TyBox::new(QualType::new(obj_ty.clone()))), span);
        self.emit(Inst {
            dest: Some(addr.clone()),
            kind: InstKind::AddrOf {
                base: name.to_string(),
            },
            span: span.clone(),
        });
        self.define(addr.clone());
        Operand::Var(addr)
    }

    /// 读「不是局部的名字」(文件作用域对象) 的当前值。
    fn load_named(&mut self, name: &str, obj_ty: &Type, span: &Span, is_volatile: bool) -> Operand {
        let addr = self.named_addr_operand(name, obj_ty, span);
        let dest = self.fresh("nload", obj_ty.clone(), span);
        self.emit(Inst {
            dest: Some(dest.clone()),
            kind: InstKind::Load {
                e: addr,
                ty: obj_ty.clone(),
                is_volatile,
            },
            span: span.clone(),
        });
        self.define(dest.clone());
        Operand::Var(dest)
    }

    /// 写「不是局部的名字」: 只发内存写, **绝不**为该名字创建 SSA 版本。
    /// 返回被写入的值 (赋值表达式的结果)。
    pub(super) fn store_to_named_object(
        &mut self,
        name: &str,
        obj_ty: &Type,
        value: Operand,
        span: &Span,
        is_volatile: bool,
    ) -> Operand {
        let addr = self.named_addr_operand(name, obj_ty, span);
        self.emit(Inst {
            dest: None,
            kind: InstKind::Store {
                e: addr,
                src: value.clone(),
                is_volatile,
            },
            span: span.clone(),
        });
        // 聚合对象（结构体/联合体/数组）的**整体赋值**在本 IR 里没有表示：一条
        // `Store` 的 src 是一个值，重建后写成 `*(&g) = p`，后端按标量搬 8 字节，
        // 于是第二个八字节静默丢失。实测（-O2）：
        //     struct P2 { long a, b; } g;  g = p;   →  g.b == 0
        // 而同一份代码的局部拷贝 (`struct P2 t = p;`) 是对的，因为它走
        // `lower_expr_into`（定义一个聚合类型的 SSA 变量），不走 Store。
        // 与其「只写一半」，不如让整个函数放弃 SSA 化，留在 AST 通道上由
        // gen_struct_assign 正确处理 —— 与不可降级表达式、不认识左值同一条规则。
        if matches!(
            obj_ty,
            Type::Array(_, _) | Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
        ) || (self.mir_mode
            && matches!(obj_ty, Type::Vector(_, _) | Type::Complex(_) | Type::Imaginary(_)))
        {
            if !self.mir_mode {
                self.unsupported("聚合对象的整体赋值无法在 IR 里表达");
            }
            return value;
        }
        // 赋值表达式的值是**存入之后**的对象值（C11 6.5.16p3）：必须先按左值类型截断
        // 并恢复符号/零扩展，才能往外传。直接把原始 RHS 返回去的话，链式赋值会丢掉
        // 中间那一层宽度：`gl = gu = gs = -1`（三个都是全局量）里 `gu = -1` 的值应是
        // 65535，而实测 -O2 把 -1 传进了 `gl`（-O0 与 gcc 都是 65535）。
        // 这里用 Cast 而不是回读内存：不增加可观察访问（volatile 全局也安全）。
        let is_scalar = !matches!(
            obj_ty,
            Type::Array(_, _) | Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
        );
        let value_ty = match &value {
            Operand::Var(v) => Some(v.ty.clone()),
            Operand::Int(_) => Some(Type::Int),
            _ => None,
        };
        if is_scalar && value_ty.as_ref() != Some(obj_ty) {
            let cast = self.fresh("astyp", obj_ty.clone(), span);
            self.emit(Inst {
                dest: Some(cast.clone()),
                kind: InstKind::Cast {
                    ty: obj_ty.clone(),
                    e: value,
                },
                span: span.clone(),
            });
            self.define(cast.clone());
            return Operand::Var(cast);
        }
        value
    }

    /// 添加指令到当前 BB
    pub(super) fn emit(&mut self, inst: Inst) {
        if let Some(bb) = self.func.blocks.get_mut(self.cur.as_str()) {
            bb.insts.push(inst);
        }
    }

    /// 记录一条控制流边上的变量状态（`break`/`continue`/提前退出在块中间发生，
    /// 「块末尾的 current」不是那条边上的值）。
    fn note_edge(&mut self, from: &str, to: &str) {
        // analysis-only 通道不重建、不插 phi，边状态没有任何消费者；记录它只会在
        // `luaV_execute` 这类几百块 + 大 switch 的函数上做 O(边数 × 变量数) 克隆。
        if self.analysis_only || !join_phi_enabled() {
            return;
        }
        if self.dead_blocks.contains(from) || !self.join_targets.contains(to) {
            return; // 死块不是真实路径；非汇合目标不需要逐边快照
        }
        self.edge_state
            .entry(to.to_string())
            .or_default()
            .insert(from.to_string(), self.current.clone());
        self.edge_clones += 1;
        self.edge_vars += self.current.len();
        // 只登记，不在每次接线时线性查重：`(from,to)` 可能被 `set_term` /
        // `wire_jump` 重复登记，汇合点 `merge_at_edges` 会统一 `sort + dedup`。
        // 旧写法在这里 `iter().any(...)`，switch 的 N 个 case 落到同一出口时是
        // O(边数²) 字符串比较（与本轮消掉的 `preds.dedup()` 同型）。
        self.incoming_edges
            .entry(to.to_string())
            .or_default()
            .push(from.to_string());
    }

    /// 开一个新的 `*.dead` 块并登记（它的出口边一律不记录）。
    fn new_dead_bb(&mut self) -> String {
        let name = self.func.unique_bb(&format!("{}.dead", self.cur));
        self.dead_blocks.insert(name.clone());
        name
    }

    fn set_term(&mut self, t: Terminator) {
        let cur = self.cur.clone();
        let succs: Vec<String> = crate::ssa::cfg::term_succs(&t)
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        for s in succs {
            self.note_edge(&cur, &s);
        }
        if let Some(bb) = self.func.blocks.get_mut(&cur) {
            bb.term = t;
        }
    }

    /// 直接给 [`from`] 接一条 `Jump(to)`（同时记录边上的状态）。
    fn wire_jump(&mut self, from: &str, to: &str) {
        self.note_edge(from, to);
        if let Some(b) = self.func.blocks.get_mut(from) {
            b.term = Terminator::Jump(to.to_string());
            b.succs.push(to.to_string());
        }
    }

    /// 让控制流在 [`merge_bb`] 前收口：块若还没有终结符就发一条跳转。
    /// 返回该块是否**真的**会走到汇合点（`return`/`goto` 的另一臂不算）。
    fn close_into(&mut self, from: &str, merge_bb: &str) -> bool {
        let (unreachable, is_jump) = match self.func.blocks.get(from) {
            Some(b) => (
                matches!(b.term, Terminator::Unreachable),
                matches!(&b.term, Terminator::Jump(t) if t == merge_bb),
            ),
            None => return false,
        };
        if unreachable {
            self.wire_jump(from, merge_bb);
            return true;
        }
        is_jump
    }

    /// 由一个汇合块的**全部前驱边**合并出该点的变量状态，并在块首补 phi。
    ///
    /// `pre` 是进入被合并区域前的可见变量；只合并 `pre` 里的基名（区域内新声明、
    /// 区域外已出作用域的变量不参与）。前驱从**终结符**派生，不读可能陈旧的
    /// `bb.preds`。任何一条入边没有记录（例如构造器直接改了 terminator）就放弃
    /// 合并、返回 `None` —— 宁可少补 phi，也不拿错误的值造 phi。
    fn merge_at_edges(&mut self, join_bb: &str, pre: &VarMap) -> Option<VarMap> {
        // 前驱从 `incoming_edges`（`note_edge` 维护）取：死块的边不记录，所以这里
        // 天然只含真实路径；不再为每个汇合点做一次全函数 BFS（Lua 实测把编译时间
        // 拉高约 27% 的主要来源）。
        let mut preds: Vec<String> = self
            .incoming_edges
            .get(join_bb)
            .cloned()
            .unwrap_or_default();
        preds.sort();
        preds.dedup();
        if preds.is_empty() {
            return None;
        }
        let mut maps: Vec<(String, VarMap)> = Vec::new();
        for p in preds {
            // 汇合点只消费一次自己的边状态：`remove` 把整张表移出来，既省掉
            // `merge_join` 前的一次全表克隆，也让大 switch 的边快照在合并后
            // 立即释放。若同一汇合块被第二次请求，`remove` 返回 `None` ⇒ 放弃
            // 合并（与「有边没记录」同一保守退路）。
            let m = self
                .edge_state
                .get_mut(join_bb)
                .and_then(|by_pred| by_pred.remove(&p))?;
            maps.push((p, m));
        }
        self.edge_state.remove(join_bb);
        let incoming: Vec<(&str, &VarMap)> = maps.iter().map(|(p, m)| (p.as_str(), m)).collect();
        Some(self.merge_join(join_bb, pre, &incoming))
    }

    /// 区域出口的逐边合并（循环 / switch 用）。失败时保留当前状态（不猜）。
    fn finish_join(&mut self, join_bb: &str, pre: &VarMap) {
        if self.analysis_only || !join_phi_enabled() {
            return;
        }
        if let Some(m) = self.merge_at_edges(join_bb, pre) {
            self.current = m;
        }
    }

    /// 在普通汇合点合并两臂（或 switch 多臂）的变量版本。
    ///
    /// `pre` 是进入分支前的状态；`incoming` 只有**真正到达汇合块**的前驱。
    /// 对每个 `pre` 里的基名：各臂版本相同 ⇒ 沿用；不同 ⇒ 在 `merge_bb` 顶部
    /// 发一个 phi 并让后续读指向它。分支内新声明、汇合后已出作用域的变量不在
    /// `pre` 里，因此不会被错误合并。
    ///
    /// 这一步是「普通 if/else 也合法 SSA」的本体。旧实现只是让后降的一臂覆盖
    /// `current`，汇合后的读因此指向前一臂/后一臂的版本，而那个版本只在一条路径
    /// 上有定义 —— 平时靠重建的基名塌缩掩盖，按版本分裂就会读到未写过的局部。
    fn merge_join(&mut self, merge_bb: &str, pre: &VarMap, incoming: &[(&str, &VarMap)]) -> VarMap {
        let mut out = pre.clone();
        if incoming.is_empty() {
            return out;
        }
        let mut bases: Vec<&str> = pre.keys().map(String::as_str).collect();
        bases.sort_unstable();
        let mut phis: Vec<Phi> = Vec::new();
        for base in bases {
            let pre_v = pre.get(base).expect("base 来自 pre");
            let first = incoming[0]
                .1
                .get(base)
                .cloned()
                .unwrap_or_else(|| pre_v.clone());
            let all_same = incoming[1..].iter().all(|(_, m)| {
                let v = m.get(base).unwrap_or(&first);
                v.base == first.base && v.version == first.version
            });
            if all_same {
                if let Some(slot) = out.get_mut(base) {
                    *slot = first;
                } else {
                    out.insert(base.to_owned(), first);
                }
                continue;
            }
            let dest = SsaVar {
                base: base.to_owned(),
                version: self.next_version(base),
                ty: first.ty.clone(),
                span: first.span.clone(),
            };
            let inc: Vec<(SsaVar, String)> = incoming
                .iter()
                .map(|(p, m)| {
                    let v = m.get(base).cloned().unwrap_or_else(|| pre_v.clone());
                    (v, (*p).to_string())
                })
                .collect();
            phis.push(Phi {
                dest: dest.clone(),
                incoming: inc,
            });
            if let Some(slot) = out.get_mut(base) {
                *slot = dest;
            } else {
                out.insert(base.to_owned(), dest);
            }
        }
        if !phis.is_empty() {
            if let Some(bb) = self.func.blocks.get_mut(merge_bb) {
                // `merge_bb` 此刻还没有指令；phi 必须排在块首。
                bb.phis.extend(phis);
            }
        }
        out
    }

    fn split_cur(&mut self, prefix: &str) -> String {
        let old = self.cur.clone();
        let new = self.func.unique_bb(prefix);
        if let Some(old_bb) = self.func.blocks.get_mut(&old) {
            old_bb.succs.push(new.clone());
        }
        if let Some(new_bb) = self.func.blocks.get_mut(&new) {
            new_bb.preds.push(old.clone());
        }
        self.cur = new.clone();
        new
    }

    /// 在 BB 末尾追加 phi (调用方负责在合适的 merge BB 上调用)
    #[allow(dead_code)]
    fn add_phi(&mut self, dest: SsaVar, incoming: Vec<(SsaVar, String)>) {
        if let Some(bb) = self.func.blocks.get_mut(self.cur.as_str()) {
            bb.phis.push(Phi { dest, incoming });
        }
    }

    /// 处理一个 AST expression, 返回对应的 SSA operand
    pub(super) fn lower_expr(&mut self, e: &Expr) -> Operand {
        self.lower_expr_inner(e, None)
    }

    /// 成员访问的**基址操作数**是不是「存放指针值的临时变量」（而不是对象本身）。
    ///
    /// `MemberLoad`/`MemberStore`/`MemberAddr` 的 `is_arrow` 与 `obj_ty` 必须跟着操作数
    /// **物化形态**走，而不是跟着源码写 `.` 还是 `->`：
    ///   * 下标基址（`g[0]`）经 `lower_lvalue_base_addr` 发 `IndexAddr`，交回指向元素的
    ///     指针；数组成员基址（`gd.a`）按 C 衰减交回首元素地址 —— 两者都是指针值。
    ///   * 这两种形态若继续按 dot 重建，codegen 会去取「那个指针变量自己的栈槽地址」再
    ///     加字段偏移 ⇒ 读与写都落在帧临时上，真对象一动不动（实测 -O2/-O3 下
    ///     `g[0].z = p`、`gd.a->z = p` 丢写、读回 0）。
    ///   * 具名数组对象（`ga`）是反例：它的操作数就是对象本身，codegen 直接取符号地址；
    ///     按 `Ptr` 重建反而变成「先 load 数组头 8 字节再当指针」⇒ 野指针（实测
    ///     `ga->z = p` 在 -O2/-O3 段错误）。
    ///
    /// 命中时 `obj_ty` 取 `Ptr(元素类型)`（数组基址的元素类型是数组的本体元素，下标基址
    /// 就是下标结果类型），与交回的那个临时变量自身的类型一致，重建时两处类型不再互相
    /// 顶掉。
    ///
    /// 只有**聚合类型**的基址才需要这套改写：基址类型是标量（指针在内）时 `lower_expr`
    /// 交回的就是那个标量**值**，与源码形态本来就吻合，按 `Ptr(...)` 再包一层等于把
    /// 「指针槽的地址」当指针用。实测 `struct T *pa[3]; pa[i]->k = v` 在 -O2/-O3 下
    /// 读写落在槽位偏移上（`k` 读回 4210698 而不是 32）。
    ///
    /// 聚合基址里 `Member`/`Deref` 两种形态与 `Index` 同一条理由，且更致命：成员访存在
    /// SSA 层是 `MemberLoad`，基址类型是 struct/union 时它发的是**整块拷贝**（实测
    /// sqlite `yy_shift` 的 `yytos->minor.yy0 = yyMinor` 编成 `rep movsq` 16 字节到
    /// `-0x78(%r13)`），于是 `MemberStore` 写进的是帧临时里的副本、`yypParser->yystack`
    /// 一动不动 —— 整条 `o.a.b = v` / `p->u.f = v`（嵌套聚合成员赋值）在 -O2/-O3 丢写，
    /// 解析器随即拿垃圾 stateno/major 而崩。改走地址形态后由 `MemberAddr`/`IndexAddr`
    /// 逐层给出**对象地址**，拷贝仍归 codegen 的聚合成员写。
    pub(super) fn member_base_is_ptr_operand(base: &Expr, base_ty: &Type) -> bool {
        if matches!(base, Expr::Ident { .. }) {
            return false;
        }
        match base_ty {
            Type::Array(..) => true,
            Type::Struct(..) | Type::Union(..) => {
                matches!(base, Expr::Index { .. } | Expr::Member { .. } | Expr::Deref { .. })
            },
            _ => false,
        }
    }

    /// `&o.f` / `&p->f` 的**成员地址**降级 —— `InstKind::MemberAddr` 的唯一发射点。
    ///
    /// 基址的物化形态由 `member_base_is_ptr_operand` 决定（判据与实测见该函数）：交回
    /// 指针形态（计算下标、数组成员、嵌套聚合成员、解引用）时成员寻址走箭头，交回对象
    /// 形态（具名变量）时沿用源码写的 `.`/`->`。`Expr::Member` 的读分支与
    /// `lower_lvalue` 的写分支共用本函数的同一套归一化，避免「读对写错」这种只改一侧的
    /// 分歧（sqlite `yy_shift` 丢写即写侧另开一条按值降级所致）。
    pub(super) fn lower_member_addr(
        &mut self,
        expr: &Expr,
        field: &crate::ast::Ident,
        m_sp: &Span,
        f_ty: &Type,
        is_arrow: bool,
        target: Option<SsaVar>,
    ) -> Operand {
        let obj_ty = expr.ty();
        let base_is_ptr = Self::member_base_is_ptr_operand(expr, &obj_ty);
        let obj = if base_is_ptr {
            self.lower_lvalue_base_addr(expr)
        } else {
            self.lower_expr(expr)
        };
        let pointee = match &obj_ty {
            Type::Array(elem, _) => elem.base.clone(),
            other => other.clone(),
        };
        let (addr_obj_ty, addr_is_arrow) = if base_is_ptr {
            (Type::Ptr(TyBox::new(QualType::new(pointee))), true)
        } else {
            (obj_ty.clone(), is_arrow)
        };
        let ptr_ty = Type::Ptr(TyBox::new(QualType::new(f_ty.clone())));
        let dest = target.unwrap_or_else(|| self.fresh("subaddr", ptr_ty, m_sp));
        self.emit(Inst {
            dest: Some(dest.clone()),
            kind: InstKind::MemberAddr {
                obj,
                obj_ty: addr_obj_ty,
                field: field.name.to_string(),
                ty: f_ty.clone(),
                is_arrow: addr_is_arrow,
            },
            span: m_sp.clone(),
        });
        self.define(dest.clone());
        Operand::Var(dest)
    }

    /// 求一个**左值表达式**的地址操作数，供 `IndexAddr` 的基址（`arr`）槽与
    /// `MemberAddr` 的基址（`obj`）槽使用。
    ///
    /// 与 `lower_expr` 的区别：当基址本身是「计算出来的**对象**」（内层下标或成员，
    /// 其结果类型是数组行 / 结构体 / 联合体，如 `&m[i][j]` 里的 `m[i]`、
    /// `&db->aDb[0].pBt` 里的 `aDb[0]`）时，`lower_expr` 会把该对象**当值载入**
    /// （数组行进帧临时、结构体整块拷贝）—— 那是错的，我们要的是对象的**地址**。
    /// 这里对这种形状递归发一条 `IndexAddr`（或委托 `lower_member_addr`）：元素类型取
    /// 内层表达式的结果类型，行步长交给 codegen 的 `AddrOf(Index)` 用 `sizeof(row)`
    /// 算，SSA 层不复制任何布局算术（单一真源）。
    /// **标量与指针元素是反例**（与 `Member` 分支同判据）：`u32 **apWiData` 的
    /// `apWiData[0]` 是 `u32 *` **值**，`&(apWiData[0][k])` 的基址是那个指针值，
    /// 必须走 `lower_expr` 的 `IndexLoad`。其余基址形态（具名数组/指针、解引用基址）
    /// 本就由各自的衰减分支给出地址，直接委托 `lower_expr`。
    pub(super) fn lower_lvalue_base_addr(&mut self, e: &Expr) -> Operand {
        if let Expr::Index {
            arr,
            idx,
            span,
            ty: row_ty,
        } = e
        {
            // 与下面 `Member` 分支同判据: 只有内层下标的**结果类型是对象**（数组行 /
            // 结构体 / 联合体元素）时, 基址才是「行/元素的地址」。标量与指针元素必须
            // 交出元素里的**值** —— `u32 **apWiData` 的 `apWiData[0]` 是 `u32 *` 值,
            // `&(apWiData[0][k])` 的下标基址是那个指针值, 不是 `&apWiData[0]`。
            // 实测 sqlite `walCkptInfo` (-O2): 旧实现对任意内层下标都发 `IndexAddr`,
            // 少了一次取指针值的加载, 返回 `apWiData+96` 而非 `apWiData[0]+96`,
            // `WalCkptInfo` 的写落进 `apWiData` 指针数组旁边的堆内存 ⇒
            // `malloc(): invalid next size` 中止 (-O0/-O1 与 gcc 均正常)。
            // 结构体元素（`&db->aDb[0].pBt`）仍必须走 `IndexAddr`: 按值降级会把元素
            // 拷进帧临时, 写落进副本（sqlite3BtreeOpen 段错误, 见 `AddrOf` 分支注释）。
            if matches!(
                row_ty,
                Type::Array(..) | Type::Struct(..) | Type::Union(..) | Type::Vector(..)
            ) {
                let base = self.lower_lvalue_base_addr(arr);
                let i = self.lower_expr(idx);
                let ptr_ty = Type::Ptr(TyBox::new(QualType::new(row_ty.clone())));
                let dest = self.fresh("idxaddr", ptr_ty, span);
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::IndexAddr {
                        arr: base,
                        idx: i,
                        ty: row_ty.clone(),
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                return Operand::Var(dest);
            }
        }
        if let Expr::Member {
            expr,
            field,
            span,
            ty,
            is_arrow,
        } = e
        {
            // 只有字段**本身是对象**（聚合或数组）时，「基址」才等于字段的地址。
            // 标量字段（含指针）必须交出字段里的**值**：`&p->zText[k]`
            // （`sqlite3_str_append` 的 memcpy 目标）的下标基址是 `char *` 字段的内容，
            // 按 `MemberAddr` 降级就变成「结构体地址 + 字段偏移 + k」⇒ 整块字符串被
            // 写进 StrAccum 自己身上，实测 -O2 下 `sqlite3_mprintf` 必段错误。
            // `lower_expr` 的 `Member` 读分支发的正是 `MemberLoad`，与源码形态一致。
            if matches!(ty, Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..))
            {
                return self.lower_member_addr(expr, field, span, ty, *is_arrow, None);
            }
        }
        if let Expr::Deref { e: inner, ty, .. } = e {
            // `(*pq).o` 这类**解引用基址**：对象的地址就是 `pq` 里的指针值。这里绝不能
            // 委托 `lower_expr(e)` —— 标量解引用发的是 `Load`，聚合类型解引用发的是
            // **整块拷贝**（帧临时），于是「地址」成了副本地址、写落进临时。实测夹具
            // `(*pq).o.in.a = 8` 在 -O2 被编成「从 `gtop` 的头 8 字节取指针再写」⇒ 段错误。
            // 数组类型的解引用不用管：`lower_expr` 的衰减分支本就交回指针值。
            if matches!(ty, Type::Struct(..) | Type::Union(..) | Type::Vector(..)) {
                return self.lower_expr(inner);
            }
        }
        self.lower_expr(e)
    }

    /// 该类型是不是「标量整数或指针」—— 即 `Builder::lower_mem_rmw` 能造出正确 Bin 的那个域。
    ///
    /// 浮点/聚合/复数不在内：它们的 compound assign 旧路径已经在产出正确的类型组合，
    /// 而这里发的 `InstKind::Bin` 拿不到那些类型信息（实测把 C++ 的 `clog << ws` 编成
    /// 一条 float 上的 `Shl` ⇒ `E1003 unsupported floating-point operation`）。
    fn is_scalar_int_or_ptr(ty: &Type) -> bool {
        matches!(
            ty,
            Type::Bool
                | Type::Char
                | Type::UChar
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
                | Type::Ptr(_)
                | Type::Enum(..)
        )
    }

    /// 该左值是不是**位域**成员访问 (`s.bf` / `p->bf` / `a[i].bf`)。
    ///
    /// `Builder::lower_mem_rmw` 靠 `&lv` 求地址再做 Load—Bin—Store，而位域没有自己的
    /// 存储地址：codegen 的 `&obj.bf` 给出的是**容器**（`StorageUnit`）的地址。于是
    /// RMW 会读写整个容器而不是那几位 —— 进位溢出到相邻位域。实测 -O2/-O3 下
    /// `struct {unsigned b:3; unsigned pad:29;} v; v.b=7; v.pad=5; v.b+=1;` 得到
    /// `b=0 pad=6`（gcc 是 `pad=5`），`arr[i].n++` 同一条错（pr55750 在 -O2 abort）。
    /// 判据与 codegen 侧 `expr_bitfield_width` 一致：字段 `bit_width` 非空即为位域。
    /// 命中后由调用方按既有政策处理（`unsupported` ⇒ 整函数留在 AST 通道，正确但不优化），
    /// 绝不允许「按容器宽度做 RMW」。
    pub(super) fn is_bitfield_lvalue(lv: &Expr) -> bool {
        let Expr::Member { expr, field, .. } = lv else {
            return false;
        };
        let base_ty = expr.ty();
        let struct_ty: &Type = match &base_ty {
            Type::Ptr(p) => &p.base,
            Type::Array(elem, _) => &elem.base,
            other => other,
        };
        let fields = match struct_ty {
            Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, false, _) => fields,
            _ => return false,
        };
        crate::ast::find_field(fields, &field.name).is_some_and(|(f, _)| f.bit_width.is_some())
    }

    /// 内存左值访问的 volatile 判据 —— 与 `Expr::Deref` / `Expr::Index` / `Expr::Member`
    /// 三条**右值**降级各自的判据一致（集中到这里，避免读侧与写侧用两套口径）。
    fn lvalue_is_volatile(&self, lv: &Expr) -> bool {
        match lv {
            Expr::Deref { e, .. } => matches!(&e.ty(), Type::Ptr(qt) if qt.is_volatile()),
            Expr::Index { arr, .. } => {
                crate::ast::type_has_volatile(&arr.ty())
                    || matches!(arr.as_ref(), Expr::Ident { name, .. }
                        if self.is_volatile_object_name(&name.name))
            },
            Expr::Member { expr, is_arrow, .. } => {
                let obj_ty = expr.ty();
                crate::ast::type_has_volatile(&obj_ty)
                    || if *is_arrow {
                        matches!(&obj_ty, Type::Ptr(qt) if qt.is_volatile())
                    } else if let Expr::Ident { name, .. } = expr.as_ref() {
                        self.is_volatile_object_name(&name.name)
                    } else {
                        matches!(expr.as_ref(), Expr::Deref { e, .. }
                            if matches!(e.ty(), Type::Ptr(qt) if qt.is_volatile()))
                    }
            },
            _ => false,
        }
    }

    /// 左值的**地址**降级：`*p` 直接取指针值（`&*p == p`），其余形态（`s.f` /
    /// `a[i]` / 变量）造一条 `Expr::AddrOf` 走那条已验证的降级（`AddrOf` /
    /// `MemberAddr` / `IndexAddr`）。
    ///
    /// 两个调用点（`lower_mem_rmw` 的读—改—写、`Expr::AsmExpr` 的 `"m"`/`"+m"`
    /// 操作数）共用这一份：地址是 SSA 值，左值形态不是。
    fn alias_ident_expr(ident: &crate::ast::Ident, var_ty: &Type, span: &Span) -> Expr {
        Expr::Ident {
            name: ident.clone(),
            span: span.clone(),
            ty: var_ty.clone(),
        }
    }

    fn lower_lvalue_addr(&mut self, lv: &Expr, span: &Span) -> Operand {
        match lv {
            Expr::Deref { e, .. } => self.lower_expr(e),
            other => {
                let addr_node = Expr::AddrOf {
                    e: Box::new(other.clone()),
                    span: span.clone(),
                    ty: Type::Ptr(TyBox::new(QualType::new(other.ty()))),
                };
                self.lower_expr(&addr_node)
            },
        }
    }

    /// 内存左值（`*p` / `a[i]` / `s.f` / `q->g`）的**读—改—写**降级：自增自减与复合
    /// 赋值共用这一条。地址只求一次，旧值与新值各是一个 SSA 临时值，写回同一个地址。
    ///
    /// 为什么必须有它（实测，不是推的）：`Expr::PostInc/PreInc` 那条 arm 过去只认
    /// `Expr::Ident` 操作数，其余形态直接 `return Operand::Int(one)` —— 既不读也不写，
    /// 也不标 `unsupported`，函数照样进 SSA。于是 -O2 下逐条与 gcc 对照：
    ///   `int r = ++*p;` → r 恒为 1、`a[0]` 根本没被写（gcc：r=1、a[0]=1）；
    ///   `int r = a[3]++;` → r=1（应为旧值 0）且 a[3] 不写；`++s.f` / `++q->g` 同构。
    /// 复合赋值那半边（`a[i] += 7` 的返回值是未初始化垃圾）见 `lower_expr_inner` 的
    /// `Expr::Assign` 分支。
    ///
    /// 地址从 `Expr::AddrOf` 那条已验证的降级拿（Ident / `&s.f` / `&a[i]` 分别由
    /// `AddrOf` / `MemberAddr` / `IndexAddr` 表达），不在这里重抄一份形状判据；
    /// `*p` 则直接取指针值（`&*p == p`，走 AddrOf 会换来一次不必要的退 SSA）。
    ///
    /// store 宽度真源：`InstKind::Store` 不带被写对象类型，重建时由
    /// [`store_pointee_ty`] 从地址操作数的类型还原 ⇒ 地址临时值的类型必须是
    /// `Ptr(对象类型)`，给错就是越界写。
    fn lower_mem_rmw(
        &mut self,
        lv: &Expr,
        op: BinOp,
        rhs: Operand,
        res_ty: Option<&Type>,
        span: &Span,
    ) -> Option<(Operand, Operand)> {
        let ty = lv.ty();
        if matches!(
            ty,
            Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) | Type::Array(_, _)
        ) {
            // 聚合左值没有标量 RMW 语义（`(*ps)++` 不合法），落到这里说明形态意外，
            // 保守退 SSA而不是猜一个宽度。
            return None;
        }
        if Self::is_bitfield_lvalue(lv) {
            if !self.mir_mode {
                // 位域没有独立地址，`&lv` 只能给出容器 ⇒ RMW 会连相邻位域一起改。
                return None;
            }
            let Expr::Member {
                expr,
                field,
                ty: fty,
                is_arrow,
                ..
            } = lv
            else {
                return None;
            };
            let raw_obj_ty = expr.ty();
            let base_is_ptr = Self::member_base_is_ptr_operand(expr.as_ref(), &raw_obj_ty);
            let obj = if base_is_ptr {
                self.lower_lvalue_base_addr(expr)
            } else {
                self.lower_expr(expr)
            };
            let pointee = match &raw_obj_ty {
                Type::Array(elem, _) => elem.base.clone(),
                other => other.clone(),
            };
            let (obj_ty, member_is_arrow) = if base_is_ptr {
                (Type::Ptr(TyBox::new(QualType::new(pointee))), true)
            } else {
                (raw_obj_ty.clone(), *is_arrow)
            };
            let is_volatile = self.lvalue_is_volatile(lv);
            let old = self.fresh("rmwld", fty.clone(), span);
            self.emit(Inst {
                dest: Some(old.clone()),
                kind: InstKind::MemberLoad {
                    obj: obj.clone(),
                    obj_ty: obj_ty.clone(),
                    field: field.name.to_string(),
                    ty: fty.clone(),
                    is_volatile,
                    is_arrow: member_is_arrow,
                },
                span: span.clone(),
            });
            self.define(old.clone());
            let new_ty = res_ty.cloned().unwrap_or_else(|| fty.clone());
            let new = self.fresh("rmwop", new_ty, span);
            self.emit(Inst {
                dest: Some(new.clone()),
                kind: InstKind::Bin {
                    op,
                    l: Operand::Var(old.clone()),
                    r: rhs,
                },
                span: span.clone(),
            });
            self.define(new.clone());
            self.emit(Inst {
                dest: None,
                kind: InstKind::MemberStore {
                    obj: obj.clone(),
                    obj_ty: obj_ty.clone(),
                    field: field.name.to_string(),
                    src: Operand::Var(new),
                    ty: fty.clone(),
                    is_volatile,
                    is_arrow: member_is_arrow,
                },
                span: span.clone(),
            });
            let res = self.fresh("rmwres", fty.clone(), span);
            self.emit(Inst {
                dest: Some(res.clone()),
                kind: InstKind::MemberLoad {
                    obj,
                    obj_ty,
                    field: field.name.to_string(),
                    ty: fty.clone(),
                    is_volatile,
                    is_arrow: member_is_arrow,
                },
                span: span.clone(),
            });
            self.define(res.clone());
            return Some((Operand::Var(old), Operand::Var(res)));
        }
        // `new` 的类型由调用方给（复合赋值时是原 `Binop` 自己的 `ty`）：这里造的是一
        // 条 IR 里的 Bin，AST 上那一层的类型信息不会自己流过来，写错了下游的宽度/
        // 符号性就跟着错。
        if let Expr::Deref { e, ty: dty, .. } = lv {
            if crate::semantics::scalar_alias_deref(e, dty).is_some() {
                return None;
            }
        }
        let new_ty = res_ty.cloned().unwrap_or_else(|| ty.clone());
        let is_volatile = self.lvalue_is_volatile(lv);
        let addr: Operand = self.lower_lvalue_addr(lv, span);
        let old = self.fresh("rmwld", ty.clone(), span);
        self.emit(Inst {
            dest: Some(old.clone()),
            kind: InstKind::Load {
                e: addr.clone(),
                ty: ty.clone(),
                is_volatile,
            },
            span: span.clone(),
        });
        self.define(old.clone());
        let new = self.fresh("rmwop", new_ty, span);
        self.emit(Inst {
            dest: Some(new.clone()),
            kind: InstKind::Bin {
                op,
                l: Operand::Var(old.clone()),
                r: rhs,
            },
            span: span.clone(),
        });
        self.define(new.clone());
        self.emit(Inst {
            dest: None,
            kind: InstKind::Store {
                e: addr,
                src: Operand::Var(new.clone()),
                is_volatile,
            },
            span: span.clone(),
        });
        Some((Operand::Var(old), Operand::Var(new)))
    }

    /// 把 `e` 的值算出来并**确定地写进 `target`**, 返回 `target`。
    ///
    /// 为什么需要这层保证而不是直接调 `lower_expr_inner(e, Some(target))`:
    /// `lower_expr_inner` 的 `Expr::Ident` / `Expr::String` / `Expr::Char` 分支只返回
    /// 裸操作数 (局部变量的 SSA 名、全局符号 / 函数地址、字符串地址、字符常量),
    /// 既不发一条 `dest = target` 的指令, 也不做任何物化。调用方 (`Decl::Var` 初始化)
    /// 仍然会把 `target` 登记进 `current`, 于是 SSA→AST 重建时这个变量
    /// **只剩声明而没有赋值** —— 后端按变量名给它分配栈槽, 而那个槽从未被写。
    ///
    /// 后果不是「少一条指令」而是静默误编译: `int (*g)(int,int) = add; return g(x,1);`
    /// 在 -O2 下只剩 `mov -0x40(%r13),%rax; call *%rax` (拿垃圾地址当函数跳, 实测 SEGV);
    /// 同一函数里加一个 `goto` (被 SSA 闸门跳过、不走本路径) 就完全正确。
    fn lower_expr_into(&mut self, e: &Expr, target: SsaVar) -> Operand {
        let got = self.lower_expr_inner(e, Some(target.clone()));
        // 已经落在 target 上 (Binop/Unop/Cast/… 这些分支自己发 dest = target)。
        if let Operand::Var(v) = &got {
            if v.name() == target.name() {
                return got;
            }
        }
        // 表达式整体被丢掉了 (复合字面量 / 语句表达式 / `void` 表达式 …): 返回的是
        // `Operand::Void`, 补不出正确的值 —— 硬物化只会造出一条 `Void + 0` 的假指令,
        // 把「没降级」伪装成「已算出」。放弃本函数的 SSA 化, 退回 AST 通道。
        if matches!(got, Operand::Void) {
            self.unsupported("表达式整体被丢弃, 初始化目标补不出值");
            return got;
        }
        if self.mir_mode
            && matches!(
                target.ty,
                Type::Array(..)
                    | Type::Struct(..)
                    | Type::Union(..)
                    | Type::Vector(..)
                    | Type::Complex(_)
                    | Type::Imaginary(_)
            )
        {
            if !matches!(&got, Operand::Var(v) if v.name() == target.name()) {
                let ptr_ty = Type::Ptr(TyBox::new(QualType::new(target.ty.clone())));
                let addr = self.fresh("aggcopy", ptr_ty, &target.span);
                self.emit(Inst {
                    dest: Some(addr.clone()),
                    kind: InstKind::AddrOf {
                        base: target.base.clone(),
                    },
                    span: target.span.clone(),
                });
                self.define(addr.clone());
                self.emit(Inst {
                    dest: None,
                    kind: InstKind::Store {
                        e: Operand::Var(addr),
                        src: got,
                        is_volatile: false,
                    },
                    span: target.span.clone(),
                });
            }
            self.define(target.clone());
            return Operand::Var(target);
        }
        // 其余情形补一次物化, 用与上面 `Expr::Int` / `Expr::Float` 分支同一份
        // 「copy 形态」(`x + 0`): 重建端的 `infer_binop_type` 已保留 `ptr ± int`
        // (含函数名衰减) 的指针类型, 不会把 64 位地址按 `Int` 截断。
        // 不用 `InstKind::Cast`: 它会让操作数走一遍「lvalue → rvalue 转换」路径,
        // 把函数名 `add` 当未声明变量回退成栈槽。也不用 `AddrOf`:
        // `g = &printf;` 在本后端对函数指针变量又是另一条不对齐的宽度路径。
        let kind = match &got {
            Operand::Float(_, fty) => InstKind::Bin {
                op: BinOp::Add,
                l: got.clone(),
                r: Operand::Float(crate::ast::FloatConst::zero(fty), fty.clone()),
            },
            _ => InstKind::Bin {
                op: BinOp::Add,
                l: got.clone(),
                r: Operand::Int(0),
            },
        };
        self.emit(Inst {
            dest: Some(target.clone()),
            kind,
            span: target.span.clone(),
        });
        self.define(target.clone());
        Operand::Var(target)
    }

    fn lower_expr_inner(&mut self, e: &Expr, target: Option<SsaVar>) -> Operand {
        match e {
            Expr::Int { v, ty, .. } => {
                // `Operand::Int` 不带类型, 而重建 (`expr_rebuild::int_const_ty_for`) 必须给
                // `Expr::Int` 造回一个类型 —— 字面量的类型只有前端从后缀知道, 故在此记账。
                self.func.note_const_int_ty(*v, ty);
                if let Some(t) = target {
                    self.emit(Inst {
                        dest: Some(t.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: Operand::Int(*v),
                            r: Operand::Int(0),
                        },
                        span: t.span.clone(),
                    });
                    self.define(t.clone());
                    return Operand::Var(t);
                }
                Operand::Int(*v)
            },
            Expr::Float { c, ty, .. } => {
                if let Some(t) = target {
                    self.emit(Inst {
                        dest: Some(t.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: Operand::Float(*c, ty.clone()),
                            r: Operand::Float(crate::ast::FloatConst::zero(ty), ty.clone()),
                        },
                        span: t.span.clone(),
                    });
                    self.define(t.clone());
                    return Operand::Var(t);
                }
                Operand::Float(*c, ty.clone())
            },
            // 本地 IR 的 `Operand::Str` 带元素类型（数组下标步长靠它），`string_elem_ty`
            // 同时认 C 前端的 `char[N]` 与 C++ native 的 `T*`；上游一元组形状不适用。
            Expr::String { data, ty, .. } => Operand::Str(data.clone(), string_elem_ty(ty)),
            Expr::Char { v, ty, .. } => {
                // 上游：字符常量落无类型的 `Operand::Int`，但 L'…' / u8'…' 的
                // 原始类型不同，一并记进 `const_int_ty` 表（该 API 本地 `ssa::ir` 已有）。
                self.func.note_const_int_ty(*v, ty);
                Operand::Int(*v)
            },
            Expr::Ident { name, span, ty } => {
                // 必须用内存表示的本函数局部 (被取址的标量): 一律从内存读, 不看
                // SSA 版本 —— 版本可能被指针间接改写过, 也可能根本不存在
                // (`int acc; int *p = &acc; *p = 1; return acc;`)。
                if self.is_mem_only_object(&name.name, ty) {
                    let is_volatile = self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false);
                    return self.load_named(&name.name, ty, span, is_volatile);
                }
                if let Some(v) = self.lookup(&name.name) {
                    // volatile 局部变量: 必须从内存加载, 不能复用 SSA 值
                    let is_volatile = self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false);
                    if is_volatile {
                        // 标量类型 volatile 局部变量: 从栈内存加载, 不走 SSA 版本
                        // 复合类型 (数组/结构体/联合体) 直接返回 SSA 变量:
                        // 它们的子访问 (IndexLoad/MemberLoad) 已带 is_volatile 标志
                        match ty {
                            Type::Array(_, _)
                            | Type::Struct(_, _, _, _, _)
                            | Type::Union(_, _, _, _, _) => {
                                return Operand::Var(v);
                            },
                            _ => {},
                        }
                        let addr = self.fresh(
                            "vaddr",
                            Type::Ptr(TyBox::new(QualType::new(ty.clone()))),
                            span,
                        );
                        self.emit(Inst {
                            dest: Some(addr.clone()),
                            kind: InstKind::AddrOf {
                                base: name.name.to_string(),
                            },
                            span: span.clone(),
                        });
                        self.define(addr.clone());
                        let dest = target.unwrap_or_else(|| self.fresh("vload", ty.clone(), span));
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::Load {
                                e: Operand::Var(addr),
                                ty: ty.clone(),
                                is_volatile: true,
                            },
                            span: span.clone(),
                        });
                        self.define(dest.clone());
                        return Operand::Var(dest);
                    }
                    return Operand::Var(v);
                }
                // 全局变量 -> SymAddr 占位
                if let Some(g) = self.func.globals.get(name.name.as_str()) {
                    return Operand::SymAddr(name.name.to_string(), g.ty.clone());
                }
                // 未在本函数登记的名字 = 文件作用域对象 (全局变量 / 函数 / 数组)。
                // 携带类型必须用**前端已算出的 `ty`**, 不能无条件写 `Ptr(void)`:
                // 重建后这就是 `Expr::Ident{name, ty}`, 后端靠该类型区分
                // 「函数名作右值 ⇒ 取符号地址 (`lea add(%rip)`)」与「普通对象 ⇒ 读内存」;
                // 写成 `Ptr(void)` 会让函数名走进「未声明变量」回退路径, 变成读一个
                // **从未被写的栈槽** (实测 `int (*g)(int,int) = add;` 在 -O2 下 SEGV)。
                Operand::SymAddr(name.name.to_string(), ty.clone())
            },
            Expr::Binop { op, l, r, span, ty } => {
                let lo = self.lower_expr(l);
                let result_ty = if matches!(op, BinOp::Add | BinOp::Sub) {
                    let lt = l.ty();
                    let rt = r.ty();
                    let lt_int = lt.is_int() || matches!(lt, Type::Enum(..));
                    let rt_int = rt.is_int() || matches!(rt, Type::Enum(..));
                    match (&lt, &rt) {
                        (Type::Array(elem, _), _) if rt_int => Type::Ptr(elem.clone()),
                        (_, Type::Array(elem, _)) if *op == BinOp::Add && lt_int => {
                            Type::Ptr(elem.clone())
                        },
                        _ => ty.clone(),
                    }
                } else {
                    ty.clone()
                };
                // 短路重试档：直接为 `&&`/`||` 造「前提块 + 右操作数块 + 汇合块」。
                // 这是 P0 的本体；只有在严格通道第一次因右操作数副作用/可陷获而
                // bail 后才会进入（`Builder::if_cond_cfg`）。
                if matches!(op, BinOp::AndAnd | BinOp::OrOr)
                    && self.if_cond_cfg
                    && !self.analysis_only
                    && !self.expr_is_pure_for_cfg(r)
                {
                    if let Some(tgt) = target.as_ref() {
                        if let Some(res) = self.lower_short_circuit_cfg_into_target(
                            *op,
                            lo.clone(),
                            r,
                            ty,
                            span,
                            tgt,
                        ) {
                            return res;
                        }
                    }
                    return self.lower_short_circuit_cfg(*op, lo, r, ty, span);
                }
                // `&&` / `||` 的右操作数只在左操作数短路时才该求值, 但 SSA 通道不为
                // 短路求值造块: 整棵条件是一棵交给重建的表达式树, 于是右操作数会被
                // **急切求值**成块里的独立指令 —— 与三元 `Cond` 降级出的 `Select`
                // 同一病灶 (判据与理由见 `emitted_is_pure`)。
                // 实测 sqlite `walIndexPage` 的
                // `pWal->nWiData<=iPage || (*ppPage = pWal->apWiData[iPage])==0`:
                // -O2 下即使 `nWiData<=iPage` 已短路, apWiData==NULL 的右操作数照样
                // 求值, `mov (%rax),%rax` 打空段错误 (-O0/-O1 与 gcc 均正常)。
                // 判据同样保守: 右操作数降级出「不纯或可陷获」的指令 (store / load /
                // 调用 / 除法) ⇒ 整函数退出 SSA 往返, 留在有真短路的 AST 通道。
                //
                // 纯度必须**跨块**看 (实测 Lua `luaP_isIT`): `assert(c)` 这类
                // 「条件失败才调用」的表达式, 调用指令落在失败分支那个块里, 当前块
                // 只剩纯的比较 —— 只看当前块会判成「纯」⇒ 短路丢失 ⇒ `lua_assert`
                // 对 mode≠iABC 的合法指令也触发 (见 [`Builder::emitted_since_is_pure`]).
                let short_circuit_rhs = matches!(op, BinOp::AndAnd | BinOp::OrOr);
                let rhs_marks = short_circuit_rhs.then(|| self.inst_marks());
                let ro = self.lower_expr(r);
                if short_circuit_rhs
                    && !self.emitted_since_is_pure(rhs_marks.as_ref().unwrap())
                    && !self.analysis_only
                {
                    self.bail_cond = true;
                    self.unsupported("&& / || 右操作数带副作用或可陷获（急切求值改变语义）");
                    return Operand::Int(0);
                }
                let bf_width = if self.mir_mode {
                    mir_bitfield_result_width(*op, l, r)
                } else {
                    None
                };
                let dest = if let Some(width) = bf_width {
                    let raw = self.fresh("binraw", ty.clone(), span);
                    let is_cmp_raw = matches!(op, BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge);
                    let (lt, rt) = (l.ty(), r.ty());
                    if is_cmp_raw || (lt.is_int() && rt.is_int()) {
                        self.func.note_bin_operand_tys_var(&raw, &lt, &rt);
                    }
                    self.emit(Inst {
                        dest: Some(raw.clone()),
                        kind: InstKind::Bin {
                            op: *op,
                            l: lo.clone(),
                            r: ro.clone(),
                        },
                        span: span.clone(),
                    });
                    self.define(raw.clone());
                    let out = target.unwrap_or_else(|| self.fresh("bfmask", ty.clone(), span));
                    let mask = (1u64 << width) - 1;
                    self.emit(Inst {
                        dest: Some(out.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::And,
                            l: Operand::Var(raw),
                            r: Operand::IntTy(mask as i128, ty.clone()),
                        },
                        span: span.clone(),
                    });
                    self.define(out.clone());
                    out
                } else {
                    target.unwrap_or_else(|| self.fresh("bin", result_ty, span))
                };
                // 操作数的 AST 类型只能在这里记下：`Operand::Int` 不带类型，SCCP/拷贝
                // 传播会把 `Var(y.1: UInt)` 换成 `Int(1)`，`Expr::Cast{u64, 常量}` 也会
                // 被折叠成裸 `Operand::Int` —— 字面量的**符号性与宽度**就在这一步
                // 消失（两族实测见 `Function::bin_operand_tys`：无符号比较拿到有符号
                // 条件码，以及内核 `put_dec_full8` 的 `(r * (u64)0x28f5c29) >> 32` 被编成
                // `imul; mov %eax,%eax; shr $32` 恒得 0）。
                // 比较那一支保持旧口径（浮点比较的整型字面量也要被刷成操作数自己的
                // 类型，今天就是那样工作的）；其余运算只在**两边都是整数**时记账，
                // 指针算术里的 `1` 不该被刷成指针型。
                if bf_width.is_none() {
                    let is_cmp = matches!(op, BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge);
                    let (lt, rt) = (l.ty(), r.ty());
                    if is_cmp || (lt.is_int() && rt.is_int()) {
                        self.func.note_bin_operand_tys_var(&dest, &lt, &rt);
                    }
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::Bin {
                            op: *op,
                            l: lo,
                            r: ro,
                        },
                        span: span.clone(),
                    });
                    self.define(dest.clone());
                }
                Operand::Var(dest)
            },
            Expr::Unary {
                op,
                e: inner,
                span,
                ty,
            } => {
                let o = self.lower_expr(inner);
                let dest = target.unwrap_or_else(|| self.fresh("un", ty.clone(), span));
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Un { op: *op, e: o },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Assign {
                op: _,
                l,
                r,
                span,
                ty,
            } => {
                // 对简单标识符赋值: 直接将 rhs 写入目标变量,
                // 避免 lower_lvalue 产生多余的 copy 指令导致 SSA 重复定义。
                // 注: 复合赋值 (+= 等) 已在 parser 中展开为 a = a op rhs。
                if let Expr::Ident {
                    name, ty: var_ty, ..
                } = l.as_ref()
                {
                    // 不是本函数的局部/参数 ⇒ 文件作用域对象。必须先于下面所有
                    // `next_version` 分支拦下: 给全局开版本 = 在重建阶段凭空造一条
                    // 遮蔽它的本地声明 (根因见 `is_local_object`)。
                    if !self.is_local_object(&name.name) {
                        let ro = self.lower_expr(r);
                        let is_volatile = self.is_volatile_object_name(&name.name);
                        return self.store_to_named_object(
                            &name.name,
                            var_ty,
                            ro,
                            span,
                            is_volatile,
                        );
                    }
                    // 被取址的标量局部: 写必须落到内存, 否则指针读不到它。
                    if self.is_mem_only_object(&name.name, var_ty) {
                        let ro = self.lower_expr(r);
                        let is_volatile = self
                            .func
                            .local_quals
                            .get(name.name.as_str())
                            .map(|q| q.is_volatile())
                            .unwrap_or(false);
                        return self.store_to_named_object(
                            &name.name,
                            var_ty,
                            ro,
                            span,
                            is_volatile,
                        );
                    }
                    let is_volatile = self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false);
                    if is_volatile {
                        // 标量类型 volatile 局部变量: 强制走 Store 路径, 不直接 SSA define
                        // 复合类型 (数组/结构体/联合体) 走正常 SSA 路径:
                        // 它们的子访问 (IndexStore/MemberStore) 已带 is_volatile 标志
                        let is_scalar = !matches!(
                            var_ty,
                            Type::Array(_, _)
                                | Type::Struct(_, _, _, _, _)
                                | Type::Union(_, _, _, _, _)
                                | Type::Vector(_, _)
                        );
                        if is_scalar {
                            let ro = self.lower_expr(r);
                            let addr = self.fresh(
                                "vaddr",
                                Type::Ptr(TyBox::new(QualType::new(var_ty.clone()))),
                                span,
                            );
                            self.emit(Inst {
                                dest: Some(addr.clone()),
                                kind: InstKind::AddrOf {
                                    base: name.name.to_string(),
                                },
                                span: span.clone(),
                            });
                            self.define(addr.clone());
                            self.emit(Inst {
                                dest: None,
                                kind: InstKind::Store {
                                    e: Operand::Var(addr),
                                    src: ro,
                                    is_volatile: true,
                                },
                                span: span.clone(),
                            });
                            // 仍然创建一个新版本供后续引用
                            let nv = SsaVar {
                                base: name.name.to_string(),
                                version: self.next_version(&name.name),
                                ty: var_ty.clone(),
                                span: span.clone(),
                            };
                            self.define(nv.clone());
                            return Operand::Var(nv);
                        }
                    }
                    let new_v = SsaVar {
                        base: name.name.to_string(),
                        version: self.next_version(&name.name),
                        ty: var_ty.clone(),
                        span: span.clone(),
                    };
                    self.lower_expr_into(r, new_v.clone());
                    self.define(new_v.clone());
                    return Operand::Var(new_v);
                }
                // 复合赋值 `LV op= R`：parser 把它展开成 `Assign{l: LV, r: Binop{op, LV 拷贝, R}}`
                // ——`BinOp` 里没有 `Set` 变体，所以「是不是复合赋值」只能靠「r 的某一半边
                // 与 l 结构相同」判（判据与 codegen 共用 `crate::semantics` 那一份实现）。
                // 旧路径把整棵 `r` 降下来再写 `l`，等于把 LV 求值**两遍**：无副作用时两个
                // 地址碰巧相同，有副作用时（`a[i++] += 5`、`*--p += 1`）它们不同 ⇒ 写错位置；
                // 而赋值结果那个临时值在新版本里连定义都没有 —— 实测 -O2 下
                // `int r = a[i] += 7;` 的 `r` 是未初始化垃圾（gcc 给 7）。
                // 正确做法与自增自减共用一条机器：地址只求一次的读—改—写。
                if let Expr::Binop {
                    op: bop,
                    l: bl,
                    r: br,
                    ty: bty,
                    ..
                } = r.as_ref()
                {
                    let rhs_e: Option<&Expr> = if crate::semantics::exprs_structurally_equal(l, bl)
                    {
                        Some(br.as_ref())
                    } else if crate::semantics::exprs_structurally_equal(l, br)
                        && crate::semantics::reversed_compound_equivalent(*bop, &l.ty())
                    {
                        // parser 对可交换运算符会把操作数交换位置（read 在右）。
                        // 「read 在右」只在**可交换**算子上才是复合赋值：用户手写的
                        // `x = 5 - x` 是反向表达式，读—改—写一律算成 `old - 5`
                        // 就是错值（判据见 `semantics::reversed_compound_equivalent`）。
                        Some(bl.as_ref())
                    } else {
                        None
                    };
                    if let Some(rhs_e) = rhs_e {
                        // 只对**标量整数/指针**左值走读—改—写。其余形态（聚合、浮点、
                        // C++ 流对象当左值用等）留在旧路径上：那些形状下旧路径本来就
                        // 产生正确的类型组合，而本函数造的 Bin 拿不出它们的类型
                        // （实测把 `std::clog << ws` 编成“floating-point Shl”直接报错）。
                        if Self::is_scalar_int_or_ptr(&l.ty()) {
                            let rhs_op = self.lower_expr(rhs_e);
                            return match self.lower_mem_rmw(l, *bop, rhs_op, Some(bty), span) {
                                Some((_old, new)) => new,
                                None => {
                                    // 地址给不出来（位域、聚合元素等）：整函数退 SSA。
                                    // 不能退回旧路径 —— 那条路径就是这次的错值本身。
                                    self.unsupported("复合赋值的左值形态给不出地址（读—改—写）");
                                    Operand::Int(0)
                                },
                            };
                        }
                    }
                }
                let ro = self.lower_expr(r);
                if self.mir_mode {
                    if let Expr::Real { e, ty: part_ty, .. } | Expr::Imag { e, ty: part_ty, .. } =
                        l.as_ref()
                    {
                        let field = if matches!(l.as_ref(), Expr::Real { .. }) {
                            "__real__"
                        } else {
                            "__imag__"
                        };
                        let base_ty = e.ty();
                        let addr = self.lower_lvalue_addr(e, span);
                        let ptr_ty = Type::Ptr(TyBox::new(QualType::new(base_ty.clone())));
                        self.emit(Inst {
                            dest: None,
                            kind: InstKind::MemberStore {
                                obj: addr.clone(),
                                obj_ty: ptr_ty.clone(),
                                field: field.to_string(),
                                src: ro,
                                ty: part_ty.clone(),
                                is_volatile: false,
                                is_arrow: true,
                            },
                            span: span.clone(),
                        });
                        let dest = self.fresh("cxpart", part_ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::MemberLoad {
                                obj: addr,
                                obj_ty: ptr_ty,
                                field: field.to_string(),
                                ty: part_ty.clone(),
                                is_volatile: false,
                                is_arrow: true,
                            },
                            span: span.clone(),
                        });
                        self.define(dest.clone());
                        return Operand::Var(dest);
                    }
                }
                if let Some(dest_var) = lower_lvalue(l, &BinOp::Add, ro.clone(), span, ty, self) {
                    return Operand::Var(dest_var);
                }
                // 左值形态不被 `lower_lvalue` 认识（`__real__ z = r` 这种复数字段就在这里）。
                // 旧行为是什么也不发、只把 RHS 当表达式值返回 ⇒ **这次写静默消失**：
                // `double _Complex z; __real__ z = r; __imag__ z = i; return z;` 过 SSA 后
                // 整个函数只剩 `return z`（实测：两条 Store 根本不在 IR 里），-O2 因此
                // 返回未初始化数据。不能只做不写：跟「不可降级表达式」同一处理，
                // 整个函数放弃 SSA 化，留在能正确处理的 AST 通道上。
                self.unsupported("赋值左值形态无法降级（写会被丢弃）");
                ro
            },
            Expr::Cast { ty, e: inner, span } => {
                let o = self.lower_expr(inner);
                // 预派发的 `target` 只有在类型跟这条 Cast 的结果类型相同时才能直接当
                // dest。否则中间那一层类型会被丢掉：`long a = (unsigned short)-1;` 走的是
                // `lower_expr_into(rhs, a.1)`（`a.1` 的类型是 long），于是 dest 成了 long，
                // `(unsigned short)` 的宽度与符号在 IR 里消失 —— 实测 -O2 下 SCCP 把常量
                // 折成 -1，而 gcc 是 65535。改成两步：先按表达式自己的类型算出结果，
                // 再显式转成目标类型，两层转换都留在 IR 里。
                let outer: Option<SsaVar> = target.as_ref().filter(|t| &t.ty != ty).cloned();
                let dest: SsaVar = match (&target, &outer) {
                    (Some(t), None) => t.clone(),
                    _ => self.fresh("cast", ty.clone(), span),
                };
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Cast {
                        ty: ty.clone(),
                        e: o,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                let value = Operand::Var(dest);
                match outer {
                    Some(t) => {
                        self.emit(Inst {
                            dest: Some(t.clone()),
                            kind: InstKind::Cast {
                                ty: t.ty.clone(),
                                e: value,
                            },
                            span: span.clone(),
                        });
                        self.define(t.clone());
                        Operand::Var(t)
                    },
                    None => value,
                }
            },
            Expr::Cond {
                cond,
                then_,
                else_,
                span,
                ty,
            } => {
                // 短路重试档：三元也走显式二分支 + 汇合 phi，避免 `Select` 两侧都执行。
                // 三支都纯且不陷获时仍走普通 `Select`：盲目把每个三元/短路都降成
                // `__dcc_sc` + 分支会在严格 VdbeExec 里凭空造出上百个结果局部与
                // setcc/movzx（`if_cond_cfg` 只该救「急切求值会改变语义」的形态）。
                // 条件本身无论走不走 CFG 都先求值；只有两臂含内存读/副作用/可陷获
                // 时才必须用显式分支保护（Select 会两边都算）。
                let result_ty = match ty {
                    Type::Array(elem, _) => Type::Ptr(elem.clone()),
                    Type::Func(..) => Type::Ptr(TyBox::new(QualType::new(ty.clone()))),
                    other => other.clone(),
                };
                let arms_pure =
                    self.expr_is_pure_for_cfg(then_) && self.expr_is_pure_for_cfg(else_);
                if self.if_cond_cfg && !self.analysis_only && !arms_pure {
                    if let Some(tgt) = target.as_ref() {
                        if let Some(res) = self.lower_cond_cfg_into_target(cond, then_, else_, tgt)
                        {
                            return res;
                        }
                    }
                    return self.lower_cond_cfg(cond, then_, else_, &result_ty, span);
                }
                let co = self.lower_expr(cond);
                // `InstKind::Select` 是「两个分支都算完再选」，所以它只在两个分支
                // 都**纯且不陷获**时才等价。旧实现无条件用它，于是
                // `x < y ? x++ : y++` 两边自增都执行（实测 -O2 直接 abort）。
                //
                // 纯度判定必须**跨块**（理由同 [`Builder::emitted_since_is_pure`]）：
                // 分支里的 `assert(c)` 把调用放在失败分支那个块，只看当前块会判成
                // 「纯」⇒ `Select` 把断言急切求值 ⇒ 对不满足前提的**合法**输入也
                // 触发断言（实测 Lua `ltable.c` 的 `keyinarray`：
                // `(ttisinteger(key)) ? ikeyinarray(t, ivalue(key)) : 0` 里
                // `ivalue(key)` 的 `lua_assert` 被提前求值，字符串键也触发断言）。
                let marks_then = self.inst_marks();
                let t = self.lower_expr(then_);
                let then_ok = self.emitted_since_is_pure(&marks_then);
                let marks_else = self.inst_marks();
                let f = self.lower_expr(else_);
                let else_ok = self.emitted_since_is_pure(&marks_else);
                if !(then_ok && else_ok) && !self.analysis_only {
                    // 不静默错下去：整个函数放弃 SSA 化，留在 AST 通道（那里是真分支）。
                    self.bail_cond = true;
                    self.unsupported("三元分支带副作用或可陷获（Select 会两侧都执行）");
                    return Operand::Int(0);
                }
                let dest = self.fresh("sel", result_ty, span);
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Select {
                        cond: co,
                        then_: t,
                        else_: f,
                    },
                    span: span.clone(),
                });
                Operand::Var(dest)
            },
            Expr::Comma { l, r, span, ty } => {
                let _ = span;
                let _ = ty;
                // 逗号表达式的左操作数只为副作用存在，但**必须照常降级**：旧实现直接
                // 把它丢掉，于是 `x = (f(), 1)` 里的调用在产物里消失（静默误编译）。
                self.lower_expr(l);
                self.lower_expr(r)
            },
            Expr::Call {
                callee,
                args,
                span,
                ty,
            } => {
                let callee_o = self.lower_expr(callee);
                let arg_ops: Vec<Operand> = args.iter().map(|a| self.lower_expr(a)).collect();
                let ret_ty = ty.clone();
                let dest = if matches!(ret_ty, Type::Void) {
                    None
                } else {
                    Some(target.unwrap_or_else(|| self.fresh("call", ret_ty.clone(), span)))
                };
                // 实参的 AST 类型只能在这里记（`Operand::Int` 不带类型）：裸字面量重建回
                // AST 时只能按量级阶梯猜，而按实参类型定语义的内建（`__builtin_clzll` 的
                // 宽度等）问的正是它。只记类型会被重建改写的槽位（判据见
                // `Function::call_arg_tys`）：
                //   * 裸 `Expr::Int` 且阶梯猜出的类型 ≠ AST 真类型；
                //   * 整型 `Expr::Cast` —— SCCP 的 `inst_constant` 把 `Cast` 直接折成
                //     无类型的 `Operand::Int`，窄化 cast 的目标类型（`(unsigned char)0`）
                //     就只剩阶梯给的 `int`。`__builtin_*_overflow_p` 的第三个参数正是
                //     按类型定语义：实测 -O2 把 uchar 目标当 int，300 被判成放得下。
                if let Some(ref d) = dest {
                    let arg_tys: Vec<Type> = args.iter().map(|a| a.ty()).collect();
                    let guessed_wrong = args.iter().zip(arg_tys.iter()).any(|(a, t)| match a {
                        Expr::Int { v, .. } => crate::ssa::expr_rebuild::int_const_ty(*v) != *t,
                        Expr::Cast { ty, .. } => ty.is_int(),
                        _ => false,
                    });
                    let has_wide_int = arg_tys
                        .iter()
                        .any(|t| matches!(t, Type::Int128 | Type::UInt128));
                    if guessed_wrong || has_wide_int {
                        self.func.note_call_arg_tys(d, &arg_tys);
                    }
                }
                self.emit(Inst {
                    dest: dest.clone(),
                    kind: InstKind::Call {
                        callee: callee_o,
                        args: arg_ops,
                        ret_ty: ret_ty.clone(),
                    },
                    span: span.clone(),
                });
                if let Some(ref d) = dest {
                    self.define(d.clone());
                }
                match dest {
                    Some(v) => Operand::Var(v),
                    None => Operand::Int(0),
                }
            },
            Expr::Index { arr, idx, span, ty } => {
                // `arr` 是**数组类型**时需要「数组 → 首元素指针」的衰减，而基址可以是
                // 子对象地址（`z->data` 的基址 = 对象地址 + 字段偏移）。这件事过去在 IR
                // 里无表示，只能整函数退 SSA；现在由 `InstKind::MemberAddr`
                // 与 `Expr::Member`/`Expr::Deref` 的数组分支直接给出基址，下面
                // `lower_expr(arr)` 拿到的就是那个地址，不再需要特殊判据：成员基址
                // （`z->data[i]`）由 `InstKind::MemberAddr` 表达，解引用基址
                // （`(*pa)[i]`）由 `Expr::Deref` 的数组分支表达。
                //
                // 曾以为「解引用基址表达不了」并加了退路，那是误归因：当时发成
                // `lea -88(%r13)`（拿「存放指针的栈槽地址」当指针值）的真因是形参
                // `int (*pa)[3]` 被解析成 Array(Ptr(Int),3) 而非 Ptr(Array(Int,3))，
                // 基址类型错则地址计算必然错。声明符修正后实测逐档与 gcc 一致，
                // 退路已撤（否则就是拿 SSA 覆盖面换一个已经不存在的洞）。
                // 结果类型是**数组**时，C 语义里这个表达式就是首元素/整行的地址
                // （数组值在求值语境必然衰减），不存在「读出数组再拷贝」这回事。
                // 过去发 `IndexLoad` 会把它当值载入成帧临时，内联成功时恰好只剩
                // 地址；一旦内联被判不安全（如窗口里有 UBSAN store），重建就发出
                // 「`t = x[k]` 数组整块拷贝」，再把**副本地址**传给形参 ⇒
                // `execute/20080424-1.c` 在 -O3 与全局数组比指针恒不相等而 abort。
                // 发 `IndexAddr` 后重建出来是 `&x[k]`，与源码语义一致。
                if let Type::Array(elem_qt, _) = ty {
                    let base = self.lower_lvalue_base_addr(arr);
                    let i = self.lower_expr(idx);
                    let ptr_ty = Type::Ptr(elem_qt.clone());
                    let dest = target.unwrap_or_else(|| self.fresh("idxaddr", ptr_ty, span));
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::IndexAddr {
                            arr: base,
                            idx: i,
                            ty: ty.clone(),
                        },
                        span: span.clone(),
                    });
                    self.define(dest.clone());
                    return Operand::Var(dest);
                }
                let a = self.lower_expr(arr);
                let i = self.lower_expr(idx);
                let dest = target.unwrap_or_else(|| self.fresh("idx", ty.clone(), span));
                // 数组元素访问的 volatile: 取 arr 类型 (Array(Ptr(QT))) 中 QT 的 volatile.
                let is_volatile = crate::ast::type_has_volatile(&arr.ty())
                    || matches!(arr.as_ref(), Expr::Ident { name, .. }
                        if self.is_volatile_object_name(&name.name));
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::IndexLoad {
                        arr: a,
                        idx: i,
                        ty: ty.clone(),
                        is_volatile,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Member {
                expr,
                field,
                span,
                ty,
                is_arrow,
            } => {
                let obj_ty = expr.ty();
                // 成员寻址用 dot 还是箭头跟着**基址操作数怎么物化**走（判据与实测见
                // `member_base_is_ptr_operand`：下标基址与数组成员基址交回的是指针值，
                // 按 dot 重建就把读写搬进帧临时；具名数组对象交回的是对象本身）。
                let base_is_ptr = Self::member_base_is_ptr_operand(expr.as_ref(), &obj_ty);
                let obj = if base_is_ptr {
                    self.lower_lvalue_base_addr(expr)
                } else {
                    self.lower_expr(expr)
                };
                let pointee = match &obj_ty {
                    Type::Array(elem, _) => elem.base.clone(),
                    other => other.clone(),
                };
                let (member_obj_ty, member_is_arrow) = if base_is_ptr {
                    (Type::Ptr(TyBox::new(QualType::new(pointee))), true)
                } else {
                    (obj_ty.clone(), *is_arrow)
                };
                // 数组类型表达式的**值就是它的地址**（C 的衰减规则）。`z->data[i]`、
                // `f->data[1] = 7`、`&z->data`、把 `z->data` 当指针传参 —— 四处要的都是
                // 「对象地址 + 字段偏移」，因此这里必须发 `MemberAddr`，而不是走下面
                // 那条把字段当**值**读的路径：后者对柔性数组/零长数组/VLA 成员拿到的是
                // 字段内容而非基址，实测 -O2 读出栈垃圾而 -O0 对（静默误编译）。
                //
                // 只改数组类型成员：标量/结构体成员的既有路径不动，否则就是拿覆盖面
                // 换一个不存在的洞。
                if let Type::Array(elem_qt, _) = ty {
                    let ptr_ty = Type::Ptr(elem_qt.clone());
                    let dest = target.unwrap_or_else(|| self.fresh("subaddr", ptr_ty, span));
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::MemberAddr {
                            obj,
                            obj_ty: member_obj_ty,
                            field: field.name.to_string(),
                            ty: ty.clone(),
                            is_arrow: member_is_arrow,
                        },
                        span: span.clone(),
                    });
                    self.define(dest.clone());
                    return Operand::Var(dest);
                }
                let dest = target.unwrap_or_else(|| self.fresh("mem", ty.clone(), span));
                // 箭头访问 `p->fld`：`p` 本身就是结构体基址指针，直接把指针值作为
                // `MemberLoad` 的 `obj` 并保留 `is_arrow`，让 codegen 在指针值上加字段偏移
                // 并按字段宽度加载。以前这里前置一条 `Load { e: p, ty: fld_ty }`，把 `p`
                // 指向的内存按**字段类型**读成了一个值再当基址用 —— 实际读的是
                // `*(fld_ty*)p`（offset 0 的 zDbSName）而不是 `p->fld`，实测
                // `pX = pDb->pBt` 被编成 `movslq (%pDb),%rax`，sqlite3BtreeCursor 收到
                // 垃圾指针而段错误。
                // 结构体字段访问: 若对象本身带 volatile, 则访问沿用.
                let obj_is_volatile = crate::ast::type_has_volatile(&obj_ty)
                    || match expr.as_ref() {
                        Expr::Ident { name, .. } => self.is_volatile_object_name(&name.name),
                        Expr::Deref { e, .. } => {
                            matches!(e.ty(), Type::Ptr(qt) if qt.is_volatile())
                        },
                        _ => false,
                    };
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::MemberLoad {
                        obj,
                        obj_ty: member_obj_ty,
                        field: field.name.to_string(),
                        ty: ty.clone(),
                        is_volatile: obj_is_volatile,
                        is_arrow: member_is_arrow,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::Deref { e, span, ty } => {
                // 与 `Expr::Member` 的数组分支同一条 C 衰减规则：`(*pa)[i]` 里 `*pa`
                // 是数组类型，它的值就是基址 = `pa` 所含的**指针值**，不该再发一次
                // `Load` 把整个数组当值读进临时帧。
                //
                // 本轮第一次试这条时它发成了 `lea 存放指针的栈槽`（把指针变量当左值
                // 基址），我当时的结论是「IR 表达不了」并加了退路。那个结论错了：
                // 真因是形参声明符 `int (*pa)[3]` 被建成了 Array(Ptr(Int),3) 而不是
                // Ptr(Array(Int,3))（sizeof 返 24 而非 8），基址类型错则地址计算必然错。
                // 解析器修好后此处实测与 gcc 逐档一致，所
                // 以这里不需要退路。（判据本身见 git 历史里那次误归因，教训记在文档。）
                if matches!(ty, Type::Array(_, _)) {
                    return self.lower_expr(e);
                }
                if let Some((ident, var_ty, deref_ty)) = crate::semantics::scalar_alias_deref(e, ty)
                {
                    let ident_expr = Self::alias_ident_expr(&ident, &var_ty, span);
                    let cast_expr = Expr::Cast {
                        ty: deref_ty,
                        e: Box::new(ident_expr),
                        span: span.clone(),
                    };
                    return self.lower_expr_inner(&cast_expr, target);
                }
                let o = self.lower_expr(e);
                let dest = target.unwrap_or_else(|| self.fresh("deref", ty.clone(), span));
                // volatile 检测: `e` 的类型若是 Ptr(QT) 且 QT.quals 含 volatile.
                let is_volatile = match &e.ty() {
                    Type::Ptr(qt) => qt.is_volatile(),
                    _ => false,
                };
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Load {
                        e: o,
                        ty: ty.clone(),
                        is_volatile,
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::AddrOf { e, span, ty } => {
                // `&*p` 就是 `p`（C11 6.5.3.2p3：`&` 与 `*` 互逆，且都对操作数**不求值**）。
                // 内核的锁/引用计数原语展开后大量出现这个形态：`clear_bit_unlock` 一族给出
                // `*&__inl_$inode->i_opflags`，`get_cred`/`put_cred` 给出 `*&<expr>->cred`。
                // 以前它们落在下面的兜底里，整个函数退 AST（实测 `fs/open.c` 一次挡住
                // chmod_common/break_lease/override_creds/revert_creds/generic_file_open/
                // vfs_truncate 七个函数）。直接透传内层指针值与 C 语义逐字一致。
                if let Expr::Deref { e: inner, .. } = e.as_ref() {
                    return self.lower_expr(inner);
                }
                if let Expr::Ident { name, .. } = e.as_ref() {
                    // `&ident` 的 dest 类型必须带出**指真类型**。旧实现恒 `Ptr(void)`
                    // (只给函数指针开了口子), 把「`base` 到底是什么类型」这一件信息抹掉。
                    // 除了函数名作右值那种情形, 还有一个更常见的后果：**指针算术丢缩放**。
                    // 实测 `unsigned long x; return &x + 1;` 在 -O2 下：`_taddr_1` 的类型是
                    // `Ptr(void)`，`_tbin_2 = Add` 的左操作数 `l.ty()` 于是不是 Ptr(ULong)，
                    // codegen 的 `ptr ± n 步进 sizeof(*ptr)` 只看见 `Ptr(void)`（步长 1）——
                    // 返回 `&x + 1` 字节而不是 `&x + 8`（torture `920922-1.c` 即此形，
                    // `f(&x) != &x + 0x81`）。重建端本来就以 dest 类型为唯一真源
                    // （[`expr_rebuild::addr_of_ty`]/[`addr_of_pointee_ty`]），所以这里
                    // 原样带出 `AddrOf` 节点自己的 `Ptr(pointee)` 就是对的。
                    let addr_ty = match ty {
                        Type::Ptr(_) => ty.clone(),
                        _ => Type::Ptr(TyBox::new(QualType::new(Type::Void))),
                    };
                    let dest = target.unwrap_or_else(|| self.fresh("addr", addr_ty, span));
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::AddrOf {
                            base: name.name.to_string(),
                        },
                        span: span.clone(),
                    });
                    self.define(dest.clone());
                    return Operand::Var(dest);
                }
                // `&s.f` / `&p->fld`：子对象地址。以前这里直接 `unsupported`，
                // 而 `MemberAddr` 就是为它加的（偏移由 codegen 的地址形态给）。
                if let Expr::Member {
                    expr,
                    field,
                    span: m_sp,
                    ty: f_ty,
                    is_arrow,
                } = e.as_ref()
                {
                    // `&expr.fld`：`expr` 必须是左值基址（对象地址），而不是右值。
                    // 若 `expr` 是 `Index{aDb[i]}` 这类计算下标，走 `lower_expr` 会把
                    // 元素结构体按值拷贝到栈临时，随后 `MemberAddr` 对栈副本取字段
                    // 地址，写到栈槽而非堆上目标对象 —— 实测 sqlite3BtreeOpen 的
                    // 第 4 参 `&db->aDb[0].pBt` 被写成栈临时，堆上 pBt 仍是垃圾值，
                    // 后续 `sqlite3VdbeExec` 读 pBt 读到野指针而段错误。
                    //
                    // 归一化（dot/箭头、指针基址 vs 对象基址）与读侧共用 `lower_member_addr`，
                    // 基址一律经 `lower_lvalue_base_addr` 取**地址**（`IndexAddr`/`MemberAddr`），
                    // 判据见 `member_base_is_ptr_operand`。
                    return self.lower_member_addr(expr, field, m_sp, f_ty, *is_arrow, target);
                }
                // `&a[i]` / `(*p)[i]` / `s.f[i]` / `&m[i][j]` / `&m[i][j][k]`：下标的
                // **左值地址**，由 `InstKind::IndexAddr` 表达。基址走 `lower_lvalue_base_addr`：
                //   * 具名数组 / 指针 / 数组成员 / 解引用基址 —— 既有衰减分支本就给出地址，
                //     与 `lower_expr` 同义；
                //   * **计算出来的数组行**（内层下标 `m[i]`，其类型仍是数组）—— 递归再发一条
                //     `IndexAddr`，那一层的元素类型取内层下标的**结果类型**（这里是行数组类型），
                //     于是行步长由 codegen 的 `AddrOf(Index)` 用 `sizeof(row)` 算，SSA 层不碰
                //     任何布局算术（单一真源）。
                //
                // 每层 `IndexAddr` 都重建为 `&<base>[idx]`。作为下一层基址的地址类临时值
                // **不会被内联**（见 `plan_inlined_temps` 的 addr-slot 守卫），所以重建出的
                // AST 始终是 `&<rowvar>[j]`（codegen 走「载入指针值再偏移」分支），而不是历史
                // 上那条把内层行地址内联成 `&(&m[i])[j]` 嵌套取址、从错值恶化成段错误的失败路径。
                if let Expr::Index {
                    arr,
                    idx,
                    span: isp,
                    ty: elem_ty,
                } = e.as_ref()
                {
                    let a = self.lower_lvalue_base_addr(arr);
                    let i = self.lower_expr(idx);
                    let ptr_ty = Type::Ptr(TyBox::new(QualType::new(elem_ty.clone())));
                    let dest = target.unwrap_or_else(|| self.fresh("idxaddr", ptr_ty, isp));
                    self.emit(Inst {
                        dest: Some(dest.clone()),
                        kind: InstKind::IndexAddr {
                            arr: a,
                            idx: i,
                            ty: elem_ty.clone(),
                        },
                        span: isp.clone(),
                    });
                    self.define(dest.clone());
                    return Operand::Var(dest);
                }
                if self.mir_mode {
                    if let Expr::CompoundLit {
                        ty: cl_ty,
                        inits,
                        span: cl_span,
                    } = e.as_ref()
                    {
                        if matches!(cl_ty, Type::Void | Type::Func(..)) {
                            self.unsupported("复合字面量类型无法在 SSA 里表示");
                            return Operand::Int(0);
                        }
                        let var = self.fresh_named_local("cl", cl_ty, cl_span);
                        self.addr_taken.insert(var.base.clone());
                        let init = Expr::CompoundLit {
                            ty: cl_ty.clone(),
                            inits: inits.clone(),
                            span: cl_span.clone(),
                        };
                        if !self.lower_agg_decl_init(&var.base, cl_ty, &init, cl_span) {
                            self.unsupported("复合字面量初始化无法降级");
                            return Operand::Int(0);
                        }
                        let addr_ty = match ty {
                            Type::Ptr(_) => ty.clone(),
                            _ => Type::Ptr(TyBox::new(QualType::new(Type::Void))),
                        };
                        let dest = target.unwrap_or_else(|| self.fresh("addr", addr_ty, span));
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::AddrOf {
                                base: var.base.clone(),
                            },
                            span: span.clone(),
                        });
                        self.define(dest.clone());
                        return Operand::Var(dest);
                    }
                }
                // 其余形态（`&f()`、`&&label`、复合字面量取址等）仍需更一般的左值地址，
                // IR 表达不了就整函数退 SSA（正确但不优化）。
                self.unsupported(&format!(
                    "取址的对象不是简单变量/成员/下标：{}",
                    crate::const_eval::ExprDebug(e)
                ));
                Operand::Int(0)
            },
            Expr::PostInc {
                e: operand,
                span,
                ty: _,
            }
            | Expr::PreInc {
                e: operand,
                span,
                ty: _,
            }
            | Expr::PostDec {
                e: operand,
                span,
                ty: _,
            }
            | Expr::PreDec {
                e: operand,
                span,
                ty: _,
            } => {
                // 注意: 这里必须对外层表达式 `e` 取 inc/dec 属性。原实现写成了
                // `matches!(&**e, ...)` 而 `e` 已被模式绑定为操作数 (通常是
                // Expr::Ident), 于是 is_inc 恒为 false —— `x++` 实际被降级成
                // `x--`。修复: 把操作数改绑到 `operand`, 让 `e` 重新指向外层节点。
                let is_inc = matches!(e, Expr::PostInc { .. } | Expr::PreInc { .. });
                // 前自增/前自减表达式的值是"自增后的新值", 后自增/后自减才是旧值。
                // 原实现对四种形式一律返回旧值, `int b = ++x;` 得到的是自增前的值。
                let is_pre = matches!(e, Expr::PreInc { .. } | Expr::PreDec { .. });
                let one = if is_inc { 1i128 } else { -1i128 };
                if let Expr::Ident { name, ty, .. } = operand.as_ref() {
                    let is_volatile = self
                        .func
                        .local_quals
                        .get(name.name.as_str())
                        .map(|q| q.is_volatile())
                        .unwrap_or(false);
                    // 与赋值分支用同一条判据: 名字不是本函数的局部/参数 ⇒ 文件作用域对象
                    // (`gcounter++`)，必须走内存读改写，给它开 SSA 版本就是在重建时
                    // 造一条遮蔽全局的本地声明 (根因见 `is_local_object`)。
                    let is_global = !self.is_local_object(&name.name);
                    // 被取址的标量局部与全局同构: 读改写都走内存, 且**不开版本**。
                    let is_mem_local = self.is_mem_only_object(&name.name, ty);
                    // volatile 局部、文件作用域对象与被取址的局部共用
                    // 「从内存取当前值」这一条路径。
                    let (cur_op, addr_op) = if is_volatile || is_global || is_mem_local {
                        let addr = self.named_addr_operand(&name.name, ty, span);
                        let load_dest = self.fresh("memload", ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(load_dest.clone()),
                            kind: InstKind::Load {
                                e: addr.clone(),
                                ty: ty.clone(),
                                is_volatile,
                            },
                            span: span.clone(),
                        });
                        (Operand::Var(load_dest), Some(addr))
                    } else {
                        let cur_v = self.lookup(&name.name).unwrap_or_else(|| SsaVar {
                            base: name.name.to_string(),
                            version: 0,
                            ty: ty.clone(),
                            span: span.clone(),
                        });
                        // post 形式 (`k--`) 必须把「自增前的值」**先固定成一个独立临时值**。
                        // 直接返回 `k_1` 会让它在下面 `k_2` 定义之后才被读 (条件表达式就是
                        // 读它的一方), 而 SSA→AST 重建按**基名塌缩** —— `while (k-- > 0)`
                        // 因此变成 `k = k - 1; if (k > 0) {…}` (测的是自增后的值) ⇒
                        // 循环永不退出 (实测 -O2 忙等)。临时值名唯一, 不参与塌缩冲突。
                        if is_pre {
                            (Operand::Var(cur_v), None)
                        } else {
                            let snap = self.fresh("post", ty.clone(), span);
                            self.emit(Inst {
                                dest: Some(snap.clone()),
                                kind: InstKind::Bin {
                                    op: BinOp::Add,
                                    l: Operand::Var(cur_v),
                                    r: Operand::Int(0),
                                },
                                span: span.clone(),
                            });
                            self.define(snap.clone());
                            (Operand::Var(snap), None)
                        }
                    };
                    let one_op = Operand::Int(one);
                    let new_dest = self.fresh("upd", ty.clone(), span);
                    self.emit(Inst {
                        dest: Some(new_dest.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: cur_op.clone(),
                            r: one_op,
                        },
                        span: span.clone(),
                    });
                    // store back (内存路径: volatile 局部 或 文件作用域对象)
                    if let Some(addr) = addr_op.clone() {
                        self.emit(Inst {
                            dest: None,
                            kind: InstKind::Store {
                                e: addr,
                                src: Operand::Var(new_dest.clone()),
                                is_volatile,
                            },
                            span: span.clone(),
                        });
                    }
                    let nv = SsaVar {
                        base: name.name.to_string(),
                        // 全局与被取址的局部不占版本: 下面既不发射 `dest = nv` 的指令,
                        // 也不 `define(nv)`。
                        version: if is_global || is_mem_local {
                            0
                        } else {
                            self.next_version(&name.name)
                        },
                        ty: ty.clone(),
                        span: span.clone(),
                    };
                    // Non-volatile path: bind nv to new_dest via a copy
                    // (Bin + 0).  Without this, nv is defined but never
                    // assigned, so subsequent reads of the variable would
                    // reference an undefined SSA value.
                    if !is_global && !is_mem_local {
                        if !is_volatile {
                            self.emit(Inst {
                                dest: Some(nv.clone()),
                                kind: InstKind::Bin {
                                    op: BinOp::Add,
                                    l: Operand::Var(new_dest.clone()),
                                    r: Operand::Int(0),
                                },
                                span: span.clone(),
                            });
                        }
                        self.define(nv.clone());
                    }
                    // 表达式结果值:
                    //  - post 形式: 旧值 cur_op
                    //  - pre 形式:  新值 —— 内存路径必须重新从内存 Load
                    //               (新值刚 Store 进去), 非 volatile 局部直接用 nv
                    let new_val_op = if is_pre {
                        if let Some(addr) = addr_op.clone() {
                            let rel = self.fresh("memreload", ty.clone(), span);
                            self.emit(Inst {
                                dest: Some(rel.clone()),
                                kind: InstKind::Load {
                                    e: addr,
                                    ty: ty.clone(),
                                    is_volatile,
                                },
                                span: span.clone(),
                            });
                            Operand::Var(rel)
                        } else {
                            Operand::Var(nv)
                        }
                    } else {
                        cur_op
                    };
                    // 有 target 时 (`int v = x++;`) 结果必须写进 target:
                    // Assign 分支依赖 lower_expr_into 重置 target, 否则该变量
                    // 只有 define 而没有赋值, 优化后会读到未定义值。
                    let v = target
                        .clone()
                        .unwrap_or_else(|| self.fresh("post", ty.clone(), span));
                    self.emit(Inst {
                        dest: Some(v.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: new_val_op,
                            r: Operand::Int(0),
                        },
                        span: span.clone(),
                    });
                    self.define(v.clone());
                    return Operand::Var(v);
                }
                // 非 Ident 的内存左值（`++*p` / `(*p)++` / `a[i]++` / `++s.f` / `++q->g` /
                // `++p[i]`）：读—改—写，地址只求一次。旧实现在这里 `return
                // Operand::Int(one)` —— 既不读也不写、连 `unsupported` 都不标 ⇒ -O2 静默
                // 误编译（逐条与 gcc 对照的实测数字见 `lower_mem_rmw`）。
                let (old_val, new_val) = match self.lower_mem_rmw(
                    operand.as_ref(),
                    BinOp::Add,
                    Operand::Int(one),
                    None,
                    span,
                ) {
                    Some(pair) => pair,
                    None => {
                        // 地址形态给不出来（位域 `++s.bf`、`++f()` 的返回左值等）：
                        // 与「不可降级表达式」同一处置，整函数退 SSA，绝不允许「只做不写」。
                        self.unsupported("自增/自减的左值形态给不出地址");
                        return Operand::Int(0);
                    },
                };
                let result = if is_pre { new_val } else { old_val };
                // `int v = x++;` 这种预派发 target：结果必须落进去，否则那个变量只有
                // define 没有赋值（与 Ident 分支同一条理由）。
                if let Some(t) = target {
                    self.emit(Inst {
                        dest: Some(t.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: result,
                            r: Operand::Int(0),
                        },
                        span: span.clone(),
                    });
                    self.define(t.clone());
                    return Operand::Var(t);
                }
                result
            },
            Expr::SizeofTy { ty, .. } => {
                // VLA 的 `sizeof` 是**运行期**值（C11 6.5.3.4p2）：维度表达式里的局部变量
                // 在 IR 里已经是 SSA 值，这里折常量只能拿到 `Type::size()` 的静态口径。
                // 实测 torture `20040411-1.c` / `20040423-1.c`：
                //     typedef int c[i+2];   return sizeof (c) * 3;   /* i=20 ⇒ 264 */
                // -O2（唯一跑 SSA 的档）折成 `8 * 3`，-O0/-O1 正确。整函数退回 AST
                // 通道，由 codegen 按维度表达式发射（与 `offsetof` 运行期下标同一条退路）。
                if ty.has_vla() {
                    self.unsupported("sizeof of VLA type");
                    return Operand::Int(0);
                }
                Operand::Int(ty.size() as i128)
            },
            Expr::SizeofExpr { e, .. } => match e.as_ref() {
                // 字符串字面量: C 中为 char[N] 数组 (含 NUL), 返回实际字节数
                Expr::String { data, .. } => Operand::Int(data.len() as i128),
                _ => {
                    if e.ty().has_vla() {
                        self.unsupported("sizeof of VLA-typed expression");
                        return Operand::Int(0);
                    }
                    Operand::Int(e.ty().size() as i128)
                },
            },
            Expr::AlignofTy { ty, .. } => Operand::Int(ty.align() as i128),
            Expr::AlignofExpr { e, .. } => Operand::Int(e.ty().align() as i128),
            Expr::Offsetof { ty, data, span } => {
                if self.mir_mode {
                    let (base_off, plan) = crate::codegen::x86_64::Codegen::offsetof_plan(
                        ty,
                        &data.member,
                        &data.indices,
                    );
                    if plan.is_empty() {
                        return Operand::Int(base_off as i128);
                    }
                    if plan.iter().any(|(_, elem)| elem.has_vla()) {
                        self.unsupported("offsetof runtime stride of VLA element");
                        return Operand::Int(base_off as i128);
                    }
                    let res_ty = data.result_ty.clone();
                    let mut acc = Operand::Int(base_off as i128);
                    for (idx_no, elem_ty) in plan {
                        let idx = self.lower_expr(&data.indices[idx_no]);
                        let prod = self.fresh("offmul", res_ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(prod.clone()),
                            kind: InstKind::Bin {
                                op: BinOp::Mul,
                                l: idx,
                                r: Operand::Int(elem_ty.size() as i128),
                            },
                            span: span.clone(),
                        });
                        self.define(prod.clone());
                        let sum = self.fresh("offadd", res_ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(sum.clone()),
                            kind: InstKind::Bin {
                                op: BinOp::Add,
                                l: acc,
                                r: Operand::Var(prod),
                            },
                            span: span.clone(),
                        });
                        self.define(sum.clone());
                        acc = Operand::Var(sum);
                    }
                    return acc;
                }
                // 运行期下标不是常量：`eval_offsetof` 只能算出常量前缀（读不出的
                // 下标 `unwrap_or(0)`），旧路径会把它静默当成 0 —— 内核
                // `TNODE_SIZE(n)` 在 -O2 的 SSA 函数里就会变 0。整个函数退回 AST
                // 通道，由 codegen 的 `offsetof_plan` 按「基偏移 + 下标 × stride」
                // 发射。
                if data.member.contains('?') {
                    self.unsupported("offsetof with runtime subscript");
                }
                Operand::Int(crate::const_eval::eval_offsetof(ty, &data.member) as i128)
            },
            Expr::CompoundLit { ty, inits, span } => {
                if !self.mir_mode {
                    self.unsupported("复合字面量");
                    return Operand::Int(0);
                }
                if matches!(ty, Type::Void | Type::Func(..)) {
                    self.unsupported("复合字面量类型无法在 SSA 里表示");
                    return Operand::Int(0);
                }
                let var = self.fresh_named_local("cl", ty, span);
                let scalar = !matches!(
                    ty,
                    Type::Array(..) | Type::Struct(..) | Type::Union(..) | Type::Vector(..)
                );
                if scalar {
                    self.addr_taken.insert(var.base.clone());
                }
                let init = Expr::CompoundLit {
                    ty: ty.clone(),
                    inits: inits.clone(),
                    span: span.clone(),
                };
                if !self.lower_agg_decl_init(&var.base, ty, &init, span) {
                    self.unsupported("复合字面量初始化无法降级");
                    return Operand::Int(0);
                }
                if scalar {
                    return self.load_named(&var.base, ty, span, false);
                }
                let cur = self.current.get(&var.base).cloned().unwrap_or(var);
                Operand::Var(cur)
            },
            Expr::ComplexLit {
                real,
                imag,
                span,
                ty,
            } => {
                if !self.mir_mode {
                    self.unsupported("复合字面量");
                    return Operand::Int(0);
                }
                let inner = match ty {
                    Type::Complex(q) => q.base.clone(),
                    _ => {
                        self.unsupported("_Complex 字面量类型异常");
                        return Operand::Int(0);
                    },
                };
                let cx = self.fresh_named_local("cx", ty, span);
                let re_op = Operand::Float(real.coerce_to(&inner), inner.clone());
                let im_op = Operand::Float(imag.coerce_to(&inner), inner.clone());
                for (field, op) in [("__real__", re_op), ("__imag__", im_op)] {
                    self.emit(Inst {
                        dest: None,
                        kind: InstKind::MemberStore {
                            obj: Operand::Var(cx.clone()),
                            obj_ty: ty.clone(),
                            field: field.to_string(),
                            src: op,
                            ty: inner.clone(),
                            is_volatile: false,
                            is_arrow: false,
                        },
                        span: span.clone(),
                    });
                }
                self.define(cx.clone());
                Operand::Var(cx)
            },
            Expr::ComplexIntLit {
                real,
                imag,
                span,
                ty,
            } => {
                if !self.mir_mode {
                    self.unsupported("_Complex 字面量");
                    return Operand::Int(0);
                }
                let inner = match ty {
                    Type::Complex(q) => q.base.clone(),
                    _ => {
                        self.unsupported("_Complex 字面量类型异常");
                        return Operand::Int(0);
                    },
                };
                let cx = self.fresh_named_local("cx", ty, span);
                let re_op = Operand::IntTy(*real, inner.clone());
                let im_op = Operand::IntTy(*imag, inner.clone());
                for (field, op) in [("__real__", re_op), ("__imag__", im_op)] {
                    self.emit(Inst {
                        dest: None,
                        kind: InstKind::MemberStore {
                            obj: Operand::Var(cx.clone()),
                            obj_ty: ty.clone(),
                            field: field.to_string(),
                            src: op,
                            ty: inner.clone(),
                            is_volatile: false,
                            is_arrow: false,
                        },
                        span: span.clone(),
                    });
                }
                self.define(cx.clone());
                Operand::Var(cx)
            },
            Expr::Real { e, span, ty } => {
                if !self.mir_mode {
                    self.unsupported("__real__/__imag__");
                    return Operand::Int(0);
                }
                let src_ty = e.ty();
                match &src_ty {
                    Type::Complex(_) => {
                        let obj = self.lower_expr(e);
                        let dest = self.fresh("cxreal", ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::MemberLoad {
                                obj,
                                obj_ty: src_ty.clone(),
                                field: "__real__".to_string(),
                                ty: ty.clone(),
                                is_volatile: false,
                                is_arrow: false,
                            },
                            span: span.clone(),
                        });
                        self.define(dest.clone());
                        Operand::Var(dest)
                    },
                    Type::Imaginary(_) => {
                        let obj = self.lower_expr(e);
                        let dest = self.fresh("czero", ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::Cast {
                                ty: ty.clone(),
                                e: Operand::Int(0),
                            },
                            span: span.clone(),
                        });
                        let _ = obj;
                        self.define(dest.clone());
                        Operand::Var(dest)
                    },
                    _ => {
                        let obj = self.lower_expr(e);
                        if src_ty == *ty {
                            obj
                        } else {
                            let dest = self.fresh("cast", ty.clone(), span);
                            self.emit(Inst {
                                dest: Some(dest.clone()),
                                kind: InstKind::Cast {
                                    ty: ty.clone(),
                                    e: obj,
                                },
                                span: span.clone(),
                            });
                            self.define(dest.clone());
                            Operand::Var(dest)
                        }
                    },
                }
            },
            Expr::Imag { e, span, ty } => {
                if !self.mir_mode {
                    self.unsupported("__real__/__imag__");
                    return Operand::Int(0);
                }
                let src_ty = e.ty();
                match &src_ty {
                    Type::Complex(_) => {
                        let obj = self.lower_expr(e);
                        let dest = self.fresh("cximag", ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::MemberLoad {
                                obj,
                                obj_ty: src_ty.clone(),
                                field: "__imag__".to_string(),
                                ty: ty.clone(),
                                is_volatile: false,
                                is_arrow: false,
                            },
                            span: span.clone(),
                        });
                        self.define(dest.clone());
                        Operand::Var(dest)
                    },
                    Type::Imaginary(_) => {
                        let obj = self.lower_expr(e);
                        if src_ty == *ty {
                            obj
                        } else {
                            let dest = self.fresh("cast", ty.clone(), span);
                            self.emit(Inst {
                                dest: Some(dest.clone()),
                                kind: InstKind::Cast {
                                    ty: ty.clone(),
                                    e: obj,
                                },
                                span: span.clone(),
                            });
                            self.define(dest.clone());
                            Operand::Var(dest)
                        }
                    },
                    _ => {
                        let dest = self.fresh("czero", ty.clone(), span);
                        self.emit(Inst {
                            dest: Some(dest.clone()),
                            kind: InstKind::Cast {
                                ty: ty.clone(),
                                e: Operand::Int(0),
                            },
                            span: span.clone(),
                        });
                        self.define(dest.clone());
                        Operand::Var(dest)
                    },
                }
            },
            Expr::AsmExpr { data, span, ty } => {
                let crate::ast::AsmPayload {
                    asm_str,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                    volatile,
                    ..
                } = &**data;
                // `-O3` loop_opt 只插一条注释式并行标注，x86_64 汇编器与 MIR
                // 都将其视为 no-op；不要在 SSA/MIR 层把它当成真内联汇编拒绝。
                if asm_str == "#pragma omp simd"
                    && outputs.is_empty()
                    && inputs.is_empty()
                    && clobbers.is_empty()
                {
                    return Operand::Int(0);
                }
                // SSA 通道把最热的几个值钉进 callee-saved 池（`regalloc::POOL` 的
                // rbx/r12/r14/r15，外加延伸池 r8/r9），这些「寄存器家」对本条 asm
                // 是**不可用**的（发射端 `AsmRegisterPlanner` 构造时按
                // `RegBank::owned_gp()` 一次性排除）。AST 通道没有寄存器家，13 个
                // GP 号全在，所以重 clobber 的 asm 在两个通道上的容量正好差这几个号：
                //
                // 实测 `arch/x86/mm/fault.c` 的 `page_fault_oops`（`call_on_stack`：
                // `2 outputs + 5 inputs`、8 个 GP clobber）—— 本函数今天随 `&*p`
                // 放行进入 SSA 后绑了 4 个 callee-saved 家，池里只剩 1 个空闲号，
                // 发射期报 `impossible constraint: inline asm has more GP operands
                // than free registers (… 4 already owned …)`；整函数退 AST 后
                // 正常（gcc 口径也是 13-8=5 个号刚好够）。
                //
                // 判据与 `AsmRegisterPlanner::GP_POOL`（13 号）同一口径，需求侧
                // 只取**上界**（多算只会多退一个函数、丢一点优化，不会把挤爆的
                // 函数放进 SSA 换一个错值或硬失败）。
                let gp_need = asm_gp_reg_operand_count(output_constraints)
                    + asm_gp_reg_operand_count(input_constraints);
                let gp_clobbered = asm_gp_clobber_count(clobbers);
                // 4 = `regalloc::POOL` 里可能被绑成「家」的池内号个数。
                const GP_POOL_LEN: usize = 13;
                const SSA_PINNED_MAX: usize = 4;
                if gp_need + gp_clobbered + SSA_PINNED_MAX > GP_POOL_LEN {
                    self.unsupported(&format!(
                        "内联汇编的 GP 需求会挤爆 SSA 寄存器家（need={gp_need} + clobber={gp_clobbered} + pinned<={SSA_PINNED_MAX} > {GP_POOL_LEN}）：{asm_str}"
                    ));
                    return Operand::Int(0);
                }
                // 「只能接立即数」的 asm 操作数在 GCC 里不是值，而是**链接期常量契约**：
                // 它的表达式必须原样活着给后端折。SSA 会把它值化成一个临时量（`&g` →
                // `_taddr_1`），后端只看得到那个名字，`"i"` 再也折不出符号地址（实测
                // `arch/x86/boot/startup/gdt_idt.c` 报 `impossible constraint ... (expression:
                // _taddr_1)`）。而 SSA 里没有「保存表达式」的槽，所以这种函数整退 AST
                // 通道（那里操作数还是 `&g` 这样的表达式，常量求值器能直接吃）。
                //
                // 能折成**整数**的操作数不必逃，但也**不能交给 `lower_expr` 值化**：
                // 像 `(unsigned long)&((struct S *)0)->m / sizeof(void *)`（GCC 常见的
                // offsetof 写法）整体是整型常量，可里面的成员地址被值化成 `_tsubaddr_2`
                // 后又被 `>> 3` 卷进去，重建出的表达式只剩临时量，`"i"` 当场折不出来
                // （实测 analyzer/torture/asm-x86-linux-cpuid-paravirt-2.c 在 -O2 报
                // impossible constraint，-O0 走 AST 通道则正常）。因此这里把求值器的
                // 结果记下来，降级时直接交 `Operand::Int(v)` —— 立即数契约要的本来就是
                // 那个数值，表达式形态只是算出它的手段。
                //
                // 「只能接立即数」的操作数除了数值，还常见**链接期符号**与**字符串字面量**：
                // `BUG()` 的 `%c[fmt]` / `%c[file]` 是 `"i"(__FILE__)`（rodata 标签），
                // `this_cpu_read` 的 `%a[var]` 是 `"i"(&pcp)`（符号地址）。这两类在 SSA
                // 里都有现成形状，不必整函数逃：`Operand::Str`（重建回字符串字面量，后端
                // 入池取 label）、`Operand::SymAddr`（重建侧按同一份约束表包回 `&sym`，后端
                // 发符号立即数）。带偏移的符号地址（`&s.m` 且 m 不在偏移 0）SSA 无对应
                // 形状，仍整退 AST —— `fs/open.i` 里 0 个，先不为它造新 IR。
                let mut imm_ops: Vec<Option<Operand>> = vec![None; inputs.len()];
                for (idx, e) in inputs.iter().enumerate() {
                    let imm_only = input_constraints.get(idx).is_some_and(|c| {
                        crate::codegen::shared::asm_constraints::constraint_is_immediate_only(c)
                    });
                    if !imm_only {
                        continue;
                    }
                    match crate::const_eval::eval_full(e, false) {
                        Ok(crate::const_eval::ConstValue::Int(v)) => {
                            imm_ops[idx] = Some(Operand::Int(v));
                        },
                        Ok(crate::const_eval::ConstValue::Float(f)) => {
                            // 与 `eval_asm_operand` 同一口径：浮点立即数按截断后的整数发射。
                            imm_ops[idx] = Some(Operand::Int(f.as_f64() as i128));
                        },
                        Ok(crate::const_eval::ConstValue::Str { data, .. })
                        | Ok(crate::const_eval::ConstValue::Bytes { data, .. }) => {
                            // `Operand::Str` 带**元素类型** ([lex.string]/1)：重建侧按它补
                            // `char[]`/`char16_t[]` 数组型，缺这一位会把 `u"ab"` 当字节串。
                            let elem = string_elem_ty(&e.ty());
                            imm_ops[idx] = Some(Operand::Str(data, elem));
                        },
                        Ok(crate::const_eval::ConstValue::Addr { name, offset: 0 }) => {
                            // `&x` / 数组名 / 函数名。携带**对象类型**（`&x` 的指针层剥掉），
                            // 重建侧据此发出 `&sym`。
                            let obj_ty = match e.ty() {
                                Type::Ptr(q) => q.base.clone(),
                                other => other.clone(),
                            };
                            imm_ops[idx] = Some(Operand::SymAddr(name, obj_ty));
                        },
                        _ => {
                            self.unsupported(&format!(
                                "asm 的「只能接立即数」操作数不是链接期常量（SSA 无对应形状）：{:?}",
                                asm_str
                            ));
                            return Operand::Int(0);
                        },
                    }
                }
                // `"m"` / `"+m"` 操作数降级成**地址**，不是值。
                //
                // 为什么（实测 kernel `writel()`）：`"m"(*(volatile u32 *)addr)`
                // 走值通道时，volatile 读是不可消除的可观察事件，必须物化成临时值，
                // 重建回 AST 就只剩 `Ident(_tN)`；发射侧把「是 Ident」读成「对象就住在
                // 这个变量的帧槽里」，模板里的 `movl %0,%1` 于是写进**临时值的槽**。
                // 内核后果：IOAPIC 的索引寄存器永远收不到写，`readl` 读回 0 ——
                // `IOAPIC[0]: … version 0 … GSI 0-0`、`nr_irqs 33`（gcc：version 32 /
                // GSI 0-23 / 256），`irq_startup` 靠在未激活的门上 WARN。
                //
                // 地址走 `lower_lvalue_addr`（与 `lower_mem_rmw` 同一真源）；重建侧按
                // **同一份约束表**（`input_constraints` → `constraint_prefers_memory`）
                // 把地址包回 `*addr`。两边只要有一边不按这份表走，IR 里“值是值还是
                // 地址”就没人说得清 —— 这类「静默错值」的代价比一次 lea 高得多。
                let mut input_ops: Vec<Operand> = Vec::with_capacity(inputs.len() + outputs.len());
                for (idx, e) in inputs.iter().enumerate() {
                    if let Some(op) = &imm_ops[idx] {
                        // 立即数约束：交链接期常量本身（数值/字符串/符号），别让常量树里
                        // lvalue 子表达式经 SSA 值化后变成临时量（原因见上面的 `imm_ops`
                        // 注释）。
                        input_ops.push(op.clone());
                        continue;
                    }
                    let raw = input_constraints
                        .get(idx)
                        .map(String::as_str)
                        .unwrap_or("r");
                    if crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                        raw,
                        raw.contains('+'),
                    ) {
                        input_ops.push(self.lower_lvalue_addr(e, span));
                    } else {
                        input_ops.push(self.lower_expr(e));
                    }
                }
                // `output_vars` 与 `outputs` 逐位对齐：不是 Ident 的输出（`*v`、`a[i]`、
                // `s.f`）在 IR 里建不出 def，但**必须占一个 `None` 位**，否则后面的
                // 写侧变量会整体上移一位，重建时把某个操作的地址换成另一个变量的名字
                // （根因）。
                let mut output_vars: Vec<Option<SsaVar>> = Vec::with_capacity(outputs.len());
                for (idx, out) in outputs.iter().enumerate() {
                    if output_constraints.get(idx).is_some_and(|c| c.contains('+')) {
                        // 读—改—写输出：`+m` 存地址（与 inputs 侧同一条口径）；`+r`
                        // 的**非 Ident** 输出（`*p`、`a[i]`、`s.f`）也只能存地址 ——
                        // 它在 IR 里没有 def（`output_vars[idx] = None`），重建侧拿不到
                        // 值，只能靠这枚操作数还原出**同一个左值**（`*addr`）让发射端
                        // 读—改—写一次。存值的话重建就只能重发原表达式，
                        // `asm("" : "+r"(*bar()))` 里的 `bar()` 会被调用两次
                        //（torture execute/990130-1.c 的 `count != 1`）。
                        let raw = output_constraints
                            .get(idx)
                            .map(String::as_str)
                            .unwrap_or("");
                        let addr_form = !matches!(out, Expr::Ident { .. })
                            || crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                                raw, true,
                            );
                        if addr_form {
                            input_ops.push(self.lower_lvalue_addr(out, span));
                        } else {
                            input_ops.push(self.lower_expr(out));
                        }
                    } else if self.mir_mode && !matches!(out, Expr::Ident { .. }) {
                        // MIR needs the destination address for pure non-Ident
                        // outputs too (register writeback / memory output).
                        input_ops.push(self.lower_lvalue_addr(out, span));
                    }
                    let raw_out = output_constraints
                        .get(idx)
                        .map(String::as_str)
                        .unwrap_or("");
                    let (_, out_inout, _, _) =
                        crate::codegen::x86_64::Codegen::parse_asm_constraint_flags(raw_out);
                    let mem_out =
                        crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                            raw_out, out_inout,
                        );
                    match out {
                        Expr::Ident { name, ty, .. }
                            if !mem_out && self.is_local_object(&name.name) =>
                        {
                            let v = SsaVar {
                                base: name.name.to_string(),
                                version: self.next_version(&name.name),
                                ty: ty.clone(),
                                span: span.clone(),
                            };
                            self.define(v.clone());
                            output_vars.push(Some(v));
                        },
                        _ => output_vars.push(None),
                    }
                }
                let dest = if matches!(ty, Type::Void) {
                    None
                } else {
                    Some(target.unwrap_or_else(|| self.fresh("asm", ty.clone(), span)))
                };
                self.emit(Inst {
                    dest: dest.clone(),
                    kind: InstKind::InlineAsm {
                        asm_str: asm_str.clone(),
                        outputs: outputs.clone(),
                        output_names: output_names.clone(),
                        output_constraints: output_constraints.clone(),
                        output_vars,
                        inputs: input_ops,
                        input_names: input_names.clone(),
                        input_constraints: input_constraints.clone(),
                        clobbers: clobbers.clone(),
                        goto_labels: Vec::new(),
                        // `asm` 没有输出操作数就是**隐式 volatile**（GCC 手册：
                        // “asm statements that have no output operands … are
                        // implicitly volatile”）。IR 侧的 `volatile` 是「不可删、
                        // 不可越序」的判据（`passes::inst_is_side_effecting` /
                        // `rebuild::inst_has_side_effect`），只抄 AST 上的关键字会让
                        // `asm("nop")` 在 -O2 的 SSA 通道里整条消失（实测退出码
                        // 不变、只剩 `.file` 里的字符串）。AST 的 `volatile` 字段保持
                        // 原样：它另控制发射端的 mfence 序列，两件事不混。
                        volatile: *volatile || outputs.is_empty(),
                        ty: ty.clone(),
                    },
                    span: span.clone(),
                });
                if let Some(d) = dest {
                    self.define(d.clone());
                    Operand::Var(d)
                } else {
                    Operand::Int(0)
                }
            },
            // `({ … })`：值是块内**最后一条表达式语句**的值，其余部分是普通语句序。
            //
            // 为什么必须支持：内联器自己就用这个形状装强制内联的展开体
            // （`opt.rs::inline_forced_call_as_stmt_expr`），而内核里 `READ_ONCE` /
            // `min`/`max` 一类宏也是叶形。拒收它等于把帧最大的那批函数全部挡在
            // SSA 与 regalloc 之外：实测 `fs/open.i` 有 23 个函数因此被拒，
            // 含 `chown_common`(408 B)/`chmod_common`(296 B)/`vfs_open`(280 B)/
            // `vfs_fallocate`(280 B)，帧总和只降 4%（要求 ≥10%）。
            //
            // 重建侧不需要 StmtExpr：IR 是扁平指令列表，`rebuild_block` 按指令序
            // 重发语句，摊平后语义等价（块内声明随
            // `ssa::lower::collect_local_decls` 统一在函数顶部声明，遮蔽语义由
            // SSA 的名字版本与 `is_mem_only_object` 承担 —— 与普通嵌套块同一通路）。
            Expr::StmtExpr { block, .. } => {
                if self.mir_mode {
                    self.cleanup_scopes.push(Vec::new());
                }
                let (last, rest) = match block.items.split_last() {
                    Some((last, rest)) => (Some(last), rest),
                    None => (None, &block.items[..]),
                };
                self.lower_items(rest);
                // 最后一条是表达式语句 ⇒ 它的值就是整个表达式的值；其余形态
                // （声明 / 非表达式语句 / 空块）的值是 void，按 C 语义取 0。
                // `L: expr;` 由 `lower_tail_value` 剥壳（标签照发、取最内层的值）。
                let val = match last {
                    Some(BlockItem::Stmt(s)) => self.lower_tail_value(s).unwrap_or(Operand::Int(0)),
                    Some(other) => {
                        self.lower_items(std::slice::from_ref(other));
                        Operand::Int(0)
                    },
                    None => Operand::Int(0),
                };
                if self.mir_mode {
                    let entries = self.cleanup_scopes.pop().unwrap_or_default();
                    self.emit_cleanup_entries(entries, &block.span);
                }
                if let Some(t) = target {
                    // 值位置（`x = ({…})` / 实参）：把结果写进目标，与 `Expr::Ident`
                    // 「常量也要落地」同一口径。
                    self.emit(Inst {
                        dest: Some(t.clone()),
                        kind: InstKind::Bin {
                            op: BinOp::Add,
                            l: val.clone(),
                            r: Operand::Int(0),
                        },
                        span: t.span.clone(),
                    });
                    self.define(t.clone());
                    return Operand::Var(t);
                }
                val
            },
            Expr::VaArg { ap, ty, span } => {
                let ap_op = self.lower_lvalue_base_addr(ap);
                let dest = target.unwrap_or_else(|| self.fresh("va", ty.clone(), span));
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::VaArg {
                        ap: ap_op,
                        ty: ty.clone(),
                    },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            Expr::LabelAddr { label, span, ty } => {
                if !self.mir_mode {
                    self.unsupported("label 地址");
                    return Operand::Int(0);
                }
                let ptr_ty = match ty {
                    Type::Ptr(_) => ty.clone(),
                    _ => Type::Ptr(TyBox::new(QualType::new(ty.clone()))),
                };
                let dest = target.unwrap_or_else(|| self.fresh("laddr", ptr_ty.clone(), span));
                let base = format!(".Ll_{}_.{}", self.func.name, label.name);
                self.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::AddrOf { base },
                    span: span.clone(),
                });
                self.define(dest.clone());
                Operand::Var(dest)
            },
            // 其余形态（`_Complex` 家族、复合字面量、InitList、label 地址）在 SSA 里
            // 没有忠实表达：放弃整个函数的 SSA 化，而不是静默返 0（原因与实测见
            // `Builder::unsupported`）。这里必须是 catch-all：以后新增的 `Expr` 变体要
            // 落在「不优化」而不是「错值」这一边。
            other => {
                self.unsupported(&format!(
                    "表达式无法在 SSA 里忠实表达（{}）：{}",
                    expr_shape(other),
                    crate::const_eval::ExprDebug(other)
                ));
                Operand::Int(0)
            },
        }
    }

    /// `cond` 常量裁剪的护栏: 死分支里的 label 可能是外部 goto 的目标,
    /// 裁剪后该 label 的 BB 永远不会被 lower (goto 侧按需创建, 只留空 BB)。
    /// 这种情形不裁剪, 维持原路径。判据与 codegen 的
    /// `Codegen::stmt_contains_label` 同口径 (标签是函数作用域的)。
    fn stmt_has_label(stmt: &Stmt) -> bool {
        match stmt {
            Stmt::Label { .. } => true,
            Stmt::Block { b, .. } => b.items.iter().any(|item| match item {
                BlockItem::Stmt(s) => Self::stmt_has_label(s),
                _ => false,
            }),
            Stmt::If { then_, else_, .. } => {
                Self::stmt_has_label(then_) || else_.as_deref().is_some_and(Self::stmt_has_label)
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => Self::stmt_has_label(body),
            Stmt::For { body, .. } => Self::stmt_has_label(body),
            Stmt::Switch { cases, prelude, .. } => {
                prelude.iter().any(|item| match item {
                    BlockItem::Stmt(s) => Self::stmt_has_label(s),
                    BlockItem::Decl(_) => false,
                }) || cases.iter().any(|c| {
                    c.body.items.iter().any(|item| match item {
                        BlockItem::Stmt(s) => Self::stmt_has_label(s),
                        BlockItem::Decl(_) => false,
                    })
                })
            },
            Stmt::Invoke { call, .. } => Self::stmt_has_label(call),
            _ => false,
        }
    }

    /// 进入一个源标签对应的 BB（`Stmt::Label` 与语句表达式尾部的标签外壳共用）。
    ///
    /// 标签 BB 按名字复用（`label_bbs`），记录入口时可见变量快照供 phi 插入，
    /// 再把当前 BB 的 `Unreachable` 出口接到该 BB 上。返回后 `self.cur` 已是标签 BB。
    fn enter_label_bb(&mut self, label_name: &str) {
        // 创建 label BB (如果尚未创建)
        let label_bb = self
            .label_bbs
            .entry(label_name.to_string())
            .or_insert_with(|| self.func.unique_bb(&label_bb_name(label_name)))
            .clone();
        // 保存当前变量版本快照 (用于 phi 插入)
        self.label_var_snapshots
            .insert(label_name.to_string(), self.current.clone());
        // 从当前 BB 跳转到 label BB
        if let Some(b) = self.func.blocks.get_mut(&self.cur) {
            if matches!(b.term, Terminator::Unreachable) {
                b.term = Terminator::Jump(label_bb.clone());
                b.succs.push(label_bb.clone());
            }
        }
        if let Some(lbb) = self.func.blocks.get_mut(&label_bb) {
            lbb.preds.push(self.cur.clone());
        }
        self.cur = label_bb;
    }

    /// 语句表达式最后一条语句的**值**，剥掉 `L: expr;` 的标签外壳。
    ///
    /// GNU 语义里标签标的就是紧跟的那条语句，所以 `({ L: g(s); })` 的值就是
    /// `g(s)`。只认裸 `Stmt::Expr` 会让带标签的尾部落到「当普通语句发」那条
    /// 丢弃结果的路径：SSA 之后目标里留下的是 `Operand::Int(0)`，实测
    /// `(q+r)+({ skip: g(s); })` 在 -O1..-O3 得 5（= q+r），gcc 是 9。
    ///
    /// 标签本身仍要照常发射（`goto L` 需要能命中）；只有最内层的表达式取其值。
    /// 内层不是可取值形态时返回 `None`（调用方按 void 处理）。
    fn lower_tail_value(&mut self, s: &Stmt) -> Option<Operand> {
        match s {
            Stmt::Label { name, stmt, .. } => {
                self.enter_label_bb(&name.name);
                self.lower_tail_value(stmt)
            },
            Stmt::Expr { e, .. } => Some(self.lower_expr(e)),
            _ => {
                self.lower_stmt(s);
                None
            },
        }
    }

    fn lower_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Expr { e, .. } => {
                let _ = self.lower_expr(e);
            },
            Stmt::Return { val, span } => {
                let v = val.as_ref().map(|e| self.lower_expr(e));
                if self.mir_mode {
                    self.emit_cleanup_scopes_since(0, span);
                }
                self.set_term(Terminator::Ret { val: v });
                // 返回后所有后续代码在 unreachable BB
                let dead = self.new_dead_bb();
                self.cur = dead;
            },
            Stmt::If {
                cond,
                then_,
                else_,
                span: _,
            } => {
                // 与 codegen 的 lower_if_statement 同口径: 编译期可求值的
                // 常量条件只降被选中的分支, 不发射条件求值。
                //
                // SSA 管线旧实现无条件 `lower_expr(cond)`: 常量折叠于是
                // 发生在 IR 上 —— SCCP/VRP 能把 Branch 的方向折掉, 但
                // Branch 之前的 Call 指令被当作有副作用保留。dg-do link
                // 用例 (builtin-round-roundeven.c 等) 因此在 -O2 的 .o 里
                // 残留 roundeven 引用, 仅因 harness 带 -lm 才没暴露。
                // 前置裁剪后 -O2 与 -O0 行为一致: 纯内建的常量调用彻底消失。
                // 闸门与 opt.rs 的 fold_branches_block 同一条: 条件本身带可观察
                // 副作用 (非纯内建) 时不裁, 条件求值必须保留。
                let cond_has_linkage_addr = {
                    let mut has = false;
                    crate::opt::walk_expr_ref(cond, &mut |e| match e {
                        Expr::AddrOf { .. } | Expr::LabelAddr { .. } => has = true,
                        Expr::Ident {
                            ty: Type::Func(..) | Type::Array(..),
                            ..
                        } => {
                            has = true;
                        },
                        _ => {},
                    });
                    has
                };
                if !cond_has_linkage_addr {
                    if let Ok(cv) = crate::const_eval::eval_full(cond, false) {
                        if crate::semantics::dropping_value_is_safe(cond) {
                            let taken = match cv {
                                crate::const_eval::ConstValue::Int(i) => i != 0,
                                crate::const_eval::ConstValue::Float(f) => !f.is_zero(),
                                _ => true,
                            };
                            let dead: Option<&Stmt> =
                                if taken { else_.as_deref() } else { Some(then_.as_ref()) };
                            if !dead.is_some_and(Self::stmt_has_label) {
                                if taken {
                                    self.lower_stmt(then_);
                                } else if let Some(el) = else_ {
                                    self.lower_stmt(el);
                                }
                                // 被选中分支若已终结当前 BB (return/break/continue/
                                // goto), 块内后续语句必须落到新的不可达块。否则
                                // 后面 `lower_stmt` 的 `set_term` 会把刚设好的终结符
                                // 覆盖掉 —— 实测 `for (i=0;i<1;i++) if (i==0) return 1;
                                // return 0;` 在 -O3 整个丢掉 `return 1`。
                                let terminated =
                                    self.func.blocks.get(&self.cur).is_some_and(|b| {
                                        !matches!(b.term, Terminator::Unreachable)
                                    });
                                if terminated {
                                    let dead = self.new_dead_bb();
                                    self.cur = dead;
                                }
                                return;
                            }
                        }
                    }
                }
                let then_bb = self.func.unique_bb("if.then");
                let else_bb = self.func.unique_bb("if.else");
                let merge_bb = self.func.unique_bb("if.end");
                // 条件分支直降：`if (l && r)` / `if (l || r)` / `if (c ? a : b)`
                // 的非常量分支若不含本地 SSA 赋值（可以为 call / 内存读 / 运算），
                // 直接降成真实 Branch，不经过 `__dcc_sc` 结果局部。
                let cond_branch_done = self.lower_loop_cond_branch(cond, &then_bb, &else_bb);
                if !cond_branch_done {
                    let cond_o = self.lower_expr(cond);
                    self.set_term(Terminator::Branch {
                        cond: cond_o,
                        t: then_bb.clone(),
                        f: else_bb.clone(),
                    });
                    if let Some(tbb) = self.func.blocks.get_mut(&then_bb) {
                        tbb.preds.push(self.cur.clone());
                    }
                    if let Some(ebb) = self.func.blocks.get_mut(&else_bb) {
                        ebb.preds.push(self.cur.clone());
                    }
                }
                // `analysis_only` 通道**不重建**：它只算活性/家，AST 原样发射。
                // 这里插 join phi 没有语义收益，却会改 `base_spans` / 版本集合，
                // 进而改变发号决策 —— 实测 `isinf_sign_fold.c` 在 -O2/-O3 由 0 变
                // 100。保持旧路径逐字不变（两臂共享 `current`、汇合块只接边）。
                if self.analysis_only || !join_phi_enabled() {
                    self.cur = then_bb;
                    self.lower_stmt(then_);
                    let then_cur = self.cur.clone();
                    if let Some(b) = self.func.blocks.get_mut(&then_cur) {
                        if matches!(b.term, Terminator::Unreachable) {
                            b.term = Terminator::Jump(merge_bb.clone());
                            b.succs.push(merge_bb.clone());
                        }
                    }
                    self.cur = else_bb;
                    if let Some(e) = else_ {
                        self.lower_stmt(e);
                    }
                    let else_cur = self.cur.clone();
                    if let Some(b) = self.func.blocks.get_mut(&else_cur) {
                        if matches!(b.term, Terminator::Unreachable) {
                            b.term = Terminator::Jump(merge_bb.clone());
                            b.succs.push(merge_bb.clone());
                        }
                    }
                    if let Some(mbb) = self.func.blocks.get_mut(&merge_bb) {
                        mbb.preds.push(then_cur);
                        mbb.preds.push(else_cur);
                    }
                    self.cur = merge_bb;
                    return;
                }
                // 普通汇合点的 SSA 合并：两臂必须**从同一份入口状态**起降，否则
                // 后降的那一臂会盖掉前者的版本，汇合后的读只能碰巧靠基名塌缩。
                let pre = self.current.clone();
                self.cur = then_bb;
                self.lower_stmt(then_);
                let then_cur = self.cur.clone();
                let then_reaches = self.close_into(&then_cur, &merge_bb);
                let then_map = std::mem::replace(&mut self.current, pre.clone());
                self.cur = else_bb;
                if let Some(e) = else_ {
                    self.lower_stmt(e);
                }
                let else_cur = self.cur.clone();
                let else_reaches = self.close_into(&else_cur, &merge_bb);
                let else_map = self.current.clone();
                // `preds` 只登记**真的跳到汇合块**的那一臂：另一臂若是 return/goto，
                // 它不支配汇合点，登记它会让活性/支配看到一条不存在的边。
                if let Some(mbb) = self.func.blocks.get_mut(&merge_bb) {
                    if then_reaches {
                        mbb.preds.push(then_cur.clone());
                    }
                    if else_reaches {
                        mbb.preds.push(else_cur.clone());
                    }
                }
                let incoming: Vec<(&str, &VarMap)> = [
                    (then_cur.as_str(), &then_map, then_reaches),
                    (else_cur.as_str(), &else_map, else_reaches),
                ]
                .into_iter()
                .filter_map(|(p, m, ok)| ok.then_some((p, m)))
                .collect();
                self.current = self.merge_join(&merge_bb, &pre, &incoming);
                self.cur = merge_bb;
            },
            Stmt::While {
                cond,
                body,
                span: _,
            } => {
                let cond_bb = self.func.unique_bb("while.cond");
                let body_bb = self.func.unique_bb("while.body");
                let end_bb = self.func.unique_bb("while.end");
                self.join_targets.insert(end_bb.clone());
                let pre = self.current.clone();
                let entry_cur = self.cur.clone();
                self.note_edge(&entry_cur, &cond_bb);
                if let Some(b) = self.func.blocks.get_mut(&entry_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(self.cur.clone());
                }
                self.cur = cond_bb.clone();
                if !self.lower_loop_cond_branch(cond, &body_bb, &end_bb) {
                    let cond_o = self.lower_expr(cond);
                    self.set_term(Terminator::Branch {
                        cond: cond_o,
                        t: body_bb.clone(),
                        f: end_bb.clone(),
                    });
                    if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                        bb.preds.push(self.cur.clone());
                    }
                    if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                        eb.preds.push(self.cur.clone());
                    }
                }
                self.cur = body_bb.clone();
                let cleanup_depth = self.cleanup_scopes.len();
                self.break_stack.push(end_bb.clone());
                self.continue_stack.push(cond_bb.clone());
                self.break_cleanup_depth.push(cleanup_depth);
                self.continue_cleanup_depth.push(cleanup_depth);
                self.loop_depth += 1;
                self.lower_stmt(body);
                self.loop_depth -= 1;
                self.break_stack.pop();
                self.continue_stack.pop();
                self.break_cleanup_depth.pop();
                self.continue_cleanup_depth.pop();
                let body_cur = self.cur.clone();
                self.note_edge(&body_cur, &cond_bb);
                if let Some(b) = self.func.blocks.get_mut(&body_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(body_cur);
                }
                self.cur = end_bb.clone();
                self.finish_join(&end_bb, &pre);
            },
            Stmt::Do {
                body,
                cond,
                span: _,
            } => {
                let body_bb = self.func.unique_bb("do.body");
                let cond_bb = self.func.unique_bb("do.cond");
                let end_bb = self.func.unique_bb("do.end");
                self.join_targets.insert(end_bb.clone());
                let pre = self.current.clone();
                let entry_cur = self.cur.clone();
                self.note_edge(&entry_cur, &body_bb);
                if let Some(b) = self.func.blocks.get_mut(&entry_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(body_bb.clone());
                        b.succs.push(body_bb.clone());
                    }
                }
                if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                    bb.preds.push(self.cur.clone());
                }
                self.cur = body_bb.clone();
                let cleanup_depth = self.cleanup_scopes.len();
                self.break_stack.push(end_bb.clone());
                self.continue_stack.push(cond_bb.clone());
                self.break_cleanup_depth.push(cleanup_depth);
                self.continue_cleanup_depth.push(cleanup_depth);
                self.loop_depth += 1;
                self.lower_stmt(body);
                self.loop_depth -= 1;
                self.break_stack.pop();
                self.continue_stack.pop();
                self.break_cleanup_depth.pop();
                self.continue_cleanup_depth.pop();
                let body_cur = self.cur.clone();
                self.note_edge(&body_cur, &cond_bb);
                if let Some(b) = self.func.blocks.get_mut(&body_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(body_cur);
                }
                self.cur = cond_bb.clone();
                if !self.lower_loop_cond_branch(cond, &body_bb, &end_bb) {
                    let cond_o = self.lower_expr(cond);
                    self.set_term(Terminator::Branch {
                        cond: cond_o,
                        t: body_bb.clone(),
                        f: end_bb.clone(),
                    });
                    if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                        bb.preds.push(self.cur.clone());
                    }
                    if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                        eb.preds.push(self.cur.clone());
                    }
                }
                self.cur = end_bb.clone();
                self.finish_join(&end_bb, &pre);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                span,
            } => {
                // 在 init 之前取快照：`for (int i=...)` 的 `i` 出循环即超出作用域，
                // 不应参与出口合并；`pre` 只含循环外已可见的变量。
                let pre = self.current.clone();
                let cleanup_base = self.cleanup_scopes.len();
                if self.mir_mode {
                    self.cleanup_scopes.push(Vec::new());
                }
                if let Some(i) = init {
                    if self.mir_mode {
                        if let Stmt::Block { b, .. } = i.as_ref() {
                            self.lower_items(&b.items);
                        } else {
                            self.lower_stmt(i);
                        }
                    } else {
                        self.lower_stmt(i);
                    }
                }
                let cond_bb = self.func.unique_bb("for.cond");
                let body_bb = self.func.unique_bb("for.body");
                let step_bb = self.func.unique_bb("for.step");
                let end_bb = self.func.unique_bb("for.end");
                self.join_targets.insert(end_bb.clone());
                let entry_cur = self.cur.clone();
                self.note_edge(&entry_cur, &cond_bb);
                if let Some(b) = self.func.blocks.get_mut(&entry_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(cond_bb.clone());
                        b.succs.push(cond_bb.clone());
                    }
                }
                if let Some(cb) = self.func.blocks.get_mut(&cond_bb) {
                    cb.preds.push(self.cur.clone());
                }
                self.cur = cond_bb.clone();
                let top_special = cond
                    .as_ref()
                    .is_some_and(|c| self.lower_loop_cond_branch(c, &body_bb, &end_bb));
                if !top_special {
                    let cond_o = cond
                        .as_ref()
                        .map(|c| self.lower_expr(c))
                        .unwrap_or(Operand::Int(1));
                    self.set_term(Terminator::Branch {
                        cond: cond_o,
                        t: body_bb.clone(),
                        f: end_bb.clone(),
                    });
                    if let Some(bb) = self.func.blocks.get_mut(&body_bb) {
                        bb.preds.push(self.cur.clone());
                    }
                    if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                        eb.preds.push(self.cur.clone());
                    }
                }
                self.cur = body_bb.clone();
                self.break_stack.push(end_bb.clone());
                self.continue_stack.push(step_bb.clone());
                let cleanup_depth = if self.mir_mode {
                    cleanup_base + 1
                } else {
                    self.cleanup_scopes.len()
                };
                self.break_cleanup_depth.push(cleanup_depth);
                self.continue_cleanup_depth.push(cleanup_depth);
                self.loop_depth += 1;
                self.lower_stmt(body);
                self.loop_depth -= 1;
                self.break_stack.pop();
                self.continue_stack.pop();
                self.break_cleanup_depth.pop();
                self.continue_cleanup_depth.pop();
                let body_cur = self.cur.clone();
                self.note_edge(&body_cur, &step_bb);
                if let Some(b) = self.func.blocks.get_mut(&body_cur) {
                    if matches!(b.term, Terminator::Unreachable) {
                        b.term = Terminator::Jump(step_bb.clone());
                        b.succs.push(step_bb.clone());
                    }
                }
                if let Some(sb) = self.func.blocks.get_mut(&step_bb) {
                    sb.preds.push(body_cur);
                }
                self.cur = step_bb.clone();
                if let Some(st) = step {
                    let _ = self.lower_expr(st);
                }
                // Re-evaluate condition with updated variables after body.
                // This ensures the branch uses current SSA versions,
                // not the stale versions from the initial cond_bb.
                let step_special = cond
                    .as_ref()
                    .is_some_and(|c| self.lower_loop_cond_branch(c, &body_bb, &end_bb));
                if !step_special {
                    let fresh_cond = cond
                        .as_ref()
                        .map(|c| self.lower_expr(c))
                        .unwrap_or(Operand::Int(1));
                    self.set_term(Terminator::Branch {
                        cond: fresh_cond,
                        t: body_bb.clone(),
                        f: end_bb.clone(),
                    });
                    if let Some(b) = self.func.blocks.get_mut(&body_bb) {
                        if !b.preds.contains(&self.cur.clone()) {
                            b.preds.push(self.cur.clone());
                        }
                    }
                    if let Some(eb) = self.func.blocks.get_mut(&end_bb) {
                        if !eb.preds.contains(&self.cur.clone()) {
                            eb.preds.push(self.cur.clone());
                        }
                    }
                }
                // `for.cond` 必须**保留自己的 Branch** 作为入口测试。旧实现在这里把它
                // 改写成 `Jump(body)` (注释: "its instructions provide defs needed by body"),
                // 只留下 `for.step` 的底部测试 —— 那等于把循环变成了「先进体再判」的
                // do-while: 零次迭代的 `for (i=0;i<n;i++)` 在 n==0 时仍会跑一圈,
                // 而 `_tbin_1 = i<n` 成了无人使用的孤儿比较。旧行为靠闸门
                // (含循环的函数不进 SSA) 遮蔽, 解锁后必须修正。
                // 保留顶部 Branch 后: 入口由 `for.cond` 判定, 后续各轮由 `for.step`
                // 判定 (它拿到的已是体内自增后的现行版本), 两者不重复也不漏。
                self.cur = end_bb.clone();
                if self.mir_mode {
                    let entries = self.cleanup_scopes.pop().unwrap_or_default();
                    self.emit_cleanup_entries(entries, span);
                }
                self.finish_join(&end_bb, &pre);
            },
            Stmt::Block { b, .. } => {
                self.lower_block(b);
            },
            Stmt::Break { span } => {
                if let Some(t) = self.break_stack.last().cloned() {
                    let depth = self
                        .break_cleanup_depth
                        .last()
                        .copied()
                        .unwrap_or(self.cleanup_scopes.len());
                    if self.mir_mode {
                        self.emit_cleanup_scopes_since(depth, span);
                    }
                    self.set_term(Terminator::Jump(t.clone()));
                    if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                        b.succs.push(t);
                    }
                    let dead = self.new_dead_bb();
                    self.cur = dead;
                }
            },
            Stmt::Continue { span } => {
                if let Some(t) = self.continue_stack.last().cloned() {
                    let depth = self
                        .continue_cleanup_depth
                        .last()
                        .copied()
                        .unwrap_or(self.cleanup_scopes.len());
                    if self.mir_mode {
                        self.emit_cleanup_scopes_since(depth, span);
                    }
                    self.set_term(Terminator::Jump(t.clone()));
                    if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                        b.succs.push(t);
                    }
                    let dead = self.new_dead_bb();
                    self.cur = dead;
                }
            },
            // goto/label 支持
            Stmt::Label { name, stmt, .. } => {
                self.enter_label_bb(&name.name);
                // 继续处理 label 后面的语句
                self.lower_stmt(stmt);
            },
            Stmt::Goto { target, .. } => {
                let label_name = target.name;
                // 确保目标 label BB 存在
                let target_bb = self
                    .label_bbs
                    .entry(label_name.to_string())
                    .or_insert_with(|| self.func.unique_bb(&label_bb_name(&label_name)))
                    .clone();
                // 记录待解析的 goto
                self.pending_gotos
                    .push((self.cur.clone(), label_name.to_string()));
                // 设置跳转
                self.set_term(Terminator::Jump(target_bb.clone()));
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    b.succs.push(target_bb.clone());
                }
                if let Some(tbb) = self.func.blocks.get_mut(&target_bb) {
                    tbb.preds.push(self.cur.clone());
                }
                // goto 后的代码在 unreachable BB
                let dead = self.new_dead_bb();
                self.cur = dead;
            },
            Stmt::GotoIndirect { expr, .. } => {
                // computed goto: 表达式是目标地址（`*(pc++)`、`disptab[i]` 之类）。
                // 目标集合是函数里**全部** label BB —— 这里记下源块与目标表达式，
                // 接边放在 `build_ssa` 末尾（label 可能全部出现在这条语句之后）。
                let target = self.lower_expr(expr);
                self.pending_dispatch.push((self.cur.clone(), target));
                self.set_term(Terminator::Unreachable);
                let dead = self.new_dead_bb();
                self.cur = dead;
            },
            Stmt::Switch {
                expr,
                cases,
                prelude,
                span,
            } => {
                // 密集 case 值走 SwitchTable 终结符；prelude 在分派链之外，
                // 由 `lower_switch` 单独建块（只有 goto 命中其标签才可达）。
                self.lower_switch(expr, cases, prelude, span);
            },
            // C23 `[[fallthrough]]` 没有运行期语义（贯穿由 case 体的顺序表达），
            // 本来就是 no-op。
            Stmt::Fallthrough { .. } => {},
            // 准入判据（`structure.rs::stmt_reject`）应该已经把这几类挡在外面。
            // 这里的臂是**兜底**: 万一判据漏了，也必须整函数退出 SSA（走 AST 原形），
            // 绝不能像旧实现那样落进 `_ => {}` 静默丢掉整条语句 —— C++ 的
            // `Invoke`/`EhLandingPad` 就是这么在 -O1 被丢掉的（throw 直接消失）。
            Stmt::Invoke { .. } => self.unsupported("C++ invoke（异常边不在 SSA 里建模）"),
            Stmt::EhLandingPad { .. } => self.unsupported("C++ 落地垫序言（未建模）"),
            Stmt::AsmGoto { data, span } => {
                if !self.mir_mode || self.loop_depth > 0 {
                    self.unsupported("asm goto（标签集合不在 SSA 里建模）");
                    return;
                }
                let crate::ast::AsmGotoPayload {
                    asm_str,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                    goto_labels,
                    volatile,
                } = &**data;
                let mut imm_ops: Vec<Option<Operand>> = vec![None; inputs.len()];
                for (idx, e) in inputs.iter().enumerate() {
                    let imm_only = input_constraints.get(idx).is_some_and(|c| {
                        crate::codegen::shared::asm_constraints::constraint_is_immediate_only(c)
                    });
                    if !imm_only {
                        continue;
                    }
                    match crate::const_eval::eval_full(e, false) {
                        Ok(crate::const_eval::ConstValue::Int(v)) => {
                            imm_ops[idx] = Some(Operand::Int(v));
                        },
                        Ok(crate::const_eval::ConstValue::Float(f)) => {
                            imm_ops[idx] = Some(Operand::Int(f.as_f64() as i128));
                        },
                        Ok(crate::const_eval::ConstValue::Str { data, .. })
                        | Ok(crate::const_eval::ConstValue::Bytes { data, .. }) => {
                            let elem = string_elem_ty(&e.ty());
                            imm_ops[idx] = Some(Operand::Str(data, elem));
                        },
                        Ok(crate::const_eval::ConstValue::Addr { name, offset: 0 }) => {
                            let obj_ty = match e.ty() {
                                Type::Ptr(q) => q.base.clone(),
                                other => other.clone(),
                            };
                            imm_ops[idx] = Some(Operand::SymAddr(name, obj_ty));
                        },
                        _ => {
                            self.unsupported(&format!(
                                "asm goto 立即数操作数不是链接期常量：{:?}",
                                asm_str
                            ));
                            return;
                        },
                    }
                }
                let mut input_ops: Vec<Operand> = Vec::with_capacity(inputs.len() + outputs.len());
                for (idx, e) in inputs.iter().enumerate() {
                    if let Some(op) = &imm_ops[idx] {
                        input_ops.push(op.clone());
                        continue;
                    }
                    let raw = input_constraints
                        .get(idx)
                        .map(String::as_str)
                        .unwrap_or("r");
                    if crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                        raw,
                        raw.contains('+'),
                    ) {
                        input_ops.push(self.lower_lvalue_addr(e, span));
                    } else {
                        input_ops.push(self.lower_expr(e));
                    }
                }
                let mut output_vars: Vec<Option<SsaVar>> = Vec::with_capacity(outputs.len());
                for (idx, out) in outputs.iter().enumerate() {
                    if output_constraints.get(idx).is_some_and(|c| c.contains('+')) {
                        let raw = output_constraints
                            .get(idx)
                            .map(String::as_str)
                            .unwrap_or("");
                        let addr_form = !matches!(out, Expr::Ident { .. })
                            || crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                                raw, true,
                            );
                        if addr_form {
                            input_ops.push(self.lower_lvalue_addr(out, span));
                        } else {
                            input_ops.push(self.lower_expr(out));
                        }
                    } else if !matches!(out, Expr::Ident { .. }) {
                        input_ops.push(self.lower_lvalue_addr(out, span));
                    }
                    let raw_out = output_constraints
                        .get(idx)
                        .map(String::as_str)
                        .unwrap_or("");
                    let (_, out_inout, _, _) =
                        crate::codegen::x86_64::Codegen::parse_asm_constraint_flags(raw_out);
                    let mem_out =
                        crate::codegen::shared::asm_constraints::constraint_prefers_memory(
                            raw_out, out_inout,
                        );
                    match out {
                        Expr::Ident { name, ty, .. }
                            if !mem_out && self.is_local_object(&name.name) =>
                        {
                            let v = SsaVar {
                                base: name.name.to_string(),
                                version: self.next_version(&name.name),
                                ty: ty.clone(),
                                span: span.clone(),
                            };
                            self.define(v.clone());
                            output_vars.push(Some(v));
                        },
                        _ => output_vars.push(None),
                    }
                }
                let labels: Vec<String> = goto_labels.iter().map(|l| l.name.to_string()).collect();
                for name in &labels {
                    self.label_bbs
                        .entry(name.clone())
                        .or_insert_with(|| self.func.unique_bb(&label_bb_name(name)));
                }
                self.emit(Inst {
                    dest: None,
                    kind: InstKind::InlineAsm {
                        asm_str: asm_str.clone(),
                        outputs: outputs.clone(),
                        output_names: output_names.clone(),
                        output_constraints: output_constraints.clone(),
                        output_vars,
                        inputs: input_ops,
                        input_names: input_names.clone(),
                        input_constraints: input_constraints.clone(),
                        clobbers: clobbers.clone(),
                        goto_labels: labels,
                        volatile: *volatile || outputs.is_empty(),
                        ty: Type::Void,
                    },
                    span: span.clone(),
                });
            },
            // `Stmt` 每新增一个变体都必须在这里明确表态。不加 `_` 兜底是为了让
            // 「漏建模」在编译期就报错，而不是变成一次静默的语句丢失。
        }
    }

    /// 处理 switch 语句: 密集 case 值生成 SwitchTable 终结符
    fn lower_switch(
        &mut self,
        expr: &Expr,
        cases: &[Case],
        prelude: &[BlockItem],
        _span: &crate::diagnostics::Span,
    ) {
        // 分离普通 case 和 default
        let mut normal_cases: Vec<&Case> = Vec::new();
        let mut default_case: Option<&Case> = None;
        for c in cases {
            if c.val.is_none() {
                default_case = Some(c);
            } else {
                normal_cases.push(c);
            }
        }
        if normal_cases.is_empty() {
            // 只有 default 或空 switch: 直接跳 default 或 exit
            let exit_bb = self.func.unique_bb("sw.exit");
            if let Some(def) = default_case {
                self.set_term(Terminator::Jump(exit_bb.clone()));
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    b.succs.push(exit_bb.clone());
                }
                self.lower_switch_prelude(prelude, exit_bb.clone());
                self.cur = exit_bb;
                self.lower_block(&def.body);
            } else {
                self.set_term(Terminator::Jump(exit_bb.clone()));
                if let Some(b) = self.func.blocks.get_mut(&self.cur) {
                    b.succs.push(exit_bb.clone());
                }
                self.lower_switch_prelude(prelude, exit_bb.clone());
                self.cur = exit_bb;
            }
            return;
        }
        let idx = self.lower_expr(expr);
        // switch 各 case 是 dispatch 的**并列分支**：每个 case 必须从同一份
        // dispatch 前状态起降，不能看到前一个 case 的定义。`pre` 同时是出口
        // 合并的可见变量集合（case 内新声明的变量不出 switch）。
        let pre = self.current.clone();
        // 创建 default BB
        let default_bb = self.func.unique_bb("sw.default");
        let exit_bb = self.func.unique_bb("sw.exit");
        self.join_targets.insert(exit_bb.clone());
        // 收集 case 值和目标 BB
        let mut values: Vec<i128> = Vec::new();
        let mut targets: Vec<String> = Vec::new();
        let mut case_bb_names: Vec<String> = Vec::with_capacity(normal_cases.len());
        for c in &normal_cases {
            let val = c.val.as_ref().unwrap();
            let iv = crate::const_eval::eval(val).unwrap_or(0);
            let case_bb = self.func.unique_bb(&format!("sw.case.{}", iv));
            if let Some(re) = &c.range_end {
                let hi = crate::const_eval::eval(re).unwrap_or(iv);
                if hi >= iv && hi - iv <= 256 {
                    for v in iv..=hi {
                        values.push(v);
                        targets.push(case_bb.clone());
                    }
                } else {
                    self.unsupported("switch range case too large");
                    return;
                }
            } else {
                values.push(iv);
                targets.push(case_bb.clone());
            }
            case_bb_names.push(case_bb);
        }
        // 设置 SwitchTable 终结符
        let mut all_succs: Vec<String> = case_bb_names.clone();
        all_succs.push(default_bb.clone());
        all_succs.sort();
        all_succs.dedup();
        self.set_term(Terminator::SwitchTable {
            idx,
            values: values.clone(),
            targets: targets.clone(),
            default: default_bb.clone(),
        });
        if let Some(b) = self.func.blocks.get_mut(&self.cur) {
            b.succs = all_succs;
        }
        // 设置 break 栈以便 case 内的 break 能跳出 switch
        let cleanup_depth = self.cleanup_scopes.len();
        self.break_stack.push(exit_bb.clone());
        self.break_cleanup_depth.push(cleanup_depth);
        // 生成每个 case BB, 顺序取**源码顺序**而不是「普通 case 在前、default 在后」。
        //
        // C 的空体标签 (`case A: case B: body`) 是一个共享分支: 没有终结语句的 A
        // 必须贯入文本上的下一个 case。旧实现把所有落空体接到 `sw.exit`, 于是
        // `case A: case B: return x;` 里的 A/B 完全跳过 body。语句位置的 switch
        // 有 `lower_switches_in_func` 先摊成 if 链并合并空体标签, 所以这条只在
        // 「内联体里的 switch」上暴露 —— 实测 Lua 的 `block_follow` 被内联进
        // `while` 条件后, `case TK_ELSE: case TK_ELSEIF: case TK_END: case TK_EOS:
        // return 1;` 的前三个标签读到上一轮的陈旧返回槽 (lua 报
        // `unexpected symbol near 'end'`)。
        //
        // 落空体的边一律接**源码顺序的下一支**（最后一支接 `sw.exit`）：
        //   * 空体标签不带任何定义，贯入只是块边，不引入版本依赖；
        //   * 非空体落空是真正的 fallthrough。严格重建通道看不到这类形态
        //     （`lower_switches_in_func` / `switch_ssa_dense_kept` 都拒收），
        //     但 analysis-only 通道会为它算基名活性：若仍把落空边接到
        //     `sw.exit`，上一支里定的值在活性表里不在下一支的 live-in 上，
        //     号就可能被另一个变量复用 ⇒ 静默错值。接上真实边后基名活性
        //     沿 `A → B` 传播，读到的就是定义过的那一路。
        //     analysis-only 不用版本名（不重建），所以不会出现「下一支读到
        //     未定义版本」。
        let mut src_order: Vec<(&String, &Block)> = Vec::new();
        {
            let mut ni = 0usize;
            for c in cases {
                if c.val.is_some() {
                    src_order.push((&case_bb_names[ni], &normal_cases[ni].body));
                    ni += 1;
                } else if default_case.is_some_and(|d| std::ptr::eq(d, c)) {
                    src_order.push((&default_bb, &c.body));
                }
            }
        }
        // prelude 在分派链之外（只有 goto 命中其中的标签才可达），块尾贯穿到源码
        // 顺序的第一支；它绝不能算 dispatch 块里的定义（否则里面声明的同名局部会
        // 提前 kill 外层变量的活性）。
        let first_case = src_order
            .first()
            .map(|(n, _)| (*n).clone())
            .unwrap_or_else(|| exit_bb.clone());
        self.lower_switch_prelude(prelude, first_case);
        for (k, (case_bb_name, body)) in src_order.iter().enumerate() {
            self.current = pre.clone();
            self.cur = (*case_bb_name).clone();
            if let Some(bb) = self.func.blocks.get_mut(case_bb_name.as_str()) {
                bb.preds.push(self.cur.clone());
            }
            self.lower_block(body);
            let cur = self.cur.clone();
            let fall_to = src_order
                .get(k + 1)
                .map(|(n, _)| (*n).clone())
                .unwrap_or_else(|| exit_bb.clone());
            if self
                .func
                .blocks
                .get(&cur)
                .is_some_and(|b| matches!(b.term, Terminator::Unreachable))
            {
                self.note_edge(&cur, &fall_to);
                if let Some(b) = self.func.blocks.get_mut(&cur) {
                    b.term = Terminator::Jump(fall_to.clone());
                    b.succs.push(fall_to);
                }
            }
        }
        // 无 default 时, 未命中任何 case 的取值直接出 switch (default BB 仍被
        // SwitchTable 引用, 必须自己带上边, 否则成了无前驱的 `Unreachable`)。
        if default_case.is_none()
            && self
                .func
                .blocks
                .get(&default_bb)
                .is_some_and(|b| matches!(b.term, Terminator::Unreachable))
        {
            self.note_edge(&default_bb, &exit_bb);
            if let Some(b) = self.func.blocks.get_mut(&default_bb) {
                b.term = Terminator::Jump(exit_bb.clone());
                b.succs.push(exit_bb.clone());
            }
        }
        self.break_stack.pop();
        self.break_cleanup_depth.pop();
        self.cur = exit_bb.clone();
        self.finish_join(&exit_bb, &pre);
    }

    /// switch 的 `prelude`（第一个 `case` 之前的声明/语句）：按 C 语义它在分派
    /// 链**之外** —— 分派直接跳到命中的 case，prelude 只有当 `goto` 命中其中的
    /// 标签（或控制流落入）时才执行，随后贯穿到 `fall_to`（源码顺序的第一支）。
    ///
    /// 单独建块 `sw.prelude` 而不是降进 dispatch 块：analysis-only 通道用基名活性
    /// 决定号复用，若把 prelude 的声明当成 dispatch 前的定义，同名的外层变量会在
    /// 这里被 kill（真实执行里 prelude 根本没跑，外层值还活着）⇒ 号被复用、静默
    /// 错值。独立块不是 dispatch 的后继，就不会污染 dispatch 点的活性。
    fn lower_switch_prelude(&mut self, prelude: &[BlockItem], fall_to: String) {
        if prelude.is_empty() {
            return;
        }
        let prelude_bb = self.func.unique_bb("sw.prelude");
        self.cur = prelude_bb;
        self.lower_items(prelude);
        let cur = self.cur.clone();
        if self
            .func
            .blocks
            .get(&cur)
            .is_some_and(|b| matches!(b.term, Terminator::Unreachable))
        {
            self.note_edge(&cur, &fall_to);
            if let Some(b) = self.func.blocks.get_mut(&cur) {
                b.term = Terminator::Jump(fall_to.clone());
                b.succs.push(fall_to);
            }
        }
    }

    fn emit_cleanup_entry(&mut self, entry: &(String, String, Type), span: &Span) {
        if !self.mir_mode {
            return;
        }
        let (name, fn_name, ty) = entry;
        let ptr_ty = Type::Ptr(TyBox::new(QualType::new(ty.clone())));
        let arg = Expr::AddrOf {
            e: Box::new(Expr::Ident {
                name: crate::ast::Ident {
                    name: crate::symbol::Sym::intern(name),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: ty.clone(),
            }),
            span: span.clone(),
            ty: ptr_ty.clone(),
        };
        let callee_ty =
            Type::Func(TyBox::new(QualType::new(Type::Void)), vec![QualType::new(ptr_ty)]);
        let callee = Expr::Ident {
            name: crate::ast::Ident {
                name: crate::symbol::Sym::intern(fn_name),
                span: span.clone(),
            },
            span: span.clone(),
            ty: callee_ty,
        };
        let call = Expr::Call {
            callee: Box::new(callee),
            args: vec![arg],
            span: span.clone(),
            ty: Type::Void,
        };
        let _ = self.lower_expr(&call);
    }

    fn emit_cleanup_entries(&mut self, entries: Vec<(String, String, Type)>, span: &Span) {
        for entry in entries.iter().rev() {
            self.emit_cleanup_entry(entry, span);
        }
    }

    fn emit_cleanup_scopes_since(&mut self, depth: usize, span: &Span) {
        if !self.mir_mode {
            return;
        }
        let depth = depth.min(self.cleanup_scopes.len());
        let scopes: Vec<Vec<(String, String, Type)>> = self.cleanup_scopes[depth..].to_vec();
        for scope in scopes.iter().rev() {
            for entry in scope.iter().rev() {
                self.emit_cleanup_entry(entry, span);
            }
        }
    }

    fn push_cleanup_entry(&mut self, entry: Option<(String, String, Type)>) {
        if let Some(entry) = entry {
            if let Some(scope) = self.cleanup_scopes.last_mut() {
                scope.push(entry);
            }
        }
    }

    fn lower_block(&mut self, b: &Block) {
        if !self.mir_mode {
            self.lower_items(&b.items);
            return;
        }
        self.cleanup_scopes.push(Vec::new());
        self.lower_items(&b.items);
        let entries = self.cleanup_scopes.pop().unwrap_or_default();
        self.emit_cleanup_entries(entries, &b.span);
    }

    /// 块内项目列表的降级（`lower_block` 与 `Expr::StmtExpr` 共用）。
    ///
    /// 拆出来而不是各自写一份：语句表达式的块靠它与普通块走**同一条**声明/语句
    /// 降级（`is_mem_only_object`、`PreservedDecl` 等旁路一处也不能少）。
    fn agg_path_expr(base: Expr, path: &[MirAggSeg], span: &Span) -> Expr {
        let mut cur = base;
        for seg in path {
            match seg {
                MirAggSeg::Field(name, ty) => {
                    cur = Expr::Member {
                        expr: Box::new(cur),
                        field: crate::ast::Ident {
                            name: crate::symbol::Sym::intern(name),
                            span: span.clone(),
                        },
                        span: span.clone(),
                        ty: ty.clone(),
                        is_arrow: false,
                    };
                },
                MirAggSeg::Index(idx, ty) => {
                    cur = Expr::Index {
                        arr: Box::new(cur),
                        idx: Box::new(Expr::Int {
                            v: *idx as i128,
                            span: span.clone(),
                            ty: Type::Int,
                        }),
                        span: span.clone(),
                        ty: ty.clone(),
                    };
                },
            }
        }
        cur
    }

    fn agg_base_ident(name: &str, ty: &Type, span: &Span) -> Expr {
        Expr::Ident {
            name: crate::ast::Ident {
                name: crate::symbol::Sym::intern(name),
                span: span.clone(),
            },
            span: span.clone(),
            ty: ty.clone(),
        }
    }

    fn lower_synthetic_assign(
        &mut self,
        base_name: &str,
        base_ty: &Type,
        path: &[MirAggSeg],
        rhs: Expr,
        span: &Span,
    ) -> bool {
        let base = Self::agg_base_ident(base_name, base_ty, span);
        let lhs = Self::agg_path_expr(base, path, span);
        let lty = path
            .last()
            .map(|s| s.ty().clone())
            .unwrap_or_else(|| base_ty.clone());
        let assign = Expr::Assign {
            op: BinOp::Add,
            l: Box::new(lhs),
            r: Box::new(rhs),
            span: span.clone(),
            ty: lty,
        };
        let _ = self.lower_expr(&assign);
        true
    }

    fn lower_agg_zero(
        &mut self,
        name: &str,
        base_ty: &Type,
        ty: &Type,
        path: &mut Vec<MirAggSeg>,
        span: &Span,
    ) -> bool {
        match ty {
            Type::Struct(_, fields, _, _, _) => {
                for f in fields.iter() {
                    if f.name.is_empty() {
                        continue;
                    }
                    path.push(MirAggSeg::Field(f.name.clone(), f.ty.clone()));
                    if !self.lower_agg_zero(name, base_ty, &f.ty, path, span) {
                        return false;
                    }
                    path.pop();
                }
                true
            },
            Type::Union(_, fields, _, _, _) => {
                let Some(f) = fields
                    .iter()
                    .filter(|f| !f.name.is_empty())
                    .max_by_key(|f| f.ty.size())
                    .cloned()
                else {
                    return false;
                };
                path.push(MirAggSeg::Field(f.name.clone(), f.ty.clone()));
                let ok = self.lower_agg_zero(name, base_ty, &f.ty, path, span);
                path.pop();
                ok
            },
            Type::Array(elem, crate::ast::ArraySize::Const(n)) => {
                if *n > 2048 {
                    return false;
                }
                let ety = elem.base.clone();
                for i in 0..*n {
                    path.push(MirAggSeg::Index(i, ety.clone()));
                    if !self.lower_agg_zero(name, base_ty, &ety, path, span) {
                        return false;
                    }
                    path.pop();
                }
                true
            },
            Type::Array(..) => false,
            Type::Vector(elem, n) => {
                if *n > 2048 {
                    return false;
                }
                let ety = elem.base.clone();
                for i in 0..*n {
                    path.push(MirAggSeg::Index(i, ety.clone()));
                    if !self.lower_agg_zero(name, base_ty, &ety, path, span) {
                        return false;
                    }
                    path.pop();
                }
                true
            },
            _ => {
                let zero = Expr::Cast {
                    ty: ty.clone(),
                    e: Box::new(Expr::Int {
                        v: 0,
                        span: span.clone(),
                        ty: Type::Int,
                    }),
                    span: span.clone(),
                };
                self.lower_synthetic_assign(name, base_ty, path, zero, span)
            },
        }
    }

    fn resolve_agg_designator(
        ty: &Type,
        d: &crate::ast::Designator,
        _span: &Span,
    ) -> Option<(Vec<MirAggSeg>, Option<usize>)> {
        use crate::ast::Designator;
        match d {
            Designator::Field(id) => {
                let (fields, _) = match ty {
                    Type::Struct(_, f, _, _, _) => (f, false),
                    Type::Union(_, f, _, _, _) => (f, true),
                    _ => return None,
                };
                let pos = fields.iter().position(|f| f.name == id.name.as_str())?;
                let f = &fields[pos];
                if f.name.is_empty() {
                    return None;
                }
                Some((vec![MirAggSeg::Field(f.name.clone(), f.ty.clone())], Some(pos)))
            },
            Designator::Index(e) => {
                let idx = match e {
                    Expr::Int { v, .. } if *v >= 0 => *v as usize,
                    _ => return None,
                };
                let elem_ty = match ty {
                    Type::Array(elem, _) | Type::Vector(elem, _) => elem.base.clone(),
                    _ => return None,
                };
                Some((vec![MirAggSeg::Index(idx, elem_ty)], None))
            },
            Designator::Chain(list) => {
                let mut out = Vec::new();
                let mut cur = ty.clone();
                let mut first_pos = None;
                for (i, part) in list.iter().enumerate() {
                    let (sub, pos) = Self::resolve_agg_designator(&cur, part, _span)?;
                    if i == 0 {
                        first_pos = pos;
                    }
                    let next = sub.last()?.ty().clone();
                    out.extend(sub);
                    cur = next;
                }
                Some((out, first_pos))
            },
            Designator::Range(..) => None,
        }
    }

    fn first_agg_leaf(ty: &Type) -> Option<(Vec<MirAggSeg>, Type)> {
        match ty {
            Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
                for f in fields.iter() {
                    if f.name.is_empty() {
                        if matches!(
                            f.ty,
                            Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                        ) {
                            if let Some(found) = Self::first_agg_leaf(&f.ty) {
                                return Some(found);
                            }
                        }
                        continue;
                    }
                    let seg = MirAggSeg::Field(f.name.clone(), f.ty.clone());
                    if matches!(
                        f.ty,
                        Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                    ) {
                        let (mut sub, leaf) = Self::first_agg_leaf(&f.ty)?;
                        let mut out = vec![seg];
                        out.append(&mut sub);
                        return Some((out, leaf));
                    }
                    return Some((vec![seg], f.ty.clone()));
                }
                None
            },
            Type::Array(elem, crate::ast::ArraySize::Const(n)) if *n > 0 => {
                let ety = elem.base.clone();
                let seg = MirAggSeg::Index(0, ety.clone());
                if matches!(
                    ety,
                    Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                ) {
                    let (mut sub, leaf) = Self::first_agg_leaf(&ety)?;
                    let mut out = vec![seg];
                    out.append(&mut sub);
                    return Some((out, leaf));
                }
                Some((vec![seg], ety))
            },
            Type::Vector(elem, n) if *n > 0 => {
                let ety = elem.base.clone();
                let seg = MirAggSeg::Index(0, ety.clone());
                if matches!(
                    ety,
                    Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                ) {
                    let (mut sub, leaf) = Self::first_agg_leaf(&ety)?;
                    let mut out = vec![seg];
                    out.append(&mut sub);
                    return Some((out, leaf));
                }
                Some((vec![seg], ety))
            },
            _ => None,
        }
    }

    fn apply_agg_init_list(
        &mut self,
        name: &str,
        base_ty: &Type,
        ty: &Type,
        path: &mut Vec<MirAggSeg>,
        inits: &[crate::ast::InitItem],
        span: &Span,
    ) -> bool {
        use crate::ast::InitItem;
        if let Type::Array(..) = ty {
            if inits.len() == 1 {
                if let InitItem::Expr(e) = &inits[0] {
                    if matches!(e, Expr::String { .. }) {
                        return self.lower_agg_init_value(name, base_ty, ty, path, e, span);
                    }
                }
            }
        }
        let mut cur = 0usize;
        if !self.apply_agg_init_list_from(name, base_ty, ty, path, inits, &mut cur, span) {
            return false;
        }
        cur == inits.len()
    }

    fn apply_agg_init_list_from(
        &mut self,
        name: &str,
        base_ty: &Type,
        ty: &Type,
        path: &mut Vec<MirAggSeg>,
        inits: &[crate::ast::InitItem],
        cur: &mut usize,
        span: &Span,
    ) -> bool {
        use crate::ast::{ArraySize, InitItem};
        match ty {
            Type::Struct(_, fields, _, _, _) => {
                let fields = fields.clone();
                let mut fi = 0usize;
                while *cur < inits.len() {
                    match &inits[*cur] {
                        InitItem::Designated { designator, value } => {
                            let Some((sub, pos)) =
                                Self::resolve_agg_designator(ty, designator, span)
                            else {
                                return false;
                            };
                            let target_ty = sub
                                .last()
                                .map(|s| s.ty().clone())
                                .unwrap_or_else(|| ty.clone());
                            let old_len = path.len();
                            path.extend(sub);
                            let ok = self
                                .lower_agg_init_value(name, base_ty, &target_ty, path, value, span);
                            path.truncate(old_len);
                            if !ok {
                                return false;
                            }
                            *cur += 1;
                            if let Some(p) = pos {
                                fi = fi.max(p + 1);
                            }
                        },
                        InitItem::Expr(e) => {
                            while fi < fields.len() && fields[fi].name.is_empty() {
                                fi += 1;
                            }
                            if fi >= fields.len() {
                                // GCC accepts excess initializers with a
                                // warning; the excess entries are ignored.
                                *cur = inits.len();
                                return true;
                            }
                            let f = fields[fi].clone();
                            fi += 1;
                            path.push(MirAggSeg::Field(f.name.clone(), f.ty.clone()));
                            let aggregate_field = matches!(
                                f.ty,
                                Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Array(..)
                                    | Type::Vector(..)
                            );
                            let braced = matches!(
                                e,
                                Expr::InitList { .. }
                                    | Expr::CompoundLit { .. }
                                    | Expr::String { .. }
                            );
                            let aggregate_expr = matches!(
                                e.ty(),
                                Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Array(..)
                                    | Type::Vector(..)
                            );
                            let ok = if aggregate_field && !braced && !aggregate_expr {
                                self.apply_agg_init_list_from(
                                    name, base_ty, &f.ty, path, inits, cur, span,
                                )
                            } else {
                                *cur += 1;
                                self.lower_agg_init_value(name, base_ty, &f.ty, path, e, span)
                            };
                            path.pop();
                            if !ok {
                                return false;
                            }
                        },
                    }
                }
                true
            },
            Type::Union(_, fields, _, _, _) => {
                let fields = fields.clone();
                if *cur >= inits.len() {
                    return true;
                }
                match &inits[*cur] {
                    InitItem::Designated { designator, value } => {
                        let Some((sub, _)) = Self::resolve_agg_designator(ty, designator, span)
                        else {
                            return false;
                        };
                        let target_ty = sub
                            .last()
                            .map(|s| s.ty().clone())
                            .unwrap_or_else(|| ty.clone());
                        let old_len = path.len();
                        path.extend(sub);
                        let ok =
                            self.lower_agg_init_value(name, base_ty, &target_ty, path, value, span);
                        path.truncate(old_len);
                        if !ok {
                            return false;
                        }
                        *cur = inits.len();
                        true
                    },
                    InitItem::Expr(e) => {
                        let Some(f) = fields.iter().find(|f| !f.name.is_empty()) else {
                            return false;
                        };
                        path.push(MirAggSeg::Field(f.name.clone(), f.ty.clone()));
                        let aggregate_field = matches!(
                            f.ty,
                            Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                        );
                        let braced = matches!(
                            e,
                            Expr::InitList { .. } | Expr::CompoundLit { .. } | Expr::String { .. }
                        );
                        let aggregate_expr = matches!(
                            e.ty(),
                            Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                        );
                        let ok = if aggregate_field && !braced && !aggregate_expr {
                            self.apply_agg_init_list_from(
                                name, base_ty, &f.ty, path, inits, cur, span,
                            )
                        } else {
                            *cur = inits.len();
                            self.lower_agg_init_value(name, base_ty, &f.ty, path, e, span)
                        };
                        path.pop();
                        ok
                    },
                }
            },
            Type::Vector(elem, n) => {
                let ety = elem.base.clone();
                let n = *n;
                let mut idx = 0usize;
                while *cur < inits.len() {
                    match &inits[*cur] {
                        InitItem::Designated { designator, value } => {
                            let Some((sub, _)) = Self::resolve_agg_designator(ty, designator, span)
                            else {
                                return false;
                            };
                            let target_ty = sub
                                .last()
                                .map(|s| s.ty().clone())
                                .unwrap_or_else(|| ety.clone());
                            let first_idx = match sub.first() {
                                Some(MirAggSeg::Index(i, _)) => Some(*i),
                                _ => None,
                            };
                            let old_len = path.len();
                            path.extend(sub);
                            let ok = self
                                .lower_agg_init_value(name, base_ty, &target_ty, path, value, span);
                            path.truncate(old_len);
                            if !ok {
                                return false;
                            }
                            *cur += 1;
                            if let Some(i) = first_idx {
                                idx = idx.max(i + 1);
                            }
                        },
                        InitItem::Expr(e) => {
                            if idx >= n {
                                *cur = inits.len();
                                return true;
                            }
                            let cur_idx = idx;
                            let aggregate_elem = matches!(
                                ety,
                                Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Array(..)
                                    | Type::Vector(..)
                            );
                            let braced = matches!(
                                e,
                                Expr::InitList { .. }
                                    | Expr::CompoundLit { .. }
                                    | Expr::String { .. }
                            );
                            let aggregate_expr = matches!(
                                e.ty(),
                                Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Array(..)
                                    | Type::Vector(..)
                            );
                            let ok;
                            if aggregate_elem && !braced && !aggregate_expr {
                                path.push(MirAggSeg::Index(cur_idx, ety.clone()));
                                ok = self.apply_agg_init_list_from(
                                    name, base_ty, &ety, path, inits, cur, span,
                                );
                                path.pop();
                            } else {
                                idx += 1;
                                path.push(MirAggSeg::Index(cur_idx, ety.clone()));
                                *cur += 1;
                                ok = self.lower_agg_init_value(name, base_ty, &ety, path, e, span);
                                path.pop();
                            }
                            if !ok {
                                return false;
                            }
                        },
                    }
                }
                true
            },
            Type::Array(elem, ArraySize::Const(n)) => {
                let ety = elem.base.clone();
                let mut idx = 0usize;
                while *cur < inits.len() {
                    match &inits[*cur] {
                        InitItem::Designated { designator, value } => {
                            let Some((sub, _)) = Self::resolve_agg_designator(ty, designator, span)
                            else {
                                return false;
                            };
                            let target_ty = sub
                                .last()
                                .map(|s| s.ty().clone())
                                .unwrap_or_else(|| ety.clone());
                            let first_idx = match sub.first() {
                                Some(MirAggSeg::Index(i, _)) => Some(*i),
                                _ => None,
                            };
                            let old_len = path.len();
                            path.extend(sub);
                            let ok = self
                                .lower_agg_init_value(name, base_ty, &target_ty, path, value, span);
                            path.truncate(old_len);
                            if !ok {
                                return false;
                            }
                            *cur += 1;
                            if let Some(i) = first_idx {
                                idx = idx.max(i + 1);
                            }
                        },
                        InitItem::Expr(e) => {
                            if idx >= *n {
                                *cur = inits.len();
                                return true;
                            }
                            let cur_idx = idx;
                            let aggregate_elem = matches!(
                                ety,
                                Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Array(..)
                                    | Type::Vector(..)
                            );
                            let braced = matches!(
                                e,
                                Expr::InitList { .. }
                                    | Expr::CompoundLit { .. }
                                    | Expr::String { .. }
                            );
                            let aggregate_expr = matches!(
                                e.ty(),
                                Type::Struct(..)
                                    | Type::Union(..)
                                    | Type::Array(..)
                                    | Type::Vector(..)
                            );
                            let ok;
                            if aggregate_elem && !braced && !aggregate_expr {
                                path.push(MirAggSeg::Index(cur_idx, ety.clone()));
                                ok = self.apply_agg_init_list_from(
                                    name, base_ty, &ety, path, inits, cur, span,
                                );
                                path.pop();
                            } else {
                                idx += 1;
                                path.push(MirAggSeg::Index(cur_idx, ety.clone()));
                                *cur += 1;
                                ok = self.lower_agg_init_value(name, base_ty, &ety, path, e, span);
                                path.pop();
                            }
                            if !ok {
                                return false;
                            }
                        },
                    }
                }
                true
            },
            _ => {
                if *cur >= inits.len() {
                    return true;
                }
                match &inits[*cur] {
                    InitItem::Expr(e) => {
                        *cur += 1;
                        self.lower_synthetic_assign(name, base_ty, path, e.clone(), span)
                    },
                    InitItem::Designated { .. } => false,
                }
            },
        }
    }

    fn lower_agg_copy(
        &mut self,
        dst_name: &str,
        base_ty: &Type,
        dst_ty: &Type,
        src_expr: &Expr,
        _src_ty: &Type,
        path: &mut Vec<MirAggSeg>,
        span: &Span,
    ) -> bool {
        match dst_ty {
            Type::Struct(_, fields, _, _, _) => {
                for f in fields.iter() {
                    if f.name.is_empty() {
                        return false;
                    }
                    path.push(MirAggSeg::Field(f.name.clone(), f.ty.clone()));
                    let ok = self
                        .lower_agg_copy(dst_name, base_ty, &f.ty, src_expr, _src_ty, path, span);
                    path.pop();
                    if !ok {
                        return false;
                    }
                }
                true
            },
            Type::Union(_, fields, _, _, _) => {
                let Some(f) = fields
                    .iter()
                    .filter(|f| !f.name.is_empty())
                    .max_by_key(|f| f.ty.size())
                    .cloned()
                else {
                    return false;
                };
                path.push(MirAggSeg::Field(f.name.clone(), f.ty.clone()));
                let ok =
                    self.lower_agg_copy(dst_name, base_ty, &f.ty, src_expr, _src_ty, path, span);
                path.pop();
                ok
            },
            Type::Array(elem, crate::ast::ArraySize::Const(n)) => {
                if *n > 2048 {
                    return false;
                }
                let ety = elem.base.clone();
                for i in 0..*n {
                    path.push(MirAggSeg::Index(i, ety.clone()));
                    let ok =
                        self.lower_agg_copy(dst_name, base_ty, &ety, src_expr, _src_ty, path, span);
                    path.pop();
                    if !ok {
                        return false;
                    }
                }
                true
            },
            Type::Array(..) => false,
            Type::Vector(elem, n) => {
                if *n > 2048 {
                    return false;
                }
                let ety = elem.base.clone();
                for i in 0..*n {
                    path.push(MirAggSeg::Index(i, ety.clone()));
                    let ok =
                        self.lower_agg_copy(dst_name, base_ty, &ety, src_expr, _src_ty, path, span);
                    path.pop();
                    if !ok {
                        return false;
                    }
                }
                true
            },
            _ => {
                let lhs_base = Self::agg_base_ident(dst_name, base_ty, span);
                let lhs = Self::agg_path_expr(lhs_base, path, span);
                let rhs = Self::agg_path_expr(src_expr.clone(), path, span);
                let assign = Expr::Assign {
                    op: BinOp::Add,
                    l: Box::new(lhs),
                    r: Box::new(rhs),
                    span: span.clone(),
                    ty: dst_ty.clone(),
                };
                let _ = self.lower_expr(&assign);
                true
            },
        }
    }

    fn lower_agg_init_value(
        &mut self,
        name: &str,
        base_ty: &Type,
        ty: &Type,
        path: &mut Vec<MirAggSeg>,
        init: &Expr,
        span: &Span,
    ) -> bool {
        if matches!(ty, Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)) {
            match init {
                Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                    self.apply_agg_init_list(name, base_ty, ty, path, inits, span)
                },
                Expr::String { data, .. } => {
                    let Type::Array(elem, crate::ast::ArraySize::Const(n)) = ty else {
                        return false;
                    };
                    if elem.base.size() != 1 {
                        return false;
                    }
                    let ety = elem.base.clone();
                    let take = (*n).min(data.len());
                    for (i, b) in data.iter().take(take).enumerate() {
                        path.push(MirAggSeg::Index(i, ety.clone()));
                        let ch = Expr::Char {
                            v: *b as i128,
                            span: span.clone(),
                            ty: ety.clone(),
                        };
                        let ok = self.lower_synthetic_assign(name, base_ty, path, ch, span);
                        path.pop();
                        if !ok {
                            return false;
                        }
                    }
                    true
                },
                Expr::Ident { .. }
                | Expr::Member { .. }
                | Expr::Index { .. }
                | Expr::Deref { .. } => {
                    let src_ty = init.ty();
                    let mut p = path.clone();
                    self.lower_agg_copy(name, base_ty, ty, init, &src_ty, &mut p, span)
                },
                _ => {
                    if self.mir_mode {
                        if matches!(
                            ty,
                            Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                        ) && !matches!(
                            init.ty(),
                            Type::Struct(..) | Type::Union(..) | Type::Array(..) | Type::Vector(..)
                        ) {
                            if let Some((sub, leaf)) = Self::first_agg_leaf(ty) {
                                let old_len = path.len();
                                path.extend(sub);
                                let ok = self
                                    .lower_agg_init_value(name, base_ty, &leaf, path, init, span);
                                path.truncate(old_len);
                                return ok;
                            }
                        }
                        self.lower_synthetic_assign(name, base_ty, path, init.clone(), span)
                    } else {
                        false
                    }
                },
            }
        } else {
            self.lower_synthetic_assign(name, base_ty, path, init.clone(), span)
        }
    }

    fn lower_agg_decl_init(&mut self, name: &str, ty: &Type, init: &Expr, span: &Span) -> bool {
        let need_zero =
            matches!(init, Expr::InitList { .. } | Expr::CompoundLit { .. } | Expr::String { .. });
        let mut path = Vec::new();
        if need_zero && !self.lower_agg_zero(name, ty, ty, &mut path, span) {
            return false;
        }
        if matches!(init, Expr::InitList { .. } | Expr::CompoundLit { .. }) {
            if let Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } = init {
                return self.apply_agg_init_list(name, ty, ty, &mut path, inits, span);
            }
        }
        self.lower_agg_init_value(name, ty, ty, &mut path, init, span)
    }

    fn lower_items(&mut self, items: &[BlockItem]) {
        for item in items {
            match item {
                BlockItem::Stmt(s) => self.lower_stmt(s),
                BlockItem::Decl(Decl::Var(v)) => {
                    // extern 声明引用全局符号, 不创建 SSA 局部变量
                    if v.is_extern {
                        continue;
                    }
                    let cleanup_entry = if self.mir_mode {
                        v.cleanup_fn
                            .as_ref()
                            .map(|f| (v.name.name.to_string(), f.clone(), v.ty.clone()))
                    } else {
                        None
                    };
                    if cleanup_entry.is_some() {
                        self.addr_taken.insert(v.name.name.to_string());
                    }
                    let is_agg = matches!(
                        v.ty,
                        Type::Array(..) | Type::Struct(..) | Type::Union(..) | Type::Vector(..)
                    );
                    let scalar_brace_init = if self.mir_mode && !is_agg {
                        match v.init.as_ref() {
                            Some(Expr::InitList { inits, .. }) => {
                                if inits.is_empty() {
                                    Some(Expr::Int {
                                        v: 0,
                                        span: v.span.clone(),
                                        ty: v.ty.clone(),
                                    })
                                } else if inits.len() == 1 {
                                    match &inits[0] {
                                        crate::ast::InitItem::Expr(e) => Some(e.clone()),
                                        _ => None,
                                    }
                                } else {
                                    None
                                }
                            },
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let init_ref = scalar_brace_init.as_ref().or(v.init.as_ref());
                    if self.mir_mode && is_agg {
                        if let Some(init) = init_ref {
                            let v_0 = SsaVar {
                                base: v.name.name.to_string(),
                                version: self.next_version(&v.name.name),
                                ty: v.ty.clone(),
                                span: v.span.clone(),
                            };
                            self.define(v_0);
                            if !self.lower_agg_decl_init(&v.name.name, &v.ty, init, &v.span) {
                                self.unsupported("聚合局部初始化无法在 MIR 模式下降级");
                            }
                            self.push_cleanup_entry(cleanup_entry.clone());
                            continue;
                        }
                    }
                    // 检查初始化式是否包含 SSA 无法表示的模式 (复合字面量/初始化列表)
                    let has_complex_init = !self.mir_mode
                        && init_ref.is_some_and(|init| {
                            matches!(init, Expr::CompoundLit { .. } | Expr::InitList { .. })
                        });
                    if has_complex_init {
                        // 保留原始声明,不做 SSA 化
                        self.emit(Inst {
                            dest: None,
                            kind: InstKind::PreservedDecl { var: (**v).clone() },
                            span: v.span.clone(),
                        });
                        // 仍然定义变量以便后续使用
                        let v_0 = SsaVar {
                            base: v.name.name.to_string(),
                            version: self.next_version(&v.name.name),
                            ty: v.ty.clone(),
                            span: v.span.clone(),
                        };
                        self.define(v_0);
                    } else if self.is_mem_only_object(&v.name.name, &v.ty) {
                        // 被取址的标量局部: 声明处的初始化也必须落到内存, 否则
                        // `int acc = 0; int *p = &acc;` 里 `*p` 读到未初始化槽位。
                        // 不开 SSA 版本 (后续读写均走内存路径)。
                        if let Some(init) = init_ref {
                            let ro = self.lower_expr(init);
                            self.store_to_named_object(
                                &v.name.name,
                                &v.ty,
                                ro,
                                &v.span,
                                v.quals.is_volatile(),
                            );
                        }
                    } else if let Some(init) = init_ref {
                        let v_0 = SsaVar {
                            base: v.name.name.to_string(),
                            version: self.next_version(&v.name.name),
                            ty: v.ty.clone(),
                            span: v.span.clone(),
                        };
                        // Lower init expr directly into the declared variable
                        // to avoid creating unnecessary SSA temporaries.
                        self.lower_expr_into(init, v_0.clone());
                        self.define(v_0);
                    } else {
                        let v_0 = SsaVar {
                            base: v.name.name.to_string(),
                            version: self.next_version(&v.name.name),
                            ty: v.ty.clone(),
                            span: v.span.clone(),
                        };
                        self.define(v_0);
                    }
                    self.push_cleanup_entry(cleanup_entry);
                },
                _ => {},
            }
        }
    }
}

/// 构建一个函数的 SSA IR。
///
/// 为什么要跑两遍: 「本函数哪些对象被取址」是一条**全函数**别名事实, 而 C 允许
/// 在读写之前很远的地方才出现 `&x` (甚至在读之后), 单遇构建无法预知。第一遍只为了
/// 收集事实: 直接读它发射的 `InstKind::AddrOf { base }` —— 与第二遍走的是同一份
/// lowering, 因此不可能漏掉某种 AST 形态 (手写 AST 扫描则必须对 `Expr` 穷举)。
/// 没出现任何取址 (绝大多数函数) 时直接用第一遍结果, 不付出额外构建代价。
pub fn build_from_func(f: &FuncDecl) -> Option<Function> {
    build_from_func_mode(f, false)
}

/// 非结构化函数的构建入口（`ssa::regalloc` 的 analysis-only 通道）。
///
/// 与 [`build_from_func`] 唯一的差别：不因「急切求值」退避。那些退避的
/// 危害在重建后的产物上（`Select` 两分支都执行 / `&&` 右操作数无条件求值），
/// 而这条通道不重建、不产代码 —— 见 `Builder::analysis_only`。
///
/// 两遍构建（探针 + 取址副作用）照旧：`addr_taken` 决定哪些局部走内存，
/// 这条事实在 analysis-only 上同样是活性与家的输入。
pub fn build_from_func_analysis(f: &FuncDecl) -> Option<Function> {
    build_from_func_mode(f, true)
}

/// MIR backend entry: like [`build_from_func`], but automatically retries
/// impure `&&`/`||`/`?:` with explicit CFG lowering (and allows loops) because
/// MIR consumes the CFG directly instead of rebuilding a structured AST.
pub fn build_from_func_mir(f: &FuncDecl) -> Option<Function> {
    build_from_func_mir_with_tables(f, None, None)
}

/// MIR entry with optional static jump-table label map (mangled symbol ->
/// source `&&label` names) so each computed-goto dispatch only has its own
/// table targets as CFG successors.
pub fn build_from_func_mir_with_tables(
    f: &FuncDecl,
    table_labels: Option<&HashMap<String, Vec<String>>>,
    volatile_globals: Option<&HashSet<String>>,
) -> Option<Function> {
    let addr_taken: FastStrSet = f
        .body
        .as_ref()
        .map(crate::ast_gvn::ssa_addr_escaped_names)
        .unwrap_or_default()
        .into_iter()
        .collect();
    // MIR consumes the CFG directly, so there is no structured-rebuild cost to
    // bail out on: build impure ?:/&&/|| as explicit CFG on the first pass
    // instead of paying for a failed strict build and a second lowering.
    let mut bail_cond = false;
    if let Some(func) = build_ssa_once(
        f,
        addr_taken.clone(),
        false,
        true,
        true,
        table_labels,
        volatile_globals,
        &mut bail_cond,
    ) {
        return Some(func);
    }
    // Retry on a private clone after fixing shapes that only the structured
    // AST rebuilder cares about: same-name locals with different types and
    // fallthrough switches.  MIR consumes the SSA CFG directly.
    let mut owned = f.clone();
    let mut changed = false;
    let (all_conflicts, needs_switch_lower) = {
        let body = owned.body.as_ref()?;
        let mut names = crate::ssa::ir::OrderedNameSet::new();
        let mut types: FastStrMap<crate::ast::Type> = Default::default();
        let mut quals: FastStrMap<crate::ast::QualifierFlags> = Default::default();
        let mut regs: FastStrMap<String> = Default::default();
        let mut first_conflict = None;
        let mut all_conflicts: Vec<String> = Vec::new();
        collect_local_decls(
            &body.items,
            &mut names,
            &mut types,
            &mut quals,
            &mut regs,
            &mut first_conflict,
            &mut all_conflicts,
        );
        let needs_switch_lower = matches!(
            crate::ssa::structure::structured_reject(body).as_deref(),
            Some(why) if why.starts_with("switch")
        );
        (all_conflicts, needs_switch_lower)
    };
    let _ = &all_conflicts;
    if needs_switch_lower {
        crate::ssa::structure::lower_fallthrough_switches_for_ssa_in_func(&mut owned);
        changed = true;
    }
    if !changed {
        return None;
    }
    let mut bail_cond = false;
    if let Some(func) = build_ssa_once(
        &owned,
        addr_taken,
        false,
        true,
        true,
        table_labels,
        volatile_globals,
        &mut bail_cond,
    ) {
        return Some(func);
    }
    None
}

/// 测试/诊断入口：强制用「短路/三元 → 显式 CFG」的严格重试档构建一次。
/// 生产路径只在 `DCC_IF_COND_CFG=1` 且首次严格构建因 cond bail 时调用。
#[cfg(test)]
pub(crate) fn build_from_func_cond_cfg(f: &FuncDecl) -> Option<Function> {
    let mut cond_bail = false;
    build_ssa_once(f, FastStrSet::default(), false, true, false, None, None, &mut cond_bail)
}

fn build_from_func_mode(f: &FuncDecl, analysis_only: bool) -> Option<Function> {
    // 取址集合直接从 AST/事实集算，不再先整遍构建「探针 IR」。
    // 旧实现先 build 一遍只为了收 `InstKind::AddrOf`，有任一取址时再完整 build
    // 第二遍；严格派发函数两遍都带全量 loop-phi 插入，单 `sqlite3VdbeExec` 就吃掉
    // ~12 s。`addr_escaped_names` 与 builder 的 `Expr::AddrOf` 同源（AST 穷举），
    // 事实集再补 `PreservedDecl` 的 `&x`；volatile 标量局部即使源码不写 `&`，
    // builder 也会发 `AddrOf`，这里按限定符补进同一个集合，布局与旧真实遍一致。
    let addr_taken: FastStrSet = f
        .body
        .as_ref()
        .map(crate::ast_gvn::ssa_addr_escaped_names)
        .unwrap_or_default()
        .into_iter()
        .collect();
    // Volatile local names are added after `collect_local_decls` inside
    // `build_ssa_once` (same traversal fills `func.local_quals`), avoiding a
    // second whole-AST declarations pass per function.
    build_ssa(f, addr_taken, analysis_only, None)
}

/// 给「没能降级的表达式」一个可读的形态名（只用于诊断文本，不参与判据）。
/// 列出的就是 catch-all 实际会碰到的变体；其余一律报「未列举形态」。
fn expr_shape(e: &Expr) -> &'static str {
    match e {
        Expr::ComplexLit { .. } | Expr::ComplexIntLit { .. } => "_Complex 字面量",
        Expr::Real { .. } | Expr::Imag { .. } => "__real__/__imag__",
        Expr::VaArg { .. } => "va_arg",
        Expr::CompoundLit { .. } => "复合字面量",
        Expr::InitList { .. } => "初始化列表",
        Expr::StmtExpr { .. } => "语句表达式 ({...})",
        Expr::LabelAddr { .. } => "label 地址",
        _ => "未列举形态",
    }
}

fn build_ssa(
    f: &FuncDecl,
    addr_taken: FastStrSet,
    analysis_only: bool,
    volatile_globals: Option<&HashSet<String>>,
) -> Option<Function> {
    let mut bail_cond = false;
    if let Some(func) = build_ssa_once(
        f,
        addr_taken.clone(),
        analysis_only,
        false,
        false,
        None,
        volatile_globals,
        &mut bail_cond,
    ) {
        return Some(func);
    }
    if !analysis_only && bail_cond && if_cond_cfg_retry_for(f) {
        let allowed = std::env::var("DCC_IF_COND_ONLY")
            .ok()
            .map(|v| v.split(',').map(str::trim).any(|n| f.name.name == n))
            .unwrap_or(true);
        // 含循环的函数默认不做完整重建：循环内多块条件现在由 loop-local merge
        // 合并（不再把尾巴按路径复制指数份），但每个短路区域仍会物化独立结果
        // 局部，SQLite 整 TU 的尺寸/编译时间代价尚未过门；显式实验档才放行，
        // 默认走 `run_ssa_passes` 的 analysis-only 家回填。
        let loops = f
            .body
            .as_ref()
            .is_some_and(crate::ssa::structure::body_has_loop);
        let allow_loops = std::env::var("DCC_IF_COND_LOOPS").as_deref() == Ok("1")
            || crate::ssa::structure::dispatch_struct_rebuild_enabled();
        if allowed && (!loops || allow_loops) {
            let mut retry_cond = false;
            if let Some(mut func) = build_ssa_once(
                f,
                addr_taken,
                analysis_only,
                true,
                false,
                None,
                volatile_globals,
                &mut retry_cond,
            ) {
                // 短路/三元现在是真 CFG（结果落在真局部 + 汇合 phi），结构化重建能
                // 表达。只有显式实验档才退回平面化直译（用于 A/B 与定位）。
                if std::env::var("DCC_IF_COND_FLAT").as_deref() == Ok("1") {
                    func.force_flat = true;
                }
                if std::env::var("DCC_SSA_BAIL").is_ok() {
                    eprintln!(
                        "[SSA] {} 条件短路重试成功（{}）",
                        f.name.name,
                        if func.force_flat { "force_flat" } else { "structured" }
                    );
                }
                return Some(func);
            }
        }
    }
    None
}

/// L3：从静态跳表的 `&&label` 表项算出 `goto *表[下标]` 的真实目标 BB 集。
///
/// 两个必要条件（`ast_dispatch` 一次遍历给出，不另起一份 walker）：
///   * 本函数每一处 `goto *expr` 都是 `goto *表[idx]` 形态 —— 否则运行期指针
///     可能落在任意标号上，目标集不可枚举；
///   * 至少有一个 `&&label` 表项，且每个表项都在本函数的 `label_bbs` 里有 BB。
/// 任一不满足 ⇒ 返回 `None`，调用方回退到「全部 label BB」的保守集。
fn precise_dispatch_targets(f: &FuncDecl, builder: &Builder) -> Option<Vec<String>> {
    if !crate::ssa::structure::dispatch_targets_enabled() {
        return None;
    }
    let body = f.body.as_ref()?;
    let facts = crate::ast_dispatch::collect(body);
    if !facts.any_indirect_goto
        || !facts.all_indirect_gotos_are_tables
        || facts.label_addrs.is_empty()
    {
        return None;
    }
    let mut out = Vec::with_capacity(facts.label_addrs.len());
    for name in &facts.label_addrs {
        out.push(builder.label_bbs.get(name)?.clone());
    }
    Some(out)
}

/// Resolve the exact label-BB targets for one `goto *table[idx]` dispatch.
/// Returns None to fall back to the conservative all-labels target set when
/// the target expression does not directly index a known static label table.
fn dispatch_targets_for(
    func: &Function,
    target: &Operand,
    table_labels: &HashMap<String, Vec<String>>,
    label_bbs: &FastStrMap<String>,
) -> Option<Vec<String>> {
    let Operand::Var(tv) = target else {
        return None;
    };
    let mut labels: Option<&Vec<String>> = None;
    for bb in func.blocks.values() {
        for inst in &bb.insts {
            if inst.dest.as_ref() != Some(tv) {
                continue;
            }
            if let InstKind::IndexLoad {
                arr: Operand::SymAddr(sym, _),
                ..
            } = &inst.kind
            {
                labels = table_labels.get(sym);
            }
        }
    }
    let labels = labels?;
    let mut out: Vec<String> = Vec::with_capacity(labels.len());
    for raw in labels {
        let src = raw.strip_prefix(LABEL_BB_PREFIX).unwrap_or(raw.as_str());
        let bb = label_bbs
            .get(src)
            .cloned()
            .or_else(|| {
                let cand = label_bb_name(src);
                func.blocks.contains_key(&cand).then_some(cand)
            })
            .or_else(|| {
                let pref = format!("{}{}", LABEL_BB_PREFIX, raw);
                func.blocks.contains_key(&pref).then_some(pref)
            })?;
        out.push(bb);
    }
    out.sort();
    out.dedup();
    Some(out)
}

fn build_ssa_once(
    f: &FuncDecl,
    mut addr_taken: FastStrSet,
    analysis_only: bool,
    if_cond_cfg: bool,
    mir_mode: bool,
    table_labels: Option<&HashMap<String, Vec<String>>>,
    volatile_globals: Option<&HashSet<String>>,
    bail_cond: &mut bool,
) -> Option<Function> {
    // 诊断探针：`DCC_SSA_BUILD_COUNT=1` 时按函数名统计本函数被构建了几次 IR
    // （探针遍 + 真实遍 + analysis 遍 + cond-cfg 重试遍）。只读诊断，不进产物。
    static BUILD_COUNT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *BUILD_COUNT.get_or_init(|| std::env::var_os("DCC_SSA_BUILD_COUNT").is_some()) {
        crate::pass_probe::count_build(&f.name.name);
    }
    // L3 严格通道：先探测同名异型局部；有冲突就克隆一份 AST 按词法作用域
    // 唯一化（原 f 不动，作废退路仍保留原形）。只对含 computed goto 的函数启用，
    // 不会改变其它函数的产物字节。
    let dispatch_struct_fn = crate::ssa::structure::dispatch_struct_rebuild_enabled()
        && f.body
            .as_ref()
            .is_some_and(|b| crate::ast_dispatch::collect(b).any_indirect_goto);
    let renamed_owned = if !analysis_only && dispatch_struct_fn {
        if let Some(body0) = f.body.as_ref() {
            let mut tmp_names = crate::ssa::ir::OrderedNameSet::new();
            let mut tmp_types: FastStrMap<crate::ast::Type> = Default::default();
            let mut tmp_quals: FastStrMap<crate::ast::QualifierFlags> = Default::default();
            let mut tmp_regs: FastStrMap<String> = Default::default();
            let mut first_conflict = None;
            let mut all_conflicts: Vec<String> = Vec::new();
            collect_local_decls(
                &body0.items,
                &mut tmp_names,
                &mut tmp_types,
                &mut tmp_quals,
                &mut tmp_regs,
                &mut first_conflict,
                &mut all_conflicts,
            );
            let needs_switch_lower = matches!(
                crate::ssa::structure::structured_reject(body0).as_deref(),
                Some(why) if why.starts_with("switch")
            );
            if all_conflicts.is_empty() && !needs_switch_lower {
                None
            } else {
                let mut owned = f.clone();
                if needs_switch_lower {
                    crate::ssa::structure::lower_fallthrough_switches_for_ssa_in_func(&mut owned);
                }
                if !all_conflicts.is_empty() {
                    let conflicts: HashSet<String> = all_conflicts.into_iter().collect();
                    if let Some(b) = owned.body.as_mut() {
                        crate::ssa::scope_rename::rename_conflicting_locals(b, &conflicts);
                    }
                }
                Some(owned)
            }
        } else {
            None
        }
    } else {
        None
    };
    let f = renamed_owned.as_ref().unwrap_or(f);
    let body = f.body.as_ref()?;
    // analysis-only 通道（不重建、只回填寄存器家）可以接受语句位置的 `switch`：
    // 家是**按基名独占**的（`shared_slots == false`），绑定的正确性只要求「同一个
    // 变量的所有读写都走同一个号」，不依赖 IR 的逐点活性。`lower_switch` 已经
    // 把 case 建成 `SwitchTable` 并维护 `break` 栈；真正的 fallthrough / prelude
    // 在 IR 里并不精确，但那只影响候选的活性精度（少绑一个，不会绑错）。
    // 严格重建通道不能吃这份近似：上面已把剩余 switch 降成标签+goto；若仍有
    // 未列举 switch（降级残留），拒收回 AST 原形而不是静默丢 fallthrough。
    let switch_analysis = analysis_only
        && ssa_switch_analysis_enabled()
        && matches!(
            crate::ssa::structure::structured_reject(body).as_deref(),
            Some(why) if why.starts_with("switch")
        );
    let body_structured = if mir_mode {
        crate::ssa::structure::structured_reject_mir(body).is_none()
    } else {
        is_structured(body)
    };
    if !body_structured && !switch_analysis {
        if std::env::var("DCC_SSA_BAIL").is_ok() {
            let why = if mir_mode {
                crate::ssa::structure::structured_reject_mir(body)
            } else {
                crate::ssa::structure::structured_reject(body)
            }
            .unwrap_or_else(|| "未列举形态".to_string());
            eprintln!("[SSA] {} 不进管线：{why}", f.name.name);
        }
        return None;
    }
    let _s_decls = crate::pass_probe::span("run_ssa_passes#build_decls");
    let mut func = Function::new(f.name.name.to_string(), f.ret_ty.clone(), f.span.clone());
    func.is_cold = f.is_cold;
    func.is_hot = f.is_hot;
    func.is_noreturn = f.is_noreturn;
    // Collect original local variable names, types, and qualifiers for rebuild_block
    let mut decl_type_conflict: Option<String> = None;
    let mut all_decl_conflicts: Vec<String> = Vec::new();
    collect_local_decls(
        &body.items,
        &mut func.original_locals,
        &mut func.local_types,
        &mut func.local_quals,
        &mut func.local_register_names,
        &mut decl_type_conflict,
        &mut all_decl_conflicts,
    );
    drop(_s_decls);
    // 同名局部被不同类型重复声明：SSA 按基名建版本，重建只能发一条声明，无法
    // 同时表达两种宽度/符号。整函数退回 AST 通路（与局部 register asm 同一处置）。
    //
    // **只拦重建通道**：analysis-only 不重建，只算活性/家，而 regalloc 的准入
    // 本身已经把「遮蔽且类型不同」的基名拒绑（`shadowed-with-different-type`）。
    // 在这里连 analysis-only 一起拦，会让 `luaV_execute` 这种 computed-goto 大函数
    // 丢掉整份家信息（实测 Lua heavy 负载 +11%）。
    if let Some(name) = decl_type_conflict.filter(|_| !analysis_only && !mir_mode) {
        if std::env::var("DCC_SSA_BAIL").is_ok() {
            eprintln!(
                "[SSA] {} 不进管线：局部 `{name}` 被不同类型重复声明（遮蔽），SSA 按基名无法共存",
                f.name.name
            );
        }
        return None;
    }
    // 含局部 `register ... asm("...")` 声明的函数不进 SSA：显式寄存器家是用户写死的
    // ABI 约定，而重建声明时 `register_name` 被清空、只有 GP 池号（rbx/r12/r14/r15）
    // 会在 `apply_bindings` 里补回，其余绑定静默蒸发成任意分配号。
    // 内核 `do_get_user_call` 的 `__val_gu asm("dx")` 是硬 ABI：值寄存器被换掉后
    // `get_user_arg_ptr` 读到的 argv 指针是残值 ⇒ execve 全量 EFAULT（实测）。
    // AST 通路对同一份源码发射正确（-O0 输出 RDX，已对照 gcc 验证）。
    if !func.local_register_names.is_empty() {
        if std::env::var("DCC_SSA_BAIL").is_ok() {
            let mut names: Vec<String> = func
                .local_register_names
                .iter()
                .map(|(v, r)| format!("{v}=asm(\"{r}\")"))
                .collect();
            names.sort();
            eprintln!(
                "[SSA] {} 不进管线：局部 register asm 绑定（SSA 不建模显式寄存器家）: {}",
                f.name.name,
                names.join(", ")
            );
        }
        return None;
    }
    for (name, q) in &func.local_quals {
        if q.is_volatile() {
            addr_taken.insert(name.clone());
        }
    }
    let mut builder = Builder::new(func, addr_taken, analysis_only);
    if let Some(vg) = volatile_globals {
        builder.volatile_globals = vg.clone();
    }
    builder.if_cond_cfg = if_cond_cfg;
    builder.mir_mode = mir_mode;
    for p in &f.params {
        if let Some(n) = &p.name {
            let v = SsaVar {
                base: n.name.to_string(),
                version: 0,
                ty: p.ty.clone(),
                span: p.span.clone(),
            };
            builder.func.params.push(v.clone());
            // Store parameter qualifiers for alias analysis (restrict)
            builder.func.param_quals.insert(n.name.to_string(), p.quals);
            builder.define(v);
        }
    }
    {
        let _s_lower = crate::pass_probe::span("run_ssa_passes#build_lower");
        builder.lower_block(body);
    }
    // 有任何表达式没能忠实降级 ⇒ 放弃整个函数的 SSA 化，该函数留在 AST 通道上。
    // 诊断窗口：`DCC_SSA_BAIL=1` 打印函数名与原因（丢优化与拿到错值在产物上很像，
    // 没有原因就只能猜，同 `DCC_PIPE_DUMP` 的理由）。
    if let Some(why) = builder.bail.take() {
        *bail_cond = builder.bail_cond;
        if std::env::var("DCC_SSA_BAIL").is_ok() {
            eprintln!("[SSA] {} 不进管线：{why}", f.name.name);
        }
        return None;
    }
    // 若最终 BB 没有 terminator, 加 Ret void
    let cur = builder.cur.clone();
    if let Some(b) = builder.func.blocks.get_mut(&cur) {
        if matches!(b.term, Terminator::Unreachable) {
            b.term = Terminator::Ret { val: None };
        }
    }
    // L3：趁 builder 还完整，先算出间接派发的精确目标集（`builder.func` 随后被移走）。
    let precise_targets = precise_dispatch_targets(f, &builder);
    // L3 dispatch-aware：严格重建通道必须让 `Dispatch` 的入边在 phi 插入前就位。
    // 否则 label BB 的 phi 少了派发前驱那条入值，重建按边发 phi 拷贝时读错版本
    // （analysis-only 不重建，所以它仍走下面的「晚接」以保住建 IR 的线性代价）。
    let early_dispatch_attach = !analysis_only
        && crate::ssa::structure::dispatch_struct_rebuild_enabled()
        && !builder.pending_dispatch.is_empty();
    let global_targets: Vec<String> = {
        let mut targets: Vec<String> = precise_targets
            .clone()
            .unwrap_or_else(|| builder.label_bbs.values().cloned().collect());
        targets.sort();
        targets.dedup();
        targets
    };
    let dispatch_targets: Option<Vec<String>> =
        early_dispatch_attach.then(|| global_targets.clone());
    let _s_post = crate::pass_probe::span("run_ssa_passes#build_post");
    let mut func = builder.func;
    func.cond_retry = if_cond_cfg;
    if dispatch_targets.is_some() {
        for (bb, target) in &builder.pending_dispatch {
            let targets = table_labels
                .and_then(|tbl| dispatch_targets_for(&func, target, tbl, &builder.label_bbs))
                .unwrap_or_else(|| global_targets.clone());
            if let Some(b) = func.blocks.get_mut(bb) {
                b.term = Terminator::Dispatch {
                    target: target.clone(),
                    targets,
                };
            }
        }
    }
    // Insert phi nodes at loop headers for variables modified in loop bodies.
    // This enables SSA optimization passes to correctly analyze loop-carried
    // dependencies (induction variables, strength reduction, etc.).
    // `insert_loop_phis` 的 `find_loop_body` 与 `insert_label_phis` 都读
    // `bb.preds`，而构建期的 preds 只是按需 push（不再逐条 `dedup` —— 那是
    // O(前驱数) 一次，`20001226-1.c` 的 8192 条 goto 指向同一 label 时变成 O(G²)
    // 的字符串比较，实测建 IR 要 20 s）。**必须在插 phi 之前**按终结符重算一遍：
    // 否则自然循环体可能少块（`do`/`for` 组合里实测漏掉体内定义），循环携带变量
    // 的 phi 直接不建。
    refresh_cfg(&mut func);
    // 非 analysis-only 且 join phi 开着时，循环出口已由构造器 `finish_join`
    // 按**边**合并过（break / 正常落出 / 多出口逐条取值）；这里不再用「体内最后
    // 一个定义」近似补出口 phi，避免两套答案打架。analysis-only / 回滚档保留
    // 旧的出口 phi 逻辑。
    let builder_joined_exits = join_phi_enabled() && !analysis_only;
    // analysis-only + switch 通道**不插 phi**。
    //
    // 这条通道不重建、不共用号（`shared_slots == false`），家是按基名独占的：绑定
    // 的正确性只要求「同一变量的所有 AST 读写走同一个号」，不需要逐点活性闭合。
    // 而 `insert_loop_phis` / `insert_label_phis` 在解释器主循环这种「巨型 switch
    // + 大量 goto」的函数上是建 IR 的绝对大头（`sqlite3VdbeExec` 实测 7.5 s，
    // 占整个编译的 40%+）：每条回边跑一遍 `find_loop_body` + `rename_uses_in`，
    // 每个 label 再按变量快照补一轮。跳过之后同一函数建 IR 从 ~8 s 降到 <1 s。
    //
    // 只对**本轮新放行的 switch 函数**生效；其它 goto/label 函数保持原样，
    // 产物逐字节不变。`DCC_ANALYSIS_PHIS=1` 强制保留（A/B 与定位）。
    let skip_analysis_phis = analysis_only && switch_analysis && analysis_phis_enabled();
    if !skip_analysis_phis && !mir_mode {
        {
            let _s_phi = crate::pass_probe::span("run_ssa_passes#build_phi_loop");
            insert_loop_phis(
                &mut func,
                !builder_joined_exits,
                !analysis_only && join_phi_enabled(),
            );
        }
        // Insert phi nodes at label BBs for goto targets
        {
            let _s_phi = crate::pass_probe::span("run_ssa_passes#build_phi_label");
            insert_label_phis(&mut func, &builder.label_bbs, &builder.label_var_snapshots);
        }
    }
    // `goto *expr` 的边放在 phi 插入**之后**接：目标集合是全部 label BB，
    // 若在 phi 插入前接上，解释器主循环会得到 85×85 条两两互达的边，`is_back_edge`
    // 会把其中绝大多数判成回边，`insert_loop_phis` 于是对每条回边跑一遍
    // `find_loop_body` + `rename_uses_in`（实测 O(边数×函数体)，不可接受）。
    //
    // 晚接的代价只是 phi 少了「dispatch 前驱」那个入值 —— analysis-only 路径不重建，
    // 也不据此共用寄存器（见 `regalloc::plan_for` 的 `shared_slots`），而活性的
    // 保守性由 `Dispatch` 本身的后继集合保证。
    if !builder.pending_dispatch.is_empty() && dispatch_targets.is_none() {
        // L3：间接派发的后继收窄到跳表表项引用的真实标号。只有「全部间接跳转
        // 都是 `goto *表[idx]`」且每个 `&&label` 都有对应 label BB 时才收窄；
        // 任一前提不成立就回退到全标号（保守）。`DCC_DISPATCH_TARGETS=0` 关闭。
        for (bb, target) in &builder.pending_dispatch {
            let targets = table_labels
                .and_then(|tbl| dispatch_targets_for(&func, target, tbl, &builder.label_bbs))
                .unwrap_or_else(|| global_targets.clone());
            if let Some(b) = func.blocks.get_mut(bb) {
                b.term = Terminator::Dispatch {
                    target: target.clone(),
                    targets,
                };
            }
        }
    }
    // MIR consumes the CFG directly.  Run the exact pruned-SSA reconstruction
    // after computed-goto dispatch edges are attached so the switch targets are
    // part of the CFG and their merge blocks receive phis.
    if !skip_analysis_phis && mir_mode {
        crate::ssa::lower::repair_ssa_phis(&mut func);
    }
    // 上面的 phi 插入与构建期的循环旋转都改过 terminator, 此处统一刷新 CFG 缓存:
    // `find_loop_body_multi` 等分析沿 `preds` 反向走, 看到旧边就会把循环体算错。
    {
        let _s_refresh = crate::pass_probe::span("run_ssa_passes#build_refresh");
        refresh_cfg(&mut func);
    }
    drop(_s_post);
    static MEMDBG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *MEMDBG.get_or_init(|| std::env::var_os("DCC_MEMDBG").is_some()) {
        // 审计读数：大函数（解释器主循环 / 巨型 switch）上 `edge_vars` 是最能
        // 提前暴露「O(边数 × 变量数)」的单一数字。
        eprintln!(
            "dcc: memdbg-edge {} joins={} edge_clones={} edge_vars={} label_snaps={}",
            f.name.name,
            builder.join_targets.len(),
            builder.edge_clones,
            builder.edge_vars,
            builder.label_var_snapshots.len()
        );
    }
    Some(func)
}

/// 约束里的操作数有几个**要占一个 GP 池号**（上界口径，供 SSA 准入的容量判据用）。
///
/// 与发射端 `AsmRegisterPlanner::GP_POOL` 同一口径的只数「真的会去 `alloc_gp`」的类：
/// * 立即数类（`constraint_is_immediate_only`）—— 模板里内联，不占号；
/// * 内存类（`constraint_prefers_memory`）—— 走 lvalue 地址，不占号；
/// * 非 GP 通道（`x`/`v`/`Y*`/`f`/`t`/`u`）—— XMM/MMX/x87。
/// 具名匹配与 `"0"` 这类数字匹配本来能复用前一个操作数的号，这里**不**剔除：
/// 多算只会让计数偏大（更保守地退 AST），不会把挤爆的函数放进 SSA。
fn asm_gp_reg_operand_count(constraints: &[String]) -> usize {
    use crate::codegen::shared::asm_constraints as ac;
    constraints
        .iter()
        .filter(|c| {
            let raw = c.as_str();
            if ac::constraint_is_immediate_only(raw) {
                return false;
            }
            if ac::constraint_prefers_memory(raw, raw.contains('+')) {
                return false;
            }
            // 非 GP 通道：`x`(SSE) / `v`(任意向量) / `Y*`(MMX) / `f`/`t`/`u`(x87) 等。
            !raw.chars()
                .filter(|ch| ch.is_ascii_alphabetic() && !matches!(ch, '=' | '+'))
                .any(|ch| matches!(ch, 'x' | 'v' | 'Y' | 'f' | 't' | 'u'))
        })
        .count()
}

/// clobber 名单里落在发射端 GP 池内的寄存器个数（去重）。
///
/// 池表与 `AsmRegisterPlanner::GP_POOL` 同源：`rax,rcx,rdx,rsi,rdi,r8-r11,rbx,r12,r14,r15`
/// （`r13` 是帧基址、`rbp`/`rsp` 是帧/栈指针，不在池内）。子宽度别名归一到同一物理号。
fn asm_gp_clobber_count(clobbers: &[String]) -> usize {
    const POOL: [&str; 13] = [
        "rax", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11", "rbx", "r12", "r14", "r15",
    ];
    let mut seen = std::collections::BTreeSet::new();
    for c in clobbers {
        let n = c.trim().trim_start_matches('%').to_ascii_lowercase();
        let canon = match n.as_str() {
            "rax" | "eax" | "ax" | "al" | "ah" => "rax",
            "rcx" | "ecx" | "cx" | "cl" | "ch" => "rcx",
            "rdx" | "edx" | "dx" | "dl" | "dh" => "rdx",
            "rbx" | "ebx" | "bx" | "bl" | "bh" => "rbx",
            "rsi" | "esi" | "si" | "sil" => "rsi",
            "rdi" | "edi" | "di" | "dil" => "rdi",
            other => {
                // r8..r15 的 4/2/1 字节别名（`r8d`/`r8w`/`r8b`）。
                let base = other
                    .strip_suffix('d')
                    .or_else(|| other.strip_suffix('w'))
                    .or_else(|| other.strip_suffix('b'))
                    .filter(|b| {
                        b.len() >= 2
                            && b.starts_with('r')
                            && b[1..].chars().all(|ch| ch.is_ascii_digit())
                    })
                    .unwrap_or(other);
                match base {
                    "r8" => "r8",
                    "r9" => "r9",
                    "r10" => "r10",
                    "r11" => "r11",
                    "r12" => "r12",
                    "r14" => "r14",
                    "r15" => "r15",
                    // `cc`/`memory`/xmm/st(…)/r13/rbp/rsp/未知：不进池。
                    _ => continue,
                }
            },
        };
        if POOL.contains(&canon) {
            seen.insert(canon);
        }
    }
    seen.len()
}

#[cfg(test)]
mod label_name_tests {
    use super::{label_bb_name, source_label_of, LABEL_BB_PREFIX};

    /// 正反向必须严格互逆：`unique_bb` 直接拿这个名字当 BB 键，而反向映射是给
    /// 诊断/dump 用的，两边差一个字符就是「静默没命中」。
    #[test]
    fn label_bb_name_and_source_label_of_are_inverses() {
        for src in ["retry", "L_OP_MOVE", "out", "0", "__swc_n3_7"] {
            let bb = label_bb_name(src);
            assert_eq!(bb, format!("{}{}", LABEL_BB_PREFIX, src));
            assert_eq!(source_label_of(&bb), Some(src), "{src} 往返回来不是自己");
        }
    }

    /// 反向映射只认自己生产的那种名字：普通 BB 名（`bb3`/循环名）、空标签段、
    /// 以及前缀本身都得返 None，不能把「碰巧含点」的名字当成标签。
    #[test]
    fn source_label_of_rejects_non_label_block_names() {
        assert_eq!(source_label_of("bb3"), None);
        assert_eq!(source_label_of("loop.2.header"), None);
        assert_eq!(source_label_of(LABEL_BB_PREFIX), None, "空前缀不算标签");
        assert_eq!(source_label_of(""), None);
        // `label.label.x` 是合法源标签名（编译器不禁止这种名字），必须能剥回一层
        assert_eq!(source_label_of("label.label.x"), Some("label.x"));
    }
}
