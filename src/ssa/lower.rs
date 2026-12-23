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
use crate::ssa::cfg::{collect_all_preds, ordered_block_names, term_succs};
use crate::ssa::ir::{
    rename_uses_in, rename_var_ssa, Function, Inst, InstKind, Operand, OrderedNameSet, Phi, SsaVar,
    Terminator,
};
#[derive(Default)]
struct IdentityHasher(u64);
impl std::hash::Hasher for IdentityHasher {
    fn finish(&self) -> u64 {
        // SplitMix finalizer: hashbrown needs both low bucket bits and top
        // 7 control-tag bits well mixed; raw sequential keys otherwise make
        // probe groups scan every occupied slot.
        let mut z = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
        }
        self.0 = h;
    }
    fn write_usize(&mut self, i: usize) {
        self.0 = i as u64;
    }
}
type IntHashMap<V> =
    std::collections::HashMap<usize, V, std::hash::BuildHasherDefault<IdentityHasher>>;
type IntHashSet = std::collections::HashSet<usize, std::hash::BuildHasherDefault<IdentityHasher>>;
type StrHashMap<V> =
    std::collections::HashMap<String, V, std::hash::BuildHasherDefault<IdentityHasher>>;

fn volatile_scalar_value_ty(ty: &Type) -> bool {
    !matches!(
        ty,
        Type::Array(_, _)
            | Type::Struct(_, _, _, _, _)
            | Type::Union(_, _, _, _, _)
            | Type::Vector(_, _)
            | Type::Complex(_)
            | Type::Imaginary(_)
            | Type::LongDouble
    )
}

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
    if let Expr::Deref {
        e: inner, ty: lty, ..
    } = l
    {
        if let Some((ident, var_ty, _deref_ty)) = crate::semantics::scalar_alias_deref(inner, lty) {
            if b.is_local_object(&ident.name) {
                let ident_expr = Expr::Ident {
                    name: ident,
                    span: span.clone(),
                    ty: var_ty.clone(),
                };
                return lower_lvalue(&ident_expr, _op, src, span, &var_ty, b);
            }
        }
        let addr = b.lower_expr(inner);
        let store_volatile = crate::ast::type_has_volatile(&inner.ty());
        let src_value = src.clone();
        b.emit(Inst {
            dest: None,
            kind: InstKind::Store {
                e: addr.clone(),
                src,
                is_volatile: store_volatile,
            },
            span: span.clone(),
        });
        if store_volatile && volatile_scalar_value_ty(ty) {
            // 赋值语句丢弃结果时不能为取值再读一次 volatile 对象；用源值按
            // 左值类型转换即可（与 `store_to_named_object` 同口径）。
            let dest = b.fresh("vstore", ty.clone(), span);
            b.emit(Inst {
                dest: Some(dest.clone()),
                kind: InstKind::Cast {
                    ty: ty.clone(),
                    e: src_value,
                },
                span: span.clone(),
            });
            b.define(dest.clone());
            return Some(dest);
        }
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
        let store_volatile = crate::ast::type_has_volatile(&arr.ty())
            || matches!(arr.as_ref(), Expr::Ident { name, .. }
                if b.is_volatile_object_name(&name.name));
        let src_value = src.clone();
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
        if store_volatile && volatile_scalar_value_ty(ty) {
            let dest = b.fresh("vidxstore", ty.clone(), span);
            b.emit(Inst {
                dest: Some(dest.clone()),
                kind: InstKind::Cast {
                    ty: ty.clone(),
                    e: src_value,
                },
                span: span.clone(),
            });
            b.define(dest.clone());
            return Some(dest);
        }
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
        let member_volatile = crate::ast::type_has_volatile(&obj_ty)
            || match expr.as_ref() {
                Expr::Ident { name, .. } => b.is_volatile_object_name(&name.name),
                Expr::Deref { e, .. } => {
                    matches!(e.ty(), Type::Ptr(qt) if qt.is_volatile())
                },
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
            let src_value = src.clone();
            b.emit(Inst {
                dest: None,
                kind: InstKind::Store {
                    e: addr.clone(),
                    src,
                    is_volatile: member_volatile,
                },
                span: span.clone(),
            });
            if member_volatile && volatile_scalar_value_ty(ty) {
                let dest = b.fresh("vmemstore", ty.clone(), span);
                b.emit(Inst {
                    dest: Some(dest.clone()),
                    kind: InstKind::Cast {
                        ty: ty.clone(),
                        e: src_value,
                    },
                    span: span.clone(),
                });
                b.define(dest.clone());
                return Some(dest);
            }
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
    // 同名局部被**不同类型**重复声明（遮蔽）时记下第一个名字。SSA 按基名
    // 建版本，重建只发一条声明 —— 两种类型的宽度/符号不同时无法共存，整函数
    // 必须退回 AST 通路（`unpackint` 的 `lua_Unsigned mask` / `int mask` 就是
    // 实测形状：64 位 mask 被按 32 位发，符号扩展整段失效）。
    conflict: &mut Option<String>,
    all_conflicts: &mut Vec<String>,
) {
    for item in items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                // extern 声明引用全局符号, 不作为局部变量收集
                if !v.is_extern {
                    if types
                        .get(v.name.name.as_str())
                        .is_some_and(|prev| *prev != v.ty)
                    {
                        all_conflicts.push(v.name.name.to_string());
                        if conflict.is_none() {
                            *conflict = Some(v.name.name.to_string());
                        }
                    }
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
                    collect_local_decls_expr(
                        init,
                        out,
                        types,
                        quals,
                        regnames,
                        conflict,
                        all_conflicts,
                    );
                }
            },
            BlockItem::Stmt(s) => {
                collect_local_decls_stmt(s, out, types, quals, regnames, conflict, all_conflicts)
            },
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
    // 同名局部被**不同类型**重复声明（遮蔽）时记下第一个名字。SSA 按基名
    // 建版本，重建只发一条声明 —— 两种类型的宽度/符号不同时无法共存，整函数
    // 必须退回 AST 通路（`unpackint` 的 `lua_Unsigned mask` / `int mask` 就是
    // 实测形状：64 位 mask 被按 32 位发，符号扩展整段失效）。
    conflict: &mut Option<String>,
    all_conflicts: &mut Vec<String>,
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
        Stmt::Block { b, .. } => {
            collect_local_decls(&b.items, out, types, quals, regnames, conflict, all_conflicts)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_local_decls_expr(cond, out, types, quals, regnames, conflict, all_conflicts);
            collect_local_decls_stmt(then_, out, types, quals, regnames, conflict, all_conflicts);
            if let Some(e) = else_ {
                collect_local_decls_stmt(e, out, types, quals, regnames, conflict, all_conflicts);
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
                collect_local_decls_stmt(i, out, types, quals, regnames, conflict, all_conflicts);
            }
            if let Some(c) = cond {
                collect_local_decls_expr(c, out, types, quals, regnames, conflict, all_conflicts);
            }
            if let Some(st) = step {
                collect_local_decls_expr(st, out, types, quals, regnames, conflict, all_conflicts);
            }
            collect_local_decls_stmt(body, out, types, quals, regnames, conflict, all_conflicts);
        },
        Stmt::While { cond, body, .. } => {
            collect_local_decls_expr(cond, out, types, quals, regnames, conflict, all_conflicts);
            collect_local_decls_stmt(body, out, types, quals, regnames, conflict, all_conflicts);
        },
        Stmt::Do { body, cond, .. } => {
            collect_local_decls_stmt(body, out, types, quals, regnames, conflict, all_conflicts);
            collect_local_decls_expr(cond, out, types, quals, regnames, conflict, all_conflicts);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_local_decls_expr(expr, out, types, quals, regnames, conflict, all_conflicts);
            collect_local_decls(prelude, out, types, quals, regnames, conflict, all_conflicts);
            for c in cases {
                collect_local_decls(
                    &c.body.items,
                    out,
                    types,
                    quals,
                    regnames,
                    conflict,
                    all_conflicts,
                );
            }
        },
        Stmt::Label { stmt, .. } => {
            collect_local_decls_stmt(stmt, out, types, quals, regnames, conflict, all_conflicts);
        },
        Stmt::Return { val: Some(e), .. } | Stmt::Expr { e, .. } => {
            collect_local_decls_expr(e, out, types, quals, regnames, conflict, all_conflicts);
        },
        Stmt::GotoIndirect { expr, .. } => {
            collect_local_decls_expr(expr, out, types, quals, regnames, conflict, all_conflicts);
        },
        Stmt::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                collect_local_decls_expr(x, out, types, quals, regnames, conflict, all_conflicts);
            }
        },
        Stmt::Invoke { call, .. } => {
            collect_local_decls_stmt(call, out, types, quals, regnames, conflict, all_conflicts)
        },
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
    // 同名局部被**不同类型**重复声明（遮蔽）时记下第一个名字。SSA 按基名
    // 建版本，重建只发一条声明 —— 两种类型的宽度/符号不同时无法共存，整函数
    // 必须退回 AST 通路（`unpackint` 的 `lua_Unsigned mask` / `int mask` 就是
    // 实测形状：64 位 mask 被按 32 位发，符号扩展整段失效）。
    conflict: &mut Option<String>,
    all_conflicts: &mut Vec<String>,
) {
    match e {
        Expr::StmtExpr { block, .. } => {
            collect_local_decls(&block.items, out, types, quals, regnames, conflict, all_conflicts)
        },
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            collect_local_decls_expr(l, out, types, quals, regnames, conflict, all_conflicts);
            collect_local_decls_expr(r, out, types, quals, regnames, conflict, all_conflicts);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_local_decls_expr(cond, out, types, quals, regnames, conflict, all_conflicts);
            collect_local_decls_expr(then_, out, types, quals, regnames, conflict, all_conflicts);
            collect_local_decls_expr(else_, out, types, quals, regnames, conflict, all_conflicts);
        },
        Expr::Call { callee, args, .. } => {
            collect_local_decls_expr(callee, out, types, quals, regnames, conflict, all_conflicts);
            for a in args {
                collect_local_decls_expr(a, out, types, quals, regnames, conflict, all_conflicts);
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
        | Expr::VaArg { ap: x, .. } => {
            collect_local_decls_expr(x, out, types, quals, regnames, conflict, all_conflicts)
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            for it in inits {
                match it {
                    crate::ast::InitItem::Expr(x) => collect_local_decls_expr(
                        x,
                        out,
                        types,
                        quals,
                        regnames,
                        conflict,
                        all_conflicts,
                    ),
                    crate::ast::InitItem::Designated { value, .. } => collect_local_decls_expr(
                        value,
                        out,
                        types,
                        quals,
                        regnames,
                        conflict,
                        all_conflicts,
                    ),
                }
            }
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                collect_local_decls_expr(x, out, types, quals, regnames, conflict, all_conflicts);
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
/// Full CFG-based SSA reconstruction for the MIR path.
pub(crate) fn repair_ssa_phis(func: &mut Function) {
    use std::collections::{BTreeSet, HashMap};
    let order = ordered_block_names(func);
    if !func.blocks.contains_key(&func.entry) {
        return;
    }
    for bb in func.blocks.values_mut() {
        bb.phis.clear();
    }
    crate::ssa::cfg::refresh_cfg(func);
    let doms = crate::ssa::dominators(func);
    let nblocks = order.len();
    let name_to_idx: HashMap<String, usize> = order
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), i))
        .collect();
    let reachable: Vec<usize> = (0..nblocks)
        .filter(|&i| doms.is_reachable(&order[i]))
        .collect();
    if reachable.is_empty() {
        return;
    }
    let mut reach_mask = vec![false; nblocks];
    for &b in &reachable {
        reach_mask[b] = true;
    }

    // Successor index lists for the current CFG (derived from terminators, the
    // same source as refresh_cfg, so stale succs caches cannot leak in).
    fn collect_succs(
        term: &Terminator,
        name_to_idx: &HashMap<String, usize>,
        out: &mut Vec<usize>,
    ) {
        let mut push = |name: &str| {
            if let Some(&i) = name_to_idx.get(name) {
                out.push(i);
            }
        };
        match term {
            Terminator::Jump(t) => push(t),
            Terminator::Branch { t, f, .. } => {
                push(t);
                push(f);
            },
            Terminator::SwitchTable {
                targets, default, ..
            } => {
                for t in targets {
                    push(t.as_str());
                }
                if !targets.iter().any(|t| t == default) {
                    push(default.as_str());
                }
            },
            Terminator::Dispatch { targets, .. } => {
                for t in targets {
                    push(t.as_str());
                }
            },
            Terminator::Ret { .. } | Terminator::Unreachable => {},
        }
    }
    let mut succs_idx: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    for (bi, name) in order.iter().enumerate() {
        if let Some(bb) = func.blocks.get(name) {
            collect_succs(&bb.term, &name_to_idx, &mut succs_idx[bi]);
        }
    }
    let mut preds_idx: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    for bi in 0..nblocks {
        for &s in &succs_idx[bi] {
            preds_idx[s].push(bi);
        }
    }

    fn visit_operand(o: &Operand, f: &mut dyn FnMut(&str)) {
        match o {
            Operand::Var(v) => f(v.base.as_str()),
            Operand::Phi(pairs) => {
                for (v, _) in pairs {
                    f(v.base.as_str());
                }
            },
            _ => {},
        }
    }
    fn visit_kind_uses(kind: &InstKind, f: &mut dyn FnMut(&str)) {
        if let InstKind::EhLandingPad { selector } = kind {
            f(selector.base.as_str());
            return;
        }
        crate::ssa::ir::for_each_inst_operand(kind, |o| visit_operand(o, f));
    }
    fn visit_term_uses(term: &Terminator, f: &mut dyn FnMut(&str)) {
        match term {
            Terminator::Ret { val: Some(o) } => visit_operand(o, f),
            Terminator::Branch { cond, .. } => visit_operand(cond, f),
            Terminator::SwitchTable { idx, .. } => visit_operand(idx, f),
            Terminator::Dispatch { target, .. } => visit_operand(target, f),
            _ => {},
        }
    }

    fn intern(
        name: &str,
        base_ids: &mut HashMap<String, u32>,
        base_names: &mut Vec<String>,
        base_ty: &mut Vec<Option<Type>>,
        max_version: &mut Vec<u32>,
        base_defs: &mut Vec<BTreeSet<usize>>,
    ) -> u32 {
        if let Some(&id) = base_ids.get(name) {
            return id;
        }
        let id = base_names.len() as u32;
        base_ids.insert(name.to_string(), id);
        base_names.push(name.to_string());
        base_ty.push(None);
        max_version.push(0);
        base_defs.push(BTreeSet::new());
        id
    }

    let mut base_ids: HashMap<String, u32> = HashMap::new();
    let mut base_names: Vec<String> = Vec::new();
    let mut base_ty: Vec<Option<Type>> = Vec::new();
    let mut max_version: Vec<u32> = Vec::new();
    let mut base_defs: Vec<BTreeSet<usize>> = Vec::new();
    let mut param_bases: Vec<u32> = Vec::new();
    for p in &func.params {
        let id = intern(
            &p.base,
            &mut base_ids,
            &mut base_names,
            &mut base_ty,
            &mut max_version,
            &mut base_defs,
        );
        if base_ty[id as usize].is_none() {
            base_ty[id as usize] = Some(p.ty.clone());
        }
        max_version[id as usize] = max_version[id as usize].max(p.version);
        if !param_bases.contains(&id) {
            param_bases.push(id);
        }
    }
    // Intern every base appearing in a use or definition so liveness can use
    // dense integer bitsets instead of string-keyed hash sets.
    for &bi in &reachable {
        let Some(bb) = func.blocks.get(&order[bi]) else {
            continue;
        };
        for inst in &bb.insts {
            visit_kind_uses(&inst.kind, &mut |base| {
                intern(
                    base,
                    &mut base_ids,
                    &mut base_names,
                    &mut base_ty,
                    &mut max_version,
                    &mut base_defs,
                );
            });
            if let Some(d) = &inst.dest {
                let id = intern(
                    &d.base,
                    &mut base_ids,
                    &mut base_names,
                    &mut base_ty,
                    &mut max_version,
                    &mut base_defs,
                );
                base_defs[id as usize].insert(bi);
                max_version[id as usize] = max_version[id as usize].max(d.version);
                if base_ty[id as usize].is_none() {
                    base_ty[id as usize] = Some(d.ty.clone());
                }
            }
            if let crate::ssa::ir::InstKind::InlineAsm { output_vars, .. } = &inst.kind {
                for v in output_vars.iter().flatten() {
                    let id = intern(
                        &v.base,
                        &mut base_ids,
                        &mut base_names,
                        &mut base_ty,
                        &mut max_version,
                        &mut base_defs,
                    );
                    base_defs[id as usize].insert(bi);
                    max_version[id as usize] = max_version[id as usize].max(v.version);
                    if base_ty[id as usize].is_none() {
                        base_ty[id as usize] = Some(v.ty.clone());
                    }
                }
            }
        }
        visit_term_uses(&bb.term, &mut |base| {
            intern(
                base,
                &mut base_ids,
                &mut base_names,
                &mut base_ty,
                &mut max_version,
                &mut base_defs,
            );
        });
    }
    for &id in &param_bases {
        let entry_idx = name_to_idx[&func.entry];
        base_defs[id as usize].insert(entry_idx);
    }
    let nb = base_names.len();
    let words = nb.div_ceil(64).max(1);

    // Dominator-tree children, sorted by block name for deterministic rename
    // traversal (matching the previous HashMap<String, Vec<String>> ordering).
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nblocks];
    for &bi in &reachable {
        if let Some(pid) = doms.idom_index_of(bi) {
            if pid != bi {
                children[pid].push(bi);
            }
        }
    }
    for v in children.iter_mut() {
        v.sort_by(|&a, &b| order[a].cmp(&order[b]));
    }

    // Pruned SSA liveness in bitset form: only insert a phi for a base live-in
    // at the merge block.  This preserves the exact liveness criterion while
    // avoiding per-block/per-variable String clones.
    let mut use_b: Vec<Vec<u64>> = vec![vec![0; words]; nblocks];
    let mut def_b: Vec<Vec<u64>> = vec![vec![0; words]; nblocks];
    for &bi in &reachable {
        let Some(bb) = func.blocks.get(&order[bi]) else {
            continue;
        };
        let mut defs = vec![0u64; words];
        let mut uses = vec![0u64; words];
        for inst in &bb.insts {
            visit_kind_uses(&inst.kind, &mut |base| {
                let id = base_ids[base] as usize;
                if defs[id >> 6] & (1u64 << (id & 63)) == 0 {
                    uses[id >> 6] |= 1u64 << (id & 63);
                }
            });
            if let Some(d) = &inst.dest {
                let id = base_ids[d.base.as_str()] as usize;
                defs[id >> 6] |= 1u64 << (id & 63);
            }
        }
        visit_term_uses(&bb.term, &mut |base| {
            let id = base_ids[base] as usize;
            if defs[id >> 6] & (1u64 << (id & 63)) == 0 {
                uses[id >> 6] |= 1u64 << (id & 63);
            }
        });
        use_b[bi] = uses;
        def_b[bi] = defs;
    }
    let mut live_in: Vec<Vec<u64>> = use_b.clone();
    let mut live_out: Vec<Vec<u64>> = vec![vec![0; words]; nblocks];
    let mut tmp_out = vec![0u64; words];
    let mut tmp_in = vec![0u64; words];
    loop {
        let mut changed = false;
        for &bi in reachable.iter().rev() {
            for w in tmp_out.iter_mut() {
                *w = 0;
            }
            for &s in &succs_idx[bi] {
                for (dst, src) in tmp_out.iter_mut().zip(live_in[s].iter()) {
                    *dst |= *src;
                }
            }
            for w in 0..words {
                tmp_in[w] = use_b[bi][w] | (tmp_out[w] & !def_b[bi][w]);
            }
            if tmp_out != live_out[bi] {
                live_out[bi].copy_from_slice(&tmp_out);
                changed = true;
            }
            if tmp_in != live_in[bi] {
                live_in[bi].copy_from_slice(&tmp_in);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Dominance frontiers as dense block indices.
    let mut df: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); nblocks];
    for &bi in &reachable {
        let preds: Vec<usize> = preds_idx[bi]
            .iter()
            .copied()
            .filter(|&p| reach_mask[p])
            .collect();
        if preds.len() < 2 {
            continue;
        }
        let bidom = doms.idom_index_of(bi);
        for p in preds {
            let mut runner = p;
            while Some(runner) != bidom {
                df[runner].insert(bi);
                match doms.idom_index_of(runner) {
                    Some(next) if next != runner => runner = next,
                    _ => break,
                }
            }
        }
    }
    let mut phi_info: Vec<(usize, usize)> = Vec::new();
    for id in 0..nb {
        if base_defs[id].is_empty() {
            continue;
        }
        let mut work: Vec<usize> = base_defs[id].iter().copied().collect();
        work.sort_by(|&a, &b| order[a].cmp(&order[b]));
        let mut has_phi: BTreeSet<usize> = BTreeSet::new();
        let bit = 1u64 << (id & 63);
        let word = id >> 6;
        while let Some(b) = work.pop() {
            for &f in &df[b] {
                if !reach_mask[f] {
                    continue;
                }
                if live_in[f][word] & bit == 0 {
                    continue;
                }
                if has_phi.insert(f) {
                    work.push(f);
                    phi_info.push((f, id));
                }
            }
        }
    }
    phi_info.sort_by(|&(ba, va), &(bb, vb)| {
        order[ba]
            .cmp(&order[bb])
            .then_with(|| base_names[va].cmp(&base_names[vb]))
    });
    for (block_idx, base_id) in phi_info {
        let base = base_names[base_id].clone();
        let ver = &mut max_version[base_id];
        *ver += 1;
        let ty = base_ty[base_id].clone().unwrap_or(Type::Int);
        let block_name = order[block_idx].clone();
        let span = func
            .blocks
            .get(&block_name)
            .and_then(|b| b.insts.first().map(|i| i.span.clone()))
            .unwrap_or_else(|| func.span.clone());
        let dest = SsaVar {
            base,
            version: *ver,
            ty,
            span,
        };
        if let Some(bb) = func.blocks.get_mut(&block_name) {
            bb.phis.push(Phi {
                dest,
                incoming: Vec::new(),
            });
        }
    }

    fn rename_block(
        func: &mut Function,
        bi: usize,
        order: &[String],
        children: &[Vec<usize>],
        name_to_idx: &HashMap<String, usize>,
        base_ids: &HashMap<String, u32>,
        current: &mut Vec<Option<SsaVar>>,
        undo: &mut Vec<(usize, Option<SsaVar>)>,
    ) {
        let mark = undo.len();
        let (phis, succs, block_name) = {
            let name = &order[bi];
            let bb = match func.blocks.get(name) {
                Some(bb) => bb,
                None => return,
            };
            let mut succs = Vec::new();
            collect_succs(&bb.term, name_to_idx, &mut succs);
            (bb.phis.len(), succs, name.clone())
        };
        if let Some(bb) = func.blocks.get(&block_name) {
            for idx in 0..phis {
                let dest = bb.phis[idx].dest.clone();
                let bid = base_ids[dest.base.as_str()] as usize;
                let old = current[bid].replace(dest);
                undo.push((bid, old));
            }
        }
        {
            let bb = func.blocks.get_mut(&block_name).unwrap();
            for inst in &mut bb.insts {
                {
                    let cur = &*current;
                    crate::ssa::ir::map_kind_vars_mut(&mut inst.kind, &mut |v| {
                        if let Some(&bid) = base_ids.get(v.base.as_str()) {
                            if let Some(nv) = cur[bid as usize].as_ref() {
                                *v = nv.clone();
                            }
                        }
                    });
                }
                if let Some(d) = inst.dest.clone() {
                    let bid = base_ids[d.base.as_str()] as usize;
                    let old = current[bid].replace(d);
                    undo.push((bid, old));
                }
                if let crate::ssa::ir::InstKind::InlineAsm { output_vars, .. } = &inst.kind {
                    for v in output_vars.iter().flatten() {
                        let bid = base_ids[v.base.as_str()] as usize;
                        let old = current[bid].replace(v.clone());
                        undo.push((bid, old));
                    }
                }
            }
            let cur = &*current;
            crate::ssa::ir::map_term_vars_mut(&mut bb.term, &mut |v| {
                if let Some(&bid) = base_ids.get(v.base.as_str()) {
                    if let Some(nv) = cur[bid as usize].as_ref() {
                        *v = nv.clone();
                    }
                }
            });
        }
        for &si in &succs {
            let sname = &order[si];
            if let Some(sbb) = func.blocks.get_mut(sname) {
                for phi in &mut sbb.phis {
                    if let Some(&bid) = base_ids.get(phi.dest.base.as_str()) {
                        if let Some(v) = current[bid as usize].as_ref() {
                            phi.incoming.push((v.clone(), block_name.clone()));
                        }
                    }
                }
            }
        }
        for &c in &children[bi] {
            rename_block(func, c, order, children, name_to_idx, base_ids, current, undo);
        }
        while undo.len() > mark {
            if let Some((bid, old)) = undo.pop() {
                current[bid] = old;
            }
        }
    }
    let mut current: Vec<Option<SsaVar>> = vec![None; nb];
    for p in &func.params {
        let bid = base_ids[p.base.as_str()] as usize;
        current[bid] = Some(p.clone());
    }
    let mut undo: Vec<(usize, Option<SsaVar>)> = Vec::new();
    let entry_idx = name_to_idx[&func.entry];
    rename_block(
        func,
        entry_idx,
        &order,
        &children,
        &name_to_idx,
        &base_ids,
        &mut current,
        &mut undo,
    );
    crate::ssa::cfg::refresh_cfg(func);
}

/// 沿 `start` 的支配链收集各基名的到达定义（最近块的最后定义优先）。
///
/// 口径与 `version_at` 逐字一致：块内 phis 后 insts，inst 覆盖 phi；链上先遇到的
/// 块通过 `or_insert` 胜出。区别是一次链走完所有基名，而不是每个基名爬一遍链并
/// 逐块重扫 phi/inst 找字符串匹配（多携带变量的大函数上是 O(基名 × 链长 × 块内指令)）。
fn reaching_defs_on_chain(
    func: &Function,
    doms: &crate::ssa::cfg::Dominators,
    start: &str,
) -> HashMap<String, SsaVar> {
    let mut out: HashMap<String, SsaVar> = HashMap::new();
    let mut cur = Some(start.to_string());
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(b) = cur {
        if !seen.insert(b.clone()) {
            break;
        }
        if let Some(bb) = func.blocks.get(&b) {
            let mut last: HashMap<&str, &SsaVar> = HashMap::new();
            for phi in &bb.phis {
                last.insert(phi.dest.base.as_str(), &phi.dest);
            }
            for inst in &bb.insts {
                if let Some(d) = &inst.dest {
                    last.insert(d.base.as_str(), d);
                }
            }
            for (base, v) in last {
                out.entry(base.to_string()).or_insert_with(|| v.clone());
            }
        }
        cur = doms.idom_of(&b).map(|s| s.to_string());
    }
    out
}

/// 按 SSA 名建「定义它的指令块」索引（每个名字按块出现顺序去重）。
fn build_def_blocks_by_name(func: &Function) -> StrHashMap<Vec<String>> {
    let mut defs: StrHashMap<Vec<String>> = StrHashMap::default();
    for (bname, bb) in &func.blocks {
        for inst in &bb.insts {
            let Some(d) = &inst.dest else { continue };
            crate::ssa::ir::with_ssa_name(d, |nm| match defs.get_mut(nm) {
                Some(v) => {
                    if v.last().is_none_or(|l| l != bname) {
                        v.push(bname.clone());
                    }
                },
                None => {
                    defs.insert(nm.to_string(), vec![bname.clone()]);
                },
            });
        }
    }
    defs
}

/// 图的最近环检查（Kahn）：无环函数不可能有回边，直接跳过 `dominators` 构造。
///
/// 只做保守预筛：有环（含不可约环）仍走原支配树判据，结论与旧路径逐字一致；
/// 无环时旧路径的 `back_edges` 必空，行为完全等价。
fn has_cycle(func: &Function) -> bool {
    let n = func.blocks.len();
    if n == 0 {
        return false;
    }
    let mut index: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, bb) in func.blocks.values().enumerate() {
        index.insert(bb.name.as_str(), i);
    }
    let mut succs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indegree: Vec<u32> = vec![0; n];
    for (i, bb) in func.blocks.values().enumerate() {
        for s in term_succs(&bb.term) {
            if let Some(&j) = index.get(s) {
                succs[i].push(j);
                indegree[j] += 1;
            }
        }
    }
    let mut stack: Vec<usize> = (0..n).filter(|&i| indegree[i] == 0).collect();
    let mut done = 0usize;
    while let Some(i) = stack.pop() {
        done += 1;
        for &j in &succs[i] {
            indegree[j] -= 1;
            if indegree[j] == 0 {
                stack.push(j);
            }
        }
    }
    done < n
}

/// 全函数「块 → 读到的 SSA 名」索引，供 `insert_loop_phis` 的出口 phi 判据查询。
///
/// 旧实现每个自然循环都重扫全函数所有块/指令收集 `outside_uses`，大函数上
/// 是 O(循环数 × 全函数指令数)（`shell.c:do_meta_command` 71 个循环实测占
/// `insert_loop_phis` 近一半）。这里只在进入循环处理前建一次索引；循环内对
/// 指令/phi 的改名或新增 phi 都会精确标脏相关块，下一轮查询前按块重建。
struct BlockUseIndex {
    idx_by_name: HashMap<String, usize>,
    block_keys: Vec<HashSet<String>>,
    key_blocks: HashMap<String, HashSet<usize>>,
    dirty: Vec<bool>,
    dirty_list: Vec<usize>,
}

impl BlockUseIndex {
    fn collect_keys(bb: &crate::ssa::ir::BasicBlock, out: &mut HashSet<String>) {
        for inst in &bb.insts {
            crate::ssa::ir::for_each_inst_operand(&inst.kind, |o| match o {
                Operand::Var(v) => {
                    out.insert(v.name());
                },
                Operand::Phi(pairs) => {
                    for (v, _) in pairs {
                        out.insert(v.name());
                    }
                },
                _ => {},
            });
        }
        for v in crate::ssa::ir::term_operand_ssa_vars(&bb.term) {
            out.insert(v.name());
        }
        for phi in &bb.phis {
            for (v, _) in &phi.incoming {
                out.insert(v.name());
            }
        }
    }

    fn new(func: &Function, order: &[String]) -> Self {
        let mut idx_by_name = HashMap::with_capacity(order.len());
        let mut block_keys = vec![HashSet::new(); order.len()];
        let mut key_blocks: HashMap<String, HashSet<usize>> = HashMap::new();
        for (idx, name) in order.iter().enumerate() {
            idx_by_name.insert(name.clone(), idx);
            let Some(bb) = func.blocks.get(name) else {
                continue;
            };
            let mut keys = HashSet::new();
            Self::collect_keys(bb, &mut keys);
            for key in &keys {
                key_blocks.entry(key.clone()).or_default().insert(idx);
            }
            block_keys[idx] = keys;
        }
        let n = order.len();
        Self {
            idx_by_name,
            block_keys,
            key_blocks,
            dirty: vec![false; n],
            dirty_list: Vec::new(),
        }
    }

    fn mark_dirty_idx(&mut self, idx: usize) {
        if self.dirty[idx] {
            return;
        }
        for key in &self.block_keys[idx] {
            if let Some(blocks) = self.key_blocks.get_mut(key) {
                blocks.remove(&idx);
            }
        }
        self.block_keys[idx].clear();
        self.dirty[idx] = true;
        self.dirty_list.push(idx);
    }

    fn mark_dirty_block(&mut self, name: &str) {
        if let Some(&idx) = self.idx_by_name.get(name) {
            self.mark_dirty_idx(idx);
        }
    }

    fn mark_dirty_keys<'a>(&mut self, keys: impl Iterator<Item = &'a String>) {
        let mut ids = Vec::new();
        for key in keys {
            if let Some(blocks) = self.key_blocks.get(key) {
                ids.extend(blocks.iter().copied());
            }
        }
        ids.sort_unstable();
        ids.dedup();
        for idx in ids {
            self.mark_dirty_idx(idx);
        }
    }

    fn refresh(&mut self, func: &Function, order: &[String]) {
        while let Some(idx) = self.dirty_list.pop() {
            if !self.dirty[idx] {
                continue;
            }
            self.dirty[idx] = false;
            let Some(bb) = func.blocks.get(&order[idx]) else {
                continue;
            };
            let mut keys = HashSet::new();
            Self::collect_keys(bb, &mut keys);
            for key in &keys {
                self.key_blocks.entry(key.clone()).or_default().insert(idx);
            }
            self.block_keys[idx] = keys;
        }
    }

    fn used_outside(&self, name: &str, in_body: &HashSet<String>, order: &[String]) -> bool {
        self.key_blocks
            .get(name)
            .is_some_and(|blocks| blocks.iter().any(|&idx| !in_body.contains(&order[idx])))
    }
}

pub(super) fn insert_loop_phis(func: &mut Function, emit_exit_phis: bool, wide_rename: bool) {
    if !has_cycle(func) {
        return;
    }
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
    let mut defined_names: HashSet<String> = {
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
    // 「SSA 名 → 定义它的块」索引按需构建（只在真有循环携带变量要归位时扫一次），
    // 避免给无携带变量的小循环白付全函数指令扫描。
    let mut def_blocks_by_name: Option<StrHashMap<Vec<String>>> = None;
    // 一次预计算：块序、每块按「指令后 phi」覆盖的最后定义、全局最大版本。
    // 旧实现每条回边都重扫全函数所有块/指令来重建这两张表，解释器主循环上
    // `insert_loop_phis` 实测 5 s+；这些表在循环间只增不减（新 phi 追加时同步）。
    let order = ordered_block_names(func);
    let mut use_index = BlockUseIndex::new(func, &order);
    let mut block_last_defs: HashMap<String, HashMap<String, SsaVar>> = HashMap::new();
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
    }
    for bb_name in &order {
        let Some(bb) = func.blocks.get(bb_name) else {
            continue;
        };
        let mut defs: HashMap<String, SsaVar> = HashMap::new();
        for inst in &bb.insts {
            if let Some(d) = &inst.dest {
                bump_version(&mut max_version, &d.base, d.version);
                defs.insert(d.base.clone(), d.clone());
            }
        }
        for phi in &bb.phis {
            bump_version(&mut max_version, &phi.dest.base, phi.dest.version);
            defs.insert(phi.dest.base.clone(), phi.dest.clone());
        }
        block_last_defs.insert(bb_name.clone(), defs);
    }
    let mut back_by_header: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (latch, header) in &back_edges {
        back_by_header
            .entry(header.clone())
            .or_default()
            .push(latch.clone());
    }
    for (header, latches) in back_by_header {
        let latch = latches[0].clone();
        // Collect loop body blocks: all blocks that can reach any latch
        // without going through the header.
        let loop_bbs = crate::ssa::cfg::find_loop_body_multi(func, &header, &latches);
        let in_body: HashSet<String> = loop_bbs.iter().cloned().collect();
        // 体内基名 → 体内最后一个定义 (回边带回来的值)。
        let mut body_defs: HashMap<String, SsaVar> = HashMap::new();
        for bb_name in &order {
            if !in_body.contains(bb_name) {
                continue;
            }
            if let Some(defs) = block_last_defs.get(bb_name) {
                for (base, v) in defs {
                    body_defs.insert(base.clone(), v.clone());
                }
            }
        }
        // 先一次性收集循环体内「读到了全函数无定义版本」的基名（每个基名取最小
        // 版本）。旧实现对每个 body base 单独重扫整个循环体，局部变量多的循环上
        // 退化成 O(基名数 × 循环体指令数)；`sqlite3VdbeExec` 实测 5 s。
        let mut undefined_reads: HashMap<String, SsaVar> = HashMap::new();
        {
            let mut consider = |v: &SsaVar| {
                if defined_names.contains(&v.name()) {
                    return;
                }
                let e = undefined_reads
                    .entry(v.base.clone())
                    .or_insert_with(|| v.clone());
                if v.version < e.version {
                    *e = v.clone();
                }
            };
            for name in &loop_bbs {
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
                for phi in &bb.phis {
                    for (v, _) in &phi.incoming {
                        consider(v);
                    }
                }
            }
        }
        // header 已有的 phi (多回边/内层循环重复处理时) 不重复创建。
        let existing_phi: HashSet<String> = func
            .blocks
            .get(&header)
            .map(|b| b.phis.iter().map(|p| p.dest.base.clone()).collect())
            .unwrap_or_default();
        // 真正的 preheader: header 的前驱中**不被 header 支配**者。
        //
        // 旧实现用 `!in_body.contains(pred)`，而 `in_body` 只按**单个 latch** 求
        // 自然循环体：`while` 里有 `continue` 时，另一条分支（`if.end.0`）不在
        // 这个 latch 的反向可达集里，于是被误当成循环外前驱 —— 入值从循环体内
        // 取到，`entry == body` 直接把 phi 跳过，循环变量永不回灌（实测 O3 的
        // 展开循环死循环）。支配判据与 latch 无关：自然循环体里的块全被 header
        // 支配，preheader 一定不被支配。
        let preheader = all_preds.get(&header).and_then(|ps| {
            let mut outside: Vec<&String> = ps
                .iter()
                .filter(|p| doms.is_reachable(p.as_str()) && !doms.dominates(&header, p.as_str()))
                .collect();
            outside.sort();
            outside.first().map(|p| (*p).clone())
        });
        let mut new_phis: Vec<Phi> = Vec::new();
        let mut renames: HashMap<String, SsaVar> = HashMap::new();
        let mut loop_phi_info: Vec<(String, SsaVar, SsaVar)> = Vec::new();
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
        let header_back_edges = latches.len();
        // 循环体里所有「跳到体外的边」的目标。出口 phi 仍只在唯一出口时建；
        // 但 **rename 作用域** 要用它来排除「循环之后」的块（见文件末尾）。
        let mut exit_targets: Vec<String> = Vec::new();
        for b in &loop_bbs {
            let Some(bb) = func.blocks.get(b) else {
                continue;
            };
            for s in term_succs(&bb.term) {
                if s == header.as_str() || in_body.contains(s) {
                    continue;
                }
                if !exit_targets.iter().any(|t| t == s) {
                    exit_targets.push(s.to_string());
                }
            }
        }
        exit_targets.sort();
        let mut exit_block: Option<String> = None;
        if header_back_edges == 1 && !loop_bbs.is_empty() && exit_targets.len() == 1 {
            exit_block = exit_targets.first().cloned();
        }
        if exit_block.is_some() {
            use_index.refresh(func, &order);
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
        // preheader 末尾各基名的到达定义。沿支配链**一次**走完并把每个块内每个
        // 基名的最后一个定义 `or_insert` 进去；不要在 base 循环里逐次爬链 ——
        // 后者是 O(基名数 × 链长 × 块内指令)，`luaV_execute` 上把建 IR 拖慢 3×。
        //
        // 支配链上最近的定义就是所有到 preheader 的路径上都会先遇到的版本：
        // 嵌套循环的内层入口因此拿**外层循环头 phi 的合并值**，而不是 RPO 里更靠后
        // 的出口 phi（旧实现按「header 之前的最后一个定义」会拿错）。
        let mut reaching: HashMap<String, SsaVar> = HashMap::new();
        if let Some(p) = preheader.as_deref() {
            reaching = reaching_defs_on_chain(func, &doms, p);
        }
        // The value carried on the back edge is the reaching definition at the
        // end of the latch block, not the last textual definition anywhere in
        // the loop body (RPO can visit a non-dominating sibling branch later).
        let mut latch_chain: Vec<String> = Vec::new();
        {
            let mut cur = Some(latch.clone());
            let mut seen: HashSet<String> = HashSet::new();
            while let Some(b) = cur {
                if !seen.insert(b.clone()) {
                    break;
                }
                if !in_body.contains(&b) {
                    break;
                }
                latch_chain.push(b.clone());
                cur = doms.idom_of(&b).map(|s| s.to_string());
            }
        }
        let mut latch_reaching: HashMap<String, SsaVar> = HashMap::new();
        for base in body_defs.keys() {
            if let Some(v) = latch_chain
                .iter()
                .find_map(|b| block_last_defs.get(b).and_then(|defs| defs.get(base)))
            {
                latch_reaching.insert(base.clone(), v.clone());
            }
        }
        // header 的全部前驱（排序去重）及其到达定义：每个循环头只算一次，避免在
        // 每个循环携带基名上重复 clone/sort 前驱表、重复 `version_at` 爬支配链。
        // preheader 的到达定义就是上面的 `reaching`（`entry_var` 已涵盖其回退）。
        let mut header_preds = all_preds.get(&header).cloned().unwrap_or_default();
        header_preds.sort();
        header_preds.dedup();
        // 到达定义表按需构建：没有新 phi 要建的循环头（已有 phi / 无携带变量）不付
        // 爬支配链的扫描开销。
        let mut header_reaching: Option<Vec<(String, Option<HashMap<String, SsaVar>>)>> = None;
        let mut body_def_names: Vec<&String> = body_defs.keys().collect();
        body_def_names.sort();
        for base in body_def_names {
            if existing_phi.contains(base.as_str()) {
                continue;
            }
            let body_var = latch_reaching.get(base).unwrap_or(&body_defs[base]);
            // 入值 = preheader 末尾的到达定义（沿支配链找）。参数在 IR 里没有定义
            // 指令，到达定义查不到时退回参数版本；两者都没有则是「进循环时读未知
            // 值」，取体内那个无定义版本。
            //
            // 【循环前没有定义者】C 里就是「进循环时读的是未初始化的值」。
            // 旧实现直接 `continue` ⇒ 循环体内对它的读还指着循环前那个版本，
            // 而那个版本在 IR 里没有定义者；SCCP 于是把体内**唯一的**定义当成
            // 所有路径上的值，把它代进体后半段的读。实测 torture `961004-1.c`：
            //     for (i = 0; i < 2; i++) { if (k) { if (j != 2) abort(); }
            //                               else { j = 2; k++; } }
            // `j` 声明无初始化式，`if.then` 读的 `j.1` 无定义、`if.else` 写
            // `j.2`，SCCP 删掉 `j.2` 并把它代进 `j.1` ⇒ 第一轮就走进 abort，
            // 而 `k` 是全局、两条边都可达。
            let entry_var = reaching
                .get(base.as_str())
                .cloned()
                .or_else(|| func.params.iter().find(|p| p.base == *base).cloned())
                .or_else(|| undefined_reads.get(base.as_str()).cloned());
            let entry_var = match entry_var {
                Some(v) => v,
                // 体内没有「读未定义版本」的形状（例如变量声明在循环体内、
                // 每轮先写后读）：不建 phi，保持原状。
                None => continue,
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
            defined_names.insert(phi_dest.name());
            if header_reaching.is_none() {
                let mut maps = Vec::with_capacity(header_preds.len());
                for p in &header_preds {
                    if Some(p) == preheader.as_ref() {
                        maps.push((p.clone(), None));
                    } else {
                        maps.push((p.clone(), Some(reaching_defs_on_chain(func, &doms, p))));
                    }
                }
                header_reaching = Some(maps);
            }
            let header_reaching = header_reaching.as_ref().expect("just initialized");
            let mut incoming: Vec<(SsaVar, String)> = Vec::new();
            for (p, map_opt) in header_reaching {
                let v = match map_opt {
                    None => Some(entry_var.clone()),
                    Some(map) => map.get(base.as_str()).cloned().or_else(|| {
                        if p == &latch {
                            Some(body_var.clone())
                        } else {
                            None
                        }
                    }),
                };
                if let Some(v) = v {
                    incoming.push((v, p.clone()));
                }
            }
            if incoming.len() < 2 {
                incoming = vec![
                    (entry_var.clone(), preheader.clone().unwrap_or_else(|| "__entry".into())),
                    (body_var.clone(), latch.clone()),
                ];
            }
            new_phis.push(Phi {
                dest: phi_dest.clone(),
                incoming,
            });
            // 关键一步: 循环体内所有对该变量的读改写都指向 phi dest。不做这步,
            // 「每轮读上一轮的值」在 IR 里根本不存在, 任何常量传播/值编号都会
            // 把循环携带变量在进循环前的初值传进体里。
            renames.insert(entry_var.name(), phi_dest.clone());
            loop_phi_info.push((base.clone(), body_var.clone(), phi_dest.clone()));
            // 出口 phi: 体内版本在体外被读 ⇒ 出口处必须有合并定义。
            let outside_used = emit_exit_phis
                && exit_block.is_some()
                && use_index.used_outside(&body_var.name(), &in_body, &order);
            if outside_used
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
                        defined_names.insert(dest.name());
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
                use_index.mark_dirty_block(e);
                if let Some(defs) = block_last_defs.get_mut(e) {
                    for phi in &exit_phis {
                        defs.insert(phi.dest.base.clone(), phi.dest.clone());
                    }
                }
                if let Some(bb) = func.blocks.get_mut(e) {
                    bb.phis.extend(exit_phis);
                }
            }
            if !exit_renames.is_empty() {
                use_index.mark_dirty_keys(exit_renames.keys());
                // 出口 phi 覆盖的是「循环之后」的读: 只改循环体外的块。
                let outside: HashSet<String> = order
                    .iter()
                    .filter(|b| !in_body.contains(*b))
                    .cloned()
                    .collect();
                rename_uses_in(func, &outside, &exit_renames);
            }
        }
        if !new_phis.is_empty() {
            use_index.mark_dirty_block(&header);
            if let Some(defs) = block_last_defs.get_mut(&header) {
                for phi in &new_phis {
                    defs.insert(phi.dest.base.clone(), phi.dest.clone());
                }
            }
        }
        if let Some(bb) = func.blocks.get_mut(&header) {
            bb.phis.extend(new_phis);
        }
        if !renames.is_empty() {
            use_index.mark_dirty_keys(renames.keys());
            // 改名作用域不能只用「自然循环体」（能回到 latch 的块）：循环体里的
            // **侧出口**（`if (i==1) return …`、`break`）不回到 latch，因此不在
            // `in_body` 里，但它们的读同样应该看到循环头 phi 的合并值。旧作用域
            // 漏掉这些块；基名塌缩下看不出来，按版本分裂后侧出口读到进循环前的
            // 版本（实测 `side_effect = 100 + i` 得到 100 而不是 101）。
            //
            // 正确范围 = header 支配的块 − 各出口目标的支配子树（那是「循环之后」，
            // 应读出口值而不是循环头 phi）。`for.cond` 这类 preheader 不被 header
            // 支配，自动排除。
            let scope: HashSet<String> = if wide_rename {
                let mut scope: HashSet<String> = in_body.clone();
                for bname in &order {
                    if doms.dominates(&header, bname) {
                        scope.insert(bname.clone());
                    }
                }
                // 减掉「不经循环头就能到达」的块：那是零次迭代/循环之后的区域，
                // 读的应是入口值或出口 phi，不是循环头 phi。侧出口（return/break）
                // 只能经循环头到达，因此留在 scope 里。
                let mut avoid_header: HashSet<String> = HashSet::new();
                let mut stack = vec![func.entry.clone()];
                while let Some(b) = stack.pop() {
                    if b == header {
                        continue; // 不穿过循环头
                    }
                    if !avoid_header.insert(b.clone()) {
                        continue;
                    }
                    if let Some(bb) = func.blocks.get(&b) {
                        for s in term_succs(&bb.term) {
                            stack.push(s.to_string());
                        }
                    }
                }
                for bname in &avoid_header {
                    scope.remove(bname);
                }
                scope
            } else {
                // analysis-only：IR 不重建，只需保持旧的活性/发号行为；大函数
                // （解释器主循环）上逐循环 BFS 会把编译时间翻倍。
                in_body.clone()
            };
            rename_uses_in(func, &scope, &renames);
            // Uses of the latch-side version inside the loop scope that are not
            // dominated by that version's definition are stale (a rebuilt flat
            // CFG can be lowered in a different textual order than CFG order).
            // Route them through the loop header phi.
            //
            // 开销：旧实现每个循环携带变量都重扫全函数每条指令找定义块（还逐 dest
            // 调 `name()` 分配），再对每个 scope 块调一次 `rename_uses_in`（后者
            // 本身每次扫全函数）。改为定义块索引一次建好 + 每块合并成一张改名表
            // 后单遍应用，语义与逐个变量顺序改名完全一致（各携带变量键互不相同）。
            if !loop_phi_info.is_empty() {
                let def_blocks_by_name =
                    def_blocks_by_name.get_or_insert_with(|| build_def_blocks_by_name(func));
                // scope 与定义块的支配关系用已解析下标比较，避免每个 (变量×块×定义块)
                // 组合都做两次字符串 HashMap 查找。
                let scope_idx: Vec<(&str, Option<usize>)> = scope
                    .iter()
                    .map(|b| (b.as_str(), doms.index_of(b)))
                    .collect();
                let mut per_block: StrHashMap<HashMap<String, SsaVar>> = StrHashMap::default();
                for (_base, body_var, phi_dest) in &loop_phi_info {
                    let body_name = body_var.name();
                    if body_name == phi_dest.name() {
                        continue;
                    }
                    let def_blocks = def_blocks_by_name.get(&body_name);
                    let def_idx: Vec<Option<usize>> = def_blocks
                        .map(|dbs| dbs.iter().map(|db| doms.index_of(db)).collect())
                        .unwrap_or_default();
                    for (bname, b_idx) in &scope_idx {
                        let dominated = match b_idx {
                            Some(bi) => def_idx
                                .iter()
                                .any(|di| di.is_some_and(|di| doms.dominates_index(di, *bi))),
                            None => false,
                        };
                        if dominated {
                            continue;
                        }
                        per_block
                            .entry((*bname).to_string())
                            .or_default()
                            .entry(body_name.clone())
                            .or_insert_with(|| phi_dest.clone());
                    }
                }
                if !per_block.is_empty() {
                    for map in per_block.values() {
                        use_index.mark_dirty_keys(map.keys());
                    }
                    for bb in func.blocks.values_mut() {
                        if let Some(map) = per_block.get(&bb.name) {
                            for inst in &mut bb.insts {
                                crate::ssa::ir::rename_kind_uses(&mut inst.kind, map);
                            }
                            crate::ssa::ir::rename_term_uses(&mut bb.term, map);
                        }
                        for phi in &mut bb.phis {
                            for (v, pred) in &mut phi.incoming {
                                if let Some(map) = per_block.get(pred) {
                                    rename_var_ssa(v, map);
                                }
                            }
                        }
                    }
                }
            }
            if wide_rename {
                // 汇合块本身可能在 scope 之外（循环出口/循环之后的块），但它的 phi
                // 若有一行来自 scope 内的前驱（典型：`break` 边），那一行的值仍要跟着
                // 改名。`rename_uses_in` 只处理 scope 内的块，这里补一遍「按 pred 判断」
                // 的 phi incoming 改名。
                for bb in func.blocks.values_mut() {
                    for phi in &mut bb.phis {
                        for (v, pred) in &mut phi.incoming {
                            if scope.contains(pred) {
                                rename_var_ssa(v, &renames);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn bump_version(map: &mut HashMap<String, u32>, base: &str, v: u32) {
    if let Some(cur) = map.get_mut(base) {
        if v > *cur {
            *cur = v;
        }
    } else {
        map.insert(base.to_string(), v);
    }
}

// `undefined_reads` 在 `insert_loop_phis` 内按循环体一次性收集：循环体里被读、
// 但全函数没有任何定义者的版本——即「进循环时的未知值」。旧实现按每个 body base
// 重扫整个循环体，在局部变量多的解释器主循环上退化到秒级；收集顺序与 tie-break
// （同版本取先遇到者、更低版本替换）保持不变，phi 入值与产物字节不受影响。

/// `DCC_LABEL_PHI_STRICT`（默认开）：label 汇合点的 phi 用**严格口径**。
///
/// 严格口径与旧口径差三处，每一处都会改变产物：
///   * **判据**：旧口径只看**第一个**前驱定义的变量（`first_vars`），第一个前驱
///     没定义某个基名时整族漏掉；严格口径看**所有前驱定义的并集**，并且用
///     支配链回溯补上前驱自己没定义的那些入边。
///   * **版本号**：旧口径取「前驱里的最大版本 + 1」，两个 label 各自建 phi 时
///     可能撞名；严格口径取「函数全局最大版本 + 1」并逐个递增。
///   * **改名作用域**：旧口径没有改名（label BB 内的读仍指向被 phi 取代的旧
///     版本）；严格口径按**支配关系**逐 label BB 改名，作用域是该 label BB
///     支配的块集合。
///
/// `=0` 逐字回到改动前的实现（`insert_label_phis_legacy`），用于 A/B 与
/// 「关掉新行为 ⇒ 产物逐字节回到基线」的回滚臂。
fn label_phi_strict_enabled() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("DCC_LABEL_PHI_STRICT")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}

/// 在 label BB 入口插入 phi 节点.
///
/// 当 goto 跳转到 label 时，变量版本可能与 label 正常入口不同.
/// 为每个被 goto 跨越的变量插入 phi 节点合并不同版本.
///
/// **严格口径**（`DCC_LABEL_PHI_STRICT` 默认开）的三条不变式：
///   * 判据看**所有前驱**（含支配链回溯），不漏「第一个前驱没定义」的基名；
///   * phi dest 的版本取全局最大 + 1，两处 phi 不会撞名；
///   * 改名按**支配关系**逐 label BB 进行，作用域是该 label 支配的块集合。
///
/// 旧口径的判据、版本号与「不改名」都留在 [`insert_label_phis_legacy`]，
/// `=0` 时逐字回到它。
pub(super) fn insert_label_phis(
    func: &mut Function,
    label_bbs: &HashMap<String, String>,
    label_var_snapshots: &HashMap<String, HashMap<String, SsaVar>>,
) {
    if !label_phi_strict_enabled() {
        return insert_label_phis_legacy(func, label_bbs);
    }
    insert_label_phis_strict(func, label_bbs, label_var_snapshots);
}

/// 改动前的 label phi 插入：逐字保留旧实现（`=0` 回滚臂用）。
///
/// 旧口径的三条性质都是「已知不完整」，但它们**就是**基线产物：回滚臂要求
/// 关掉新行为后产物逐字节回到改动前，所以这里不能顺手修任何一处。
///   * 判据只看第一个前驱定义的变量（`first_vars`）—— 第一个前驱没定义的
///     基名整族漏掉；
///   * 版本号取「前驱里的最大版本 + 1」—— 两个 label 各自建 phi 时可能撞名；
///   * **不改名** —— label BB 里的读仍指向被 phi 取代的旧版本。
fn insert_label_phis_legacy(func: &mut Function, label_bbs: &HashMap<String, String>) {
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

/// 严格口径的 label phi 插入（`DCC_LABEL_PHI_STRICT` 默认开）。
///
/// **改名的作用域是「按支配关系逐个 label BB」**，不是「全局一张表打所有 label BB」。
/// 后者有两个洞:
///   * 两个 label BB 对**同一个基名**各自建 phi 时，全局表里后写的那个 dest 覆盖
///     前一个，于是前一个 label 里的读被改成**另一个** label 的 phi dest —— 读到的
///     是别的汇合点的合并值。
///   * 改名只落在 label BB 自身，而 phi 的效力覆盖它**支配**的所有后继块：那些块里
///     记的旧版本名已经被 phi 取代，不改就读到被取代的版本。
/// 正确的口径: 一个块里的读只受**它自己 + 它所有支配祖先**上的 phi 影响。所以
/// 这里按支配深度从浅到深逐个处理，每个 label BB 只用**自己那张表**改**自己支配的
/// 块集合**；多级 phi 的链式替换由「浅的先改」自然级联（浅层把 `x.3` 改成 `x.4`，
/// 深层再把 `x.4` 改成 `x.5`）。
fn insert_label_phis_strict(
    func: &mut Function,
    label_bbs: &HashMap<String, String>,
    label_var_snapshots: &HashMap<String, HashMap<String, SsaVar>>,
) {
    if label_bbs.is_empty() {
        return;
    }
    // 所有 label BB 都只有 <=1 个有效前驱时不需要任何 phi：在算支配树与全函数
    // 定义索引之前直接返回（这类函数原先白付两张表的构造）。
    if !label_bbs.values().any(|bb_name| {
        func.blocks.get(bb_name).is_some_and(|bb| {
            bb.preds
                .iter()
                .filter(|p| func.blocks.contains_key(*p))
                .count()
                >= 2
        })
    }) {
        return;
    }
    // 支配树在这里就要用：入边的补全（沿支配链回溯版本）与改名的作用域
    // （按支配关系划定）都靠它。插入 phi 不改 CFG，所以这份支配关系在
    // 后面仍然有效。
    let doms = crate::ssa::dominators(func);
    // 对每个 label BB，检查是否有多个前驱且前驱的变量版本不同
    // 先把待处理 BB 按名字排序: 不同 label 彼此独立, 但显式定序可防未来改成
    // 全局副作用型逻辑时重新引入 HashMap 迭代序泄漏。
    let mut label_bbs_sorted: Vec<&String> = label_bbs.values().collect();
    label_bbs_sorted.sort();
    let mut snapshot_by_bb: StrHashMap<&HashMap<String, SsaVar>> = StrHashMap::default();
    for (src, bb) in label_bbs {
        if let Some(snap) = label_var_snapshots.get(src) {
            snapshot_by_bb.insert(bb.clone(), snap);
        }
    }
    // 每个 label BB **自己**的改名表（被取代的版本名 → 该 BB 的 phi dest）。
    let mut own_renames: HashMap<String, HashMap<String, SsaVar>> = HashMap::new();
    // Index definitions by (block index, base id) once instead of rescanning
    // whole instruction lists.  Effective versions at a predecessor are built
    // by walking its dominator chain once and merging block definition maps;
    // the previous per-(predecessor, base) walk was quadratic on shell.c's
    // label-heavy functions.
    #[derive(Clone, Copy)]
    struct DefLoc {
        version: u32,
        is_phi: bool,
        index: u32,
    }
    fn resolve_def(
        func: &Function,
        doms: &crate::ssa::cfg::Dominators,
        block: usize,
        loc: DefLoc,
    ) -> Option<SsaVar> {
        let bb = func.blocks.get(doms.name_at(block)?)?;
        if loc.is_phi {
            bb.phis.get(loc.index as usize).map(|p| p.dest.clone())
        } else {
            bb.insts
                .get(loc.index as usize)
                .and_then(|i| i.dest.clone())
        }
    }
    let nblocks = doms.block_count();
    let mut base_ids: StrHashMap<usize> = StrHashMap::default();
    let mut base_names: Vec<String> = Vec::new();
    let mut max_version_by_base: Vec<u32> = Vec::new();
    let mut block_last: Vec<IntHashMap<DefLoc>> =
        (0..nblocks).map(|_| IntHashMap::default()).collect();
    for (bb_name, bb) in &func.blocks {
        let Some(bi) = doms.index_of(bb_name) else {
            continue;
        };
        for (idx, phi) in bb.phis.iter().enumerate() {
            let id = if let Some(&id) = base_ids.get(&phi.dest.base) {
                id
            } else {
                let id = base_names.len();
                base_ids.insert(phi.dest.base.clone(), id);
                base_names.push(phi.dest.base.clone());
                max_version_by_base.push(0);
                id
            };
            max_version_by_base[id] = max_version_by_base[id].max(phi.dest.version);
            block_last[bi].insert(
                id,
                DefLoc {
                    version: phi.dest.version,
                    is_phi: true,
                    index: idx as u32,
                },
            );
        }
        for (idx, inst) in bb.insts.iter().enumerate() {
            if let Some(d) = &inst.dest {
                let id = if let Some(&id) = base_ids.get(&d.base) {
                    id
                } else {
                    let id = base_names.len();
                    base_ids.insert(d.base.clone(), id);
                    base_names.push(d.base.clone());
                    max_version_by_base.push(0);
                    id
                };
                max_version_by_base[id] = max_version_by_base[id].max(d.version);
                block_last[bi].insert(
                    id,
                    DefLoc {
                        version: d.version,
                        is_phi: false,
                        index: idx as u32,
                    },
                );
            }
        }
    }
    // 基名按字典序的秩一次算好，下面每个 label 的 all_bases 只按整数键排序
    // （旧路径每个 label 都对 all_bases 做字符串比较排序）。
    let mut base_order: Vec<usize> = (0..base_names.len()).collect();
    base_order.sort_unstable_by(|&a, &b| base_names[a].cmp(&base_names[b]));
    let mut base_pos = vec![0usize; base_names.len()];
    for (rank, &id) in base_order.iter().enumerate() {
        base_pos[id] = rank;
    }
    let mut seen = vec![0u32; base_names.len()];
    let mut stamp = 0u32;
    let mut pred_eff: Vec<IntHashMap<(usize, DefLoc)>> = Vec::new();
    for bb_name in label_bbs_sorted {
        stamp = stamp.wrapping_add(1);
        let (preds, existing_phis) = {
            let bb = match func.blocks.get(bb_name) {
                Some(b) => b,
                None => continue,
            };
            if bb.preds.len() <= 1 {
                continue; // 只有一个前驱，不需要 phi
            }
            let preds: Vec<(String, usize)> = bb
                .preds
                .iter()
                .filter(|p| func.blocks.contains_key(*p))
                .filter_map(|p| doms.index_of(p).map(|i| (p.clone(), i)))
                .collect();
            if preds.len() < 2 {
                continue;
            }
            let mut existing: IntHashSet = IntHashSet::default();
            for p in &bb.phis {
                if let Some(&id) = base_ids.get(&p.dest.base) {
                    existing.insert(id);
                }
            }
            (preds, existing)
        };
        // Effective definitions at each predecessor: nearest definition walking
        // up the dominator chain.  Snapshot keys are unnecessary here because
        // any base that differs across predecessors must have a definition in
        // at least one of their dominator chains.
        pred_eff.clear();
        for &(_, pi) in &preds {
            let mut map: IntHashMap<(usize, DefLoc)> = IntHashMap::default();
            let mut cur = pi;
            let mut guard = 0usize;
            loop {
                for (&id, &loc) in &block_last[cur] {
                    map.entry(id).or_insert((cur, loc));
                }
                match doms.idom_index_of(cur) {
                    Some(p) => cur = p,
                    None => break,
                }
                guard += 1;
                if guard > 100_000 {
                    break;
                }
            }
            pred_eff.push(map);
        }
        let mut all_bases: Vec<usize> = Vec::new();
        if let Some(snap) = snapshot_by_bb.get(bb_name) {
            for base in snap.keys() {
                if let Some(&id) = base_ids.get(base) {
                    if seen[id] != stamp {
                        seen[id] = stamp;
                        all_bases.push(id);
                    }
                }
            }
        }
        for &(_, pi) in &preds {
            for &id in block_last[pi].keys() {
                if seen[id] != stamp {
                    seen[id] = stamp;
                    all_bases.push(id);
                }
            }
        }
        let mut needs_phi: Vec<(usize, Vec<Option<(usize, DefLoc)>>)> = Vec::new();
        for &base_id in &all_bases {
            if existing_phis.contains(&base_id) {
                continue;
            }
            // 先只判「前驱间是否有两个不同版本」：绝大多数基名各前驱同版本，
            // 跳过时不分配 resolved/versions 两个 Vec（旧路径每个标签×每个基名都分配）。
            let mut first_ver: Option<u32> = None;
            let mut differs = false;
            for map in &pred_eff {
                if let Some((_, loc)) = map.get(&base_id) {
                    match first_ver {
                        None => first_ver = Some(loc.version),
                        Some(v) if v != loc.version => {
                            differs = true;
                            break;
                        },
                        _ => {},
                    }
                }
            }
            if !differs {
                continue;
            }
            let resolved: Vec<Option<(usize, DefLoc)>> = pred_eff
                .iter()
                .map(|map| map.get(&base_id).copied())
                .collect();
            needs_phi.push((base_id, resolved));
        }
        if needs_phi.is_empty() {
            continue;
        }
        // 只对真正要建 phi 的基名排序：旧实现对每个 label 的全部候选基名排序，
        // 在标签多/变量多的大函数上是不必要的 O(B log B)。
        needs_phi.sort_unstable_by_key(|(base_id, _)| base_pos[*base_id]);
        let mut new_phis: Vec<(SsaVar, Vec<(SsaVar, String)>)> = Vec::new();
        for (base_id, resolved) in needs_phi {
            let base = &base_names[base_id];
            let max_version = max_version_by_base[base_id];
            let sample = preds
                .iter()
                .find_map(|&(_, pi)| {
                    block_last[pi]
                        .get(&base_id)
                        .and_then(|&loc| resolve_def(func, &doms, pi, loc))
                })
                .or_else(|| {
                    resolved
                        .iter()
                        .find_map(|v| v.and_then(|(b, loc)| resolve_def(func, &doms, b, loc)))
                });
            let ty = sample.as_ref().map(|v| v.ty.clone()).unwrap_or(Type::Int);
            let span = sample
                .as_ref()
                .map(|v| v.span.clone())
                .unwrap_or_else(|| func.span.clone());
            let phi_dest = SsaVar {
                base: base.clone(),
                version: max_version + 1,
                ty,
                span,
            };
            let incoming: Vec<(SsaVar, String)> = resolved
                .into_iter()
                .zip(preds.iter())
                .filter_map(|(v, (pred_name, _))| {
                    v.and_then(|(b, loc)| resolve_def(func, &doms, b, loc))
                        .map(|sv| (sv, pred_name.clone()))
                })
                .collect();
            if incoming.len() >= 2 {
                max_version_by_base[base_id] = max_version_by_base[base_id].max(phi_dest.version);
                new_phis.push((phi_dest, incoming));
            }
        }
        if !new_phis.is_empty() {
            let bi = match doms.index_of(bb_name) {
                Some(i) => i,
                None => continue,
            };
            let bb = match func.blocks.get_mut(bb_name) {
                Some(b) => b,
                None => continue,
            };
            let mut local: HashMap<String, SsaVar> = HashMap::new();
            let mut inserted: Vec<(usize, DefLoc)> = Vec::new();
            for (phi_dest, incoming) in new_phis {
                let version = phi_dest.version;
                let phi_idx = bb.phis.len() as u32;
                for (v, _) in &incoming {
                    local.insert(v.name(), phi_dest.clone());
                }
                if let Some(&id) = base_ids.get(&phi_dest.base) {
                    inserted.push((
                        id,
                        DefLoc {
                            version,
                            is_phi: true,
                            index: phi_idx,
                        },
                    ));
                }
                bb.phis.push(Phi {
                    dest: phi_dest,
                    incoming,
                });
            }
            for (id, loc) in inserted {
                // 该块没有指令定义同一基名时才用 label phi 更新「块末定义」；
                // 指令定义优先是 `block_last` 的既有口径（phi 标记即可判别，无需集合）。
                if block_last[bi].get(&id).is_none_or(|old| old.is_phi) {
                    block_last[bi].insert(id, loc);
                }
            }
            if !local.is_empty() {
                own_renames.insert(bb_name.clone(), local);
            }
        }
    }
    if own_renames.is_empty() {
        return;
    }
    // 按支配深度从浅到深逐个应用：浅层先把旧版本名换成浅层 phi 的 dest，深层再把
    // 那个 dest 换成自己的 dest —— 多级 phi 的链式替换由此级联，不需要把祖先的
    // 表累积进后代的表（那样反而会让后代表里的键被祖先的 dest 覆盖）。
    let mut order: Vec<(&String, usize)> = own_renames
        .keys()
        .map(|k| (k, dom_depth(&doms, k)))
        .collect();
    order.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
    for (bb_name, _) in &order {
        let Some(map) = own_renames.get(*bb_name) else {
            continue;
        };
        // 作用域 = 该 label BB 支配的所有块（含它自己）：phi 的效力覆盖整个支配域。
        // 用已解析的块下标区间判包含，避免每块做两次字符串哈希查找。
        let Some(bb_idx) = doms.index_of(bb_name) else {
            continue;
        };
        let mut scope: HashSet<String> = HashSet::new();
        for idx in 0..nblocks {
            if doms.dominates_index(bb_idx, idx) {
                if let Some(name) = doms.name_at(idx) {
                    if func.blocks.contains_key(name) {
                        scope.insert(name.to_string());
                    }
                }
            }
        }
        rename_uses_in(func, &scope, map);
    }
    static LABEL_PHI_STATS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *LABEL_PHI_STATS.get_or_init(|| std::env::var_os("DCC_LABEL_PHI_STATS").is_some()) {
        eprintln!(
            "LABELPHI label_bbs={} with_phi={} scopes={:?}",
            label_bbs.len(),
            own_renames.len(),
            order
                .iter()
                .map(|(n, d)| ((*n).clone(), *d, own_renames.get(*n).map_or(0, |m| m.len())))
                .collect::<Vec<_>>()
        );
    }
}

/// 支配链深度（entry = 0）：沿 `idom` 链向上走到顶的步数。
fn dom_depth(doms: &crate::ssa::cfg::Dominators, b: &str) -> usize {
    let mut depth = 0usize;
    let mut cur = b;
    // 支配链是有根的（entry 无支配者），步数天然有界；这个上限只是防
    // 「idom 链意外成环」时把编译挂死，不改变正常输入的取值。
    while depth < 100_000 {
        let Some(p) = doms.idom_of(cur) else {
            break;
        };
        depth += 1;
        cur = p;
    }
    depth
}

#[cfg(test)]
mod label_phi_tests {
    use super::*;
    use crate::ast::{Decl, FuncDecl};
    use crate::ssa::ir::{collect_uses_kind, collect_uses_operand};

    /// 从 C 源码里取第 `idx` 个函数并建出 SSA IR。
    fn build(src: &str, idx: usize) -> Function {
        let (prog, _) = crate::parser::parse(src.as_bytes(), "t.c");
        let f: FuncDecl = prog
            .decls
            .iter()
            .filter_map(|d| match d {
                Decl::Func(f) => Some((**f).clone()),
                _ => None,
            })
            .nth(idx)
            .expect("应能找到函数");
        crate::ssa::build_from_func(&f).expect("应能建出 SSA IR")
    }

    /// 某个块里读到的全部 SSA 名。
    fn reads_in(bb: &crate::ssa::ir::BasicBlock) -> Vec<String> {
        let mut v = Vec::new();
        for inst in &bb.insts {
            v.extend(collect_uses_kind(&inst.kind));
        }
        // 终结符里的操作数同样是「读」。
        match &bb.term {
            Terminator::Ret { val: Some(o) } => v.extend(collect_uses_operand(o)),
            Terminator::Branch { cond, .. } => v.extend(collect_uses_operand(cond)),
            Terminator::SwitchTable { idx, .. } => v.extend(collect_uses_operand(idx)),
            Terminator::Dispatch { target, .. } => v.extend(collect_uses_operand(target)),
            Terminator::Jump(_) | Terminator::Ret { val: None } | Terminator::Unreachable => {},
        }
        v
    }

    /// label BB 的 phi 之后，块内的读**必须**走 phi dest。
    ///
    /// 这条不变式是 linear rebuild 能读对值的唯一保证：phi dest 之外的旧版本
    /// 在该块里已经死了，读它等于读一个从未被赋值的版本（重建后是「用到一个
    /// 未声明/未赋值的变量」）。旧实现只在 label BB 自身改名，且所有 label 共用
    /// 一张表 —— 两个 label 对同名变量各自建 phi 时，后者会覆盖前者。
    #[test]
    fn label_block_reads_go_through_phi_dest() {
        let func = build(
            r#"
            int f(int x) {
                int a = 0;
                if (x) goto L1;
                a = 1;
            L1:
                return a;
            }
            "#,
            0,
        );
        let mut checked = 0usize;
        for bb in func.blocks.values() {
            for phi in &bb.phis {
                let base = phi.dest.base.clone();
                for used in reads_in(bb) {
                    if used == base || used.starts_with(&format!("{base}.")) {
                        assert_eq!(
                            used,
                            phi.dest.name(),
                            "块 {} 里对 `{base}` 的读没有走 phi dest",
                            bb.name
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 0, "这个用例本该建出 phi 并有读通过它");
    }

    /// 两个 label 对**同名**变量各自建 phi 时，它们必须各自独立。
    ///
    /// 全局一张改名表的做法会让后写的 phi dest 覆盖先写的，于是前一个 label
    /// 里的读被指向**另一个**汇合点的合并值 —— 读到的不是本 label 该读的值。
    #[test]
    fn two_labels_with_same_base_keep_independent_phis() {
        let func = build(
            r#"
            int g(int x) {
                int a = 0;
                if (x) goto L1;
                a = 1;
            L1:
                if (x > 1) goto L2;
                a = 2;
            L2:
                return a;
            }
            "#,
            0,
        );
        // 收集所有对 `a` 建了 phi 的 label BB 及其 dest。
        let mut dests: Vec<(String, String)> = Vec::new();
        for bb in func.blocks.values() {
            for phi in &bb.phis {
                if phi.dest.base == "a" {
                    dests.push((bb.name.clone(), phi.dest.name()));
                }
            }
        }
        assert!(
            dests.len() >= 2,
            "这个用例本该有两个 label 各自对 `a` 建 phi，实得 {} 个",
            dests.len()
        );
        // 两个 dest 不能相同（否则就是同一个 phi 被两个 label 共用）。
        let mut names: Vec<&str> = dests.iter().map(|(_, d)| d.as_str()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), dests.len(), "两个 label 的 phi dest 不能同名");
        // 每个 label 内的读必须指向**它自己**的 phi dest。
        for bb in func.blocks.values() {
            let Some(phi) = bb.phis.iter().find(|p| p.dest.base == "a") else {
                continue;
            };
            for used in reads_in(bb) {
                if used == "a" || used.starts_with("a.") {
                    assert_eq!(
                        used,
                        phi.dest.name(),
                        "块 {} 里的读指向了别的 label 的 phi dest",
                        bb.name
                    );
                }
            }
        }
    }

    /// phi dest 的版本号必须避开函数里**别处**已有的定义。
    ///
    /// 版本号只在 IR 内部出现（重建回 AST 时一律还原成 base），所以同名不会有
    /// 编译错误，但会把两个不同定义合并成一个 —— 改名阶段就会把一条指向
    /// 另一个定义的引用改过来。取「全局最大版本 + 1」才能杜绝这件事。
    #[test]
    fn phi_dest_version_does_not_collide_with_existing_definitions() {
        let func = build(
            r#"
            int h(int x) {
                int a = 0;
                a = a + 1;
                a = a + 2;
                if (x) goto L1;
                a = a + 3;
            L1:
                return a;
            }
            "#,
            0,
        );
        // 全函数里每个基名的最大版本
        let mut max_version: HashMap<String, u32> = HashMap::new();
        for bb in func.blocks.values() {
            for inst in &bb.insts {
                if let Some(d) = &inst.dest {
                    let e = max_version.entry(d.base.clone()).or_insert(0);
                    *e = (*e).max(d.version);
                }
            }
        }
        for bb in func.blocks.values() {
            for phi in &bb.phis {
                // phi dest 自己的版本不参与「碰撞」判定（它就是那个新定义），
                // 但除它之外，同基名的任何定义都不能与它同版本。
                for other in func.blocks.values() {
                    for inst in &other.insts {
                        if let Some(d) = &inst.dest {
                            if d.base == phi.dest.base && d.version == phi.dest.version {
                                assert!(
                                    d.name() != phi.dest.name(),
                                    "phi dest `{}` 与块 {} 里的定义 `{}` 同名",
                                    phi.dest.name(),
                                    other.name,
                                    d.name()
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
