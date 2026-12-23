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
