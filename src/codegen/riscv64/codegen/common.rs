// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::{ArraySize, Decl, Field, FuncDecl, Program, Type};
use crate::ir::ValueType;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) fn find_func<'a>(prog: &'a Program, name: &str) -> Option<&'a FuncDecl> {
    prog.decls.iter().find_map(|d| match d {
        Decl::Func(f) if f.name.name == name => Some(f.as_ref()),
        _ => None,
    })
}

/// 文件作用域 `static` 变量判定 (与 find_func 对函数做同样的事)。
pub(crate) fn var_is_static(prog: &Program, name: &str) -> bool {
    prog.decls.iter().any(|d| match d {
        Decl::Var(v) => v.name.name == name && v.is_static,
        _ => false,
    })
}

/// 文件作用域 `extern` 声明判定（`extern int g;` 不是定义，不能落数据节，
/// 否则与真正定义它的 TU 撞名）。
pub(crate) fn var_is_extern(prog: &Program, name: &str) -> bool {
    prog.decls.iter().any(|d| match d {
        Decl::Var(v) => v.name.name == name && v.is_extern,
        _ => false,
    })
}

/// 递归判定一条 IR 表达式子树里是否含有调用 (Call)。
pub(crate) fn expr_has_call(e: &crate::ir::TypedExpr) -> bool {
    if e.kind == crate::ir::ExprKind::Call {
        return true;
    }
    e.children.iter().any(expr_has_call)
}

/// 递归判定一条 IR 语句子树里是否含有调用。
pub(crate) fn stmt_has_call(s: &crate::ir::TypedStmt) -> bool {
    s.expressions.iter().any(expr_has_call) || s.nested.iter().any(stmt_has_call)
}

/// 语句内单次调用的最大实参个数（用于预留出参溢出区）。
pub(crate) fn max_call_argc(s: &crate::ir::TypedStmt) -> usize {
    let here = s
        .expressions
        .iter()
        .map(expr_max_call_argc)
        .max()
        .unwrap_or(0);
    let inner = s.nested.iter().map(max_call_argc).max().unwrap_or(0);
    here.max(inner)
}

fn expr_max_call_argc(e: &crate::ir::TypedExpr) -> usize {
    let mut n = 0;
    if matches!(e.kind, crate::ir::ExprKind::Call) {
        // children[0] 是 callee，其余是实参
        n = e.children.len().saturating_sub(1);
    }
    for c in &e.children {
        n = n.max(expr_max_call_argc(c));
    }
    n
}

/// RISC-V HFA 分类 (同构浮点聚合)
/// RV64 约定: 最多 4 个 float/double 字段, 同类型
pub(crate) fn classify_rv_hfa(
    ty: &ValueType,
    fields: &HashMap<String, (Arc<Vec<Field>>, bool)>,
) -> Option<HfaInfo> {
    let ValueType::Aggregate {
        name,
        size,
        is_union: false,
    } = ty
    else {
        return None;
    };
    if *size == 0 || *size > 64 {
        return None;
    }
    let (flds, is_union) = fields.get(name)?;
    if *is_union || flds.is_empty() || flds.len() > 4 {
        return None;
    }
    if let Some(h) = hfa_from_single_array(flds, *size) {
        return Some(h);
    }
    let first_bits = match &flds[0].ty {
        Type::Float => 32u16,
        Type::Double => 64u16,
        _ => return None,
    };
    for f in flds.iter() {
        match (&f.ty, first_bits) {
            (Type::Float, 32) | (Type::Double, 64) => {},
            _ => return None,
        }
    }
    let mut offsets = [0i32; 4];
    for (i, f) in flds.iter().enumerate() {
        if f.bit_width.is_some() {
            return None;
        }
        offsets[i] = f.offset as i32;
    }
    Some(HfaInfo {
        elem_bits: first_bits,
        count: flds.len() as u8,
        total_size: *size,
        offsets,
    })
}

/// `struct { float v[4]; }` 这类"只有一个同构浮点数组字段"的聚合也是 HFA
/// （gcc 实测：`struct A4 {float v[4];}` 走 a0/a1 打包，等同 4 个 float 字段）。
fn hfa_from_single_array(flds: &[Field], size: usize) -> Option<HfaInfo> {
    if flds.len() != 1 {
        return None;
    }
    let Type::Array(elem, ArraySize::Const(n)) = &flds[0].ty else {
        return None;
    };
    if *n == 0 || *n > 4 {
        return None;
    }
    let bits = match &elem.base {
        Type::Float => 32u16,
        Type::Double => 64u16,
        _ => return None,
    };
    let esz = (bits as usize) / 8;
    let mut offsets = [0i32; 4];
    for (k, o) in offsets.iter_mut().enumerate().take(*n) {
        *o = (flds[0].offset + k * esz) as i32;
    }
    Some(HfaInfo {
        elem_bits: bits,
        count: *n as u8,
        total_size: size,
        offsets,
    })
}

/// HFA 实参最终落在哪里。
///
/// 这是**实测 gcc 得出**的 psABI 细则（不是"能塞 fa 就塞 fa"）：
/// | 聚合 | gcc 位置 |
/// |---|---|
/// | `struct{float a;}`           | fa0                        |
/// | `struct{float a,b;}`         | fa0,fa1                    |
/// | `struct{float a,b,c;}`       | **a0,a1（整数，两 float 打包）** |
/// | `struct{float a,b,c,d;}`     | **a0,a1**                  |
/// | `struct{double a;}`          | fa0                        |
/// | `struct{double a,b;}`        | fa0,fa1                    |
/// | `struct{double a,b,c,d;}`    | 按引用（指针进 a0/栈槽）    |
///
/// 即: 只有**恰好 1~2 个字段**的 HFA 走 fa；3/4 个字段但总大小 ≤ 2*XLEN
/// 走整数寄存器（8 字节一块，两 float 打包一块）；大小 > 2*XLEN 走按引用。
/// fa 不够时先退到整数寄存器，整数寄存器也不够才把**对象本体**放进栈上
/// 实参区（不是放指针）—— 见 `probe4/probe5` 的 gcc 汇编。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum HfaPass {
    /// 逐字段进 fa[fp_idx + k]
    Fp { count: u8 },
    /// 按 8 字节块进 a[int_idx + k]（末块可能只有 4 字节）
    Gp { chunks: u8 },
    /// 对象本体拷进调用方栈上实参区（字节数已按 8 对齐）
    Stack { bytes: usize },
    /// 按引用（dcc 内部聚合传参约定）
    ByRef,
}

/// **非 HFA** 聚合的放置规则（同样按 gcc 实测）：
/// - `size <= 2*XLEN` → 整数寄存器，8 字节一块（两 `float` 打包一块）；
///   整数寄存器不够则把**对象本体**放进栈上实参区；
/// - `size > 2*XLEN` → 按引用（指针进整数寄存器 / 栈槽）。
///
/// 实测：`struct{int a,b,c;}`(12B) → `a0,a1`；`struct{char c; int x;}`(8B) → `a0`；
/// `struct{int v[5];}`(20B) → 指针；8 个整数寄存器占满后再传 12B 结构体 →
/// 对象拷到 `0(sp),8(sp)`（不是指针）。
pub(crate) fn agg_pass_plan(size: usize, int_idx: usize) -> HfaPass {
    if size <= 16 {
        let chunks = size.div_ceil(8) as u8;
        if int_idx + chunks as usize <= 8 {
            return HfaPass::Gp { chunks };
        }
        return HfaPass::Stack {
            bytes: (size + 7) & !7,
        };
    }
    HfaPass::ByRef
}

pub(crate) fn hfa_pass_plan(h: &HfaInfo, fp_idx: usize, int_idx: usize) -> HfaPass {
    if h.count <= 2 && fp_idx + h.count as usize <= 8 {
        return HfaPass::Fp { count: h.count };
    }
    if h.total_size <= 16 {
        let chunks = h.total_size.div_ceil(8) as u8;
        if int_idx + chunks as usize <= 8 {
            return HfaPass::Gp { chunks };
        }
        return HfaPass::Stack {
            bytes: (h.total_size + 7) & !7,
        };
    }
    HfaPass::ByRef
}

/// RISC-V HFA 描述
#[derive(Clone, Copy, Debug)]
pub(crate) struct HfaInfo {
    pub(crate) elem_bits: u16,
    pub(crate) count: u8,
    pub(crate) total_size: usize,
    /// 各字段相对聚合起始的字节偏移（HFA 无填充时就是 k*elem_size，
    /// 但这里取 AST 的真实 offset，兼容 `__attribute__((packed))` 等）。
    pub(crate) offsets: [i32; 4],
}

/// 按 **AST 类型**分类 HFA（callee 侧只有 `Type`，没有 `ValueType`）。
///
/// 与 [`classify_rv_hfa`] 必须给出同一结论，否则 caller/callee 的 ABI 不一致。
pub(crate) fn classify_hfa_type(
    ty: &Type,
    fields: &HashMap<String, (Arc<Vec<Field>>, bool)>,
) -> Option<HfaInfo> {
    let Type::Struct(name, ..) = ty else {
        return None;
    };
    let size = ty.size();
    if size == 0 || size > 64 {
        return None;
    }
    let (flds, is_union) = fields.get(name.as_str())?;
    if *is_union || flds.is_empty() || flds.len() > 4 {
        return None;
    }
    if let Some(h) = hfa_from_single_array(flds, size) {
        return Some(h);
    }
    let elem_bits = match flds[0].ty {
        Type::Float => 32u16,
        Type::Double => 64u16,
        _ => return None,
    };
    let mut offsets = [0i32; 4];
    for (i, f) in flds.iter().enumerate() {
        let ok = matches!((&f.ty, elem_bits), (Type::Float, 32) | (Type::Double, 64));
        if !ok || f.bit_width.is_some() {
            return None;
        }
        offsets[i] = f.offset as i32;
    }
    Some(HfaInfo {
        elem_bits,
        count: flds.len() as u8,
        total_size: size,
        offsets,
    })
}

pub(crate) fn trunc_i32(v: i128) -> u32 {
    (v as i32) as u32
}

pub(crate) fn is_float_ty(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Float { .. } | ValueType::Float128)
}

pub(crate) fn is_vector_ty(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Vector(_, _))
}

pub(crate) fn is_complex_ty(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Complex(_))
}

// 聚合类型判定 (struct/union/array of known size)
pub(crate) fn is_aggregate(ty: &ValueType) -> bool {
    matches!(
        ty,
        ValueType::Aggregate { .. } | ValueType::Array(_, Some(_)) | ValueType::Complex(_)
    )
}

// 聚合类型字节数 (非聚合返回 None)
pub(crate) fn aggregate_size(ty: &ValueType) -> Option<usize> {
    match ty {
        ValueType::Aggregate { size, .. } => Some(*size),
        ValueType::Array(inner, Some(n)) => Some(value_type_size(inner) * n),
        ValueType::Complex(inner) => Some(value_type_size(inner) * 2),
        _ => None,
    }
}

/// 类型的自然对齐（用于聚合初始化时的成员偏移）。
pub(crate) fn value_type_align(ty: &ValueType) -> usize {
    match ty {
        ValueType::Integer { bits, .. } => (*bits as usize).div_ceil(8).clamp(1, 8),
        ValueType::Float { bits } => (*bits as usize / 8).clamp(1, 8),
        ValueType::Pointer(_) | ValueType::Function { .. } => 8,
        ValueType::Array(inner, _) => value_type_align(inner),
        // 并集按 1 对齐；普通结构与未知类型走下面的 `_` 臂（8）
        ValueType::Aggregate { is_union: true, .. } => 1,
        _ => 8,
    }
}

/// 浮点类型的位宽（非浮点一律按 32 处理，便于调用点少写分支）。
pub(crate) fn float_bits(ty: &ValueType) -> u32 {
    match ty {
        ValueType::Float { bits } => *bits as u32,
        _ => 32,
    }
}

pub(crate) fn value_type_size(ty: &ValueType) -> usize {
    match ty {
        ValueType::Void => 0,
        ValueType::Integer { bits, .. } => (*bits as usize).div_ceil(8),
        ValueType::Float { bits } => (*bits as usize).div_ceil(8),
        ValueType::Float128 => 16,
        ValueType::Pointer(_) => 8,
        ValueType::Array(inner, Some(n)) => value_type_size(inner) * n,
        ValueType::Array(inner, None) => value_type_size(inner),
        ValueType::Aggregate { size, .. } => *size,
        ValueType::Function { .. } => 8,
        ValueType::Vector(inner, lanes) => value_type_size(inner) * lanes,
        ValueType::Complex(inner) => value_type_size(inner) * 2,
        ValueType::Imaginary(inner) => value_type_size(inner),
    }
}

pub(crate) fn align_rodata(buf: &mut Vec<u8>, align: u64) -> u64 {
    let off = align_up_u64(buf.len() as u64, align);
    buf.resize(off as usize, 0);
    off
}

pub(crate) fn align_up_u64(v: u64, align: u64) -> u64 {
    (v + align - 1) & !(align - 1)
}
