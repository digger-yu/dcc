// src/ssa/lower.rs - Builder 调用的降级辅助与 phi 插入
//
// 放什么: `lower_lvalue` / `collect_local_decls{,_stmt}` / `insert_loop_phis` /
//   `bump_version` / `insert_label_phis` —— 被 `Builder` 与 `build_ssa` 调用的辅助。
// 不放什么: 降级政策本体只在 `build.rs`, 本文件只放被它调用的辅助;
//   AST 侧政策与入 SSA 前的整形在 `structure.rs`, SSA→AST 的重建在 `rebuild.rs`。

use crate::ast::TyBox;
use std::collections::{HashMap, HashSet};

use crate::ast::{BinOp, BlockItem, Decl, Expr, QualType, Stmt, Type};
use crate::diagnostics::Span;

use crate::ssa::build::Builder;
use crate::ssa::cfg::{collect_all_preds, find_loop_body, ordered_block_names, term_succs};
use crate::ssa::ir::{
    collect_uses_kind, rename_uses_in, Function, Inst, InstKind, Operand, OrderedNameSet, Phi,
    SsaVar, Terminator,
};

pub(super) fn lower_lvalue(
    l: &Expr,
    _op: &BinOp,
    src: Operand,
    span: &Span,
    ty: &Type,
    b: &mut Builder,
) -> Option<SsaVar> {
    if let Expr::Ident {
        name, ty: var_ty, ..
    } = l
    {
        // 与 `Expr::Assign` 分支用同一条判据: 文件作用域对象走内存写, 不开 SSA 版本。
        // 当前唯一调用点 (`Expr::Assign`) 已在进入本函数前拦下 Ident 左值, 保留该分支
        // 是为了让「以名字为左值的写」只有一个真源, 避免今后新增调用者重新造出
        // 「用全局名当指令 dest」这条静默遮蔽路径。
        if !b.is_local_object(&name.name) {
            b.store_to_named_object(&name.name, var_ty, src.clone(), span, false);
            return None;
        }
        // 被取址的标量局部: 与赋值分支用同一条判据, 写内存、不开版本。
        if b.is_mem_only_object(&name.name, var_ty) {
            let is_volatile = b
                .func
                .local_quals
                .get(name.name.as_str())
                .map(|q| q.is_volatile())
                .unwrap_or(false);
            b.store_to_named_object(&name.name, var_ty, src.clone(), span, is_volatile);
            return None;
        }
        let v = SsaVar {
            base: name.name.to_string(),
            version: b.next_version(&name.name),
            ty: var_ty.clone(),
            span: span.clone(),
        };
        // Emit a copy instruction so rebuild_block connects the
        // computed value to the SSA variable name.
        // Use lower_expr_into if src is a simple operand to avoid
        // creating extra temporaries.
        let v_clone = v.clone();
        match &src {
            Operand::Var(_src_var) => {
                // Source is already a variable - emit direct copy
                b.emit(Inst {
                    dest: Some(v_clone.clone()),
                    kind: InstKind::Bin {
                        op: BinOp::Add,
                        l: src.clone(),
                        r: Operand::Int(0),
                    },
                    span: span.clone(),
                });
            },
            _ => {
                // Source is a constant - emit as immediate assignment
                b.emit(Inst {
                    dest: Some(v_clone.clone()),
                    kind: InstKind::Bin {
                        op: BinOp::Add,
                        l: src.clone(),
                        r: Operand::Int(0),
                    },
                    span: span.clone(),
                });
            },
        }
        b.define(v.clone());
        return Some(v);
    }
    if let Expr::Deref { e: inner, .. } = l {
        let addr = b.lower_expr(inner);
        let store_volatile = match inner.ty() {
            Type::Ptr(qt) => qt.is_volatile(),
            _ => false,
        };
        b.emit(Inst {
            dest: None,
            kind: InstKind::Store {
                e: addr.clone(),
                src,
                is_volatile: store_volatile,
            },
            span: span.clone(),
        });
        // C11 6.5.16p3: 赋值表达式的**值**是左值转换后的左操作数 —— 类型、宽度、
        // 符号性都取左值那一侧。旧实现只发了写、然后把一个**没有任何指令写过**的
        // 临时变量当结果返回, 重建后端给它的栈槽因此是栈垃圾: -O2/-O3 下
        // `return (*p = 7);` 实测返回 0, `long L(void){ return (ui[0] = vv); }`
        // 之类全部如此 (整类形态: 解引用 / 下标 / 成员, 含位域与联合体)。
        // 补一条紧跟其后的载入正是那个「左值转换」: 载入宽度由 `ty` 决定, 窄类型
        // 截断与符号扩展由后端按 `ty` 发, 不需要在这里复制布局算术。
        // `is_volatile: false` —— 这次读只为取回刚写进去的位, 不是源码里的一次
        // volatile 访问; 标成 volatile 会让「值没被用到」的赋值也保留一次多余读。
        let dest = b.fresh("store", ty.clone(), span);
        b.emit(Inst {
            dest: Some(dest.clone()),
            kind: InstKind::Load {
                e: addr,
                ty: ty.clone(),
                is_volatile: false,
            },
            span: span.clone(),
        });
        b.define(dest.clone());
        return Some(dest);
    }
    if let Expr::Index { arr, idx, ty, .. } = l {
        // 基址必须取**地址形式**，不能取右值形式：`m[i][j] = v` 的 `m[i]` 是**数组类型**
        // 左值，`lower_expr` 会把它当值降级（`IndexLoad{ty: Array}` ⇒ 重建时是个住在
        // 自己帧临时里的行副本），写进去的是副本而不是数组本体。-O3 展开后两个下标都
        // 成常量时实测就是这个形状：`small7x3[3][0]`/`[6][0]` 根本没被写（读到 0），
        // 同一行的 `[i][1]`/`[i][2]` 却正常写进数组 —— 因为那两条的内层基址刚好被内联
        // 成了「行地址」而这一条没有。基名是 `lower_lvalue_base_addr`：数组行→`IndexAddr`，
        // 指针/具名数组/解引用基址→原衰减分支本就给出地址。写入仍按本条指令自己的
        // 元素类型 `ty` 定标（`IndexStore{ty: Int}` ⇒ 行首地址 + j*4），不会按行步长算错。
        let a = b.lower_lvalue_base_addr(arr);
        let i = b.lower_expr(idx);
        let store_volatile = match arr.ty() {
            Type::Array(elem_qt, _) => elem_qt.is_volatile(),
            _ => false,
        };
        b.emit(Inst {
            dest: None,
            kind: InstKind::IndexStore {
                arr: a.clone(),
                idx: i.clone(),
                src,
                ty: ty.clone(),
                is_volatile: store_volatile,
            },
            span: span.clone(),
        });
        // 赋值结果 = 左值转换后的左操作数 (C11 6.5.16p3)，与 `Expr::Deref` 分支同一条
        // 补法: 紧跟元素地址读回一次。`ty` 是本条指令自己的**元素类型**，所以读回宽度
        // 与写宽度一致；步长/偏移仍由 codegen 按 `ty` 算（见上面对基址取地址形态的注释）。
        let dest = b.fresh("idxstore", ty.clone(), span);
        b.emit(Inst {
            dest: Some(dest.clone()),
            kind: InstKind::IndexLoad {
                arr: a,
                idx: i,
                ty: ty.clone(),
                is_volatile: false,
            },
            span: span.clone(),
        });
        b.define(dest.clone());
        return Some(dest);
    }
    if let Expr::Member {
        expr,
        field,
        is_arrow,
        ..
    } = l
    {
        let obj_ty = expr.ty();
        let member_volatile = match (&obj_ty, expr.as_ref()) {
            (Type::Ptr(qt), _) if *is_arrow => qt.is_volatile(),
            (_, Expr::Ident { name, .. }) if !*is_arrow => b
                .func
                .local_quals
                .get(name.name.as_str())
                .map(|q| q.is_volatile())
                .unwrap_or(false),
            _ => false,
        };
        // 成员写的**基址必须是对象地址**。`b.lower_expr(expr)` 给的是右值形态：基址是
        // struct/union 时发一条聚合拷贝（实测 -O2 下 `g[0].z = p` 变成
        // `rep movsq` 32 字节到 `-0x70(%r13)` 再写字段），于是写进的是帧临时里的副本、
        // 真对象一动不动 —— 整类形态（全局/局部数组元素、多维、`gd.a->z`）全丢写。
        // 旧实现里那份副本只被一个 `fresh` 临时变量读了一次，反汇编上仅多一条 mov 而没人
        // 发现；补上「赋值表达式的值」那条读回之后副本变成显式使用，运行期才炸开。
        //
        // 改走「整条左值取址 + Store/Load」，与 `Builder::lower_mem_rmw` 同一台机器：
        // 地址由 `Expr::AddrOf` 那条已验证的降级逐层给（具名对象→`AddrOf`、
        // `&s.f`/`&p->f`→`MemberAddr`、`&a[i]`→`IndexAddr`），偏移全在 codegen 里算，
        // SSA 层不复制布局算术。
        //
        // 两个例外留在原形态上：
        //   * 位域没有自己的地址（`&o.bf` 只能给出容器 ⇒ 连坐相邻位域，门禁第 9 条）；
        //   * 字段本身是聚合（`s.sub = other`）：`Store`/`Load` 按标量宽度建模，
        //     整块拷贝仍归 MemberStore 那条路径。
        let scalar_field = !matches!(ty, Type::Struct(..) | Type::Union(..) | Type::Array(..));
        if scalar_field && !Builder::is_bitfield_lvalue(l) {
            let addr = b.lower_expr(&Expr::AddrOf {
                e: Box::new(l.clone()),
                span: span.clone(),
                ty: Type::Ptr(TyBox::new(QualType::new(ty.clone()))),
            });
            b.emit(Inst {
                dest: None,
                kind: InstKind::Store {
                    e: addr.clone(),
                    src,
                    is_volatile: member_volatile,
                },
                span: span.clone(),
            });
            // 赋值结果 = 左值转换后的左操作数（C11 6.5.16p3），与 `Expr::Deref` 分支
            // 同一条补法：紧跟同址同类型读回一次，宽度/符号性由后端按 `ty` 发。
            let dest = b.fresh("memstore", ty.clone(), span);
            b.emit(Inst {
                dest: Some(dest.clone()),
                kind: InstKind::Load {
                    e: addr,
                    ty: ty.clone(),
                    is_volatile: false,
                },
                span: span.clone(),
            });
            b.define(dest.clone());
            return Some(dest);
        }
        // 位域 / 聚合字段：留在 MemberStore 形态上（`Store`/`Load` 按标量宽度建模，
        // 整块拷贝归 codegen 的聚合成员写），但**基址仍须取地址形态**，判据与读侧共用
        // `member_base_is_ptr_operand`：
        //   * `b.lower_expr(expr)` 对 struct/union 基址发的是整块拷贝（实测 sqlite
        //     `yy_shift` 的 `yytos->minor.yy0 = yyMinor` —— 基址 `yytos->minor` 是 union
        //     —— 编成 `rep movsq` 16 字节到 `-0x78(%r13)` 再写字段），于是写进帧临时里的
        //     副本、`yypParser->yystack` 一动不动：整类 `o.a.b = v` / `p->u.f = v`（嵌套
        //     聚合成员赋值）丢写，解析器随即拿垃圾 stateno/major 而崩。改走
        //     `lower_lvalue_base_addr` 后基址是 `MemberAddr` 给的**对象地址**，寻址按箭头。
        //   * 箭头基址（`p->fld`，`p` 本身就是结构体基址指针）把指针值直接交给 codegen，
        //     由它在指针值上加字段偏移并按字段宽度写。旧形态在这里前置一条
        //     `Load{e: p, ty: fld_ty}` 把字段按值读进临时、再对临时做 dot 写 —— 写落在
        //     临时上，与上面是同一条错误的另一个方向（读侧已因此出过事，见 `build.rs`
        //     `Expr::Member` 读分支注释；本函数下面那条读回指令早就是 canonical 形态）。
        let base_is_ptr = Builder::member_base_is_ptr_operand(expr.as_ref(), &obj_ty);
        let obj = if base_is_ptr {
            b.lower_lvalue_base_addr(expr)
        } else {
            b.lower_expr(expr)
        };
        let pointee = match &obj_ty {
            Type::Array(elem, _) => elem.base.clone(),
            other => other.clone(),
        };
        let (store_obj_ty, store_is_arrow) = if base_is_ptr {
            (Type::Ptr(TyBox::new(QualType::new(pointee))), true)
        } else {
            (obj_ty.clone(), *is_arrow)
        };
        b.emit(Inst {
            dest: None,
            kind: InstKind::MemberStore {
                obj: obj.clone(),
                obj_ty: store_obj_ty.clone(),
                field: field.name.to_string(),
                src,
                ty: ty.clone(),
                is_volatile: member_volatile,
                is_arrow: store_is_arrow,
            },
            span: span.clone(),
        });
        // 赋值结果 = 左值转换后的左操作数（C11 6.5.16p3）：紧跟同址同字段读回一次，
        // 寻址形态与上面那条写完全一致（同一套 `obj`/`obj_ty`/`is_arrow`）。
        let dest = b.fresh("memstore", ty.clone(), span);
        b.emit(Inst {
            dest: Some(dest.clone()),
            kind: InstKind::MemberLoad {
                obj,
                obj_ty: store_obj_ty,
                field: field.name.to_string(),
                ty: ty.clone(),
                is_volatile: false,
                is_arrow: store_is_arrow,
            },
            span: span.clone(),
        });
        b.define(dest.clone());
        return Some(dest);
    }
    None
}

/// 递归收集 block 中所有 Decl::Var 的变量名
///
/// `regnames` 收集**用户显式写的寄存器家**（`register ... asm("dx")`）：SSA 重建
/// 不保留它（`rebuild.rs` 把 `register_name` 清空，只有 GP 池号会在
/// `apply_bindings` 里补回），所以这张表是 `build_ssa` 拒收整个函数的判据载体 ——
/// 见 `Function::local_register_names`。
pub(super) fn collect_local_decls(
    items: &[BlockItem],
    out: &mut OrderedNameSet,
    types: &mut HashMap<String, Type>,
    quals: &mut HashMap<String, crate::ast::QualifierFlags>,
    regnames: &mut HashMap<String, String>,
) {
    for item in items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                // extern 声明引用全局符号, 不作为局部变量收集
                if !v.is_extern {
                    out.insert(v.name.name.to_string());
                    types.insert(v.name.name.to_string(), v.ty.clone());
                    quals.insert(v.name.name.to_string(), v.quals);
                    // 显式寄存器家是用户写死的 ABI 约定，不是分配结果：记下来，
                    // `build_ssa` 据此把整个函数留在 AST 通路上（那条通路正确发射）。
                    if let Some(rn) = &v.register_name {
                        regnames.insert(v.name.name.to_string(), rn.clone());
                    }
                }
                // 初始化式也是声明位置：`char *r = ({ int t; ... })` 的 `t` 只出现在
                // 这里。旧实现只看 `v.name`，语句表达式里的局部于是既不在
                // `original_locals` 也不在 `local_types` 里，被当成文件作用域对象 ——
                // 写它走 `*(&name)=`，取址则拿到一个**从未声明的名字**。
                // 实测内联后的 `main`（`wrap(v)` → `scan(&in)`）：参数副本
                // `__inl2$_in` 的声明藏在 `r` 的 StmtExpr 初始化式里，未被收集 ⇒
                // `&__inl2$_in` 的基名不是局部对象 ⇒ 副本按 SSA 值发射，随后被
                // DCE 当死值删掉，取址指向未初始化的槽（-O2 段错误）。
                if let Some(init) = &v.init {
                    collect_local_decls_expr(init, out, types, quals, regnames);
                }
            },
            BlockItem::Stmt(s) => collect_local_decls_stmt(s, out, types, quals, regnames),
            _ => {},
        }
    }
}

fn collect_local_decls_stmt(
    s: &Stmt,
    out: &mut OrderedNameSet,
    types: &mut HashMap<String, Type>,
    quals: &mut HashMap<String, crate::ast::QualifierFlags>,
    regnames: &mut HashMap<String, String>,
) {
    // 本函数必须是**穷举**的: `is_local_object` 以 `original_locals` 为「局部」的唯一真源,
    // 漏掉任何一个可以携带声明的语句形态, 就会把该形态里声明的局部变量误判为文件
    // 作用域对象 (写它时变成 `*(&name) = v`, 后端找不到该符号即报 E1103)。
    // 故这里不写 `_ => {}` 兼容分支: 新增 `Stmt` 形态时本函数会编译失败, 强制同步。
    //
    // **表达式位置也能带声明** —— `({ int t; … })` 的块就挂在 `Expr::StmtExpr`
    // 上。旧口径把 `Stmt::Expr` / `Return` / `for` 的条件与步进一律当「纯值」，于是
    // 语句表达式里的声明既不在 `original_locals` 里、也不在 `local_types` 里；一旦该
    // 函数进 SSA（解锁 StmtExpr 之后），重建会把这些名字按隐式 `int` 处理。
    match s {
        Stmt::Block { b, .. } => collect_local_decls(&b.items, out, types, quals, regnames),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_local_decls_expr(cond, out, types, quals, regnames);
            collect_local_decls_stmt(then_, out, types, quals, regnames);
            if let Some(e) = else_ {
                collect_local_decls_stmt(e, out, types, quals, regnames);
            }
        },
        // `for (int i = 0; ...)` 的声明藏在 init 语句里, 与 body 同等重要。
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_local_decls_stmt(i, out, types, quals, regnames);
            }
            if let Some(c) = cond {
                collect_local_decls_expr(c, out, types, quals, regnames);
            }
            if let Some(st) = step {
                collect_local_decls_expr(st, out, types, quals, regnames);
            }
            collect_local_decls_stmt(body, out, types, quals, regnames);
        },
        Stmt::While { cond, body, .. } => {
            collect_local_decls_expr(cond, out, types, quals, regnames);
            collect_local_decls_stmt(body, out, types, quals, regnames);
        },
        Stmt::Do { body, cond, .. } => {
            collect_local_decls_stmt(body, out, types, quals, regnames);
            collect_local_decls_expr(cond, out, types, quals, regnames);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_local_decls_expr(expr, out, types, quals, regnames);
            collect_local_decls(prelude, out, types, quals, regnames);
            for c in cases {
                collect_local_decls(&c.body.items, out, types, quals, regnames);
            }
        },
        Stmt::Label { stmt, .. } => {
            collect_local_decls_stmt(stmt, out, types, quals, regnames);
        },
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
            collect_local_decls_expr(e, out, types, quals, regnames);
        },
        Stmt::GotoIndirect { expr, .. } => {
            collect_local_decls_expr(expr, out, types, quals, regnames);
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                collect_local_decls_expr(x, out, types, quals, regnames);
            }
        },
        Stmt::Invoke { call, .. } => collect_local_decls_stmt(call, out, types, quals, regnames),
        // 以下形态不可能包含声明或子表达式: 控制流边 / 空语句。
        Stmt::Return { val: None, .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fallthrough { .. }
        | Stmt::Goto { .. } => {},
        // C++ 零成本异常: `EhLandingPad` 是两条寄存器交接声明 —— 不含块级声明, 且
        // 含它的函数走不到本路径 (`is_structured` 已将 EH 形态旁路), 仍显式列出
        // 以保持穷举。
        Stmt::EhLandingPad { .. } => {},
    }
}

/// 表达式树里的声明收集（`({ … })` 与它嵌在任何值位置上的形态）。
///
/// 与 [`collect_local_decls_stmt`] 同一条穷举纪律：新增 `Expr` 变体时本函数会
/// 编译失败，强制同步。
fn collect_local_decls_expr(
    e: &Expr,
    out: &mut OrderedNameSet,
    types: &mut HashMap<String, Type>,
    quals: &mut HashMap<String, crate::ast::QualifierFlags>,
    regnames: &mut HashMap<String, String>,
) {
    match e {
        Expr::StmtExpr { block, .. } => {
            collect_local_decls(&block.items, out, types, quals, regnames)
        },
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            collect_local_decls_expr(l, out, types, quals, regnames);
            collect_local_decls_expr(r, out, types, quals, regnames);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_local_decls_expr(cond, out, types, quals, regnames);
            collect_local_decls_expr(then_, out, types, quals, regnames);
            collect_local_decls_expr(else_, out, types, quals, regnames);
        },
        Expr::Call { callee, args, .. } => {
            collect_local_decls_expr(callee, out, types, quals, regnames);
            for a in args {
                collect_local_decls_expr(a, out, types, quals, regnames);
            }
        },
        Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => collect_local_decls_expr(x, out, types, quals, regnames),
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    crate::ast::InitItem::Expr(x) => {
                        collect_local_decls_expr(x, out, types, quals, regnames)
                    },
                    crate::ast::InitItem::Designated { value, .. } => {
                        collect_local_decls_expr(value, out, types, quals, regnames)
                    },
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                collect_local_decls_expr(x, out, types, quals, regnames);
            }
        },
        // 无子表达式 / 无块: 常量、名字、类型算子、标签地址。
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::Offsetof { .. }
        | Expr::LabelAddr { .. }
        | Expr::VaArgPack { .. } => {},
    }
}

/// Insert phi nodes at loop headers for variables modified in loop bodies.
///
/// When the SSA builder processes loops (while/for/do), it creates a CFG
/// with back edges. Variables modified in the loop body get new SSA versions,
/// but without phi nodes at the loop header, SSA optimization passes cannot
/// correctly reason about loop-carried values.
///
/// This pass:
/// 1. Identifies back edges (latch → header) using dominator analysis
/// 2. For each loop header, collects variables defined in the loop body
/// 3. Inserts phi nodes merging the pre-loop and post-body versions
/// 4. **把循环体内对该变量的引用重命名到 phi dest**, 并给 phi 记上真正的 preheader。
///
/// 第 4 步与「从整个循环体而不是只看 header 收集使用」是本函数的核心修正: 旧实现
/// 只看 header 块里的指令, 而 `while` 的 header 常常只有 cond (`n > 0`), 循环携带变量
/// `s` 的读发生在体内那条 `s += n` 上 ⇒ 根本不生成 phi, IR 不在真正的 SSA 形式上;
/// 即使生成了 phi, 体内引用仍指向进循环前的版本, 于是「每轮读上一轮的值」这件事
/// 在 IR 里不存在。两者叠加使重建结果只在「基名塌缩」巧合下才对, 任何常量传播或
/// 值编号一碰就错。
pub(super) fn insert_loop_phis(func: &mut Function) {
    // Compute dominator tree for correct back-edge detection.
    // A back edge is an edge A→B where B dominates A.
    let doms = crate::ssa::dominators(func);
    let mut back_edges: Vec<(String, String)> = Vec::new(); // (latch, header)
                                                            // 必须用 `ordered_block_names` 而非 `&func.blocks`: back_edges 的处理顺序
                                                            // 决定同一 header 上 phi 的排列序, 而 phi 序会经 rebuild 影响产物字节。
    for bb_name in ordered_block_names(func) {
        let Some(bb) = func.blocks.get(&bb_name) else {
            continue;
        };
        let successors = match &bb.term {
            Terminator::Jump(t) => vec![t.clone()],
            Terminator::Branch { t, f, .. } => vec![t.clone(), f.clone()],
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                let mut s = targets.clone();
                if !s.contains(default) {
                    s.push(default.clone());
                }
                s
            },
            _ => vec![],
        };
        if !doms.contains(&bb_name) {
            continue;
        }
        for succ in successors {
            // Back edge: target dominates source
            if doms.dominates(&succ, &bb_name) {
                back_edges.push((bb_name.clone(), succ));
            }
        }
    }
    if back_edges.is_empty() {
        return;
    }
    // For each back edge (latch → header), find variables defined in the
    // loop body and insert phi nodes at the header.
    let all_preds = collect_all_preds(func);
    // 全函数「有定义者」的名字集合。`int j;`（无初始化式）只 `define` 了一个版本
    // 却不发指令 —— `outside_defs` 扫的是指令 dest，看不到它。需要这份集合去认
    // 「循环体里被读、却没有任何定义者」的那个版本（见下面 `None` 那一支）。
    let defined_names: HashSet<String> = {
        let mut s = HashSet::new();
        for p in &func.params {
            s.insert(p.name());
        }
        for bb in func.blocks.values() {
            for inst in &bb.insts {
                if let Some(d) = &inst.dest {
                    s.insert(d.name());
                }
            }
            for phi in &bb.phis {
                s.insert(phi.dest.name());
            }
        }
        s
    };
    for (latch, header) in back_edges.clone() {
        // Collect loop body blocks: all blocks that can reach the latch
        // without going through the header (simplified: blocks dominated
        // by the header that can reach the latch).
        let loop_bbs = find_loop_body(func, &header, &latch);
        let in_body: HashSet<String> = loop_bbs.iter().cloned().collect();
        // 体内基名 → 体内最后一个定义 (回边带回来的值); 体内外的定义一起扫,
        // 体外取「循环前最后一次定义」= preheader 可用的那个版本。
        let mut body_defs: HashMap<String, SsaVar> = HashMap::new();
        let mut outside_defs: HashMap<String, SsaVar> = HashMap::new();
        let mut max_version: HashMap<String, u32> = HashMap::new();
        for p in &func.params {
            max_version
                .entry(p.base.clone())
                .and_modify(|v| {
                    if p.version > *v {
                        *v = p.version;
                    }
                })
                .or_insert(p.version);
            outside_defs
                .entry(p.base.clone())
                .or_insert_with(|| p.clone());
        }
        let order = ordered_block_names(func);
        // 本循环 header 在 RPO 序中的位置。进入循环携带变量的值必来自 header 的
        // 前驱路径（RPO 里排在 header 之前）；排在 header 之后的块 —— 例如同一
        // 函数里后一个并列作用域对同名变量的重新定义 —— 与本循环的入值无关。
        // 旧实现按全序 last-wins 收集 outside_defs，会让后一个同名定义盖掉本循环
        // 真正的进入值，导致 phi 的 preheader incoming 与 rename key 指错版本，
        // 循环体读回进循环前的常量（实测两个并列 `int k` 的 while ⇒ VRP 把守卫
        // `k<N` 折成常量 ⇒ while(1) 死循环）。因此 outside_defs 只采纳 header 之前的块。
        let header_pos = order.iter().position(|b| *b == header);
        for (pos, bb_name) in order.iter().enumerate() {
            let Some(bb) = func.blocks.get(bb_name) else {
                continue;
            };
            let inside = in_body.contains(bb_name);
            let counts_for_outside = !inside && header_pos.is_none_or(|hp| pos < hp);
            for inst in &bb.insts {
                if let Some(d) = &inst.dest {
                    bump_version(&mut max_version, &d.base, d.version);
                    if inside {
                        body_defs.insert(d.base.clone(), d.clone());
                    } else if counts_for_outside {
                        outside_defs.insert(d.base.clone(), d.clone());
                    }
                }
            }
            for phi in &bb.phis {
                bump_version(&mut max_version, &phi.dest.base, phi.dest.version);
                if inside {
                    body_defs.insert(phi.dest.base.clone(), phi.dest.clone());
                }
            }
        }
        // header 已有的 phi (多回边/内层循环重复处理时) 不重复创建。
        let existing_phi: HashSet<String> = func
            .blocks
            .get(&header)
            .map(|b| b.phis.iter().map(|p| p.dest.base.clone()).collect())
            .unwrap_or_default();
        // 真正的 preheader: header 的前驱中不在循环体内者。旧实现写魔法串
        // `"__entry"` (全仓无消费者), phi 的「从哪条边进来」这个信息因此丢失。
        let preheader = all_preds.get(&header).and_then(|ps| {
            let mut outside: Vec<&String> = ps
                .iter()
                .filter(|p| !in_body.contains(p.as_str()))
                .collect();
            outside.sort();
            outside.first().map(|p| (*p).clone())
        });
        let mut new_phis: Vec<Phi> = Vec::new();
        let mut renames: HashMap<String, SsaVar> = HashMap::new();
        // 循环出口 phi
        //
        // 上面的 header phi 只修「循环体内」的循环携带值; builder 在循环之后仍沿用
        // **体内最后那个版本** (`for.end` 的 `return out` 读 `out.2`)。当循环首次
        // 条件就为假时, 那条进入出口的路径上根本没有 `out.2` 的定义 —— IR 不是合法
        // SSA。平时它被「重建按基名塌缩、循环体不执行」掩盖; 一旦后续 pass 把循环体
        // 整段删掉 (常量条件假 ⇒ jump_threading 折边 ⇒ dbe 删块), 只剩一条悬空读,
        // regalloc 的活性看不到 `out` 仍然活着, 于是把另一个变量复用它的号,
        // 循环后的 `return out` 读到那个变量的值 (实测 e1=12 而应为 5)。
        //
        // 修法: 在**唯一出口块**上为「体内有定义、体外有使用」的变量补一个出口 phi。
        // 各前驱的入值: 循环头 (while 的 header) 取 header phi 的合并值, 其它体内
        // 前驱取体内最后版本, 体外前驱取进循环前的版本。随后把体外的使用改到出口
        // phi 上。多 latch / 多出口的形状用单一 `body_defs` 近似不可靠, 此处不建。
        let header_back_edges = back_edges.iter().filter(|(_, h)| h == &header).count();
        let mut exit_block: Option<String> = None;
        if header_back_edges == 1 && !loop_bbs.is_empty() {
            let mut targets: Vec<String> = Vec::new();
            for b in &loop_bbs {
                let Some(bb) = func.blocks.get(b) else {
                    continue;
                };
                for s in term_succs(&bb.term) {
                    if s == header.as_str() || in_body.contains(s) {
                        continue;
                    }
                    if !targets.iter().any(|t| t == s) {
                        targets.push(s.to_string());
                    }
                }
            }
            targets.sort();
            if targets.len() == 1 {
                exit_block = targets.pop();
            }
        }
        // 体外对体内版本的读: 有读才需要出口 phi; 没有读的变量不扩 IR。
        let mut outside_uses: HashSet<String> = HashSet::new();
        if exit_block.is_some() {
            for bname in &order {
                if in_body.contains(bname) {
                    continue;
                }
                let Some(bb) = func.blocks.get(bname) else {
                    continue;
                };
                for inst in &bb.insts {
                    outside_uses.extend(collect_uses_kind(&inst.kind));
                }
                for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
                    outside_uses.insert(v.name());
                }
                for phi in &bb.phis {
                    for (v, _) in &phi.incoming {
                        outside_uses.insert(v.name());
                    }
                }
            }
        }
        let exit_preds: Vec<String> = exit_block
            .as_ref()
            .and_then(|e| all_preds.get(e))
            .cloned()
            .unwrap_or_default();
        let exit_existing: HashSet<String> = exit_block
            .as_ref()
            .and_then(|e| func.blocks.get(e))
            .map(|b| b.phis.iter().map(|p| p.dest.base.clone()).collect())
            .unwrap_or_default();
        let mut exit_phis: Vec<Phi> = Vec::new();
        let mut exit_renames: HashMap<String, SsaVar> = HashMap::new();
        // body_defs 是 HashMap, 直接迭代会把随机序写进 bb.phis; 按名字排序保证可复现。
        let mut body_def_names: Vec<&String> = body_defs.keys().collect();
        body_def_names.sort();
        for base in body_def_names {
            if existing_phi.contains(base.as_str()) {
                continue;
            }
            let body_var = &body_defs[base];
            let entry_var = match outside_defs.get(base.as_str()) {
                Some(v) => v.clone(),
                // 【循环前没有定义者】C 里就是「进循环时读的是未初始化的值」。
                //
                // 旧实现直接 `continue` ⇒ 循环体内对它的读还指着循环前那个版本，
                // 而那个版本在 IR 里没有定义者；SCCP 于是把体内**唯一的**定义当成
                // 所有路径上的值，把它代进体后半段的读。实测 torture `961004-1.c`：
                //     for (i = 0; i < 2; i++) { if (k) { if (j != 2) abort(); }
                //                               else { j = 2; k++; } }
                // `j` 声明无初始化式，`if.then` 读的 `j.1` 无定义、`if.else` 写
                // `j.2`，SCCP 删掉 `j.2` 并把它代进 `j.1` ⇒ 第一轮就走进 abort，
                // 而 `k` 是全局、两条边都可达。
                //
                // phi 的 preheader 入值取「体内被读、全函数无人定义」的那个版本
                // （就是声明处 `define` 过的那个版本，只是没发指令）。
                None => match undefined_read_in_loop(func, &loop_bbs, base, &defined_names) {
                    Some(v) => v,
                    // 体内没有「读未定义版本」的形状（例如变量声明在循环体内、
                    // 每轮先写后读）：不建 phi，保持原状。
                    None => continue,
                },
            };
            if entry_var.name() == body_var.name() {
                continue;
            }
            let phi_dest = SsaVar {
                base: base.clone(),
                version: max_version.get(base.as_str()).copied().unwrap_or(0) + 1,
                ty: body_var.ty.clone(),
                span: body_var.span.clone(),
            };
            bump_version(&mut max_version, base, phi_dest.version);
            new_phis.push(Phi {
                dest: phi_dest.clone(),
                incoming: vec![
                    (entry_var.clone(), preheader.clone().unwrap_or_else(|| "__entry".into())),
                    (body_var.clone(), latch.clone()),
                ],
            });
            // 关键一步: 循环体内所有对该变量的读改写都指向 phi dest。不做这步,
            // 「每轮读上一轮的值」在 IR 里根本不存在, 任何常量传播/值编号都会
            // 把循环携带变量在进循环前的初值传进体里。
            renames.insert(entry_var.name(), phi_dest.clone());
            // 出口 phi: 体内版本在体外被读 ⇒ 出口处必须有合并定义。
            if exit_block.is_some()
                && outside_uses.contains(&body_var.name())
                && !exit_existing.contains(base.as_str())
                && !exit_renames.contains_key(&body_var.name())
            {
                let mut incoming: Vec<(SsaVar, String)> = Vec::new();
                for p in &exit_preds {
                    let v = if p == &header {
                        // while 的出口边来自循环头: 那里活着的是 header phi。
                        phi_dest.clone()
                    } else if in_body.contains(p.as_str()) {
                        body_var.clone()
                    } else {
                        entry_var.clone()
                    };
                    incoming.push((v, p.clone()));
                }
                let all_same = !incoming.is_empty()
                    && incoming
                        .iter()
                        .all(|(v, _)| v.name() == incoming[0].0.name());
                if !incoming.is_empty() {
                    if incoming.len() == 1 {
                        // 单前驱不需要合并点, 直接把体外的读改到那条边上的版本。
                        if incoming[0].0.name() != body_var.name() {
                            exit_renames.insert(body_var.name(), incoming[0].0.clone());
                        }
                    } else if !all_same {
                        let dest = SsaVar {
                            base: base.clone(),
                            version: max_version.get(base.as_str()).copied().unwrap_or(0) + 1,
                            ty: body_var.ty.clone(),
                            span: body_var.span.clone(),
                        };
                        bump_version(&mut max_version, base, dest.version);
                        exit_phis.push(Phi {
                            dest: dest.clone(),
                            incoming,
                        });
                        exit_renames.insert(body_var.name(), dest);
                    }
                }
            }
        }
        if let Some(e) = exit_block.as_deref() {
            if !exit_phis.is_empty() {
                if let Some(bb) = func.blocks.get_mut(e) {
                    bb.phis.extend(exit_phis);
                }
            }
            if !exit_renames.is_empty() {
                // 出口 phi 覆盖的是「循环之后」的读: 只改循环体外的块。
                let outside: HashSet<String> = order
                    .iter()
                    .filter(|b| !in_body.contains(*b))
                    .cloned()
                    .collect();
                rename_uses_in(func, &outside, &exit_renames);
            }
        }
        if let Some(bb) = func.blocks.get_mut(&header) {
            bb.phis.extend(new_phis);
        }
        rename_uses_in(func, &in_body, &renames);
    }
}

fn bump_version(map: &mut HashMap<String, u32>, base: &str, v: u32) {
    map.entry(base.to_string())
        .and_modify(|cur| {
            if v > *cur {
                *cur = v;
            }
        })
        .or_insert(v);
}

/// 循环体里**被读**、但全函数没有任何定义者的 `base` 版本 —— 即「进循环时的未知值」。
///
/// 这是 `insert_loop_phis` 的 `outside_defs` 在「变量声明无初始化式」时唯一能拿到的
/// 入值：声明只 `Builder::define` 了一个版本号，没有对应指令，扫指令 dest 的表看不到它。
///
/// 多个候选在合法 C 里不该出现（循环前同名对象只有一个声明版本），出现时取**最小
/// 版本号**，保证 phi 的入值与产物字节可复现（HashMap 迭代序不得外泄）。
fn undefined_read_in_loop(
    func: &Function,
    loop_bbs: &[String],
    base: &str,
    defined: &HashSet<String>,
) -> Option<SsaVar> {
    let mut best: Option<SsaVar> = None;
    let mut consider = |v: &SsaVar| {
        if v.base != base || defined.contains(&v.name()) {
            return;
        }
        if best.as_ref().is_none_or(|b| v.version < b.version) {
            best = Some(v.clone());
        }
    };
    for name in loop_bbs {
        let Some(bb) = func.blocks.get(name) else {
            continue;
        };
        for inst in &bb.insts {
            for v in crate::ssa::ir::kind_operand_ssa_vars(&inst.kind) {
                consider(&v);
            }
        }
        for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
            consider(&v);
        }
        // 嵌套 phi 的入值也可能是「循环前那个未定义版本」（内层循环头）。
        for phi in &bb.phis {
            for (v, _) in &phi.incoming {
                consider(v);
            }
        }
    }
    best
}

/// 在 label BB 入口插入 phi 节点.
///
/// 当 goto 跳转到 label 时，变量版本可能与 label 正常入口不同.
/// 为每个被 goto 跨越的变量插入 phi 节点合并不同版本.
pub(super) fn insert_label_phis(
    func: &mut Function,
    label_bbs: &HashMap<String, String>,
    _label_var_snapshots: &HashMap<String, HashMap<String, SsaVar>>,
) {
    if label_bbs.is_empty() {
        return;
    }
    // 对每个 label BB，检查是否有多个前驱且前驱的变量版本不同
    // 先把待处理 BB 按名字排序: 不同 label 彼此独立, 但显式定序可防未来改成
    // 全局副作用型逻辑时重新引入 HashMap 迭代序泄漏。
    let mut label_bbs_sorted: Vec<&String> = label_bbs.values().collect();
    label_bbs_sorted.sort();
    for bb_name in label_bbs_sorted {
        let bb = match func.blocks.get(bb_name) {
            Some(b) => b,
            None => continue,
        };
        if bb.preds.len() <= 1 {
            continue; // 只有一个前驱，不需要 phi
        }
        // 收集每个前驱 BB 最后定义的变量版本
        let mut pred_vars: Vec<(String, HashMap<String, SsaVar>)> = Vec::new();
        for pred_name in &bb.preds {
            let pred_bb = match func.blocks.get(pred_name) {
                Some(b) => b,
                None => continue,
            };
            let mut vars: HashMap<String, SsaVar> = HashMap::new();
            for inst in &pred_bb.insts {
                if let Some(d) = &inst.dest {
                    vars.insert(d.base.clone(), d.clone());
                }
            }
            pred_vars.push((pred_name.clone(), vars));
        }
        if pred_vars.len() < 2 {
            continue;
        }
        // 找出在所有前驱中都有定义但版本不同的变量
        let first_vars = &pred_vars[0].1;
        let mut needs_phi: Vec<String> = Vec::new();
        // first_vars 是 HashMap, 必须先排序再收集, 否则 needs_phi 的序 (→ phi 在
        // BB 内的排列序) 会随进程随机种子变化。
        let mut var_names: Vec<&String> = first_vars.keys().collect();
        var_names.sort();
        for base in var_names {
            let var = &first_vars[base];
            let mut all_same = true;
            for (_, other_vars) in &pred_vars[1..] {
                if let Some(other_var) = other_vars.get(base) {
                    if other_var.name() != var.name() {
                        all_same = false;
                        break;
                    }
                }
            }
            if !all_same {
                needs_phi.push(base.clone());
            }
        }
        // 为需要 phi 的变量插入 phi 节点
        if !needs_phi.is_empty() {
            let bb = match func.blocks.get_mut(bb_name) {
                Some(b) => b,
                None => continue,
            };
            for base in &needs_phi {
                // 找到最高版本号 + 1 作为 phi 目标版本
                let max_version = pred_vars
                    .iter()
                    .filter_map(|(_, vars)| vars.get(base))
                    .map(|v| v.version)
                    .max()
                    .unwrap_or(0);
                let ty = pred_vars
                    .iter()
                    .filter_map(|(_, vars)| vars.get(base))
                    .next()
                    .map(|v| v.ty.clone())
                    .unwrap_or(Type::Int);
                let span = pred_vars
                    .iter()
                    .filter_map(|(_, vars)| vars.get(base))
                    .next()
                    .map(|v| v.span.clone())
                    .unwrap_or_else(|| func.span.clone());
                let phi_dest = SsaVar {
                    base: base.clone(),
                    version: max_version + 1,
                    ty,
                    span,
                };
                let incoming: Vec<(SsaVar, String)> = pred_vars
                    .iter()
                    .filter_map(|(pred_name, vars)| {
                        vars.get(base).map(|v| (v.clone(), pred_name.clone()))
                    })
                    .collect();
                if incoming.len() >= 2 {
                    bb.phis.push(Phi {
                        dest: phi_dest,
                        incoming,
                    });
                }
            }
        }
    }
}
