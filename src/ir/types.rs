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
    /// x86_64 MIR unified-SSA handoff: `Some(set)` means the optimizer skipped
    /// the AST-roundtrip SSA pipeline and the listed functions run those SSA
    /// passes directly in MIR before lowering.  `None` preserves legacy path.
    pub(crate) ssa_pass_funcs: Option<std::collections::HashSet<String>>,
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
            ssa_pass_funcs: None,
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
