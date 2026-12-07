//! Parser AST 与机器码后端之间的 typed IR。
//!
//! 该层保留 AST 作为后端迁移期间的语义载荷，同时建立独立、可验证的
//! 类型化函数/表达式图。后端入口只接受通过验证的 `Module`。

use crate::ast::{self, BinOp, BlockItem, Decl, Expr, InitItem, QualifierFlags, Stmt, Type, UnOp};
use crate::const_eval;
use crate::diagnostics::{Diagnostic, Severity, Span};
use std::collections::{HashMap, HashSet};

// Re-export ast::Program so it can be accessed as crate::ir::Program
pub use ast::Program;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueType {
    Void,
    Integer {
        bits: u16,
        signed: bool,
    },
    Float {
        bits: u16,
    },
    /// IEEE binary128 (`__float128` / `_Float128`)：113 位尾数 + 15 位指数。
    ///
    /// 为什么不复用 `Float { bits: 128 }`：x86-64 上 `long double` 是 x87
    /// 扩展精度（80 位有效数，16 字节槽里只有前 10 字节有效），而 binary128 是
    /// 严格的 IEEE 128 位格式、走 xmm0 16 字节通道。两者位型与调用约定都不同，
    /// 塌缩成同一个 `bits: 128` 会让后端无法区分值通道，故单独成变体。
    Float128,
    Pointer(Box<ValueType>),
    Array(Box<ValueType>, Option<usize>),
    Aggregate {
        name: String,
        size: usize,
        is_union: bool,
    },
    Function {
        ret: Box<ValueType>,
        params: Vec<ValueType>,
    },
    Vector(Box<ValueType>, usize),
    Complex(Box<ValueType>),
    Imaginary(Box<ValueType>), // _Imaginary: 仅虚部, 大小同内型
}

/// 编译期可确定的标量字面量（供多架构 IR lowering 使用）。
#[derive(Debug, Clone, PartialEq)]
pub enum ExprLiteral {
    Int(i128),
    Float(crate::ast::FloatConst),
    /// 字符串字面量（原始字节，不含结尾 NUL）。
    /// 后端负责放进只读数据并取址；此前 `Expr::String` 降级成无 literal 的
    /// Constant，后端只能给 0（`printf("hi")` 的实参丢失）。
    Str(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    Constant,
    Local(String),
    Binary(BinOp),
    Unary(UnOp),
    Assign,
    Cast,
    Address,
    Dereference,
    Index,
    Member(String),
    Call,
    /// `__builtin_va_arg(ap, T)` 在 aarch64/riscv64 后端
    /// 需特殊处理 (走寄存器保存区, 跟普通 Call 区别开).
    /// `ap` 保留 ap 变量名便于 codegen 查 var_map.
    /// `arg_ty` 保留要读取的类型信息, 便于 codegen 层类型分派.
    VaArg {
        ap: String,
        arg_ty: ValueType,
    },
    Conditional,
    Aggregate,
    SizeAlignOffset,
    ControlFlow,
    Opaque,
}

#[derive(Debug, Clone)]
pub struct TypedExpr {
    pub ty: ValueType,
    pub kind: ExprKind,
    pub children: Vec<TypedExpr>,
    pub span: Span,
    /// `ExprKind::Constant` 等节点的字面量值
    pub literal: Option<ExprLiteral>,
    /// Type qualifiers (const/volatile/restrict) from the AST level.
    /// Propagated from QualType nodes during lowering.
    pub quals: QualifierFlags,
}

/// Typed IR statement.
///
/// Statements are represented in a flat, expression-oriented form:
/// - `expressions` holds all top-level expressions in the statement (e.g.
///   conditions, return values, the expression in an expression-statement).
/// - `nested` holds all sub-statements (e.g. then/else branches, loop body).
///
/// This structure is intentionally "kind-less" at the IR level — the
/// semantic shape is recoverable from the expression tree (via
/// `ExprKind::ControlFlow` etc.) and nesting.  Backends that need a
/// traditional tagged statement AST can rebuild it during lowering.
#[derive(Debug, Clone)]
pub struct TypedStmt {
    pub expressions: Vec<TypedExpr>,
    pub nested: Vec<TypedStmt>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub return_type: ValueType,
    pub params: Vec<ValueType>,
    pub body: Vec<TypedStmt>,
    pub span: Span,
}

impl Function {
    /// Get the function type for this Function.
    pub fn unknown_ty(&self) -> ValueType {
        ValueType::Function {
            ret: Box::new(self.return_type.clone()),
            params: self.params.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Global {
    pub name: String,
    pub ty: ValueType,
    pub initializer: Option<TypedExpr>,
    pub span: Span,
    pub is_tls: bool,
    /// 是否是函数内 static local (而非文件级全局变量)
    pub is_static_local: bool,
    /// 所属函数名 (static local 时 Some, 文件级全局变量时 None)
    pub owner_function: Option<String>,
    /// 对齐要求 (字节)
    pub alignment: usize,
    /// section 属性 (如 ".data.unlikely")
    pub section: Option<String>,
}

/// Structured type information extracted from AST type definitions.
///
/// Optimization passes and LTO can use this to reason about aggregate
/// types without walking the raw AST.  Each variant carries enough
/// metadata for size/alignment queries and member lookups that the
/// IR-level `ValueType::Aggregate` alone cannot provide.
#[derive(Debug, Clone)]
pub enum TypeDefInfo {
    /// `struct S { ... }` — fields with offsets.
    Struct {
        name: String,
        fields: Vec<TypeFieldInfo>,
        size: usize,
        align: usize,
    },
    /// `union U { ... }` — all fields share offset 0.
    Union {
        name: String,
        fields: Vec<TypeFieldInfo>,
        size: usize,
        align: usize,
    },
    /// `enum E { A = 0, B = 1, ... }`
    Enum {
        name: String,
        variants: Vec<(String, i64)>,
    },
    /// `typedef OldName NewName;`
    Typedef { name: String, underlying: ValueType },
    /// `__asm__("...")` at file scope — preserved for codegen.
    GlobalAsm { asm: String },
}

/// A single field inside a struct / union `TypeDefInfo`.
#[derive(Debug, Clone)]
pub struct TypeFieldInfo {
    pub name: String,
    pub ty: ValueType,
    /// Byte offset from the start of the containing aggregate.
    pub offset: usize,
    /// Field size in bytes.
    pub size: usize,
}

#[derive(Debug, Clone)]
pub struct Module {
    pub functions: Vec<Function>,
    pub globals: Vec<Global>,
    /// Type definitions (StructDef, UnionDef, EnumDef, Typedef) and
    /// GlobalAsm declarations that do not produce IR but must be
    /// preserved for the backend (debug info, codegen, etc.).
    pub type_defs: Vec<ast::Decl>,
    /// Structured type information derived from `type_defs`.
    /// Optimization passes can query this without walking the AST.
    type_info_cache: Vec<TypeDefInfo>,
    source: ast::Program,
}

impl Module {
    pub(crate) fn source(&self) -> &ast::Program {
        &self.source
    }
    pub(crate) fn source_mut(&mut self) -> &mut ast::Program {
        &mut self.source
    }

    /// Return structured type definition information for all type
    /// definitions in this module.  The result is lazily computed on
    /// first call and cached until the module is mutated (e.g. by
    /// `resync`).
    pub fn type_info(&mut self) -> &[TypeDefInfo] {
        if self.type_info_cache.is_empty() && !self.type_defs.is_empty() {
            self.type_info_cache = build_type_info(&self.type_defs);
        }
        &self.type_info_cache
    }

    /// Look up a struct/union type by its tag name (e.g. `"struct foo"`).
    pub fn find_aggregate(&mut self, tag: &str) -> Option<&TypeDefInfo> {
        self.type_info();
        self.type_info_cache
            .iter()
            .find(|info| matches!(info, TypeDefInfo::Struct { name, .. } | TypeDefInfo::Union { name, .. } if name == tag))
    }

    /// Look up an enum type by its tag name (e.g. `"enum color"`).
    pub fn find_enum(&mut self, tag: &str) -> Option<&TypeDefInfo> {
        self.type_info();
        self.type_info_cache
            .iter()
            .find(|info| matches!(info, TypeDefInfo::Enum { name, .. } if name == tag))
    }

    /// Look up a typedef by its alias name.
    pub fn find_typedef(&mut self, alias: &str) -> Option<&TypeDefInfo> {
        self.type_info();
        self.type_info_cache
            .iter()
            .find(|info| matches!(info, TypeDefInfo::Typedef { name, .. } if name == alias))
    }

    /// Collect all `GlobalAsm` strings (file-scope `__asm__` directives).
    pub fn global_asm_strings(&mut self) -> Vec<&str> {
        self.type_info();
        self.type_info_cache
            .iter()
            .filter_map(|info| match info {
                TypeDefInfo::GlobalAsm { asm } => Some(asm.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Build structured type info from raw AST declarations.
fn build_type_info(decls: &[ast::Decl]) -> Vec<TypeDefInfo> {
    let mut out = Vec::new();
    for decl in decls {
        match decl {
            ast::Decl::StructDef(sd) => {
                let (fields, size, align) = layout_struct_fields(&sd.fields);
                out.push(TypeDefInfo::Struct {
                    name: format!("struct {}", sd.name.name),
                    fields,
                    size,
                    align,
                });
            },
            ast::Decl::UnionDef(sd) => {
                let (fields, size, align) = layout_union_fields(&sd.fields);
                out.push(TypeDefInfo::Union {
                    name: format!("union {}", sd.name.name),
                    fields,
                    size,
                    align,
                });
            },
            ast::Decl::EnumDef(ed) => {
                let variants: Vec<(String, i64)> = ed
                    .variants
                    .iter()
                    .map(|(id, val)| (id.name.to_string(), val.unwrap_or(0)))
                    .collect();
                out.push(TypeDefInfo::Enum {
                    name: format!("enum {}", ed.name.name),
                    variants,
                });
            },
            ast::Decl::Typedef { name, ty, .. } => {
                // We cannot fully lower the type without a Lowering
                // context, but we store a best-effort ValueType so
                // that passes can at least see the alias.
                let underlying = best_effort_lower_type(ty);
                out.push(TypeDefInfo::Typedef {
                    name: name.name.to_string(),
                    underlying,
                });
            },
            ast::Decl::GlobalAsm { asm_str, .. } => {
                out.push(TypeDefInfo::GlobalAsm {
                    asm: asm_str.clone(),
                });
            },
            _ => {},
        }
    }
    out
}

/// Compute field layout for a struct (sequential, with padding).
fn layout_struct_fields(fields: &[ast::Field]) -> (Vec<TypeFieldInfo>, usize, usize) {
    let mut out = Vec::new();
    let mut offset: usize = 0;
    let mut max_align: usize = 1;
    for f in fields {
        let (sz, al) = type_size_align(&f.ty);
        if al > 1 {
            // Align to field alignment
            offset = (offset + al - 1) & !(al - 1);
        }
        out.push(TypeFieldInfo {
            name: f.name.clone(),
            ty: best_effort_lower_type(&f.ty),
            offset,
            size: sz,
        });
        offset += sz;
        if al > max_align {
            max_align = al;
        }
    }
    // Pad struct size to alignment
    if max_align > 1 {
        offset = (offset + max_align - 1) & !(max_align - 1);
    }
    (out, offset.max(1), max_align)
}

/// Compute field layout for a union (all fields at offset 0).
fn layout_union_fields(fields: &[ast::Field]) -> (Vec<TypeFieldInfo>, usize, usize) {
    let mut out = Vec::new();
    let mut max_size: usize = 0;
    let mut max_align: usize = 1;
    for f in fields {
        let (sz, al) = type_size_align(&f.ty);
        out.push(TypeFieldInfo {
            name: f.name.clone(),
            ty: best_effort_lower_type(&f.ty),
            offset: 0,
            size: sz,
        });
        if sz > max_size {
            max_size = sz;
        }
        if al > max_align {
            max_align = al;
        }
    }
    // Pad union size to alignment
    if max_align > 1 {
        max_size = (max_size + max_align - 1) & !(max_align - 1);
    }
    (out, max_size.max(1), max_align)
}

/// Best-effort size/alignment for an AST type (without full context).
fn type_size_align(ty: &ast::Type) -> (usize, usize) {
    let sz = ty.size();
    let al = sz.clamp(1, 16);
    (sz.max(1), al)
}

/// Best-effort AST→IR type lowering for type_info only.
/// This does NOT have access to the full type_map, so Named types
/// remain as opaque Aggregate placeholders.
fn best_effort_lower_type(ty: &ast::Type) -> ValueType {
    match ty {
        ast::Type::Void => ValueType::Void,
        ast::Type::Bool => ValueType::Integer {
            bits: 8,
            signed: false,
        },
        ast::Type::Char | ast::Type::SChar => ValueType::Integer {
            bits: 8,
            signed: true,
        },
        ast::Type::UChar | ast::Type::Char8 => ValueType::Integer {
            bits: 8,
            signed: false,
        },
        ast::Type::Char16 => ValueType::Integer {
            bits: 16,
            signed: false,
        },
        ast::Type::Char32 => ValueType::Integer {
            bits: 32,
            signed: false,
        },
        ast::Type::Short => ValueType::Integer {
            bits: 16,
            signed: true,
        },
        ast::Type::UShort => ValueType::Integer {
            bits: 16,
            signed: false,
        },
        ast::Type::Int => ValueType::Integer {
            bits: 32,
            signed: true,
        },
        ast::Type::UInt => ValueType::Integer {
            bits: 32,
            signed: false,
        },
        ast::Type::Long => ValueType::Integer {
            bits: 64,
            signed: true,
        },
        ast::Type::ULong => ValueType::Integer {
            bits: 64,
            signed: false,
        },
        ast::Type::LongLong => ValueType::Integer {
            bits: 64,
            signed: true,
        },
        ast::Type::ULongLong => ValueType::Integer {
            bits: 64,
            signed: false,
        },
        ast::Type::Int128 => ValueType::Integer {
            bits: 128,
            signed: true,
        },
        ast::Type::UInt128 => ValueType::Integer {
            bits: 128,
            signed: false,
        },
        ast::Type::BitInt { unsigned, .. } => ValueType::Integer {
            bits: (ty.size() * 8) as u16,
            signed: !*unsigned,
        },
        ast::Type::Float => ValueType::Float { bits: 32 },
        ast::Type::Double => ValueType::Float { bits: 64 },
        ast::Type::LongDouble => ValueType::Float { bits: 128 },
        ast::Type::Float128 => ValueType::Float128,
        ast::Type::Fract => ValueType::Integer {
            bits: 32,
            signed: true,
        },
        ast::Type::Accum => ValueType::Integer {
            bits: 64,
            signed: true,
        },
        ast::Type::Ptr(inner) => ValueType::Pointer(Box::new(best_effort_lower_type(&inner.base))),
        ast::Type::Array(inner, sz) => {
            let elem = best_effort_lower_type(&inner.base);
            let n = match sz {
                ast::ArraySize::Const(n) => Some(*n),
                _ => None,
            };
            ValueType::Array(Box::new(elem), n)
        },
        ast::Type::Vector(inner, count) => {
            let elem = best_effort_lower_type(&inner.base);
            ValueType::Vector(Box::new(elem), *count)
        },
        ast::Type::Struct(name, _, _, _, _) => ValueType::Aggregate {
            name: name.to_string(),
            size: ty.size().max(1),
            is_union: false,
        },
        ast::Type::Union(name, _, _, _, _) => ValueType::Aggregate {
            name: name.to_string(),
            size: ty.size().max(1),
            is_union: true,
        },
        ast::Type::Enum(_, _, _) => ValueType::Integer {
            bits: 32,
            signed: true,
        },
        ast::Type::Func(ret, params) => ValueType::Function {
            ret: Box::new(best_effort_lower_type(&ret.base)),
            params: params
                .iter()
                .map(|p| best_effort_lower_type(&p.base))
                .collect(),
        },
        ast::Type::Complex(inner) => {
            ValueType::Complex(Box::new(best_effort_lower_type(&inner.base)))
        },
        ast::Type::Imaginary(inner) => {
            ValueType::Imaginary(Box::new(best_effort_lower_type(&inner.base)))
        },
        ast::Type::Atomic(inner) => best_effort_lower_type(&inner.base),
        ast::Type::Named(name) => {
            // Cannot resolve without type_map; use opaque aggregate
            ValueType::Aggregate {
                name: name.to_string(),
                size: ty.size().max(1),
                is_union: false,
            }
        },
    }
}

/// Lower AST to IR.
///
/// Returns `Ok((module, warnings))` on success; warnings may be non-empty
/// (e.g. implicit-function-declaration fallback).
/// Returns `Err(errors)` only when there are actual `Severity::Error`
/// diagnostics that prevent further compilation.
pub fn lower(source: ast::Program) -> Result<(Module, Vec<Diagnostic>), Vec<Diagnostic>> {
    let (functions, globals, type_defs, warnings) = lower_ir(&source)?;
    Ok((
        Module {
            functions,
            globals,
            type_defs,
            type_info_cache: Vec::new(),
            source,
        },
        warnings,
    ))
}

/// 只读地从 AST 生成 IR 分量；`lower` 与 `resync` 共用。
///
/// 之所以单独拆出，是为了让 `resync` 能借 `Module::source` 重新 lower，
/// 而不必先 `Program::clone()` 整棵树。
pub(crate) type LoweredIr = (Vec<Function>, Vec<Global>, Vec<ast::Decl>, Vec<Diagnostic>);

fn lower_ir(source: &ast::Program) -> Result<LoweredIr, Vec<Diagnostic>> {
    // Pre-scan type definitions for Type::Named resolution
    let mut type_map: HashMap<String, Type> = HashMap::new();
    for decl in &source.decls {
        match decl {
            Decl::StructDef(sd) => {
                let key = format!("struct {}", sd.name.name);
                type_map.entry(key).or_insert_with(|| {
                    Type::Struct(
                        crate::symbol::Sym::intern(&format!("struct {}", sd.name.name)),
                        std::sync::Arc::new(sd.fields.clone()),
                        1,
                        false,
                        sd.may_alias,
                    )
                });
            },
            Decl::UnionDef(sd) => {
                let key = format!("union {}", sd.name.name);
                type_map.entry(key).or_insert_with(|| {
                    Type::Union(
                        crate::symbol::Sym::intern(&format!("union {}", sd.name.name)),
                        std::sync::Arc::new(sd.fields.clone()),
                        1,
                        false,
                        sd.may_alias,
                    )
                });
            },
            Decl::EnumDef(ed) => {
                let key = format!("enum {}", ed.name.name);
                let variants: Vec<(String, i64)> = ed
                    .variants
                    .iter()
                    .map(|(id, val)| (id.name.to_string(), val.unwrap_or(0)))
                    .collect();
                type_map.entry(key).or_insert_with(|| {
                    Type::Enum(
                        crate::symbol::Sym::intern(&format!("enum {}", ed.name.name)),
                        std::sync::Arc::new(variants),
                        None,
                    )
                });
            },
            Decl::Typedef { name, ty, .. } => {
                type_map
                    .entry(name.name.to_string())
                    .or_insert_with(|| ty.clone());
            },
            _ => {},
        }
    }
    // 预分析 static local 变量, 用于 IR 层名字解析
    let sl_map = crate::static_locals::analyze_static_locals(source);
    let mut cx = Lowering {
        diagnostics: Vec::new(),
        type_defs: type_map,
        sl_map,
        current_func: None,
    };
    let mut functions = Vec::new();
    let mut globals = Vec::new();
    let mut type_defs = Vec::new();
    // `D823` 的读物：整枚 TU 先收一遍「哪些名字是文件作用域的 `_Thread_local` 对象」，
    // 因为这一问要答在**别枚**声明的初值里（`_Thread_local int ta; int *p = &ta;`）。
    let d823_tls_names = d823_tls_object_names(&source.decls);
    // 🔴 `D742` 的读物：同一位口径 —— 文件作用域初值里「这一枚名字能不能取值」要答在**别枚**声明上，
    // 所以整枚 TU 先收一名册（`is_static_initializer` 是自由函数，自己拿不到符号表）。
    let mut d742_names = d742_names(&source.decls);
    // 🔴 `D742` 的第二位读者：块作用域那一圈的「本函数声明过」名册按函数分圈（与 🟢 `D829` 同一位口径）。
    let d742_plain_by_function: HashMap<String, Vec<String>> = source
        .decls
        .iter()
        .filter_map(|d| match d {
            Decl::Func(f) => Some((f.name.name.to_string(), d742_plain_local_names(f))),
            _ => None,
        })
        .collect();
    // `D829`：块作用域 TLS 的名字**按函数**分圈，只递给第二位读者（块作用域 `static` 的初值）。
    // 不许并进上面那本文件作用域名册：同名遮蔽时并集会过拒真程序（腿「撤名册分岔」⇒ N5 当场红）。
    let d829_tls_by_function = d829_tls_names_by_function(&cx.sl_map);
    for decl in &source.decls {
        match decl {
            Decl::Func(f) => {
                cx.current_func = Some(f.name.name.to_string());
                let body = f.body.as_ref().map_or_else(Vec::new, |b| {
                    b.items
                        .iter()
                        .filter_map(|item| cx.lower_item(item))
                        .collect()
                });
                functions.push(Function {
                    name: f.name.name.to_string(),
                    return_type: cx.lower_type(&f.ret_ty, &f.span),
                    params: f
                        .params
                        .iter()
                        .map(|p| cx.lower_type(&p.ty, &p.span))
                        .collect(),
                    body,
                    span: f.span.clone(),
                });
            },
            Decl::Var(v) => {
                if let Some(init) = &v.init {
                    // `D734/D744/D748` keep the local precise initialiser
                    // diagnostic spans; the upstream trace hook fires only
                    // when the coarse static-initializer rule rejects.
                    let at = if d744_has_braced_group(init) {
                        None
                    } else if d748_eats_comma_value(init) {
                        Some(expr_span(init))
                    } else {
                        match d734_offense(init) {
                            Some(off) => Some(expr_span(off)),
                            None if !is_static_initializer(init, &d742_names) => {
                                if std::env::var_os("DCC_STATIC_INIT_TRACE").is_some() {
                                    trace_static_init(init, &v.name.name, 0, &d742_names);
                                }
                                Some(expr_span(init))
                            },
                            None => None,
                        }
                    };
                    let mut d752_at: Vec<Span> = Vec::new();
                    if let Some(span) = at {
                        d752_at.push(span);
                    } else {
                        d752_offense_spans(&v.ty, init, &mut d752_at);
                    }
                    // `D823`：上面那几问都沉默时，才问「这一枚初值折出来的地址是不是 rooted 在
                    // 一枚 `_Thread_local` 对象上」。排在他几问之后是实测要的：同一枚初值 gcc 只交
                    // 一句（`?:` 那一格本站另有归属，值位那几问也各归各的落点），两问并交就成了多句。
                    // 聚合体那一圈逐枚元素各问（实测 `{ &ta, (long)(int){7} }` gcc 两句都交、
                    // `{ (int[]){0}, &ta }` 只交本站这一句）；标量那一圈同一枚初值只许一句
                    // —— 腿 L5 撤这枚门槛 ⇒ 标量那一格当场多交一句。
                    if d752_at.is_empty() {
                        d823_tls_addr_spans(init, &d823_tls_names, &mut d752_at);
                    }
                    e1006_emit(&mut cx, d752_at);
                }
                globals.push(Global {
                    name: v.name.name.to_string(),
                    ty: cx.lower_type(&v.ty, &v.span),
                    initializer: v.init.as_ref().map(|e| cx.lower_expr(e)),
                    span: v.span.clone(),
                    is_tls: v.is_thread_local,
                    is_static_local: false,
                    owner_function: None,
                    alignment: v.alignment.unwrap_or(v.ty.align()).max(1),
                    section: v.section.clone(),
                });
            },
            // Type definitions and global asm do not produce IR nodes
            // but are preserved in `type_defs` for the backend.
            Decl::StructDef(_) | Decl::UnionDef(_) | Decl::EnumDef(_) | Decl::Typedef { .. } => {
                type_defs.push(decl.clone());
            },
            Decl::GlobalAsm { .. } => {
                // Global asm has side effects (emitted into the output);
                // preserved in type_defs for codegen to process from AST.
                type_defs.push(decl.clone());
            },
        }
    }
    // static local 变量已在上方预分析并添加到 globals
    // (sl_map 在 Lowering 初始化时创建, 函数体降低时已用于名字解析)
    let sl_infos: Vec<_> = cx.sl_map.iter_all().cloned().collect();
    // 每**函数**一本 D742 名册，别每个 static local 都整份克隆文件级那三张表
    // （O(static local 数 × 文件名字数)：`kernel/sched/core.i` 的 `-fsyntax-only`
    // 里 28% 样本落在这一格，形如 `lower_ir → HashSet<String>::clone → memmove`）。
    // 只保留**当前函数**那一本：`sl_infos` 按函数成段，函数一换就重算并丢掉上一本。
    // 早先写成 `HashMap<owner_func, 名册>` 缓存，等于每个函数都留一份文件级全量名册
    // 到 TU 结束 —— 墙钟变快，峰值 RSS 却翻倍（net/core/dev.i 1.09 GB → 1.95 GB）。
    // 名册改为**就地改、用完还原**：每换一个函数就整份克隆文件级那三张表，在
    // `core.i` 上等于 840 个函数 × 上万名字（`RawTable::clone → memmove`，前端第二热点）。
    // 现在只把「本函数动到的那些名字」改动前的成员位记下来，函数一换就原样写回。
    let mut d742_saved: Vec<(String, u8)> = Vec::new();
    let mut d742_owner: Option<String> = None;
    let mut d829_names = d823_tls_names.clone();
    let mut d829_saved: Vec<String> = Vec::new();
    let mut d829_owner: Option<String> = None;
    for info in sl_infos {
        // `D823` 的第二位读者：块作用域 `static` 的初值从前整条不问这一格（实测
        // `void f(void){ static int *tbl[2] = { &ta, 0 }; }` gcc 拒、本站落产物）。
        // 这一圈只问 TLS 地址那一问 —— 值位那几问在块作用域还没有归属，仍归 🔴 `D742`。
        if let Some(init) = &info.init {
            // 🔴 `D742` 的第二位读者：块作用域 `static` 的**值位**那一问。实测宿主 gcc 15.3.0
            // （`.work_tmp/st_d742c/b_forms.sh` 的 R1-R8 八形）`error: initializer element is not constant`、
            // `rc=1` 不落产物，而本站修前八形一律 `rc=0` **落产物** ⇒ 同一枚判据的第二个座位；
            // 豁免面（同尺 E1-E9 九形，含 `static const int k = 1; static int h = k;` 与块作用域数组/函数名退化）
            // 两侧同收 ⇒ 名册要读到本函数自己的 static locals（遮蔽不是并集，见 `d742_shadowed_by_static_locals`）。
            if d742_owner.as_ref() != Some(&info.owner_func) {
                d742_restore(&mut d742_names, &mut d742_saved);
                d742_apply_function(
                    &mut d742_names,
                    &mut d742_saved,
                    cx.sl_map.by_function.get(info.owner_func.as_str()),
                    d742_plain_by_function.get(&info.owner_func),
                );
                d742_owner = Some(info.owner_func.clone());
            }
            let d742_here = &d742_names;
            if !is_static_initializer(init, d742_here) {
                let at = vec![expr_span(init)];
                e1006_emit(&mut cx, at);
            }
            if d829_owner.as_ref() != Some(&info.owner_func) {
                for n in d829_saved.drain(..) {
                    d829_names.remove(&n);
                }
                if let Some(mine) = d829_tls_by_function.get(&info.owner_func) {
                    for n in mine {
                        if d829_names.insert(n.clone()) {
                            d829_saved.push(n.clone());
                        }
                    }
                }
                d829_owner = Some(info.owner_func.clone());
            }
            let mut d823_at: Vec<Span> = Vec::new();
            d823_tls_addr_spans(init, &d829_names, &mut d823_at);
            e1006_emit(&mut cx, d823_at);
        }
        globals.push(Global {
            name: info.mangled_name.clone(),
            ty: cx.lower_type(&info.ty, &Span::point("", 0, 0)),
            initializer: info.init.as_ref().map(|e| cx.lower_expr(e)),
            span: Span::point("", 0, 0),
            // `D824`：这一格从前写死 `false` —— 块作用域 TLS 的事实在分析 pass 里就没有
            is_tls: info.is_thread_local,
            is_static_local: true,
            owner_function: Some(info.owner_func.clone()),
            alignment: info.alignment,
            section: None,
        });
    }
    // 收尾把名册退回原样：文件级那一本在循环里被就地改过，别把最后一个函数的遮蔽留给后来人。
    d742_restore(&mut d742_names, &mut d742_saved);
    // Separate errors from warnings: only errors are fatal.
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for d in cx.diagnostics {
        if matches!(d.sev, Severity::Error) {
            errors.push(d);
        } else {
            warnings.push(d);
        }
    }
    if errors.is_empty() {
        Ok((functions, globals, type_defs, warnings))
    } else {
        // Include warnings alongside fatal errors so the user sees them.
        errors.extend(warnings);
        Err(errors)
    }
}

/// `validate` 的语言口径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidateOptions {
    /// D94：`E1[E2]` 的两侧类型规则（C11 6.5.2.1/1）。C 源码必须守它；**C++ native
    /// 后端**复用同一份 IR 与同一个校验器，但它为「以具名对象为基、偏移 N 个元素」的
    /// 链接期地址初值**合成** `&base[N]` 形态的 `Expr::Index`，且那个 base 的 `ty` 写成
    /// **元素类型**（`src/cpp/native.rs` 的 `static_addr_from_base`）—— 按 C 规则那就是
    /// 「标量做下标」。实测：C++ 里 `int garr[4]; int *qmid = garr + 2;` 这一枚全局初值
    /// 单独就发 `E1003`，而源里没有任何下标表达式。等那份地址材料的类型口径理顺
    /// （base 记成数组 / 指针而不是元素）之后，这一位就可以对 C++ 也打开。
    pub c_subscript_typing: bool,
    /// 🔴 `D851`：`called object … is not a function or function pointer` 那一问的语言口径。
    /// C 源码必须守它（实测宿主 gcc 15.3.0 三档都 `rc=1` 不落产物）；**C++ native 后端**复用同一份
    /// IR 与同一个校验器，但它给外部符号与合成调用建的 callee 是 `Local(名字)` 而类型不是
    /// `Function`（libc、`__cxa_guard_acquire`、协程/生成器的 `Generator_value` 等）——按 C 规则那些
    /// 全是「非可调用对象」。实测打开这一位时 C++ 那一侧当场二百余形红
    /// （`.work_tmp/st_d851/gate_integration.log`）。等那份 callee 的类型口径理顺（clang 那句是另一格）
    /// 之后，这一位就可以对 C++ 也打开。
    pub c_call_typing: bool,
}

impl Default for ValidateOptions {
    fn default() -> Self {
        // C 是这两条判据的母语；C++ native 的两个调用点显式关掉。
        Self {
            c_subscript_typing: true,
            c_call_typing: true,
        }
    }
}

pub fn validate(module: &Module) -> Result<(), Vec<Diagnostic>> {
    validate_with(module, ValidateOptions::default())
}

pub fn validate_with(module: &Module, opts: ValidateOptions) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    for function in &module.functions {
        if function.name.is_empty() {
            diagnostics.push(Diagnostic::err(
                "E1002",
                "IR function has no name",
                function.span.clone(),
            ));
        }
        for stmt in &function.body {
            validate_stmt(stmt, &mut diagnostics, opts);
        }
    }
    for global in &module.globals {
        if let Some(init) = &global.initializer {
            validate_expr(init, &mut diagnostics, opts);
        }
        // Storage class 约束验证: static local 必须有所属函数和 mangled 名
        if global.is_static_local {
            if global.owner_function.is_none() {
                diagnostics.push(Diagnostic::err(
                    "E1090",
                    format!("static local '{}' has no owner function", global.name),
                    global.span.clone(),
                ));
            }
            if !global.name.starts_with(".Lsl") {
                diagnostics.push(Diagnostic::err(
                    "E1091",
                    format!(
                        "static local '{}' has non-mangled name (expected .Lsl prefix)",
                        global.name
                    ),
                    global.span.clone(),
                ));
            }
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

/// opt 改写 AST 后，从 `Module::source` 重新 lower 函数/全局 IR 图。
pub fn resync(module: &mut Module) -> Result<(), Vec<Diagnostic>> {
    // 默认借 source 重新 lower，避免整棵 Program 深拷。
    // DCC_RESYNC_CLONE=1 保留旧的 clone 路径作为回退。
    let cloned;
    let source: &ast::Program = if std::env::var_os("DCC_RESYNC_CLONE").is_some() {
        cloned = module.source().clone();
        &cloned
    } else {
        module.source()
    };
    let (functions, globals, type_defs, _warnings) = lower_ir(source)?;
    module.functions = functions;
    module.globals = globals;
    module.type_defs = type_defs;
    module.type_info_cache = Vec::new(); // invalidate cache
    Ok(())
}

fn validate_stmt(stmt: &TypedStmt, diagnostics: &mut Vec<Diagnostic>, opts: ValidateOptions) {
    for expr in &stmt.expressions {
        validate_expr(expr, diagnostics, opts);
    }
    for nested in &stmt.nested {
        validate_stmt(nested, diagnostics, opts);
    }
}

/// 与 codegen 浮点路径一致的二元运算符集合。
const FLOAT_BINOPS: &[BinOp] = &[
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::Mod,
    BinOp::EqEq,
    BinOp::Ne,
    BinOp::Lt,
    BinOp::Le,
    BinOp::Gt,
    BinOp::Ge,
    BinOp::AndAnd,
    BinOp::OrOr,
];

/// 与 codegen 浮点路径一致的一元运算符集合。
const FLOAT_UNOPS: &[UnOp] = &[UnOp::Neg, UnOp::Plus, UnOp::Not];

/// 与 codegen SIMD 向量路径一致的二元运算符集合。
const VECTOR_BINOPS: &[BinOp] = &[
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::Mod,
    BinOp::And,
    BinOp::Or,
    BinOp::Xor,
    BinOp::Shl,
    BinOp::Shr,
    BinOp::EqEq,
    BinOp::Ne,
    BinOp::Lt,
    BinOp::Le,
    BinOp::Gt,
    BinOp::Ge,
];

/// 当前没有 codegen 支持的向量一元运算符。
const VECTOR_UNOPS: &[UnOp] = &[UnOp::Neg, UnOp::Plus, UnOp::BitNot, UnOp::Not];

/// 与 codegen 复数路径一致的二元运算符集合。
///
/// Complex logical operators use the shared scalar truth-value path; keep the
/// local D337 explanation of why relational operators remain unsupported.
const COMPLEX_BINOPS: &[BinOp] = &[
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::EqEq,
    BinOp::Ne,
    BinOp::AndAnd,
    BinOp::OrOr,
];

/// 与 codegen 复数路径一致的一元运算符集合。
const COMPLEX_UNOPS: &[UnOp] = &[UnOp::Neg, UnOp::Plus, UnOp::BitNot, UnOp::Not];

fn is_float_ty(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Float { .. } | ValueType::Float128)
}

fn is_vector_ty(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Vector(_, _))
}

fn is_complex_ty(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Complex(_))
}

fn is_float_vector_ty(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Vector(inner, _) if matches!(inner.as_ref(), ValueType::Float { .. }))
}

fn is_supported_vector_binop(op: BinOp, operands: &[TypedExpr]) -> bool {
    if !VECTOR_BINOPS.contains(&op) {
        return false;
    }
    if operands.iter().any(|e| is_float_vector_ty(&e.ty))
        && matches!(op, BinOp::Mod | BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Shl | BinOp::Shr)
    {
        return false;
    }
    true
}

fn is_supported_float_cast(from: &ValueType, to: &ValueType) -> bool {
    if from == to || matches!(to, ValueType::Void) {
        return true;
    }
    // 浮点到复数的隐式转换
    if is_float_ty(from) && is_complex_ty(to) {
        return true;
    }
    // 复数到浮点的转换 (取实部)
    if is_complex_ty(from) && is_float_ty(to) {
        return true;
    }
    // binary128 与 float/double/整数之间的转换全部由 libgcc TFmode 承担，
    // 与 float/double 的那一族同权（`is_float_ty` 已含 `Float128`）。
    matches!(
        (from, to),
        (
            ValueType::Float { .. } | ValueType::Float128,
            ValueType::Float { .. } | ValueType::Float128
        ) | (ValueType::Float { .. } | ValueType::Float128, ValueType::Integer { .. })
            | (ValueType::Integer { .. }, ValueType::Float { .. } | ValueType::Float128)
    )
}

pub fn value_type_size(ty: &ValueType) -> usize {
    match ty {
        ValueType::Void => 0,
        ValueType::Integer { bits, .. } | ValueType::Float { bits } => (*bits as usize) / 8,
        ValueType::Float128 => 16,
        ValueType::Pointer(_) | ValueType::Function { .. } => 8,
        ValueType::Array(inner, Some(n)) | ValueType::Vector(inner, n) => {
            value_type_size(inner) * *n
        },
        ValueType::Array(_, None) => 8,
        ValueType::Aggregate { size, .. } => *size,
        ValueType::Complex(inner) => value_type_size(inner) * 2,
        ValueType::Imaginary(inner) => value_type_size(inner),
    }
}

fn same_size_bitcast(from: &ValueType, to: &ValueType) -> bool {
    value_type_size(from) == value_type_size(to)
}

fn is_supported_vector_scalar_bitcast_ty(ty: &ValueType) -> bool {
    match ty {
        ValueType::Integer { bits, .. } => matches!(*bits, 8 | 16 | 32 | 64 | 128),
        ValueType::Float { bits } => matches!(*bits, 32 | 64),
        _ => false,
    }
}

fn is_supported_vector_cast(from: &ValueType, to: &ValueType, src_kind: &ExprKind) -> bool {
    if from == to || matches!(to, ValueType::Void) {
        return true;
    }
    if matches!(to, ValueType::Vector(_, _)) && matches!(src_kind, ExprKind::Aggregate) {
        return true;
    }
    // 标量到向量的广播转换: (vector_type) scalar_value
    if matches!(to, ValueType::Vector(_, _)) && !is_vector_ty(from) {
        return matches!(from, ValueType::Integer { .. } | ValueType::Float { .. });
    }
    if !same_size_bitcast(from, to) {
        return false;
    }
    match (from, to) {
        (ValueType::Vector(_, _), ValueType::Vector(_, _)) => true,
        (ValueType::Vector(_, _), ValueType::Complex(_))
        | (ValueType::Complex(_), ValueType::Vector(_, _)) => true,
        (ValueType::Vector(_, _), other) | (other, ValueType::Vector(_, _)) => {
            is_supported_vector_scalar_bitcast_ty(other)
        },
        _ => false,
    }
}

fn is_supported_complex_cast(from: &ValueType, to: &ValueType) -> bool {
    if from == to || matches!(to, ValueType::Void) {
        return true;
    }
    // 复数到复数的转换: _Complex float -> _Complex double 等
    if is_complex_ty(from) && is_complex_ty(to) {
        return true;
    }
    // D336：复数 → 标量是 GCC 扩展「取实部」，判据在 codegen 只有一份
    // （`complex_to_scalar_take_real`，隐式交付与显式转换共用）。这里原先只放行
    // **有符号**整型那一支，于是 `(unsigned)z` / `(double)z` / `(long double)z`
    // 发 `E1008`，而 gcc 三形全收并给实部（实测 `(int)vc=3`、`(double)vc=3.7`、
    // `(long double)vc=3.7`；`(unsigned)z` 也实测收，得 1）。
    // 两条仍然拒绝，且都是**响**的不是静默错值：
    //   * 复数 → 指针：gcc 也报 “cannot convert to a pointer type”，那条 E1008 是对的。
    //   * 复数 → `__int128`：gcc 接受（实测 rc=0），但 dcc 的「浮点 → 128 位整数」
    //     这条交付本身还没有实现（`emit_implicit_float_to_int` 的 `int_ty` 只认到
    //     64 位，128 位要的是 `rax:rdx` 那对寄存器），放行只会把 E1008 换成静默
    //     垃圾。登记为 **D341**，在这里放行之前先补那条轴。
    if is_complex_ty(from)
        && (matches!(
            to,
            ValueType::Integer {
                // `bits: 1` 是 `lower_type` 对 `_Bool` 的编码（`src/ir.rs` 的
                // `Type::Bool => Integer { bits: 1 }`），不是笔误：`bool` 目标走
                // [conv.bool] 那两个分量一起判，同样是复数 → 标量这条轴。
                bits: 1 | 8 | 16 | 32 | 64,
                ..
            }
        ) || is_float_ty(to))
    {
        return true;
    }
    // 标量到复数的隐式转换
    if !is_complex_ty(from) && is_complex_ty(to) {
        return matches!(from, ValueType::Integer { .. } | ValueType::Float { .. });
    }
    same_size_bitcast(from, to)
        && matches!(
            (from, to),
            (ValueType::Complex(_), ValueType::Vector(_, _))
                | (ValueType::Vector(_, _), ValueType::Complex(_))
        )
}

fn is_va_list_struct(ty: &ValueType) -> bool {
    matches!(ty, ValueType::Aggregate { name, .. } if name == "__dcc_sysv_va_list")
}

fn is_va_list_type(ty: &ValueType) -> bool {
    match ty {
        ValueType::Array(inner, Some(1)) => is_va_list_struct(inner),
        ValueType::Pointer(inner) => {
            is_va_list_struct(inner)
                || matches!(inner.as_ref(), ValueType::Array(arr, Some(1)) if is_va_list_struct(arr))
        },
        _ => false,
    }
}

/// 🔴 `D851` 的可调用判据：只有 `Function` 与「指向 `Function` 的指针」两种形可调用。
/// 实测宿主 gcc 15.3.0（`.work_tmp/st_d851/b_forms.sh` 二十一形 × `-std=gnu23`/`-std=gnu89`/`-fpermissive` 三档）：
/// `void (*fp)(void); fp();`、`int (*g)(int); g(1);`、`tab[0]();`、`((int(*)(void))f)();`、`typedef int FT(int); FT *fp; fp(1);`
/// 全 `rc=0` 落产物；`void *p; p(1);` 却**照拒**（`Pointer(对象)` 不在可调用形里，实测 `1:33` 一句）。
fn d851_is_callable(callee: &TypedExpr) -> bool {
    match &callee.ty {
        ValueType::Function { .. } => true,
        ValueType::Pointer(inner) => matches!(**inner, ValueType::Function { .. }),
        _ => false,
    }
}

/// 这一枚被调用者要不要问那一句。编译器自带那一族（`__sync_synchronize`、`__atomic_load_n`、
/// `__builtin_abs`、`__compiletime_assert_…`）不走 `Function` 类型（codegen 按名字特殊分派，被调用者记成
/// `Local(名字)`）⇒ 不问：实测这些形宿主 gcc 全 `rc=0` 落产物，加上这道闸之前本站交 `E1155` 且 `rc=1`
/// ⇒ 那是本枚改坏的过拒。判据的唯一真源在 `crate::parser::is_intrinsic_callee`，这里不许另抄一份前缀。
fn d851_callee_needs_sentence(callee: &TypedExpr) -> bool {
    !d851_is_callable(callee)
        && !matches!(&callee.kind, ExprKind::Local(name)
            if crate::parser::is_intrinsic_callee(name))
}

/// 那句只问在**最内侧那一层非法应用**上：gcc 交了 `error_mark_node` 之后外层不再检查。
/// 实测 `int h(void){ return g()(2)("y"); }` gcc 只有一句（`1:44`，指着 `g()(2)` 的起点），
/// 本站修前两句（内层 `g()(2)` 与外层 `g()(2)("y")` 各一句）⇒ 同侧多一句，本站一并按实测收成一句。
fn d851_asked_deeper(callee: &TypedExpr) -> bool {
    match &callee.kind {
        ExprKind::Call if !callee.children.is_empty() => {
            let inner = &callee.children[0];
            d851_callee_needs_sentence(inner) || d851_asked_deeper(inner)
        },
        _ => false,
    }
}

/// 🔴 `D742` 的第二位读者用的名字账：本函数里声明过的**非 static** 名字（参数 + 各圈块作用域的局部，
/// 含函数内的 `extern` 声明）。递归圈与 `static_locals::collect_from_stmt` 同一圈口径，两圈不许各写一份。
fn d742_plain_local_names(f: &ast::FuncDecl) -> Vec<String> {
    let mut out: Vec<String> = f
        .params
        .iter()
        .filter_map(|p| p.name.as_ref().map(|n| n.name.to_string()))
        .collect();
    if let Some(b) = &f.body {
        d742_walk_block(&b.items, &mut out);
    }
    out
}

fn d742_walk_block(items: &[ast::BlockItem], out: &mut Vec<String>) {
    for item in items {
        match item {
            ast::BlockItem::Decl(Decl::Var(v)) => {
                if !v.is_static {
                    out.push(v.name.name.to_string());
                }
            },
            ast::BlockItem::Decl(_) => {},
            ast::BlockItem::Stmt(s) => d742_walk_stmt(s, out),
        }
    }
}

fn d742_walk_stmt(s: &ast::Stmt, out: &mut Vec<String>) {
    match s {
        ast::Stmt::Block { b, .. } => d742_walk_block(&b.items, out),
        ast::Stmt::If { then_, else_, .. } => {
            d742_walk_stmt(then_, out);
            if let Some(e) = else_ {
                d742_walk_stmt(e, out);
            }
        },
        ast::Stmt::While { body, .. } | ast::Stmt::Do { body, .. } => d742_walk_stmt(body, out),
        ast::Stmt::For { init, body, .. } => {
            if let Some(i) = init {
                d742_walk_stmt(i, out);
            }
            d742_walk_stmt(body, out);
        },
        ast::Stmt::Switch { cases, .. } => {
            for case in cases {
                d742_walk_block(&case.body.items, out);
            }
        },
        ast::Stmt::Label { stmt, .. } => d742_walk_stmt(stmt, out),
        _ => {},
    }
}

fn validate_expr(expr: &TypedExpr, diagnostics: &mut Vec<Diagnostic>, opts: ValidateOptions) {
    match expr.kind {
        ExprKind::Binary(op) => {
            let float = expr.children.iter().any(|e| is_float_ty(&e.ty));
            let vector = expr.children.iter().any(|e| is_vector_ty(&e.ty));
            let complex = expr.children.iter().any(|e| is_complex_ty(&e.ty));
            if float && !FLOAT_BINOPS.contains(&op) {
                diagnostics.push(Diagnostic::err(
                    "E1003",
                    format!("unsupported floating-point operation {:?}", op),
                    expr.span.clone(),
                ));
            }
            if vector && !is_supported_vector_binop(op, &expr.children) {
                diagnostics.push(Diagnostic::err(
                    "E1007",
                    format!("unsupported vector operation {:?}", op),
                    expr.span.clone(),
                ));
            }
            if complex && !COMPLEX_BINOPS.contains(&op) {
                diagnostics.push(Diagnostic::err(
                    "E1008",
                    format!("unsupported complex operation {:?}", op),
                    expr.span.clone(),
                ));
            }
        },
        ExprKind::Unary(op) => {
            if let Some(operand) = expr.children.first() {
                if is_float_ty(&operand.ty) && !FLOAT_UNOPS.contains(&op) {
                    diagnostics.push(Diagnostic::err(
                        "E1003",
                        format!("unsupported floating-point unary operation {:?}", op),
                        expr.span.clone(),
                    ));
                }
                if is_vector_ty(&operand.ty) && !VECTOR_UNOPS.contains(&op) {
                    diagnostics.push(Diagnostic::err(
                        "E1007",
                        format!("unsupported vector unary operation {:?}", op),
                        expr.span.clone(),
                    ));
                }
                if is_complex_ty(&operand.ty) && !COMPLEX_UNOPS.contains(&op) {
                    diagnostics.push(Diagnostic::err(
                        "E1008",
                        format!("unsupported complex unary operation {:?}", op),
                        expr.span.clone(),
                    ));
                }
            }
        },
        ExprKind::Assign if expr.children.len() >= 2 => {
            let lhs = &expr.children[0];
            let rhs = &expr.children[1];
            if is_vector_ty(&lhs.ty)
                && !is_vector_ty(&rhs.ty)
                && !matches!(
                    rhs.kind,
                    ExprKind::Aggregate
                        | ExprKind::Cast
                        | ExprKind::Binary(_)
                        | ExprKind::Unary(_)
                        | ExprKind::Call
                )
            {
                diagnostics.push(Diagnostic::err(
                    "E1007",
                    "vector assignment requires a vector initializer or compatible cast",
                    expr.span.clone(),
                ));
            }
            // 复数赋值: 允许 complex = complex, complex = scalar (隐式转换)
            // 只禁止 complex = vector 等不兼容类型
            // 🔴 `D1018`：赋值**左端**是 void（`*vp = 1`／`vp[i] = 1`）⇒ 宿主那句
            // «invalid use of void expression» 落**赋值符**（实测 N4 1:32、N7 1:23；两端都 void 的
            // N38 宿主交两句）。本站旧形是由 🟢 `D94` 的下标臂代答（那一臂不分「值被要不被要」
            // 一律硬错 ⇒ 过拒真程序），故这一问挪到赋值位、按实测重钉。
            if matches!(lhs.ty, ValueType::Void)
                && matches!(lhs.kind, ExprKind::Index | ExprKind::Dereference | ExprKind::Member(_))
            {
                diagnostics.push(Diagnostic::err(
                    "E1003",
                    "invalid use of void expression",
                    expr.span.clone(),
                ));
            }
            if is_complex_ty(&lhs.ty) && !is_complex_ty(&rhs.ty) && is_vector_ty(&rhs.ty) {
                diagnostics.push(Diagnostic::err(
                    "E1008",
                    "cannot assign vector to complex type",
                    expr.span.clone(),
                ));
            }
        },
        ExprKind::Conditional if expr.children.len() >= 3 => {
            let then_e = &expr.children[1];
            let else_e = &expr.children[2];
            if is_vector_ty(&expr.ty) && (!is_vector_ty(&then_e.ty) || !is_vector_ty(&else_e.ty)) {
                diagnostics.push(Diagnostic::err(
                    "E1007",
                    "vector conditional requires vector branches",
                    expr.span.clone(),
                ));
            }
            // pr30132.c: *t == 0.0 ? 0.0 : -*t 是实数 vs 复数
            let complex_ok = |ty: &ValueType| {
                is_complex_ty(ty)
                    || matches!(
                        ty,
                        ValueType::Integer { .. } | ValueType::Float { .. } | ValueType::Float128
                    )
            };
            if is_complex_ty(&expr.ty) && (!complex_ok(&then_e.ty) || !complex_ok(&else_e.ty)) {
                diagnostics.push(Diagnostic::err(
                    "E1008",
                    "complex conditional requires complex branches",
                    expr.span.clone(),
                ));
            }
        },
        // 🔴 `D851`：被调用的那枚东西不是函数/函数指针 ⇒ gcc 那句 `called object …`。
        // 实测（`.work_tmp/st_d851/b_forms.sh` + 宿主 gcc 15.3.0，`-std=gnu23` 与 `-std=gnu89` 两档逐形同判）：
        //   * `int x; x(1);`、`char *s; s(1);`、`double d; d(1);`、`typedef int T; T t; t(1);`、
        //     `void *p; p(1);`、`int arr[2]; arr(0);` ⇒ `error: called object ‘X’ is not a function or function pointer`；
        //   * 被调用者不是具名对象（`f()(2)`、`(3)(1)`）⇒ **同一句但不点名**；
        //   * 每一枚调用点各一句（`x(1); x(2);` ⇒ `1:28` 与 `1:34` 两句）；
        //   * 这一句**不是 permerror**：`-fpermissive` 与 `-std=gnu89` 两支都不降（同尺 P5 两档都 `rc=1`）。
        // 落点是**被调用者那一枚表达式自己**的 span（实测 gcc 的列跟着名字走）。
        // 反面（过拒控制，实测同尺 Q2/Q3/Q6/P6/P7/P8 全 `rc=0`）：函数指针、数组退化出的函数指针、
        //  casts 到函数指针、`(void)` 原型调用都不许问这一句 ⇒ 可调用形只有 `Function` 与
        // `Pointer(Function)` 两枚，其余**照 gcc 拒**（`Pointer(对象)` 也拒，实测 Q1）。
        ExprKind::Call if opts.c_call_typing && !expr.children.is_empty() => {
            let callee = &expr.children[0];
            if d851_callee_needs_sentence(callee) && !d851_asked_deeper(callee) {
                let who = match &callee.kind {
                    ExprKind::Local(name) => format!(" ‘{name}’"),
                    _ => String::new(),
                };
                let msg = format!("called object{who} is not a function or function pointer");
                diagnostics.push(Diagnostic::err("E1155", msg, callee.span.clone()));
            }
        },
        ExprKind::Index if opts.c_subscript_typing && expr.children.len() == 2 => {
            // D94（C11 6.5.2.1/1 + 6.3.2.1/2）：`E1[E2]` 严格等价于 `*((E1)+(E2))`。
            // 合法形只有三种口径 —— 一侧是「指向**完整对象类型**的指针 / 数组 / 向量」，
            // 另一侧是整数。这张判据站上之前不存在，基数不对时 dcc 照编照跑：
            //   * `(p + 1)[i]`（p 是 `int`）gcc 报 “subscripted value is neither array
            //     nor pointer nor vector”，dcc `rc=0` 且**运行时 SIGSEGV**（实测）；
            //   * `vp[i]`（`void *vp`）gcc 报 “invalid use of void expression”，dcc
            //     静默交一个按元素尺寸算错的值（实测 16266312 那种数量级）；
            //   * `fp[0]`（`void (*fp)(void)`）gcc 报 “subscripted value is pointer to
            //     function”，dcc 照收。
            // 判据必须**两侧对称**：反向下标 `i[p]` 是合法形（那句式子对合），只查
            // `children[0]` 会把 gcc 收的形拒掉。两枚指针同时出现自然落在整数侧那条
            // 判据里（没有整数一侧），与 gcc 的 “array subscript is not an integer” 同侧。
            let is_obj_ptr = |ty: &ValueType| {
                matches!(
                    ty,
                    ValueType::Pointer(inner)
                        if !matches!(**inner, ValueType::Void | ValueType::Function { .. })
                )
            };
            // 🔴 `D1018`：`void *` 也在**可下标**那一列 —— 宿主对它只交一枚警告（值被要时再由
            // 🟢 `D1003` 接上），本站旧臂把它算成「不是数组/指针/向量」= 多问一句、还把合法形硬拒。
            let is_subscriptable = |ty: &ValueType| {
                is_obj_ptr(ty)
                    || matches!(ty, ValueType::Pointer(inner) if matches!(**inner, ValueType::Void))
                    || matches!(ty, ValueType::Array(_, _) | ValueType::Vector(..))
            };
            let is_fn_ptr = |ty: &ValueType| {
                matches!(
                    ty,
                    ValueType::Pointer(inner) if matches!(**inner, ValueType::Function { .. })
                )
            };
            let is_index_ty = |ty: &ValueType| matches!(ty, ValueType::Integer { .. });
            let l = &expr.children[0];
            let r = &expr.children[1];
            // 具体理由先判（void / 函数指针），再判「两侧都不是可下标形」，
            // 最后判「整数那一侧不成」。
            // 🔴 `D1018`：`void *` 的下标**不在这里硬错** —— 宿主只在**值被要**的那一格交 🟢 `D1003`
            // 那两句（实测 `N1`/`N2`/`N10`/`N15`/`N16`/`N33`/`N39`：只求值不要值的位只交一枚
            // «dereferencing ‘void *’ pointer» 警告、`rc=0` 落产物），判据位在解析器 ⇒ 本站旧臂把
            // 合法形整条拒掉 = 过拒真程序。
            if is_fn_ptr(&l.ty) || is_fn_ptr(&r.ty) {
                diagnostics.push(Diagnostic::err(
                    "E1003",
                    "subscripted value is pointer to function",
                    expr.span.clone(),
                ));
            } else if !is_subscriptable(&l.ty) && !is_subscriptable(&r.ty) {
                diagnostics.push(Diagnostic::err(
                    "E1003",
                    "subscripted value is neither array nor pointer nor vector",
                    expr.span.clone(),
                ));
            } else if (is_subscriptable(&l.ty) && !is_index_ty(&r.ty))
                || (is_subscriptable(&r.ty) && !is_index_ty(&l.ty))
            {
                diagnostics.push(Diagnostic::err(
                    "E1003",
                    "array subscript has non-integer type",
                    expr.span.clone(),
                ));
            }
        },
        ExprKind::Cast => {
            if let Some(src) = expr.children.first() {
                let is_valid_vector_cast = is_supported_vector_cast(&src.ty, &expr.ty, &src.kind);
                let is_valid_complex_cast = is_supported_complex_cast(&src.ty, &expr.ty);
                if (is_float_ty(&src.ty) || is_float_ty(&expr.ty))
                    && !is_supported_float_cast(&src.ty, &expr.ty)
                {
                    diagnostics.push(Diagnostic::err(
                        "E1003",
                        "unsupported cast involving floating-point type",
                        expr.span.clone(),
                    ));
                }
                let cast_supported = is_valid_vector_cast || is_valid_complex_cast;
                if (is_vector_ty(&src.ty) || is_vector_ty(&expr.ty)) && !cast_supported {
                    diagnostics.push(Diagnostic::err(
                        "E1007",
                        "unsupported cast involving vector type",
                        expr.span.clone(),
                    ));
                }
                if (is_complex_ty(&src.ty) || is_complex_ty(&expr.ty)) && !cast_supported {
                    diagnostics.push(Diagnostic::err(
                        "E1008",
                        "unsupported cast involving complex type",
                        expr.span.clone(),
                    ));
                }
            }
        },
        ExprKind::Aggregate => {
            if let ValueType::Vector(_, max) = &expr.ty {
                if expr.children.len() > *max {
                    diagnostics.push(Diagnostic::err(
                        "E1007",
                        format!(
                            "vector initializer has {} elements but type holds {}",
                            expr.children.len(),
                            max
                        ),
                        expr.span.clone(),
                    ));
                }
            }
        },
        ExprKind::VaArg { .. }
            if !expr
                .children
                .first()
                .is_some_and(|ap| is_va_list_type(&ap.ty)) =>
        {
            diagnostics.push(Diagnostic::err(
                "E1005",
                "va_arg currently requires a va_list object",
                expr.span.clone(),
            ));
        },
        _ => {},
    }
    for child in &expr.children {
        validate_expr(child, diagnostics, opts);
    }
}

struct Lowering {
    diagnostics: Vec<Diagnostic>,
    /// Pre-scanned type definition map: name → resolved Type.
    /// Covers typedefs, struct/union/enum tags for Type::Named resolution.
    type_defs: HashMap<String, Type>,
    /// Static local 变量映射 (源名 -> mangled 名), 用于 Ident 解析。
    sl_map: crate::static_locals::StaticLocalMap,
    /// 当前正在降低的函数名 (用于 static local 解析)。
    current_func: Option<String>,
}

// IMPLEMENTATIONS FOR VALUE TYPES

impl ValueType {
    /// Compute the size in bytes of this type.
    pub fn size(&self) -> usize {
        let dm = crate::target::active_data_model();
        match self {
            Self::Void => 0,
            Self::Integer { bits, .. } => (*bits as usize).div_ceil(8),
            Self::Float { bits } => (*bits as usize).div_ceil(8),
            Self::Float128 => 16,
            Self::Pointer(_pointee) => dm.ptr as usize,
            Self::Array(elem, count) => elem.size().saturating_mul(count.unwrap_or(0)),
            Self::Aggregate { size, .. } => *size,
            Self::Function { .. } => dm.ptr as usize, // Function pointer
            Self::Vector(elem, len) => elem.size().saturating_mul(*len),
            Self::Complex(inner) => inner.size().saturating_mul(2),
            Self::Imaginary(inner) => inner.size(),
        }
    }

    /// Get alignment requirement in bytes.
    pub fn align(&self) -> usize {
        let dm = crate::target::active_data_model();
        match self {
            Self::Void => 1,
            Self::Integer { bits, .. } | Self::Float { bits } => {
                let bytes = (*bits as usize).div_ceil(8);
                bytes.min(8)
            },
            Self::Float128 => 16,
            Self::Pointer(_) => dm.ptr as usize,
            Self::Array(elem, _) => elem.align(),
            Self::Aggregate { .. } => 1,
            Self::Function { .. } => dm.ptr as usize,
            Self::Vector(elem, _) => elem.align(),
            Self::Complex(inner) => inner.align(),
            Self::Imaginary(inner) => inner.align(),
        }
    }

    /// Check if this is a signed integer type.
    pub fn is_signed(&self) -> bool {
        matches!(self, Self::Integer { signed: true, .. })
    }

    /// Check if this is an unsigned integer type.
    pub fn is_unsigned(&self) -> bool {
        matches!(self, Self::Integer { signed: false, .. })
    }

    /// Check if this is a floating point type.
    pub fn is_floating_point(&self) -> bool {
        matches!(self, Self::Float { .. })
    }

    /// Check if this is an integer type.
    pub fn is_integer(&self) -> bool {
        matches!(self, Self::Integer { .. })
    }

    /// Check if this is a pointer type.
    pub fn is_pointer(&self) -> bool {
        matches!(self, Self::Pointer(..))
    }

    /// Check if this is an aggregate type.
    pub fn is_aggregate(&self) -> bool {
        matches!(self, Self::Aggregate { .. })
    }

    /// Check if this is a vector type.
    pub fn is_vector(&self) -> bool {
        matches!(self, Self::Vector(..))
    }

    /// Check if this is a complex number type.
    pub fn is_complex(&self) -> bool {
        matches!(self, Self::Complex(..))
    }

    /// Check if this is a void type.
    pub fn is_void(&self) -> bool {
        matches!(self, Self::Void)
    }

    /// Get the bit width for scalar types.
    pub fn bit_width(&self) -> Option<u16> {
        match self {
            Self::Integer { bits, .. } => Some(*bits),
            Self::Float { bits } => Some(*bits),
            Self::Vector(elem, _) => elem.bit_width(),
            _ => None,
        }
    }

    /// Get element type for compound types.
    pub fn element_type(&self) -> Option<&ValueType> {
        match self {
            Self::Pointer(inner) => Some(inner),
            Self::Array(inner, _) => Some(inner),
            Self::Vector(inner, _) => Some(inner),
            Self::Complex(inner) => Some(inner),
            Self::Imaginary(inner) => Some(inner),
            _ => None,
        }
    }

    /// Check if two types are compatible for comparison operations.
    pub fn compatible_with(&self, other: &ValueType) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

// IMPLEMENTATION FOR TYPED EXPR

impl TypedExpr {
    /// Get byte representation size.
    pub fn bytes(&self) -> usize {
        self.ty.size()
    }

    /// Check if this expression is a constant.
    pub fn is_constant(&self) -> bool {
        matches!(self.kind, ExprKind::Constant)
    }

    /// Check if this is a literal value.
    pub fn is_literal(&self) -> bool {
        self.literal.is_some()
    }

    /// Get the literal value if this is a literal expression.
    pub fn literal_value(&self) -> Option<ExprLiteral> {
        self.literal.clone()
    }
}

// IMPLEMENTATION FOR EXPR LITERAL

impl ExprLiteral {
    /// Convert to i128 value.
    pub fn as_int(&self) -> i128 {
        match self {
            Self::Int(v) => *v,
            Self::Float(f) => f.as_f64() as i128,
            // 字符串按首字节值（C 里只用于常量折叠的退化情形）
            Self::Str(b) => b.first().copied().unwrap_or(0) as i128,
        }
    }

    /// Convert to f64 value.
    pub fn as_float(&self) -> f64 {
        match self {
            Self::Int(v) => *v as f64,
            Self::Float(v) => v.as_f64(),
            Self::Str(_) => 0.0,
        }
    }

    /// Check if this is an integer literal.
    pub fn is_int(&self) -> bool {
        matches!(self, Self::Int(_))
    }

    /// Check if this is a float literal.
    pub fn is_float(&self) -> bool {
        matches!(self, Self::Float(_))
    }
}

impl Lowering {
    fn lower_type(&mut self, ty: &Type, span: &Span) -> ValueType {
        match ty {
            Type::Void => ValueType::Void,
            Type::Bool => ValueType::Integer {
                bits: 1,
                signed: false,
            },
            Type::Char | Type::SChar => ValueType::Integer {
                bits: 8,
                signed: true,
            },
            Type::UChar | Type::Char8 => ValueType::Integer {
                bits: 8,
                signed: false,
            },
            Type::Char16 => ValueType::Integer {
                bits: 16,
                signed: false,
            },
            Type::Char32 => ValueType::Integer {
                bits: 32,
                signed: false,
            },
            Type::Short => ValueType::Integer {
                bits: 16,
                signed: true,
            },
            Type::UShort => ValueType::Integer {
                bits: 16,
                signed: false,
            },
            Type::Int | Type::Enum(_, _, _) | Type::Fract | Type::Accum => ValueType::Integer {
                bits: 32,
                signed: true,
            },
            Type::UInt => ValueType::Integer {
                bits: 32,
                signed: false,
            },
            Type::Long | Type::LongLong => ValueType::Integer {
                bits: 64,
                signed: true,
            },
            Type::ULong | Type::ULongLong => ValueType::Integer {
                bits: 64,
                signed: false,
            },
            Type::Int128 => ValueType::Integer {
                bits: 128,
                signed: true,
            },
            Type::UInt128 => ValueType::Integer {
                bits: 128,
                signed: false,
            },
            Type::BitInt { unsigned, .. } => ValueType::Integer {
                bits: (ty.size() * 8) as u16,
                signed: !*unsigned,
            },
            Type::Float => ValueType::Float { bits: 32 },
            Type::Double => ValueType::Float { bits: 64 },
            Type::LongDouble => ValueType::Float { bits: 128 },
            Type::Float128 => ValueType::Float128,
            Type::Ptr(inner) => ValueType::Pointer(Box::new(self.lower_type(&inner.base, span))),
            Type::Array(inner, size) => ValueType::Array(
                Box::new(self.lower_type(&inner.base, span)),
                match size {
                    ast::ArraySize::Const(n) => Some(*n),
                    ast::ArraySize::Var(expr) => {
                        // VLA: try constant evaluation for compile-time
                        // determinable sizes (e.g. int a[2 * 3])
                        match const_eval::eval(expr) {
                            Ok(n) if n >= 0 => Some(n as usize),
                            _ => {
                                self.diagnostics.push(Diagnostic::warn(
                                    "W1012",
                                    "variable-length array size not determinable at compile time",
                                    span.clone(),
                                ));
                                None
                            },
                        }
                    },
                },
            ),
            Type::Struct(name, _, _, _, _) => ValueType::Aggregate {
                name: name.to_string(),
                size: ty.size(),
                is_union: false,
            },
            Type::Union(name, _, _, _, _) => ValueType::Aggregate {
                name: name.to_string(),
                size: ty.size(),
                is_union: true,
            },
            Type::Func(ret, params) => ValueType::Function {
                ret: Box::new(self.lower_type(&ret.base, span)),
                params: params
                    .iter()
                    .map(|p| self.lower_type(&p.base, span))
                    .collect(),
            },
            Type::Vector(inner, n) => {
                ValueType::Vector(Box::new(self.lower_type(&inner.base, span)), *n)
            },
            Type::Complex(inner) => {
                ValueType::Complex(Box::new(self.lower_type(&inner.base, span)))
            },
            Type::Imaginary(inner) => {
                ValueType::Imaginary(Box::new(self.lower_type(&inner.base, span)))
            },
            Type::Atomic(inner) => self.lower_type(&inner.base, span),
            Type::Named(name) => {
                // Try to resolve through pre-scanned type definitions
                if let Some(resolved) = self.type_defs.get(name.as_str()).cloned() {
                    return self.lower_type(&resolved, span);
                }
                // Downgrade to warning: kernel code may have opaque types
                // that are never fully defined in the current TU.
                self.diagnostics.push(Diagnostic::warn(
                    "W1013",
                    format!("unresolved type '{}' in typed IR, assuming int", name),
                    span.clone(),
                ));
                ValueType::Integer {
                    bits: 32,
                    signed: true,
                }
            },
        }
    }

    fn lower_item(&mut self, item: &BlockItem) -> Option<TypedStmt> {
        match item {
            BlockItem::Stmt(stmt) => Some(self.lower_stmt(stmt)),
            BlockItem::Decl(Decl::Var(v)) => Some(TypedStmt {
                expressions: v
                    .init
                    .as_ref()
                    .map(|e| vec![self.lower_expr(e)])
                    .unwrap_or_default(),
                nested: Vec::new(),
                span: v.span.clone(),
            }),
            BlockItem::Decl(Decl::Func(f)) => Some(TypedStmt {
                expressions: Vec::new(),
                nested: f.body.as_ref().map_or_else(Vec::new, |b| {
                    b.items.iter().filter_map(|i| self.lower_item(i)).collect()
                }),
                span: f.span.clone(),
            }),
            BlockItem::Decl(_) => None,
        }
    }

    fn lower_stmt(&mut self, stmt: &Stmt) -> TypedStmt {
        let (expressions, nested, span) = match stmt {
            Stmt::Return { val, span } => (
                val.as_ref()
                    .map(|e| vec![self.lower_expr(e)])
                    .unwrap_or_default(),
                Vec::new(),
                span,
            ),
            Stmt::Expr { e, span } => (vec![self.lower_expr(e)], Vec::new(), span),
            Stmt::If {
                cond,
                then_,
                else_,
                span,
            } => {
                let mut nested = vec![self.lower_stmt(then_)];
                if let Some(other) = else_ {
                    nested.push(self.lower_stmt(other));
                }
                (vec![self.lower_expr(cond)], nested, span)
            },
            Stmt::While { cond, body, span } | Stmt::Do { cond, body, span } => {
                (vec![self.lower_expr(cond)], vec![self.lower_stmt(body)], span)
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                span,
            } => {
                let mut expressions = Vec::new();
                if let Some(e) = cond {
                    expressions.push(self.lower_expr(e));
                }
                if let Some(e) = step {
                    expressions.push(self.lower_expr(e));
                }
                let mut nested = Vec::new();
                if let Some(s) = init {
                    nested.push(self.lower_stmt(s));
                }
                nested.push(self.lower_stmt(body));
                (expressions, nested, span)
            },
            Stmt::Block { b, span } => {
                (Vec::new(), b.items.iter().filter_map(|i| self.lower_item(i)).collect(), span)
            },
            Stmt::Switch {
                expr, cases, span, ..
            } => (
                vec![self.lower_expr(expr)],
                cases
                    .iter()
                    .flat_map(|c| c.body.items.iter())
                    .filter_map(|i| self.lower_item(i))
                    .collect(),
                span,
            ),
            Stmt::GotoIndirect { expr, span } => (vec![self.lower_expr(expr)], Vec::new(), span),
            // C++ 零成本 EH: TypedStmt 是表达式导向的、无 kind 的中间层, 异常边
            // 不在这一层建模 (只有 x86_64 后端从 AST 生成代码时消费)。
            // 这里只保留语义载荷: 受保护调用降为其内部的调用表达式, 落地垫序言
            // 降为两个槽的写入表达式, 以便优化 pass 仍能看到副作用。
            Stmt::Invoke { call, span, .. } => {
                let inner = self.lower_stmt(call);
                (inner.expressions, inner.nested, span)
            },
            Stmt::EhLandingPad {
                object,
                selector,
                span,
                ..
            } => (vec![self.lower_expr(object), self.lower_expr(selector)], Vec::new(), span),
            Stmt::Label { stmt, span, .. } => (Vec::new(), vec![self.lower_stmt(stmt)], span),
            Stmt::AsmGoto { data, span } => {
                let crate::ast::AsmGotoPayload {
                    outputs, inputs, ..
                } = &**data;
                (
                    outputs
                        .iter()
                        .chain(inputs)
                        .map(|e| self.lower_expr(e))
                        .collect(),
                    Vec::new(),
                    span,
                )
            },
            Stmt::Break { span } | Stmt::Continue { span } | Stmt::Goto { span, .. } => {
                (Vec::new(), Vec::new(), span)
            },
            Stmt::Fallthrough { span } => (Vec::new(), Vec::new(), span),
        };
        TypedStmt {
            expressions,
            nested,
            span: span.clone(),
        }
    }

    fn lower_expr(&mut self, expr: &Expr) -> TypedExpr {
        let span = expr_span(expr);
        let mut ty = self.lower_type(&expr.ty(), &span);
        let mut literal = None;
        let (kind, children) = match expr {
            Expr::Int { v, .. } => {
                literal = Some(ExprLiteral::Int(*v));
                (ExprKind::Constant, Vec::new())
            },
            Expr::Char { v, .. } => {
                literal = Some(ExprLiteral::Int(*v));
                (ExprKind::Constant, Vec::new())
            },
            Expr::Float { c, .. } => {
                literal = Some(ExprLiteral::Float(*c));
                (ExprKind::Constant, Vec::new())
            },
            Expr::ComplexLit { imag, .. } => {
                // 虚数字面量: 常量 (虚部值; 实部 0)
                literal = Some(ExprLiteral::Float(*imag));
                (ExprKind::Constant, Vec::new())
            },
            Expr::ComplexIntLit { imag, .. } => {
                // 整型虚数字面量: 常量 (虚部整数; 实部 0)
                literal = Some(ExprLiteral::Int(*imag));
                (ExprKind::Constant, Vec::new())
            },
            Expr::Real { e, .. } | Expr::Imag { e, .. } => {
                // 实/虚部提取: 按一元运算降级 (profile 用途, 值透传)
                (ExprKind::Unary(UnOp::Plus), vec![self.lower_expr(e)])
            },
            Expr::String { data, .. } => {
                literal = Some(ExprLiteral::Str(data.clone()));
                (ExprKind::Constant, Vec::new())
            },
            Expr::Ident { name, .. } => {
                // Static local 名字解析: 源名 -> mangled 名
                let resolved_name = if let Some(ref func) = self.current_func {
                    self.sl_map
                        .resolve(func, &name.name)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| name.name.to_string())
                } else {
                    name.name.to_string()
                };
                (ExprKind::Local(resolved_name), Vec::new())
            },
            Expr::Binop { op, l, r, .. } => {
                (ExprKind::Binary(*op), vec![self.lower_expr(l), self.lower_expr(r)])
            },
            Expr::Unary { op, e, .. } => (ExprKind::Unary(*op), vec![self.lower_expr(e)]),
            Expr::Assign { l, r, .. } => {
                (ExprKind::Assign, vec![self.lower_expr(l), self.lower_expr(r)])
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => (
                ExprKind::Conditional,
                vec![
                    self.lower_expr(cond),
                    self.lower_expr(then_),
                    self.lower_expr(else_),
                ],
            ),
            Expr::Cast { e, .. } => (ExprKind::Cast, vec![self.lower_expr(e)]),
            Expr::Call { callee, args, .. } => {
                match callee.ty() {
                    Type::Func(ret, _) => ty = self.lower_type(&ret.base, &span),
                    Type::Ptr(inner) => {
                        if let Type::Func(ret, _) = &inner.base {
                            ty = self.lower_type(&ret.base, &span);
                        }
                    },
                    _ => {},
                }
                let mut children = vec![self.lower_expr(callee)];
                children.extend(args.iter().map(|e| self.lower_expr(e)));
                (ExprKind::Call, children)
            },
            Expr::Index { arr, idx, .. } => {
                (ExprKind::Index, vec![self.lower_expr(arr), self.lower_expr(idx)])
            },
            Expr::Member {
                expr: base,
                field,
                is_arrow,
                ..
            } => {
                let aggregate = if *is_arrow {
                    match base.ty() {
                        Type::Ptr(inner) | Type::Array(inner, _) => inner.base.clone(),
                        other => other,
                    }
                } else {
                    base.ty()
                };
                if let Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) =
                    aggregate
                {
                    if let Some((found, _)) = ast::find_field(&fields, &field.name) {
                        ty = self.lower_type(&found.ty, &field.span);
                    } else if !fields.is_empty() {
                        // 降级为 warning: 内核复杂头文件中结构体可能不完整
                        // C 那一侧「记录完整而成员不在名册」已由解析器硬答 (`E1160`, 🟢 `D865`) ⇒ 这里只剩兜底.
                        self.diagnostics.push(Diagnostic::warn(
                            "W1009",
                            format!(
                                "unknown aggregate member '{}' (incomplete struct?)",
                                field.name
                            ),
                            field.span.clone(),
                        ));
                    }
                } else {
                    // 降级为 warning: 内核代码中隐式函数声明返回 int,
                    // 但后续可能对其结果做成员访问 (如 rcu_dereference(p)->x).
                    // 硬错误会阻断整个 TU 编译, 降级后 codegen 按 int 处理.
                    self.diagnostics.push(Diagnostic::warn(
                        "W1010",
                        "member access on non-struct/union type (implicit declaration?)",
                        span.clone(),
                    ));
                }
                (ExprKind::Member(field.name.to_string()), vec![self.lower_expr(base)])
            },
            Expr::AddrOf { e, .. } => (ExprKind::Address, vec![self.lower_expr(e)]),
            Expr::Deref { e, .. } => {
                match e.ty() {
                    Type::Ptr(inner) | Type::Array(inner, _) => {
                        ty = self.lower_type(&inner.base, &span);
                    },
                    _ => {
                        // 降级为 warning: 隐式声明函数返回 int 但被解引用
                        // (如 NODE_DATA(nid)->x). 阻断编译不利于内核构建.
                        self.diagnostics.push(Diagnostic::warn(
                            "W1004",
                            "dereference of non-pointer type (implicit declaration?)",
                            span.clone(),
                        ));
                    },
                }
                (ExprKind::Dereference, vec![self.lower_expr(e)])
            },
            Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. } => {
                // 自增/自减降级为等价的 `x = x ± 1`, 与手写的 `i = i + 1` 产生
                // 形状一致的 2-子节点 `Assign`, 从而复用后端已验证的赋值 lowering。
                // 旧实现把 `++/--` 降级成只含操作数的 1-子节点 `Assign[operand]`,
                // 既丢失了 ±1 方向, 又让要求 children>=2 的 aarch64/riscv64 后端
                // 直接 E0312 "unsupported IR expression: Assign" 编译失败 (for 步进
                // `i++` 因此不可用)。
                // 方向判据取自外层 `expr` (非已重绑为操作数的 `e`); Assign 节点返回
                // 右值 (= 新值), 故 `++i` 与丢弃值的 `i++` (for 步进) 语义正确。
                let is_inc = matches!(expr, Expr::PostInc { .. } | Expr::PreInc { .. });
                // 后缀 `x++` 的值是**旧值**，前缀 `++x` 是新值。原先两者都降成
                // `Assign(x, x±1)`（值 = 新值），于是 `b = a++` 得 6、
                // `arr[i++] = 7` 写到 index 1 —— 全是静默错值。
                // 这里对后缀再包一层反向算术把值拉回旧值：
                //   `x++` ≡ `(x = x + 1) - 1`
                //   `x--` ≡ `(x = x - 1) + 1`
                // 纯算术改写，无临时变量，因此不需要新 ExprKind（也就不会波及
                // aarch64/x86_64 的 Assign 处理）。指针/unsigned 下精确；
                // 浮点在 |x| 远大于 1 时可能丢 1（C 里这种写法本就少见）。
                let is_post = matches!(expr, Expr::PostInc { .. } | Expr::PostDec { .. });
                let operand = self.lower_expr(e);
                let one = TypedExpr {
                    ty: operand.ty.clone(),
                    kind: ExprKind::Constant,
                    children: Vec::new(),
                    span: span.clone(),
                    literal: Some(ExprLiteral::Int(1)),
                    quals: QualifierFlags::NONE,
                };
                let bop = if is_inc { ast::BinOp::Add } else { ast::BinOp::Sub };
                let rhs = TypedExpr {
                    ty: ty.clone(),
                    kind: ExprKind::Binary(bop),
                    children: vec![operand.clone(), one.clone()],
                    span: span.clone(),
                    literal: None,
                    quals: QualifierFlags::NONE,
                };
                let assign_children = vec![operand, rhs];
                let assign = TypedExpr {
                    ty: ty.clone(),
                    kind: ExprKind::Assign,
                    children: assign_children.clone(),
                    span: span.clone(),
                    literal: None,
                    quals: QualifierFlags::NONE,
                };
                if is_post {
                    // 后缀: 把新值再算回旧值
                    let undo = if is_inc { ast::BinOp::Sub } else { ast::BinOp::Add };
                    (ExprKind::Binary(undo), vec![assign, one])
                } else {
                    (ExprKind::Assign, assign_children)
                }
            },
            Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
                (ExprKind::Aggregate, lower_inits(self, inits))
            },
            Expr::StmtExpr { block, .. } => (
                ExprKind::ControlFlow,
                block
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        BlockItem::Stmt(Stmt::Expr { e, .. }) => Some(self.lower_expr(e)),
                        BlockItem::Decl(Decl::Var(v)) => {
                            // Preserve local variable initializers
                            v.init.as_ref().map(|e| self.lower_expr(e))
                        },
                        BlockItem::Stmt(other) => {
                            // Lower other statements and collect their
                            // expressions (e.g. conditions, nested flows)
                            let typed = self.lower_stmt(other);
                            if typed.expressions.is_empty() {
                                None
                            } else {
                                // Wrap nested stmt as a control-flow child
                                Some(TypedExpr {
                                    ty: ValueType::Void,
                                    kind: ExprKind::ControlFlow,
                                    children: typed.expressions,
                                    span: typed.span,
                                    literal: None,
                                    quals: QualifierFlags::NONE,
                                })
                            }
                        },
                        _ => None,
                    })
                    .collect(),
            ),
            Expr::Comma { l, r, .. } => {
                (ExprKind::ControlFlow, vec![self.lower_expr(l), self.lower_expr(r)])
            },
            Expr::VaArg { ap, ref ty, .. } => {
                // 支持简单标识符和结构体成员访问 (如 state->ap)
                let ap_name = match ap.as_ref() {
                    Expr::Ident { name, .. } => name.name,
                    // 结构体成员访问: 使用成员名作为近似标识
                    Expr::Member { field, .. } => field.name,
                    _ => String::new().into(),
                };
                (
                    ExprKind::VaArg {
                        ap: ap_name.to_string(),
                        arg_ty: self.lower_type(ty, &span),
                    },
                    vec![self.lower_expr(ap)],
                )
            },
            Expr::VaArgPack { .. } => (ExprKind::ControlFlow, Vec::new()),
            Expr::SizeofTy { ty: ref sty, .. } => {
                literal = Some(ExprLiteral::Int(sty.size() as i128));
                (ExprKind::SizeAlignOffset, Vec::new())
            },
            Expr::AlignofTy { ty: ref aty, .. } => {
                literal = Some(ExprLiteral::Int(aty.align() as i128));
                (ExprKind::SizeAlignOffset, Vec::new())
            },
            Expr::Offsetof {
                ty: ref oty,
                ref data,
                ..
            } => {
                let off = crate::const_eval::eval_offsetof(oty, &data.member);
                literal = Some(ExprLiteral::Int(off as i128));
                (ExprKind::SizeAlignOffset, Vec::new())
            },
            Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => {
                (ExprKind::SizeAlignOffset, vec![self.lower_expr(e)])
            },
            Expr::AsmExpr { .. } | Expr::LabelAddr { .. } => (ExprKind::Opaque, Vec::new()),
        };
        TypedExpr {
            ty,
            kind,
            children,
            span,
            literal,
            quals: QualifierFlags::NONE,
        }
    }
}

fn lower_inits(cx: &mut Lowering, inits: &[InitItem]) -> Vec<TypedExpr> {
    inits
        .iter()
        .flat_map(|item| match item {
            InitItem::Expr(e) => vec![cx.lower_expr(e)],
            InitItem::Designated { designator, value } => {
                let mut out = Vec::new();
                if let ast::Designator::Index(index) = &**designator {
                    out.push(cx.lower_expr(index));
                }
                out.push(cx.lower_expr(value));
                out
            },
        })
        .collect()
}

/// 检查表达式是否是合法的取址目标 (即 &expr 能产生静态初始化器).
/// 覆盖: ident, arr[const][const]..., compound_lit, member chains.
fn is_addr_target_ok(e: &Expr, names: &D742Names) -> bool {
    match e {
        Expr::Ident { .. } | Expr::String { .. } => true,
        Expr::Index { arr, idx, .. } => {
            is_addr_target_ok(arr, names) && const_eval::eval(idx).is_ok()
        },
        Expr::Member { expr, .. } => is_addr_of_member_ok(expr, names),
        // 上游：C11 6.5.3.2p3 `&*E` ≡ `E`。内核 `sysrq_key_table[]` 的元素是
        // `&(*(const struct sysrq_key_op *)((void *)0))`（配置关闭时的占位），
        // 合法性与 `E` 自身一致。const_eval 已能折叠时走不到这里，
        // 保留此臂让 `&*<地址常量链>` 与 `<地址常量链>` 同判定。
        // D742 名册必须随递归传下去：`is_static_initializer` 的三档判据在本仓
        // 是按名册查的，丢掉它就会把 `int g; int *p = &g;` 与未声明名混为一格。
        Expr::Deref { e, .. } => is_static_initializer(e, names),
        Expr::CompoundLit { inits, .. } => inits.iter().all(|item| match item {
            InitItem::Expr(e) => is_static_initializer(e, names),
            InitItem::Designated { value, .. } => is_static_initializer(value, names),
        }),
        _ => false,
    }
}

/// `D734` 唯一一座：这一枚表达式**作为值**用掉时，里面是否吃进了一枚复合字面量的值。
/// 三条分界全是实测出来的（`.work_tmp/st_d734/b/`：一本/四本/五本 gcc 拒、二本/六本 gcc 收）：
/// - 裸复合字面量当值读 ⇒ 不是常量表达式。同一枚类型那一格早在解析侧折成了初始化列（`D730`）、
///   指针吃数组那一格折成了 `&`（`D735`），所以走到这里还是一枚裸字面量的，正是 gcc 拒的那一枚
///   （`long v = (int){7};`）；类型同一枚（`int v = (int){7};`）已经不再是这个形状。
/// - 值位算子（加减乘除/一元/ cast / 下标 / 成员 / `?:` / 逗号）里的字面量同样被取值 ⇒ 递归进去。
/// - `&`、`sizeof`、`alignof`、`offsetof` 是不求值操作数 ⇒ 屏障；标识符、调用那两格另有归属。
fn d734_eats_cl_value(e: &Expr) -> bool {
    match e {
        Expr::CompoundLit { .. } => true,
        Expr::Binop { l, r, .. } => d734_eats_cl_value(l) || d734_eats_cl_value(r),
        Expr::Unary { e: x, .. } => d734_eats_cl_value(x),
        Expr::Cast { e: x, .. } => d734_eats_cl_value(x),
        Expr::Index { arr, idx, .. } => d734_eats_cl_value(arr) || d734_eats_cl_value(idx),
        Expr::Member { expr, .. } => d734_eats_cl_value(expr),
        Expr::Cond {
            cond, then_, else_, ..
        } => d734_eats_cl_value(cond) || d734_eats_cl_value(then_) || d734_eats_cl_value(else_),
        Expr::Comma { l, r, .. } => d734_eats_cl_value(l) || d734_eats_cl_value(r),
        _ => false,
    }
}

/// `D744`：初值里有没有一枚花括号组（语句表达式 `({...})`）。
/// gcc 那句是**语法**句，一旦落下就不再问「这枚初值是不是链接期常量」（实测
/// `.work_tmp/st_d744/b/c3.sh` 的 X1..X9：全部只交 braced-group 那一句）⇒
/// parser 已逐枚各一句，本枚声明的 E1006 让位，不许叠第二句。
/// 只查表达式树，不进语句表达式的块：命中那一枚本身即是答案。
fn d744_has_braced_group(e: &Expr) -> bool {
    match e {
        Expr::StmtExpr { .. } => true,
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Char { .. }
        | Expr::Ident { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::LabelAddr { .. }
        | Expr::VaArgPack { .. } => false,
        Expr::Real { e: x, .. }
        | Expr::Imag { e: x, .. }
        | Expr::Unary { e: x, .. }
        | Expr::Cast { e: x, .. }
        | Expr::SizeofExpr { e: x, .. }
        | Expr::AlignofExpr { e: x, .. }
        | Expr::AddrOf { e: x, .. }
        | Expr::Deref { e: x, .. }
        | Expr::PostInc { e: x, .. }
        | Expr::PostDec { e: x, .. }
        | Expr::PreInc { e: x, .. }
        | Expr::PreDec { e: x, .. }
        | Expr::Member { expr: x, .. }
        | Expr::VaArg { ap: x, .. } => d744_has_braced_group(x),
        Expr::Binop { l, r, .. }
        | Expr::Assign { l, r, .. }
        | Expr::Comma { l, r, .. }
        | Expr::Index { arr: l, idx: r, .. } => {
            d744_has_braced_group(l) || d744_has_braced_group(r)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            d744_has_braced_group(cond)
                || d744_has_braced_group(then_)
                || d744_has_braced_group(else_)
        },
        Expr::Call { callee, args, .. } => {
            d744_has_braced_group(callee) || args.iter().any(d744_has_braced_group)
        },
        Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
            inits.iter().any(|item| match item {
                InitItem::Expr(e) => d744_has_braced_group(e),
                InitItem::Designated { value, .. } => d744_has_braced_group(value),
            })
        },
        Expr::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            outputs
                .iter()
                .chain(inputs.iter())
                .any(d744_has_braced_group)
        },
        Expr::Offsetof { data, .. } => data.indices.iter().any(|x| d744_has_braced_group(x)),
    }
}

/// 花括号初值列里的一枚元素：裸复合字面量直接落在列上 gcc **收**
/// （`int arr[2] = { (int){1}, 2 };`）⇒ 只往下查它自己带的那一列；
/// 列里再套运算才是落点（`struct T t = { (int){1} + 1 };` 那句落在这一整枚元素上）。
fn d734_elem_offense(item: &InitItem) -> Option<&Expr> {
    let e = match item {
        InitItem::Expr(e) => e,
        InitItem::Designated { value, .. } => value,
    };
    if let Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } = e {
        return inits.iter().find_map(d734_elem_offense);
    }
    d734_eats_cl_value(e).then_some(e)
}

/// `D748`：一枚**逗号表达式**落在文件作用域初值的值位 ⇒ gcc 整枚拒
/// （`int v = (1, 2);` 都拒，实测 `.work_tmp/st_d748/b/c1.sh` 一本 14 形）。
/// **界与 `D734` 同一张表量出来**：`sizeof`/`__alignof__` 是不求值操作数 ⇒ 屏障
/// （`int v = sizeof (1, 2);`、`int v = __alignof__ ((1, 2));` gcc **收**，实测 `c2.sh` B1/B2）；
/// 值位算子（`+`/一元/cast/下标/成员/`?:` 两臂/逗号两臂）都要递归进去（N1..N6、N11..N15 全在这几臂上，
/// `?:` 两臂都问：`1 ? (1, 2) : 3` 与 `0 ? 1 : (1, 2)` gcc 都拒）。
/// **花括号列的元素位不在本站射程**，而且不许顺手加进来：实测把这一问下钻进列里 ⇒
/// `struct S { int a; }; struct S s = { 1, (2, 3) };` 与 `int arr[1] = { 1, (2, 3) };` 被本站判死，
/// 而 gcc 只交一句 `excess elements` 的**警告**、`rc=0` 落产物（`.work_tmp/st_d748/b/post_c3.log` E1/E2）——
/// gcc 那里「装不下的元素根本不求值」⇒ 那一格要的是**列的宽度**这一问，另登一枚 ⚪，不在这里混着收。
pub(crate) fn d748_eats_comma_value(e: &Expr) -> bool {
    match e {
        Expr::Comma { .. } => true,
        Expr::Binop { l, r, .. } => d748_eats_comma_value(l) || d748_eats_comma_value(r),
        Expr::Unary { e: x, .. } => d748_eats_comma_value(x),
        Expr::Cast { e: x, .. } => d748_eats_comma_value(x),
        Expr::Index { arr, idx, .. } => d748_eats_comma_value(arr) || d748_eats_comma_value(idx),
        Expr::Member { expr, .. } => d748_eats_comma_value(expr),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            d748_eats_comma_value(cond)
                || d748_eats_comma_value(then_)
                || d748_eats_comma_value(else_)
        },
        _ => false,
    }
}

/// `D752`：花括号列在**这一层**装得下几枚。实测 gcc 对装不下的元素根本不求值
/// （`int arr[2] = { 1, 2, (3, 4) };` 只交 `excess elements` 的**警告**、`rc=0` 落产物），
/// 所以那一枚不许问。折不出容量 ⇒ 这一层一枚都不问（宁可少拒，按实测另登，不许猜）。
/// 数组的 `Const(0)` 是 C 的「推导长度」（`int arr[] = { … }`）⇒ 容量 = 列的元素数（实测 Q1/Q11 都拒）。
fn d752_capacity(ty: &Type, n_inits: usize) -> Option<usize> {
    match ty {
        Type::Array(_, ast::ArraySize::Const(0)) => Some(n_inits),
        Type::Array(_, ast::ArraySize::Const(n)) => Some(*n),
        Type::Struct(_, fields, ..) | Type::Union(_, fields, ..) => Some(fields.len()),
        _ => None,
    }
}

/// 列里第 `idx` 枚元素对应的**对象类型**（下钻一层要用它的容量）。
/// 指定初始化器按名字认成员，位置的那枚按序号认；折不出 ⇒ `None` ⇒ 那一枚不下钻。
fn d752_elem_ty(ty: &Type, idx: usize, field_name: Option<&str>) -> Option<Type> {
    match ty {
        Type::Array(q, _) => Some(q.base.clone()),
        Type::Struct(_, fields, ..) | Type::Union(_, fields, ..) => match field_name {
            Some(nm) => fields.iter().find(|f| f.name == nm).map(|f| f.ty.clone()),
            None => fields.get(idx).map(|f| f.ty.clone()),
        },
        _ => None,
    }
}

/// `D752`：列里**逐枚各一问**，落点是吃到逗号的那一枚元素自己的起点（实测
/// `int arr[2] = { 1, (2, 3) };` ⇒ gcc `1:19`；`{ {1,2}, {(3,4),5} }` ⇒ `1:27` 正是最内层那枚）。
/// 🟢 `D748` 的值位 walk 在此处是**第二枚**列侧读者：一层的「这枚元素吃不吃逗号」还是那一问，
/// 本站只添「装不装得下」与「逐枚各落一句」两格。
fn d752_offense_spans(ty: &Type, init: &Expr, out: &mut Vec<Span>) {
    let inits = match init {
        Expr::InitList { inits, .. } => inits,
        _ => {
            if d748_eats_comma_value(init) {
                out.push(expr_span(init));
            }
            return;
        },
    };
    let Some(cap) = d752_capacity(ty, inits.len()) else {
        return;
    };
    for (idx, item) in inits.iter().enumerate() {
        let (value, field_name, designated) = match item {
            InitItem::Expr(e) => (e, None, false),
            InitItem::Designated { designator, value } => match &**designator {
                ast::Designator::Field(id) => (value, Some(id.name.as_str()), true),
                _ => (value, None, true),
            },
        };
        // 位置那一种装不下 ⇒ gcc 不求值；**指定**的那一种实测照问（`int arr[2] = { [3] = (1, 2) };`
        // 那句仍交，只是另带一句越界，那句归 ⚪）
        if !designated && idx >= cap {
            continue;
        }
        if matches!(value, Expr::InitList { .. }) {
            match d752_elem_ty(ty, idx, field_name) {
                Some(et) => d752_offense_spans(&et, value, out),
                None => continue,
            }
            continue;
        }
        if d748_eats_comma_value(value) {
            out.push(expr_span(value));
        }
    }
}

/// `D823`：`E1006` 那句的**唯一**发射位（一句一抄本、一枚码一处分配）。文件作用域那一圈与
/// 块作用域 `static` 那一圈都叫它，两圈答的是同一问，不许各写一份字面。
fn e1006_emit(cx: &mut Lowering, spans: Vec<Span>) {
    for span in spans {
        cx.diagnostics.push(Diagnostic::err(
            "E1006",
            "initializer element is not constant".to_string(),
            span,
        ));
    }
}

/// `D823` 的读物：文件作用域那些 `_Thread_local` 对象的名字。实测判据的轴是**被取址者**有没有
/// TLS 存储期，不是取址方自己的存储期：`extern int ext; _Thread_local int *p = &ext;` 与
/// `static int loc = 9; _Thread_local int *p = &loc;` gcc 都收（🟢 `D822` 刚收那一格），
/// 而 `int ta` 换成 `_Thread_local int ta` 后同一形一律拒。块作用域 `static _Thread_local` 的名字
/// 另有按函数分圈的那一本（🟢 `D829` 的 `d829_tls_names_by_function`）—— 这一本只认文件作用域。
fn d823_tls_object_names(decls: &[Decl]) -> HashSet<String> {
    decls
        .iter()
        .filter_map(|d| match d {
            Decl::Var(v) if v.is_thread_local => Some(v.name.name.to_string()),
            _ => None,
        })
        .collect()
}

/// `D829`：块作用域 `_Thread_local static` 的名字按**所属函数**分圈。判据的轴仍是「被取址者有没有
/// TLS 存储期」，但块作用域的名字只在**它自己那枚函数**里算数：实测
/// `int x; void g(void){ _Thread_local static int x; } void f(void){ static int *p = &x; }`
/// gcc 收 —— 并集会把这一形判死。名字取 `source_name`：本问的 walk 读的是 AST 初值，
/// `const_eval` 折出的 `Addr { name }` 还是源码那一枚名字，没有走 mangle。
fn d829_tls_names_by_function(
    map: &crate::static_locals::StaticLocalMap,
) -> HashMap<String, HashSet<String>> {
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    for info in map.iter_all() {
        if info.is_thread_local {
            out.entry(info.owner_func.clone())
                .or_default()
                .insert(info.source_name.clone());
        }
    }
    out
}

/// `D823`：这一枚初值（或聚合体里的那一枚元素）折出来是不是一枚 **rooted 在 TLS 对象上**的地址。
/// 落点按实测取「整枚初值／该元素自己的起点」，与 gcc 那一句的 caret 同位（`&ta`、`ta` 退化、
/// `&ta[2]`、`&ta + 1`、`(long)&ta`、`(int*)(char*)&ta`、`void *v = &ta`、成员链、嵌套花括号里
/// 的那一枚元素，逐形量于 `.work_tmp/st_d823/b/`）。
/// 只剥 cast 与指针加减两圈：`sizeof(&ta)`/`typeof(&ta)` 那一圈不求值（gcc 收，实测 `int n = sizeof(&ta);`
/// 两侧同过），`?:` 那一格本站已有归属（同句异位另登），值位读一枚 TLS 标量那一格归 🔴 `D742`。
fn d823_tls_addr_spans(init: &Expr, tls: &HashSet<String>, out: &mut Vec<Span>) {
    if let Expr::InitList { inits, .. } = init {
        for item in inits {
            let value = match item {
                InitItem::Expr(e) => e,
                InitItem::Designated { value, .. } => value,
            };
            d823_tls_addr_spans(value, tls, out);
        }
        return;
    }
    if d823_addr_is_tls(init, tls) {
        out.push(d823_offense_span(init));
    }
}

/// gcc 那句落在**这一枚初值（元素）自己的最左 token** 上：`&ta + 1` 与 `&ta[1] + 1` 都落在 `&`，
/// `(long)&ta` 落在 cast 的 `(`（实测 `.work_tmp/st_d823/b/`）。本站把指针加减折成了合成节点
/// （🟢 `D743` 那一圈），合成的那一枚带的是偏移那枚的 span ⇒ 直接取整枚的 span 会异位，
/// 所以这一问的读者自己走一遍地址那一圈取最左。
fn d823_offense_span(e: &Expr) -> Span {
    let mut best = expr_span(e);
    for sub in d823_addr_chain(e) {
        let s = expr_span(sub);
        if (s.line, s.col) < (best.line, best.col) {
            best = s;
        }
    }
    best
}

/// 地址那一圈的可达子枚（与 `d823_addr_is_tls` 的剥法同一圈，两枚不许各写一份）。
fn d823_addr_chain(e: &Expr) -> Vec<&Expr> {
    let mut out = vec![e];
    match e {
        // `Cast`／`Index` 两臂量过又撤了：腿 L7b/L8 撤掉它们，七本全绿 ⇒ cast 与下标那一圈
        // `const_eval` 本来就折进 `ConstValue::Addr`，整枚那一眼已经走到 ⇒ 留着就是空臂。
        Expr::AddrOf { e, .. } | Expr::Deref { e, .. } => out.extend(d823_addr_chain(e)),
        Expr::Member { expr, .. } => out.extend(d823_addr_chain(expr)),
        Expr::Binop {
            op: BinOp::Add | BinOp::Sub,
            l,
            r,
            ..
        } => {
            out.extend(d823_addr_chain(l));
            out.extend(d823_addr_chain(r));
        },
        _ => {},
    }
    out
}

/// 地址那一圈的根：整枚与它剥出来的每一枚子枚都拿去折一遍（数组退化／`&a[i]`／成员偏移折成
/// `ConstValue::Addr { name, .. }`），名字落在 TLS 名册上就是这一问。
fn d823_addr_is_tls(e: &Expr, tls: &HashSet<String>) -> bool {
    d823_addr_chain(e).into_iter().any(|sub| {
        matches!(
            const_eval::eval_full(sub, false),
            Ok(const_eval::ConstValue::Addr { ref name, .. }) if tls.contains(name)
        )
    })
}

/// gcc 那句 `initializer element is not constant` 的落点：整枚初值本身，
/// 或第一枚吃到值位复合字面量的元素。
fn d734_offense(init: &Expr) -> Option<&Expr> {
    if let Expr::InitList { inits, .. } = init {
        return inits.iter().find_map(d734_elem_offense);
    }
    d734_eats_cl_value(init).then_some(init)
}

/// 🔴 `D742` 的名册：文件作用域初值里「一枚名字**取值**算不算链接期常量」。
/// 判据的轴不是「类型是标量还是指针」，而是「这个名字在 gcc 眼里带不带常量值」——
/// 实测（`.work_tmp/st_d742/b/c1.sh` 的 A 组 + X 组，宿主 gcc 15.3.0）：
///   * 可取值 ⇒ `enum { E = 3 }; int v = E;`、`const int k = 1; int v = k;`、`static const int k = 4; int v = k;`、
///     C23 `constexpr int c = 7; int v = c;`（宏那形预处理就折成字面量，不经这张表）⇒ gcc `rc=0` 落产物；
///   * 不可取值 ⇒ `int g; int h = g;`、`int g = 5; int h = g + 1;`、`extern int e; int v = e;`、`int h = -g;`、
///     `long v = (long)g;`、`int arr[2] = { g, 1 };`、`struct S s = { g };`、`int v = (1, g);` ⇒ gcc 一句
///     `initializer element is not constant`、`rc=1` 不落产物；本站修前一律静默 `rc=0` **落产物** ⇒ 坏 `.o` 那一格；
///   * 退化出的**地址**照收 ⇒ 函数名（`int (*fp)(void) = f;`）与数组名（`extern char msg[]; char *p = msg;`）；
///   * 名字根本不在这份名册里（未声明名那一族）⇒ 本枚不问，那一格归 🔴 `D828`。
#[derive(Default, Clone)]
pub struct D742Names {
    /// 可以被**取值**的名字（枚举常量 + 自己的初值折成常量、且带 `const`、不带 `volatile`、非 `extern` 的对象）
    value: HashSet<String>,
    /// 退化即地址常量的名字（函数名 + 数组类型对象名）
    addr: HashSet<String>,
    /// 这份 TU 里**声明过**的全部名字：不在表里 ⇒ 本枚闭嘴（那一格归未声明名）
    declared: HashSet<String>,
}

/// 名册一座：整枚 TU 先收一遍（与 🟢 `D823` 的 `d823_tls_object_names` 同一位口径 —— 这一问要答在
/// **别枚**声明的初值里，而 `is_static_initializer` 自己拿不到符号表）。
fn d742_names(decls: &[Decl]) -> D742Names {
    let mut out = D742Names::default();
    for d in decls {
        match d {
            Decl::Func(f) => {
                out.declared.insert(f.name.name.to_string());
                out.addr.insert(f.name.name.to_string());
            },
            Decl::EnumDef(e) => {
                for (name, _) in &e.variants {
                    out.declared.insert(name.name.to_string());
                    out.value.insert(name.name.to_string());
                }
            },
            Decl::Var(v) => {
                out.d742_add_var(&v.name.name, &v.ty, v.quals, v.init.as_ref(), v.is_extern)
            },
            _ => {},
        }
    }
    out
}

impl D742Names {
    /// 一枚对象名进名册：数组名退化即**地址**（实测 `extern char msg[]; char *p = msg;` gcc 收）；
    /// 非 `const` 的对象名一律不进 `value`（实测 `int g = 5; int h = g;` gcc 拒 —— 值不是链接期常量）；
    /// 带 `const`、不带 `volatile` 且自己的初值折成常量才配**取值**。
    fn d742_add_var(
        &mut self,
        name: &str,
        ty: &Type,
        quals: QualifierFlags,
        init: Option<&Expr>,
        is_extern: bool,
    ) {
        self.declared.insert(name.to_string());
        if matches!(ty, Type::Array(..)) {
            self.addr.insert(name.to_string());
            return;
        }
        if is_extern {
            return;
        }
        if !quals.contains(QualifierFlags::CONST) || quals.contains(QualifierFlags::VOLATILE) {
            return;
        }
        if let Some(e) = init {
            if const_eval::eval(e).is_ok() {
                self.value.insert(name.to_string());
            }
        }
    }
}

/// 🔴 `D742` 第二座位：块作用域 `static` 的名册 = 文件作用域那本**再按本函数的遮蔽改一遍**
/// （必须改而不是并：`int g = 1; void f(void){ static int g; static int h = g; }` gcc 拒）。
/// 本函数的非 static 名字（auto 局部/参数/块内 `extern`）只进 `declared`，同时把文件级的
/// `value`/`addr` 抹掉（`const int k = 1; void f(void){ int k; static int h = k; }` gcc 拒）。
///
/// 三件套（apply/mark/restore）取代了从前「`self.clone()` 再改」那两枚方法：
/// `clone` 是每函数一次整表复制，`core.i` 上 840 个函数 × 上万名字全落在
/// `RawTable::clone` 的 memmove 里。
fn d742_apply_function(
    d742: &mut D742Names,
    saved: &mut Vec<(String, u8)>,
    mine: Option<&Vec<crate::static_locals::StaticLocalInfo>>,
    plain: Option<&Vec<String>>,
) {
    if let Some(mine) = mine {
        for info in mine {
            let name = info.source_name.as_str();
            d742_mark(d742, saved, name);
            d742.value.remove(name);
            d742.addr.remove(name);
            d742.d742_add_var(name, &info.ty, info.quals, info.init.as_ref(), false);
        }
    }
    if let Some(plain) = plain {
        for name in plain {
            d742_mark(d742, saved, name.as_str());
            d742.value.remove(name.as_str());
            d742.addr.remove(name.as_str());
            d742.declared.insert(name.clone());
        }
    }
}

/// 记下这一枚名字在名册三张表里的**改动前**成员位（同一函数里重复出现只记第一次）。
fn d742_mark(d742: &D742Names, saved: &mut Vec<(String, u8)>, name: &str) {
    if saved.iter().any(|(n, _)| n == name) {
        return;
    }
    let bits = d742.value.contains(name) as u8
        | ((d742.addr.contains(name) as u8) << 1)
        | ((d742.declared.contains(name) as u8) << 2);
    saved.push((name.to_string(), bits));
}

/// 把名册退回「还没套用任何函数遮蔽」的样子。
fn d742_restore(d742: &mut D742Names, saved: &mut Vec<(String, u8)>) {
    for (name, bits) in saved.drain(..) {
        for (bit, set) in [
            (0u8, &mut d742.value),
            (1, &mut d742.addr),
            (2, &mut d742.declared),
        ] {
            if bits & (1 << bit) != 0 {
                set.insert(name.clone());
            } else {
                set.remove(&name);
            }
        }
    }
}

fn is_static_initializer(expr: &Expr, names: &D742Names) -> bool {
    if const_eval::eval(expr).is_ok() {
        return true;
    }
    // 浮点常量表达式 (如 __builtin_nan("") / __builtin_inf()) 折叠为
    // ConstValue::Float, 也是合法的静态初始化器。
    if matches!(const_eval::eval_full(expr, false), Ok(const_eval::ConstValue::Float(_))) {
        return true;
    }
    // 地址常量 (ConstValue::Addr): 指针算术/成员偏移折叠成功即为
    // 链接期可重定位常量 (C11 6.6p9), 如 &((arr + 1)->field)
    if matches!(const_eval::eval_full(expr, false), Ok(const_eval::ConstValue::Addr { .. })) {
        return true;
    }
    match expr {
        Expr::Int { .. }
        | Expr::Float { .. }
        | Expr::Char { .. }
        | Expr::String { .. }
        | Expr::LabelAddr { .. }
        // 上游：复数常量字面量 (`1.0 + 2.0i` / `__builtin_complex` 的脱糖产物):
        // 两个分量都是编译期 FloatConst, `gen_global_init_list` 会按目标
        // 内型走 `complex_init_bytes` 逐分量编码 (gcc-dg torture/floatn-complex.h)。
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. } => true,
        // 🔴 `D742`：这一臂原本是「凡是名字都放行」，把**取值**与**地址**并成了一格 ——
        // 实测 `int g; int h = g;` gcc 响亮拒、本站收（坏 `.o`）。现在按名册分三档：可取值的（枚举常量、
        // `const` 常量对象）、退化即地址的（函数名、数组名）放行；声明过而两档都不沾的拒；名册里没有的
        // 名字本枚闭嘴（那一格归 🔴 `D828` 未声明名）。上游的 `Ident => true` 不能并回来。
        Expr::Ident { name, .. } => {
            names.value.contains(name.name.as_str())
                || names.addr.contains(name.name.as_str())
                || !names.declared.contains(name.name.as_str())
        },
        Expr::SizeofTy { .. }
        | Expr::SizeofExpr { .. }
        | Expr::AlignofTy { .. }
        | Expr::AlignofExpr { .. }
        | Expr::Offsetof { .. } => true,
        Expr::Cast { e, .. }
        | Expr::Unary {
            op: UnOp::Neg | UnOp::Plus,
            e,
            ..
        } => is_static_initializer(e, names),
        Expr::Cond {
            cond, then_, else_, ..
        } => match const_eval::eval(cond) {
            Ok(v) if v != 0 => is_static_initializer(then_, names),
            Ok(_) => is_static_initializer(else_, names),
            Err(_) => false,
        },
        // &ident / &arr[const][const]... / &ident.field... / &(struct T){...}: 链接期可重定位常量
        Expr::AddrOf { e, .. } => is_addr_target_ok(e, names),
        // 数组成员隐式数组退化: init_uts_ns.name.machine (char[65]) 作为
        // 初始化器值等价 &init_uts_ns.name.machine[0], 是链接期可重定位
        // 地址常量 (与显式 & 形式一致)
        e @ Expr::Member { expr, .. } if matches!(e.ty(), Type::Array(..)) => {
            is_addr_of_member_ok(expr, names)
        },
        // 地址算术: 指针 + 整数 / 整数 + 指针 / 指针 - 整数
        // 也覆盖 (unsigned long)&var + sizeof(var) - const 等内核模式
        // 扩展: 也接受位运算/移位/比较等 (GCC 允许地址常量的这些运算)
        Expr::Binop { l, r, .. } => {
            // 优先尝试 const_eval (纯整数常量)
            if const_eval::eval(expr).is_ok() {
                return true;
            }
            // 地址算术 / 位运算 / 比较: 两边都是静态初始化器时允许
            is_static_initializer(l, names) && is_static_initializer(r, names)
        },
        // 逗号表达式: 右边必须是静态初始化器
        // （`D748` 站**故意没动**这一臂：花括号列里的元素位要问「这一枚元素装不装得下」，
        // 那是另一枚判据 ⇒ 见 `d748_eats_comma_value` 的注释与 ⚪ 登记）
        Expr::Comma { r, .. } => is_static_initializer(r, names),
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            inits.iter().all(|item| {
                match item {
                    InitItem::Expr(e) => is_static_initializer(e, names),
                    InitItem::Designated { designator, value } => {
                        let index_ok = match &**designator {
                            ast::Designator::Field(_) => true,
                            ast::Designator::Index(e) => const_eval::eval(e).is_ok(),
                            ast::Designator::Range(f, l) => {
                                const_eval::eval(f).is_ok() && const_eval::eval(l).is_ok()
                            },
                            // 链式 designator: 全部 Index 都要能常量求值, Field 始终 OK
                            ast::Designator::Chain(items) => items.iter().all(|d| match d {
                                ast::Designator::Field(_) => true,
                                ast::Designator::Index(e) => const_eval::eval(e).is_ok(),
                                ast::Designator::Range(f, l) => {
                                    const_eval::eval(f).is_ok() && const_eval::eval(l).is_ok()
                                },
                                ast::Designator::Chain(_) => false,
                            }),
                        };
                        index_ok && is_static_initializer(value, names)
                    },
                }
            })
        },
        _ => false,
    }
}

/// Print non-constant subexpressions of an aggregate initialiser when
/// `DCC_STATIC_INIT_TRACE=1`. The local D742 name registry is threaded through
/// so the trace uses the same static-initializer predicate as the diagnostic.
fn trace_static_init(e: &Expr, path: &str, depth: usize, names: &D742Names) {
    if depth > 6 || is_static_initializer(e, names) {
        return;
    }
    let brief = |x: &Expr| {
        let s = format!("{x:?}");
        if s.chars().count() > 160 {
            s.chars().take(160).collect::<String>() + "…"
        } else {
            s
        }
    };
    match e {
        Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
            for (i, item) in inits.iter().enumerate() {
                match item {
                    InitItem::Expr(x) => {
                        if !is_static_initializer(x, names) {
                            eprintln!("[static-init] {} [{}] = {}", path, i, brief(x));
                            trace_static_init(x, &format!("{} [{}]", path, i), depth + 1, names);
                        }
                    },
                    InitItem::Designated { designator, value } => {
                        if !is_static_initializer(value, names) {
                            eprintln!("[static-init] {} {:?} = {}", path, designator, brief(value));
                            trace_static_init(
                                value,
                                &format!("{} {:?}", path, designator),
                                depth + 1,
                                names,
                            );
                        }
                    },
                }
            }
        },
        _ => eprintln!("[static-init] {} = {}", path, brief(e)),
    }
}

/// 嵌套 `&ident.field...` 中基址是标识符的简单形式是链接期常量。
/// 例如 `&init_uts_ns.ns_unified_node` 或 `&a.b.c.d`。
/// 也接受 `(&x)->field` (等价 `x.field`) 与 `&(x.field)` 形式。
fn is_addr_of_member_ok(e: &Expr, names: &D742Names) -> bool {
    match e {
        Expr::Ident { .. } => true,
        Expr::Member { expr, .. } => is_addr_of_member_ok(expr, names),
        // cpumask_bits(&mask) 等宏展开为 (&mask)->bits: 先对基址取址再访问成员
        Expr::AddrOf { e, .. } => is_addr_of_member_ok(e, names),
        // arr[const].field...: 数组下标 + 成员访问链
        Expr::Index { arr, idx, .. } => {
            let base_ok = match arr.as_ref() {
                Expr::Ident { .. } => true,
                Expr::Member { expr, .. } => is_addr_of_member_ok(expr, names),
                // 嵌套索引
                Expr::Index { .. } => is_static_initializer(arr, names),
                // 上游：复合字面量数组 `(&((struct X[]){...})[0].field)`。
                // C11 6.5.2.5p5：文件作用域的复合字面量对象有静态存储期，
                // 取它的地址是链接期可重定位常量。内核 `I915_PMU_FORMAT_ATTR()`
                // 展开成 `(&((struct i915_str_attribute[]){ { .attr = __ATTR(...),
                // .str = ... } })[0].attr.attr)`，以前 `_ => false` 把整张表判成 E1006。
                // 名册同样要随递归传下去，与 D742 的三档判据保持一致。
                Expr::CompoundLit { .. } => is_static_initializer(arr, names),
                _ => false,
            };
            base_ok && const_eval::eval(idx).is_ok()
        },
        // (type *)0x1000->field: 整数到指针的强制转换 (链接期地址常量)
        Expr::Cast { e, .. } => is_static_initializer(e, names),
        // (struct S){...}.field: 复合字面量成员
        Expr::CompoundLit { inits, .. } => inits.iter().all(|item| match item {
            InitItem::Expr(e) => is_static_initializer(e, names),
            InitItem::Designated { value, .. } => is_static_initializer(value, names),
        }),
        _ => false,
    }
}

fn expr_span(expr: &Expr) -> Span {
    match expr {
        Expr::Int { span, .. }
        | Expr::Float { span, .. }
        | Expr::ComplexLit { span, .. }
        | Expr::ComplexIntLit { span, .. }
        | Expr::Real { span, .. }
        | Expr::Imag { span, .. }
        | Expr::String { span, .. }
        | Expr::Char { span, .. }
        | Expr::Ident { span, .. }
        | Expr::Binop { span, .. }
        | Expr::Unary { span, .. }
        | Expr::Call { span, .. }
        | Expr::Assign { span, .. }
        | Expr::Cond { span, .. }
        | Expr::Cast { span, .. }
        | Expr::SizeofTy { span, .. }
        | Expr::SizeofExpr { span, .. }
        | Expr::Index { span, .. }
        | Expr::Member { span, .. }
        | Expr::AddrOf { span, .. }
        | Expr::Deref { span, .. }
        | Expr::PostInc { span, .. }
        | Expr::PostDec { span, .. }
        | Expr::PreInc { span, .. }
        | Expr::PreDec { span, .. }
        | Expr::CompoundLit { span, .. }
        | Expr::InitList { span, .. }
        | Expr::AlignofTy { span, .. }
        | Expr::AlignofExpr { span, .. }
        | Expr::StmtExpr { span, .. }
        | Expr::Comma { span, .. }
        | Expr::AsmExpr { span, .. }
        | Expr::LabelAddr { span, .. }
        | Expr::VaArg { span, .. }
        | Expr::VaArgPack { span, .. }
        | Expr::Offsetof { span, .. } => span.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{BlockItem, Decl, Stmt};

    #[test]
    fn lowers_functions_and_typed_expressions() {
        let (program, diagnostics) =
            crate::parser::parse(b"int add(int a, int b) { return a + b; }", "ir-test.c");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let (module, _) = lower(program).expect("lowering should succeed");
        validate(&module).expect("validation should succeed");
        assert_eq!(module.functions.len(), 1);
        assert!(matches!(
            module.functions[0].body[0].expressions[0].kind,
            ExprKind::Binary(BinOp::Add)
        ));
        assert_eq!(
            module.functions[0].body[0].expressions[0].ty,
            ValueType::Integer {
                bits: 32,
                signed: true
            }
        );
    }

    #[test]
    fn static_key_residual_decl_becomes_extern_global() {
        let src = b"_DECLARE_STATIC_KEY_0(init_on_alloc);\nint main(void) { return 0; }\n";
        let (program, diagnostics) = crate::parser::parse(src, "static-key.c");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(program.decls.len(), 2);
        if let Decl::Var(v) = &program.decls[0] {
            assert!(v.is_extern);
            assert_eq!(v.name.name, "init_on_alloc");
            assert!(matches!(v.ty, Type::Struct(ref n, _, _, _, _) if n == "static_key_false"));
        } else {
            panic!("expected VarDecl, got {:?}", program.decls[0]);
        }
        let (module, _) = lower(program).expect("static key should lower");
        validate(&module).expect("static key global should validate");
        assert_eq!(module.globals.len(), 1);
        assert_eq!(module.globals[0].name, "init_on_alloc");
    }

    #[test]
    fn static_key_is_enabled_form_becomes_extern_global() {
        let src =
            b"_DECLARE_STATIC_KEY_IS_ENABLED(CFG)(init_on_alloc);\nint main(void) { return 0; }\n";
        let (program, diagnostics) = crate::parser::parse(src, "static-key-is-enabled.c");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        if let Decl::Var(v) = &program.decls[0] {
            assert!(v.is_extern);
            assert_eq!(v.name.name, "init_on_alloc");
        } else {
            panic!("expected VarDecl");
        }
        let _ = lower(program).expect("IS_ENABLED static key form should lower");
    }

    #[test]
    fn vector_global_initializer_is_static() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     v4si g = {1, 2, 3, 4};\n\
                     int main(void) { return 0; }\n";
        let (program, _) = crate::parser::parse(src, "vector-global.c");
        let _ = lower(program).expect("vector global init should be constant");
    }

    #[test]
    fn non_constant_global_init_reports_e1006() {
        let src = b"int g = main();\nint main(void) { return 0; }\n";
        let (program, _) = crate::parser::parse(src, "e1006.c");
        let err = lower(program).expect_err("runtime call init must fail");
        assert!(err.iter().any(|d| d.code == "E1006"), "{err:?}");
        // `D734`：那句必须抄 gcc 的本子，落在初值表达式自己身上。
        let d = err.iter().find(|d| d.code == "E1006").unwrap();
        assert_eq!(d.msg, "initializer element is not constant", "{d:?}");
        assert_eq!((d.span.line, d.span.col), (1, 9), "{d:?}");
    }

    /// `D734` 行为本：值位上的复合字面量 ⇒ gcc 拒、那句、不落产物（rc 与产物两格由
    /// `.work_tmp/st_d734/b/c1.sh` + `c2.sh` 在 CLI 上锁，这里锁 code + 报文 + 落点）。
    /// `Some(col)` = 本站实测与 gcc 同位；`None` = 报文对、列差在「表达式 span 落在尾
    /// token」那一格 ⇒ 归新登的 ⚪ `D741`，不许在这里顺手改全局 span。
    #[test]
    fn d734_value_position_compound_lit_is_refused_with_gccs_sentence() {
        let cases: &[(&str, Option<u32>)] = &[
            // gcc 收不了、本站原先静默交 .o 的形（四本 + 五本）
            ("long v = (int){7};", Some(10)),
            ("double v = (float){1.5};", Some(12)),
            ("int v = (int[2]){1,2}[0];", Some(9)),
            ("int v = -(int){7};", Some(9)),
            ("int v = !(int){7};", Some(9)),
            ("long v = (long)(int){7};", Some(10)),
            ("struct S { int a; }; int v = (struct S){1}.a;", Some(30)),
            ("int v = (int){7} + 1;", None),
            ("double v = (double){1.5} * 2;", None),
            ("int v = (int){7} * 2;", None),
            ("int v = 2 * (int){7};", None),
            ("int v = (int){7} + (long){8};", None),
            ("int v = sizeof (int){7} + (int){7};", None),
            ("int v = (int){7} == 7 ? 1 : 2;", None),
            ("int v = ((int){7}, 1);", None),
            ("struct S { int a; }; struct S s = { .a = (int){1} + 1 };", None),
            ("struct T { int a; }; struct T t = { (int){1} + 1 };", None),
            ("int arr[2] = { { (int){1} + 1 } };", None),
            ("int arr[4] = { (int[2]){ (int){1} + 1 }, 2 };", None),
            // 原有的「初值不是常量」那一格：本站只换本子，不新抢格子
            ("int f(void); int v = f();", Some(22)),
            ("int a[2]; int v = a[0];", Some(19)),
            ("char *p = \"abc\"; int v = p[0];", Some(26)),
        ];
        for (src, col) in cases {
            let (program, perr) = crate::parser::parse(src.as_bytes(), "d734.c");
            assert!(
                perr.iter().all(|d| d.sev != Severity::Error),
                "解析侧不许抢这一格: {src} => {perr:?}"
            );
            let err = lower(program).expect_err("值位的复合字面量必须拒");
            let hits: Vec<&Diagnostic> = err.iter().filter(|d| d.code == "E1006").collect();
            assert_eq!(hits.len(), 1, "{src} 期望一枚 E1006, 实际 {err:?}");
            assert_eq!(hits[0].msg, "initializer element is not constant", "一句一抄本: {src}");
            if let Some(c) = col {
                assert_eq!((hits[0].span.line, hits[0].span.col), (1, *c), "落点: {src}");
            }
        }
    }

    /// `D734` 反面：gcc 收的形一枚都不许多拒。裸复合字面量**直接**落在花括号列上
    /// gcc 收；`&`/`sizeof`/`alignof` 不求值；同一枚类型的整枚初值早在解析侧折成
    /// 初始化列（`D730`）、指针吃数组折成 `&`（`D735`）。
    #[test]
    fn d734_forms_gcc_accepts_stay_clean() {
        let ok: &[&str] = &[
            "int arr[2] = { (int){1}, (int){2} };",
            "int v = (int){7};",
            "struct T { int *q; }; struct T t = { &(int){3} };",
            "int *w = (int[]){1, 2};",
            "struct S { int a; } s = { (int){5} };",
            "struct S { long a; }; struct S s2 = { (int){5} };",
            "struct S { int a; }; struct S s3 = { (long){5} };",
            "int arr[2] = { (int){1}, 2 };",
            "int v = sizeof (int){7};",
            "int *p = &(int){7};",
            "float v = (float){1.0f};",
            "int arr[2] = (int[]){1, 2};",
            "struct S { int a; }; struct S s4 = (struct S){1};",
            "struct S { int a; }; struct S *sp = &(struct S){1};",
            "struct S { int a; }; int *p = &((struct S){1}.a);",
            "int v = __alignof__ ((int){7});",
            "int g; int *q = &g;",
            "int a[4]; int *p8 = a + 1;",
            "void f(void); void (*fp)(void) = f;",
            "int v = 1 + 2 * 3;",
        ];
        for src in ok {
            let (program, perr) = crate::parser::parse(src.as_bytes(), "d734-ok.c");
            assert!(perr.iter().all(|d| d.sev != Severity::Error), "解析侧: {src} => {perr:?}");
            match lower(program) {
                Ok(_) => {},
                Err(err) => panic!(
                    "gcc 收的形被多拒: {src} => {:?}",
                    err.iter().map(|d| (d.code, &d.msg)).collect::<Vec<_>>()
                ),
            }
        }
    }

    /// `D734` 形状本：这一问只许一座（值位算子的递归本体）+ 一处读者（初值那一格），
    /// 旧本子「global initializer for ... is not a supported constant expression」不许留在原地。
    #[test]
    fn d734_value_compound_lit_seat_has_one_seat_and_one_reader() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            code_only.matches("fn d734_eats_cl_value(").count(),
            1,
            "D734: 值位那一问只许一座"
        );
        assert_eq!(
            code_only.matches("d734_offense(init)").count(),
            1,
            "D734: 读者只此一处（文件作用域初值那一格）"
        );
        assert_eq!(
            code_only
                .matches("\"initializer element is not constant\".to_string()")
                .count(),
            1,
            "D734: 一句一抄本"
        );
        assert_eq!(code_only.matches("\"E1006\"").count(), 1, "D734: 一枚码一处分配");
        assert_eq!(
            code_only
                .matches("not a supported constant expression")
                .count(),
            0,
            "D734: 本站自造的本子不许留在原地"
        );
    }

    #[test]
    fn float_mod_lowers_and_validates() {
        let src = b"int main(void) { float a = 1, b = 2; return (int)(a % b); }\n";
        let (program, _) = crate::parser::parse(src, "float_mod.c");
        let (module, _) = lower(program).expect("lower float mod");
        validate(&module).expect("float mod should pass validation");
    }

    #[test]
    fn vector_bitwise_or_validates() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si a, b; a | b; return 0; }\n";
        let (program, _) = crate::parser::parse(src, "vector-or.c");
        let (module, _) = lower(program).expect("lower vector or");
        validate(&module).expect("vector or should validate");
    }

    #[test]
    fn vector_cast_to_int_reports_e1007() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = {1,2,3,4}; return (int)v; }\n";
        let (program, _) = crate::parser::parse(src, "vector-cast.c");
        let (module, _) = lower(program).expect("lower despite vector cast");
        let err = validate(&module).expect_err("vector cast must fail validation");
        assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
    }

    #[test]
    fn vector_assign_binop_validates() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si a={1,2,3,4}, b={5,6,7,8}; a = a + b; return 0; }\n";
        let (program, _) = crate::parser::parse(src, "vector-assign.c");
        let (module, _) = lower(program).expect("vector assign binop should lower");
        validate(&module).expect("vector assign from binop should validate");
    }

    #[test]
    fn vector_cast_from_initializer_validates() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = (v4si){1,2,3,4}; return v[0]; }\n";
        let (program, _) = crate::parser::parse(src, "vector-cast-init.c");
        let (module, _) = lower(program).expect("vector initializer cast should lower");
        validate(&module).expect("vector initializer cast should validate");
    }

    #[test]
    fn same_size_vector_and_complex_casts_validate() {
        let src = b"typedef int v2si __attribute__((vector_size(8)));\n\
                     int main(void) {\n\
                         v2si v = {0x3f800000, 0x40000000};\n\
                         float _Complex z = (float _Complex)v;\n\
                         v2si w = (v2si)z;\n\
                         unsigned long long bits = (unsigned long long)w;\n\
                         return (int)bits;\n\
                     }\n";
        let (program, _) = crate::parser::parse(src, "complex-vector-cast.c");
        let (module, _) = lower(program).expect("same-size vector/complex casts should lower");
        validate(&module).expect("same-size vector/complex casts should validate");
    }

    #[test]
    fn same_size_vector_scalar_casts_validate() {
        let src = b"typedef unsigned char v8qi __attribute__((vector_size(8)));\n\
                     int main(void) {\n\
                         v8qi v = {1,2,3,4,5,6,7,8};\n\
                         unsigned long long bits = (unsigned long long)v;\n\
                         v8qi w = (v8qi)bits;\n\
                         return w[0];\n\
                     }\n";
        let (program, _) = crate::parser::parse(src, "vector-scalar-cast.c");
        let (module, _) = lower(program).expect("same-size vector/scalar casts should lower");
        validate(&module).expect("same-size vector/scalar casts should validate");
    }

    #[test]
    fn different_size_vector_scalar_cast_reports_e1007() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = {1,2,3,4}; return (long long)v; }\n";
        let (program, _) = crate::parser::parse(src, "vector-scalar-size-mismatch.c");
        let (module, _) = lower(program).expect("lower despite vector/scalar mismatch");
        let err = validate(&module).expect_err("different-size vector/scalar cast must fail");
        assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
    }

    #[test]
    fn unsupported_same_size_vector_pointer_cast_reports_e1007() {
        let src = b"typedef long long v1di __attribute__((vector_size(8)));\n\
                     int main(void) { v1di v = {1}; return (long)(void *)v; }\n";
        let (program, _) = crate::parser::parse(src, "vector-pointer-cast.c");
        let (module, _) = lower(program).expect("lower despite vector/pointer cast");
        let err = validate(&module).expect_err("vector/pointer cast must fail validation");
        assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
    }

    #[test]
    fn different_size_complex_vector_cast_reports_e1007_and_e1008() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { float _Complex z = 1; v4si v = (v4si)z; return v[0]; }\n";
        let (program, _) = crate::parser::parse(src, "complex-vector-size-mismatch.c");
        let (module, _) = lower(program).expect("lower despite complex/vector mismatch");
        let err = validate(&module).expect_err("different-size complex/vector cast must fail");
        assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
        assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
    }

    #[test]
    fn unsupported_complex_int128_cast_reports_e1008() {
        let src = b"int main(void) { _Complex double z = 1; return (int)((__int128)z); }\n";
        let (program, _) = crate::parser::parse(src, "complex-int128-cast.c");
        let (module, _) = lower(program).expect("lower despite complex/int128 cast");
        let err = validate(&module).expect_err("complex to int128 cast must fail validation");
        assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
    }

    #[test]
    fn complex_to_signed_integer_casts_validate() {
        let src = b"int main(void) {\n\
                         _Complex double z = 1;\n\
                         return (signed char)z + (short)z + (int)z + (long)z;\n\
                     }\n";
        let (program, _) = crate::parser::parse(src, "complex-signed-int-cast.c");
        let (module, _) = lower(program).expect("complex to signed integer casts should lower");
        validate(&module).expect("complex to signed integer casts should validate");
    }

    #[test]
    fn float_to_pointer_cast_reports_e1003() {
        let src = b"int main(void) { float f = 1; return (int)(long)(void *)f; }\n";
        let (program, _) = crate::parser::parse(src, "float-cast.c");
        let (module, _) = lower(program).expect("lower despite float pointer cast");
        let err = validate(&module).expect_err("float pointer cast must fail validation");
        assert!(err.iter().any(|d| d.code == "E1003"), "{err:?}");
    }

    #[test]
    fn vector_unary_plus_validates() {
        let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = {1,2,3,4}; +v; return 0; }\n";
        let (program, _) = crate::parser::parse(src, "vector-unary.c");
        let (module, _) = lower(program).expect("lower vector unary plus");
        validate(&module).expect("vector unary plus should validate");
    }

    #[test]
    fn complex_to_unsigned_integer_casts_validate() {
        // D336：这条轴的判据在 codegen 只有一份，IR 闸门原先只放行**有符号**整型，
        // 于是 `(unsigned)z` 发 E1008 而 gcc 收并给 1（`(unsigned long)z` 同）。
        // 单向绿不算绿：同一形另两枚拒绝件在
        // `unsupported_complex_int128_cast_reports_e1008` 与
        // `complex_to_pointer_cast_reports_e1008`。
        let src = b"int main(void) {\n\
                         _Complex float z = 1;\n\
                         _Complex double d = 3.7;\n\
                         return (int)((unsigned)z + (unsigned long)d + (unsigned short)z);\n\
                     }\n";
        let (program, _) = crate::parser::parse(src, "complex-unsigned-cast.c");
        let (module, _) = lower(program).expect("complex to unsigned integer casts should lower");
        validate(&module).expect("complex to unsigned integer casts should validate");
    }

    #[test]
    fn complex_to_pointer_cast_reports_e1008() {
        // gcc 也拒绝（“cannot convert to a pointer type”），所以这条 E1008 是**对的**
        // 拒绝，D336 扩轴时不能把它一起放行。
        let src = b"int main(void) { _Complex double z = 1; return (int)(long)(void *)z; }\n";
        let (program, _) = crate::parser::parse(src, "complex-ptr-cast.c");
        let (module, _) = lower(program).expect("lower despite complex to pointer cast");
        let err = validate(&module).expect_err("complex to pointer cast must fail validation");
        assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
    }

    #[test]
    fn float_bitwise_or_reports_e1003() {
        let src = b"int main(void) { float a = 1, b = 2; return (int)(a | b); }\n";
        let (program, _) = crate::parser::parse(src, "e1003.c");
        let (module, _) = lower(program).expect("lower despite float or");
        let err = validate(&module).expect_err("float or must fail validation");
        assert!(err.iter().any(|d| d.code == "E1003"), "{err:?}");
    }

    #[test]
    fn complex_bitwise_or_reports_e1008() {
        let src = b"int main(void) { _Complex float a = 1, b = 2; return (int)(a | b); }\n";
        let (program, _) = crate::parser::parse(src, "e1008.c");
        let (module, _) = lower(program).expect("lower despite complex or");
        let err = validate(&module).expect_err("complex or must fail validation");
        assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
    }

    #[test]
    fn complex_logical_operands_validate() {
        // D337：`&&` / `||` 先把操作数按 [conv.bool] 折成 `_Bool`，而复数的真值判据
        // 只有一份（`emit_truth_flags_in` 的 `Complex` 臂），所以闸门没有理由拒它 ——
        // 拒了就是 `vi && vc` 发 E1008 而 gcc 给 1。两个方向都要被 lower 出来：
        // 复数作左操作数（短路的一侧）与作右操作数（可能被跳过的一侧）走的是不同的
        // 求值位置，只测一边会把另一边的漏判藏住。
        let src = b"int main(void) {\n\
                         _Complex double c = 1;\n\
                         int v = 1;\n\
                         return (int)((v && c) + (c && v) + (c || v) + (c && c));\n\
                     }\n";
        let (program, _) = crate::parser::parse(src, "complex-logical.c");
        let (module, _) = lower(program).expect("complex logical operands should lower");
        validate(&module).expect("complex logical operands should validate");
    }

    #[test]
    fn complex_relational_less_reports_e1008() {
        // 反向件：允许表加 `AndAnd` / `OrOr` 不等于把复数的关系运算一起放开 ——
        // gcc 自己也报 “invalid operands to binary <”，这条 E1008 是与 gcc 同侧的。
        let src = b"int main(void) { _Complex double a = 1; return (int)(a < a); }\n";
        let (program, _) = crate::parser::parse(src, "complex-relational.c");
        let (module, _) = lower(program).expect("lower despite complex relational");
        let err = validate(&module).expect_err("complex relational must fail validation");
        assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
    }

    #[test]
    fn resync_rebuilds_ir_after_ast_change() {
        let src = b"int main(void) { return 2 + 3; }\n";
        let (program, _) = crate::parser::parse(src, "resync.c");
        let (mut module, _) = lower(program).expect("lower");
        validate(&module).expect("initial validate");
        assert!(matches!(
            module.functions[0].body[0].expressions[0].kind,
            ExprKind::Binary(BinOp::Add)
        ));
        if let Some(body) = module.source_mut().decls.iter_mut().find_map(|d| {
            if let Decl::Func(f) = d {
                f.body.as_mut()
            } else {
                None
            }
        }) {
            if let BlockItem::Stmt(Stmt::Return {
                val: Some(e), span, ..
            }) = &mut body.items[0]
            {
                *e = Expr::Int {
                    v: 5,
                    span: span.clone(),
                    ty: Type::Int,
                };
            }
        }
        resync(&mut module).expect("resync");
        validate(&module).expect("validate after resync");
        assert_eq!(module.functions[0].body[0].expressions[0].literal, Some(ExprLiteral::Int(5)));
    }

    // 5.1: type_info() exposes structured type definitions to IR consumers.
    #[test]
    fn type_info_exposes_struct_layout() {
        let src = b"struct point { int x; int y; };\n\
                     int main(void) { return 0; }\n";
        let (program, _) = crate::parser::parse(src, "type-info-struct.c");
        let (mut module, _) = lower(program).expect("lower");
        let info = module.type_info();
        assert!(!info.is_empty(), "type_info should not be empty");
        let found = info
            .iter()
            .any(|t| matches!(t, TypeDefInfo::Struct { name, .. } if name == "struct point"));
        assert!(found, "struct point should be in type_info");
    }

    #[test]
    fn type_info_exposes_union_and_enum() {
        let src = b"union data { int i; float f; };\n\
                     enum color { RED = 0, GREEN = 1, BLUE = 2 };\n\
                     int main(void) { return 0; }\n";
        let (program, _) = crate::parser::parse(src, "type-info-union-enum.c");
        let (mut module, _) = lower(program).expect("lower");
        let info = module.type_info();
        let has_union = info
            .iter()
            .any(|t| matches!(t, TypeDefInfo::Union { name, .. } if name == "union data"));
        let has_enum = info
            .iter()
            .any(|t| matches!(t, TypeDefInfo::Enum { name, .. } if name == "enum color"));
        assert!(has_union, "union data should be in type_info");
        assert!(has_enum, "enum color should be in type_info");
    }

    #[test]
    fn type_info_exposes_typedef() {
        let src = b"typedef unsigned long size_t;\n\
                     int main(void) { return 0; }\n";
        let (program, _) = crate::parser::parse(src, "type-info-typedef.c");
        let (mut module, _) = lower(program).expect("lower");
        let info = module.type_info();
        let has_td = info
            .iter()
            .any(|t| matches!(t, TypeDefInfo::Typedef { name, .. } if name == "size_t"));
        assert!(has_td, "typedef size_t should be in type_info");
    }

    #[test]
    fn find_aggregate_returns_struct_fields() {
        let src = b"struct pair { int a; long b; };\n\
                     int main(void) { return 0; }\n";
        let (program, _) = crate::parser::parse(src, "find-agg.c");
        let (mut module, _) = lower(program).expect("lower");
        let agg = module.find_aggregate("struct pair");
        assert!(agg.is_some(), "find_aggregate should find struct pair");
        if let Some(TypeDefInfo::Struct {
            fields,
            size,
            align,
            ..
        }) = agg
        {
            assert_eq!(fields.len(), 2);
            assert_eq!(fields[0].name, "a");
            assert_eq!(fields[1].name, "b");
            assert!(*size > 0);
            assert!(*align > 0);
        } else {
            panic!("expected Struct variant");
        }
    }

    #[test]
    fn resync_invalidates_type_info_cache() {
        let src = b"struct foo { int x; };\nint main(void) { return 0; }\n";
        let (program, _) = crate::parser::parse(src, "resync-cache.c");
        let (mut module, _) = lower(program).expect("lower");
        // Populate cache
        let info1 = module.type_info().len();
        assert!(info1 > 0);
        // resync should invalidate and rebuild
        resync(&mut module).expect("resync");
        let info2 = module.type_info().len();
        assert_eq!(info1, info2, "type_info count should match after resync");
    }

    #[test]
    fn static_locals_appear_in_ir_globals_with_correct_fields() {
        let src = b"\
int fa(void) { static int x; return ++x; }
int fb(void) { static int x = 42; return x; }
int main(void) { return fa() + fb(); }
";
        let (program, diag) = crate::parser::parse(src, "static-local-ir.c");
        assert!(diag.is_empty(), "{diag:?}");
        let (module, _) = lower(program).expect("lowering should succeed");
        validate(&module).expect("validation should succeed");
        // File-level globals: none in this test
        // Static locals: 2 (fa::x and fb::x)
        let static_globals: Vec<&Global> = module
            .globals
            .iter()
            .filter(|g| g.is_static_local)
            .collect();
        assert_eq!(static_globals.len(), 2, "expected 2 static locals in IR globals");
        // Verify first static local (fa::x)
        let fa_x = static_globals
            .iter()
            .find(|g| g.owner_function.as_deref() == Some("fa"))
            .expect("fa should own a static local");
        assert!(fa_x.name.starts_with(".Lsl"), "mangled name should have .Lsl prefix");
        assert!(fa_x.name.contains("fa"), "mangled name should contain func name");
        assert!(!fa_x.is_tls);
        // Verify second static local (fb::x)
        let fb_x = static_globals
            .iter()
            .find(|g| g.owner_function.as_deref() == Some("fb"))
            .expect("fb should own a static local");
        assert!(fb_x.name.starts_with(".Lsl"));
        assert!(fb_x.name.contains("fb"));
        // fb::x has initializer (42), so it should have an IR initializer
        assert!(
            fb_x.initializer.is_some(),
            "initialized static local should have IR initializer"
        );
        // fa::x is uninitialized, so no IR initializer
        assert!(
            fa_x.initializer.is_none(),
            "uninitialized static local should have no IR initializer"
        );
    }

    #[test]
    fn static_locals_validation_rejects_missing_owner() {
        // Construct a Global with is_static_local but no owner_function
        let bad_global = Global {
            name: ".Lsl0.bad.x".to_string(),
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            initializer: None,
            span: crate::diagnostics::Span::point("", 0, 0),
            is_tls: false,
            is_static_local: true,
            owner_function: None, // should be Some for static local
            alignment: 4,
            section: None,
        };
        let module = Module {
            functions: vec![],
            globals: vec![bad_global],
            type_defs: vec![],
            type_info_cache: Vec::new(),
            source: crate::ast::Program {
                arena: crate::node_pool::NodePool::default(),
                decls: vec![],
                fenv_access: false,
                fp_contract: false,
                cx_limited_range: false,
            },
        };
        let err = validate(&module).expect_err("should reject static local without owner");
        assert!(err.iter().any(|d| d.code == "E1090"), "expected E1090, got: {err:?}");
    }

    #[test]
    fn static_locals_validation_rejects_non_mangled_name() {
        let bad_global = Global {
            name: "plain_name".to_string(), // should start with .Lsl
            ty: ValueType::Integer {
                bits: 32,
                signed: true,
            },
            initializer: None,
            span: crate::diagnostics::Span::point("", 0, 0),
            is_tls: false,
            is_static_local: true,
            owner_function: Some("func".to_string()),
            alignment: 4,
            section: None,
        };
        let module = Module {
            functions: vec![],
            globals: vec![bad_global],
            type_defs: vec![],
            type_info_cache: Vec::new(),
            source: crate::ast::Program {
                arena: crate::node_pool::NodePool::default(),
                decls: vec![],
                fenv_access: false,
                fp_contract: false,
                cx_limited_range: false,
            },
        };
        let err = validate(&module).expect_err("should reject non-mangled static local");
        assert!(err.iter().any(|d| d.code == "E1091"), "expected E1091, got: {err:?}");
    }

    /// `D743` 行为本（收的那一半）：一枚**类型仍然是数组**的表达式出现在文件作用域初值里
    /// ⇒ C 的 decay 就是取它自己的地址。gcc 全收，本站旧形交 `E1006` 把真程序判死。
    #[test]
    fn d743_array_decay_in_static_init_is_accepted() {
        let ok: &[&str] = &[
            "int arr[2][2]; int *p = arr[1];",
            "int arr[2][2] = {{1,2},{3,4}}; int *p = arr[1];",
            "int arr[2][2]; int *p = arr[0];",
            "int arr[2][2][2]; int *p = arr[1][0];",
            "int arr[2][2]; int *p = arr[1] + 1;",
            "int arr[2][2]; long v = (long)arr[1];",
            "static int arr[2][2]; int *p = arr[1];",
            "int arr[2][2]; int *tbl[2] = { arr[0], arr[1] };",
            "struct S { int a[2][2]; }; struct S s; int *p = s.a[1];",
            "int arr[3][4]; int *p = arr[2]; int *q = &arr[2][0];",
            "int arr[2][2]; const int *cp = arr[1];",
            "int arr[2][2] = {{1,2},{3,4}}; int *p = arr[1];",
            "char msg[4]; char *p = msg;",
            "int a[4]; int *p = a + 2;",
            "struct S { int f[4]; }; struct S s; int *p = s.f;",
        ];
        for src in ok {
            let (program, perr) = crate::parser::parse(src.as_bytes(), "d743.c");
            assert!(perr.iter().all(|d| d.sev != Severity::Error), "解析侧: {src} => {perr:?}");
            if let Err(err) = lower(program) {
                panic!(
                    "decay 那一格被过拒: {src} => {:?}",
                    err.iter().map(|d| (d.code, &d.msg)).collect::<Vec<_>>()
                );
            }
        }
    }

    /// `D743` 反面：decay **不许**把「取一枚对象的值」那一格一起打开
    /// （那一格是 🔴 `D742`；界在**表达式自身的类型**上 —— `arr[3]` 是 `int` ⇒ 不 decay）。
    #[test]
    fn d743_decay_does_not_open_the_value_load_seat() {
        let bad: &[&str] = &[
            "int arr[4]; int v = arr[3];",
            "char msg[4]; int v = msg[0];",
            "int g; int *p = &g; int v = *p;",
            "int arr[2][2]; int v = arr[1][0];",
            "struct S { int a[2]; }; struct S s; int v = s.a[1];",
        ];
        for src in bad {
            let (program, _) = crate::parser::parse(src.as_bytes(), "d743-bad.c");
            let err = lower(program).expect_err("标量位上的取值仍不算常量表达式");
            assert!(err.iter().any(|d| d.code == "E1006"), "{src} 期望 E1006, 实际 {err:?}");
        }
    }

    /// `D743` 形状本：decay 的地址本体**不许另起第二座** —— 只许借已有的 `&arr[i]` 那一路；
    /// 而 `int *p = *arr + 1;` 那一臂（`Deref`）**实测不能这么收**，注释钉在这里，
    /// 谁先补 `Deref` 两臂谁就得先把发射侧那座一起补上（否则该形从过拒变成 `rc=139`）。
    #[test]
    fn d743_decay_borrows_the_existing_address_seat() {
        let ce = include_str!("const_eval.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        assert_eq!(
            ce.matches("e @ Expr::Index { .. } if matches!(e.ty(), Type::Array(..))")
                .count(),
            1,
            "D743: decay 那一臂只许一座"
        );
        let n = ce
            .matches(
                "let scale = pointee_byte_scale(&arr.ty()).ok_or(ConstEvalError::NotConstant)?;",
            )
            .count();
        assert!(
            n >= 1 && !ce.contains("fn d743_addr_of"),
            "D743: 地址本体归已有的 `&arr[i]` 那一路，不许另算（新形: {n}）"
        );
    }

    /// `D744` 另一半：gcc 那句 `braced-group…` 是**语法**句，一落之后同一枚声明的
    /// 「初值是不是常量」那一问不再问（实测 `.work_tmp/st_d744/b/c3.sh` X1..X9 全单句）。
    /// 语法那一句归 parser（`E1139`），本座只查 ir 侧这一问有没有多嘴。
    #[test]
    fn d744_braced_group_eats_the_constant_question() {
        let srcs: &[&str] = &[
            "int g; int v = ({ g; });",
            "int f(void); int v = f() + ({ 1; });",
            "int v = ({ 1; }) + 1;",
            "int arr[2] = { ({ 1; }), 2 };",
            "struct S { int a; }; struct S s = { ({ 1; }) };",
            "int v = (int){ ({ 1; }) };",
            "extern int e; int v = ({ e; });",
            // 值位复合字面量本来要吃 `D734` 那一句，同枚里有一枚花括号组 ⇒ 也只交语法那一句
            "int v = (int){7} + ({ 1; });",
            "int v = ({ 1; }) + (int){7};",
        ];
        for src in srcs {
            let (program, _perr) = crate::parser::parse(src.as_bytes(), "d744.c");
            if let Err(diags) = lower(program) {
                assert_eq!(
                    diags.iter().filter(|d| d.code == "E1006").count(),
                    0,
                    "D744: 语法句已落，这一问不许再问: {src}"
                );
            }
        }
    }

    /// `D744` 反面：没有花括号组时，`D734`/原有的常量问一枚都不许多嘴也不许变哑。
    #[test]
    fn d744_gate_does_not_silence_the_constant_question_alone() {
        for (src, col) in [
            ("int f(void); int u = f();", 22u32),
            ("long v = (int){7};", 10),
            ("int a[2]; int v = a[0];", 19),
        ] {
            let (program, _perr) = crate::parser::parse(src.as_bytes(), "d744-ctl.c");
            let err = lower(program).expect_err("常量问仍在: {src}");
            let hits: Vec<&Diagnostic> = err.iter().filter(|d| d.code == "E1006").collect();
            assert_eq!(hits.len(), 1, "{src} 期望一枚 E1006, 实际 {err:?}");
            assert_eq!((hits[0].span.line, hits[0].span.col), (1, col), "落点: {src}");
        }
    }

    #[test]
    fn d744_gate_has_one_seat_and_the_code_stays_in_the_parser() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            code_only.matches("fn d744_has_braced_group(").count(),
            1,
            "D744: 这一问只许一座"
        );
        assert_eq!(
            code_only
                .matches("if d744_has_braced_group(init) {")
                .count(),
            1,
            "D744: 只许 E1006 那一座读它"
        );
        assert_eq!(
            code_only.matches("\"E1139\"").count(),
            0,
            "D744: 一枚码一处分配 —— E1139 归 parser，本站不许另设第二座"
        );
        assert_eq!(
            code_only.matches("Expr::StmtExpr { .. } => true").count(),
            1,
            "D744: 花括号组那一臂只许这一处认"
        );
    }

    /// `D748`：一枚**逗号表达式**落在文件作用域初值的值位 ⇒ gcc 响亮拒
    /// `initializer element is not constant`、`rc=1` 不落产物；本站旧形 `rc=0` 落产物（坏 `.o`）。
    /// 列只锁**实测对齐**的四枚（cast / 一元 / 下标 那三臂的根）；`Expr::Comma` 自身的 span 落在
    /// 运算符那一枚 token 上 ⇒ 逗号根的行归 ⚪ `D741`，本站不锁。
    #[test]
    fn d748_file_scope_comma_initializer_is_refused_with_gccs_sentence() {
        let cases: &[(&str, Option<u32>)] = &[
            ("int v = (1, 2);", None),
            ("int g; int v = (g, 1);", None),
            ("int g; int v = (1, g);", None),
            ("const int k = 1; int v = (k, 2);", None),
            ("int v = (1, 2) + 3;", None),
            ("int v = 1, w = (2, 3);", None),
            ("int v = (1 ? 2 : 3, 4);", None),
            ("int f(void); int v = (f(), 1);", None),
            ("int v = ((1, 2), 3);", None),
            ("static int v = (1, 2);", None),
            ("int v = (1, 2) ? 3 : 4;", None),
            ("int v = 1 ? (1, 2) : 3;", None),
            ("int v = 0 ? 1 : (1, 2);", None),
            ("int v = 1 + (2, 3);", None),
            ("int v = (1 == 2, 3);", None),
            ("int v = (1, 2) + (3, 4);", None),
            ("extern int e; int v = (e, 2);", None),
            ("int v = (sizeof (1, 2), 3);", None),
            ("int v = (int)(1, 2);", Some(9)),
            ("int v = -(1, 2);", Some(9)),
            ("long v = (long)(1, 2);", Some(10)),
            ("int g[2]; int v = g[(0, 1)];", Some(19)),
        ];
        for (src, col) in cases {
            let (program, _perr) = crate::parser::parse(src.as_bytes(), "d748.c");
            let err = lower(program).expect_err("文件作用域的逗号表达式必须拒: {src}");
            let hits: Vec<&Diagnostic> = err.iter().filter(|d| d.code == "E1006").collect();
            assert_eq!(hits.len(), 1, "{src} 期望一枚 E1006, 实际 {err:?}");
            assert_eq!(hits[0].msg, "initializer element is not constant", "一句一抄本: {src}");
            if let Some(c) = col {
                assert_eq!((hits[0].span.line, hits[0].span.col), (1, *c), "落点: {src}");
            }
        }
    }

    /// `D748` 反面（**全是实测出来的界**，一枚都不许多拒）：
    /// 不求值操作数那一格、块作用域那一格、以及 gcc 只看「装得下」的元素那一格（excess 元素它连求值都不求）。
    #[test]
    fn d748_forms_gcc_accepts_stay_clean() {
        let ok: &[&str] = &[
            "int v = sizeof (1, 2);",
            "int v = __alignof__ ((1, 2));",
            "struct S { int a; }; struct S s = { 1, (2, 3) };",
            "int arr[1] = { 1, (2, 3) };",
            "int v = 1 + 2;",
            "int v = (1 ? 2 : 3);",
            "int v = (1 && 2);",
            "int v = 5, w = 6;",
            "int main(void){ int v = (1, 2); return v; }",
            "int main(void){ int g = 1; int v = (g, 2); return v; }",
            "int main(void){ int arr[2] = { (1, 2), 3 }; return arr[0]; }",
            "int v = 1; int main(void){ int w = (v, 2); return w; }",
        ];
        for src in ok {
            let (program, _perr) = crate::parser::parse(src.as_bytes(), "d748-ok.c");
            if let Err(diags) = lower(program) {
                assert_eq!(
                    diags.iter().filter(|d| d.code == "E1006").count(),
                    0,
                    "D748: 这一形 gcc 收, 本站不许拒: {src}"
                );
            }
        }
    }

    #[test]
    fn d748_one_seat_and_the_element_arm_left_alone() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            code_only.matches("fn d748_eats_comma_value(").count(),
            1,
            "D748: 这一问只许一座"
        );
        assert_eq!(
            code_only
                .matches("else if d748_eats_comma_value(init) {")
                .count(),
            1,
            "D748: 只许 E1006 那一座读它（一枚读者）"
        );
        // 列里那一格**故意没收**：判据是「这一枚元素装不装得下」，要的是列的宽度那一问（另登 ⚪）。
        // 撤掉 `is_static_initializer` 的 Comma 臂或让它整体拒 ⇒ 会把 gcc 只警告的 excess 形判死（腿 A 咬这一格）。
        assert_eq!(
            code_only
                .matches("Expr::Comma { r, .. } => is_static_initializer(r, names),")
                .count(),
            1,
            "D748: 元素位那一臂维持旧判据，本站不许顺手把它改成整体拒"
        );
        assert_eq!(
            code_only.matches("Expr::Comma { .. } => false").count(),
            0,
            "D748: 不留半枚臂 —— 元素位归下一站，这里不许出现「逗号一律拒」的第二判据"
        );
        assert_eq!(
            code_only.matches("if d748_eats_comma_value(expr) {").count(),
            0,
            "D748: 这一问不许下钻进 `is_static_initializer` 的快路前面（那样会连 excess 元素一起拒）"
        );
    }
    // ── `D752`：花括号列里「装得下」的元素位上那一枚逗号 ──────────────────

    fn d752_e1006(src: &str) -> Vec<(u32, u32)> {
        let (program, _perr) = crate::parser::parse(src.as_bytes(), "d752.c");
        match lower(program) {
            Err(diags) => diags
                .iter()
                .filter(|d| d.code == "E1006")
                .map(|d| (d.span.line, d.span.col))
                .collect(),
            Ok(_) => Vec::new(),
        }
    }

    /// 判据尺（`.work_tmp/st_d752/b/ruler_c2.log`，24 形两侧）：**装得下的元素吃到值位逗号 ⇒ 逐枚各一句**。
    /// 本尺锁的是「句数 + 行 + 一枚元素一句」这一格；**列**那一面实测比 gcc 晚两枚（gcc 落在那一枚
    /// 括号的起点，本站的 AST 只把逗号运算符自己的 token 记进 span）⇒ 那一格另登 ⚪，不在这里锁成假象。
    #[test]
    fn d752_fitting_element_with_a_value_comma_asks_one_sentence_per_element() {
        let cases: &[(&str, usize)] = &[
            ("int arr[2] = { 1, (2, 3) };", 1),
            ("int arr[3] = { 1, (2, 3) };", 1),
            ("int arr[2] = { (1, 2), 3 };", 1),
            ("int arr[4] = { 1, 2, (3, 4) };", 1),
            ("struct S { int a, b; } s = { 1, (2, 3) };", 1),
            ("int arr[2][2] = { {1,2}, {(3,4),5} };", 1),
            ("int arr[2] = { [1] = (1,2) };", 1),
            ("int arr[2] = { (1,2), (3,4) };", 2),
            ("int arr[2] = { 1, (2,3), (4,5) };", 1),
            ("int arr[] = { 1, (2, 3) };", 1),
            ("int arr[] = { (1, 2) };", 1),
            ("int arr[1] = { (1, 2), 3 };", 1),
            ("union U { int a; } u = { (1, 2) };", 1),
            ("struct S { int a, b; } s = { (1, 2), 3 };", 1),
            ("int arr[2] = { [0] = (1, 2), 3 };", 1),
            ("int arr[2] = { 1, 2 + (3, 4) };", 1),
            ("int arr[2][2] = { {1, 2}, {3, (4, 5)} };", 1),
            ("struct T { int a; struct S { int x, y; } b; } t = { 1, { (2, 3), 4 } };", 1),
            ("static int arr[2] = { 1, (2, 3) };", 1),
            ("int arr[2] = { 1, (2, 3) }; int other = 4;", 1),
            ("struct S { int a; }; struct S s = { (1, 2), 3, (4, 5) };", 1),
            ("struct S { int a; } s2 = { (1, 2), 3, (4, 5) };", 1),
            ("int arr[2] = { 1, (2, (3, 4)) };", 1),
        ];
        assert!(cases.len() >= 18, "D752: 拒本不许空转（本数 {} 枚）", cases.len());
        for (src, want) in cases {
            let got = d752_e1006(src);
            assert_eq!(got.len(), *want, "D752: 句数不对: {src} -> {got:?}");
            assert!(got.iter().all(|(line, _)| *line == 1), "D752: 行不对: {src}");
            let mut uniq: Vec<(u32, u32)> = got.clone();
            uniq.sort();
            uniq.dedup();
            assert_eq!(uniq.len(), got.len(), "D752: 逐枚各一句，不许合并: {src}");
        }
    }

    /// 容量那一问是本站的另一半：gcc 对**装不下**的元素根本不求值 ⇒ 那一枚不问（只带 `excess elements`
    /// 的警告、`rc=0` 落产物）。撤掉这一格就会把 🟢 `D748` 二本那两形判死（腿 L1 咬这里）。
    #[test]
    fn d752_capacity_gate_leaves_the_excess_element_unasked() {
        let clean: &[&str] = &[
            "int arr[2] = { 1, 2, (3, 4) };",
            "struct S { int a; } s = { 1, (2, 3) };",
            "int arr[2][1] = { {1}, {2, (3, 4)} };",
            "int arr[1] = { 1, (2, 3) };",
            "int arr[2] = { 1, 2 };",
            "int arr[3] = { 1, 2, 3 };",
            "struct S { int a, b; } s = { 1, 2 };",
            "int arr[2][2] = { {1,2}, {3,4} };",
            "int arr[2] = { [1] = 2 };",
            "int arr[2] = { 1, 2 + 3 };",
            "int arr[2] = { 1, sizeof (int) };",
            "enum { E = 3 }; int arr[2] = { 1, E };",
            "int arr[2] = { 1, (2) };",
            "char m[3] = { 1, 2 };",
            "int arr[2] = { (int){1}, 2 };",
        ];
        assert!(clean.len() >= 14, "D756: 收本不许空转（本数 {} 枚）", clean.len());
        for src in clean {
            assert_eq!(
                d752_e1006(src),
                Vec::<(u32, u32)>::new(),
                "D752: gcc 收/只警告的形被本站判死: {src}"
            );
        }
    }

    /// 整枚初值自己就是那一枚（不是列）时，走 🟢 `D748` 那一臂：本站这一格**不许把它改成两句**，
    /// 也不许因为下钻列而把它丢掉（实测 `int v = (1, 2);` 两侧同句，列差 ⚪）。
    #[test]
    fn d752_leaves_the_whole_initializer_arm_to_d748() {
        for src in [
            "int v = (1, 2);",
            "int v = (1, 2) + 3;",
            "int g; int v = (g, 1);",
        ] {
            assert_eq!(d752_e1006(src).len(), 1, "D752: 非列的初值仍归 D748 那一臂一句: {src}");
        }
    }

    #[test]
    fn d752_has_three_helpers_one_sentence_copy_and_one_push_site() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for name in [
            "fn d752_offense_spans(",
            "fn d752_capacity(",
            "fn d752_elem_ty(",
        ] {
            assert_eq!(code_only.matches(name).count(), 1, "D752: {name} 只许一座");
        }
        assert_eq!(
            code_only
                .matches("\"initializer element is not constant\".to_string()")
                .count(),
            1,
            "D752: 那句只许一抄本（两枚分支汇进同一座发射）"
        );
        assert_eq!(code_only.matches("\"E1006\"").count(), 1, "D752: 一枚码一处分配");
        assert_eq!(
            code_only
                .matches("d752_offense_spans(&v.ty, init, &mut d752_at)")
                .count(),
            1,
            "D752: 这一问只许 E1006 那一座的 else 一枚读者"
        );
        assert_eq!(
            code_only.matches("fn d748_eats_comma_value(").count(),
            1,
            "D752: 值位 walk 只许那一座定义"
        );
        assert_eq!(
            code_only.matches("d748_eats_comma_value(init)").count(),
            2,
            "D752: 整枚初值那一眼只许两枚读者（E1006 那一座 + 本站的非列分支）"
        );
        assert_eq!(
            code_only.matches("d748_eats_comma_value(value)").count(),
            1,
            "D752: 元素位那一眼只许本站一处"
        );
        assert_eq!(
            code_only
                .matches("else if d748_eats_comma_value(init) {")
                .count(),
            1,
            "D752: 不许把 D748 那一臂挪位或复制"
        );
    }

    // ==================== `D823` 站：取址位的 TLS 对象不是地址常量 ====================

    /// 两圈读者共同的采集器：把 parse 与 lower 的诊断并起来，只留 `E1006` 的落点。
    fn d823_hits(src: &str) -> Vec<(u32, u32)> {
        d823_hits_mode(src, false)
    }

    /// `thread_local` 那一枚拼法只在 C23 档是关键字（实测 gcc `-std=gnu2x` 与 `_Thread_local` 同格）
    /// ⇒ 采集器要能带档，否则本站的解析把它当普通标识符，判据根本走不到。
    fn d823_hits_mode(src: &str, c23: bool) -> Vec<(u32, u32)> {
        let opts = crate::parser::ParseOptions {
            is_c23: c23,
            ..Default::default()
        };
        let (program, perr) = crate::parser::parse_with_opts(src.as_bytes(), "d823.c", opts);
        let mut hits: Vec<(u32, u32)> = perr
            .iter()
            .filter(|d| d.code == "E1006")
            .map(|d| (d.span.line, d.span.col))
            .collect();
        if let Err(diags) = lower(program) {
            hits.extend(
                diags
                    .iter()
                    .filter(|d| d.code == "E1006")
                    .map(|d| (d.span.line, d.span.col)),
            );
        }
        hits.sort();
        hits
    }

    /// 判据本体：被取址的那一枚是文件作用域的 `_Thread_local` 对象 ⇒ 这一枚初值不是地址常量。
    /// 每一枚期望列都是 gcc 15.3.0 的 caret（`.work_tmp/st_d823/b/ruler.py` 28 形 × 两侧同尺）。
    #[test]
    fn d823_address_of_a_thread_local_object_is_not_an_address_constant() {
        for (src, want) in [
            ("_Thread_local int ta; int *p = &ta;", vec![(1, 32)]),
            ("_Thread_local int ta; _Thread_local int *p = &ta;", vec![(1, 46)]),
            ("_Thread_local int ta[4]; int *p = ta;", vec![(1, 35)]),
            ("_Thread_local int ta[4]; int *p = &ta[2];", vec![(1, 35)]),
            ("_Thread_local int ta[4]; int *p = &ta[1] + 1;", vec![(1, 35)]),
            ("_Thread_local int ta; long d = (long)&ta;", vec![(1, 32)]),
            ("_Thread_local int ta; int *p = &ta + 1;", vec![(1, 32)]),
            ("_Thread_local int ta; int *p = (int*)(char*)&ta;", vec![(1, 32)]),
            ("_Thread_local int ta; void *v = &ta;", vec![(1, 33)]),
            ("__thread int tb; int *p = &tb;", vec![(1, 27)]),
            ("_Thread_local int ta; struct W{int *q;} w = { &ta };", vec![(1, 47)]),
            (
                "_Thread_local int ta; struct W{int *q; int *r;} w = { .q = &ta };",
                vec![(1, 60)],
            ),
            ("_Thread_local int ta; int *tbl[2] = { &ta, &ta };", vec![(1, 39), (1, 44)]),
            ("_Thread_local int ta; int *p[2][2] = { { &ta }, { } };", vec![(1, 42)]),
            (
                "_Thread_local int ta; struct V{struct {int *q;} in;} v = { { &ta } };",
                vec![(1, 62)],
            ),
            ("_Thread_local struct L{struct L *n;} l = { &l };", vec![(1, 44)]),
            (
                "_Thread_local int ta; _Thread_local struct L{struct L *n;} l = { &l };",
                vec![(1, 66)],
            ),
            (
                "_Thread_local struct S{int k;char *m;} v = {7,\"hi\"}; struct S *vp = &v;",
                vec![(1, 69)],
            ),
            ("_Thread_local int ta; _Thread_local int *arr[2] = { &ta, 0 };", vec![(1, 53)]),
            ("_Thread_local int ta; _Static_assert(1, \"x\"); int *p = &ta;", vec![(1, 56)]),
            ("_Thread_local int ta __attribute__((weak)); int *p = &ta;", vec![(1, 54)]),
            ("_Thread_local int ta; _Thread_local int *tp; int **pp = &tp;", vec![(1, 57)]),
        ] {
            assert_eq!(d823_hits(src), want, "落点逐位同 gcc: {src}");
        }
        // C23 那一枚拼法与 `_Thread_local` 同格（实测 A21 两侧同句同列）
        assert_eq!(
            d823_hits_mode("thread_local int tc; int *p = &tc;", true),
            vec![(1, 31)],
            "C23 档的 `thread_local` 也要走到同一判据"
        );
    }

    /// 第二位读者：块作用域 `static` 的初值从前整条不问这一格（实测 gcc 拒、本站落产物）。
    #[test]
    fn d823_asks_the_same_question_in_a_block_scope_static_initializer() {
        for (src, want) in [
            (
                "_Thread_local int ta; void f(void){ static int *tbl[2] = { &ta, 0 }; }",
                vec![(1, 60)],
            ),
            (
                "_Thread_local int ta; void f(void){ static struct W{int *q;} w = { &ta }; }",
                vec![(1, 68)],
            ),
            ("_Thread_local int ta; void f(void){ static int *p = &ta; }", vec![(1, 53)]),
        ] {
            assert_eq!(d823_hits(src), want, "块作用域那一圈同尺: {src}");
        }
    }

    /// 判据的轴是**被取址者**有没有 TLS 存储期，不是取址方自己的存储期，也不是「有没有取址」。
    /// 这一本一枚都不许红：收的那一侧全是量出来的（`.work_tmp/st_d823/b/` 的 A6/A7/A8/A15/B5/B6/C1/C4/C6/C7/C10）。
    #[test]
    fn d823_does_not_ask_about_addresses_it_must_accept() {
        for src in [
            "extern int ext; _Thread_local int *p = &ext;",
            "static int loc = 9; _Thread_local int *p = &loc;",
            "int g; int *p = &g;",
            "int g; long d = (long)&g;",
            "int g; void *v = &g;",
            "int g; int *arr[2] = { &g, 0 };",
            "void f(void); int g; long d = (long)&f;",
            "_Thread_local int ta; int n = sizeof(&ta);",
            "_Thread_local int ta; typeof(&ta) q = 0;",
            "_Thread_local int ta; void f(void){ int *q = &ta; (void)q; }",
            "int g; void f(void){ static int *p = &g; }",
            "int g; int *p = &g; _Thread_local int *tp = &g;",
        ] {
            assert_eq!(d823_hits(src), vec![], "这一形 gcc 收: {src}");
        }
    }

    /// 同一枚初值只许一句：上面那几问（`D734`/`D748`/`D752`/原有的常量问）有落点时，
    /// 本站这一问闭嘴。`?:` 那一格实测仍由原有的问答，且**仍带它自己的异位**（⚪ 新登的那一枚）。
    #[test]
    fn d823_never_double_answers_the_same_initializer() {
        for (src, want) in [
            // `?:` 那一格：本站仍只一句，落点仍是 `?`（异位归新登的 ⚪）
            ("_Thread_local int ta; int *p = &ta ? &ta : 0;", vec![(1, 45)]),
            ("int g; int *p = g==0 ? 0 : &g;", vec![(1, 30)]),
            // 值位那几问的落点不许被本站抢走（`D734` 那一问有落点时本站闭嘴；那一枚的异位另登）
            ("_Thread_local int ta; long v = (long)(int){7} + (long)&ta;", vec![(1, 58)]),
            ("_Thread_local int ta; int *p = (int*)(1, &ta);", vec![(1, 32)]),
            ("int f(void); int u = f();", vec![(1, 22)]),
            ("long v = (int){7};", vec![(1, 10)]),
            ("int a[2]; int v = a[0];", vec![(1, 19)]),
        ] {
            assert_eq!(d823_hits(src), want, "一句都不许多: {src}");
        }
    }

    /// 聚合体的元素位各问各的：本站那一句不许被同枚里别枚元素的句子挤掉。
    /// gcc 在这一形还多交一句**类型不匹配**（`initialization of \u{2018}int *\u{2019} from \u{2018}long int\u{2019} …`），
    /// 那一句属于初值位的类型问族（本站全树没有 ⇒ 另登），本站本枚只管自己那一句在不在。
    /// 聚合体里的两问并存那一格**本站不收**：别问（`D734` 的值位复合字面量）已有句子时，
    /// 本站这一问被门槛挡住 ⇒ gcc 两句都交、本站只交一句。实测（`.work_tmp/st_d823/b/`）：
    /// `{ (int[]){0}, &ta }` 两侧同交 1:51（别问没句子 ⇒ 本站这一问走到）；
    /// `{ &ta, (long)(int){7} }` gcc 交 1:39 + 1:44，本站只交 1:44 ⇒ 门槛在聚合体那一圈偏粗，另登 ⚪。
    #[test]
    fn d823_aggregate_gate_records_its_own_coarseness() {
        assert_eq!(
            d823_hits("_Thread_local int ta; int *tbl[2] = { (int[]){0}, &ta };"),
            vec![(1, 51)],
            "别问没句子时本站这一问要走到"
        );
        assert_eq!(
            d823_hits("_Thread_local int ta; int *tbl[2] = { &ta, (long)(int){7} };"),
            vec![(1, 44)],
            "别问已有句子时本站闭嘴（gcc 这一形两句，那一句的户头另登）"
        );
    }

    /// 本站不收的三格，逐枚钉住**现在那张坏脸**（每一枚在台账上都有户头）；
    /// 第一枚曾经也是不收的一格，🟢 `D829` 之后反过来钉住它现在收的那一句。
    #[test]
    fn d823_records_its_open_neighbors() {
        // 🟢 `D829`：块作用域 TLS 的名字另有按函数分圈的那一本 ⇒ 这一形现在同句同位。
        // 撤那本名册 ⇒ 这一枚回到 `vec![]`（本站收非法程序、落坏产物）。
        assert_eq!(
            d823_hits("_Thread_local int ta; void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }"),
            vec![(1, 81)],
            "块作用域 TLS 那一形已由 🟢 D829 答（gcc 同位 1:81，量于本文件上方）"
        );
        // 🔴 新登（名字查找那一族，与 ⚪ `D757` 同句不同位）：取一枚还没声明的对象的地址
        assert_eq!(
            d823_hits("int *r = &g; int g;"),
            vec![],
            "未声明的名字本站现在整条不交（假收非法程序那一格归它自己的户头）"
        );
        // 🟢 `D827`：同一座的**严重度**臂已由那一枚本站收掉 ⇒ 反着钉住现在这张好脸
        // （`int g; int arr[(long)&g ? 2 : 3];` gcc 一句 warning@1:1 且落产物）
        let (program, perr) =
            crate::parser::parse(b"int g; int arr[(long)&g ? 2 : 3];", "d823-vla.c");
        let mut diags: Vec<Diagnostic> = perr;
        match lower(program) {
            Ok((_, w)) => diags.extend(w),
            Err(e) => diags.extend(e),
        }
        assert!(
            !diags.iter().any(|d| d.code == "E1141")
                && diags.iter().any(|d| d.code == "E1151"
                    && d.sev == crate::diagnostics::Severity::Warning
                    && (d.span.line, d.span.col) == (1, 1)),
            "D827 已收 ⇒ 这一形要 warning@1:1（E1151）而不是 error：{diags:?}"
        );
        // `int g; int x = g;` 那一格原本归 🔴 `D742`（本枚不许替它答），🟢 `D742` 站落地后**它也答**：
        // 实测 `int g; _Thread_local int x = g;` 交一句 `E1006`、落在初值那一枚名字 `g` 上（`1:30`）
        // ⇒ 本枚 TLS 那一问照旧闭嘴（TLS 那一格由 🟢 `D823` 自己答，两问不并成一格）。
        assert_eq!(d823_hits("int g; _Thread_local int x = g;"), vec![(1, 30)]);
    }

    /// 形状账：一座判据、一份抄本、一枚码、两圈读者都走同一座发射。
    #[test]
    fn d823_one_seat_one_copy_and_two_readers() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for name in [
            "fn d823_tls_object_names(",
            "fn d823_tls_addr_spans(",
            "fn d823_addr_is_tls(",
            "fn d823_offense_span(",
            "fn d823_addr_chain(",
            "fn e1006_emit(",
        ] {
            assert_eq!(code_only.matches(name).count(), 1, "D823: {name} 只许一座");
        }
        assert_eq!(code_only.matches("\"E1006\"").count(), 1, "D823: 一枚码一处分配");
        assert_eq!(
            code_only
                .matches("initializer element is not constant\".to_string()")
                .count(),
            1,
            "D823: 那句只许一抄本（两圈读者汇进同一座发射）"
        );
        assert_eq!(
            code_only.matches("e1006_emit(&mut cx, ").count(),
            3,
            "D823: 发射位仍一座，读者三位（文件作用域 + 块作用域 static 的值位那一问 + 块作用域 static 的 TLS 那一问）\n
             —— 第三位是 🟢 `D742` 站按实测加的本函数名册那一问，两问共用同一座发射，不许各写一份句子"
        );
        assert_eq!(
            code_only.matches("d823_tls_addr_spans(init, ").count(),
            2,
            "D823: 这一问的 walk 只许两圈读者各叫一次"
        );
        assert_eq!(
            code_only.matches("d829_tls_names_by_function(").count(),
            2,
            "D829: 按函数分圈的名册只许一座定义 + 一处取用"
        );
    }

    /// `D829` 判据本体：块作用域 `_Thread_local static` 的地址当静态初值 ⇒ 同一句、同落点。
    /// 每一枚列都是 gcc 15.3.0 的 caret（`.work_tmp/st_d829/ruler.py`，14 形 × 两侧同尺；
    /// 修前的脸是本站 `rc=0` 落产物，那一枚指针铺的是零／绝对地址）。
    #[test]
    fn d829_address_of_a_block_scope_thread_local_static_is_refused() {
        for (src, want) in [
            (
                "void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }",
                vec![(1, 59)],
            ),
            (
                "void f(void){ _Thread_local static int x; static int *tbl[1] = { &x }; (void)tbl; }",
                vec![(1, 66)],
            ),
            (
                "void f(void){ static _Thread_local int x = 5; static int *p = &x; (void)p; }",
                vec![(1, 63)],
            ),
            (
                "void f(void){ _Thread_local static int arr[4]; static int *p = arr; (void)p; }",
                vec![(1, 64)],
            ),
            (
                "void f(void){ _Thread_local static int x; static int *p = &x + 1; (void)p; }",
                vec![(1, 59)],
            ),
            (
                "void f(void){ _Thread_local static int x; static long d = (long)&x; (void)d; }",
                vec![(1, 59)],
            ),
            (
                "int x; void f(void){ _Thread_local static int x; static int *p = &x; (void)p; }",
                vec![(1, 66)],
            ),
            (
                "int x; void f(void){ { _Thread_local static int x; static int *p = &x; (void)p; (void)x; } }",
                vec![(1, 68)],
            ),
            // 文件作用域的 TLS 名在块作用域那圈也照得到（🟢 `D823` 的第二位读者）
            (
                "_Thread_local int ta; void f(void){ static int *p = &ta; (void)p; }",
                vec![(1, 53)],
            ),
        ] {
            assert_eq!(d823_hits(src), want, "D829: {src}");
        }
    }

    /// `D829` 的界：名册**按函数**分圈 ⇒ 别的函数里的同名 TLS、本函数里没有 TLS 的那一枚、
    /// 以及内层块的 TLS 渗到外层块，都不许判死。撤分岔（并成一本全局名册）⇒ 前两形当场红；
    /// 撤按函数取圈 ⇒ 内层块那一形当场红。每形都是 gcc 收的（`.work_tmp/st_d829/`）。
    /// 注：N4（别的函数里的同名 TLS 且**没有**文件作用域同名）gcc 那句是 `‘x’ undeclared`
    /// ⇒ 那一格归 🔴 `D828`（未声明名），不在这一问里。
    #[test]
    fn d829_tls_names_are_scoped_per_function_and_do_not_over_refuse() {
        for src in [
            "int x; void g(void){ _Thread_local static int x; (void)x; } void f(void){ static int *p = &x; }",
            "void f(void){ static int x; static int *p = &x; (void)p; }",
            "void f(void){ _Thread_local static int x; static long s = sizeof(&x); (void)s; }",
            "int g; void f(void){ _Thread_local static int x; static int *p = &g; (void)p; (void)x; }",
            "int x; void f(void){ { _Thread_local static int x; (void)x; } static int *p = &x; (void)p; }",
        ] {
            assert_eq!(d823_hits(src), vec![], "D829 过拒: {src}");
        }
    }

    // ── `D851`：被调用的那枚东西不是函数/函数指针（gcc 那句 `called object …`）──────

    /// 判据尺：`.work_tmp/st_d851/b_forms.sh` 二十六形 × `-std=gnu23` / `-std=gnu89` / `-fpermissive`
    /// 三档，读数 `.work_tmp/st_d851/ruler_std-gnu23.log`、`ruler_std-gnu89.log`、`ruler_perm.log`
    /// ⇒ 三档都 **`MISMATCH` 零条**（`rc`、产物在不在、能不能链接三样两侧同档）。
    fn d851_ask(src: &str) -> Vec<(u32, u32, String)> {
        let (program, _perr) = crate::parser::parse(src.as_bytes(), "d851.c");
        let (module, _) = lower(program).unwrap_or_else(|d| panic!("D851 lower {src}: {d:?}"));
        match validate(&module) {
            Ok(()) => Vec::new(),
            Err(diags) => diags
                .iter()
                .filter(|d| d.code == "E1155")
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect(),
        }
    }

    fn d851_named(n: &str) -> String {
        format!("called object ‘{n}’ is not a function or function pointer")
    }

    fn d851_anon() -> String {
        "called object is not a function or function pointer".to_string()
    }

    /// 点名那一臂（实测同尺 P1/P2/P3/P9/P10/P13/P15/Q1 八形，三档同判）：`int`、`char *`、数组、
    /// `double`、struct 变量、typedef 名、`typeof` 变量、`void *` 在调用位 ⇒ 各一句，**行与列都和 gcc 同**。
    #[test]
    fn d851_a_non_callable_named_callee_is_asked_with_the_gcc_sentence() {
        for (src, col, name) in [
            ("int main(void){ int x; return x(1); }", 31, "x"),
            ("int main(void){ char *s; return s(1); }", 33, "s"),
            ("int main(void){ int arr[2]; return arr(0); }", 36, "arr"),
            ("int main(void){ double d; d(1); return 0; }", 27, "d"),
            ("struct S { int a; }; int main(void){ struct S s; s(1); return 0; }", 50, "s"),
            ("typedef int T; int main(void){ T t; return t(1); }", 44, "t"),
            ("int main(void){ int x; typeof(x) y; y(1); return 0; }", 37, "y"),
            ("int main(void){ void *p; return p(1); }", 33, "p"),
        ] {
            let want = vec![(1, col, d851_named(name))];
            assert_eq!(d851_ask(src), want, "D851 点名那一臂: {src}");
        }
    }

    /// 不点名那一臂（实测同尺 P4/P14/Q4）：被调用者不是具名对象（`f()(2)`、`f` 的前向声明、`s.a(1)`）
    /// ⇒ **同一句但不带名字**，列也和 gcc 同。
    #[test]
    fn d851_a_non_ident_callee_says_the_same_sentence_without_a_name() {
        for (src, col) in [
            ("int f(void){ return 1; } int main(void){ return f()(2); }", 49),
            ("int f(void); int main(void){ return f()(2); }", 37),
            ("struct S { int a; }; int main(void){ struct S s; return s.a(1); }", 57),
        ] {
            assert_eq!(d851_ask(src), vec![(1, col, d851_anon())], "D851 不点名: {src}");
        }
    }

    /// 每一枚调用点各一句（实测同尺 P11：`x(1); x(2);` ⇒ gcc `1:28` 与 `1:34` 两句，本站同）。
    /// 这一本锁的是「句数跟着调用点走、不按名字去重」那一格。
    #[test]
    fn d851_asks_one_sentence_per_call_site() {
        assert_eq!(
            d851_ask("int main(void){ int x = 0; x(1); x(2); return 0; }"),
            vec![(1, 28, d851_named("x")), (1, 34, d851_named("x"))],
            "D851: 两个调用点不许并成一句"
        );
    }

    /// 那一句只落在**最内侧那一层非法应用**上（gcc 交 `error_mark_node` 后外层不再检查）：
    /// 实测同尺 R2/R3（`g()(2)("y")`、再套一层）都只有一句 `1:44`，R4（`x(1)(2)`）只有一句 `1:31` 点名 `x`。
    /// 撤 `d851_asked_deeper` 那道闸 ⇒ 本尺三形当场各多一句（本站修前实测交两句）。
    #[test]
    fn d851_the_sentence_lands_only_on_the_innermost_illegal_application() {
        for (src, want) in [
            (
                "int g(void){return 1;} int h(void){ return g()(2)(\"y\"); }",
                vec![(1, 44, d851_anon())],
            ),
            (
                "int g(void){return 1;} int h(void){ return g()(2)(\"y\")(\"z\"); }",
                vec![(1, 44, d851_anon())],
            ),
            ("int main(void){ int x; return x(1)(2); }", vec![(1, 31, d851_named("x"))]),
        ] {
            assert_eq!(d851_ask(src), want, "D851 最内侧那一层: {src}");
        }
    }

    /// 反面（过拒控制，实测同尺 P6/P7/P8/Q2/Q3/Q6 全 `rc=0` 且落产物、一句不交）：函数指针、
    /// 退化出的函数指针数组元素、cast 到函数指针、具原型调用都不许问这一句。
    #[test]
    fn d851_callable_shapes_are_not_asked() {
        for src in [
            "void (*fp)(void); int main(void){ fp(); return 0; }",
            "int (*g)(int); int main(void){ return g(1); }",
            "int f(int a){ return a; } int main(void){ return f(1); }",
            "void (*tab[2])(void); int main(void){ tab[0](); return 0; }",
            "int f(void){return 1;} int main(void){ return ((int(*)(void))f)(); }",
            "typedef int FT(int); FT *fp; int main(void){ return fp(1); }",
        ] {
            assert_eq!(d851_ask(src), vec![], "D851 过拒: {src}");
        }
    }

    /// 🔴 `D851` 的另一面：隐式声明进来的名字在 gcc 眼里是 `int ()` ⇒ **可调用**（实测同尺 R1 在
    /// `-std=gnu23 -fpermissive` 与 `-std=gnu89` 两支都 `rc=0` 落产物），链上去那一层才问、且不点名。
    /// 撤 `d851_stamp_implicit_callee` ⇒ R1 当场多一句点名 `undef_fn` 且 `rc=1` 不落产物（本站修前实测）。
    #[test]
    fn d851_an_implicitly_declared_callee_stays_callable() {
        assert_eq!(
            d851_ask("int main(void){ return undef_fn(1); }"),
            vec![],
            "D851: 隐式声明的 callee 是可调用形，不许问那一句"
        );
        assert_eq!(
            d851_ask("int main(void){ return undef_fn(1)(\"x\"); }"),
            vec![(1, 24, d851_anon())],
            "D851: 链上去的那一层问一句、不点名"
        );
    }

    /// `__builtin_*` 那一族不走 `Function` 类型 ⇒ 不问（实测同尺 Q5 `rc=0` 落产物）。
    #[test]
    fn d851_builtin_callees_are_not_asked() {
        for src in [
            "int main(void){ return __builtin_abs(-1); }",
            "int main(void){ return __builtin_popcount(7); }",
        ] {
            assert_eq!(d851_ask(src), vec![], "D851 内置调用过拒: {src}");
        }
    }

    /// 一句一抄本 + 一枚码一处分配 + 每一道闸一座：本枚改动的四张判据位各一座，句子只有一份。
    #[test]
    fn d851_one_sentence_one_copy_and_every_gate_one_site() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            code_only
                .matches("is not a function or function pointer")
                .count(),
            1,
            "D851: 一句一抄本（点名与不点名共用同一份句子）"
        );
        assert_eq!(code_only.matches("\"E1155\"").count(), 1, "D851: 一枚码一处分配");
        for name in [
            "fn d851_is_callable(",
            "fn d851_callee_needs_sentence(",
            "fn d851_asked_deeper(",
        ] {
            assert_eq!(code_only.matches(name).count(), 1, "D851: 那道闸只许一座（{name}）");
        }
        let pcode = include_str!("parser.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let pcode_only: String = pcode
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            pcode_only.matches("fn d851_stamp_implicit_callee(").count(),
            1,
            "D851: 打函数类型那一座"
        );
        assert_eq!(
            pcode_only
                .matches("Self::d851_stamp_implicit_callee(")
                .count(),
            1,
            "D851: 读者只许一位（隐式声明那一闸之后）"
        );
    }

    // ── `D742`：取值位的标识符在文件作用域初值里不是常量 ────────────────────────────

    /// 采集器：只收 `E1006` 的 (行, 列)。档走 C23 —— `constexpr` 那一形只在 C23 档是关键字。
    fn d742_hits(src: &str) -> Vec<(u32, u32)> {
        d823_hits_mode(src, true)
    }

    /// 拒侧（实测宿主 gcc 15.3.0 `-std=gnu23` 同一句、同一列）：声明过、非 `const`、又不是退化的对象名
    /// 在初值里是**取值** ⇒ 不是链接期常量。修前这四形本站全 `rc=0` 落产物 ⇒ 坏 `.o` 那一格。
    #[test]
    fn d742_a_declared_non_const_object_name_is_not_a_constant() {
        for (src, col) in [
            ("int g; int h = g;", 16),
            ("extern int e; int v = e;", 23),
            ("int g; int h = -g;", 16),
            ("int g; long v = (long)g;", 17),
        ] {
            assert_eq!(d742_hits(src), vec![(1, col)], "D742 拒侧: {src}");
        }
    }

    /// 那一问跟着名字**走进**表达式（加法/取负/逗号/数组元素/指定元素/结构体元素/复合字面量），
    /// 每一枚初值各一句。列的粒度与 gcc 差一档（gcc 落整枚初值起点、本站落它内部那一枚名字）
    /// ⇒ 那一格已在 ⚪ `D741`，不在这里锁成假象。
    #[test]
    fn d742_the_question_follows_the_name_into_expressions() {
        for (src, col) in [
            ("int g; int h = g + 1;", 21),
            ("int g; int v = (1, g);", 18),
            ("int g; int arr[2] = { g, 1 };", 21),
            ("struct S { int a; }; int g; struct S s = { g };", 42),
            ("int g; int arr[2] = { [1] = g };", 21),
            ("int g; int v = (int){g};", 16),
        ] {
            let hits = d742_hits(src);
            assert_eq!(hits.len(), 1, "D742 逐枚各一句: {src} → {hits:?}");
            assert_eq!(hits[0], (1, col), "D742 落点: {src}");
        }
    }

    /// 豁免面（实测同尺与 gcc 同收 `rc=0` 落产物）：枚举常量、`const` 与 `static const` 常量对象的
    /// 取值在文件作用域初值里合法 ⇒ 一枚都不许多拒。撤名册的 `value` 那一档 ⇒ 本尺当场红。
    #[test]
    fn d742_enum_constants_and_const_objects_may_be_taken_as_values() {
        for src in [
            "enum { E = 3 }; int v = E;",
            "const int k = 1; int v = k;",
            "static const int k = 4; int v = k;",
        ] {
            assert_eq!(d742_hits(src), vec![], "D742 过拒: {src}");
        }
    }

    /// C23 `constexpr` 隐含 `const`：`constexpr int c = 7; int v = c;` gcc `rc=0` 落产物。
    /// `parse_type_mode` 每次解析类型说明符都把 `spec_quals` 洗成 `NONE`，CONST 只剩在 `decl_attrs` 里
    /// ⇒ 靠 `parser::d742_decl_quals` 那座补回 `VarDecl.quals`。反面（`int g = 5; int h = g;` 照拒）
    /// 钉住这不是一枚一律放行。
    #[test]
    fn d742_constexpr_implies_const_for_the_value_question() {
        assert_eq!(
            d742_hits("constexpr int c = 7; int v = c;"),
            vec![],
            "D742: constexpr 的隐含 const 丢了就会多拒"
        );
        assert_eq!(
            d742_hits("int g = 5; int h = g;"),
            vec![(1, 20)],
            "D742: 非 const 的对象名照拒"
        );
    }

    /// 另一面（实测同尺与 gcc 同收）：函数名与数组名在初值里退化 ⇒ 链接期**地址**常量，本枚不许问；
    /// 显式取址那一族由 🟢 `D823` 答，也不归这里。撤名册的 `addr` 那一档 ⇒ 前两形当场红。
    #[test]
    fn d742_function_and_array_names_decay_to_address_constants() {
        for src in [
            "int f(void); int (*fp)(void) = f;",
            "extern char msg[]; char *p = msg;",
            "int g; int *p = &g;",
        ] {
            assert_eq!(d742_hits(src), vec![], "D742 退化那一档过拒: {src}");
        }
    }

    /// 名册里**没有**的名字（未声明那一族）本枚闭嘴：gcc 那句是 `‘zz’ undeclared`，归 🔴 `D828`
    /// ⇒ 本枚不替那一格答，也不许把它算成自己的读数。
    #[test]
    fn d742_undeclared_names_are_not_this_cells_question() {
        assert_eq!(d742_hits("int v = zz;"), vec![], "D742: 未声明名归 D828，不在这一问里");
    }

    /// 形状账：名册一座、constexpr 那一座一处、十一处 VarDecl 的 `quals` 同一个读者，
    /// 而取值那一臂不再「凡是名字都放行」（剩下的两枚 `Expr::Ident { .. } => true` 属地址目标那一族）。
    #[test]
    fn d742_one_name_table_one_constexpr_seat_and_no_blanket_pass() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(code_only.matches("fn d742_names(").count(), 1, "D742: 名册只许一座");
        assert_eq!(
            code_only
                .matches("fn is_static_initializer(expr: &Expr, names: &D742Names) -> bool {")
                .count(),
            1,
            "D742: 判据一座且只接一名册"
        );
        assert_eq!(
            code_only.matches("Expr::Ident { .. } => true,").count(),
            2,
            "D742: 取值那一臂不许留「凡是名字都放行」"
        );
        let pcode = include_str!("parser.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let pcode_only: String = pcode
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            pcode_only
                .matches("fn d742_decl_quals_with(&self, is_constexpr: bool)")
                .count(),
            1,
            "D742: 补 CONST 那一座判据只许一份"
        );
        assert_eq!(
            // 合并后 `parse_func_ptr_inner_inner` 并进 `process_star_chain_iterative`，
            // 两处同形的 VarDecl 收成一处 ⇒ 11 → 9（仍覆盖所有 VarDecl 构造点）。
            pcode_only.matches("quals: self.d742_decl_quals").count(),
            9,
            "D742: 十一处 VarDecl 的 quals 全走这座（九处带本条声明自己的 attrs 快照、两处读旗）"
        );
    }

    // ── `D742` 的第二位读者：块作用域 `static` 的初值 ─────────────────────────

    /// 同一句判据、第二个座位（实测宿主 gcc 15.3.0 `-std=gnu23` 与 `-std=gnu89` 同判，
    /// `.work_tmp/st_d742c/b_forms.sh`）：块作用域 `static` 的初值里取值一枚不带常量值的名字 ⇒ 同一句、同一列。
    /// 修前这十形一律 `rc=0` **落产物**（`.work_tmp/st_d742c/ruler_std=gnu23.log` 修前 `MISMATCH 8`）⇒ 坏 `.o` 那一格。
    #[test]
    fn d742_block_scope_statics_ask_the_same_value_question() {
        for (src, col) in [
            ("void f(void){ static int g; static int h = g; }", 44),
            ("void f(void){ int g; static int h = g; }", 37),
            ("void f(void){ extern int e; static int h = e; }", 44),
            ("int g; void f(void){ static int h = g; }", 37),
            ("void f(void){ static int g; static int h = -g; }", 44),
            ("void f(void){ static int g; static long h = (long)g; }", 45),
            ("void f(int p){ static int h = p; }", 31),
            ("int g; void f(void){ static int h = g; static int *p = &g; }", 37),
            ("void f(void){ int a[4]; static int h = a[0]; }", 40),
            ("void f(void){ static int g; void g2(void){ static int h = 5; } static int k = g; }", 79),
            ("int arr[4]; void f(void){ static int *p = arr; static int h = arr[0]; }", 63),
        ] {
            assert_eq!(d742_hits(src), vec![(1, col)], "D742 块作用域值位: {src}");
        }
    }

    /// 块作用域的**豁免面**（实测同尺 E1-E9 与 gcc 两侧同收 `rc=0`）：字面量、枚举常量、
    /// `static const` 常量对象、显式取址、函数名退化、块作用域数组名退化、`constexpr`、复合字面量。
    /// 撤名册的 `value` 那一档 ⇒ `static const` 与 `constexpr` 两形当场红（多拒）。
    #[test]
    fn d742_block_scope_exemptions_stay_accepted() {
        for src in [
            "void f(void){ static int h = 5; }",
            "enum { E = 3 }; void f(void){ static int h = E; }",
            "void f(void){ static const int k = 1; static int h = k; }",
            "int g; void f(void){ static int *p = &g; }",
            "int f2(void); void f(void){ static int (*fp)(void) = f2; }",
            "void f(void){ static int arr[4]; static int *p = arr; }",
            "constexpr int c = 7; void f(void){ static int h = c; }",
            "void f(void){ static int h = (int){2}; }",
            "void f(void){ static int h; static int *p = &h; }",
        ] {
            assert_eq!(d742_hits(src), vec![], "D742 块作用域过拒: {src}");
        }
    }

    /// 名册按**函数分圈、遮蔽不是并集**（与 🟢 `D829` 同一位口径）：`f` 里的 auto `k` 遮蔽文件作用域的
    /// `const int k` ⇒ `f` 那一形拒（实测 gcc `1:54`），而**别的函数**里同一枚文件名册照旧可取值
    /// （`g` 那一形两侧同收）。撤分圈（只并用文件名册）⇒ 前两形红；撤遮蔽 ⇒ 第一形红。
    #[test]
    fn d742_block_scope_table_is_shadowed_per_function_not_merged() {
        assert_eq!(
            d742_hits("const int k = 1; void f(void){ int k; static int h = k; } void g(void){ static int j = k; }"),
            vec![(1, 54)],
            "D742: 遮蔽要生效，但只在本函数那一圈"
        );
        assert_eq!(
            d742_hits("void f(void){ int k; static int h = 1; } const int q = 2; void g(void){ static int j = q; }"),
            vec![],
            "D742: 别的函数里的 const 文件名册不许被 f 的局部名污染"
        );
    }

    /// 座位账：块作用域那一圈只添「读名册的那一问」，句子仍走同一座发射（🟢 `D823` 的 `e1006_emit`），
    /// 三座名字收集器各一座。
    #[test]
    fn d742_block_scope_seats_are_one_each() {
        let code = include_str!("ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        let code_only: String = code
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for name in [
            // 改钉（12-02）：两枚「克隆回来再改」的方法换成就地改 / 还原三件套，
            // 判据仍是「一处规则一处座位」。
            "fn d742_apply_function(",
            "fn d742_mark(",
            "fn d742_restore(",
            "fn d742_plain_local_names(",
            "fn d742_walk_block(",
            "fn d742_walk_stmt(",
        ] {
            assert_eq!(code_only.matches(name).count(), 1, "D742: {name} 只许一座");
        }
        assert_eq!(
            code_only
                .matches("is_static_initializer(init, d742_here)")
                .count(),
            1,
            "D742: 块作用域那一圈只叫一次值位问"
        );
    }
}
