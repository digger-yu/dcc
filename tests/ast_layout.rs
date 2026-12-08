//! AST 节点尺寸守卫 —— `docs/alloc-arena-interning-plan.md` §2 的可执行版本。
//!
//! 为什么必须入库：载荷抽稀（P1）的每一刀收益都由"当前最大变体"决定，而
//! `enum` 的 tag 能否塞进首尾填充是**不可推算**的（同一 `Switch` 变体 240 B 时
//! 整体 256，208 B 时整体仍是 208）。任何一步只能靠实测，所以把实测值钉在这里：
//!
//! * 改动后数字变小 ⇒ 更新本表的期望值并同步 `docs/alloc-arena-interning-plan.md` 的尺寸表；
//! * 改动后数字变大 ⇒ 测试失败，说明抽稀方向错了（Box 了非决定性变体）。
//!
//! 改这张表等同于改设计：必须在同一 PR 里更新文档，否则下一轮无法审计"数字从哪来"。

use dcc::ast::{
    Block, BlockItem, Case, Decl, EnumDef, Expr, Field, FuncDecl, Ident, InitItem, Param, QualType,
    Stmt, StructDef, Type, VarDecl,
};
use dcc::diagnostics::Span;
use std::mem::size_of;

/// (类型名, 实测尺寸, 期望尺寸)
///
/// 期望值 = **P2 之后**（P1a-1 刀 3/4/6 + P1a-2 刀 1/2 + P1b 刀 7/8 + P3 + P2 名字驻留）。
///
/// P3 把 `Struct/Union/Enum/Named` 的 `String` 换成 4 B 的 `Sym`，`Type` 48→32、
/// `QualType` 56→40，凡是内嵌 `Type`/`QualType` 的类型统一下降 16 B。
///
/// P2 再把 `Ident.name` 换成同一个 `Sym`：`Ident` 40→**20**（`Sym`4 + `Span`16，
/// 尾部填充 0），于是 `Expr` 112→96、`Stmt` 176→160、`InitItem` 128→112、
/// `Case` 288→256、`VarDecl` 480→448、`FuncDecl` 632→608、`Param` 144→128、
/// `StructDef` 88→64、`EnumDef` 80→64。
///
/// `Decl`（208）与 `BlockItem`（208）在这一轮不变——它们的天花板是别的变体。
///
/// 注意：`docs/alloc-arena-interning-plan.md` 的 P3 原判「P3 不改枚举尺寸」，实测相反——名字位从 24 B 缩到 4 B
/// 直接改变了 `Type` 的 payload 上限，收益比预估大。
const LAYOUT: &[(&str, usize, usize)] = &[
    // 基础设施
    ("Span", size_of::<Span>(), 16),
    ("Ident", size_of::<Ident>(), 20),
    ("Type", size_of::<Type>(), 32),
    ("QualType", size_of::<QualType>(), 40),
    // 聚合
    ("Field", size_of::<Field>(), 120),
    ("Param", size_of::<Param>(), 128),
    ("Block", size_of::<Block>(), 40),
    ("StructDef", size_of::<StructDef>(), 64),
    ("EnumDef", size_of::<EnumDef>(), 64),
    ("Case", size_of::<Case>(), 256),
    // 声明
    ("VarDecl", size_of::<VarDecl>(), 448),
    ("FuncDecl", size_of::<FuncDecl>(), 608),
    ("Decl", size_of::<Decl>(), 208),
    // 语句 / 表达式
    ("Stmt", size_of::<Stmt>(), 160),
    ("Expr", size_of::<Expr>(), 96),
    ("BlockItem", size_of::<BlockItem>(), 208),
    ("InitItem", size_of::<InitItem>(), 112),
];

#[test]
fn ast_layout_matches_plan() {
    let mut bad = Vec::new();
    for &(name, actual, expect) in LAYOUT {
        if actual != expect {
            bad.push(format!("{name}: 实测 {actual} B, 期望 {expect} B"));
        }
    }
    assert!(
        bad.is_empty(),
        "AST 尺寸偏离 `docs/alloc-arena-interning-plan.md` 的尺寸表（改了布局就同步更新本表与文档）:\n  {}",
        bad.join("\n  ")
    );
}

/// 打印完整表，方便改布局时直接抄新值。
#[test]
fn print_ast_layout() {
    println!("{:<12} {:>6} {:>8}", "类型", "实测", "期望");
    for &(name, actual, expect) in LAYOUT {
        let mark = if actual == expect { "" } else { "  <-- 偏离" };
        println!("{name:<12} {actual:>6} {expect:>8}{mark}");
    }
}
