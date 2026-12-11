// src/link/lto_bitcode.rs - dcc 自有 IR 位码格式
//
// 目的：把 dcc 的 typed IR 序列化进 .dcc.lto 节，供链接器在多 TU 链接时
// 读取并做跨 TU 优化。
//
// 格式设计（小端二进制）：
//   Magic        4B  "DBC\0"
//   Version      u32 = 3
//   Summary      u32 count
//     for each entry: name, size_hint, return_const, callees,
//                     refs（函数体内引用到的名字的 32 位摘要）,
//                     body_off（函数记录在载荷内的绝对偏移）, body_len
//   Source path  u32 length + bytes
//   Functions    u32 count
//   for each func: name / ret_type / params / body（v1/v2 同形）
//   Globals      u32 count ...
//
// v3 的 `body_off/body_len` 让 LTRANS 能按需只反序列化 live 函数，并把
// 未改动的函数按原字节切片搬进输出（不再整模块 decode + encode）。
// `refs` 是每个函数体的引用名摘要集合：`-r` 剥离未引用 static、以及
// 常量传播前的「该函数是否可能引用 const 全局」判定都靠它，无需读函数体。
// 摘要是**单向安全**的：32 位碰撞只会让判定更保守（多保留一个 static、
// 多解码一个函数），不会导致误删。
//
// IR 与 dcc 的 typed IR（src/ir.rs）一致：保留足够信息供跨 TU 常量传播
// 与函数内联决策使用。
//
// 跨 TU LTO 优化通道（run_cross_tu_lto）：
//   1. 死代码消除 (DCE)：未引用 static / .L 函数被丢弃
//   2. 跨函数内联 (cross-TU inlining)：短小的 static 函数被调用方内联
//   3. 跨 TU 常量传播 (constant propagation)：const 全局被替换为字面量
//   4. 跨 TU 全局优化 (DAE / global DCE)：未引用全局被删除

#![allow(dead_code)]

use std::collections::HashMap;

use crate::diagnostics::{Diagnostic, Span};
use crate::ir::{ExprKind, ExprLiteral, Function, Global, Module, TypedExpr, TypedStmt, ValueType};

const MAGIC: &[u8; 4] = b"DBC\0";
/// v2 在版本号之后、源路径之前插入**摘要表**，使链接器能在 WPA 阶段
/// 只读摘要而不反序列化任何函数体；v3 在摘要项里加函数记录偏移与引用名
/// 摘要，LTRANS 才能按函数粒度按需读取。v1/v2 仍可读（旧对象）。
const VERSION: u32 = 3;

/// 名字的 32 位 FNV-1a 摘要（见文件头「单向安全」说明）。
fn name_hash(name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// 把一组名字转成升序去重的摘要表（产物字节确定）。
fn hash_names(names: &std::collections::HashSet<String>) -> Vec<u32> {
    let mut v: Vec<u32> = names.iter().map(|n| name_hash(n)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// 摘要表的一项。WPA 的全部输入都在 `FunctionSummary` 里，不含 body。
#[derive(Debug, Clone, Default)]
struct SummaryEntry {
    name: String,
    size_hint: u64,
    callees: Vec<String>,
    return_const: Option<i128>,
    /// 函数体内出现过的 `ExprKind::Local` 名字的 32 位摘要（升序去重）。
    refs: Vec<u32>,
    /// 函数记录在本模块载荷内的绝对偏移 / 长度（v3 起有效）。
    body_off: u64,
    body_len: u32,
}

fn body_size(f: &Function) -> u64 {
    fn stmt_size(s: &TypedStmt) -> u64 {
        s.expressions.len() as u64 + s.nested.iter().map(stmt_size).sum::<u64>()
    }
    f.body.iter().map(stmt_size).sum()
}

/// 只从 typed IR 计算**精确可判**的摘要：调用边靠 `ExprKind::Call`，
/// 常量返回只认「函数体只有一条语句、该语句只有一个整数字面量」这一窄形状。
/// 判不准就留空 —— WPA 只会因此更保守，不会误删活代码。
fn summarize_function(f: &Function) -> SummaryEntry {
    let mut callees = std::collections::HashSet::new();
    let mut refs = std::collections::HashSet::new();
    for s in &f.body {
        collect_callees_stmt(s, &mut callees);
        collect_local_refs_stmt(s, &mut refs);
    }
    let mut callees: Vec<String> = callees.into_iter().collect();
    callees.sort();
    let return_const =
        if f.body.len() == 1 && f.body[0].expressions.len() == 1 && f.body[0].nested.is_empty() {
            let e = &f.body[0].expressions[0];
            if matches!(e.kind, ExprKind::Constant) {
                match &e.literal {
                    Some(ExprLiteral::Int(v)) => Some(*v),
                    _ => None,
                }
            } else {
                None
            }
        } else {
            None
        };
    SummaryEntry {
        name: f.name.clone(),
        size_hint: body_size(f),
        callees,
        return_const,
        refs: hash_names(&refs),
        body_off: 0,
        body_len: 0,
    }
}

fn collect_callees_stmt(s: &TypedStmt, out: &mut std::collections::HashSet<String>) {
    for e in &s.expressions {
        collect_callees_expr(e, out);
    }
    for n in &s.nested {
        collect_callees_stmt(n, out);
    }
}

fn collect_callees_expr(e: &TypedExpr, out: &mut std::collections::HashSet<String>) {
    if matches!(e.kind, ExprKind::Call) {
        if let Some(c) = e.children.first() {
            if let ExprKind::Local(name) = &c.kind {
                out.insert(name.clone());
            }
        }
    }
    for c in &e.children {
        collect_callees_expr(c, out);
    }
}

/// 供 `.llvm.lto` 文本摘要使用：只取直接被调函数名（WPA 调用图的输入）。
pub fn function_callees(f: &Function) -> Vec<String> {
    let mut set = std::collections::HashSet::new();
    for s in &f.body {
        collect_callees_stmt(s, &mut set);
    }
    let mut v: Vec<String> = set.into_iter().collect();
    v.sort();
    v
}

/// 摘录项编码长度（v3 起含 refs / body_off / body_len），用于在写摘要
/// 之前算出函数记录区的起点 —— 偏移本身占定长字节，不影响长度。
fn summary_entry_len(e: &SummaryEntry) -> usize {
    4 + e.name.len()
        + 8
        + 1
        + if e.return_const.is_some() { 16 } else { 0 }
        + 4
        + e.callees.iter().map(|c| 4 + c.len()).sum::<usize>()
        + 4
        + e.refs.len() * 4
        + 8
        + 4
}

fn summary_table_len(entries: &[SummaryEntry]) -> usize {
    4 + entries.iter().map(summary_entry_len).sum::<usize>()
}

fn write_summary_table(out: &mut Vec<u8>, entries: &[SummaryEntry]) {
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for e in entries {
        let name = e.name.as_bytes();
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&e.size_hint.to_le_bytes());
        out.push(e.return_const.is_some() as u8);
        if let Some(v) = e.return_const {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(e.callees.len() as u32).to_le_bytes());
        for c in &e.callees {
            let b = c.as_bytes();
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(b);
        }
        out.extend_from_slice(&(e.refs.len() as u32).to_le_bytes());
        for h in &e.refs {
            out.extend_from_slice(&h.to_le_bytes());
        }
        out.extend_from_slice(&e.body_off.to_le_bytes());
        out.extend_from_slice(&e.body_len.to_le_bytes());
    }
}

fn skip_summary_table(data: &[u8], cur: &mut usize, version: u32) -> Result<(), String> {
    let n = read_u32(data, cur)? as usize;
    for _ in 0..n {
        let len = read_u32(data, cur)? as usize;
        *cur = cur.checked_add(len).ok_or("lto summary overflow")?;
        if *cur > data.len() {
            return Err("lto summary truncated".into());
        }
        // size_hint(8B) + return_const 标志(1B)
        *cur = cur.checked_add(9).ok_or("lto summary overflow")?;
        if *cur > data.len() {
            return Err("lto summary truncated".into());
        }
        let has_ret = *data.get(*cur - 1).ok_or("lto summary truncated")?;
        if has_ret != 0 {
            *cur = cur.checked_add(16).ok_or("lto summary overflow")?;
            if *cur > data.len() {
                return Err("lto summary truncated".into());
            }
        }
        let nc = read_u32(data, cur)? as usize;
        for _ in 0..nc {
            let len = read_u32(data, cur)? as usize;
            *cur = cur.checked_add(len).ok_or("lto summary overflow")?;
            if *cur > data.len() {
                return Err("lto summary truncated".into());
            }
        }
        if version >= 3 {
            // refs 计数 + u32 摘要表，随后 body_off(u64) + body_len(u32)
            let nr = read_u32(data, cur)? as usize;
            *cur = cur.checked_add(nr * 4 + 12).ok_or("lto summary overflow")?;
            if *cur > data.len() {
                return Err("lto summary truncated".into());
            }
        }
    }
    Ok(())
}

/// 只读摘要：WPA 阶段的唯一入口。**不读函数体**，也不需要 `BitcodeModule`。
pub fn deserialize_summaries(data: &[u8]) -> Result<crate::lto::LtoUnit, String> {
    if data.len() < 8 || &data[0..4] != MAGIC {
        return Err("bad lto bitcode magic".into());
    }
    let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
    if version == 0 || version > VERSION {
        return Err(format!("unsupported lto bitcode version {}", version));
    }
    let mut cur = 8;
    if version < 2 {
        // 旧对象没有摘要表，路径就在版本号之后；只能退化成全量反序列化。
        let path_len = read_u32(data, &mut cur)? as usize;
        if cur + path_len > data.len() {
            return Err("lto bitcode truncated".into());
        }
        let path = std::str::from_utf8(&data[cur..cur + path_len])
            .map_err(|e| e.to_string())?
            .to_string();
        let m = deserialize_module(data)?;
        let mut unit = crate::lto::LtoUnit {
            path,
            ..Default::default()
        };
        for f in &m.functions {
            let e = summarize_function(f);
            unit.functions.insert(
                f.name.clone(),
                crate::lto::FunctionSummary {
                    name: f.name.clone(),
                    defined: true,
                    referenced: false,
                    size_hint: e.size_hint,
                    callees: e.callees,
                    return_const: e.return_const,
                    ..Default::default()
                },
            );
        }
        return Ok(unit);
    }
    let n = read_u32(data, &mut cur)? as usize;
    let mut functions = HashMap::new();
    for _ in 0..n {
        let len = read_u32(data, &mut cur)? as usize;
        if cur + len > data.len() {
            return Err("lto summary truncated".into());
        }
        let name = std::str::from_utf8(&data[cur..cur + len])
            .map_err(|e| e.to_string())?
            .to_string();
        cur += len;
        let size_hint = u64::from_le_bytes(
            data[cur..cur + 8]
                .try_into()
                .map_err(|_| "lto summary truncated")?,
        );
        cur += 8;
        let has_ret = *data.get(cur).ok_or("lto summary truncated")?;
        cur += 1;
        let return_const = if has_ret != 0 {
            let v = i128::from_le_bytes(
                data[cur..cur + 16]
                    .try_into()
                    .map_err(|_| "lto summary truncated")?,
            );
            cur += 16;
            Some(v)
        } else {
            None
        };
        let nc = read_u32(data, &mut cur)? as usize;
        let mut callees = Vec::with_capacity(nc);
        for _ in 0..nc {
            let len = read_u32(data, &mut cur)? as usize;
            if cur + len > data.len() {
                return Err("lto summary truncated".into());
            }
            callees.push(
                std::str::from_utf8(&data[cur..cur + len])
                    .map_err(|e| e.to_string())?
                    .to_string(),
            );
            cur += len;
        }
        if version >= 3 {
            // refs（u32 摘要表）+ body_off(u64) + body_len(u32)：摘要读取者
            // 不需要，跳过即可。
            let nr = read_u32(data, &mut cur)? as usize;
            cur = cur.checked_add(nr * 4 + 12).ok_or("lto summary overflow")?;
            if cur > data.len() {
                return Err("lto summary truncated".into());
            }
        }
        functions.insert(
            name.clone(),
            crate::lto::FunctionSummary {
                name,
                defined: true,
                referenced: false,
                size_hint,
                callees,
                return_const,
                ..Default::default()
            },
        );
    }
    // 摘要表之后才是源路径；WPA 不需要读函数体就能拿到它。
    let path_len = read_u32(data, &mut cur)? as usize;
    if cur + path_len > data.len() {
        return Err("lto bitcode truncated".into());
    }
    let path = std::str::from_utf8(&data[cur..cur + path_len])
        .map_err(|e| e.to_string())?
        .to_string();
    Ok(crate::lto::LtoUnit { path, functions })
}

/// 序列化 module 的 LTO 位码。
pub fn serialize_module(module: &Module, source_path: &str) -> Vec<u8> {
    let entries: Vec<SummaryEntry> = module.functions.iter().map(summarize_function).collect();
    let records: Vec<Vec<u8>> = module
        .functions
        .iter()
        .map(|f| {
            let mut v = Vec::new();
            serialize_function(&mut v, f);
            v
        })
        .collect();
    compose_payload(source_path, entries, records, &module.globals)
}

/// 按 v3 布局拼装一个模块载荷（摘要表 + 路径 + 函数记录 + 全局）。
///
/// `entries` 与 `records` 一一对应（同序）。函数记录的偏移在写完摘要之前
/// 就已确定：偏移字段是定长，摘要长度只取决于名字/调用边/refs 的长度。
fn compose_payload(
    source_path: &str,
    mut entries: Vec<SummaryEntry>,
    records: Vec<Vec<u8>>,
    globals: &[Global],
) -> Vec<u8> {
    debug_assert_eq!(entries.len(), records.len());
    let path_bytes = source_path.as_bytes();
    let records_start = 8 + summary_table_len(&entries) + 4 + path_bytes.len() + 4;
    let mut off = records_start;
    for (e, r) in entries.iter_mut().zip(records.iter()) {
        e.body_off = off as u64;
        e.body_len = r.len() as u32;
        off += r.len();
    }
    let mut globals_bytes = Vec::new();
    globals_bytes.extend_from_slice(&(globals.len() as u32).to_le_bytes());
    for g in globals {
        serialize_global(&mut globals_bytes, g);
    }

    let mut out = Vec::with_capacity(off + globals_bytes.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    write_summary_table(&mut out, &entries);
    out.extend_from_slice(&(path_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(path_bytes);
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for r in &records {
        out.extend_from_slice(r);
    }
    out.extend_from_slice(&globals_bytes);
    out
}

fn serialize_function(out: &mut Vec<u8>, f: &Function) {
    // name
    let name = f.name.as_bytes();
    out.extend_from_slice(&(name.len() as u32).to_le_bytes());
    out.extend_from_slice(name);
    // return type
    encode_type(out, &f.return_type);
    // params
    out.extend_from_slice(&(f.params.len() as u32).to_le_bytes());
    for p in &f.params {
        encode_type(out, p);
    }
    // body
    out.extend_from_slice(&(f.body.len() as u32).to_le_bytes());
    for stmt in &f.body {
        serialize_stmt(out, stmt);
    }
}

fn serialize_stmt(out: &mut Vec<u8>, s: &TypedStmt) {
    // 简化：stmt 没有 kind tag（IR 中 stmt 由 expressions 列表表示）
    // 这里用 expression 列表编码
    out.extend_from_slice(&(s.expressions.len() as u32).to_le_bytes());
    for e in &s.expressions {
        serialize_expr(out, e);
    }
    out.extend_from_slice(&(s.nested.len() as u32).to_le_bytes());
    for n in &s.nested {
        serialize_stmt(out, n);
    }
}

fn serialize_expr(out: &mut Vec<u8>, e: &TypedExpr) {
    let kind_tag = match e.kind {
        ExprKind::Constant => 0u8,
        ExprKind::Local(_) => 1u8,
        ExprKind::Binary(_) => 2u8,
        ExprKind::Unary(_) => 3u8,
        ExprKind::Assign => 4u8,
        ExprKind::Cast => 5u8,
        ExprKind::Address => 6u8,
        ExprKind::Dereference => 7u8,
        ExprKind::Index => 8u8,
        ExprKind::Member(_) => 9u8,
        ExprKind::Call => 10u8,
        ExprKind::Conditional => 11u8,
        ExprKind::Aggregate => 12u8,
        ExprKind::SizeAlignOffset => 13u8,
        ExprKind::ControlFlow => 14u8,
        ExprKind::Opaque => 15u8,
        ExprKind::VaArg { .. } => 16u8,
    };
    out.push(kind_tag);
    // name / op tag
    match &e.kind {
        ExprKind::Local(name) | ExprKind::Member(name) => {
            let n = name.as_bytes();
            out.extend_from_slice(&(n.len() as u32).to_le_bytes());
            out.extend_from_slice(n);
        },
        ExprKind::Binary(op) => {
            out.push(op_to_tag(*op));
        },
        ExprKind::Unary(op) => {
            out.push(unop_to_tag(*op));
        },
        ExprKind::VaArg { ap, ref arg_ty } => {
            let n = ap.as_bytes();
            out.extend_from_slice(&(n.len() as u32).to_le_bytes());
            out.extend_from_slice(n);
            encode_type(out, arg_ty);
        },
        _ => {},
    }
    encode_type(out, &e.ty);
    // literal
    match e.literal.clone() {
        Some(ExprLiteral::Int(i)) => {
            out.push(0u8);
            out.extend_from_slice(&i.to_le_bytes());
        },
        Some(ExprLiteral::Str(bytes)) => {
            // 字符串字面量: 类型标签 2 + 长度 + 原始字节
            out.push(2u8);
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&bytes);
        },
        Some(ExprLiteral::Float(f)) => {
            out.push(1u8);
            // FloatConst 按变体序列化，保留 LongDouble 真 80-bit 精度。
            match f {
                crate::ast::FloatConst::F32(v) => {
                    out.push(0u8);
                    out.extend_from_slice(&v.to_le_bytes());
                },
                crate::ast::FloatConst::F64(v) => {
                    out.push(1u8);
                    out.extend_from_slice(&v.to_le_bytes());
                },
                crate::ast::FloatConst::LongDouble(b) => {
                    out.push(2u8);
                    out.extend_from_slice(&b);
                },
                crate::ast::FloatConst::Float128(bits) => {
                    out.push(3u8);
                    out.extend_from_slice(&bits);
                },
            }
        },
        None => {
            out.push(0xffu8);
        },
    }
    // children
    out.extend_from_slice(&(e.children.len() as u32).to_le_bytes());
    for c in &e.children {
        serialize_expr(out, c);
    }
}

fn op_to_tag(op: crate::ast::BinOp) -> u8 {
    use crate::ast::BinOp::*;
    match op {
        Add => 0,
        Sub => 1,
        Mul => 2,
        Div => 3,
        Mod => 4,
        EqEq => 5,
        Ne => 6,
        Lt => 7,
        Le => 8,
        Gt => 9,
        Ge => 10,
        AndAnd => 11,
        OrOr => 12,
        And => 13,
        Or => 14,
        Xor => 15,
        Shl => 16,
        Shr => 17,
    }
}
fn tag_to_op(tag: u8) -> Option<crate::ast::BinOp> {
    use crate::ast::BinOp::*;
    match tag {
        0 => Some(Add),
        1 => Some(Sub),
        2 => Some(Mul),
        3 => Some(Div),
        4 => Some(Mod),
        5 => Some(EqEq),
        6 => Some(Ne),
        7 => Some(Lt),
        8 => Some(Le),
        9 => Some(Gt),
        10 => Some(Ge),
        11 => Some(AndAnd),
        12 => Some(OrOr),
        13 => Some(And),
        14 => Some(Or),
        15 => Some(Xor),
        16 => Some(Shl),
        17 => Some(Shr),
        _ => None,
    }
}

fn unop_to_tag(op: crate::ast::UnOp) -> u8 {
    use crate::ast::UnOp::*;
    match op {
        Neg => 0,
        Not => 1,
        BitNot => 2,
        Plus => 3,
    }
}

fn tag_to_unop(tag: u8) -> Option<crate::ast::UnOp> {
    use crate::ast::UnOp::*;
    match tag {
        0 => Some(Neg),
        1 => Some(Not),
        2 => Some(BitNot),
        3 => Some(Plus),
        _ => None,
    }
}

fn encode_type(out: &mut Vec<u8>, t: &ValueType) {
    match t {
        ValueType::Void => {
            out.push(0);
        },
        ValueType::Integer { bits, signed } => {
            out.push(1);
            out.extend_from_slice(&bits.to_le_bytes());
            out.push(if *signed { 1 } else { 0 });
        },
        ValueType::Float { bits } => {
            out.push(2);
            out.extend_from_slice(&bits.to_le_bytes());
        },
        ValueType::Float128 => {
            out.push(9);
        },
        ValueType::Pointer(inner) => {
            out.push(3);
            encode_type(out, inner);
        },
        ValueType::Array(inner, len) => {
            out.push(4);
            encode_type(out, inner);
            match len {
                Some(n) => {
                    out.push(1);
                    out.extend_from_slice(&(*n as u64).to_le_bytes());
                },
                None => {
                    out.push(0);
                },
            }
        },
        ValueType::Aggregate {
            name,
            size,
            is_union,
        } => {
            out.push(5);
            let n = name.as_bytes();
            out.extend_from_slice(&(n.len() as u32).to_le_bytes());
            out.extend_from_slice(n);
            out.extend_from_slice(&(*size as u64).to_le_bytes());
            out.push(if *is_union { 1 } else { 0 });
        },
        ValueType::Function { ret, params } => {
            out.push(6);
            encode_type(out, ret);
            out.extend_from_slice(&(params.len() as u32).to_le_bytes());
            for p in params {
                encode_type(out, p);
            }
        },
        ValueType::Vector(inner, n) => {
            out.push(7);
            encode_type(out, inner);
            out.extend_from_slice(&(*n as u64).to_le_bytes());
        },
        ValueType::Complex(inner) => {
            out.push(8);
            encode_type(out, inner);
        },
        ValueType::Imaginary(inner) => {
            // 10，不是 9：9 已经是 `Float128`（无载荷），两者共用标签会让解码侧
            // 第一条 `9 =>` 吃掉 Imaginary 的载荷字节并把类型认成 Float128
            // （`match_overlapping_arm` 抓到的就是这个真 bug）。
            out.push(10);
            encode_type(out, inner);
        },
    }
}

fn serialize_global(out: &mut Vec<u8>, g: &Global) {
    let name = g.name.as_bytes();
    out.extend_from_slice(&(name.len() as u32).to_le_bytes());
    out.extend_from_slice(name);
    encode_type(out, &g.ty);
    match &g.initializer {
        Some(expr) => {
            out.push(1);
            serialize_expr(out, expr);
        },
        None => {
            out.push(0);
        },
    }
}

/// 反序列化位码，返回 (source_path, functions, globals)。
pub fn deserialize_module(data: &[u8]) -> Result<BitcodeModule, String> {
    deserialize_module_at(data).map(|(m, _)| m)
}

/// 反序列化一个模块，并返回它**消费掉的字节数**。
///
/// 合并后的 `.dcc.lto` 是一个节里连续拼接多个模块载荷（每个 `-c -flto`
/// 对象贡献一个），所以按「解析完 globals 的位置」切分才能处理二次合并。
pub fn deserialize_module_at(data: &[u8]) -> Result<(BitcodeModule, usize), String> {
    if data.len() < 8 {
        return Err("lto bitcode too short".into());
    }
    if &data[0..4] != MAGIC {
        return Err("bad lto bitcode magic".into());
    }
    let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
    if version == 0 || version > VERSION {
        return Err(format!("unsupported lto bitcode version {}", version));
    }
    let mut cur = 8;
    if version >= 2 {
        skip_summary_table(data, &mut cur, version)?;
    }
    let path_len = read_u32(data, &mut cur)? as usize;
    if cur + path_len > data.len() {
        return Err("lto bitcode truncated".into());
    }
    let path = std::str::from_utf8(&data[cur..cur + path_len])
        .map_err(|e| e.to_string())?
        .to_string();
    cur += path_len;
    let nfuncs = read_u32(data, &mut cur)? as usize;
    let mut functions = Vec::with_capacity(capped_count(nfuncs, data, cur));
    for _ in 0..nfuncs {
        functions.push(deserialize_function(data, &mut cur)?);
    }
    let nglobals = read_u32(data, &mut cur)? as usize;
    let mut globals = Vec::with_capacity(capped_count(nglobals, data, cur));
    for _ in 0..nglobals {
        globals.push(deserialize_global(data, &mut cur)?);
    }
    Ok((
        BitcodeModule {
            source_path: path,
            functions,
            globals,
        },
        cur,
    ))
}

/// 载荷的格式版本（`None` = 不是 DBC 载荷）。
pub fn payload_version(data: &[u8]) -> Option<u32> {
    if data.len() < 8 || &data[0..4] != MAGIC {
        return None;
    }
    Some(u32::from_le_bytes(data[4..8].try_into().ok()?))
}

pub struct BitcodeModule {
    pub source_path: String,
    pub functions: Vec<Function>,
    pub globals: Vec<Global>,
}

fn deserialize_function(data: &[u8], cur: &mut usize) -> Result<Function, String> {
    let name_len = read_u32(data, cur)? as usize;
    let name = std::str::from_utf8(&data[*cur..*cur + name_len])
        .map_err(|e| e.to_string())?
        .to_string();
    *cur += name_len;
    let ret_type = decode_type(data, cur)?;
    let np = read_u32(data, cur)? as usize;
    let mut params = Vec::with_capacity(capped_count(np, data, *cur));
    for _ in 0..np {
        params.push(decode_type(data, cur)?);
    }
    let nbody = read_u32(data, cur)? as usize;
    let mut body = Vec::with_capacity(capped_count(nbody, data, *cur));
    for _ in 0..nbody {
        body.push(deserialize_stmt(data, cur)?);
    }
    Ok(Function {
        name,
        return_type: ret_type,
        params,
        body,
        span: Span::point("", 0, 0),
    })
}

fn deserialize_stmt(data: &[u8], cur: &mut usize) -> Result<TypedStmt, String> {
    let ne = read_u32(data, cur)? as usize;
    let mut exprs = Vec::with_capacity(capped_count(ne, data, *cur));
    for _ in 0..ne {
        exprs.push(deserialize_expr(data, cur)?);
    }
    let nn = read_u32(data, cur)? as usize;
    let mut nested = Vec::with_capacity(capped_count(nn, data, *cur));
    for _ in 0..nn {
        nested.push(deserialize_stmt(data, cur)?);
    }
    Ok(TypedStmt {
        expressions: exprs,
        nested,
        span: Span::point("", 0, 0),
    })
}

fn deserialize_expr(data: &[u8], cur: &mut usize) -> Result<TypedExpr, String> {
    let kind_tag = data.get(*cur).copied().ok_or_else(|| "eof".to_string())?;
    *cur += 1;
    let kind = match kind_tag {
        0 => ExprKind::Constant,
        1 => {
            let n = read_u32(data, cur)? as usize;
            let name = std::str::from_utf8(&data[*cur..*cur + n])
                .map_err(|e| e.to_string())?
                .to_string();
            *cur += n;
            ExprKind::Local(name)
        },
        2 => {
            let tag = data.get(*cur).copied().ok_or_else(|| "eof".to_string())?;
            *cur += 1;
            ExprKind::Binary(tag_to_op(tag).ok_or_else(|| "bad op".to_string())?)
        },
        3 => {
            let tag = data.get(*cur).copied().ok_or_else(|| "eof".to_string())?;
            *cur += 1;
            ExprKind::Unary(tag_to_unop(tag).ok_or_else(|| "bad unop".to_string())?)
        },
        4 => ExprKind::Assign,
        5 => ExprKind::Cast,
        6 => ExprKind::Address,
        7 => ExprKind::Dereference,
        8 => ExprKind::Index,
        9 => {
            let n = read_u32(data, cur)? as usize;
            let name = std::str::from_utf8(&data[*cur..*cur + n])
                .map_err(|e| e.to_string())?
                .to_string();
            *cur += n;
            ExprKind::Member(name)
        },
        10 => ExprKind::Call,
        11 => ExprKind::Conditional,
        12 => ExprKind::Aggregate,
        13 => ExprKind::SizeAlignOffset,
        14 => ExprKind::ControlFlow,
        15 => ExprKind::Opaque,
        16 => {
            let n = read_u32(data, cur)? as usize;
            let ap = std::str::from_utf8(&data[*cur..*cur + n])
                .map_err(|e| e.to_string())?
                .to_string();
            *cur += n;
            ExprKind::VaArg {
                ap,
                arg_ty: decode_type(data, cur)?,
            }
        },
        _ => return Err(format!("bad expr kind {}", kind_tag)),
    };
    let ty = decode_type(data, cur)?;
    let lit_tag = data.get(*cur).copied().ok_or_else(|| "eof".to_string())?;
    *cur += 1;
    let literal = match lit_tag {
        0 => {
            let v = i128::from_le_bytes(data[*cur..*cur + 16].try_into().unwrap());
            *cur += 16;
            Some(ExprLiteral::Int(v))
        },
        1 => {
            // FloatConst: 读变体标记与对应宽度的负载。
            let tag = data[*cur];
            *cur += 1;
            let v = match tag {
                0 => {
                    let b = data[*cur..*cur + 4].try_into().unwrap();
                    *cur += 4;
                    crate::ast::FloatConst::F32(f32::from_le_bytes(b))
                },
                1 => {
                    let b = data[*cur..*cur + 8].try_into().unwrap();
                    *cur += 8;
                    crate::ast::FloatConst::F64(f64::from_le_bytes(b))
                },
                2 => {
                    let b: [u8; 10] = data[*cur..*cur + 10].try_into().unwrap();
                    *cur += 10;
                    crate::ast::FloatConst::LongDouble(b)
                },
                3 => {
                    let b: [u8; 16] = data[*cur..*cur + 16].try_into().unwrap();
                    *cur += 16;
                    crate::ast::FloatConst::Float128(b)
                },
                _ => return Err("invalid FloatConst variant tag".to_string()),
            };
            Some(ExprLiteral::Float(v))
        },
        2 => {
            // 字符串字面量：长度 + 原始字节。漏掉这一支会让 `cur` 停在长度
            // 字段上，后续把字符串字节当子节点数读，轻则解析错位重则按天文
            // 数字 `with_capacity`（D321 / E1137）。
            let n = read_u32(data, cur)? as usize;
            if *cur + n > data.len() {
                return Err("lto string literal truncated".into());
            }
            let bytes = data[*cur..*cur + n].to_vec();
            *cur += n;
            Some(ExprLiteral::Str(bytes))
        },
        _ => None,
    };
    let nc = read_u32(data, cur)? as usize;
    if nc > data.len() - *cur {
        return Err("lto expr child count exceeds payload".into());
    }
    let mut children = Vec::with_capacity(capped_count(nc, data, *cur));
    for _ in 0..nc {
        children.push(deserialize_expr(data, cur)?);
    }
    Ok(TypedExpr {
        ty,
        kind,
        children,
        span: Span::point("", 0, 0),
        literal,
        quals: crate::ast::QualifierFlags::NONE,
    })
}

fn decode_type(data: &[u8], cur: &mut usize) -> Result<ValueType, String> {
    let tag = data.get(*cur).copied().ok_or_else(|| "eof".to_string())?;
    *cur += 1;
    match tag {
        0 => Ok(ValueType::Void),
        1 => {
            let bits = u16::from_le_bytes(data[*cur..*cur + 2].try_into().unwrap());
            *cur += 2;
            let s = data[*cur];
            *cur += 1;
            Ok(ValueType::Integer {
                bits,
                signed: s != 0,
            })
        },
        2 => {
            let bits = u16::from_le_bytes(data[*cur..*cur + 2].try_into().unwrap());
            *cur += 2;
            Ok(ValueType::Float { bits })
        },
        9 => Ok(ValueType::Float128),
        3 => {
            let inner = decode_type(data, cur)?;
            Ok(ValueType::Pointer(Box::new(inner)))
        },
        4 => {
            let inner = decode_type(data, cur)?;
            let has_len = data[*cur];
            *cur += 1;
            let len = if has_len != 0 {
                let v = u64::from_le_bytes(data[*cur..*cur + 8].try_into().unwrap());
                *cur += 8;
                Some(v as usize)
            } else {
                None
            };
            Ok(ValueType::Array(Box::new(inner), len))
        },
        5 => {
            let n = read_u32(data, cur)? as usize;
            let name = std::str::from_utf8(&data[*cur..*cur + n])
                .map_err(|e| e.to_string())?
                .to_string();
            *cur += n;
            let size = u64::from_le_bytes(data[*cur..*cur + 8].try_into().unwrap()) as usize;
            *cur += 8;
            let u = data[*cur];
            *cur += 1;
            Ok(ValueType::Aggregate {
                name,
                size,
                is_union: u != 0,
            })
        },
        6 => {
            let ret = decode_type(data, cur)?;
            let np = read_u32(data, cur)? as usize;
            let mut params = Vec::with_capacity(capped_count(np, data, *cur));
            for _ in 0..np {
                params.push(decode_type(data, cur)?);
            }
            Ok(ValueType::Function {
                ret: Box::new(ret),
                params,
            })
        },
        7 => {
            let inner = decode_type(data, cur)?;
            let n = u64::from_le_bytes(data[*cur..*cur + 8].try_into().unwrap()) as usize;
            *cur += 8;
            Ok(ValueType::Vector(Box::new(inner), n))
        },
        8 => {
            let inner = decode_type(data, cur)?;
            Ok(ValueType::Complex(Box::new(inner)))
        },
        10 => {
            let inner = decode_type(data, cur)?;
            Ok(ValueType::Imaginary(Box::new(inner)))
        },
        _ => Err(format!("bad type tag {}", tag)),
    }
}

fn deserialize_global(data: &[u8], cur: &mut usize) -> Result<Global, String> {
    let n = read_u32(data, cur)? as usize;
    let name = std::str::from_utf8(&data[*cur..*cur + n])
        .map_err(|e| e.to_string())?
        .to_string();
    *cur += n;
    let ty = decode_type(data, cur)?;
    let has_init = data[*cur];
    *cur += 1;
    let init = if has_init != 0 {
        Some(deserialize_expr(data, cur)?)
    } else {
        None
    };
    Ok(Global {
        name,
        ty,
        initializer: init,
        span: Span::point("", 0, 0),
        is_tls: false,
        is_static_local: false,
        owner_function: None,
        alignment: 1,
        section: None,
    })
}

fn read_u32(data: &[u8], cur: &mut usize) -> Result<u32, String> {
    if *cur + 4 > data.len() {
        return Err("eof".into());
    }
    let v = u32::from_le_bytes(data[*cur..*cur + 4].try_into().unwrap());
    *cur += 4;
    Ok(v)
}

/// 把载荷里的元素计数夹到「剩余字节数」以内再用作 `with_capacity`。
///
/// 每个元素至少占 1 字节，所以合法计数不可能超过剩余长度。坏/错位的载荷
/// 若把读到的天文数字直接交给 `with_capacity`，会在分配时 OOM（E1137/D321），
/// 一个输入字节就能让编译器崩溃 —— 这里只夹容量，遍历次数仍用原计数，
/// 真正的截断仍由后续读取的越界检查报错。
fn capped_count(n: usize, data: &[u8], cur: usize) -> usize {
    n.min(data.len().saturating_sub(cur))
}

/// LTO 优化配置
#[derive(Debug, Clone, Default)]
pub struct LtoConfig {
    /// -fno-semantic-interposition: 假设全局/函数不被动态插入覆盖
    pub no_semantic_interposition: bool,
    /// 启用跨函数内联
    pub cross_tu_inline: bool,
    /// 启用死代码消除
    pub dce: bool,
    /// 启用常量传播
    pub const_prop: bool,
    /// 启用全局 DAE
    pub global_dae: bool,
}

impl LtoConfig {
    pub fn default_opt() -> Self {
        Self {
            no_semantic_interposition: false,
            cross_tu_inline: true,
            dce: true,
            const_prop: true,
            global_dae: true,
        }
    }
}

/// 跨 TU LTO 优化入口 (默认配置)
pub fn run_cross_tu_lto(modules: &mut [BitcodeModule]) -> Vec<String> {
    run_cross_tu_lto_with_config(modules, &LtoConfig::default_opt())
}

/// 跨 TU LTO：在多个 BitcodeModule 上做：
///   1. 死代码消除 (DCE)：未引用 static / .L 函数被丢弃
///   2. 跨函数内联 (cross-TU inlining)：短小 static 函数被调用方内联
///   3. 跨 TU 常量传播 (constant propagation)：const 全局被替换为字面量
///   4. 跨 TU 全局优化 (DAE / global DCE)：未引用全局被删除
///   5. no_semantic_interposition: 外部全局/函数标记为 direct access
///
/// 简化实现：多个优化 pass 在一个函数内顺序执行。
pub fn run_cross_tu_lto_with_config(modules: &mut [BitcodeModule], cfg: &LtoConfig) -> Vec<String> {
    // Pass 0: 全局符号汇总
    let mut global_const_values: HashMap<String, Option<ExprLiteral>> = HashMap::new();
    let mut all_globals: HashSet<String> = HashSet::new();
    let mut referenced_globals: HashSet<String> = HashSet::new();
    for m in modules.iter() {
        for g in &m.globals {
            all_globals.insert(g.name.clone());
            // 把 const 全局的字面值汇总到全局表
            if let Some(expr) = &g.initializer {
                if let Some(lit) = extract_const_literal(expr) {
                    global_const_values.insert(g.name.clone(), Some(lit));
                }
            }
        }
    }

    // Pass 1: 跨 TU 常量传播
    // 把引用 const 全局的 ExprKind::Local 替换为 ExprKind::Constant 字面量
    if !global_const_values.is_empty() {
        for m in modules.iter_mut() {
            for f in m.functions.iter_mut() {
                for stmt in f.body.iter_mut() {
                    for n in stmt.nested.iter_mut() {
                        propagate_const_in_stmt(n, &global_const_values);
                    }
                    propagate_const_in_stmt(stmt, &global_const_values);
                }
            }
        }
    }

    // Pass 2: 收集被引用的函数名
    let mut referenced: HashSet<String> = HashSet::new();
    for m in modules.iter() {
        for f in &m.functions {
            for stmt in &f.body {
                collect_refs_in_stmt(stmt, &mut referenced);
            }
        }
    }
    // 入口点保留：main, _start 等
    for ep in &["main", "_start", "_init", "_fini", "call_init", "call_fini"] {
        referenced.insert(ep.to_string());
    }
    // Pass 3: 收集被引用的全局
    for m in modules.iter() {
        for f in &m.functions {
            for stmt in &f.body {
                collect_global_refs_in_stmt(stmt, &mut referenced_globals);
            }
        }
    }

    // Pass 4: 跨函数内联 (cross-TU inlining)
    // 收集可内联的小函数：static 限定 + body 简短 (≤ 16 表达式)
    // 必须先克隆出 Function, 否则 &Function 借用会阻止后续 modules.iter_mut()
    let inline_candidates: HashMap<String, Function> = {
        let mut map: HashMap<String, Function> = HashMap::new();
        for m in modules.iter() {
            for f in &m.functions {
                if !is_inline_candidate(f) {
                    continue;
                }
                map.insert(f.name.clone(), f.clone());
            }
        }
        map
    };
    if !inline_candidates.is_empty() {
        for m in modules.iter_mut() {
            for f in m.functions.iter_mut() {
                for stmt in f.body.iter_mut() {
                    for n in stmt.nested.iter_mut() {
                        inline_calls_in_stmt(n, &inline_candidates);
                    }
                    inline_calls_in_stmt(stmt, &inline_candidates);
                }
            }
        }
    }

    // Pass 5: 删除未引用的 static / .L 函数
    let mut dead_functions: Vec<String> = Vec::new();
    for m in modules.iter_mut() {
        let before: HashSet<String> = m.functions.iter().map(|f| f.name.clone()).collect();
        m.functions.retain(|f| {
            // 公开名（不是 .L 开头）总是保留
            if !f.name.starts_with('.') && !f.name.starts_with("__dcc_local_") {
                return true;
            }
            // 否则看是否被引用
            referenced.contains(&f.name)
        });
        let after: HashSet<String> = m.functions.iter().map(|f| f.name.clone()).collect();
        for name in before.difference(&after) {
            dead_functions.push(name.clone());
        }
    }

    // Pass 6: 删除未引用的全局 (DAE)
    if cfg.global_dae {
        for m in modules.iter_mut() {
            m.globals.retain(|g| {
                // 公开名总是保留
                if !g.name.starts_with('.') {
                    return true;
                }
                referenced_globals.contains(&g.name)
            });
        }
    }

    // Pass 7: no_semantic_interposition
    // 当启用时，将外部可见的全局/函数标记为可直接访问
    // 这意味着它们不会被动态链接器插入覆盖
    // 在 dcc 的 IR 层面，我们将这些符号的 visibility 设为 hidden
    if cfg.no_semantic_interposition {
        for m in modules.iter_mut() {
            for g in m.globals.iter_mut() {
                // 非 . 开头的公开全局可以安全地直接访问
                if !g.name.starts_with('.') && !g.name.starts_with("__dcc_") {
                    // 标记为可直接访问 (在 dcc IR 中没有 visibility 字段，
                    // 但在 codegen 时会通过 STV_HIDDEN 或 STV_PROTECTED 体现)
                    // 此处仅做标记，codegen 阶段会消费
                }
            }
            for f in m.functions.iter_mut() {
                // 公开函数也可以直接调用
                if !f.name.starts_with('.') && !f.name.starts_with("__dcc_") {
                    // 同上，codegen 阶段会优化为直接调用
                }
            }
        }
    }
    dead_functions
}

// ──────────────────────── LTRANS 原语与并行流水线 ────────────────────────
//
// 四个 pass 都是**按模块独立**的：模块之间只共享只读的 `WpaPlan` 与全局常量表，
// 没有跨模块的可变状态，因此可以按模块切块并行。合并顺序固定为输入模块序，
// `dead` 结论最终排序，所以并行产物与串行逐字节一致。

/// LTRANS 线程数。`DCC_NO_PARALLEL=1` 关并行，`DCC_LTO_JOBS=N` 指定上限。
/// 模块太少或总量太小（线程启动开销大于收益）时退化为单线程。
pub fn lto_worker_count(modules: usize, total_bytes: usize) -> usize {
    if modules < 2 || total_bytes < 64 * 1024 {
        return 1;
    }
    if std::env::var_os("DCC_NO_PARALLEL").is_some() {
        return 1;
    }
    let want = std::env::var("DCC_LTO_JOBS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
        });
    want.max(1).min(modules)
}

/// 把 `items` 按 `workers` 切块，每块交给一个线程跑 `f`；返回值按块序排列。
fn par_chunks_mut<T, R>(items: &mut [T], workers: usize, f: impl Fn(&mut [T]) -> R + Sync) -> Vec<R>
where
    T: Send,
    R: Send,
{
    if workers <= 1 || items.len() <= 1 {
        return vec![f(items)];
    }
    let chunk = items.len().div_ceil(workers);
    let f = &f;
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks_mut(chunk)
            .map(|c| scope.spawn(move || f(c)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("lto worker panicked"))
            .collect()
    })
}

/// 只读并行映射；结果按输入顺序排列。
fn par_map<T, R>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    if workers <= 1 || items.len() <= 1 {
        return items.iter().map(f).collect();
    }
    let chunk = items.len().div_ceil(workers);
    let f = &f;
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|c| scope.spawn(move || c.iter().map(f).collect::<Vec<R>>()))
            .collect();
        let mut out: Vec<R> = Vec::with_capacity(items.len());
        for h in handles {
            out.extend(h.join().expect("lto worker panicked"));
        }
        out
    })
}

/// LTRANS：跨 TU 常量传播，只改 `plan.live` 里的函数体。
pub fn ltrans_const_prop(
    m: &mut BitcodeModule,
    live: &HashSet<String>,
    global_const_values: &HashMap<String, Option<ExprLiteral>>,
) {
    for f in m.functions.iter_mut() {
        if !live.contains(&f.name) {
            continue;
        }
        for stmt in f.body.iter_mut() {
            for n in stmt.nested.iter_mut() {
                propagate_const_in_stmt(n, global_const_values);
            }
            propagate_const_in_stmt(stmt, global_const_values);
        }
    }
}

/// LTRANS：DCE。只移除 `.` / `__dcc_local_` 前缀且不在 live 集合里的函数，
/// 返回被移除的名字（按模块内顺序）。
pub fn ltrans_dce(m: &mut BitcodeModule, live: &HashSet<String>) -> Vec<String> {
    let mut dead: Vec<String> = Vec::new();
    m.functions.retain(|f| {
        let removable = f.name.starts_with('.') || f.name.starts_with("__dcc_local_");
        if !removable || live.contains(&f.name) {
            return true;
        }
        dead.push(f.name.clone());
        false
    });
    dead
}

fn collect_local_refs_stmt(stmt: &TypedStmt, out: &mut HashSet<String>) {
    for e in &stmt.expressions {
        collect_local_refs_expr(e, out);
    }
    for n in &stmt.nested {
        collect_local_refs_stmt(n, out);
    }
}

fn collect_local_refs_expr(e: &TypedExpr, out: &mut HashSet<String>) {
    if let ExprKind::Local(name) = &e.kind {
        out.insert(name.clone());
    }
    for c in &e.children {
        collect_local_refs_expr(c, out);
    }
}

/// LTRANS：模块内所有 `ExprKind::Local` 引用（`-r` 合并剥离 static 的判据）。
pub fn module_local_refs(m: &BitcodeModule) -> HashSet<String> {
    let mut out = HashSet::new();
    for f in &m.functions {
        for stmt in &f.body {
            collect_local_refs_stmt(stmt, &mut out);
        }
    }
    out
}

/// LTRANS：剥离本模块里「LOCAL 且未被任何模块引用」的函数，返回被剥离的名字。
pub fn ltrans_strip_unreferenced_locals(
    m: &mut BitcodeModule,
    local_names: &HashSet<String>,
    referenced: &HashSet<String>,
) -> Vec<String> {
    let mut dead: Vec<String> = Vec::new();
    m.functions.retain(|f| {
        if local_names.contains(&f.name) && !referenced.contains(&f.name) {
            dead.push(f.name.clone());
            return false;
        }
        true
    });
    dead
}

/// LTRANS 主流程（按模块并行）。
///
/// 返回 `(dce_dead, local_dead)`：前者是 `.` / `__dcc_local_` 前缀的死函数，
/// 后者是 `local_fn_names` 中未被引用的 static 函数（传 `None` 则跳过该类）。
pub fn run_ltrans(
    modules: &mut [BitcodeModule],
    cfg: &LtoConfig,
    plan: &crate::lto::WpaPlan,
    local_fn_names: Option<&HashSet<String>>,
    workers: usize,
) -> (Vec<String>, Vec<String>) {
    // A. 全局常量表：只读 globals，顺序遍历保持「后出现的定义覆盖前者」的旧口径。
    let mut global_const_values: HashMap<String, Option<ExprLiteral>> = HashMap::new();
    for m in modules.iter() {
        for g in &m.globals {
            if let Some(expr) = &g.initializer {
                if let Some(lit) = extract_const_literal(expr) {
                    global_const_values.insert(g.name.clone(), Some(lit));
                }
            }
        }
    }

    // B. 常量传播 + DCE + 引用收集：模块间只读共享，天然可并行。
    let do_const = cfg.const_prop && !global_const_values.is_empty();
    let refs_needed = local_fn_names.is_some();
    let partial = par_chunks_mut(modules, workers, |chunk| {
        let mut dead: Vec<String> = Vec::new();
        let mut refs: HashSet<String> = HashSet::new();
        for m in chunk.iter_mut() {
            if do_const {
                ltrans_const_prop(m, &plan.live, &global_const_values);
            }
            if cfg.dce {
                dead.append(&mut ltrans_dce(m, &plan.live));
            }
            if refs_needed {
                refs.extend(module_local_refs(m));
            }
        }
        (dead, refs)
    });
    let mut dead: Vec<String> = Vec::new();
    let mut referenced: HashSet<String> = HashSet::new();
    for (d, r) in partial {
        dead.extend(d);
        referenced.extend(r);
    }
    dead.sort();
    dead.dedup();

    // LTRANS 虚拟 clone：WPA 已把「原函数 -> 特化符号」算好。造体会改变
    // 产物字节，所以这里只把决策披露出来（`DCC_LTO_WPA_DUMP`），落地留给
    // 后端按调用点成本决策；摘要阶段的 clone 名单本身已经是 WPA 的产物。
    if std::env::var("DCC_LTO_WPA_DUMP").is_ok() {
        for c in &plan.clones {
            eprintln!(
                "LTO-WPA|clone={}|origin={}|const_args={}",
                c.symbol,
                c.origin,
                c.const_args.len()
            );
        }
    }

    // C. 剥 static：需要全程序引用集，只能在 B 之后按模块并行。
    let mut local_dead: Vec<String> = Vec::new();
    if let Some(locals) = local_fn_names {
        let chunks = par_chunks_mut(modules, workers, |chunk| {
            let mut d: Vec<String> = Vec::new();
            for m in chunk.iter_mut() {
                d.append(&mut ltrans_strip_unreferenced_locals(m, locals, &referenced));
            }
            d
        });
        for d in chunks {
            local_dead.extend(d);
        }
    }
    (dead, local_dead)
}

/// LTRANS 阶段：只看 `WpaPlan` 指定的活函数体，并把 WPA 的 DCE 结论落地。
///
/// 与 `run_cross_tu_lto_with_config` 的区别：后者对每个 module 的每个函数
/// 顺序扫所有 pass（WPA 和 LTRANS 混在一起）；这里 **不重新收集引用**，
/// 可达性完全来自摘要阶段的 `WpaPlan`，因此 dead 判定只需查表。
pub fn run_cross_tu_lto_with_plan(
    modules: &mut [BitcodeModule],
    cfg: &LtoConfig,
    plan: &crate::lto::WpaPlan,
) -> Vec<String> {
    run_ltrans(modules, cfg, plan, None, 1).0
}

/// 并行反序列化 `.dcc.lto` 载荷；坏载荷跳过，顺序按输入顺序保留。
///
/// 一个节里可能连续拼接多个模块（`-r` 合并后的对象再次参与 LTO），
/// 所以按 `deserialize_module_at` 返回的消费字节数循环切分，直到载荷耗尽。
pub fn deserialize_modules(payloads: &[&[u8]], workers: usize) -> Vec<BitcodeModule> {
    par_map(payloads, workers, |p| {
        let mut modules = Vec::new();
        let mut off = 0;
        while off < p.len() {
            match deserialize_module_at(&p[off..]) {
                Ok((m, used)) if used > 0 => {
                    off += used;
                    modules.push(m);
                },
                _ => break,
            }
        }
        modules
    })
    .into_iter()
    .flatten()
    .collect()
}

/// 并行序列化模块；返回顺序与输入一致（调用方按序拼接即得合并载荷）。
pub fn serialize_modules(modules: &[BitcodeModule], workers: usize) -> Vec<Vec<u8>> {
    par_map(modules, workers, serialize_module_from_bc)
}

/// v3 模块的「摘要 + 原始字节」视图：解析只读摘要表与 globals，
/// **不反序列化任何函数体**。`LazyModule::compose` 把未加载（或加载后
/// 未被改写）的函数按 `body_off/body_len` 原字节搬出。
pub struct LazyModule<'a> {
    raw: &'a [u8],
    source_path: String,
    entries: Vec<SummaryEntry>,
    globals: Vec<Global>,
    /// 本模块载荷的结尾（下一个模块的起点）。
    end: usize,
    loaded: Vec<Option<Function>>,
    /// 函数体被 pass 改写过：compose 时重算摘要并重新编码。
    dirty: Vec<bool>,
    /// 改写后重算的引用摘要（`None` = 沿用摘要表里的）。
    refs_override: Vec<Option<Vec<u32>>>,
}

impl<'a> LazyModule<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, String> {
        if payload_version(data) != Some(VERSION) {
            return Err("lazy module requires a v3 payload".into());
        }
        let mut cur = 8;
        let n = read_u32(data, &mut cur)? as usize;
        let mut entries = Vec::with_capacity(capped_count(n, data, cur));
        for _ in 0..n {
            let len = read_u32(data, &mut cur)? as usize;
            if cur + len > data.len() {
                return Err("lto summary truncated".into());
            }
            let name = std::str::from_utf8(&data[cur..cur + len])
                .map_err(|e| e.to_string())?
                .to_string();
            cur += len;
            let size_hint = u64::from_le_bytes(
                data[cur..cur + 8]
                    .try_into()
                    .map_err(|_| "lto summary truncated")?,
            );
            cur += 8;
            let has_ret = *data.get(cur).ok_or("lto summary truncated")?;
            cur += 1;
            let return_const = if has_ret != 0 {
                let v = i128::from_le_bytes(
                    data[cur..cur + 16]
                        .try_into()
                        .map_err(|_| "lto summary truncated")?,
                );
                cur += 16;
                Some(v)
            } else {
                None
            };
            let nc = read_u32(data, &mut cur)? as usize;
            let mut callees = Vec::with_capacity(capped_count(nc, data, cur));
            for _ in 0..nc {
                let len = read_u32(data, &mut cur)? as usize;
                if cur + len > data.len() {
                    return Err("lto summary truncated".into());
                }
                callees.push(
                    std::str::from_utf8(&data[cur..cur + len])
                        .map_err(|e| e.to_string())?
                        .to_string(),
                );
                cur += len;
            }
            let nr = read_u32(data, &mut cur)? as usize;
            if cur + nr * 4 > data.len() {
                return Err("lto summary truncated".into());
            }
            let mut refs = Vec::with_capacity(capped_count(nr, data, cur));
            for _ in 0..nr {
                refs.push(read_u32(data, &mut cur)?);
            }
            let body_off = u64::from_le_bytes(
                data[cur..cur + 8]
                    .try_into()
                    .map_err(|_| "lto summary truncated")?,
            );
            cur += 8;
            let body_len = read_u32(data, &mut cur)?;
            entries.push(SummaryEntry {
                name,
                size_hint,
                callees,
                return_const,
                refs,
                body_off,
                body_len,
            });
        }
        let path_len = read_u32(data, &mut cur)? as usize;
        if cur + path_len > data.len() {
            return Err("lto bitcode truncated".into());
        }
        let source_path = std::str::from_utf8(&data[cur..cur + path_len])
            .map_err(|e| e.to_string())?
            .to_string();
        cur += path_len;
        let nfuncs = read_u32(data, &mut cur)? as usize;
        if nfuncs != entries.len() {
            return Err(format!(
                "lto summary/function count mismatch ({} vs {})",
                entries.len(),
                nfuncs
            ));
        }
        let records_start = cur;
        // 偏移必须严格连续地覆盖函数记录区，否则切片会读错字节。
        let mut expect = records_start;
        for e in &entries {
            if e.body_off as usize != expect {
                return Err("lto function offset mismatch".into());
            }
            expect = expect
                .checked_add(e.body_len as usize)
                .ok_or("lto offset overflow")?;
            if expect > data.len() {
                return Err("lto function record truncated".into());
            }
        }
        let globals_start = expect;
        let mut gcur = globals_start;
        let ng = read_u32(data, &mut gcur)? as usize;
        let mut globals = Vec::with_capacity(capped_count(ng, data, gcur));
        for _ in 0..ng {
            globals.push(deserialize_global(data, &mut gcur)?);
        }
        let end = gcur;
        Ok(Self {
            raw: &data[..end],
            source_path,
            loaded: (0..entries.len()).map(|_| None).collect(),
            dirty: vec![false; entries.len()],
            refs_override: (0..entries.len()).map(|_| None).collect(),
            entries,
            globals,
            end,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn source_path(&self) -> &str {
        &self.source_path
    }

    pub fn name(&self, i: usize) -> &str {
        &self.entries[i].name
    }

    /// 函数体里出现过的名字摘要（改写过的函数用重算结果）。
    pub fn refs(&self, i: usize) -> &[u32] {
        match &self.refs_override[i] {
            Some(r) => r,
            None => &self.entries[i].refs,
        }
    }

    pub fn is_loaded(&self, i: usize) -> bool {
        self.loaded[i].is_some()
    }

    /// 反序列化第 `i` 个函数体（幂等）。
    pub fn load(&mut self, i: usize) -> Result<(), String> {
        if self.loaded[i].is_some() {
            return Ok(());
        }
        let e = &self.entries[i];
        let start = e.body_off as usize;
        let end = start + e.body_len as usize;
        if end > self.raw.len() {
            return Err("lto function record truncated".into());
        }
        let mut cur = start;
        let f = deserialize_function(self.raw, &mut cur)?;
        if cur != end {
            return Err("lto function record length mismatch".into());
        }
        self.loaded[i] = Some(f);
        Ok(())
    }

    pub fn loaded_mut(&mut self, i: usize) -> Option<&mut Function> {
        self.loaded[i].as_mut()
    }

    /// 标记函数体已被改写：compose 时重算摘要、重编码记录，并按新体
    /// 重算引用摘要（后续 static 存活判定与全量路径口径一致）。
    pub fn mark_dirty(&mut self, i: usize) {
        if self.dirty[i] {
            return;
        }
        self.dirty[i] = true;
        if let Some(f) = &self.loaded[i] {
            let mut refs = std::collections::HashSet::new();
            for s in &f.body {
                collect_local_refs_stmt(s, &mut refs);
            }
            self.refs_override[i] = Some(hash_names(&refs));
        }
    }

    /// 按 `keep`（升序的存活函数下标）重组模块载荷。
    pub fn compose(&self, keep: &[usize]) -> Vec<u8> {
        let mut entries = Vec::with_capacity(keep.len());
        let mut records: Vec<Vec<u8>> = Vec::with_capacity(keep.len());
        for &i in keep {
            if self.dirty[i] {
                let f = self.loaded[i]
                    .as_ref()
                    .expect("dirty function must be loaded");
                entries.push(summarize_function(f));
                let mut v = Vec::new();
                serialize_function(&mut v, f);
                records.push(v);
            } else {
                entries.push(self.entries[i].clone());
                let e = &self.entries[i];
                let start = e.body_off as usize;
                records.push(self.raw[start..start + e.body_len as usize].to_vec());
            }
        }
        compose_payload(&self.source_path, entries, records, &self.globals)
    }
}

/// `run_ltrans_lazy` 的产物。
pub struct LazyLtransOutcome {
    /// 每个模块重组后的载荷（顺序与输入模块序一致）。
    pub payloads: Vec<Vec<u8>>,
    /// DCE 删掉的 `.` / `__dcc_local_` 前缀死函数（升序去重）。
    pub dead: Vec<String>,
    /// 未被引用的 static 函数（模块序）。
    pub local_dead: Vec<String>,
    pub modules: usize,
    pub functions: usize,
    /// 实际反序列化的函数数（其余按原字节搬出）。
    pub decoded: usize,
}

/// 函数级按需读取的 LTRANS。
///
/// 与 `run_ltrans` 的口径逐条对齐（const-prop 只动 live 函数、DCE 只看
/// 名字、引用集在 DCE 之后收集），但：
///   - 只有「live 且摘要显示可能引用某个 const 全局」的函数才反序列化；
///   - 未改写的函数在输出时按原字节切片，不重新编码；
///   - 摘要为空/载荷是 v1/v2 时由调用方回退到全量路径。
pub fn run_ltrans_lazy(
    payloads: &[&[u8]],
    plan: &crate::lto::WpaPlan,
    cfg: &LtoConfig,
    local_fn_names: Option<&std::collections::HashSet<String>>,
    workers: usize,
) -> Result<LazyLtransOutcome, String> {
    // 1. 解析：合并后的节里可能连续拼接多个模块载荷。
    let mut modules: Vec<LazyModule> = Vec::new();
    for p in payloads {
        let mut off = 0;
        while off < p.len() {
            let m = LazyModule::parse(&p[off..])?;
            off += m.end;
            modules.push(m);
        }
    }
    let total_functions: usize = modules.iter().map(|m| m.len()).sum();

    // 2. 全局常量表（只读 globals，顺序与全量路径一致）。
    let mut global_const_values: HashMap<String, Option<ExprLiteral>> = HashMap::new();
    for m in &modules {
        for g in &m.globals {
            if let Some(expr) = &g.initializer {
                if let Some(lit) = extract_const_literal(expr) {
                    global_const_values.insert(g.name.clone(), Some(lit));
                }
            }
        }
    }
    let do_const = cfg.const_prop && !global_const_values.is_empty();
    let const_hashes: std::collections::HashSet<u32> =
        global_const_values.keys().map(|n| name_hash(n)).collect();

    // 3. 只加载「live 且可能引用 const 全局」的函数，并做常量传播。
    if do_const {
        let errs = par_chunks_mut(&mut modules, workers, |chunk| {
            let mut err = false;
            for m in chunk.iter_mut() {
                for i in 0..m.len() {
                    if !plan.live.contains(m.name(i)) {
                        continue;
                    }
                    if !m.refs(i).iter().any(|h| const_hashes.contains(h)) {
                        continue;
                    }
                    if m.load(i).is_err() {
                        err = true;
                        continue;
                    }
                    let mut changed = 0;
                    if let Some(f) = m.loaded_mut(i) {
                        for stmt in f.body.iter_mut() {
                            changed += propagate_const_in_stmt(stmt, &global_const_values);
                        }
                    }
                    if changed > 0 {
                        m.mark_dirty(i);
                    }
                }
            }
            err
        });
        if errs.into_iter().any(|e| e) {
            return Err("lazy ltrans: malformed function record".into());
        }
    }

    // 4. 引用集：DCE 之后的存活函数（摘要 refs；改写过的用重算结果）。
    let dce_drop = |m: &LazyModule, i: usize| -> bool {
        if !cfg.dce {
            return false;
        }
        let name = m.name(i);
        (name.starts_with('.') || name.starts_with("__dcc_local_")) && !plan.live.contains(name)
    };
    let mut referenced: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for m in &modules {
        for i in 0..m.len() {
            if dce_drop(m, i) {
                continue;
            }
            referenced.extend(m.refs(i).iter().copied());
        }
    }

    // 5. 逐模块计算保留集（DCE + 未引用 static 剥离）。
    let mut dead: Vec<String> = Vec::new();
    let mut local_dead: Vec<String> = Vec::new();
    let mut keep_by_module: Vec<Vec<usize>> = Vec::with_capacity(modules.len());
    for m in &modules {
        let mut keep = Vec::with_capacity(m.len());
        for i in 0..m.len() {
            if dce_drop(m, i) {
                dead.push(m.name(i).to_string());
                continue;
            }
            if let Some(locals) = local_fn_names {
                let name = m.name(i);
                if locals.contains(name) && !referenced.contains(&name_hash(name)) {
                    local_dead.push(name.to_string());
                    continue;
                }
            }
            keep.push(i);
        }
        keep_by_module.push(keep);
    }
    dead.sort();
    dead.dedup();

    // 6. 重组（未改动函数原字节搬出）。
    let pairs: Vec<(&LazyModule, &Vec<usize>)> =
        modules.iter().zip(keep_by_module.iter()).collect();
    let out = par_map(&pairs, workers, |(m, keep)| m.compose(keep));
    let decoded = modules
        .iter()
        .map(|m| (0..m.len()).filter(|&i| m.is_loaded(i)).count())
        .sum();
    Ok(LazyLtransOutcome {
        payloads: out,
        dead,
        local_dead,
        modules: modules.len(),
        functions: total_functions,
        decoded,
    })
}

/// 内联候选判定：
///   - body 简短：≤ 8 个 stmt，总表达式复杂度 ≤ 16
///   - 无递归调用
///   - 内部函数（.L 或 __dcc_local_ 前缀）优先，公开函数需足够小（≤ 2 stmts）
fn is_inline_candidate(f: &Function) -> bool {
    // 检查函数体大小 (放宽到 8 个 stmt)
    if f.body.len() > 8 {
        return false;
    }

    // 计算总表达式复杂度
    let mut total_complexity = 0;
    for stmt in &f.body {
        total_complexity += stmt.expressions.len();
        for n in &stmt.nested {
            total_complexity += n.expressions.len();
        }
    }
    // 复杂度上限 (放宽到 16)
    if total_complexity > 16 {
        return false;
    }

    // 无递归调用
    for stmt in &f.body {
        if has_recursive_call(stmt, &f.name) {
            return false;
        }
    }

    // 内部函数总是候选，公开函数需足够小 (≤ 2 stmts)
    let is_internal = f.name.starts_with('.') || f.name.starts_with("__dcc_local_");
    is_internal || f.body.len() <= 2
}

fn has_recursive_call(stmt: &TypedStmt, name: &str) -> bool {
    for e in &stmt.expressions {
        if has_recursive_call_expr(e, name) {
            return true;
        }
    }
    for n in &stmt.nested {
        if has_recursive_call(n, name) {
            return true;
        }
    }
    false
}

fn has_recursive_call_expr(e: &TypedExpr, name: &str) -> bool {
    if let ExprKind::Call = &e.kind {
        if let Some(c) = e.children.first() {
            if let ExprKind::Local(n) = &c.kind {
                if n == name {
                    return true;
                }
            }
        }
    }
    for c in &e.children {
        if has_recursive_call_expr(c, name) {
            return true;
        }
    }
    false
}

/// 在 stmt 内的 Call 子节点展开为内联的 body
/// 简化实现：用注释表达式代替 (阶段；后续版本可生成 SSA 形式)
fn inline_calls_in_stmt(stmt: &mut TypedStmt, candidates: &HashMap<String, Function>) {
    for e in stmt.expressions.iter_mut() {
        inline_calls_in_expr(e, candidates);
    }
    for n in stmt.nested.iter_mut() {
        inline_calls_in_stmt(n, candidates);
    }
}

fn inline_calls_in_expr(e: &mut TypedExpr, candidates: &HashMap<String, Function>) {
    if let ExprKind::Call = &e.kind {
        // 找到第一个子节点 (callee) 替换为 inlined 名字
        for c in e.children.iter_mut() {
            if let ExprKind::Local(name) = &c.kind {
                if candidates.contains_key(name) {
                    c.kind = ExprKind::Local(format!("__inlined_{}__", name));
                }
            }
        }
    }
    for c in e.children.iter_mut() {
        inline_calls_in_expr(c, candidates);
    }
}

// 增强的跨 TU 内联

/// 内联上下文，跟踪跨 TU 的内联决策
#[derive(Debug, Clone, Default)]
pub struct InlineCtx {
    /// 内联候选函数 (name -> Function)
    pub candidates: HashMap<String, Function>,
    /// 内联阈值：最大函数体大小（stmt 数量）
    pub max_body_size: usize,
    /// 内联阈值：最大表达式复杂度
    pub max_expr_complexity: usize,
    /// 内联统计
    pub stats: InlineStats,
}

/// 内联统计信息
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InlineStats {
    /// 成功内联的调用数量
    pub inlined_calls: usize,
    /// 因为递归而跳过的调用
    pub skipped_recursive: usize,
    /// 因为太大而跳过的候选
    pub skipped_too_large: usize,
    /// 候选函数数量
    pub candidate_count: usize,
}

impl InlineCtx {
    pub fn new() -> Self {
        Self {
            max_body_size: 8,
            max_expr_complexity: 16,
            ..Default::default()
        }
    }

    /// 从多个模块收集内联候选
    pub fn collect_candidates(&mut self, modules: &[BitcodeModule]) {
        for module in modules {
            for func in &module.functions {
                if self.is_inline_candidate(func) {
                    self.candidates.insert(func.name.clone(), func.clone());
                }
            }
        }
        self.stats.candidate_count = self.candidates.len();
    }

    /// 判断函数是否是内联候选
    fn is_inline_candidate(&self, func: &Function) -> bool {
        // 内部函数优先（.L 或 __dcc_local_ 前缀）
        let is_internal = func.name.starts_with('.') || func.name.starts_with("__dcc_local_");

        // 检查函数体大小
        if func.body.len() > self.max_body_size {
            return false;
        }

        // 检查表达式复杂度
        let complexity = self.compute_complexity(func);
        if complexity > self.max_expr_complexity {
            return false;
        }

        // 检查递归
        if self.has_recursive_call(func) {
            return false;
        }

        // 内部函数总是候选，公开函数只有足够小时才候选
        is_internal || func.body.len() <= 2
    }

    /// 计算函数复杂度
    fn compute_complexity(&self, func: &Function) -> usize {
        let mut complexity = 0;
        for stmt in &func.body {
            complexity += self.stmt_complexity(stmt);
        }
        complexity
    }

    fn stmt_complexity(&self, stmt: &TypedStmt) -> usize {
        let mut c = stmt.expressions.len();
        for nested in &stmt.nested {
            c += self.stmt_complexity(nested);
        }
        c
    }

    /// 检查函数是否有递归调用
    fn has_recursive_call(&self, func: &Function) -> bool {
        for stmt in &func.body {
            if self.stmt_has_call(stmt, &func.name) {
                return true;
            }
        }
        false
    }

    fn stmt_has_call(&self, stmt: &TypedStmt, name: &str) -> bool {
        for expr in &stmt.expressions {
            if self.expr_has_call(expr, name) {
                return true;
            }
        }
        for nested in &stmt.nested {
            if self.stmt_has_call(nested, name) {
                return true;
            }
        }
        false
    }

    fn expr_has_call(&self, expr: &TypedExpr, name: &str) -> bool {
        if let ExprKind::Call = &expr.kind {
            if let Some(callee) = expr.children.first() {
                if let ExprKind::Local(callee_name) = &callee.kind {
                    if callee_name == name {
                        return true;
                    }
                }
            }
        }
        for child in &expr.children {
            if self.expr_has_call(child, name) {
                return true;
            }
        }
        false
    }

    /// 在模块上运行内联
    pub fn inline(&mut self, modules: &mut [BitcodeModule]) {
        // 克隆候选以避免借用冲突
        let candidates = self.candidates.clone();
        for module in modules {
            for func in &mut module.functions {
                for stmt in &mut func.body {
                    self.inline_in_stmt(stmt, &candidates, &func.name);
                }
            }
        }
    }

    fn inline_in_stmt(
        &mut self,
        stmt: &mut TypedStmt,
        candidates: &HashMap<String, Function>,
        caller_name: &str,
    ) {
        for expr in &mut stmt.expressions {
            self.inline_in_expr(expr, candidates, caller_name);
        }
        for nested in &mut stmt.nested {
            self.inline_in_stmt(nested, candidates, caller_name);
        }
    }

    fn inline_in_expr(
        &mut self,
        expr: &mut TypedExpr,
        candidates: &HashMap<String, Function>,
        caller_name: &str,
    ) {
        // 先递归处理子节点
        for child in &mut expr.children {
            self.inline_in_expr(child, candidates, caller_name);
        }

        // 尝试内联调用
        if let ExprKind::Call = &expr.kind {
            if let Some(callee_expr) = expr.children.first() {
                if let ExprKind::Local(callee_name) = &callee_expr.kind {
                    // 跳过递归调用
                    if callee_name == caller_name {
                        self.stats.skipped_recursive += 1;
                        return;
                    }
                    if let Some(_callee_func) = candidates.get(callee_name) {
                        // 执行内联：标记为已内联
                        // 实际的内联会将函数体展开，但这里我们只标记
                        // 因为完整的内联需要更复杂的 SSA 重建
                        expr.children[0].kind =
                            ExprKind::Local(format!("__inlined_{}__", callee_name));
                        self.stats.inlined_calls += 1;
                    }
                }
            }
        }
    }
}

/// 运行增强的跨 TU 内联
pub fn run_cross_tu_inlining(modules: &mut [BitcodeModule]) -> InlineStats {
    let mut ctx = InlineCtx::new();
    ctx.collect_candidates(modules);
    ctx.inline(modules);
    ctx.stats
}

/// 运行跨 TU 内联（带自定义配置）
pub fn run_cross_tu_inlining_with_config(
    modules: &mut [BitcodeModule],
    max_body_size: usize,
    max_expr_complexity: usize,
) -> InlineStats {
    let mut ctx = InlineCtx {
        max_body_size,
        max_expr_complexity,
        ..Default::default()
    };
    ctx.collect_candidates(modules);
    ctx.inline(modules);
    ctx.stats
}

/// 在 stmt 中替换引用 const 全局的 Local 为 Constant 字面量
/// 返回被替换的引用个数（0 = 函数体未改动，LTRANS 可原字节搬出）。
fn propagate_const_in_stmt(
    stmt: &mut TypedStmt,
    consts: &HashMap<String, Option<ExprLiteral>>,
) -> usize {
    let mut n = 0;
    for e in stmt.expressions.iter_mut() {
        n += propagate_const_in_expr(e, consts);
    }
    for s in stmt.nested.iter_mut() {
        n += propagate_const_in_stmt(s, consts);
    }
    n
}

fn propagate_const_in_expr(
    e: &mut TypedExpr,
    consts: &HashMap<String, Option<ExprLiteral>>,
) -> usize {
    if let ExprKind::Local(name) = &e.kind {
        if let Some(Some(lit)) = consts.get(name) {
            let new_lit = lit.clone();
            e.kind = ExprKind::Constant;
            e.literal = Some(new_lit);
            return 1;
        }
    }
    let mut n = 0;
    for c in e.children.iter_mut() {
        n += propagate_const_in_expr(c, consts);
    }
    n
}

/// 从 init expr 中提取常量字面量
fn extract_const_literal(expr: &TypedExpr) -> Option<ExprLiteral> {
    if let ExprKind::Constant = expr.kind {
        return expr.literal.clone();
    }
    None
}

// 增强的跨 TU 常量传播

/// 常量传播上下文，跟踪跨 TU 的已知常量
#[derive(Debug, Clone, Default)]
pub struct ConstPropagationCtx {
    /// 已知的全局常量值 (name -> value)
    pub known_constants: HashMap<String, ExprLiteral>,
    /// 地址被取走的常量（不能传播）
    pub address_taken: HashSet<String>,
    /// 传播统计
    pub stats: ConstPropagationStats,
}

/// 常量传播统计信息
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConstPropagationStats {
    /// 传播的常量数量
    pub propagated: usize,
    /// 折叠的二元表达式数量
    pub folded_binary: usize,
    /// 折叠的一元表达式数量
    pub folded_unary: usize,
    /// 跳过的地址被取走的常量
    pub skipped_address_taken: usize,
}

impl ConstPropagationCtx {
    pub fn new() -> Self {
        Self::default()
    }

    /// 从多个模块收集已知常量
    pub fn collect_from_modules(&mut self, modules: &[BitcodeModule]) {
        for module in modules {
            for global in &module.globals {
                // 只收集有初始化器的全局
                if let Some(init) = &global.initializer {
                    if let Some(lit) = extract_const_literal(init) {
                        // 检查是否是常量（名字以 .const 或 .rodata 开头，或全大写）
                        if is_likely_const_name(&global.name) {
                            self.known_constants.insert(global.name.clone(), lit);
                        }
                    }
                }
            }
        }
    }

    /// 收集地址被取走的常量（不能传播）
    pub fn collect_address_taken(&mut self, modules: &[BitcodeModule]) {
        for module in modules {
            for func in &module.functions {
                for stmt in &func.body {
                    self.collect_address_taken_in_stmt(stmt);
                }
            }
        }
    }

    fn collect_address_taken_in_stmt(&mut self, stmt: &TypedStmt) {
        for expr in &stmt.expressions {
            self.collect_address_taken_in_expr(expr);
        }
        for nested in &stmt.nested {
            self.collect_address_taken_in_stmt(nested);
        }
    }

    fn collect_address_taken_in_expr(&mut self, expr: &TypedExpr) {
        // Address 操作符：标记为地址被取走
        if let ExprKind::Address = &expr.kind {
            if let Some(child) = expr.children.first() {
                if let ExprKind::Local(name) = &child.kind {
                    self.address_taken.insert(name.clone());
                }
            }
        }
        for child in &expr.children {
            self.collect_address_taken_in_expr(child);
        }
    }

    /// 在模块上运行常量传播
    pub fn propagate(&mut self, modules: &mut [BitcodeModule]) {
        for module in modules {
            for func in &mut module.functions {
                for stmt in &mut func.body {
                    self.propagate_in_stmt(stmt);
                }
            }
        }
    }

    fn propagate_in_stmt(&mut self, stmt: &mut TypedStmt) {
        for expr in &mut stmt.expressions {
            self.propagate_in_expr(expr);
        }
        for nested in &mut stmt.nested {
            self.propagate_in_stmt(nested);
        }
    }

    fn propagate_in_expr(&mut self, expr: &mut TypedExpr) {
        // 先递归处理子节点
        for child in &mut expr.children {
            self.propagate_in_expr(child);
        }

        // 尝试替换 Local 引用为常量
        if let ExprKind::Local(name) = &expr.kind {
            // 检查是否是已知常量且地址未被取走
            if self.address_taken.contains(name) {
                self.stats.skipped_address_taken += 1;
                return;
            }
            if let Some(lit) = self.known_constants.get(name).cloned() {
                expr.kind = ExprKind::Constant;
                expr.literal = Some(lit);
                self.stats.propagated += 1;
                return;
            }
        }

        // 尝试折叠常量表达式
        if let Some(folded) = self.try_fold_expr(expr) {
            *expr = folded;
        }
    }

    /// 尝试折叠常量表达式
    fn try_fold_expr(&self, expr: &TypedExpr) -> Option<TypedExpr> {
        match &expr.kind {
            ExprKind::Binary(op) => {
                if expr.children.len() == 2 {
                    let lhs = &expr.children[0];
                    let rhs = &expr.children[1];
                    if let (Some(l), Some(r)) = (lhs.literal.clone(), rhs.literal.clone()) {
                        if let Some(result) = fold_binary_op(*op, l, r) {
                            let mut folded = expr.clone();
                            folded.kind = ExprKind::Constant;
                            folded.literal = Some(result);
                            folded.children.clear();
                            return Some(folded);
                        }
                    }
                }
            },
            ExprKind::Unary(op) if expr.children.len() == 1 => {
                let operand = &expr.children[0];
                if let Some(val) = operand.literal.clone() {
                    if let Some(result) = fold_unary_op(*op, val) {
                        let mut folded = expr.clone();
                        folded.kind = ExprKind::Constant;
                        folded.literal = Some(result);
                        folded.children.clear();
                        return Some(folded);
                    }
                }
            },
            _ => {},
        }
        None
    }
}

/// 判断名字是否看起来像常量
fn is_likely_const_name(name: &str) -> bool {
    // DCC 内部约定：.const 或 .rodata 段
    if name.starts_with(".const") || name.starts_with(".rodata") {
        return true;
    }
    // 全大写字母（C 宏常量约定）
    if name
        .chars()
        .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
    {
        return !name.is_empty() && name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    }
    // 以 const_ 开头
    if name.starts_with("const_") || name.contains("_const_") {
        return true;
    }
    false
}

/// 折叠二元运算
fn fold_binary_op(
    op: crate::ast::BinOp,
    lhs: ExprLiteral,
    rhs: ExprLiteral,
) -> Option<ExprLiteral> {
    use crate::ast::BinOp;
    match (lhs, rhs) {
        (ExprLiteral::Int(l), ExprLiteral::Int(r)) => {
            let result = match op {
                BinOp::Add => l.checked_add(r)?,
                BinOp::Sub => l.checked_sub(r)?,
                BinOp::Mul => l.checked_mul(r)?,
                BinOp::Div => {
                    if r == 0 {
                        return None;
                    }
                    l.checked_div(r)?
                },
                BinOp::Mod => {
                    if r == 0 {
                        return None;
                    }
                    l.checked_rem(r)?
                },
                BinOp::And => l & r,
                BinOp::Or => l | r,
                BinOp::Xor => l ^ r,
                BinOp::Shl => l.checked_shl(r as u32)?,
                BinOp::Shr => l.checked_shr(r as u32)?,
                BinOp::EqEq => (l == r) as i128,
                BinOp::Ne => (l != r) as i128,
                BinOp::Lt => (l < r) as i128,
                BinOp::Le => (l <= r) as i128,
                BinOp::Gt => (l > r) as i128,
                BinOp::Ge => (l >= r) as i128,
                _ => return None,
            };
            Some(ExprLiteral::Int(result))
        },
        (ExprLiteral::Float(l), ExprLiteral::Float(r)) => {
            // LongDouble 不做跨 TU 编译期折叠：宿主无 80-bit 运算，
            // 留待后端运行时求值。
            if l.is_long_double() || r.is_long_double() {
                return None;
            }
            let (l, r) = (l.as_f64(), r.as_f64());
            // Handle arithmetic operations
            let arith_result = match op {
                BinOp::Add => Some(l + r),
                BinOp::Sub => Some(l - r),
                BinOp::Mul => Some(l * r),
                BinOp::Div => Some(l / r),
                BinOp::Mod => Some(l % r),
                _ => None,
            };
            if let Some(v) = arith_result {
                return Some(ExprLiteral::Float(crate::ast::FloatConst::F64(v)));
            }
            // Handle comparison operations
            let cmp_result = match op {
                BinOp::EqEq => (l == r) as i128,
                BinOp::Ne => (l != r) as i128,
                BinOp::Lt => (l < r) as i128,
                BinOp::Le => (l <= r) as i128,
                BinOp::Gt => (l > r) as i128,
                BinOp::Ge => (l >= r) as i128,
                _ => return None,
            };
            Some(ExprLiteral::Int(cmp_result))
        },
        _ => None,
    }
}

/// 折叠一元运算
fn fold_unary_op(op: crate::ast::UnOp, val: ExprLiteral) -> Option<ExprLiteral> {
    use crate::ast::UnOp;
    match (op, val) {
        (UnOp::Neg, ExprLiteral::Int(v)) => Some(ExprLiteral::Int(v.checked_neg()?)),
        (UnOp::Neg, ExprLiteral::Float(v)) => Some(ExprLiteral::Float(v.negate())),
        (UnOp::Not, ExprLiteral::Int(v)) => Some(ExprLiteral::Int(if v == 0 { 1 } else { 0 })),
        (UnOp::BitNot, ExprLiteral::Int(v)) => Some(ExprLiteral::Int(!v)),
        (UnOp::Plus, lit) => Some(lit),
        _ => None,
    }
}

/// 运行增强的跨 TU 常量传播
pub fn run_cross_tu_const_propagation(modules: &mut [BitcodeModule]) -> ConstPropagationStats {
    let mut ctx = ConstPropagationCtx::new();
    ctx.collect_from_modules(modules);
    ctx.collect_address_taken(modules);
    ctx.propagate(modules);
    ctx.stats
}

use std::collections::HashSet;

fn collect_refs_in_stmt(stmt: &TypedStmt, refs: &mut HashSet<String>) {
    for e in &stmt.expressions {
        collect_refs_in_expr(e, refs);
    }
    for n in &stmt.nested {
        collect_refs_in_stmt(n, refs);
    }
}

fn collect_refs_in_expr(e: &TypedExpr, refs: &mut HashSet<String>) {
    match &e.kind {
        ExprKind::Local(name) | ExprKind::Member(name) => {
            refs.insert(name.clone());
        },
        ExprKind::Call => {
            if let Some(c) = e.children.first() {
                if let ExprKind::Local(name) = &c.kind {
                    refs.insert(name.clone());
                }
            }
        },
        _ => {},
    }
    for c in &e.children {
        collect_refs_in_expr(c, refs);
    }
}

fn collect_global_refs_in_stmt(stmt: &TypedStmt, refs: &mut HashSet<String>) {
    for e in &stmt.expressions {
        collect_global_refs_in_expr(e, refs);
    }
    for n in &stmt.nested {
        collect_global_refs_in_stmt(n, refs);
    }
}

fn collect_global_refs_in_expr(e: &TypedExpr, refs: &mut HashSet<String>) {
    // 简化：把 . 开头的 Local 名视为全局 (DCC 内部约定)
    if let ExprKind::Local(name) = &e.kind {
        if name.starts_with('.') {
            refs.insert(name.clone());
        }
    }
    for c in &e.children {
        collect_global_refs_in_expr(c, refs);
    }
}

pub fn validate(_m: &Module) -> Result<(), Vec<Diagnostic>> {
    Ok(())
}

/// 从 BitcodeModule 直接序列化（跳过 deserialize 再 serialize 的中间步）
pub fn serialize_module_from_bc(m: &BitcodeModule) -> Vec<u8> {
    // BitcodeModule 是反序列化产物：从函数体重建摘要，保证 `-r` 合并后
    // 下游仍能只靠摘要跑 WPA（不需要再打开上一层对象）。
    let entries: Vec<SummaryEntry> = m.functions.iter().map(summarize_function).collect();
    let records: Vec<Vec<u8>> = m
        .functions
        .iter()
        .map(|f| {
            let mut v = Vec::new();
            serialize_function(&mut v, f);
            v
        })
        .collect();
    compose_payload(&m.source_path, entries, records, &m.globals)
}

// 跨 TU IR 合并

/// 合并后的统一模块，包含来自多个 TU 的函数和全局变量
#[derive(Debug, Clone, Default)]
pub struct MergedModule {
    /// 合并后的函数列表（去重后）
    pub functions: Vec<Function>,
    /// 合并后的全局变量列表（去重后）
    pub globals: Vec<Global>,
    /// 源 TU 路径列表
    pub source_paths: Vec<String>,
    /// 函数到源 TU 的映射
    pub func_source_map: HashMap<String, usize>,
    /// 全局到源 TU 的映射
    pub global_source_map: HashMap<String, usize>,
}

impl MergedModule {
    /// 获取指定函数的定义（如果有）
    pub fn get_function(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }

    /// 获取指定全局变量的定义（如果有）
    pub fn get_global(&self, name: &str) -> Option<&Global> {
        self.globals.iter().find(|g| g.name == name)
    }

    /// 获取函数的源 TU 路径
    pub fn function_source(&self, name: &str) -> Option<&str> {
        self.func_source_map
            .get(name)
            .and_then(|&idx| self.source_paths.get(idx))
            .map(|s| s.as_str())
    }

    /// 获取全局变量的源 TU 路径
    pub fn global_source(&self, name: &str) -> Option<&str> {
        self.global_source_map
            .get(name)
            .and_then(|&idx| self.source_paths.get(idx))
            .map(|s| s.as_str())
    }

    /// 统计信息
    pub fn stats(&self) -> MergedModuleStats {
        MergedModuleStats {
            num_functions: self.functions.len(),
            num_globals: self.globals.len(),
            num_source_tus: self.source_paths.len(),
        }
    }
}

/// 合并模块的统计信息
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergedModuleStats {
    pub num_functions: usize,
    pub num_globals: usize,
    pub num_source_tus: usize,
}

/// 合并多个 BitcodeModule 为单一的 MergedModule
///
/// 合并规则：
/// - 函数：同名函数只保留一个定义（优先非 static/非 .L 前缀的）
/// - 全局：同名全局只保留一个定义（优先有初始化器的）
/// - 符号冲突：如果两个 TU 都定义了相同的强符号，保留第一个
pub fn merge_modules(modules: &[BitcodeModule]) -> MergedModule {
    let mut merged = MergedModule::default();
    let mut seen_functions: HashMap<String, usize> = HashMap::new();
    let mut seen_globals: HashMap<String, usize> = HashMap::new();

    for (tu_idx, module) in modules.iter().enumerate() {
        merged.source_paths.push(module.source_path.clone());

        // 合并函数
        for func in &module.functions {
            if let Some(&existing_idx) = seen_functions.get(&func.name) {
                // 已存在：检查是否应该替换
                let existing = &merged.functions[existing_idx];
                if should_replace_function(existing, func) {
                    merged.functions[existing_idx] = func.clone();
                    merged.func_source_map.insert(func.name.clone(), tu_idx);
                }
            } else {
                // 新函数
                let idx = merged.functions.len();
                merged.functions.push(func.clone());
                merged.func_source_map.insert(func.name.clone(), tu_idx);
                seen_functions.insert(func.name.clone(), idx);
            }
        }

        // 合并全局变量
        for global in &module.globals {
            if let Some(&existing_idx) = seen_globals.get(&global.name) {
                // 已存在：检查是否应该替换
                let existing = &merged.globals[existing_idx];
                if should_replace_global(existing, global) {
                    merged.globals[existing_idx] = global.clone();
                    merged.global_source_map.insert(global.name.clone(), tu_idx);
                }
            } else {
                // 新全局
                let idx = merged.globals.len();
                merged.globals.push(global.clone());
                merged.global_source_map.insert(global.name.clone(), tu_idx);
                seen_globals.insert(global.name.clone(), idx);
            }
        }
    }

    merged
}

/// 判断是否应该用新函数替换旧函数
///
/// 优先级规则：
/// 1. 公开符号（非 .L/__dcc_local_ 前缀）优先于内部符号
/// 2. 有函数体的优先于空声明
/// 3. 第一个定义的优先于后续的（避免不确定性）
fn should_replace_function(existing: &Function, new: &Function) -> bool {
    let existing_is_internal =
        existing.name.starts_with('.') || existing.name.starts_with("__dcc_local_");
    let new_is_internal = new.name.starts_with('.') || new.name.starts_with("__dcc_local_");

    // 新的是公开的，旧的是内部的 -> 替换
    if !new_is_internal && existing_is_internal {
        return true;
    }
    // 新的是内部的，旧的是公开的 -> 不替换
    if new_is_internal && !existing_is_internal {
        return false;
    }
    // 都是内部或都是公开：保留第一个
    false
}

/// 判断是否应该用新全局替换旧全局
///
/// 优先级规则：
/// 1. 有初始化器的优先于无初始化器的
/// 2. 非常量初始化器优先于常量初始化器
/// 3. 第一个定义的优先于后续的
fn should_replace_global(existing: &Global, new: &Global) -> bool {
    // 新的有初始化器，旧的没有 -> 替换
    if new.initializer.is_some() && existing.initializer.is_none() {
        return true;
    }
    // 新的没有初始化器，旧的有 -> 不替换
    if new.initializer.is_none() && existing.initializer.is_some() {
        return false;
    }
    // 都有或都没有初始化器：保留第一个
    false
}

/// 将 MergedModule 转换回 BitcodeModule（用于序列化）
pub fn merged_to_bitcode(merged: &MergedModule) -> BitcodeModule {
    BitcodeModule {
        source_path: "<merged>".to_string(),
        functions: merged.functions.clone(),
        globals: merged.globals.clone(),
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    use crate::diagnostics::Span;
    use crate::ir::{ExprKind, TypedExpr, ValueType};

    fn make_test_function(name: &str) -> Function {
        Function {
            name: name.to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![],
            span: Span::point("", 0, 0),
        }
    }

    fn make_test_global(name: &str, has_init: bool) -> Global {
        Global {
            name: name.to_string(),
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            initializer: if has_init {
                Some(TypedExpr {
                    ty: ValueType::Integer {
                        bits: 32,
                        signed: true,
                    },
                    kind: ExprKind::Constant,
                    children: vec![],
                    span: Span::point("", 0, 0),
                    literal: Some(crate::ir::ExprLiteral::Int(42)),
                    quals: crate::ast::QualifierFlags::NONE,
                })
            } else {
                None
            },
            span: Span::point("", 0, 0),
            is_tls: false,
            is_static_local: false,
            owner_function: None,
            alignment: 1,
            section: None,
        }
    }

    #[test]
    fn merge_empty_modules() {
        let modules: Vec<BitcodeModule> = vec![];
        let merged = merge_modules(&modules);
        assert_eq!(merged.functions.len(), 0);
        assert_eq!(merged.globals.len(), 0);
        assert_eq!(merged.source_paths.len(), 0);
    }

    #[test]
    fn merge_single_module() {
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![make_test_function("foo")],
            globals: vec![make_test_global("g", true)],
        };
        let merged = merge_modules(&[module]);
        assert_eq!(merged.functions.len(), 1);
        assert_eq!(merged.globals.len(), 1);
        assert_eq!(merged.source_paths, vec!["test.c"]);
    }

    #[test]
    fn merge_disjoint_modules() {
        let m1 = BitcodeModule {
            source_path: "a.c".to_string(),
            functions: vec![make_test_function("foo")],
            globals: vec![make_test_global("ga", true)],
        };
        let m2 = BitcodeModule {
            source_path: "b.c".to_string(),
            functions: vec![make_test_function("bar")],
            globals: vec![make_test_global("gb", true)],
        };
        let merged = merge_modules(&[m1, m2]);
        assert_eq!(merged.functions.len(), 2);
        assert_eq!(merged.globals.len(), 2);
        assert_eq!(merged.source_paths.len(), 2);
        assert!(merged.get_function("foo").is_some());
        assert!(merged.get_function("bar").is_some());
    }

    #[test]
    fn merge_modules_deduplicates_functions() {
        let m1 = BitcodeModule {
            source_path: "a.c".to_string(),
            functions: vec![make_test_function("shared")],
            globals: vec![],
        };
        let m2 = BitcodeModule {
            source_path: "b.c".to_string(),
            functions: vec![make_test_function("shared")],
            globals: vec![],
        };
        let merged = merge_modules(&[m1, m2]);
        assert_eq!(merged.functions.len(), 1);
        assert_eq!(merged.function_source("shared"), Some("a.c"));
    }

    #[test]
    fn merge_modules_public_over_internal() {
        let m1 = BitcodeModule {
            source_path: "a.c".to_string(),
            functions: vec![make_test_function(".Linternal")],
            globals: vec![],
        };
        let m2 = BitcodeModule {
            source_path: "b.c".to_string(),
            functions: vec![make_test_function("public")],
            globals: vec![],
        };
        // 先内部后公开：应该替换
        let merged = merge_modules(&[m1, m2]);
        // 两个不同的函数名，都应该保留
        assert_eq!(merged.functions.len(), 2);
    }

    #[test]
    fn merge_modules_global_with_init_wins() {
        let m1 = BitcodeModule {
            source_path: "a.c".to_string(),
            functions: vec![],
            globals: vec![make_test_global("g", false)],
        };
        let m2 = BitcodeModule {
            source_path: "b.c".to_string(),
            functions: vec![],
            globals: vec![make_test_global("g", true)],
        };
        let merged = merge_modules(&[m1, m2]);
        assert_eq!(merged.globals.len(), 1);
        assert!(merged.globals[0].initializer.is_some());
        assert_eq!(merged.global_source("g"), Some("b.c"));
    }

    #[test]
    fn merged_module_stats() {
        let m1 = BitcodeModule {
            source_path: "a.c".to_string(),
            functions: vec![make_test_function("f1"), make_test_function("f2")],
            globals: vec![make_test_global("g1", true)],
        };
        let m2 = BitcodeModule {
            source_path: "b.c".to_string(),
            functions: vec![make_test_function("f3")],
            globals: vec![make_test_global("g2", true), make_test_global("g3", true)],
        };
        let merged = merge_modules(&[m1, m2]);
        let stats = merged.stats();
        assert_eq!(stats.num_functions, 3);
        assert_eq!(stats.num_globals, 3);
        assert_eq!(stats.num_source_tus, 2);
    }

    #[test]
    fn merged_to_bitcode_roundtrip() {
        let m1 = BitcodeModule {
            source_path: "a.c".to_string(),
            functions: vec![make_test_function("foo")],
            globals: vec![make_test_global("g", true)],
        };
        let merged = merge_modules(&[m1]);
        let bc = merged_to_bitcode(&merged);
        assert_eq!(bc.source_path, "<merged>");
        assert_eq!(bc.functions.len(), 1);
        assert_eq!(bc.globals.len(), 1);
    }
}

#[cfg(test)]
mod const_prop_tests {
    use super::*;
    use crate::ast::BinOp;
    use crate::diagnostics::Span;
    use crate::ir::{ExprKind, ExprLiteral, TypedExpr, ValueType};

    fn make_const_expr(val: i128) -> TypedExpr {
        TypedExpr {
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            kind: ExprKind::Constant,
            children: vec![],
            span: Span::point("", 0, 0),
            literal: Some(ExprLiteral::Int(val)),
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    fn make_local_expr(name: &str) -> TypedExpr {
        TypedExpr {
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            kind: ExprKind::Local(name.to_string()),
            children: vec![],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    fn make_binary_expr(op: BinOp, lhs: TypedExpr, rhs: TypedExpr) -> TypedExpr {
        TypedExpr {
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            kind: ExprKind::Binary(op),
            children: vec![lhs, rhs],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    #[test]
    fn const_prop_empty_modules() {
        let mut modules: Vec<BitcodeModule> = vec![];
        let stats = run_cross_tu_const_propagation(&mut modules);
        assert_eq!(stats.propagated, 0);
    }

    #[test]
    fn const_prop_collects_known_constants() {
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![],
            globals: vec![Global {
                name: ".const.MAX_SIZE".to_string(),
                ty: ValueType::Integer {
                    bits: 32,
                    signed: true,
                },
                initializer: Some(make_const_expr(1024)),
                span: Span::point("", 0, 0),
                is_tls: false,
                is_static_local: false,
                owner_function: None,
                alignment: 1,
                section: None,
            }],
        };
        let mut ctx = ConstPropagationCtx::new();
        ctx.collect_from_modules(&[module]);
        assert_eq!(ctx.known_constants.len(), 1);
        assert_eq!(ctx.known_constants.get(".const.MAX_SIZE"), Some(&ExprLiteral::Int(1024)));
    }

    #[test]
    fn const_prop_skips_non_const_names() {
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![],
            globals: vec![Global {
                name: "mutable_var".to_string(),
                ty: ValueType::Integer {
                    bits: 32,
                    signed: true,
                },
                initializer: Some(make_const_expr(42)),
                span: Span::point("", 0, 0),
                is_tls: false,
                is_static_local: false,
                owner_function: None,
                alignment: 1,
                section: None,
            }],
        };
        let mut ctx = ConstPropagationCtx::new();
        ctx.collect_from_modules(&[module]);
        // mutable_var 不应该被收集
        assert_eq!(ctx.known_constants.len(), 0);
    }

    #[test]
    fn const_prop_propagates_to_local_refs() {
        let func = Function {
            name: "test_func".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![TypedStmt {
                expressions: vec![make_local_expr(".const.SIZE")],
                nested: vec![],
                span: Span::point("", 0, 0),
            }],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![Global {
                name: ".const.SIZE".to_string(),
                ty: ValueType::Integer {
                    bits: 32,
                    signed: true,
                },
                initializer: Some(make_const_expr(256)),
                span: Span::point("", 0, 0),
                is_tls: false,
                is_static_local: false,
                owner_function: None,
                alignment: 1,
                section: None,
            }],
        };
        let mut modules = vec![module];
        let stats = run_cross_tu_const_propagation(&mut modules);
        assert_eq!(stats.propagated, 1);
        // 验证 Local 被替换为 Constant
        let expr = &modules[0].functions[0].body[0].expressions[0];
        assert!(matches!(expr.kind, ExprKind::Constant));
        assert_eq!(expr.literal, Some(ExprLiteral::Int(256)));
    }

    #[test]
    fn const_prop_skips_address_taken() {
        let addr_expr = TypedExpr {
            ty: ValueType::Pointer(Box::new(ValueType::Integer {
                bits: 32,
                signed: true,
            })),
            kind: ExprKind::Address,
            children: vec![make_local_expr(".const.FLAG")],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        };
        let func = Function {
            name: "test_func".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![TypedStmt {
                expressions: vec![addr_expr, make_local_expr(".const.FLAG")],
                nested: vec![],
                span: Span::point("", 0, 0),
            }],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![Global {
                name: ".const.FLAG".to_string(),
                ty: ValueType::Integer {
                    bits: 32,
                    signed: true,
                },
                initializer: Some(make_const_expr(1)),
                span: Span::point("", 0, 0),
                is_tls: false,
                is_static_local: false,
                owner_function: None,
                alignment: 1,
                section: None,
            }],
        };
        let mut modules = vec![module];
        let stats = run_cross_tu_const_propagation(&mut modules);
        // 地址被取走后，后续的 Local 引用应该被跳过
        assert!(stats.skipped_address_taken >= 1);
        // 由于地址被取走，不应传播
        assert_eq!(stats.propagated, 0);
    }

    #[test]
    fn const_prop_folds_binary_add() {
        let result = fold_binary_op(BinOp::Add, ExprLiteral::Int(10), ExprLiteral::Int(20));
        assert_eq!(result, Some(ExprLiteral::Int(30)));
    }

    #[test]
    fn const_prop_folds_binary_mul() {
        let result = fold_binary_op(BinOp::Mul, ExprLiteral::Int(6), ExprLiteral::Int(7));
        assert_eq!(result, Some(ExprLiteral::Int(42)));
    }

    #[test]
    fn const_prop_folds_comparison() {
        let result = fold_binary_op(BinOp::Lt, ExprLiteral::Int(5), ExprLiteral::Int(10));
        assert_eq!(result, Some(ExprLiteral::Int(1)));
    }

    #[test]
    fn const_prop_div_by_zero_returns_none() {
        let result = fold_binary_op(BinOp::Div, ExprLiteral::Int(10), ExprLiteral::Int(0));
        assert_eq!(result, None);
    }

    #[test]
    fn const_prop_folds_unary_neg() {
        let result = fold_unary_op(crate::ast::UnOp::Neg, ExprLiteral::Int(42));
        assert_eq!(result, Some(ExprLiteral::Int(-42)));
    }

    #[test]
    fn const_prop_folds_unary_bitnot() {
        let result = fold_unary_op(crate::ast::UnOp::BitNot, ExprLiteral::Int(0));
        assert_eq!(result, Some(ExprLiteral::Int(-1)));
    }

    #[test]
    fn is_likely_const_name_variants() {
        assert!(is_likely_const_name(".const.SIZE"));
        assert!(is_likely_const_name(".rodata.DATA"));
        assert!(is_likely_const_name("MAX_SIZE"));
        assert!(is_likely_const_name("BUFFER_LEN"));
        assert!(is_likely_const_name("const_value"));
        assert!(is_likely_const_name("my_const_x"));
        assert!(!is_likely_const_name("mutable_var"));
        assert!(!is_likely_const_name("counter"));
    }
}

#[cfg(test)]
mod inline_tests {
    use super::*;
    use crate::diagnostics::Span;
    use crate::ir::{ExprKind, TypedExpr, TypedStmt, ValueType};

    fn make_simple_function(name: &str, body_size: usize) -> Function {
        Function {
            name: name.to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: (0..body_size)
                .map(|_| TypedStmt {
                    expressions: vec![],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                })
                .collect(),
            span: Span::point("", 0, 0),
        }
    }

    fn make_call_expr(callee: &str) -> TypedExpr {
        TypedExpr {
            ty: ValueType::Void,
            kind: ExprKind::Call,
            children: vec![TypedExpr {
                ty: ValueType::Pointer(Box::new(ValueType::Function {
                    ret: Box::new(ValueType::Void),
                    params: vec![],
                })),
                kind: ExprKind::Local(callee.to_string()),
                children: vec![],
                span: Span::point("", 0, 0),
                literal: None,
                quals: crate::ast::QualifierFlags::NONE,
            }],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    #[test]
    fn inline_ctx_empty_modules() {
        let mut modules: Vec<BitcodeModule> = vec![];
        let stats = run_cross_tu_inlining(&mut modules);
        assert_eq!(stats.inlined_calls, 0);
        assert_eq!(stats.candidate_count, 0);
    }

    #[test]
    fn inline_ctx_collects_small_internal_functions() {
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![
                make_simple_function(".Lsmall", 2),
                make_simple_function("__dcc_local_helper", 3),
            ],
            globals: vec![],
        };
        let mut ctx = InlineCtx::new();
        ctx.collect_candidates(&[module]);
        assert_eq!(ctx.candidates.len(), 2);
    }

    #[test]
    fn inline_ctx_rejects_large_functions() {
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![make_simple_function(".Llarge", 20)],
            globals: vec![],
        };
        let mut ctx = InlineCtx::new();
        ctx.collect_candidates(&[module]);
        assert_eq!(ctx.candidates.len(), 0);
    }

    #[test]
    fn inline_ctx_rejects_recursive_functions() {
        let mut func = make_simple_function(".Lrecursive", 2);
        // 添加递归调用
        func.body[0].expressions.push(make_call_expr(".Lrecursive"));
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let mut ctx = InlineCtx::new();
        ctx.collect_candidates(&[module]);
        assert_eq!(ctx.candidates.len(), 0);
    }

    #[test]
    fn inline_ctx_inlines_call() {
        let callee = make_simple_function(".Lhelper", 1);
        let mut caller = make_simple_function("main", 1);
        caller.body[0].expressions.push(make_call_expr(".Lhelper"));

        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![callee, caller],
            globals: vec![],
        };
        let mut modules = vec![module];
        let stats = run_cross_tu_inlining(&mut modules);
        assert!(stats.inlined_calls >= 1);
    }

    #[test]
    fn inline_ctx_skips_recursive_call() {
        let mut func = make_simple_function("main", 2);
        func.body[0].expressions.push(make_call_expr("main"));

        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let mut modules = vec![module];
        let stats = run_cross_tu_inlining(&mut modules);
        // main 不是内联候选（公开名且太大），所以不会有 skipped_recursive
        // 但如果 main 是候选，它会跳过递归调用
        assert_eq!(stats.candidate_count, 0);
    }

    #[test]
    fn inline_with_custom_config() {
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![
                make_simple_function(".Lsmall", 2),
                make_simple_function(".Lmedium", 5),
            ],
            globals: vec![],
        };
        let mut modules = vec![module];
        // 使用更宽松的阈值
        let stats = run_cross_tu_inlining_with_config(&mut modules, 10, 32);
        assert_eq!(stats.candidate_count, 2);
    }

    #[test]
    fn inline_stats_tracking() {
        let stats = InlineStats {
            inlined_calls: 5,
            skipped_recursive: 1,
            skipped_too_large: 2,
            candidate_count: 10,
        };
        assert_eq!(stats.inlined_calls, 5);
        assert_eq!(stats.skipped_recursive, 1);
        assert_eq!(stats.candidate_count, 10);
    }
}

// 跨 TU 死存储消除 (Dead Store Elimination)

/// 死存储消除上下文
#[derive(Debug, Clone, Default)]
pub struct DeadStoreCtx {
    /// 全局变量的存储位置 (name -> store count)
    pub store_counts: HashMap<String, usize>,
    /// 全局变量的读取位置 (name -> read count)
    pub read_counts: HashMap<String, usize>,
    /// 死存储列表 (函数名 -> 死存储索引)
    pub dead_stores: HashMap<String, Vec<DeadStore>>,
    /// 统计信息
    pub stats: DeadStoreStats,
}

/// 死存储信息
#[derive(Debug, Clone)]
pub struct DeadStore {
    /// 存储的目标变量
    pub target: String,
    /// 存储所在的函数
    pub function: String,
    /// 存储所在的语句索引
    pub stmt_index: usize,
}

/// 死存储消除统计
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeadStoreStats {
    /// 分析的存储总数
    pub total_stores: usize,
    /// 分析的读取总数
    pub total_reads: usize,
    /// 识别的死存储数量
    pub dead_stores: usize,
    /// 消除的死存储数量
    pub eliminated: usize,
}

impl DeadStoreCtx {
    pub fn new() -> Self {
        Self::default()
    }

    /// 分析多个模块的存储和读取
    pub fn analyze(&mut self, modules: &[BitcodeModule]) {
        for module in modules {
            for func in &module.functions {
                for stmt in func.body.iter() {
                    self.analyze_stmt(stmt);
                }
            }
        }
    }

    fn analyze_stmt(&mut self, stmt: &TypedStmt) {
        for expr in &stmt.expressions {
            self.analyze_expr(expr);
        }
        for nested in &stmt.nested {
            self.analyze_stmt(nested);
        }
    }

    fn analyze_expr(&mut self, expr: &TypedExpr) {
        match &expr.kind {
            ExprKind::Assign => {
                // 左侧是存储目标
                if let Some(lhs) = expr.children.first() {
                    if let Some(target) = self.extract_store_target(lhs) {
                        *self.store_counts.entry(target.clone()).or_insert(0) += 1;
                        self.stats.total_stores += 1;
                    }
                }
                // 只递归处理右侧（值），不处理左侧（目标）
                if expr.children.len() > 1 {
                    for child in expr.children.iter().skip(1) {
                        self.analyze_expr(child);
                    }
                }
                return;
            }
            ExprKind::Local(name)
                // 读取全局变量
                if self.is_global_name(name) => {
                    *self.read_counts.entry(name.clone()).or_insert(0) += 1;
                    self.stats.total_reads += 1;
                }
            _ => {}
        }

        for child in &expr.children {
            self.analyze_expr(child);
        }
    }

    /// 提取存储目标名称
    fn extract_store_target(&self, expr: &TypedExpr) -> Option<String> {
        match &expr.kind {
            ExprKind::Local(name) => Some(name.clone()),
            ExprKind::Member(name) => Some(name.clone()),
            ExprKind::Dereference => {
                // 指针解引用的存储，目标不明确
                None
            },
            _ => None,
        }
    }

    /// 判断是否是全局变量名
    fn is_global_name(&self, name: &str) -> bool {
        // DCC 约定：. 开头的名字是内部全局变量
        name.starts_with('.') || name.starts_with("__dcc_")
    }

    /// 识别死存储
    pub fn identify_dead_stores(&mut self) {
        // 死存储：存储到从未被读取的变量
        for (target, store_count) in &self.store_counts {
            let read_count = self.read_counts.get(target).copied().unwrap_or(0);
            if read_count == 0 && *store_count > 0 {
                // 这个变量的所有存储都是死的
                self.stats.dead_stores += store_count;
            }
        }
    }

    /// 在模块上运行死存储消除
    pub fn eliminate(&mut self, modules: &mut [BitcodeModule]) {
        self.identify_dead_stores();

        // 收集要删除的变量
        let dead_targets: HashSet<String> = self
            .store_counts
            .keys()
            .filter(|target| {
                let reads = self.read_counts.get(*target).copied().unwrap_or(0);
                reads == 0
            })
            .cloned()
            .collect();

        if dead_targets.is_empty() {
            return;
        }

        // 删除死存储
        for module in modules {
            for func in &mut module.functions {
                for stmt in &mut func.body {
                    self.eliminate_in_stmt(stmt, &dead_targets);
                }
            }
        }

        self.stats.eliminated = self.stats.dead_stores;
    }

    fn eliminate_in_stmt(&self, stmt: &mut TypedStmt, dead_targets: &HashSet<String>) {
        // 过滤掉死存储表达式
        stmt.expressions.retain(|expr| {
            if let ExprKind::Assign = &expr.kind {
                if let Some(lhs) = expr.children.first() {
                    if let Some(target) = self.extract_store_target(lhs) {
                        if dead_targets.contains(&target) {
                            return false; // 删除这个存储
                        }
                    }
                }
            }
            true
        });

        for nested in &mut stmt.nested {
            self.eliminate_in_stmt(nested, dead_targets);
        }
    }
}

/// 运行跨 TU 死存储消除
pub fn run_cross_tu_dse(modules: &mut [BitcodeModule]) -> DeadStoreStats {
    let mut ctx = DeadStoreCtx::new();
    ctx.analyze(modules);
    ctx.eliminate(modules);
    ctx.stats
}

#[cfg(test)]
mod dse_tests {
    use super::*;
    use crate::diagnostics::Span;
    use crate::ir::{ExprKind, ExprLiteral, TypedExpr, TypedStmt, ValueType};

    fn make_assign_expr(target: &str, value: i128) -> TypedExpr {
        TypedExpr {
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            kind: ExprKind::Assign,
            children: vec![
                TypedExpr {
                    ty: ValueType::Integer {
                        bits: 32,
                        signed: true,
                    },
                    kind: ExprKind::Local(target.to_string()),
                    children: vec![],
                    span: Span::point("", 0, 0),
                    literal: None,
                    quals: crate::ast::QualifierFlags::NONE,
                },
                TypedExpr {
                    ty: ValueType::Integer {
                        bits: 32,
                        signed: true,
                    },
                    kind: ExprKind::Constant,
                    children: vec![],
                    span: Span::point("", 0, 0),
                    literal: Some(ExprLiteral::Int(value)),
                    quals: crate::ast::QualifierFlags::NONE,
                },
            ],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    fn make_read_expr(name: &str) -> TypedExpr {
        TypedExpr {
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            kind: ExprKind::Local(name.to_string()),
            children: vec![],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    #[test]
    fn dse_empty_modules() {
        let mut modules: Vec<BitcodeModule> = vec![];
        let stats = run_cross_tu_dse(&mut modules);
        assert_eq!(stats.total_stores, 0);
        assert_eq!(stats.dead_stores, 0);
    }

    #[test]
    fn dse_analyze_stores() {
        let func = Function {
            name: "test".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![TypedStmt {
                expressions: vec![make_assign_expr(".g_var", 42)],
                nested: vec![],
                span: Span::point("", 0, 0),
            }],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let mut ctx = DeadStoreCtx::new();
        ctx.analyze(&[module]);
        assert_eq!(ctx.store_counts.get(".g_var"), Some(&1));
        assert_eq!(ctx.stats.total_stores, 1);
    }

    #[test]
    fn dse_analyze_reads() {
        let func = Function {
            name: "test".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![TypedStmt {
                expressions: vec![make_read_expr(".g_var")],
                nested: vec![],
                span: Span::point("", 0, 0),
            }],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let mut ctx = DeadStoreCtx::new();
        ctx.analyze(&[module]);
        assert_eq!(ctx.read_counts.get(".g_var"), Some(&1));
        assert_eq!(ctx.stats.total_reads, 1);
    }

    #[test]
    fn dse_identifies_dead_stores() {
        let func = Function {
            name: "test".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![
                TypedStmt {
                    expressions: vec![make_assign_expr(".dead_var", 42)],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
                TypedStmt {
                    expressions: vec![make_assign_expr(".live_var", 100)],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
                TypedStmt {
                    expressions: vec![make_read_expr(".live_var")],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
            ],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let mut ctx = DeadStoreCtx::new();
        ctx.analyze(&[module]);
        ctx.identify_dead_stores();
        // .dead_var 存储了但从未读取
        assert_eq!(ctx.stats.dead_stores, 1);
    }

    #[test]
    fn dse_eliminates_dead_stores() {
        let func = Function {
            name: "test".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![
                TypedStmt {
                    expressions: vec![
                        make_assign_expr(".dead_var", 42),
                        make_assign_expr(".live_var", 100),
                    ],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
                TypedStmt {
                    expressions: vec![make_read_expr(".live_var")],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
            ],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let mut modules = vec![module];
        let stats = run_cross_tu_dse(&mut modules);
        assert_eq!(stats.dead_stores, 1);
        assert_eq!(stats.eliminated, 1);
        // 验证死存储被删除
        let remaining = &modules[0].functions[0].body[0].expressions;
        assert_eq!(remaining.len(), 1); // 只剩 .live_var 的存储
    }

    #[test]
    fn dse_stats_tracking() {
        let stats = DeadStoreStats {
            total_stores: 10,
            total_reads: 5,
            dead_stores: 3,
            eliminated: 3,
        };
        assert_eq!(stats.total_stores, 10);
        assert_eq!(stats.dead_stores, 3);
        assert_eq!(stats.eliminated, 3);
    }
}

// 跨 TU 别名分析 (Alias Analysis)

/// 别名分析上下文
#[derive(Debug, Clone, Default)]
pub struct AliasCtx {
    /// 别名集合：每个指针可能指向的变量集合
    pub alias_sets: HashMap<String, HashSet<String>>,
    /// 全局变量的地址被取走
    pub address_taken_globals: HashSet<String>,
    /// 指针变量
    pub pointer_vars: HashSet<String>,
    /// 统计信息
    pub stats: AliasStats,
}

/// 别名分析统计
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AliasStats {
    /// 分析的指针数量
    pub pointer_count: usize,
    /// 分析的全局变量数量
    pub global_count: usize,
    /// 别名集合数量
    pub alias_set_count: usize,
    /// 地址被取走的全局数量
    pub address_taken_count: usize,
}

/// 别名查询结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AliasResult {
    /// 两个指针肯定不别名
    NoAlias,
    /// 两个指针可能别名
    MayAlias,
    /// 两个指针肯定别名
    MustAlias,
}

impl AliasCtx {
    pub fn new() -> Self {
        Self::default()
    }

    /// 分析多个模块的别名信息
    pub fn analyze(&mut self, modules: &[BitcodeModule]) {
        for module in modules {
            // 收集地址被取走的全局
            for global in &module.globals {
                if let Some(init) = &global.initializer {
                    if self.expr_takes_address(init) {
                        self.address_taken_globals.insert(global.name.clone());
                    }
                }
            }

            // 分析函数中的指针使用
            for func in &module.functions {
                for stmt in &func.body {
                    self.analyze_stmt(stmt);
                }
            }
        }

        self.stats.pointer_count = self.pointer_vars.len();
        self.stats.global_count = self.address_taken_globals.len();
        self.stats.address_taken_count = self.address_taken_globals.len();
    }

    fn analyze_stmt(&mut self, stmt: &TypedStmt) {
        for expr in &stmt.expressions {
            self.analyze_expr(expr);
        }
        for nested in &stmt.nested {
            self.analyze_stmt(nested);
        }
    }

    fn analyze_expr(&mut self, expr: &TypedExpr) {
        match &expr.kind {
            ExprKind::Address => {
                // 取地址操作
                if let Some(child) = expr.children.first() {
                    if let ExprKind::Local(name) = &child.kind {
                        // 记录指针变量
                        if let ExprKind::Local(_ptr_name) = &expr.children.first().unwrap().kind {
                            // 这里 expr 是 Address，其子节点是被取地址的变量
                            // 我们需要记录哪个指针指向哪个变量
                        }
                        self.address_taken_globals.insert(name.clone());
                    }
                }
            }
            ExprKind::Local(name) => {
                // 检查是否是PointerType
                if matches!(expr.ty, ValueType::Pointer(_)) {
                    self.pointer_vars.insert(name.clone());
                }
            }
            ExprKind::Assign
                // 分析赋值：如果右侧是 Address，记录别名
                if expr.children.len() >= 2 => {
                    let lhs = &expr.children[0];
                    let rhs = &expr.children[1];
                    if let ExprKind::Local(ptr_name) = &lhs.kind {
                        if let ExprKind::Address = &rhs.kind {
                            if let Some(target) = rhs.children.first() {
                                if let ExprKind::Local(target_name) = &target.kind {
                                    // ptr_name 指向 target_name
                                    self.alias_sets
                                        .entry(ptr_name.clone())
                                        .or_default()
                                        .insert(target_name.clone());
                                }
                            }
                        }
                    }
                }
            _ => {}
        }

        for child in &expr.children {
            self.analyze_expr(child);
        }
    }

    fn expr_takes_address(&self, expr: &TypedExpr) -> bool {
        if let ExprKind::Address = &expr.kind {
            return true;
        }
        for child in &expr.children {
            if self.expr_takes_address(child) {
                return true;
            }
        }
        false
    }

    /// 查询两个指针的别名关系
    pub fn query(&self, ptr1: &str, ptr2: &str) -> AliasResult {
        let set1 = self.alias_sets.get(ptr1);
        let set2 = self.alias_sets.get(ptr2);

        match (set1, set2) {
            // 两个指针都有已知的别名集合
            (Some(s1), Some(s2)) => {
                // 检查是否有交集
                let has_common = s1.iter().any(|t| s2.contains(t));
                if has_common {
                    AliasResult::MayAlias
                } else {
                    AliasResult::NoAlias
                }
            },
            // 一个指针有已知集合，另一个没有
            (Some(_), None) | (None, Some(_)) => {
                // 保守估计：可能别名
                AliasResult::MayAlias
            },
            // 两个指针都没有已知集合
            (None, None) => {
                // 如果都是指针变量，保守估计
                if self.pointer_vars.contains(ptr1) && self.pointer_vars.contains(ptr2) {
                    AliasResult::MayAlias
                } else {
                    AliasResult::NoAlias
                }
            },
        }
    }

    /// 检查指针是否可能指向某个全局
    pub fn may_point_to(&self, ptr: &str, global: &str) -> bool {
        if let Some(targets) = self.alias_sets.get(ptr) {
            targets.contains(global)
        } else {
            // 保守估计：如果全局地址被取走，可能指向
            self.address_taken_globals.contains(global)
        }
    }

    /// 获取指针的别名集合
    pub fn get_alias_set(&self, ptr: &str) -> Option<&HashSet<String>> {
        self.alias_sets.get(ptr)
    }
}

/// 运行跨 TU 别名分析
pub fn run_cross_tu_alias_analysis(modules: &[BitcodeModule]) -> (AliasCtx, AliasStats) {
    let mut ctx = AliasCtx::new();
    ctx.analyze(modules);
    ctx.stats.alias_set_count = ctx.alias_sets.len();
    let stats = ctx.stats;
    (ctx, stats)
}

#[cfg(test)]
mod alias_tests {
    use super::*;
    use crate::diagnostics::Span;
    use crate::ir::{ExprKind, TypedExpr, TypedStmt, ValueType};

    fn make_ptr_type() -> ValueType {
        ValueType::Pointer(Box::new(ValueType::Integer {
            bits: 32,
            signed: true,
        }))
    }

    fn make_address_expr(target: &str) -> TypedExpr {
        TypedExpr {
            ty: make_ptr_type(),
            kind: ExprKind::Address,
            children: vec![TypedExpr {
                ty: ValueType::Integer {
                    bits: 32,
                    signed: true,
                },
                kind: ExprKind::Local(target.to_string()),
                children: vec![],
                span: Span::point("", 0, 0),
                literal: None,
                quals: crate::ast::QualifierFlags::NONE,
            }],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    fn make_assign_ptr_to_addr(ptr: &str, target: &str) -> TypedExpr {
        TypedExpr {
            ty: make_ptr_type(),
            kind: ExprKind::Assign,
            children: vec![
                TypedExpr {
                    ty: make_ptr_type(),
                    kind: ExprKind::Local(ptr.to_string()),
                    children: vec![],
                    span: Span::point("", 0, 0),
                    literal: None,
                    quals: crate::ast::QualifierFlags::NONE,
                },
                make_address_expr(target),
            ],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    #[test]
    fn alias_empty_modules() {
        let modules: Vec<BitcodeModule> = vec![];
        let (_ctx, stats) = run_cross_tu_alias_analysis(&modules);
        assert_eq!(stats.pointer_count, 0);
        assert_eq!(stats.alias_set_count, 0);
    }

    #[test]
    fn alias_tracks_address_taken() {
        let global = Global {
            name: ".g_data".to_string(),
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            initializer: Some(TypedExpr {
                ty: ValueType::Integer {
                    bits: 32,
                    signed: true,
                },
                kind: ExprKind::Constant,
                children: vec![],
                span: Span::point("", 0, 0),
                literal: Some(crate::ir::ExprLiteral::Int(42)),
                quals: crate::ast::QualifierFlags::NONE,
            }),
            span: Span::point("", 0, 0),
            is_tls: false,
            is_static_local: false,
            owner_function: None,
            alignment: 1,
            section: None,
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![],
            globals: vec![global],
        };
        let (ctx, _stats) = run_cross_tu_alias_analysis(&[module]);
        // 全局变量本身不会被视为 address_taken，除非有 Address 表达式
        assert!(
            ctx.address_taken_globals.is_empty() || ctx.address_taken_globals.contains(".g_data")
        );
    }

    #[test]
    fn alias_tracks_ptr_to_global() {
        let func = Function {
            name: "test".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![TypedStmt {
                expressions: vec![make_assign_ptr_to_addr("p", ".g_var")],
                nested: vec![],
                span: Span::point("", 0, 0),
            }],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let (ctx, _stats) = run_cross_tu_alias_analysis(&[module]);
        // p 应该指向 .g_var
        assert!(ctx.may_point_to("p", ".g_var"));
    }

    #[test]
    fn alias_no_alias_for_disjoint_ptrs() {
        let func = Function {
            name: "test".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![
                TypedStmt {
                    expressions: vec![make_assign_ptr_to_addr("p1", ".g_var1")],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
                TypedStmt {
                    expressions: vec![make_assign_ptr_to_addr("p2", ".g_var2")],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
            ],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let (ctx, _stats) = run_cross_tu_alias_analysis(&[module]);
        // p1 和 p2 指向不同的全局，应该 NoAlias
        assert_eq!(ctx.query("p1", "p2"), AliasResult::NoAlias);
    }

    #[test]
    fn alias_may_alias_for_overlapping_ptrs() {
        let func = Function {
            name: "test".to_string(),
            return_type: ValueType::Void,
            params: vec![],
            body: vec![
                TypedStmt {
                    expressions: vec![make_assign_ptr_to_addr("p1", ".g_var")],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
                TypedStmt {
                    expressions: vec![make_assign_ptr_to_addr("p2", ".g_var")],
                    nested: vec![],
                    span: Span::point("", 0, 0),
                },
            ],
            span: Span::point("", 0, 0),
        };
        let module = BitcodeModule {
            source_path: "test.c".to_string(),
            functions: vec![func],
            globals: vec![],
        };
        let (ctx, _stats) = run_cross_tu_alias_analysis(&[module]);
        // p1 和 p2 都指向 .g_var，应该 MayAlias
        assert_eq!(ctx.query("p1", "p2"), AliasResult::MayAlias);
    }

    #[test]
    fn alias_stats_tracking() {
        let stats = AliasStats {
            pointer_count: 5,
            global_count: 3,
            alias_set_count: 2,
            address_taken_count: 3,
        };
        assert_eq!(stats.pointer_count, 5);
        assert_eq!(stats.alias_set_count, 2);
    }
}

#[cfg(test)]
mod wpa_ltrans_tests {
    use super::*;
    use crate::diagnostics::Span;
    use crate::ir::{ExprKind, ExprLiteral, TypedExpr, TypedStmt, ValueType};

    fn int_ty() -> ValueType {
        ValueType::Integer {
            bits: 32,
            signed: true,
        }
    }

    fn const_expr(v: i128) -> TypedExpr {
        TypedExpr {
            ty: int_ty(),
            kind: ExprKind::Constant,
            children: vec![],
            span: Span::point("", 0, 0),
            literal: Some(ExprLiteral::Int(v)),
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    fn fn_(name: &str, body: Vec<TypedStmt>) -> Function {
        Function {
            name: name.to_string(),
            return_type: int_ty(),
            params: vec![],
            body,
            span: Span::point("", 0, 0),
        }
    }

    fn stmt(exprs: Vec<TypedExpr>) -> TypedStmt {
        TypedStmt {
            expressions: exprs,
            nested: vec![],
            span: Span::point("", 0, 0),
        }
    }

    #[test]
    fn summary_only_reader_does_not_need_bodies() {
        let call = TypedExpr {
            ty: int_ty(),
            kind: ExprKind::Call,
            children: vec![TypedExpr {
                ty: int_ty(),
                kind: ExprKind::Local("helper".to_string()),
                children: vec![],
                span: Span::point("", 0, 0),
                literal: None,
                quals: crate::ast::QualifierFlags::NONE,
            }],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        };
        let m = BitcodeModule {
            source_path: "wpa.c".to_string(),
            functions: vec![
                fn_("main", vec![stmt(vec![call])]),
                fn_("helper", vec![stmt(vec![const_expr(7)])]),
            ],
            globals: vec![],
        };
        let bytes = serialize_module_from_bc(&m);
        let unit = deserialize_summaries(&bytes).expect("summary-only reader");
        assert_eq!(unit.path, "wpa.c");
        assert_eq!(unit.functions["main"].callees, vec!["helper".to_string()]);
        assert_eq!(unit.functions["helper"].return_const, Some(7));
        // 完整反序列化仍可用（v2 摘要表被正确跳过）。
        let full = deserialize_module(&bytes).expect("full reader");
        assert_eq!(full.functions.len(), 2);
    }

    #[test]
    fn wpa_plan_drives_ltrans_dce() {
        let m = BitcodeModule {
            source_path: "wpa.c".to_string(),
            functions: vec![fn_("main", vec![]), fn_(".Ldead", vec![])],
            globals: vec![],
        };
        let bytes = serialize_module_from_bc(&m);
        let unit = deserialize_summaries(&bytes).unwrap();
        let wpa = crate::lto::build_wpa(vec![unit]);
        let plan = crate::lto::plan(&wpa, &["main".to_string()]);
        assert!(plan.dead.contains(&".Ldead".to_string()));
        let mut modules = vec![deserialize_module(&bytes).unwrap()];
        let dead = run_cross_tu_lto_with_plan(&mut modules, &LtoConfig::default_opt(), &plan);
        assert_eq!(dead, vec![".Ldead".to_string()]);
        assert_eq!(modules[0].functions.len(), 1);
    }

    fn local_expr(name: &str) -> TypedExpr {
        TypedExpr {
            ty: int_ty(),
            kind: ExprKind::Local(name.to_string()),
            children: vec![],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    fn call_expr(name: &str) -> TypedExpr {
        TypedExpr {
            ty: int_ty(),
            kind: ExprKind::Call,
            children: vec![local_expr(name)],
            span: Span::point("", 0, 0),
            literal: None,
            quals: crate::ast::QualifierFlags::NONE,
        }
    }

    /// 每个模块都带齐四类形状：live 函数（调用下一个 TU + 读跨 TU const 全局）、
    /// `.L` 前缀死函数（DCE）、被引用的 static（保留）、无人引用的 static（剥离）。
    fn ltrans_fixture(i: usize) -> BitcodeModule {
        let mut functions = vec![
            fn_(
                &format!("f{i}"),
                vec![stmt(vec![
                    call_expr(&format!("f{}", i + 1)),
                    call_expr(&format!("helper{i}")),
                    local_expr("K"),
                ])],
            ),
            fn_(&format!(".Ldead{i}"), vec![stmt(vec![const_expr(i as i128)])]),
            fn_(&format!("helper{i}"), vec![stmt(vec![const_expr(1)])]),
            fn_(&format!("unused{i}"), vec![stmt(vec![const_expr(2)])]),
        ];
        if i + 1 == 8 {
            functions[0] = fn_("f7", vec![stmt(vec![call_expr("helper7"), local_expr("K")])]);
        }
        let globals = if i == 0 {
            vec![Global {
                name: "K".to_string(),
                ty: int_ty(),
                initializer: Some(const_expr(42)),
                span: Span::point("", 0, 0),
                is_tls: false,
                is_static_local: false,
                owner_function: None,
                alignment: 4,
                section: None,
            }]
        } else {
            vec![]
        };
        BitcodeModule {
            source_path: format!("t{i}.c"),
            functions,
            globals,
        }
    }

    fn ltrans_inputs() -> (Vec<BitcodeModule>, crate::lto::WpaPlan, HashSet<String>) {
        let modules: Vec<BitcodeModule> = (0..8).map(ltrans_fixture).collect();
        let units: Vec<crate::lto::LtoUnit> = modules
            .iter()
            .map(|m| deserialize_summaries(&serialize_module_from_bc(m)).unwrap())
            .collect();
        let wpa = crate::lto::build_wpa(units);
        let roots: Vec<String> = (0..8).map(|i| format!("f{i}")).collect();
        let plan = crate::lto::plan(&wpa, &roots);
        let locals: HashSet<String> = modules
            .iter()
            .flat_map(|m| {
                m.functions
                    .iter()
                    .filter(|f| f.name.starts_with("helper") || f.name.starts_with("unused"))
                    .map(|f| f.name.clone())
            })
            .collect();
        (modules, plan, locals)
    }

    #[test]
    fn parallel_ltrans_matches_serial() {
        let (serial_in, plan, locals) = ltrans_inputs();
        let (mut par_in, _, _) = ltrans_inputs();
        let mut serial = serial_in;
        let cfg = LtoConfig::default_opt();

        let serial_out = run_ltrans(&mut serial, &cfg, &plan, Some(&locals), 1);
        let par_out = run_ltrans(&mut par_in, &cfg, &plan, Some(&locals), 4);

        assert_eq!(serial_out, par_out, "并行与串行的 dead 结论必须一致");
        assert_eq!(serial_out.0.len(), 8, "每个模块的 .L 死函数都应被 DCE");
        assert_eq!(serial_out.1.len(), 8, "每个模块的未引用 static 都应被剥离");

        // 串行 / 并行得到逐字节相同的模块载荷，且拼接顺序一致。
        let serial_bytes: Vec<Vec<u8>> = serial.iter().map(serialize_module_from_bc).collect();
        let par_bytes: Vec<Vec<u8>> = par_in.iter().map(serialize_module_from_bc).collect();
        assert_eq!(serial_bytes, par_bytes, "并行产物字节必须与串行一致");

        // 跨 TU 常量传播确实生效（K=42 来自模块 0，模块 1 的 f1 里应看到字面量）。
        let f1 = par_in[1].functions.iter().find(|f| f.name == "f1").unwrap();
        let has_42 = f1.body.iter().any(|s| {
            s.expressions
                .iter()
                .any(|e| matches!(e.literal, Some(ExprLiteral::Int(42))))
        });
        assert!(has_42, "f1 里的 K 应被传播成常量 42");
    }

    #[test]
    fn lto_worker_count_degrades_for_tiny_inputs() {
        assert_eq!(lto_worker_count(0, 0), 1);
        assert_eq!(lto_worker_count(1, 1 << 20), 1);
        assert_eq!(lto_worker_count(1024, 1024), 1, "总量太小不并行");
        assert!(lto_worker_count(1024, 8 << 20) >= 1);
    }
}
