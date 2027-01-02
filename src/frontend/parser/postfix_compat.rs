impl<'a> Parser<'a> {
    /// 解析已得表达式上的后缀运算符（调用、下标、成员访问等）
    fn parse_postfix_suffix(&mut self, mut e: Expr, sp: Span) -> Option<Expr> {
        loop {
            match self.cur.kind {
                TokKind::LParen => {
                    // 函数调用: 支持标识符和函数指针表达式
                    let mut callee_expr = e.clone();
                    self.advance();
                    // 第二个参数是类型名的内建 (判据来自内置符号表, 见
                    // `builtin_symbols::TYPE_ARG_BUILTINS` —— D3)
                    if let Expr::Ident { name, .. } = &callee_expr {
                        if crate::cpp::builtin_symbols::takes_type_args(&name.name, 1) {
                            let va_arg_span = name.span.clone();
                            let ap = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let arg_ty = self.parse_type()?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::VaArg {
                                ap: Box::new(ap),
                                ty: arg_ty,
                                span: va_arg_span,
                            };
                            continue;
                        }
                        // __builtin_va_arg_pack(): 空参数列表, 作为最后一个实参转发当前函数全部变参
                        if name.name == "__builtin_va_arg_pack" {
                            let span_pack = name.span.clone();
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::VaArgPack {
                                span: span_pack,
                                ty: int_t(),
                            };
                            continue;
                        }
                        // 两个实参都是类型名的内建 (__builtin_types_compatible_p)
                        if crate::cpp::builtin_symbols::takes_type_args(&name.name, 2) {
                            let ty1 = self.parse_type()?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let ty2 = self.parse_type()?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            // 解析 typedef 别名以比较真实类型
                            let ty1 = if let Type::Named(ref n) = ty1 {
                                self.typedefs.get(n.as_str()).cloned().unwrap_or(ty1)
                            } else {
                                ty1
                            };
                            let ty2 = if let Type::Named(ref n) = ty2 {
                                self.typedefs.get(n.as_str()).cloned().unwrap_or(ty2)
                            } else {
                                ty2
                            };
                            let v = if Self::types_compatible(&ty1, &ty2) { 1 } else { 0 };
                            e = Expr::Int {
                                v: v as i128,
                                span: sp.clone(),
                                ty: int_t(),
                            };
                            continue;
                        }
                        // __builtin_choose_expr(cond, expr1, expr2): 编译期条件选择
                        if name.name == "__builtin_choose_expr" {
                            let cond = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let expr1 = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let expr2 = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            let chosen = match const_eval::eval(&cond) {
                                Ok(v) if v != 0 => expr1,
                                Ok(_) => expr2,
                                Err(_) => {
                                    self.diags.push(Diagnostic::err(
                                        "E0013",
                                        "__builtin_choose_expr condition is not constant",
                                        sp.clone(),
                                    ));
                                    expr2
                                },
                            };
                            e = chosen;
                            continue;
                        }
                        // __builtin_tgmath(funcs..., args...): 类型泛型分派。
                        // glibc 的 <tgmath.h> 把每个数学宏都展开成本内建
                        // （如 sqrt(x) → __builtin_tgmath(sqrtf, sqrt,
                        // sqrtl, __builtin_sqrtf128, x)）；不实现它连
                        // `#include <tgmath.h>` 的普通用例都过不了。
                        // 按尾部实参合成的“选择类型”在候选里挑参数类型匹配的
                        // 那个，退化成对它的普通调用。
                        if name.name == "__builtin_tgmath" {
                            let mut targs: Vec<Expr> = Vec::new();
                            if self.cur.kind != TokKind::RParen {
                                loop {
                                    targs.push(self.parse_expr_bp(2)?);
                                    if self.cur.kind == TokKind::Comma {
                                        self.advance();
                                        continue;
                                    }
                                    break;
                                }
                            }
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = self.lower_builtin_tgmath(targs, sp.clone());
                            continue;
                        }
                        // __builtin_constant_p(expr): 只判断，不执行参数。
                        if name.name == "__builtin_constant_p" {
                            let arg = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            if const_eval::is_constant(&arg) {
                                e = Expr::Int {
                                    v: 1,
                                    span: sp.clone(),
                                    ty: int_t(),
                                };
                            } else {
                                // 不急切折 0: 保留调用, 交给 IPA modref (若实参被证明
                                // 不会改写则折 1) / SCCP / 后端兜底 (折 0)。与
                                // __builtin_expect 的"parser 不折"政策一致。
                                e = Expr::Call {
                                    callee: Box::new(callee_expr.clone()),
                                    args: vec![arg],
                                    span: sp.clone(),
                                    ty: int_t(),
                                };
                            }
                            continue;
                        }
                        // __builtin_object_size / __builtin_dynamic_object_size(ptr, type):
                        // 编译期对象大小。两个名字同型（返回 size_t），dcc 在解析期就折成常量
                        // （内核把它用在 `if (p_size != SIZE_MAX)` 之类的常量比较里）。
                        //
                        // 未知时按 `type & 2` 取值：mode 0/1 → `(size_t)-1`，mode 2/3 → 0。
                        // 不能用 `unwrap_or(-1)` 对所有 mode 一律答 -1，也不能把不完整数组
                        // 当成大小 0（`clear_bss()` 的 `memset(__bss_start, …)` 撞的就是后者）。
                        if name.name == "__builtin_object_size"
                            || name.name == "__builtin_dynamic_object_size"
                        {
                            let ptr = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            let type_arg = self.parse_expr_bp(2)?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            let mode = const_eval::eval(&type_arg).unwrap_or(0);
                            let size = const_eval::object_size_value(&ptr, mode);
                            // 声明的返回类型是 size_t（见 builtin_return_type 的
                            // `__builtin_object_size | __builtin_dynamic_object_size` 分支）：
                            // 折叠结果必须同型，否则 `%zu` / 64 位比较会把 SIZE_MAX 截断成
                            // 0x00000000FFFFFFFF。
                            e = Expr::Int {
                                v: size,
                                span: sp.clone(),
                                ty: Type::ULong,
                            };
                            continue;
                        }
                        // __builtin_FILE / __builtin_LINE / __builtin_FUNCTION /
                        // __builtin_FUNCSIG: 编译期折叠为常量 (按 GCC 行为)。
                        if name.name == "__builtin_FILE" {
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            let file_str = self.cur.span.file();
                            let mut data = file_str.as_bytes().to_vec();
                            data.push(0);
                            e = Expr::String {
                                data,
                                span: sp.clone(),
                                ty: Type::Ptr(TyBox::new(Type::Char.into())),
                            };
                            continue;
                        }
                        if name.name == "__builtin_LINE" {
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::Int {
                                v: self.cur.span.line.max(1) as i128,
                                span: sp.clone(),
                                ty: int_t(),
                            };
                            continue;
                        }
                        if name.name == "__builtin_FUNCTION"
                            || name.name == "__builtin_FUNCSIG"
                            || name.name == "__builtin_PRETTY_FUNCTION"
                        {
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            // 函数外: GCC 返回空串; 函数内: 返回函数名
                            let name_str = self.current_function.clone().unwrap_or_default();
                            let mut data = name_str.into_bytes();
                            data.push(0);
                            e = Expr::String {
                                data,
                                span: sp.clone(),
                                ty: Type::Ptr(TyBox::new(Type::Char.into())),
                            };
                            continue;
                        }
                        // __builtin_classify_type(type-or-expr): GCC type classification.
                        // Values are the ones host GCC actually returns, measured with
                        // `__builtin_classify_type(<expr of that type>)`:
                        //   1=integer/_Bool/enum, 4=void, 5=pointer, 8=real float,
                        //   9=complex, 12=struct, 13=union, 14=array, -1=vector.
                        // The type-name argument form (`classify_type(int)`) is a dcc
                        // extension: host GCC rejects it, so it returns the same code
                        // the expression form returns for that type.
                        // GCC's documented legacy table (2=real float, 6=record) is NOT
                        // what current GCC emits; c-torture 20040709-{1,2}.c gate on
                        // `classify_type(l) == 8` for long double, which confirms 8.
                        // GCC accepts both type names and expressions.
                        if name.name == "__builtin_classify_type" {
                            let ty = if self.is_type_start() {
                                // Try parsing as a type
                                self.parse_type()?
                            } else {
                                // Parse as expression and get its type
                                let expr = self.parse_expr_bp(2)?;
                                expr.ty()
                            };
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            // 若仍为 Type::Named, 查 typedef 映射以获得真实类型
                            let ty = if let Type::Named(ref n) = ty {
                                self.typedefs.get(n.as_str()).cloned().unwrap_or(ty)
                            } else {
                                ty
                            };
                            // __builtin_classify_type: host GCC's classification codes,
                            // measured against the local GCC (see the block comment at
                            // the top of this arm for the table and its provenance).
                            let class = match ty {
                                Type::Bool
                                | Type::Char
                                | Type::SChar
                                | Type::UChar
                                | Type::Char8
                                | Type::Char16
                                | Type::Char32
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
                                | Type::BitInt { .. }
                                | Type::Fract
                                | Type::Accum
                                | Type::Enum(_, _, _) => 1,
                                Type::Ptr(_) => 5,
                                Type::Void => 4,
                                Type::Struct(_, _, _, _, _) => 12,
                                Type::Union(_, _, _, _, _) => 13,
                                Type::Array(_, _) => 14,
                                Type::Func(_, _) => 7,
                                Type::Float | Type::Double | Type::LongDouble | Type::Float128 => 8,
                                Type::Complex(_) | Type::Imaginary(_) => 9,
                                Type::Vector(_, _) => -1,
                                Type::Atomic(_) | Type::Named(_) => 4,
                            };
                            e = Expr::Int {
                                v: class,
                                span: sp.clone(),
                                ty: int_t(),
                            };
                            continue;
                        }
                        // __builtin_offsetof(type, member): 结构体成员偏移
                        if name.name == "__builtin_offsetof" {
                            let base_ty = self.parse_type()?;
                            if !self.expect(TokKind::Comma, "','") {
                                return None;
                            }
                            // 解析成员设计器: field, field.sub, field[idx].sub 等
                            let mut member = String::new();
                            let mut indices: Vec<Expr> = Vec::new();
                            if self.cur.kind == TokKind::Ident {
                                member = self.cur.text.clone().to_string();
                                self.advance();
                            }
                            // 支持 .field 和 [expr] 后缀
                            loop {
                                if self.cur.kind == TokKind::Dot {
                                    self.advance();
                                    if self.cur.kind == TokKind::Ident {
                                        member.push('.');
                                        member.push_str(&self.cur.text);
                                        self.advance();
                                    }
                                } else if self.cur.kind == TokKind::LBracket {
                                    self.advance();
                                    let idx_expr = self.parse_expr_bp(2);
                                    if self.cur.kind == TokKind::RBracket {
                                        self.advance();
                                    }
                                    if let Some(idx) = idx_expr {
                                        // 保留常量下标文本以便 compute_offset 计算偏移
                                        member.push('[');
                                        if let Ok(v) = const_eval::eval(&idx) {
                                            member.push_str(&v.to_string());
                                        } else {
                                            member.push('?');
                                        }
                                        member.push(']');
                                        indices.push(idx);
                                    }
                                } else {
                                    break;
                                }
                            }
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                            e = Expr::Offsetof {
                                ty: base_ty,
                                data: Box::new(crate::ast::OffsetofPayload {
                                    member,
                                    indices: indices.into_iter().map(Box::new).collect(),
                                    result_ty: int_t(),
                                }),
                                span: sp.clone(),
                            };
                            continue;
                        }
                        // __builtin_strlen(s): 字符串字面量编译期求值
                        // 只对 String 字面量做折叠; 其它情况正常 Call
                        if name.name == "__builtin_strlen" {
                            if let TokKind::StringLit = self.cur.kind {
                                let mut data = parse_str(&self.cur.text);
                                self.advance();
                                while self.cur.kind == TokKind::StringLit {
                                    let more = parse_str(&self.cur.text);
                                    data.extend(more);
                                    self.advance();
                                }
                                if self.expect(TokKind::RParen, "')'") {
                                    // 末尾 NUL 不计入长度
                                    let len = data.len();
                                    e = Expr::Int {
                                        v: len as i128,
                                        span: sp.clone(),
                                        ty: int_t(),
                                    };
                                    continue;
                                }
                            }
                        }
                        // `D3` 内置符号表合一: 实参是**一枚整数字面量**时当场折掉折叠内建。
                        // 名字 / 元数 / 宽度只从那张唯一的表问一次 (`const_eval::fold_int_intrinsic`)，
                        // 本前端不再按名字列算术 —— 旧这里有 abs / bswap / popcount 三段自己写的
                        // 宽度，其中 `__builtin_bswap16` 把 16 位的量交给 `u64::swap_bytes`，
                        // 实测交出 `0x3412_0000_0000_0000` 而 g++ 是 `13330`（静默错值，不响）。
                        if crate::cpp::builtin_symbols::const_fold(name.name.as_str()).is_some()
                            && matches!(self.cur.kind, TokKind::Number)
                        {
                            let lit = self.cur.text;
                            if let Some(v) = crate::const_eval::eval_int_lit(&lit) {
                                let saved = (
                                    self.cur.clone(),
                                    self.peek.clone(),
                                    self.lex.pos,
                                    self.lex.line,
                                    self.lex.col,
                                );
                                self.advance();
                                // 只看形状，不用 `expect` —— 后者在失败那一支会先把
                                // `expected ')', got …` 报出去，而「实参不是单枚字面量」是
                                // **合法**的普通调用形状 (实测 `__builtin_ctzl (1ul << 40)`)。
                                if matches!(self.cur.kind, TokKind::RParen) {
                                    self.advance();
                                    if let Some(r) =
                                        crate::const_eval::fold_int_intrinsic(name.name.as_str(), v)
                                    {
                                        e = Expr::Int {
                                            v: r,
                                            span: sp.clone(),
                                            // `D629`: 类型取自那张唯一的表 —— 硬写 `int` 会把
                                            // 64 位的折叠结果降成 32 位再参与比较
                                            // (实测 `__builtin_bswap64 (0x0102030405060708ull)
                                            //  == 0x0807060504030201ull` gcc `1` / dcc `0`)。
                                            ty: crate::cpp::builtin_symbols::c_call_result_type(
                                                &name.name,
                                            )
                                            .unwrap_or_else(int_t),
                                        };
                                        continue;
                                    }
                                }
                                // 形状不是 `(字面量)` ⇒ 词法状态原样退回，走普通函数调用。
                                (self.cur, self.peek, self.lex.pos, self.lex.line, self.lex.col) =
                                    saved;
                            }
                        }
                        // `__builtin_bswap128`: 表只收 16/32/64, 128 位是表外宽度;
                        // 算术仍在求值端 ([`crate::const_eval::fold_bswap128`]),
                        // 前端不再自己按字节翻转。
                        if name.name.as_str() == "__builtin_bswap128" {
                            if let TokKind::Number = self.cur.kind {
                                if let Some(v) = crate::const_eval::eval_int_lit(&self.cur.text) {
                                    self.advance();
                                    if self.expect(TokKind::RParen, "')'") {
                                        e = Expr::Int {
                                            v: crate::const_eval::fold_bswap128(v),
                                            span: sp.clone(),
                                            ty: Type::UInt128,
                                        };
                                        continue;
                                    }
                                }
                            }
                        }
                        // __builtin_expect / __builtin_expect_with_probability:
                        // 不再在 parser 层做折叠。旧实现用 advance() 跳过 hint
                        // 参数, 会把 hint 里的 side effect (如 z++) 直接丢掉
                        // (pr85156)。统一交给 codegen 的 gen_builtin 处理,
                        // 那里会先发射 args[1] 的 side effect, 再发射 args[0]
                        // 作为返回值, 语义与 GCC 一致。
                        // popcount 一族已由上面的 `fold_int_intrinsic` 走表折掉
                        // (宽度/算术同一真源), 这里不再另写一份。
                    }
                    // __builtin_convertvector(expr, type): 第二个实参是**类型名**
                    // （GCC / clang 扩展），不是表达式。普通实参循环把它当表达式
                    // 解析，于是在 `__attribute__` 处报 "expected ')'" 并把
                    // `vector_size` 当隐式函数（torture/pr123144.c）。
                    // 目标类型存进第二个「实参」占位（Expr::Int 的 ty）—— codegen
                    // 只读它的 `.ty()`，常量占位不产生任何副作用。
                    if matches!(&callee_expr, Expr::Ident { name, .. } if name.name == "__builtin_convertvector")
                    {
                        let src = self.parse_expr_bp(2)?;
                        if !self.expect(TokKind::Comma, "','") {
                            return None;
                        }
                        let mut dst_ty = self.parse_type()?;
                        // 宏 `BS_VEC(type, n)` 展开后属性跟在类型名之后；
                        // `parse_type()` 不消费它，按 typedef 声明路径的做法
                        // 在此独立应用 vector_size。
                        if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                            let attrs = self.parse_attributes();
                            if let Some(vsize) = attrs.vector_size {
                                let elem_size = dst_ty.size().max(1);
                                dst_ty = Type::Vector(TyBox::new(dst_ty.into()), vsize / elem_size);
                            }
                        }
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        let ty = dst_ty.clone();
                        e = Expr::Call {
                            callee: Box::new(callee_expr),
                            args: vec![
                                src,
                                Expr::Int {
                                    v: 0,
                                    span: sp.clone(),
                                    ty: dst_ty,
                                },
                            ],
                            span: sp.clone(),
                            ty,
                        };
                        continue;
                    }
                    let mut args = vec![];
                    if self.cur.kind != TokKind::RParen {
                        loop {
                            args.push(self.parse_expr_bp(2)?);
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                                continue;
                            }
                            break;
                        }
                    }
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 🔴 `D1003`：②族的实参臂 —— 落点是实参自己（实测 `int h(int); h(g())` ⇒ 1:49、
                    // `h((void) 0)` ⇒ 1:49 = 那枚 cast）。枚数配不上参数表时宿主先交
                    // «too many arguments» 且**不再问**这一句（实测 `void h(void); h(g())`）⇒ 只在配得上时问。
                    if let Type::Func(_, d1003_ps) = callee_expr.ty() {
                        if d1003_ps.len() == args.len() {
                            for d1003_a in &args {
                                self.d1003_ask_arg(d1003_a);
                            }
                        }
                    }
                    let d851_implicit_callee = if let Expr::Ident { name, .. } = &callee_expr {
                        self.note_implicit_function_call(name)
                    } else {
                        false
                    };
                    if d851_implicit_callee {
                        Self::d851_stamp_implicit_callee(&mut callee_expr);
                    }
                    self.d1024_ask_arg_types(&callee_expr, &args, &sp);
                    self.d1012_ask_arity(&callee_expr, args.len(), &sp);
                    let mut call_ty = self.call_result_type(&callee_expr);
                    // __builtin_complex(re, im): 复数构造器 (GCC)。
                    // dcc 没有这个内建的 codegen / ConstValue 通道, 但它本质是
                    // 「两个标量 → 一个复数」的纯构造: 两实参都是浮点常量时直接
                    // 脱糖成 ComplexLit, 静态初值与运行期都走既有的 ComplexLit
                    // 通道 (gcc-dg torture/floatn-complex.h 的
                    // `volatile _Complex _Float32x d = __builtin_complex(2.0f32x, 3.0f32x)`)。
                    // 非常量实参保留 Call 形态, 但结果类型必须是 _Complex<实参类型>
                    // —— 否则右值按 int 转换, 复数分量全错。
                    if let Expr::Ident { name, .. } = &callee_expr {
                        if name.name == "__builtin_complex" && args.len() == 2 {
                            let inner = match args[0].ty() {
                                t @ (Type::Float | Type::Double | Type::LongDouble) => t,
                                _ => Type::Double,
                            };
                            let cty = Type::Complex(TyBox::new(inner.into()));
                            let as_fc = |e: &Expr| match const_eval::eval_full(e, false) {
                                Ok(crate::const_eval::ConstValue::Float(f)) => Some(f),
                                _ => None,
                            };
                            if let (Some(real), Some(imag)) = (as_fc(&args[0]), as_fc(&args[1])) {
                                e = Expr::ComplexLit {
                                    real,
                                    imag,
                                    span: sp.clone(),
                                    ty: cty,
                                };
                                continue;
                            }
                            e = Expr::Call {
                                callee: Box::new(callee_expr),
                                args,
                                span: sp.clone(),
                                ty: cty,
                            };
                            continue;
                        }
                    }
                    // __builtin_shufflevector(a, b, i0..iN-1) / __builtin_shuffle(v[, v2], mask):
                    // 结果类型完全由实参形状决定，而 `call_result_type` 拿不到 args，
                    // 只能先回 int。int 让赋值/初始化按 4 字节标量搬运，向量其余
                    // 字节保留栈上残值（torture/builtin-shufflevector-pr123156.c 的
                    // 256 字节结果实测读出 0x7bf90be08ab0 而非 0x200）。按 clang/GCC
                    // 判据补回真实向量类型：
                    //   shufflevector: 元素型 = a 的元素型，元素数 = 下标实参个数
                    //   shuffle:       元素型 = a 的元素型，元素数 = mask 的元素数
                    if let Expr::Ident { name, .. } = &callee_expr {
                        let is_sv = name.name == "__builtin_shufflevector";
                        let is_sh = name.name == "__builtin_shuffle";
                        if (is_sv || is_sh) && args.len() >= 2 {
                            if let Type::Vector(elem, _) = args[0].ty() {
                                let n = if is_sv {
                                    args.len() - 2
                                } else {
                                    match args[args.len() - 1].ty() {
                                        Type::Vector(_, mn) => mn,
                                        _ => args.len() - 2,
                                    }
                                };
                                if n > 0 {
                                    call_ty = Type::Vector(elem, n);
                                }
                            }
                        }
                    }
                    // 结果类型 = 首参数类型的一族（"类型与值一起原样传出"）。
                    // `call_result_type` 只看得到 callee，拿不到实参，所以在这里补：
                    //   * `__builtin_assoc_barrier(x)`：阻止重排的透明障碍，语义就是 x；
                    //   * `__builtin_stdc_rotate_left/right(x, n)`：C23 泛型循环移位，
                    //     结果类型 = x 的类型（位宽由它决定）；
                    //   * `__builtin_popcountg(x)`：C23 泛型 popcount，返回 int，
                    //     但缺了这条会落进 W1015（无实害，但产物类型走 int 分支）。
                    // 缺这些臂时，`tree-ssa/trapping-1.c` 的 assoc_barrier 被当
                    // int 处理，浮点值经 rax 截断。
                    if let Expr::Ident { name, .. } = &callee_expr {
                        match name.name.as_str() {
                            "__builtin_assoc_barrier"
                            | "__builtin_stdc_rotate_left"
                            | "__builtin_stdc_rotate_right" => {
                                if let Some(a) = args.first() {
                                    call_ty = a.ty();
                                }
                            },
                            "__builtin_popcountg" | "__builtin_parityg" => call_ty = int_t(),
                            _ => {},
                        }
                    }
                    // Warn for unknown __builtin_* return types
                    if let Expr::Ident { name, .. } = &callee_expr {
                        if name.name.starts_with("__builtin_")
                            && !matches!(callee_expr.ty(), Type::Func(_, _) | Type::Ptr(_))
                            // libm 数学内建（含传统 f/l 后缀与复数族）的返回类型
                            // 已由 `crate::libm_builtins` 统一给出；名单里不必
                            // 再逐个列名（以前每加一个内建都要双改，漏一处就报
                            // 「assuming int」，而那个警告本身会把返回类型改成
                            // int，是真实缺陷而非噪声）。
                            && crate::libm_builtins::result_type(name.name.as_str()).is_none()
                            && !(matches!(
                                name.name.as_str(),
                                "__builtin_fma"
                                    | "__builtin_fmaf"
                                    | "__builtin_fmal"
                                    // CRC-32 族：返回 uint32_t（call_result_type 已给出）。
                                    | "__builtin_crc32_data8"
                                    | "__builtin_crc32_data16"
                                    | "__builtin_crc32_data32"
                                    | "__builtin_crc32_data64"
                                    | "__builtin_shufflevector"
                                    | "__builtin_shuffle"
                                    | "__builtin_convertvector"
                                    | "__builtin_ceilf"
                                    | "__builtin_floorf"
                                    | "__builtin_roundf"
                                    | "__builtin_ceil"
                                    | "__builtin_floor"
                                    | "__builtin_round"
                                    // long double 变体同上：`call_result_type` 已给出
                                    // LongDouble，漏列只会让已知返回类型的内建报 W1015
                                    // （builtin-fp-int-inexact.c 实测 ceill/floorl/roundl 三条）。
                                    | "__builtin_ceill"
                                    | "__builtin_floorl"
                                    | "__builtin_roundl"
                                    | "__builtin_powl"
                                    | "__builtin_pow"
                                    | "__builtin_powf"
                                    | "__builtin_powi"
                                    | "__builtin_powif"
                                    | "__builtin_powil"
                                    | "__builtin_cpow"
                                    | "__builtin_cpowf"
                                    | "__builtin_cpowl"
                                    | "__builtin_conj"
                                    | "__builtin_conjf"
                                    | "__builtin_conjl"
                                    | "__builtin_cexpi"
                                    | "__builtin_cexpif"
                                    | "__builtin_cexpil"
                                    | "__builtin_memchr"
                                    | "__builtin_stack_save"
                                    | "__builtin_stack_restore"
                                    | "__builtin_alloca"
                                    | "__builtin_va_arg_pack"
                                    | "__builtin_memcmp_eq"
                                    | "__builtin_setjmp"
                                    | "__builtin_clz"
                                    | "__builtin_ctz"
                                    | "__builtin_clzl"
                                    | "__builtin_ctzl"
                                    | "__builtin_clzll"
                                    | "__builtin_ctzll"
                                    | "__builtin_popcount"
                                    | "__builtin_popcountl"
                                    | "__builtin_popcountll"
                                    | "__builtin_va_end"
                                    | "__builtin_clear_padding"
                                    | "__builtin___clear_cache"
                                    | "__builtin_ilogb"
                                    | "__builtin_ilogbf"
                                    | "__builtin_ilogbl"
                                    | "__builtin_iseqsig"
                                    | "__builtin_iseqsigf"
                                    | "__builtin_iseqsigl"
                                    | "__builtin___snprintf_chk"
                                    | "__builtin_memcmp"
                                    | "__builtin_strncmp"
                                    | "__builtin_strncasecmp"
                                    | "__builtin_object_size"
                                    | "__builtin_dynamic_object_size"
                                    | "__builtin_modff"
                                    | "__builtin_fmodf"
                                    | "__builtin_modfl"
                                    | "__builtin_fmodl"
                                    | "__builtin_copysignf"
                                    | "__builtin_copysign"
                                    | "__builtin_copysignl"
                                    | "__builtin_memcpy"
                                    | "__builtin_memset"
                                    | "__builtin_memmove"
                                    | "__builtin_mempcpy"
                                    | "__builtin_strdup"
                                    | "__builtin_strndup"
                                    | "__builtin_stpncpy"
                                    | "__builtin_strncat"
                                    | "__builtin_strncpy"
                                    | "__builtin_strncmp"
                                    | "__builtin_strncasecmp"
                                    | "__builtin_modf"
                                    | "__builtin_ffs"
                                    | "__builtin_ffsl"
                                    | "__builtin_ffsll"
                                    | "__builtin_parity"
                                    | "__builtin_parityl"
                                    | "__builtin_parityll"
                                    | "__builtin_parityg"
                                    | "__builtin_clrsb"
                                    | "__builtin_clrsbl"
                                    | "__builtin_clrsbll"
                                    | "__builtin_printf"
                                    | "__builtin_fprintf"
                                    | "__builtin_snprintf"
                                    | "__builtin_vsnprintf"
                                    // v 家族（`va_list` 版）：实现在
                                    // `codegen::x86_64::special::builtins`，全部转发 libc。
                                    // 返回 int 的格式化输出长度，与上面非 v 版本同型。
                                    | "__builtin_vprintf"
                                    | "__builtin_vfprintf"
                                    | "__builtin_vsprintf"
                                    | "__builtin_abs"
                                    | "__builtin_labs"
                                    | "__builtin_llabs"
                                    | "__builtin_imaxabs"
                                    | "__builtin_mul_overflow_p"
                                    | "__builtin_add_overflow"
                                    | "__builtin_sub_overflow"
                                    | "__builtin_mul_overflow"
                                    // 以下名字已在 `call_result_type` 里有显式返回类型臂;
                                    // 列在这里只为止掉 W1015 误报的噪声。
                                    | "__builtin_malloc"
                                    | "__builtin_calloc"
                                    | "__builtin_realloc"
                                    | "__builtin_aligned_alloc"
                                    | "__builtin_alloca_with_align"
                                    | "__builtin_assume_aligned"
                                    | "__builtin_apply_args"
                                    | "__builtin_apply"
                                    | "__builtin_return"
                                    | "__builtin_unwind_init"
                                    | "__builtin_longjmp"
                                    | "__builtin_isinf_sign"
                                    | "__builtin_isinf_signf"
                                    | "__builtin_isinf_signl"
                                    | "__builtin_iscntrl"
                                    | "__builtin_add_overflow_p"
                                    | "__builtin_sub_overflow_p"
                                    | "__builtin_clzg"
                                    | "__builtin_ctzg"
                                    | "__builtin_va_arg_pack_len"
                                    | "__builtin_strcat"
                                    | "__builtin_fabs"
                                    | "__builtin_fabsf"
                                    | "__builtin_fabsl"
                                    | "__builtin_sprintf"
                                    | "__builtin_strlen"
                                    | "__builtin_return_address"
                                    | "__builtin_frame_address"
                                    | "__builtin_strcpy"
                                    | "__builtin_stpcpy"
                                    | "__builtin_abort"
                                    | "__builtin_exit"
                                    | "__builtin_va_start"
                                    | "__builtin_c23_va_start"
                                    | "__builtin_va_copy"
                                    | "__builtin_expect"
                                    | "__builtin_bswap16"
                                    | "__builtin_bswap32"
                                    | "__builtin_bswap64"
                                    | "__builtin_bswap128"
                                    | "__builtin_sqrt"
                                    | "__builtin_sqrtf"
                                    | "__builtin_sqrtl"
                                    | "__builtin_trunc"
                                    | "__builtin_truncf"
                                    | "__builtin_truncl"
                                    | "__builtin_log"
                                    | "__builtin_logf"
                                    | "__builtin_logl"
                                    | "__builtin_exp"
                                    | "__builtin_expf"
                                    | "__builtin_expl"
                                    | "__builtin_sin"
                                    | "__builtin_sinf"
                                    | "__builtin_sinl"
                                    | "__builtin_isinf"
                                    | "__builtin_isinff"
                                    | "__builtin_isinfl"
                                    | "__builtin_isnan"
                                    | "__builtin_isnanf"
                                    | "__builtin_isnanl"
                                    | "__builtin_isgreater"
                                    | "__builtin_isgreaterequal"
                                    | "__builtin_isless"
                                    | "__builtin_islessequal"
                                    | "__builtin_islessgreater"
                                    | "__builtin_isunordered"
                                    | "__builtin_isnormal"
                                    | "__builtin_isnormalf"
                                    | "__builtin_isnormall"
                                    | "__builtin_finite"
                                    | "__builtin_finitef"
                                    | "__builtin_finitel"
                                    | "__builtin_isfinite"
                                    | "__builtin_isfinitef"
                                    | "__builtin_isfinitel"
                                    | "__builtin_fpclassify"
                                    | "__builtin_signbit"
                                    | "__builtin_signbitf"
                                    | "__builtin_signbitl"
                                    | "__builtin_inf"
                                    | "__builtin_inff"
                                    | "__builtin_infl"
                                    | "__builtin_nan"
                                    | "__builtin_nanf"
                                    | "__builtin_nanl"
                                    // 信令 NaN 家族与上面同形: `call_result_type` 已给出
                                    // double/float/long double, 漏列只会让已知返回类型的内建
                                    // 反而报 W1015「assuming int」(builtin-iseqsig-1.c 实测)。
                                    | "__builtin_nans"
                                    | "__builtin_nansf"
                                    | "__builtin_nansl"
                                    | "__builtin_nanq"
                                    | "__builtin_nansq"
                                    // x86 CPU 检测三件套：真实现在
                                    // `codegen::x86_64::ifunc`（resolver 体复用同一条
                                    // `__dcc_cpu_indicator_init`），返回值都是 int 语义，
                                    // 列在这里只为止掉 W1015「返回类型未知」的噪声——
                                    // 它们本来就是编译器内建，没有声明可写。
                                    | "__builtin_cpu_supports"
                                    | "__builtin_cpu_is"
                                    | "__builtin_cpu_init"
                                    // 内核语料里剩下的全部未知内建（实测 localmodconfig 全树
                                    // 共 39 235 条 W1015，就是下面这两个名字）：它们与上面
                                    // 三件同理，**没有声明可写**，而实现本来就在后端按名字
                                    // 拦截（`codegen::x86_64::special::builtins` 的
                                    // `__builtin_unreachable | __builtin_trap` 臂），
                                    // 并且永远只作语句使用、值从不参与计算，所以下面那句
                                    // 「assuming int」不会改变任何一个产物字节 —— 本条改动
                                    // 是纯诊断，不是类型决定。
                                    // `isdigit`/`strcmp` 是宏展开后的整数谓词（返回 int），
                                    // `extract_return_addr`/`alloca_uninitialized` 返回指针，
                                    // 与各自的无 `__builtin_` 前同事同一口径。
                                    | "__builtin_unreachable"
                                    | "__builtin_prefetch"
                                    | "__builtin_trap"
                                    // `__builtin_bcopy`/`__builtin_bzero` 返回 void，真实现在
                                    // `codegen::x86_64::special::builtins`（分别转发 memmove /
                                    // memset），用例里只作语句使用 —— 与上面三件同理，这里列
                                    // 只是诊断口径，不改变 call_ty。
                                    | "__builtin_bcopy"
                                    | "__builtin_bzero"
                                    | "__builtin_isdigit"
                                    | "__builtin_strcmp"
                                    | "__builtin_extract_return_addr"
                                    | "__builtin_dwarf_cfa"
                                    | "__builtin_alloca_uninitialized"
                            )
                                // 把「带后缀的 float 内建」判据从 or-pattern 里拆出来：
                                // Rust 的 guard 作用于**整个** or-pattern 臂，`_ if g` 会
                                // 把上面所有字面量也纳入 guard 管辖——g 为假时整条匹配
                                // 失败，于是名单里的每个内建都误报 W1015（曾实测
                                // `__builtin_memcpy` 报「返回类型未知」）。拆成独立 `||`
                                // 后，字面量名单只看自身命中，后缀判据只兜住 `q/f/l` 等
                                // 变体，名单内建不再误报。
                                || Self::float_builtin_suffix(name.name.as_str()).is_some())
                        {
                            self.warn_here(
                                "W1015",
                                format!(
                                    "return type of '{}' is not known; assuming int",
                                    name.name
                                ),
                                Some("declare the builtin before use or check the name spelling"),
                            );
                        }
                    }
                    // GCC 兼容: 将标准库 llabs 调用重写为
                    // __builtin_llabs, 以便 codegen 折叠.
                    // 注意: abs/labs 不重写, 因为 builtin handler
                    // 不处理参数截断 (int abs(int) 需要先截断到 32 位).
                    let callee_expr = match callee_expr {
                        Expr::Ident {
                            ref name,
                            span: ref sp,
                            ref ty,
                        } if name.name == "llabs" => Expr::Ident {
                            name: crate::ast::Ident {
                                name: "__builtin_llabs".to_string().into(),
                                span: sp.clone(),
                            },
                            span: sp.clone(),
                            ty: ty.clone(),
                        },
                        other => other,
                    };
                    e = Expr::Call {
                        callee: Box::new(callee_expr),
                        args,
                        span: sp.clone(),
                        ty: call_ty,
                    };
                },
                TokKind::LBracket => {
                    // 🔴 `D1018`：警告落 `[` 那一枚（实测 `N1` 1:28），故先把 token 的落点收下来。
                    let d1018_br = self.cur.span.clone();
                    self.advance();
                    let idx = self.parse_expr()?;
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    // C11 6.5.2.1: `a[b]` ≡ `*((a)+(b))`. Either operand may
                    // be the pointer; the other is integer. If the first is
                    // a scalar but the second is a pointer/array, swap them
                    // so downstream codegen always sees `arr=pointer, idx=int`.
                    // (pr22061-1: `N[(char*)x]` — reversed subscript)
                    let (arr_expr, idx_expr, ty) = {
                        let e_is_ptr =
                            matches!(e.ty(), Type::Ptr(_) | Type::Array(_, _) | Type::Vector(_, _));
                        let idx_is_ptr = matches!(
                            idx.ty(),
                            Type::Ptr(_) | Type::Array(_, _) | Type::Vector(_, _)
                        );
                        if !e_is_ptr && idx_is_ptr {
                            let ty = Self::index_result_type(&idx);
                            (idx, e, ty)
                        } else {
                            let ty = Self::index_result_type(&e);
                            (e, idx, ty)
                        }
                    };
                    // 🔴 `D1018`：`vp[i]`／反向 `i[vp]` 同一问（退化后的基数是 `void *` ⇒ 响）。
                    self.d1018_warn_void_pointee(&arr_expr.ty(), &d1018_br);
                    // 🔴 `D872`：下标基数是指向不完整类型的指针 ⇒ gcc 收「invalid use of undefined type ‘T’」
                    // （实测 `B2`：`struct I *p; p[0];` 本站原静默落产物）。复用既有 `E0037`；`arr_expr`
                    // 在 `i[vp]` 反向情形下也是那枚指针操作数 ⇒ 一处覆盖正反向。同样只在**求值语境**问
                    // （`d1018_complain` 屏障）：`sizeof(p[0])` 由尺寸那一座收，不叠这一句。
                    if self.d1018_complain {
                        if let Type::Ptr(inner) = arr_expr.ty() {
                            if let Some(tag) = self.incomplete_tag_type(&inner.base) {
                                self.diags.push(Diagnostic::err(
                                    Self::incomplete_tag_code(),
                                    format!("invalid use of undefined type ‘{}’", tag),
                                    d1018_br.clone(),
                                ));
                            }
                        }
                    }
                    e = Expr::Index {
                        arr: Box::new(arr_expr),
                        idx: Box::new(idx_expr),
                        span: sp.clone(),
                        ty,
                    };
                },
                TokKind::Dot => {
                    let d745_op = self.cur.span.clone();
                    self.advance();
                    let f = self.parse_ident()?;
                    self.d745_member_on_non_record(&e, &f.name, false, &d745_op);
                    self.d865_missing_member(&e, &f, false, &d745_op);
                    let ty = self.type_of_member(&e, &f, false);
                    e = Expr::Member {
                        expr: Box::new(e),
                        field: f,
                        span: sp.clone(),
                        ty,
                        is_arrow: false,
                    };
                },
                TokKind::Arrow => {
                    let d745_op = self.cur.span.clone();
                    self.advance();
                    let f = self.parse_ident()?;
                    // 🔴 `D1018`：`void *p; p->m` 宿主先交警告再交 🟢 `D745` 那句（实测 `N35`/`M9`
                    // 同一位 1:37 ⇒ 两问各一句，不许并）。
                    self.d1018_warn_void_pointee(&e.ty(), &d745_op);
                    self.d745_member_on_non_record(&e, &f.name, true, &d745_op);
                    self.d865_missing_member(&e, &f, true, &d745_op);
                    let ty = self.type_of_member(&e, &f, true);
                    e = Expr::Member {
                        expr: Box::new(e),
                        field: f,
                        span: sp.clone(),
                        ty,
                        is_arrow: true,
                    };
                },
                TokKind::PlusPlus => {
                    // 宿主的插入符指**运算符**那一枚，不是操作数的开头
                    let op_sp = self.cur.span.clone();
                    self.advance();
                    let ty = e.ty();
                    self.d988_check_write("increment", &e, &op_sp);
                    // 🔴 `D1003`：②族落**运算符**（实测 `x = g()++;` ⇒ 1:43 = `++`）。
                    self.d1003_ask_use(&e, op_sp.clone());
                    let ty = if Self::d1003_void_val(&e).is_some() {
                        int_t()
                    } else {
                        ty
                    };
                    e = Expr::PostInc {
                        e: Box::new(e),
                        span: sp.clone(),
                        ty,
                    };
                },
                TokKind::MinusMinus => {
                    let op_sp = self.cur.span.clone();
                    self.advance();
                    let ty = e.ty();
                    self.d988_check_write("decrement", &e, &op_sp);
                    // 🔴 `D1003`：同上。
                    self.d1003_ask_use(&e, op_sp.clone());
                    let ty = if Self::d1003_void_val(&e).is_some() {
                        int_t()
                    } else {
                        ty
                    };
                    e = Expr::PostDec {
                        e: Box::new(e),
                        span: sp.clone(),
                        ty,
                    };
                },
                _ => break,
            }
        }
        Some(e)
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        let sp = self.cur.span.clone();
        match self.cur.kind {
            TokKind::Number => {
                // 克隆一份文本: 诊断登记要 &mut self, 不能同时持有 &self.cur.text
                let s = self.cur.text;
                let v = self.int_lit_here();
                let suffix = s.trim_start_matches(|c: char| {
                    c.is_ascii_hexdigit() || c == 'x' || c == 'X' || c == 'b' || c == 'B'
                });
                let has_unsigned = suffix.chars().any(|c| c == 'u' || c == 'U');
                let long_count = suffix.chars().filter(|c| *c == 'l' || *c == 'L').count();
                // C 标准 6.4.4.1: 无后缀整数常量的类型:
                //   十进制: int → long → long long (仅 signed)
                //   十六进制/八进制: int → unsigned int → long → unsigned long
                //                                  → long long → unsigned long long
                // 值 v 是 i128, 非负. 判断其是否适合某类型.
                // 进位制判据走真源 (与 C++ 侧 [lex.icon] 候选链同一份规则):
                // 十进制只有 signed 档, 其它进位制穿插 unsigned。旧实现在这里另写了
                // 一份, 且不含 `0o` —— 加前缀时两侧会对同一字面量推出不同类型。
                let is_hex_or_oct = !crate::cpp::const_text::is_decimal_literal_text(&s);
                // C2Y (N3747) 位精确整数字面量：`123wb` / `123uwb`。
                // 类型不是「按值挑标准整型」，而是**最小精度**的 `_BitInt(N)`：
                //   有符号：N = 值位数 + 1（0 取 1）；无符号：N = 值位数（0 取 1）。
                // 这是 `_Generic (1wb, _BitInt(2))` 与 `0wb + 1wb` 精度规则的依据。
                let suffix_lower = suffix.to_ascii_lowercase();
                let bitint_unsigned = suffix_lower.ends_with("uwb");
                let bitint_signed = !bitint_unsigned && suffix_lower.ends_with("wb");
                let ty = if bitint_unsigned || bitint_signed {
                    let mag = v.unsigned_abs();
                    // 值至少要几位：0 记 1 位，其余是最高有效位下标 + 1。
                    // 这里不数前导零 —— C 前端不许自己算位宽算术（D3 那一格
                    // 就是宽度错值的老家），按最小精度定义直说。
                    let bitlen = if mag == 0 { 1 } else { mag.ilog2() + 1 };
                    let bits = if bitint_unsigned || mag == 0 {
                        bitlen
                    } else {
                        bitlen + 1
                    };
                    Type::BitInt {
                        bits,
                        unsigned: bitint_unsigned,
                    }
                } else if has_unsigned {
                    match long_count {
                        2.. => Type::ULongLong,
                        1 => Type::ULong,
                        // 后缀只决定起点, 大小仍要参与: `0xffffffffffffffffu` 的类型是
                        // `unsigned long`, 不是 `unsigned int`。按后缀直接定成 UInt 会把它
                        // 截断成 0xffffffff —— `#define trim64(x) ((x) & 0xffffffffffffffffu)`
                        // 于是只剩低 32 位, lmathlib 的 xoshiro 高位被清零。
                        _ => {
                            if v <= 0xFFFF_FFFF {
                                Type::UInt
                            } else if v <= u64::MAX as i128 {
                                Type::ULong
                            } else {
                                Type::ULongLong
                            }
                        },
                    }
                } else if long_count > 0 {
                    // 无 u 后缀: 十进制只在有符号类型里挑(l/long long), 十六/八进制
                    // 超出 i64 时按 C11 6.4.4.1 落到对应的无符号类型。
                    match long_count {
                        2.. => {
                            if is_hex_or_oct && v > i64::MAX as i128 {
                                Type::ULongLong
                            } else {
                                Type::LongLong
                            }
                        },
                        _ => {
                            if is_hex_or_oct && v > i64::MAX as i128 {
                                Type::ULong
                            } else {
                                Type::Long
                            }
                        },
                    }
                } else {
                    // 无后缀: 按值大小选择第一个能容纳的类型
                    let fits_u32 = (0..=0xFFFFFFFF).contains(&v);
                    let fits_i32 = (0..=0x7FFFFFFF).contains(&v);
                    let fits_i64 = v >= 0 && v <= i64::MAX as i128;
                    if is_hex_or_oct {
                        // hex/oct: int → unsigned int → long → unsigned long → ...
                        if fits_i32 {
                            Type::Int
                        } else if fits_u32 {
                            Type::UInt
                        } else if fits_i64 {
                            Type::Long
                        } else {
                            Type::ULong
                        }
                    } else {
                        // decimal: int → long → long long
                        if fits_i32 {
                            Type::Int
                        } else if fits_i64 {
                            Type::Long
                        } else {
                            Type::LongLong
                        }
                    }
                };
                // C99 虚数后缀: 3i / 3j → _Complex int 虚数字面量 (实部 0)
                let is_imag = suffix
                    .chars()
                    .any(|c| c == 'i' || c == 'I' || c == 'j' || c == 'J');
                self.advance();
                if is_imag {
                    // 整数虚数字面量全程走 i128，避免经 f64 中转丢精度。
                    Some(Expr::ComplexIntLit {
                        real: 0,
                        imag: v,
                        span: sp,
                        ty: Type::Complex(TyBox::new(ty.into())),
                    })
                } else {
                    Some(Expr::Int { v, span: sp, ty })
                }
            },
            TokKind::FloatLit => {
                // 克隆一份文本: 登记诊断要 &mut self, 不能同时持有 &self.cur.text
                let s = self.cur.text;
                let s: &str = &s;
                // C99 浮点虚数字面量: 后缀组合为 类型后缀(f/F/l/L) + 虚数后缀(i/I/j/J)
                // 或 虚数后缀 + 类型后缀, 如 "2.0fi", "2.0if", "2.0i"
                // 先检测虚数后缀 (i/I/j/J), 再检测类型后缀 (f/F/l/L)
                let mut stripped = s;
                let mut is_imag = false;
                // 检查末尾是否有 i/I/j/J
                if stripped.ends_with(['i', 'I', 'j', 'J']) {
                    is_imag = true;
                    stripped = &stripped[..stripped.len() - 1];
                }
                // 提取类型后缀 (在去掉虚数后缀之后)
                let ty = match strip_float_suffix(stripped) {
                    Some((rest, t)) => {
                        stripped = rest;
                        t
                    },
                    None => Type::Double,
                };
                // 如果之前没找到虚数后缀, 再检查原始字符串开头是否有
                // 类型后缀后跟虚数后缀的情况 (如 "2.0if")
                if !is_imag && stripped.ends_with(['i', 'I', 'j', 'J']) {
                    is_imag = true;
                    stripped = &stripped[..stripped.len() - 1];
                }
                let v_s = stripped;
                // 按源码语义类型构造编译期值。LongDouble 必须由原始文本
                // 直接正确舍入到真 80-bit，严禁经 f64 中转（否则
                // `0.1L` 会丢成 f64 拓宽值）；解析失败才显式回落 f64。
                let c: FloatConst = match ty {
                    Type::LongDouble => match crate::float80::from_decimal(v_s)
                        .or_else(|| {
                            crate::cpp::const_text::float_literal_value(v_s)
                                .map(crate::float80::from_f64)
                        })
                        .map(FloatConst::LongDouble)
                    {
                        Some(bits) => bits,
                        None => return self.malformed_float_lit(v_s),
                    },
                    // `float` 一档以前只看 `parse::<f32>()`, 十六进制浮点 (`0x1p3f`) 在此
                    // **静默得 0** (g++ 是 8.0) —— 真源把两个基数一并供上。
                    Type::Float => match crate::cpp::const_text::float_literal_value_f32(v_s) {
                        Some(v) => FloatConst::F32(v),
                        None => return self.malformed_float_lit(v_s),
                    },
                    Type::Float128 => {
                        // binary128 必须按位精确求值 (113 位尾数 f64 装不下)。
                        // 十六进制字面量走 `from_hex`, 十进制走 `from_decimal`
                        // (对可精确 f64 表示的子集完全精确)。
                        if v_s.starts_with("0x") || v_s.starts_with("0X") {
                            FloatConst::Float128(
                                crate::float128::from_hex(v_s).unwrap_or([0u8; 16]),
                            )
                        } else {
                            FloatConst::Float128(
                                crate::float128::from_decimal(v_s).unwrap_or([0u8; 16]),
                            )
                        }
                    },
                    _ => match crate::cpp::const_text::float_literal_value(v_s) {
                        Some(v) => FloatConst::F64(v),
                        None => return self.malformed_float_lit(v_s),
                    },
                };
                self.advance();
                if is_imag {
                    // 虚数字面量: 4.0i → _Complex double (实部 0, 虚部 v)
                    Some(Expr::ComplexLit {
                        real: FloatConst::zero(&ty),
                        imag: c,
                        span: sp,
                        ty: Type::Complex(TyBox::new(ty.into())),
                    })
                } else {
                    Some(Expr::Float { c, span: sp, ty })
                }
            },
            TokKind::StringLit => {
                let mut data = parse_str(&self.cur.text);
                self.advance();
                let mut is_wide = false;
                // 窄字符串与宽字符串拼接: "a" L"b" → L"ab"
                while self.cur.kind == TokKind::StringLit || self.cur.kind == TokKind::WideStringLit
                {
                    if self.cur.kind == TokKind::WideStringLit {
                        // 如果之前只有窄字符串, 先将其提升为宽格式
                        if !is_wide {
                            is_wide = true;
                            let narrow = std::mem::take(&mut data);
                            let wchar_sz = if self.opts.short_wchar { 2 } else { 4 };
                            data = Vec::with_capacity(narrow.len() * wchar_sz);
                            widen_to_wchar(&mut data, &narrow, wchar_sz);
                        }
                        let wide_bytes = parse_wide_str(&self.cur.text, self.opts.short_wchar);
                        data.extend(wide_bytes);
                    } else {
                        if is_wide {
                            // 已有宽数据: 窄字符串每字节提升为 wchar_t
                            let narrow = parse_str(&self.cur.text);
                            let wchar_sz = if self.opts.short_wchar { 2 } else { 4 };
                            widen_to_wchar(&mut data, &narrow, wchar_sz);
                        } else {
                            data.extend(parse_str(&self.cur.text));
                        }
                    }
                    self.advance();
                }
                // NUL 终止符 (宽字符串需要多个零字节)
                if is_wide {
                    let wchar_sz = if self.opts.short_wchar { 2 } else { 4 };
                    data.resize(data.len() + wchar_sz, 0);
                    let wchar_ty = if self.opts.short_wchar { Type::Short } else { Type::Int };
                    Some(Expr::String {
                        data,
                        span: sp,
                        ty: Type::Ptr(TyBox::new(wchar_ty.into())),
                    })
                } else {
                    data.push(0);
                    Some(Expr::String {
                        data,
                        span: sp,
                        ty: Type::Ptr(TyBox::new(Type::Char.into())),
                    })
                }
            },
            TokKind::WideStringLit => {
                let short_wchar = self.opts.short_wchar;
                let mut data = parse_wide_str(&self.cur.text, short_wchar);
                self.advance();
                // 宽字符串与窄字符串拼接: L"a" "b" → L"ab"
                while self.cur.kind == TokKind::WideStringLit || self.cur.kind == TokKind::StringLit
                {
                    if self.cur.kind == TokKind::WideStringLit {
                        data.extend(parse_wide_str(&self.cur.text, short_wchar));
                    } else {
                        // 窄字符串: 每个字节提升为 wchar_t (UTF-32LE/UTF-16LE)
                        let narrow = parse_str(&self.cur.text);
                        let wchar_sz = if short_wchar { 2 } else { 4 };
                        widen_to_wchar(&mut data, &narrow, wchar_sz);
                    }
                    self.advance();
                }
                // NUL 终止符 (宽字符串需要 wchar_sz 个零字节)
                let wchar_sz = if short_wchar { 2 } else { 4 };
                data.resize(data.len() + wchar_sz, 0);
                // wchar_t = int (4 bytes) on Linux, or short (2 bytes) with -fshort-wchar
                let wchar_ty = if short_wchar { Type::Short } else { Type::Int };
                Some(Expr::String {
                    data,
                    span: sp,
                    ty: Type::Ptr(TyBox::new(wchar_ty.into())),
                })
            },
            // u"..." char16_t string literal
            TokKind::Char16StringLit => {
                let mut data = parse_char16_str(&self.cur.text);
                self.advance();
                while self.cur.kind == TokKind::Char16StringLit {
                    data.extend(parse_char16_str(&self.cur.text));
                    self.advance();
                }
                // pointer to char16_t
                Some(Expr::String {
                    data,
                    span: sp,
                    ty: Type::Ptr(TyBox::new(Type::Char16.into())),
                })
            },
            // U"..." char32_t string literal
            TokKind::Char32StringLit => {
                let mut data = parse_char32_str(&self.cur.text);
                self.advance();
                while self.cur.kind == TokKind::Char32StringLit {
                    data.extend(parse_char32_str(&self.cur.text));
                    self.advance();
                }
                // pointer to char32_t
                Some(Expr::String {
                    data,
                    span: sp,
                    ty: Type::Ptr(TyBox::new(Type::Char32.into())),
                })
            },
            TokKind::CharLit => {
                let v = parse_chr(&self.cur.text);
                self.advance();
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: Type::Int,
                })
            },
            // L'x' / L'\u00e9' 宽字符字面量: 编码为 UTF-32LE (wchar_t 在 Linux
            // 为 4 字节 int) 或 UTF-16LE (-fshort-wchar 时为 2 字节).
            // Expr::Char.v 为 i128, 可完整容纳 wchar_t 值.
            TokKind::WideCharLit => {
                let short_wchar = self.opts.short_wchar;
                let wide_text = &self.cur.text;
                let bytes = parse_wide_str(wide_text, short_wchar);
                let v = if short_wchar {
                    // UTF-16LE: 2 bytes per char
                    if bytes.len() >= 2 {
                        u16::from_le_bytes([bytes[0], bytes[1]]) as i128
                    } else {
                        0
                    }
                } else {
                    // UTF-32LE: 4 bytes per char
                    if bytes.len() >= 4 {
                        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i128
                    } else {
                        0
                    }
                };
                self.advance();
                let wchar_ty = if short_wchar { Type::Short } else { Type::Int };
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: wchar_ty,
                })
            },
            // u'x' char16_t character literal
            TokKind::Char16Lit => {
                let text = &self.cur.text;
                let bytes = parse_char16_str(text);
                let v = if bytes.len() >= 2 {
                    u16::from_le_bytes([bytes[0], bytes[1]]) as i128
                } else {
                    0
                };
                self.advance();
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: Type::Char16,
                })
            },
            // U'x' char32_t character literal
            TokKind::Char32Lit => {
                let text = &self.cur.text;
                let bytes = parse_char32_str(text);
                let v = if bytes.len() >= 4 {
                    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i128
                } else {
                    0
                };
                self.advance();
                Some(Expr::Char {
                    v,
                    span: sp,
                    ty: Type::Char32,
                })
            },
            TokKind::Ident => {
                let t = self.cur.text;
                // C99 __func__ / GCC __FUNCTION__ / __PRETTY_FUNCTION__:
                // 编译期折叠为当前函数名字符串字面量.
                if t == "__func__" || t == "__FUNCTION__" || t == "__PRETTY_FUNCTION__" {
                    self.advance();
                    let name_str = self.current_function.clone().unwrap_or_default();
                    let mut data = name_str.into_bytes();
                    data.push(0);
                    return Some(Expr::String {
                        data,
                        span: sp,
                        ty: Type::Ptr(TyBox::new(Type::Char.into())),
                    });
                }
                if let Some((val, cty)) = self.enum_consts.get(t.as_str()).cloned() {
                    self.advance();
                    return Some(Expr::Int {
                        v: val as i128,
                        span: sp,
                        ty: cty,
                    });
                }
                // 🔴 `D862`：值位上写下的是**一枚 typedef 名** ⇒ 这一位答的不是名字查找（那一问归
                // 🟢 `D828`），而是「类型名出现在表达式位」那一句。实测宿主 gcc 15.3.0：
                // `typedef int T; int f(void){ return T; }` ⇒ `1:36`、`return T + 1;` ⇒ `1:36`、
                // `return sizeof T;` ⇒ `1:43`、`int v = T;`（文件作用域）⇒ `1:24`、`typedef struct S S;
                // return S;` ⇒ `1:41`；紧跟 `(` 的调用位**照问**（`return T();` ⇒ `1:36`）⇒ 与 🟢 `D805`
                // 的隐式声明分岔：那一枚问「没声明过的名字」，本枚问「声明过、但是作为类型」。
                // 遮蔽那一面也按实测划：块作用域里的同名对象/声明/形参把 typedef 遮掉 ⇒ 值位合法
                // （`{ int T = 1; return T; }`、`int T = 1; return T;`、`int f(int T){ return T; }`
                // 三形 gcc 全 `rc=0` 落产物）。
                // 🟢 `D877`：`_Generic` 的**控制位**从前在这里让位（一枚旗撑整段控制表达式）。实测那一位的
                // 界是「类型或表达式」而不是「这一位豁免」⇒ 改由 `_Generic` 那一臂分流，控制位走**表达式**
                // 臂时 typedef 名照问（`sizeof T`、`-T` 实测两侧同硬错）。
                let d862_shadowed = self.locals.contains_key(&t)
                    || self.globals.contains_key(t.as_str())
                    || self.d828_proto_params.contains(t.as_str());
                if !d862_shadowed && self.typedefs.contains_key(t.as_str()) {
                    self.d1017_say_expected_expr(&t, &sp);
                    self.advance();
                    return Some(Expr::Int {
                        v: 0,
                        span: sp,
                        ty: Type::Int,
                    });
                }
                let d828_call_pos = matches!(self.peek.kind, TokKind::LParen);
                let id = Ident {
                    name: t,
                    span: sp.clone(),
                };
                // 🔴 `D828`：值位的那一枚名字在**这一位**问名字查找；紧跟 `(` 的那一枚不在这儿答
                // （那是 🟢 `D805` 的隐式声明那一问，实测 `zz(1)` gcc 交 `implicit declaration of function`
                // 而不是 `undeclared`）。
                if !d828_call_pos {
                    self.d828_ask(&id.name, &sp);
                }
                self.advance();
                let id_ty = self.lookup_ident_type(&id.name);
                Some(Expr::Ident {
                    name: id,
                    span: sp,
                    ty: id_ty,
                })
            },
            TokKind::LParen => {
                self.advance();
                // (__extension__ expr): complex.h 中 _Complex_I 宏展开为
                // (__extension__ 1.0iF), 此处 __extension__ 是表达式前缀
                // 而非类型说明符 (is_type_specifier_ident 也列出它, 需先
                // 排除后随表达式的情况, 否则 parse_type 会误报 E0003)
                if self.cur.kind == TokKind::Ident
                    && self.cur.text == "__extension__"
                    && !self.is_peek_type_start()
                {
                    self.advance(); // __extension__
                    let e = self.parse_expr()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    return Some(e);
                }
                // 检查是否是复合字面量: (type){...}
                if self.is_type_start() {
                    // 尝试解析类型
                    let saved_pos = self.cur.clone();
                    let saved_peek = self.peek.clone();
                    if let Some(mut ty) = self.parse_type() {
                        if self.cur.kind == TokKind::RParen && self.peek.kind == TokKind::LBrace {
                            // 复合字面量: (type){...}
                            self.advance(); // 跳过 )
                            self.advance(); // 跳过 {
                            let mut inits = Vec::new();
                            while self.cur.kind != TokKind::RBrace {
                                let item = if self.cur.kind == TokKind::Dot
                                    || self.cur.kind == TokKind::LBracket
                                {
                                    // 指定初始化器 (支持链式: .a.b.c / [0].field)
                                    let designator = self.parse_designator()?;
                                    if !self.expect(TokKind::Assign, "'='") {
                                        return None;
                                    }
                                    let value = self.parse_expr_bp(2)?;
                                    InitItem::Designated {
                                        designator: Box::new(designator),
                                        value,
                                    }
                                } else if self.cur.kind == TokKind::Ident
                                    && self.peek.kind == TokKind::Colon
                                {
                                    // GNU 旧式指定初始化器: field: value
                                    let field_name = self.cur.text;
                                    let field_span = self.cur.span.clone();
                                    self.advance(); // ident
                                    self.advance(); // :
                                    let value = self.parse_expr_bp(2)?;
                                    InitItem::Designated {
                                        designator: Box::new(Designator::Field(Ident {
                                            name: field_name,
                                            span: field_span,
                                        })),
                                        value,
                                    }
                                } else {
                                    let e = self.parse_expr_bp(2)?;
                                    InitItem::Expr(e)
                                };
                                inits.push(item);
                                if self.cur.kind == TokKind::Comma {
                                    self.advance();
                                } else {
                                    break;
                                }
                            }
                            if !self.expect(TokKind::RBrace, "'}'") {
                                return None;
                            }
                            if let Type::Array(elem, ArraySize::Const(0)) = &ty {
                                let count = Self::d739_array_len_from_inits(&elem.base, &inits);
                                ty = Type::Array(elem.clone(), ArraySize::Const(count));
                            }
                            let d879_cl = Expr::CompoundLit {
                                ty: ty.clone(),
                                inits,
                                span: sp.clone(),
                            };
                            // 🔴 `D879` 读者（`return`/表达式位的复合字面量，实测 `E15`）
                            self.d879_check_designated(&ty, &d879_cl);
                            return Some(d879_cl);
                        }
                    }
                    // 不是复合字面量，恢复状态
                    self.cur = saved_pos;
                    self.peek = saved_peek;
                }
                let e = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                Some(e)
            },
            TokKind::LBrace => {
                // 初始化列表: {1, 2, 3} 或 {.x = 1, .y = 2} 或 {.a.b.c = 1, [0].x = 2}
                self.advance();
                let mut inits = Vec::new();
                while self.cur.kind != TokKind::RBrace {
                    let item = if self.cur.kind == TokKind::Dot
                        || self.cur.kind == TokKind::LBracket
                    {
                        // 指定初始化器 (支持链式: .a.b.c / [0].field)
                        let designator = self.parse_designator()?;
                        if !self.expect(TokKind::Assign, "'='") {
                            return None;
                        }
                        let value = self.parse_expr_bp(2)?;
                        InitItem::Designated {
                            designator: Box::new(designator),
                            value,
                        }
                    } else if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::Colon {
                        // GNU 旧式指定初始化器: field: value
                        let field_name = self.cur.text;
                        let field_span = self.cur.span.clone();
                        self.advance(); // ident
                        self.advance(); // :
                        let value = self.parse_expr_bp(2)?;
                        InitItem::Designated {
                            designator: Box::new(Designator::Field(Ident {
                                name: field_name,
                                span: field_span,
                            })),
                            value,
                        }
                    } else {
                        // 普通初始化值
                        let e = self.parse_expr_bp(2)?;
                        InitItem::Expr(e)
                    };
                    inits.push(item);
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                    } else {
                        break;
                    }
                }
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                Some(Expr::InitList {
                    inits,
                    span: sp,
                    ty: Type::Int,
                }) // 类型稍后由上下文确定
            },
            _ => {
                self.err_here(
                    "E0006",
                    format!("expected expression, got {:?}", self.cur.kind),
                    Some("expected a value, variable, or expression here"),
                );
                None
            },
        }
    }

    /// 扫描类型里携带的表达式（目前唯一形态是 VLA 维度 `ArraySize::Var`）。
    ///
    /// 为什么这是独立的通路而不是「函数体遍历」的一个分支：类型树与表达式树是
    /// 两棵结构，`int a[n]` 的 `n` 挂在 `v.ty` 上，只走 `v.init` 与语句永远看不到它
    /// （看不到 ⇒ 不进 upvars ⇒ 没有静态链槽 ⇒ 序言按 0 分配 VLA 帧）。
    fn collect_upvars_type(
        ty: &Type,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        match ty {
            Type::Ptr(q)
            | Type::Complex(q)
            | Type::Imaginary(q)
            | Type::Vector(q, _)
            | Type::Atomic(q) => {
                Self::collect_upvars_type(&q.base, local_vars, parent_locals, out);
            },
            Type::Array(elem, ArraySize::Var(se)) => {
                Self::collect_upvars_expr(se, local_vars, parent_locals, out);
                Self::collect_upvars_type(&elem.base, local_vars, parent_locals, out);
            },
            Type::Array(elem, _) => {
                Self::collect_upvars_type(&elem.base, local_vars, parent_locals, out);
            },
            Type::BitInt { .. } => {},
            Type::Func(ret, params) => {
                Self::collect_upvars_type(&ret.base, local_vars, parent_locals, out);
                for p in params {
                    Self::collect_upvars_type(&p.base, local_vars, parent_locals, out);
                }
            },
            // VM struct/union: 字段类型可能是 VLA（GCC 扩展 variable-sized struct），
            // 字段的 VLA 维度表达式在嵌套函数里可能引用外层作用域变量（upvar）。
            // 普通 struct 的字段类型是全局作用域的（不能吃静态链），但 VM struct
            // 是局部定义的，其字段类型在使用点（sizeof / 变量声明）会被运行时求值，
            // 维度表达式里的标识符因此可能是 upvar。
            Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
                for f in fields.iter() {
                    Self::collect_upvars_type(&f.ty, local_vars, parent_locals, out);
                }
            },
            // 其余类型不携带运行时表达式
            Type::Void
            | Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Char16
            | Type::Char32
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
            | Type::Float
            | Type::Double
            | Type::LongDouble
            | Type::Float128
            | Type::Fract
            | Type::Accum
            | Type::Enum(_, _, _)
            | Type::Named(_) => {},
        }
    }

    /// 收集一个形参声明携带的外层变量：类型里的 VLA 维度（内层，保留在
    /// `Ptr(Array(..))` 里）与 `vla_dim`（数组参数退化时被丢弃的最外层维度，
    /// 但仍在调用入口求值 —— 副作用与静态链读都需要它）。
    fn collect_upvars_param(
        p: &Param,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        Self::collect_upvars_type(&p.ty, local_vars, parent_locals, out);
        if let Some(d) = &p.vla_dim {
            Self::collect_upvars_expr(d, local_vars, parent_locals, out);
        }
    }

    /// 收集嵌套函数捕获的外层变量
    fn collect_upvars(
        items: &[BlockItem],
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        for item in items {
            match item {
                BlockItem::Stmt(s) => Self::collect_upvars_stmt(s, local_vars, parent_locals, out),
                BlockItem::Decl(Decl::Var(v)) => {
                    // 检查初始化表达式中的外层变量引用
                    if let Some(init) = &v.init {
                        Self::collect_upvars_expr(init, local_vars, parent_locals, out);
                    }
                    // 声明类型里的 VLA 维度（`long a[n];`）也是一次引用：它不在
                    // init 也不在任何语句里
                    Self::collect_upvars_type(&v.ty, local_vars, parent_locals, out);
                    // 新声明的局部变量加入 local_vars (不修改原始 map, 只在递归时传递)
                },
                BlockItem::Decl(Decl::Func(f)) => {
                    // 递归检查嵌套函数体
                    if let Some(body) = &f.body {
                        Self::collect_upvars(&body.items, local_vars, parent_locals, out);
                    }
                    // 嵌套函数的形参类型同样可以带 VLA 维度（兄弟函数的参数引用
                    // 是外层函数的局部，与顶层那份 params 循环同一条通路）
                    for p in &f.params {
                        Self::collect_upvars_param(p, local_vars, parent_locals, out);
                    }
                },
                // 块级 typedef 可以是 VLA typedef（`typedef int arr[n];`），类型树里
                // 同样携带一次外层引用；块级 asm 的操作数也是普通表达式。
                BlockItem::Decl(Decl::Typedef { ty, .. }) => {
                    Self::collect_upvars_type(ty, local_vars, parent_locals, out);
                },
                BlockItem::Decl(Decl::GlobalAsm {
                    outputs, inputs, ..
                }) => {
                    for e in outputs.iter().chain(inputs.iter()) {
                        Self::collect_upvars_expr(e, local_vars, parent_locals, out);
                    }
                },
                // 结构/联合/枚举定义不携带运行时表达式（块级字段类型不能是 VLA，
                // 枚举值是整型常量）
                BlockItem::Decl(Decl::StructDef(_) | Decl::UnionDef(_) | Decl::EnumDef(_)) => {},
            }
        }
    }
    fn collect_upvars_stmt(
        s: &Stmt,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        match s {
            Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out)
            },
            Stmt::Return { val: None, .. } => {},
            Stmt::Block { b, .. } => Self::collect_upvars(&b.items, local_vars, parent_locals, out),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::collect_upvars_expr(cond, local_vars, parent_locals, out);
                Self::collect_upvars_stmt(then_, local_vars, parent_locals, out);
                if let Some(e) = else_ {
                    Self::collect_upvars_stmt(e, local_vars, parent_locals, out);
                }
            },
            Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
                Self::collect_upvars_expr(cond, local_vars, parent_locals, out);
                Self::collect_upvars_stmt(body, local_vars, parent_locals, out);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(i) = init {
                    Self::collect_upvars_stmt(i, local_vars, parent_locals, out);
                }
                if let Some(c) = cond {
                    Self::collect_upvars_expr(c, local_vars, parent_locals, out);
                }
                if let Some(s) = step {
                    Self::collect_upvars_expr(s, local_vars, parent_locals, out);
                }
                Self::collect_upvars_stmt(body, local_vars, parent_locals, out);
            },
            Stmt::Switch { expr, cases, .. } => {
                Self::collect_upvars_expr(expr, local_vars, parent_locals, out);
                for c in cases {
                    Self::collect_upvars(&c.body.items, local_vars, parent_locals, out);
                }
            },
            Stmt::GotoIndirect { expr, .. } => {
                Self::collect_upvars_expr(expr, local_vars, parent_locals, out);
            },
            Stmt::Label { stmt, .. } => {
                Self::collect_upvars_stmt(stmt, local_vars, parent_locals, out);
            },
            Stmt::AsmGoto { data, .. } => {
                let crate::ast::AsmGotoPayload {
                    outputs, inputs, ..
                } = &**data;
                for o in outputs {
                    Self::collect_upvars_expr(o, local_vars, parent_locals, out);
                }
                for i in inputs {
                    Self::collect_upvars_expr(i, local_vars, parent_locals, out);
                }
            },
            // C++ 零成本 EH：受保护调用本身是一整条语句（里面就是那次可能招
            // 异常的实际 call），落地垫的两个接收者也是表达式——两者今天都不进
            // 这条遍历，而嵌套函数体里完全可以有它们。
            Stmt::Invoke { call, .. } => {
                Self::collect_upvars_stmt(call, local_vars, parent_locals, out);
            },
            Stmt::EhLandingPad {
                object, selector, ..
            } => {
                Self::collect_upvars_expr(object, local_vars, parent_locals, out);
                Self::collect_upvars_expr(selector, local_vars, parent_locals, out);
            },
            // 剩下的语句不携带表达式
            Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Goto { .. }
            | Stmt::Fallthrough { .. } => {},
        }
    }
    fn collect_upvars_expr(
        e: &Expr,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        // 类型侧统一走一遍：结果类型自己就能携带 VLA 维度（`int (*p)[n]` 的下标
        // 结果、VLA 类型的转换与复合字面量），逐变体重复一遍必漏。
        let e_ty = e.ty();
        Self::collect_upvars_type(&e_ty, local_vars, parent_locals, out);
        match e {
            Expr::Ident { name, .. } => {
                let n = &name.name;
                // 如果变量不在当前局部变量表中, 但在父级局部变量表中, 则是捕获的 upvar
                if !local_vars.contains_key(n.as_str())
                    && parent_locals.contains_key(n.as_str())
                    && !out.iter().any(|(name, _)| **name == **n)
                {
                    // 偏移占位符 0, 实际偏移在 codegen 中计算
                    out.push((n.to_string(), 0));
                }
            },
            Expr::Binop { l, r, .. } => {
                Self::collect_upvars_expr(l, local_vars, parent_locals, out);
                Self::collect_upvars_expr(r, local_vars, parent_locals, out);
            },
            Expr::Unary { e, .. } => Self::collect_upvars_expr(e, local_vars, parent_locals, out),
            Expr::Assign { l, r, .. } => {
                Self::collect_upvars_expr(l, local_vars, parent_locals, out);
                Self::collect_upvars_expr(r, local_vars, parent_locals, out);
            },
            Expr::Call { callee, args, .. } => {
                Self::collect_upvars_expr(callee, local_vars, parent_locals, out);
                for a in args {
                    Self::collect_upvars_expr(a, local_vars, parent_locals, out);
                }
            },
            Expr::Member { expr, .. } => {
                Self::collect_upvars_expr(expr, local_vars, parent_locals, out)
            },
            Expr::Index { arr, idx, .. } => {
                Self::collect_upvars_expr(arr, local_vars, parent_locals, out);
                Self::collect_upvars_expr(idx, local_vars, parent_locals, out);
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::collect_upvars_expr(cond, local_vars, parent_locals, out);
                Self::collect_upvars_expr(then_, local_vars, parent_locals, out);
                Self::collect_upvars_expr(else_, local_vars, parent_locals, out);
            },
            // 这三条都只携带子表达式；结果类型由函数开头的一次统一走位处理。
            Expr::Cast { e, .. } | Expr::AddrOf { e, .. } | Expr::Deref { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            Expr::StmtExpr { block, .. } => {
                Self::collect_upvars(&block.items, local_vars, parent_locals, out)
            },
            Expr::VaArg { ap, .. } => {
                Self::collect_upvars_expr(ap, local_vars, parent_locals, out);
            },
            Expr::VaArgPack { .. } => {},
            Expr::AsmExpr { data, .. } => {
                let crate::ast::AsmPayload {
                    outputs, inputs, ..
                } = &**data;
                for o in outputs {
                    Self::collect_upvars_expr(o, local_vars, parent_locals, out);
                }
                for i in inputs {
                    Self::collect_upvars_expr(i, local_vars, parent_locals, out);
                }
            },
            Expr::Real { e, .. } | Expr::Imag { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            Expr::Comma { l, r, .. } => {
                Self::collect_upvars_expr(l, local_vars, parent_locals, out);
                Self::collect_upvars_expr(r, local_vars, parent_locals, out);
            },
            Expr::CompoundLit { inits, .. } | Expr::InitList { inits, .. } => {
                for init in inits {
                    match init {
                        InitItem::Expr(e) => {
                            Self::collect_upvars_expr(e, local_vars, parent_locals, out);
                        },
                        InitItem::Designated { designator, value } => {
                            Self::collect_upvars_designator(
                                designator,
                                local_vars,
                                parent_locals,
                                out,
                            );
                            Self::collect_upvars_expr(value, local_vars, parent_locals, out);
                        },
                    }
                }
            },
            Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            // sizeof/alignof/offsetof 的四条：它们的子信息藏在**操作数类型**里而不是子表达式里
            // （`Expr::ty()` 只能给出结果类型 `size_t`），所以必须单独走一遍：
            // `sizeof(vla_typedef)` 与 `offsetof(vla_t, ..)` 都要求运行时维度。
            Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => {
                Self::collect_upvars_expr(e, local_vars, parent_locals, out);
            },
            Expr::SizeofTy { ty, .. } | Expr::AlignofTy { ty, .. } => {
                Self::collect_upvars_type(ty, local_vars, parent_locals, out);
            },
            Expr::Offsetof { ty, data, .. } => {
                Self::collect_upvars_type(ty, local_vars, parent_locals, out);
                for idx in &data.indices {
                    Self::collect_upvars_expr(idx, local_vars, parent_locals, out);
                }
            },
            // 剩下的变体不携带子表达式，类型侧已由开头统一处理
            Expr::Int { .. }
            | Expr::Float { .. }
            | Expr::ComplexLit { .. }
            | Expr::ComplexIntLit { .. }
            | Expr::String { .. }
            | Expr::Char { .. }
            | Expr::LabelAddr { .. } => {},
        }
    }

    /// 指定初始化器的下标表达式也是普通表达式：`int a[] = { [n] = 3 }` 里的 `n`
    /// 可以指向外层变量，而旧遍历只看 `value`（下标落在 designator 里）。
    fn collect_upvars_designator(
        d: &Designator,
        local_vars: &HashMap<String, Type>,
        parent_locals: &HashMap<String, Type>,
        out: &mut Vec<(String, i64)>,
    ) {
        match d {
            Designator::Field(_) => {},
            Designator::Index(e) => Self::collect_upvars_expr(e, local_vars, parent_locals, out),
            Designator::Range(a, b) => {
                Self::collect_upvars_expr(a, local_vars, parent_locals, out);
                Self::collect_upvars_expr(b, local_vars, parent_locals, out);
            },
            Designator::Chain(items) => {
                for sub in items {
                    Self::collect_upvars_designator(sub, local_vars, parent_locals, out);
                }
            },
        }
    }

    /// GCC 扩展「cast to union type」：`(union {…})x` 把 `x` 装进与它同类型的那个
    /// 成员（C 6.5.4 Casting to a union type / GCC 文档：取第一个同类型成员）。
    ///
    /// 以前这里直接产出 `Expr::Cast { Union, x }`，codegen 没有「目标为聚合的 cast」
    /// 这条发射路径，语义层把它拒成 `E1007: unsupported cast involving vector type`
    /// —— 实测 `(union { V(uint8_t,16) src; uint64_t dst[2]; }a).dst[0]` 直接编译失败，
    /// 而这是 `torture/builtin-shufflevector-pr123156.c` 的 bitcast 写法。
    /// 现在脱糖成**已经在跑**的复合字面量通道：`(union {…}){ .src = x }`，后缀
    /// `.dst` 由调用方的 postfix 继续挂上，不新增任何发射路径。
    ///
    /// 成员匹配用严格相等而不是 `types_compatible`：那条判据是给 `_Generic` 用的，
    /// 它把 `int`/`unsigned` 视为兼容，用于选成员会把 `(union {int i; unsigned u;}uval)`
    /// 错归到 `i`。无同类型成员时保留 Cast 形态：GCC 报「cast to union type from type
    /// not present in union」，这里不静默挑一个成员。
    fn desugar_cast_to_union(&self, ty: Type, e: Expr, sp: Span) -> Expr {
        let resolved = self.resolve_type_latest(&ty);
        let fields = match &resolved {
            Type::Union(_, fields, _, _, _) => fields.clone(),
            _ => {
                return Expr::Cast {
                    ty,
                    e: Box::new(e),
                    span: sp,
                };
            },
        };
        let src_ty = e.ty();
        let Some(member) = fields.iter().find(|f| f.ty == src_ty) else {
            return Expr::Cast {
                ty,
                e: Box::new(e),
                span: sp,
            };
        };
        Expr::CompoundLit {
            ty: resolved,
            inits: vec![InitItem::Designated {
                designator: Box::new(Designator::Field(Ident {
                    name: member.name.clone().into(),
                    span: sp.clone(),
                })),
                value: e,
            }],
            span: sp,
        }
    }

    /// C11 的类型兼容判定（6.2.7 + 6.7.3）：`_Generic` 选臂、重复声明合并、
    /// `__builtin_types_compatible_p` 三处共用同一个判据。
    ///
    /// 以前这里有三条与 gcc 实测相反的宽松规则，每一条都不是「少一个优化」而是
    /// **错值**（判据表：`.work_tmp/tcp_probe.c` / `tcp_probe2.c`，gcc -O2 与 dcc 逐函数对立即数）：
    ///   * `void *` 与「任意对象指针」算兼容 —— 实测 `__builtin_types_compatible_p(void*, struct page*)`
    ///     gcc=0、旧 dcc=1；`char*` vs `void*`、`void*` vs `int*` 同型错。内核拿它做
    ///     `container_of`/`kunmap`/`min-max` 的类型检查，判成「兼容」就会**走错臂**：
    ///     实测 `mm/shmem.o` 的 `__compiletime_assert_408/410` 两条陷阱引用就是这么留下的
    ///     （站点条件 `if (!(!(__builtin_types_compatible_p(typeof(kaddr), typeof(struct page *))))`，
    ///     正确答案 0 ⇒ `if (0)` ⇒ 死臂）；
    ///   * 同宽度的**有符号/无符号**整型算兼容（`Int|UInt`、`Short|UShort`、`Long|ULong`、
    ///     `LongLong|ULongLong` 各归一组）—— 实测 `int` vs `unsigned` gcc=0、旧 dcc=1；
    ///     `char`/`signed char`/`unsigned char` 在 C 里是**三个不同类型**（gcc 三者互不兼容），
    ///     旧实现把它们并成一组；
    ///   * 数组只比元素基类型、不比元素的限定符 —— 实测 `int[4]` vs `const int[4]` gcc=0、
    ///     旧 dcc=1。
    ///
    /// 保持不动的两条（实测与 gcc 一致，别再改）：pointee 的限定符**要紧**
    /// （`const int*` vs `int*` 两边都是 0）；`unsigned long` vs `unsigned long int` 两边都是 1。
    /// C11 6.5.16.1/1：赋值兼容里的 `void *` 一格。`types_compatible` 问的是 6.2.7
    /// 的「兼容类型」(`void *` 只与 `void *` 兼容，见下面那段实测)，不能拿它答
    /// 赋值兼容：实参传递与 `return` 都必须单独认这一格，否则连 dcc 自己的
    /// `dccpp_runtime.c` (`memcpy (char *, char *, n)` / `void *f(){ return char*; }`)
    /// 都会撞 E1205 / E1207。限定符按赋值方向收。与 GCC 默认模式一致，
    /// 接受函数指针与 `void *` 之间的 GNU 扩展转换（如 Tcl 的 ClientData）。
    fn d1024_void_ptr_assignable(param: &QualType, actual: &QualType) -> bool {
        let p_void = matches!(&param.base, Type::Void);
        let a_void = matches!(&actual.base, Type::Void);
        (p_void || a_void) && param.quals.contains(actual.quals)
    }

    /// 🔴 `D1027` 的符号性那一格：两臂指内是**同宽**的整数、只差**符号性**
    /// ⇒ GCC 只交默认关闭的 `-Wpointer-sign`（`-Wall` 不开、rc=0 落产物），
    /// 实参/return/赋值三面都**不问**。实测（gcc 15.3.0）：
    ///   `int *` vs `unsigned int *`、`long *` vs `unsigned long *` ⇒ 零句；
    ///   `int *` vs `unsigned long *`（跨族）⇒ `-Wincompatible-pointer-types` 硬错；
    ///   `long *` vs `unsigned long long *`（LP64 同宽 64、跨族）⇒ 硬错 ——
    ///   放行判据因此**不是**「同宽只差符号」，而是「同一整数类型的符号变体」
    ///   一一配对（`-Wpointer-sign` 的原话 "same signedness" 按族算）。
    ///   `int *` vs `unsigned short *` 同上硬错。
    /// `char`/`signed char`/`unsigned char` 三型互异那格已有专判（在上游），不进本格。
    /// `enum`/`_BitInt`/`_Bool` 不是纯整数族：enum 的相容格（pr71598）与 _Bool 目标格
    /// 都在上游先判；本格只收纯标量整数，避免把 C23 的枚举底层型规则越界吞掉。
    fn d1027_sign_only_pair(param_base: &Type, actual_base: &Type) -> bool {
        // 同一族的符号变体配对：有符号那一枚与它的无符号镜像。
        matches!(
            (param_base, actual_base),
            (Type::Int, Type::UInt)
                | (Type::UInt, Type::Int)
                | (Type::Long, Type::ULong)
                | (Type::ULong, Type::Long)
                | (Type::LongLong, Type::ULongLong)
                | (Type::ULongLong, Type::LongLong)
                | (Type::Short, Type::UShort)
                | (Type::UShort, Type::Short)
                | (Type::Int128, Type::UInt128)
                | (Type::UInt128, Type::Int128)
        )
    }

    fn types_compatible(a: &Type, b: &Type) -> bool {
        let a = match a {
            Type::Atomic(inner) => &inner.base,
            other => other,
        };
        let b = match b {
            Type::Atomic(inner) => &inner.base,
            other => other,
        };
        match (a, b) {
            // 整型一律**同变体才算兼容**：符号性是类型的一部分，`int` 与 `unsigned`
            // 不兼容；`char`、`signed char`、`unsigned char` 也是三个不同类型。
            // 旧写法把每对同宽度有符号/无符号并成一组 (`Int | UInt` 等)，与上面
            // 这段判据自己的说明相反，`__builtin_types_compatible_p(int, unsigned)`
            // 因此答 1（types_compatible_table 夹具 CK(11) 实测）。
            (Type::Bool, Type::Bool) => true,
            (Type::Char, Type::Char) | (Type::SChar, Type::SChar) | (Type::UChar, Type::UChar) => {
                true
            },
            (Type::Short, Type::Short) | (Type::UShort, Type::UShort) => true,
            (Type::Int, Type::Int) | (Type::UInt, Type::UInt) => true,
            (Type::Long, Type::Long) | (Type::ULong, Type::ULong) => true,
            (Type::LongLong, Type::LongLong) | (Type::ULongLong, Type::ULongLong) => true,
            (Type::Float, Type::Float) => true,
            (Type::Double, Type::Double) => true,
            (Type::LongDouble, Type::LongDouble) => true,
            (Type::Ptr(pa), Type::Ptr(pb)) => {
                // 没有「`void *` 与任意对象指针兼容」这种捷径：C11 6.2.7 里 `void *` 只与
                // `void *` 兼容（上面实测 gcc=0）。pointee 的限定符要紧（非顶层）。
                if pa.quals != pb.quals {
                    return false;
                }
                Self::types_compatible(&pa.base, &pb.base)
            },
            (Type::Void, Type::Void) => true,
            (Type::Fract, Type::Fract) => true,
            (Type::Accum, Type::Accum) => true,
            (Type::Struct(na, _, _, false, _), Type::Struct(nb, _, _, false, _)) => na == nb,
            (Type::Union(na, _, _, false, _), Type::Union(nb, _, _, false, _)) => na == nb,
            (Type::Enum(na, va, _), Type::Enum(nb, vb, _)) => {
                if na.is_empty() && nb.is_empty() {
                    // Both anonymous: compatible only if same variants
                    va == vb
                } else {
                    na == nb
                }
            },
            (Type::Array(ea, sa), Type::Array(eb, sb)) => {
                // 元素的限定符也算（实测 `int[4]` vs `const int[4]` gcc=0）：限定符在数组
                // 这里不是「顶层」，它管的是元素类型。
                if ea.quals != eb.quals {
                    return false;
                }
                if !Self::types_compatible(&ea.base, &eb.base) {
                    return false;
                }
                // If both sizes are specified and non-zero, they must match
                match (&sa, &sb) {
                    (ArraySize::Const(0), _) | (_, ArraySize::Const(0)) => true,
                    (ArraySize::Const(a), ArraySize::Const(b)) => a == b,
                    _ => true, // VLA: assume compatible
                }
            },
            _ => a == b,
        }
    }
}
fn parse_int_lit_opt(s: &str) -> Option<i128> {
    // 多基数 / 后缀 / C++14 分隔符的规则不在此复制 —— 走 C++ 侧同一真源
    // [`crate::cpp::const_text::parse_integer_literal_text`]。旧实现是第五份手写四
    // 分支, 而且不认 `1'000` 分隔符。
    //
    // 真源只剥标准整数后缀 u/U/l/L; GNU 复数后缀 i/I/j/J 在本仓词法里会跟着整数字面量
    // 一起传进来, 故先在本侧剥掉再交给真源 (旧实现同样自行剥)。
    let body = s.trim_end_matches(|c: char| "iIjJ".contains(c));
    crate::cpp::const_text::parse_integer_literal_text(body)
}

/// 解析浮点字面量后缀, 返回 (剥离后缀后的文本, 类型).
///
/// 覆盖 C 标准的 f/F (float) 与 l/L (long double), 以及 C23 扩展浮点字面量
/// 后缀 f16/f32/f64/f128/f32x/f64x/f128x (大小写不敏感). 多字符后缀必须先于
/// 单字符匹配: `1.5f128` 若按单字符先剥 `f`, 会留下 `1.5` 却把 `128` 当尾数
/// 误解析 → 必须整串识别. 虚数后缀 i/I/j/J 由调用方先行剥除.
pub fn strip_float_suffix(s: &str) -> Option<(&str, Type)> {
    let n = s.len();
    // code: 0 = float, 1 = double, 2 = long double
    const SUFS: &[(&str, u8)] = &[
        ("f16", 0),
        ("f32", 0),
        ("f64", 1),
        ("f128", 3),
        ("f32x", 1),
        ("f64x", 2),
        ("f128x", 3),
        // 十进制浮点 (ISO/IEC TS 18661-2) 字面量后缀。dcc 的
        // `_Decimal32/64/128` 已按宽度分别映射到 float/double/long double
        // (见类型说明符那一臂)，字面量沿用同一映射，否则 `1.2df` 会被
        // 剥成 `1.2d` 再判为 malformed。
        ("df", 0),
        ("dd", 1),
        ("dl", 2),
    ];
    for (suf, code) in SUFS {
        if n >= suf.len() && s[n - suf.len()..].eq_ignore_ascii_case(suf) {
            let ty = match code {
                0 => Type::Float,
                1 => Type::Double,
                2 => Type::LongDouble,
                _ => Type::Float128,
            };
            return Some((&s[..n - suf.len()], ty));
        }
    }
    if s.ends_with('f') || s.ends_with('F') {
        return Some((&s[..n - 1], Type::Float));
    }
    if s.ends_with('l') || s.ends_with('L') {
        return Some((&s[..n - 1], Type::LongDouble));
    }
    // GCC 扩展 binary128 字面量后缀 q/Q (如 `1.0q`、`0x1.0p112q`)。
    if s.ends_with('q') || s.ends_with('Q') {
        return Some((&s[..n - 1], Type::Float128));
    }
    None
}

/// 解析字符串字面量内容（不含末尾 NUL 终止符）。
/// 相邻字符串拼接时由调用方负责在最终数据后补 NUL，
/// 避免中间字符串的 NUL 嵌入结果（如 "a" "b" → "a\0b"）。
fn parse_str(raw: &str) -> Vec<u8> {
    // 转义表的全仓唯一真源在 [`crate::cpp::const_text::decode_string_escapes`]:
    // 旧实现在这里另写一份 `match`, 且对未知转义**保留反斜杠**, 于是 "\z" 得 2
    // 字节而 g++ 是 1 字节 'z'; 八进制/十六进制的位数上限也与真源不同 (旧表硬截 2 位)。
    let inner = &raw[1..raw.len() - 1];
    crate::cpp::const_text::decode_string_escapes(inner)
}

/// 将窄字符串每字节零扩展为 `wchar_sz` (2 或 4) 字节的 wchar_t
fn widen_to_wchar(dst: &mut Vec<u8>, narrow: &[u8], wchar_sz: usize) {
    for &b in narrow {
        dst.push(b);
        dst.extend(std::iter::repeat_n(0u8, wchar_sz - 1));
    }
}

/// 剥掉宽字符串/字符字面量的 execution-prefix (`L` / `u` / `U` / `u8`) 与两侧引号,
/// 返回正文。真源调用点共用, 不再在每个解码器里各写一遍 if/else。
fn strip_wide_prefix(raw: &str) -> &str {
    let body = raw.trim_start_matches(|c| c != '"' && c != '\'');
    if body.len() < 2 {
        return "";
    }
    &body[1..body.len() - 1]
}

/// Parse wide string literal L"..." to UTF-32LE bytes (4 bytes per wchar_t)
/// or UTF-16LE bytes (2 bytes per wchar_t) when short_wchar is true.
fn parse_wide_str(raw: &str, short_wchar: bool) -> Vec<u8> {
    // 码点序列走真源 [`crate::cpp::const_text::decode_char_units`], 这里只做落盘编码。
    // 旧实现在此另写一份转义表: 缺 \a \b \f \v (L"\a" 得 97 而 g++ 是 7),
    // \u 只认花括号形态 (L"\u00e9" 得 0 而 g++ 是 233), 也没有 \U。
    let inner = strip_wide_prefix(raw);
    let mut d = vec![];
    for cp in crate::cpp::const_text::decode_char_units(inner) {
        if short_wchar {
            for unit in crate::cpp::const_text::utf16_code_units(cp) {
                d.extend_from_slice(&unit.to_le_bytes());
            }
        } else {
            d.extend_from_slice(&cp.to_le_bytes());
        }
    }
    // parse_wide_str 不添加 NUL 终止符, 与 parse_str 保持一致.
    // 调用方负责在拼接后的最终数据末尾补 NUL.
    d
}

/// Parse u"..." or u'...' char16_t literal to UTF-16LE bytes
fn parse_char16_str(raw: &str) -> Vec<u8> {
    // 与 parse_wide_str 共用真源转义表, 差别只在 char16_t 恒为 UTF-16 且自带 NUL。
    // 旧实现另写第三份转义表: 没有 \a \b \f \v、没有 \U、没有八进制,
    // u"\101" 的第一个单元因此是 '1' (0x31) 而 g++ 是 65。
    let inner = strip_wide_prefix(raw);
    let mut d = vec![];
    for cp in crate::cpp::const_text::decode_char_units(inner) {
        for unit in crate::cpp::const_text::utf16_code_units(cp) {
            d.extend_from_slice(&unit.to_le_bytes());
        }
    }
    // null terminator (2 bytes of zero)
    d.extend_from_slice(&0u16.to_le_bytes());
    d
}

/// Parse U"..." or U'...' char32_t literal to UTF-32LE bytes
fn parse_char32_str(raw: &str) -> Vec<u8> {
    // 与 parse_wide_str 共用真源转义表, 差别只在 char32_t 恒为 UTF-32 且自带 NUL。
    let inner = strip_wide_prefix(raw);
    let mut d = vec![];
    for cp in crate::cpp::const_text::decode_char_units(inner) {
        d.extend_from_slice(&cp.to_le_bytes());
    }
    // null terminator (4 bytes of zero)
    d.extend_from_slice(&0u32.to_le_bytes());
    d
}

/// Parse a character constant (single or multi-character).
/// C89 6.1.3.4: multi-character constants like 'ab' have type int,
/// value is implementation-defined (GCC: big-endian concatenation).
/// 'ab' = ('a' << 8) | 'b', 'abc' = ('a' << 16) | ('b' << 8) | 'c'
fn parse_chr(raw: &str) -> i128 {
    let inner = &raw[1..raw.len() - 1];
    if inner.is_empty() {
        return 0;
    }
    // 执行字符集字节由真源给出 (与窄字符串共用同一份转义表), 这里只做 [lex.con] 的
    // 多字符常量折叠: 逐字节大端拼接, 与 GCC 一致 (实测 g++ '\101\102' == 0x4142,
    // 窄字符常量里的 UCN 按执行字符集字节折叠, '\u00e9' == 0xC3A9)。
    //
    // 已知目标相关处: 单字节高位常量 (如 '\x80') 在 x86-64 g++ 上按 signed char
    // 得 -128, 而 aarch64/riscv 的 char 无符号得 128。dcc 尚未建模 char 符号性,
    // 这里取**无符号**一侧 (已知的 char-signedness 缺口)。
    let bytes = crate::cpp::const_text::decode_string_escapes(inner);
    let mut result: i128 = 0;
    for &b in &bytes {
        result = (result << 8) | i128::from(b);
    }
    result
}
