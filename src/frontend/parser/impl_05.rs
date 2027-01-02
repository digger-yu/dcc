impl<'a> Parser<'a> {
    fn resolve_base(&self, base: Option<Type>, uns: bool, long: u8, short: bool) -> Type {
        if let Some(
            ty @ (Type::Struct(_, _, _, _, _)
            | Type::Union(_, _, _, _, _)
            | Type::Enum(_, _, _)
            | Type::Atomic(_)
            | Type::Array(_, _)),
        ) = base
        {
            return ty;
        }
        match (base, uns, long, short) {
            (Some(Type::Void), ..) => Type::Void,
            (Some(Type::Bool), ..) => Type::Bool,
            // `D800`：这一枚漏了一臂 ⇒ `char8_t` 掉到底下的 `(_, false, 0, false) => Type::Int`，
            // 于是 `sizeof(char8_t)` 答 **4**，而 `src/ast.rs:1305`/`:1386` 那一格写的是 **1**（同一棵树两份答案）。
            (Some(Type::Char8), ..) => Type::Char8,
            (Some(Type::Char16), ..) => Type::Char16,
            (Some(Type::Char32), ..) => Type::Char32,
            (Some(Type::Int128), true, ..) => Type::UInt128,
            (Some(Type::Int128), false, ..) => Type::Int128,
            (Some(Type::UInt128), ..) => Type::UInt128,
            (Some(Type::Float), ..) => Type::Float,
            (Some(Type::Double), _, 0, _) => Type::Double,
            (Some(Type::Double), _, _, _) => Type::LongDouble,
            (Some(Type::LongDouble), ..) => Type::LongDouble, // _Decimal128 直接映射
            (Some(Type::Float128), ..) => Type::Float128,
            (Some(Type::Fract), ..) => Type::Fract,
            (Some(Type::Accum), ..) => Type::Accum,
            (Some(Type::Char), false, ..) => Type::Char,
            (Some(Type::Char), true, ..) => Type::UChar,
            (_, _, _, true) if uns => Type::UShort,
            (_, _, _, true) => Type::Short,
            (_, true, 0, _) => Type::UInt,
            (_, true, 1, _) => Type::ULong,
            (_, true, _, _) => Type::ULongLong,
            (_, false, 0, false) => Type::Int,
            (_, false, 1, _) => Type::Long,
            (_, false, _, _) => Type::LongLong,
            // 仅有修饰符无基类型时, 默认基类型为 int (C 标准隐式 int 规则)
            _ => Type::Int,
        }
    }

    /// `__seg_*` 段寄存器地址空间限定符的字面量集合。
    /// gcc 只接受 `fs`/`gs` 两个，dcc 另外四个（cs/ds/es/ss）也解析但不生段前缀，
    /// 因为现存语料里出现过它们。
    fn seg_qualifier_text(text: &str) -> bool {
        matches!(
            text,
            "__seg_fs" | "__seg_gs" | "__seg_cs" | "__seg_ds" | "__seg_es" | "__seg_ss"
        )
    }

    /// `(` 后紧跟 `__attribute__` 或段限定符 `__seg_*`: 括号化的函数指针
    /// 声明符把属性写在 `*` **前面**（`(__attribute__((ms_abi)) *fp)`）。
    ///
    /// 各条声明符路径都必须在「基类型的 `*` 已吃完」的位置判它: 基类型本身
    /// 带指针时（`efi_char16_t *(__efiapi *cb)(...)`）若检查发生在
    /// `parse_ptr_suffix` 之前, cur 还停在基类型的 `*` 上, 永远看不到这个 `(`,
    /// 于是 `__attribute__` 被当成声明符名字（efistub.h:184/216 共 35 条
    /// E0001/E0003）。
    fn paren_decl_attr_ahead(&self) -> bool {
        self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && (self.peek.text == "__attribute__" || Self::seg_qualifier_text(&self.peek.text))
    }

    /// 当前 token 是 `__seg_*` 时：记录到 `spec_addr_space` 并消费它，返回是否消费。
    ///
    /// 这是段限定符的**唯一**入口：声明说明符循环（基类型之前与之后两个）、
    /// `skip_ptr_qualifiers`（基类型与 `*` 之间、`*` 与名字之间）全部走它。以前只有
    /// 第一个循环有这条 arm，于是 `int __seg_gs *p`（限定符在基类型之后）被下面那个
    /// 「吞掉 `__` 开头的内核属性宏」的循环静默吃掉 —— 实测只有 `__seg_gs int *p` 能
    /// 活到 codegen，两者语义相同但只有一个发 `%gs:`，那是比不发更危险的 silently-wrong。
    fn try_consume_seg_qualifier(&mut self) -> bool {
        if self.cur.kind != TokKind::Ident || !Self::seg_qualifier_text(&self.cur.text) {
            return false;
        }
        if matches!(self.spec_addr_space, AddrSpace::None) {
            self.spec_addr_space = AddrSpace::from_ident(&self.cur.text);
        }
        self.advance();
        true
    }

    fn skip_ptr_qualifiers(&mut self) {
        while matches!(
            self.cur.kind,
            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwAtomic | TokKind::KwRestrict
        ) || (self.cur.kind == TokKind::Ident
            && matches!(
                self.cur.text.as_str(),
                "__restrict__"
                    | "__restrict"
                    | "__const__"
                    | "__const"
                    | "__volatile__"
                    | "__volatile"
                    | "__attribute__"
                    | "_ms_restrict"
                    | "_restrict"
            )
            || Self::seg_qualifier_text(&self.cur.text))
        {
            // 段地址空间限定符走唯一入口（记录到 spec_addr_space 并消费），不在
            // const/volatile/restrict 那一族里重复处理。
            let seg_text = self.cur.text;
            if Self::seg_qualifier_text(&seg_text) {
                self.try_consume_seg_qualifier();
                continue;
            }
            if self.cur.text == "__attribute__" {
                // 属性不能丢：它属于本声明符（见 `declarator_attrs` 的理由说明）。
                let seen = self.parse_attributes();
                self.declarator_attrs = Self::merge_attrs(self.declarator_attrs.clone(), seen);
            } else {
                // Capture const/volatile/atomic/restrict qualifiers
                // that appear after * in the declarator
                match self.cur.kind {
                    TokKind::KwConst => self.decl_quals |= QualifierFlags::CONST,
                    TokKind::KwVolatile => self.decl_quals |= QualifierFlags::VOLATILE,
                    TokKind::KwAtomic => self.decl_quals |= QualifierFlags::ATOMIC,
                    TokKind::KwRestrict => self.decl_quals |= QualifierFlags::RESTRICT,
                    TokKind::Ident
                        if self.cur.text == "__const__" || self.cur.text == "__const" =>
                    {
                        self.decl_quals |= QualifierFlags::CONST
                    },
                    TokKind::Ident
                        if self.cur.text == "__volatile__" || self.cur.text == "__volatile" =>
                    {
                        self.decl_quals |= QualifierFlags::VOLATILE
                    },
                    TokKind::Ident
                        if self.cur.text == "__restrict__"
                            || self.cur.text == "__restrict"
                            || self.cur.text == "_ms_restrict"
                            || self.cur.text == "_restrict" =>
                    {
                        self.decl_quals |= QualifierFlags::RESTRICT
                    },
                    _ => {
                        // Address space qualifiers are consumed above via the single
                        // `try_consume_seg_qualifier` entry point, so anything landing
                        // here that is still an identifier is a genuinely unknown
                        // qualifier token.
                        if self.cur.kind == TokKind::Ident {
                            self.warn_here(
                                "W1014",
                                format!(
                                    "unknown qualifier token '{}' in pointer declarator",
                                    self.cur.text
                                ),
                                Some("expected const, volatile, atomic, or restrict"),
                            );
                        }
                    },
                }
                self.advance();
            }
        }
    }

    fn parse_ptr_suffix(&mut self, mut ty: Type) -> Type {
        let mut d903_first = true;
        loop {
            // 在 * 之前可能出现的地址空间限定符 (如 __seg_gs)
            let d702_qual_before = self.decl_quals;
            self.skip_ptr_qualifiers();
            // D702: `_Atomic` 写在 base 类型之后（`int _Atomic a : 3;`）在 AST 里没归宿 ⇒
            // 旗在这里补写。分界按**位置**划、不按拼写次序猜（三形实测各钉一格）：
            //   · `int _Atomic a : 3;` 与 `_Atomic int a : 3;` 同问同句（gcc 的
            //     `declspecs_add_qual` 对两种次序都写 `TYPE_QUAL_ATOMIC`）⇒ 这一枚要写旗；
            //   · `int _Atomic *p : 3;` 那一枚属于**所指**、不属于字段自己 ⇒ gcc 只交
            //     `bit-field ‘p’ has invalid type`，这里**不许**写旗（写了就是替 gcc 多交一句）；
            //   · `int * _Atomic p : 3;` 那一枚属于指针自己、gcc 两句都交，但本站的 `Type::Ptr`
            //     没有「原子指针」那一格 ⇒ 归界外 `D708`，本站不答。
            if self.cur.kind != TokKind::Star
                && !d702_qual_before.is_atomic()
                && self.decl_quals.is_atomic()
            {
                self.atomic_spec_written = true;
            }
            if self.cur.kind != TokKind::Star {
                break;
            }
            self.advance();
            self.skip_ptr_qualifiers();
            // 🔴 `D903` 装配位（一枚）：说明符那一串的 `const`/`volatile` 写在**第一枚 `*` 之前**
            // 就属于所指那一层（`const char *p` ⇒ `p` 不是 const、`*p` 是），GCC 的
            // `grokdeclarator` 把它落到 pointer 的 `TREE_TYPE` 上；因此这里把 `spec_quals`
            // 折进第一层 `QualType.quals` 并**从说明符账里挪走**（不挪就会被 🟡 `D919` 的
            // 返回账与 🟢 `D899` 的对象账当成声明符自己的顶层 qual ⇒ 过拒）。
            // 只有第一层吃这枚 qual：`const char **p` 的第二层 `*` 自己不带 qual。
            let d903_inner = if d903_first {
                d903_first = false;
                let q = self.spec_quals;
                if !q.is_empty() {
                    self.spec_quals = QualifierFlags::NONE;
                }
                q
            } else {
                QualifierFlags::NONE
            };
            // 将 __seg_gs/__seg_fs 地址空间传播到指针类型的 QualType.
            // 例如 `int __seg_gs *p` 或 cast `(__seg_gs int *)` 中,
            // spec_addr_space 在类型说明符循环中被设置, 此处捕获并
            // 写入指针的 QualType.addr_space, 使代码生成阶段能在
            // 解引用时发射正确的段前缀 (%gs:/%fs:).
            if matches!(self.spec_addr_space, AddrSpace::GS | AddrSpace::FS) {
                let addr_space = self.spec_addr_space;
                self.spec_addr_space = AddrSpace::None;
                let mut qt = QualType::with_addr_space(ty, addr_space);
                qt.quals = d903_inner;
                ty = Type::Ptr(TyBox::new(qt));
            } else {
                ty = Type::Ptr(TyBox::new(QualType::with_quals(ty, d903_inner)));
            }
            // 若后面还有下一层 *, 刚收集的限定符属于当前这个中间指针,
            // 不应传染到外层变量. 清空 decl_quals, 让下一层 * 的限定符从干净状态累加.
            if self.cur.kind == TokKind::Star {
                self.decl_quals = QualifierFlags::NONE;
            }
            // 否则 (没有下一层 *): decl_quals 保留为最外层变量自身的限定符,
            // 由调用方 (var_quals 注册点) 读取.
        }
        ty
    }

    /// 类似 parse_ptr_suffix, 但在创建指针时将限定符应用到内部类型.
    /// 用于处理 `T const *p` 中 const 属于 pointed-to 类型的情况.
    ///
    /// 与 parse_ptr_suffix 一致: 若当前 * 之后还有下一层 *, 刚收集到的
    /// 限定符属于当前这个中间指针, 必须清空 decl_quals, 避免跨层传染到
    /// 最外层变量本身的 var_quals. 若没有下一层 *, decl_quals 保留为
    /// 最外层变量自身的限定符, 由调用方读取.
    fn parse_ptr_suffix_with_quals(&mut self, mut ty: Type, inner_quals: QualifierFlags) -> Type {
        let mut first = true;
        // 上一颗 `*` 之后写下的限定符修饰的是「刚建好的那个指针类型」本身，
        // 也就是下一颗 `*` 的 pointee。必须挂到下一层 QualType 的 quals 上；
        // 旧实现只把它存进 decl_quals（变量自身限定符），遇到下一颗 `*`
        // 就清空丢弃。后果：`const struct attribute *const *` 与
        // `const struct attribute **` 被当成同一个类型 —— 实测
        // include/linux/sysfs.h:290 的 ATTRIBUTE_GROUPS 里 _Generic 选不中
        // 任何分支（drivers/edac/edac_pci_sysfs.c:143、
        // drivers/platform/x86/bitland-mifs-wmi.c:597）。
        let mut trailing_quals = QualifierFlags::NONE;
        loop {
            if self.cur.kind != TokKind::Star {
                break;
            }
            self.advance();
            // 将内部限定符应用到第一次指针创建时的内部类型
            //
            // 地址空间限定符 (`__seg_gs` / `__seg_fs`) 与 const 同侧：它属于 **pointee**，
            // 所以必须在这第一条 `*` 上落进 QualType（`T __seg_gs *p` 的段前缀由解引用
            // 那一侧读出来）。旧代码把它硬写成 `AddrSpace::None`，于是「基类型后、`*` 前」
            // 这个 gcc 认可的位置上的段限定符全部被静默丢掉 —— 实测只有 decl-specifier
            // 位置（`__seg_gs T *f(void)`）能活到 codegen。
            let addr_space = if first { self.spec_addr_space } else { AddrSpace::None };
            // 本轮是不是第一条 `*`：必须在下面把 `first` 清掉**之前**抓住，
            // 否则限定符那条判据会读到一个已经被推进的 false。
            let first_star = first;
            if first {
                self.spec_addr_space = AddrSpace::None;
                first = false;
            }
            let inner = QualType {
                base: ty.clone(),
                // 内部限定符属于**第一条** `*` 的算子对象；中间层的限定符
                // 来自上一颗 `*` 之后写下的 trailing_quals。逐层都加就
                // 把 `const char **` 做成了 `const char *const *`。
                quals: if first_star { inner_quals } else { trailing_quals },
                addr_space,
            };
            ty = Type::Ptr(TyBox::new(inner));
            // 本条 * 之后的限定符：先清空，skip_ptr_qualifiers 才只装本条
            // 量（它是累加语义）。
            self.decl_quals = QualifierFlags::NONE;
            self.skip_ptr_qualifiers();
            trailing_quals = self.decl_quals;
            self.decl_quals = QualifierFlags::NONE;
            if self.cur.kind != TokKind::Star {
                // 没有下一层 *: 末尾限定符是最外层变量自身的, 交回调用方.
                self.decl_quals = trailing_quals;
                trailing_quals = QualifierFlags::NONE;
            }
        }
        ty
    }

    /// 解析 __attribute__((vector_size(N))) 等属性, 返回可能包装为 Vector 的类型
    /// 仅在确认是 vector_size/vector_size 属性时才消费 token,
    /// 其他 __attribute__ 保留给后续解析 (如 __attribute__((used))).
    fn try_parse_vector_attr(&mut self, ty: Type) -> Type {
        if self.cur.kind != TokKind::Ident || self.cur.text != "__attribute__" {
            return ty;
        }
        // 保存状态: 仅在确认是 vector_size 时才消费
        let saved_cur = self.cur.clone();
        let saved_peek = self.peek.clone();
        let saved_pos = self.lex.pos;
        let saved_line = self.lex.line;
        let saved_col = self.lex.col;
        self.advance(); // __attribute__
        if self.cur.kind != TokKind::LParen {
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        self.advance(); // (
        if self.cur.kind != TokKind::LParen {
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        self.advance(); // (
                        // 解析 vector_size(N) (含 __vector_size__ 别名)
        if self.cur.kind == TokKind::Ident
            && (self.cur.text == "vector_size" || self.cur.text == "__vector_size__")
        {
            self.advance(); // vector_size
            if self.cur.kind == TokKind::LParen {
                self.advance(); // (
                let size = if let Some(e) = self.parse_expr_bp(2) {
                    if let Ok(v) = crate::const_eval::eval(&e) {
                        v as usize
                    } else {
                        16
                    }
                } else {
                    16
                };
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                } // )
                let elem_size = ty.size().max(1);
                let count = size / elem_size;
                // 消耗 ))
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                return Type::Vector(TyBox::new(ty.into()), count);
            }
        }
        // 非 vector_size 属性: 恢复状态, 保留给后续解析
        self.cur = saved_cur;
        self.peek = saved_peek;
        self.lex.pos = saved_pos;
        self.lex.line = saved_line;
        self.lex.col = saved_col;
        ty
    }

    /// 在声明符类型的**最内层返回位置**把 `spec` 换成 `new_ret`。
    ///
    /// 用在 `void (*(*f)(A))(B)` 这一形：C 的声明符语义是「后缀先作用于基类型」，
    /// 外层 `(B)` 与同层 `*` 构成的是**返回类型** Ptr(Func(B→spec))，而不是最外层
    /// 的形参表。递归解析内层 `(*f)(A)` 时已把 A 接好，这里只需把深处那枚 spec
    /// 换掉。找不到 spec（古怪嵌套）返回 false，调用方退回旧构造。
    fn d1005_swap_decl_ret(ty: &mut Type, spec: &Type, new_ret: &Type) -> bool {
        if *ty == *spec {
            *ty = new_ret.clone();
            return true;
        }
        match ty {
            Type::Func(ret, _) => Self::d1005_swap_decl_ret(&mut ret.base, spec, new_ret),
            Type::Ptr(inner) => Self::d1005_swap_decl_ret(&mut inner.base, spec, new_ret),
            Type::Array(elem, _) => Self::d1005_swap_decl_ret(&mut elem.base, spec, new_ret),
            _ => false,
        }
    }

    fn parse_field_declarator(&mut self, spec: Type) -> (Type, String) {
        // 声明符整体被额外括号包裹 (C11 6.7.6 允许任意层 `( declarator )`):
        //   void ((*build_x_init)(struct a *, struct b *));
        // 内核现场: mlx5 dr_ste.h:112 的 DR_STE_CTX_BUILDER 宏展开成
        // `void ((*build_<field>_init)(...));` 作为 struct mlx5dr_ste_ctx
        // 成员。此前这里只认 `( *`（peek 为 `*`）, 遇到 `( (` 两个分支都不
        // 命中, 名字为空、外层括号留给下一个成员, 于是 parse_fields 在 `(`
        // 处再次进入 parse_decl_specifiers 报 E0003。
        // 递归进内层后 `(*name)(params)` 由下面的函数指针分支正确处理
        // （Ptr(Func(ret, params))），回头吃掉外层右括号即可。
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
            let sv = self.save_parse_state();
            self.advance(); // 外层 (
            let (ity, inm) = self.parse_field_declarator(spec.clone());
            if !inm.is_empty() && self.cur.kind == TokKind::RParen {
                self.advance(); // 外层 )
                return (ity, inm);
            }
            // 内层不是完整的命名声明符（如 `(*(*f)(void))(void)` 这类
            // 外层还带后缀的形态）、或括号未闭合: 回滚走原有各分支。
            self.restore_parse_state(&sv);
        }
        // 函数指针字段: type (*name)(params) / type (*name[N])(params)
        // 也处理: type (__attribute__((...)) *name)(params)
        let mut is_func_ptr = false;
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            self.advance(); // (
            self.advance(); // *
            is_func_ptr = true;
        } else if self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && self.peek.text == "__attribute__"
        {
            self.advance(); // (
            self.skip_attributes();
            if self.cur.kind == TokKind::Star {
                self.advance(); // *
                is_func_ptr = true;
            }
        }
        if is_func_ptr {
            // 跳过可能的 const/volatile/restrict 限定符与段寄存器限定符
            // (__seg_fs/__seg_gs 等): 与 parse_ptr_suffix / parse_func_ptr_inner
            // 同步, 避免函数指针字段声明符报 E0001.
            self.skip_ptr_qualifiers();
            // 收集括号内的多级指针: (**name), (***name) 等
            // 第一颗 * 已在上方 is_func_ptr 分支消费, 这里继续收集后续 *
            let mut ptr_depth: usize = 1;
            while self.cur.kind == TokKind::Star {
                self.advance();
                self.skip_ptr_qualifiers();
                ptr_depth += 1;
            }
            // 嵌套函数指针字段: void (*(*xDlSym)(params))(void)
            // 即括号内是 (* 后跟另一个 (*name)(params) 形式的声明符,
            // 而非直接是标识符名字。
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                // 递归处理内层 (*name)(params): 把它当作一个独立的函数指针字段
                // 声明符来解析, 返回其类型 (应为 Ptr(Func(...))) 与名字。
                let (inner_ty, inner_nm) = self.parse_field_declarator(spec.clone());
                // 内层解析完之后, 关闭外层 (*name) 的右括号由调用方继续;
                // 但因为我们已经消费了内层的 `(`, 需要额外消费外层关闭 `)`
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                // 用名字的返回值
                let nm = inner_nm;
                // 解析外层函数参数列表: 形如 )(void) 中的 (void)
                let ty = if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params().unwrap_or_default();
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    // 内层返回类型就是 inner_ty (Ptr(Func(...)) 即函数指针)
                    //
                    // 但**外层后缀 (B) 落在递归结果最内层的返回类型上**，不是最外层的
                    // 形参表：`void (*(*f)(A))(B)` 里 f 是
                    //   Ptr(Func(params=A, ret=Ptr(Func(params=B, ret=void))))
                    // 递归已经把 (A) 接到 spec 上（inner_ty = Ptr(Func(ret=spec, params=A))），
                    // 所以这里把 inner_ty 深处那枚 spec 换成 Ptr^ptr_depth(Func(spec, B))。
                    // 旧写法 `Func(inner_ty, B)` + 外层再包 ptr_depth 颗 `*` 把两级签名
                    // 对调成了 Ptr(Func(params=B, ret=Ptr(Func(params=A, ret=void))))，
                    // 于是 `pVfs->xDlSym(p,h,s)` 的结果被算成被调者自身类型
                    // （sqlite3.c:27932 的 E1207 误报根因）。
                    let mut new_ret = Type::Func(
                        TyBox::new(spec.clone().into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    // 🔴 `D1027`：这一臂的返回值位是函数指针，`()` 归途旗记到本枚。
                    self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                    for _ in 0..ptr_depth {
                        new_ret = Type::Ptr(TyBox::new(new_ret.into()));
                    }
                    let mut patched = inner_ty.clone();
                    if Self::d1005_swap_decl_ret(&mut patched, &spec, &new_ret) {
                        patched
                    } else {
                        // 结构不认识（如多层嵌套后 spec 不在返回位置）⇒ 保持旧构造，
                        // 宁可维持既有行为也不吞掉类型。
                        self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                        let func_ty = Type::Func(
                            TyBox::new(inner_ty.clone().into()),
                            params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        let mut wrapped: Type = func_ty;
                        for _ in 0..ptr_depth {
                            wrapped = Type::Ptr(TyBox::new(wrapped.into()));
                        }
                        wrapped
                    }
                } else {
                    let mut wrapped: Type = inner_ty;
                    for _ in 1..ptr_depth {
                        wrapped = Type::Ptr(TyBox::new(wrapped.into()));
                    }
                    wrapped
                };
                return (ty, nm.to_string());
            }
            // 括号包住的名字带数组后缀: (*(name[N]))[M]
            // 内核现场: spca508.c:1339 `static const u16 (*(init_data_tb[]))[2]`。
            // 名字数组是声明符最外层，维度留到 ty 建好后包；
            // 旧代码对 `(` name 直接按参数表处理，E0003/E0001 连发。
            let mut name_array_dims: Vec<ArraySize> = Vec::new();
            let nm = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                self.advance(); // (
                let n = self.cur.text;
                self.advance();
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr().unwrap_or(Expr::Int {
                            v: 0,
                            span: Span::point("", 0, 0),
                            ty: Type::Int,
                        });
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    let _ = self.expect(TokKind::RBracket, "']'");
                    name_array_dims.push(arr_size);
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                n
            } else if self.cur.kind == TokKind::Ident {
                let n = self.cur.text;
                // D709：括号声明符里的那一枚名字（`struct S (*f)[2]` / `void (*fns[32])(void)`）
                // 也是本枚声明符的名字 —— 这一支以前不登记落点，成员位那两句就只好退回整条例起点。
                self.field_name_span = Some(self.cur.span.clone());
                self.advance();
                n
            } else {
                String::new().into()
            };
            // 可选数组维: (*fns[32])
            let mut array_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                self.advance();
                let d1009_star = self.d1009_star_dim(&d1009_lb); // 🔴 `D1009` 读者
                let arr_size = if d1009_star {
                    ArraySize::Const(0)
                } else if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr().unwrap_or(Expr::Int {
                        v: 0,
                        span: Span::point("", 0, 0),
                        ty: Type::Int,
                    });
                    self.fold_array_dim(e)
                } else {
                    self.d861_written_unsized_size()
                };
                let _ = self.expect(TokKind::RBracket, "']'");
                array_sizes.push(arr_size);
            }
            if self.cur.kind == TokKind::RParen {
                self.advance();
            }
            // 处理 `(*name)[N]` 形式: 指向数组的指针
            // 例如: pmd_t (*early_pgts)[512] = ...;
            let mut outer_array_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                self.advance();
                let d1009_star = self.d1009_star_dim(&d1009_lb); // 🔴 `D1009` 读者
                let arr_size = if d1009_star {
                    ArraySize::Const(0)
                } else if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr().unwrap_or(Expr::Int {
                        v: 0,
                        span: Span::point("", 0, 0),
                        ty: Type::Int,
                    });
                    self.fold_array_dim(e)
                } else {
                    self.d861_written_unsized_size()
                };
                let _ = self.expect(TokKind::RBracket, "']'");
                outer_array_sizes.push(arr_size);
            }
            let mut ty = if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params().unwrap_or_default();
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                // 🔴 `D1027`：`()` 归途旗记到本枚（抽象声明符 `T(*)()`）。
                self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                let func_ty = Type::Func(
                    TyBox::new(spec.into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                // 按 ptr_depth 包裹指针: (**name)(params) -> Ptr(Ptr(Func(...)))
                let mut ty: Type = func_ty;
                for _ in 0..ptr_depth {
                    ty = Type::Ptr(TyBox::new(ty.into()));
                }
                let d869_flags = self.d869_take_dim_flags(array_sizes.len());
                self.d869_note_unsized_element(&ty, &array_sizes, &d869_flags, true);
                for sz in array_sizes.into_iter().rev() {
                    ty = Type::Array(TyBox::new(ty.into()), sz);
                }
                ty
            } else {
                // 处理 `(*name)[N]` 形式: 指向数组的指针
                // 类型构造: Ptr(Array(spec, N)) 而非 Array(Ptr(spec), N)
                if !outer_array_sizes.is_empty() {
                    // 先构造内层数组类型: Array(spec, N1, N2, ...)
                    let mut inner_ty = spec;
                    let d869_flags = self.d869_take_dim_flags(outer_array_sizes.len());
                    self.d869_note_unsized_element(
                        &inner_ty,
                        &outer_array_sizes,
                        &d869_flags,
                        true,
                    );
                    for sz in outer_array_sizes.into_iter().rev() {
                        inner_ty = Type::Array(TyBox::new(inner_ty.into()), sz);
                    }
                    // 然后构造指针类型: Ptr(inner_array)
                    let mut ty = Type::Ptr(TyBox::new(inner_ty.into()));
                    // 最后处理 (*name[N]) 形式的内层数组
                    let d869_flags = self.d869_take_dim_flags(array_sizes.len());
                    self.d869_note_unsized_element(&ty, &array_sizes, &d869_flags, true);
                    for sz in array_sizes.into_iter().rev() {
                        ty = Type::Array(TyBox::new(ty.into()), sz);
                    }
                    ty
                } else {
                    let mut ty = Type::Ptr(TyBox::new(spec.into()));
                    let d869_flags = self.d869_take_dim_flags(array_sizes.len());
                    self.d869_note_unsized_element(&ty, &array_sizes, &d869_flags, true);
                    for sz in array_sizes.into_iter().rev() {
                        ty = Type::Array(TyBox::new(ty.into()), sz);
                    }
                    ty
                }
            };
            // 名字数组是声明符最外层: (*(name[N]))[M] 的 `name[N]`
            for sz in name_array_dims.into_iter().rev() {
                ty = Type::Array(TyBox::new(ty.into()), sz);
            }
            (ty, nm.to_string())
        } else {
            let mut ty = self.parse_ptr_suffix(spec);
            // `void *(*name)(params)`：指针后再跟函数指针声明符
            // 属性/段限定符写在 `*` 前: `void *(__attribute__((...)) *name)(params)`
            // （efistub.h:202/204 的 `efi_char16_t *(__efiapi *...)(...)`）
            let mut attr_before_star = false;
            if self.paren_decl_attr_ahead() {
                let sv = self.save_parse_state();
                self.advance(); // (
                self.skip_attributes();
                self.skip_ptr_qualifiers();
                if self.cur.kind == TokKind::Star {
                    attr_before_star = true;
                } else {
                    self.restore_parse_state(&sv);
                }
            }
            if attr_before_star
                || (self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star)
            {
                if !attr_before_star {
                    self.advance(); // (
                }
                self.advance(); // *
                                // 跳过可能的 const/volatile/restrict 限定符与段寄存器限定符
                                // (__seg_fs/__seg_gs 等): 与 parse_ptr_suffix / parse_func_ptr_inner
                                // 同步, 避免函数指针字段声明符报 E0001.
                self.skip_ptr_qualifiers();
                // 嵌套函数指针: void *(*(*f)(inner_params))(outer_params)
                // 在第一个 (* 之后又遇到 ( 和 *, 即内层 (*f)(...) 声明符.
                if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                    // 递归解析内层 (*f)(inner_params), 返回内层函数指针类型和名字
                    let (inner_ty, nm) = self.parse_field_declarator(ty.clone());
                    // 消费内层声明符后的外层右括号 )
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    // 解析外层函数参数列表 (outer_params)
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let params = self.parse_params().unwrap_or_default();
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                        // 外层函数返回值就是内层函数指针 (inner_ty)
                        // 🔴 `D1027`：`()` 归途旗记到本枚。
                        self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                        let func_ty = Type::Func(
                            TyBox::new(inner_ty.into()),
                            params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        ty = Type::Ptr(TyBox::new(func_ty.into()));
                    } else {
                        ty = Type::Ptr(TyBox::new(inner_ty.into()));
                    }
                    return (ty, nm.to_string());
                }
                let nm = if self.cur.kind == TokKind::Ident {
                    let n = self.cur.text;
                    self.field_name_span = Some(self.cur.span.clone());
                    self.advance();
                    n
                } else {
                    String::new().into()
                };
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params().unwrap_or_default();
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    // 🔴 `D1027`：`()` 归途旗记到本枚。
                    self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                    let func_ty = Type::Func(
                        TyBox::new(ty.into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    ty = Type::Ptr(TyBox::new(func_ty.into()));
                } else {
                    ty = Type::Ptr(TyBox::new(ty.into()));
                }
                return (ty, nm.to_string());
            }
            // 括号化声明符 (非函数指针): `T *(a[4]);` / `void *(v[2]);`。
            // 括号里是名字+数组维, 括号外的指针绑定元素类型 ⇒ Array(Ptr(T), 4)。
            // 以前这里名字为空、括号被当成下一个成员的类型起始 ⇒ E0003。
            // 真树现场: drivers/video/fbdev/matrox/matroxfb_base.h:386
            //   `struct matroxfb_driver* (drivers[MATROXFB_MAX_FB_DRIVERS]);`
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                self.advance(); // (
                let nm = if self.cur.kind == TokKind::Ident {
                    let n = self.cur.text;
                    self.advance();
                    n
                } else {
                    String::new().into()
                };
                let mut inner_dims = Vec::new();
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr().unwrap_or(Expr::Int {
                            v: 0,
                            span: Span::point("", 0, 0),
                            ty: Type::Int,
                        });
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    let _ = self.expect(TokKind::RBracket, "']'");
                    inner_dims.push(arr_size);
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                for sz in inner_dims.into_iter().rev() {
                    ty = Type::Array(TyBox::new(ty.into()), sz);
                }
                // 括号后的尾随维 (`T (a[4])[5]` 这类极少见形态): 叠在外层。
                let mut outer_dims = Vec::new();
                while self.cur.kind == TokKind::LBracket {
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr().unwrap_or(Expr::Int {
                            v: 0,
                            span: Span::point("", 0, 0),
                            ty: Type::Int,
                        });
                        if let Ok(v) = crate::const_eval::eval(&e) {
                            ArraySize::Const(v.max(0) as usize)
                        } else {
                            match &e {
                                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                _ => ArraySize::Var(Box::new(e)),
                            }
                        }
                    } else {
                        ArraySize::Const(0)
                    };
                    let _ = self.expect(TokKind::RBracket, "']'");
                    outer_dims.push(arr_size);
                }
                for sz in outer_dims.into_iter().rev() {
                    ty = Type::Array(TyBox::new(ty.into()), sz);
                }
                return (ty, nm.to_string());
            }
            self.skip_attributes();
            // 匿名 struct/union 字段后直接接另一个字段的场景：
            //   union { struct {...} ATTRS; struct {...} ATTRS NAME; }  NAME_or_next_field;
            // 如果 spec 是 struct/union 且当前 ident 看起来是类型说明符 (typedef
            // 或关键字), 则它其实是下一个字段的类型，匿名 struct/union 名字为空。
            // 这样可避免下个字段的类型名被当作当前匿名 struct/union 的字段名
            // (内核 struct_group(..., MEMBERS...) 展开丢失尾 `;` 后常出
            // 现这种状态)。
            // 深层嵌套 (3+ 层) 场景: 匿名 struct/union 内嵌匿名 struct/union,
            // 后续字段可能以 __attribute__ 开头 (GCC/内核宏常见模式).
            // __attribute__ 是 Ident 但不是字段名, 必须排除.
            // 匿名 struct/union 之后紧跟的标识符若是类型说明符，那是下一个字段的类型，
            // 不是本匿名聚合的字段名（内核 `struct_group` 展开后常见）。
            let anon_aggregate = match &ty {
                Type::Struct(tag, _, _, _, _) | Type::Union(tag, _, _, _, _) => tag.is_empty(),
                _ => false,
            };
            let mut decl_name_sp: Option<Span> = None;
            let nm = if self.cur.kind == TokKind::Ident
                && !self.d806_c23_reserved_name()
                && self.cur.text != "__attribute__"
                && !(anon_aggregate
                    && Self::is_type_specifier_ident(
                        &self.cur.text,
                        &self.typedefs,
                        self.opts.is_c23,
                    )) {
                let n = self.cur.text;
                decl_name_sp = Some(self.cur.span.clone());
                self.field_name_span = Some(self.cur.span.clone());
                self.advance();
                n
            } else {
                String::new().into()
            };
            // D694：字段被声明成**函数**（`struct T { void f (void); };`）。C11 6.7.2.1/6 不许，
            // 而 gcc 在 `grokfield`（[`gcc/c/c-decl.cc:8085`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L8085)）
            // 问的是「声明符折完剩一层 `FUNCTION_TYPE`」⇒ 交 `field ‘f’ declared as a function`
            // 并把类型换成**指向函数的指针**继续建字段（`c_build_pointer_type`）。
            // **本站在这里只记账、不交句**：gcc 的那一位读者排在 `check_bitfield_type_and_width`
            // **之后**（同文件 7829 那次调用）⇒ `int f(void) : 3;` 那一形 gcc 只交
            // `bit-field ‘f’ has invalid type`（类型族那一问先把函数类型换成了 `unsigned int`），
            // 在本站的声明符圈交句就会多交一句（实测 `b/c1.sh` 的 B1/B2/B3）。句子住在
            // `parse_fields` 里那一格，条件 = 「本枚声明符没有冒号」。
            if !nm.is_empty() && self.cur.kind == TokKind::LParen {
                let name_sp = decl_name_sp.clone();
                self.advance();
                let params = self.parse_params().unwrap_or_default();
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                if let Some(sp) = name_sp {
                    self.field_fn_declarator = Some((nm.to_string(), sp));
                }
                // 🔴 `D1027`：`()` 归途旗记到本枚（字段里的函数指针声明符）。
                self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                let func_ty = Type::Func(
                    TyBox::new(ty.into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                ty = Type::Ptr(TyBox::new(func_ty.into()));
            }
            (ty, nm.to_string())
        }
    }

    /// `D694` 那句的唯一住处（逐字同 `gcc -std=gnu11 -Wall -c`，引号 U+2018/U+2019）。
    fn field_as_function_msg(name: &str) -> String {
        format!("field ‘{}’ declared as a function", name)
    }

    /// `D710` 那句的唯一住处（gcc 对字段与普通变量用**同一句**：`variable or field %qE declared void`）。
    fn declared_void_msg(name: &str) -> String {
        format!("variable or field ‘{}’ declared void", name)
    }

    /// `D712` 那两句之一 —— 豁免那一臂（文件作用域、不带 `static`/`register`）在 gcc 那里
    /// 不是「不收」，而是换一问：[`gcc/c/c-decl.cc:5971`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L5971)
    /// 的 `storage size of %q+D isn%'t known`。那一格排在**本枚 TU 末尾**，且「已经有别的错」
    /// 就整格不问（实测 `b/c1.sh` 的 M1..M5 五形）⇒ 本站把它攒成一本账，`program` 末尾才交。
    fn storage_size_unknown_msg(name: &str) -> String {
        format!("storage size of ‘{}’ isn’t known", name)
    }

    /// `D712` 那两句之二（[`gcc/c/c-decl.cc:5667`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L5667)
    /// 的 `variable %qD has initializer but incomplete type`）：带初值那一枚**不等**、当场就问，
    /// 而且落点换成**声明起点**（实测 `void vi = 0;` ⇒ `1:1`，与上一句的「名字位」不同）。
    fn init_incomplete_msg(name: &str) -> String {
        format!("variable ‘{}’ has initializer but incomplete type", name)
    }

    /// 🔴 `D939` 那句的唯一住处（[`gcc/c/c-decl.cc:5636`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L5636)
    /// 的 `typedef %qD is initialized (use %<__typeof__%> instead)`）：说明符串里写过 `typedef`
    /// 而这一枚声明符**带了初值**。落点与 🟢 `D712` 的「有初值」那一句同一味药 —— 读**说明符串起点**
    /// （实测 `int typedef x = 1;` ⇒ `1:1`、`char typedef c = 1;` ⇒ `1:1`、
    /// `int typedef x = 1, y = 2;` ⇒ 两句都在 `1:1` ⇒ 逐枚各一句、不许合）。
    fn d939_typedef_init_msg(name: &str) -> String {
        format!("typedef ‘{}’ is initialized (use ‘__typeof__’ instead)", name)
    }

    /// 🔴 `D939` 的交句座（一枚码 `E1183` 一处分配）：两位读者（漏斗那一臂 + `void` 那一臂）
    /// 共用这一座 ⇒ 措辞与落点只有一份。交完句**不**抹掉这一枚 typedef 的登记 ——
    /// 实测 `int typedef x = 1; x y;` gcc 只交本句、`x` 之后仍是类型名
    /// （`gcc/c/c-decl.cc:5637` 把 `initialized` 置回 `false`，那一枚声明照旧立成 `TYPE_DECL`）。
    fn d939_ask_typedef_init(&mut self, name: &str, fallback: &Span) {
        self.diags.push(Diagnostic::err(
            "E1183",
            Self::d939_typedef_init_msg(name),
            self.specifier_run_sp
                .clone()
                .unwrap_or_else(|| fallback.clone()),
        ));
    }

    /// 🔴 `D942` 两句之一（[`gcc/c/c-decl.cc`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc) 的
    /// `two or more data types in declaration specifiers`）：**真类型词**（`int`/`char`/`void`/`long double`…）
    /// 之后又写 `__auto_type` 时问这一句（实测 `int __auto_type x = 1;`、`char __auto_type y = 1;`、
    /// `void __auto_type v = 1;`、`unsigned int __auto_type x = 1;` 四面）。
    fn d942_two_data_types_msg() -> String {
        "two or more data types in declaration specifiers".to_string()
    }

    /// 🔴 `D942` 两句之二：那一串里**只有尺寸/符号词**时换成点名的那一句，点的名按实测是
    /// 「那一串里的那一枚尺寸词优先」（`unsigned short __auto_type` 点 `short`、`long unsigned __auto_type`
    /// 点 `long`、`long long __auto_type` 点 `long`、单写 `signed`/`unsigned` 点各自）。
    fn d942_both_words_msg(word: &str) -> String {
        format!("both ‘{}’ and ‘__auto_type’ in declaration specifiers", word)
    }

    /// 🔴 `D942` 的交句座（两句两位码、一处读者）：落点是 `__auto_type` **那一枚 token**
    /// （实测 `int __auto_type x = 1;` ⇒ `1:5`、块作用域 `void f(void){ int __auto_type x = 1; }` ⇒ `1:19`）
    /// ⇒ 与 🟢 `D718` 那三臂的「整串说明符起点」正好反向。一句一条：`E1184` 只在那一句的字面上，
    /// `E1185` 只在点名的那一句上。
    fn d942_ask_auto_type_after_type(
        &mut self,
        real_type: bool,
        unsigned: bool,
        signed: bool,
        is_long: u8,
        is_short: bool,
        sp: &Span,
    ) {
        let (code, msg) = if real_type {
            ("E1184", Self::d942_two_data_types_msg())
        } else {
            let word = if is_long > 0 {
                "long"
            } else if is_short {
                "short"
            } else if signed && !unsigned {
                "signed"
            } else if unsigned {
                "unsigned"
            } else {
                "complex"
            };
            ("E1185", Self::d942_both_words_msg(word))
        };
        self.diags.push(Diagnostic::err(code, msg, sp.clone()));
    }

    /// 🔴 `D942`（P2）：说明符串被 `typeof`/`_Atomic(type)` 那一臂**提前交还**之前，先把后面站着的 `__auto_type`
    /// 逐枚问过 —— 那一臂从前直接 `return`，圈后那一圈接不到（实测 `typeof(int) __auto_type x = 1;` ⇒ gcc 在
    /// `__auto_type` 那一枚 token 交 `two or more data types`、`rc=1` 不落产物；本站从前走到声明符位交三句语法句）。
    /// 交完句照旧**不**进推导位（与 🟢 `D718` 那三臂互不跟着问）。
    fn d942_drain_auto_type_after_eaten(
        &mut self,
        real_type: bool,
        unsigned: bool,
        signed: bool,
        is_long: u8,
        is_short: bool,
    ) {
        while self.cur.kind == TokKind::Ident && self.cur.text == "__auto_type" {
            let sp = self.cur.span.clone();
            self.d942_ask_auto_type_after_type(real_type, unsigned, signed, is_long, is_short, &sp);
            self.advance();
        }
    }

    /// `D711` 那句的唯一住处。gcc 对 struct 与 union 用**同一句**
    /// （[`gcc/c/c-decl.cc:9138`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L9138) 的
    /// `error ("duplicate member %q+D", x)`），匿名那一枚走不到这一问（`DECL_NAME` 为空那一支）。
    fn duplicate_member_msg(name: &str) -> String {
        format!("duplicate member ‘{}’", name)
    }

    /// `D711` 那一遍：照 [`gcc/c/c-decl.cc:9126`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L9126)
    /// 的 `detect_field_duplicates_hash` 抄三格 —— ①同名即撞（一本账，跨匿名内层共用），
    /// ②撞了先交句再把那一枚的**名字抹掉**（`DECL_NAME (x) = NULL_TREE`，9139 与 9218 两处），
    /// ③无名且类型是聚合体那一枚把**内层那条链并进同一本账**。
    /// 第二格是判据不是收尾：内层体自己那一遍已经抹过名，父体再并账时就不会报第二遍
    /// （实测 `b/c1.sh` 的 N5：`union { int a; int a; }; int z;` gcc 只交一句）。
    /// 这一遍**没有**「不足两枚成员就不问」那道门 —— 那一门只在最上层（gcc 的 early return，
    /// 9188 `if (!fieldlist || !DECL_CHAIN (fieldlist)) return;`；实测 N4：单枚匿名内层的
    /// 那一句来自内层体自己那一遍，外层不问第二遍）。
    fn member_names_walk(
        list: &mut [MemberNames],
        htab: &mut HashSet<String>,
        out: &mut Vec<(String, Span)>,
    ) {
        for it in list.iter_mut() {
            match it {
                MemberNames::Named(nm, sp) => {
                    if !htab.insert(nm.clone()) {
                        out.push((nm.clone(), sp.clone()));
                        *nm = String::new();
                    }
                },
                MemberNames::Anon(inner) => Self::member_names_walk(inner, htab, out),
                MemberNames::Nameless => {},
            }
        }
    }

    fn parse_fields(&mut self, in_union: bool) -> Vec<Field> {
        let mut fs = vec![];
        // D693: 本层里那一枚还悬着的柔性数组（指针落在它那一枚的声明符上）
        let mut d693_pending: Option<Span> = None;
        // D711: 本层那本名册（gcc 的 `TYPE_FIELDS` 那条链），末尾交给 `member_names_walk` 问一遍
        let mut d711_names: Vec<MemberNames> = vec![];
        while self.cur.kind != TokKind::RBrace && self.cur.kind != TokKind::Eof {
            // GCC/内核宏偶发空字段: struct { int a; ; }
            if self.cur.kind == TokKind::Semi {
                self.advance();
                continue;
            }
            // C11: _Static_assert(expr, msg) 可以作为 struct/union 成员
            // (用于内核的 compile-time 断言). 解析后丢弃, 不影响布局.
            // `D796`：两枚拼法合成一枚判据 —— C23 才有 `static_assert`，非 C23 里它是普通成员名。
            if self.d796_static_assert_ahead() {
                let _ = self.parse_static_assert();
                continue;
            }
            // D680 读者②：C 的 `specifier-qualifier-list`（成员位）一枚 storage class 都不含
            // ⇒ gcc 在那里交的是**语法错**并按原拼写点名。拒之后跳到本条的 `;` 再继续读后面的
            // 字段（实测 `struct S { static int a; int b; };` 只报一句、`b` 照旧在册）。
            // 类体那一臂归 C++ 前端（`src/cpp/parser.rs`），本站不动它 —— C++ 里 `static` 成员合法。
            // 🔴 `D958` 成员位那一问：C23 的 `specifier-qualifier-list` 里**没有** `constexpr`
            // （宿主 `AC9 struct S { constexpr int m; };` ⇒ 语法错、按原拼写点名，落点在那枚 token `1:12`）。
            // ⇒ 与 🟢 `D680` 同一问同一句式：共用 `field_specifier_list_msg` 那一座措辞、同一枚 `E0034`、
            // 同一份「拒完跳到本条 `;`/`}` 再读后面的成员」的排水（实测那一族只交第一句、后面的成员照旧在册）。
            if let Some((spelling, sp, _steps, at_head)) =
                self.scan_storage_class_in_specifier_run(StorageSpecSite::Field)
            {
                self.reject_member_specifier_word(&spelling, at_head, sp);
                continue;
            }
            // 🔴 `D975`：串中那一格（说明符已吃过、文法在等声明符）走同一枚扫描 ⇒ 同一处收口。
            // 顺序不许倒：这一臂排在 🟢 `D680` 那一圈之后 ⇒ `static constexpr` 仍点 `static`（`ZM11` 实测），
            // 而 `constexpr static` 串首就是 `constexpr` ⇒ 点 `constexpr`（`ZM10` 实测）。
            if let Some((sp, at_head)) = self.scan_member_constexpr_in_specifier_run() {
                self.reject_member_specifier_word("constexpr", at_head, sp);
                continue;
            }
            // D685: 报文那一格的落点取「这一枚成员的开头」—— 声明符此后被消费掉，
            // `self.cur` 会停在 `,`/`;`/`}` 上，拿它指就指到下一个成员去了。
            let member_sp = self.cur.span.clone();
            // D711: 本枚成员声明从零起记那本名册 —— 匿名内层的名册只属于**这一枚**声明里
            // 定义出来的那一层，上一条声明留下的不许继承（说明符圈会在下面把它写进槽里）。
            self.member_names_slot = None;
            let spec = match self.parse_decl_specifiers() {
                Some(t) => t,
                None => {
                    self.advance();
                    continue;
                },
            };
            // D691: 说明符那一串里写下的 `_Atomic` 在 AST 里没有归宿 ⇒ 在这里取走。
            // 取走即清：下一条声明不许继承它，本条的逗号声明符共用一枚（同 gcc 把
            // `type_quals` 交给这一条声明里的每一枚声明符）。
            let d691_atomic_spec = std::mem::take(&mut self.atomic_spec_written);
            // 同一声明说明符后可用逗号分隔多个声明符: *next, *prev / a, b
            loop {
                // D693: 每一枚声明符从零起记「写下过空括号」—— 同一说明符带两枚名字时
                // （实测 `int x[], y;`）只有真写了 `[]` 的那一枚算柔性。
                self.array_suffix_written_unsized = false;
                // D694: 「这一枚声明符折成函数那一层」也按声明符记账 —— 同一条例里
                // `void f (void), k (void);` 两枚各交一句（实测 `b/c1.sh` 的 F11 之后的 F6）
                self.field_fn_declarator = None;
                self.field_name_span = None;
                let decl_sp = self.cur.span.clone();
                let (mut ty, nm) = self.parse_field_declarator(spec.clone());
                // 字段名后的 vector_size 属性 (如 `double s __attribute__((vector_size(N)))`):
                // 必须在此包装成 Vector 类型, 否则会被随后的 skip_attributes_extract_aligned
                // 当作无关注释丢弃, 使联合/结构体成员退化为标量 (pr67609)。
                ty = self.try_parse_vector_attr(ty);
                // 字段级属性: 提取 aligned 值
                let (field_aligned, field_packed) = self.skip_attributes_extract_aligned();
                // C23 alignas(N) 在 parse_decl_specifiers 中已解析并
                // 存入 self.decl_attrs.alignment. 将其合并到字段对齐值,
                // 取 alignas 与 __attribute__((aligned)) 的较大值.
                let field_aligned = match (field_aligned, self.decl_attrs.alignment.take()) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                // `D767`：`_Alignas` 的索取值单独一枚，与属性并成的 `field_aligned` 不同物
                // （实测 gcc 的降位那一问只看 `_Alignas` 与天然对齐，不看声明符后的属性）。
                let d767_field_asked = self.decl_attrs.alignas_asked.take();
                ty = {
                    // 多维数组从内向外结合 (C11 6.7.6.2p4): 与变量声明
                    // 一致, 收集全部维度后反转再逐层包裹.
                    let mut arr_sizes = Vec::new();
                    while self.cur.kind == TokKind::LBracket {
                        let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                        self.advance();
                        let d1009_star = self.d1009_star_dim(&d1009_lb); // 🔴 `D1009` 读者
                        let arr_size = if d1009_star {
                            ArraySize::Const(0)
                        } else if self.cur.kind != TokKind::RBracket {
                            let e = self.parse_expr().unwrap_or(Expr::Int {
                                v: 0,
                                span: Span::point("", 0, 0),
                                ty: Type::Int,
                            });
                            self.fold_array_dim(e)
                        } else {
                            // D693: 字段声明符的数组后缀走这一圈（不经 `parse_array_suffix`）
                            // ⇒ 写下的空括号要在这里记。
                            self.array_suffix_written_unsized = true;
                            // 🔴 `D869`：同一格按**圈**再记一笔（成员位那一支同样不经 `d861_written_unsized_size`）
                            self.d869_dim_written.push(true);
                            ArraySize::Const(0)
                        };
                        let _ = self.expect(TokKind::RBracket, "']'");
                        arr_sizes.push(arr_size);
                    }
                    let mut arr_ty = ty;
                    // 🔴 `D869` 判据（成员那一臂）：逐圈旗在读类型之前取走。
                    let d869_flags = self.d869_take_dim_flags(arr_sizes.len());
                    self.d869_note_unsized_element(&arr_ty, &arr_sizes, &d869_flags, true);
                    for sz in arr_sizes.into_iter().rev() {
                        arr_ty = Type::Array(TyBox::new(arr_ty.into()), sz);
                    }
                    arr_ty
                };
                // 数组/名字后的 __attribute__((aligned(...)/packed)) 等
                // 合并之前提取的 aligned/packed 值
                let (post_aligned, post_packed) = self.skip_attributes_extract_aligned();
                let field_aligned = match post_aligned {
                    Some(a) => Some(a),
                    None => field_aligned,
                };
                let field_packed = field_packed || post_packed;
                // D706 读者：**元素**类型完整那一问。gcc 的那一句出自**声明符圈**（数组类型
                // 建成时，`gcc/c/c-typeck.c` 的 `build_array_type` 一侧），故它排在位域那三问
                // **之前**（实测 `b/c1.sh` 的 A1/A4/A6/B1/B2：元素句永远坐头一位），而且
                // **不看有没有位宽** —— `struct S b[2] : 3;` 那一族修前被 `D685` 的
                // `bw.is_none()` 整格挡掉（16 形缺问）。字段**自己**那一格仍归后面那位读者
                //（`D685` 的四本 + `D700` 的枚举那一格），这里不越界去问。
                // D709：成员位那两句的落点取**本枚声明符的名字**（`member_sp` 只是无名那一枚的
                // 保底）。gcc 的 `%<%qE%>` 打的就是这一枚声明符（实测 `b/c1.sh` 的 A1/A3/C1/C2/C3：
                // `struct S a[2], b[2];` 两句分别在 `1:31`/`1:37`），而 `member_sp` 是整条例的起点 ⇒
                // 同一说明符带两枚时两句**同码同列同文**，被发射器的 `dedup_diags` 合掉一句。
                let d709_sp = self
                    .field_name_span
                    .clone()
                    .unwrap_or_else(|| member_sp.clone());
                let d685_code = Self::incomplete_tag_code();
                if let Some(tag) = self.incomplete_array_element(&ty) {
                    self.push_incomplete_element_diag(&tag, &d709_sp);
                    self.d869_pending.take();
                } else {
                    // 🔴 `D869` 读者（成员那一臂）：实测 `struct S { int m[2][]; };` 两句同落 1:16 = `m`
                    // ⇒ 落点沿用 D709 那一枚名字位，无名时同样保底整条例起点。
                    self.d869_flush_ask(&nm, &d709_sp);
                }
                let bw = if self.cur.kind != TokKind::Colon {
                    // 没有冒号 ⇒ 这一族一句都不问。
                    None
                } else {
                    // D691 读者：位域那一枚的类型与宽度，逐条照 `gcc/c/c-decl.cc` 的
                    // `check_bitfield_type_and_width`（从 6600 起）。问在**声明符读完之后**：
                    // `int arr[2] : 3;` 的冒号写在数组后缀之后，C11 6.7.6 的文法允许那样写、
                    // 6.7.2.1/5 的判据才拒（实测 `b/c1.sh` 的 T8：gcc 交类型族那一句，
                    // 本站原先停在语法层）。
                    // 句子按 gcc 的**写下顺序**交：宽度三格 → 类型族 → 精度 → 原子；
                    // 一形撞几条交几条，问不出换哨兵值继续问（实测 `b/c2.sh` 的 O1..O6：
                    // `float a : 33;` 两句、`_Atomic int a : 33;` 两句）。
                    self.advance();
                    // 宽度必须是单个表达式，不能含逗号（同类型多个位域: a:8, b:4）；
                    // 求值走 const_eval::eval（`1 << 3`、`sizeof(int)` 等常量表达式）。
                    let mut d691_read = false;
                    let mut d691_val: Option<i128> = None;
                    if let Some(e) = self.parse_expr_bp(2) {
                        d691_read = true;
                        // gcc 的条件是 `INTEGRAL_TYPE_P (TREE_TYPE (*width))`（6609）⇒ 只认折成
                        // 整常量那一枚；`eval` 那层把浮点**截断**成整数（`src/const_eval.rs:68`），
                        // 拿它就等于替 gcc 收了 `int a : 1.5;`（实测 `b/c2.sh` 的 W2 拒）⇒ 走 eval_full。
                        d691_val = match crate::const_eval::eval_full(&e, self.opts.fenv_access) {
                            Ok(crate::const_eval::ConstValue::Int(v)) => Some(v),
                            _ => None,
                        };
                    }
                    if !d691_read {
                        // 表达式本身没读成 ⇒ 那一问归语法层（那里已交过句），这一族不补句。
                        None
                    } else {
                        let disp = Self::bitfield_name(&nm);
                        let sp = decl_sp.clone();
                        // ① 宽度那一族（匿名那一枚的 `: 0` 是 C11 的 padding，不问 ——
                        // 实测 `b/c1.sh` 的 C11 收、Z1 拒；gcc 的条件是 `integer_zerop && orig_name`）。
                        let mut w: i128 = match d691_val {
                            None => {
                                self.diags.push(Diagnostic::err(
                                    "E0040",
                                    Self::bitfield_not_const_msg(&disp),
                                    sp.clone(),
                                ));
                                1
                            },
                            Some(v) if v < 0 => {
                                self.diags.push(Diagnostic::err(
                                    "E0040",
                                    Self::bitfield_negative_width_msg(&disp),
                                    sp.clone(),
                                ));
                                1
                            },
                            Some(0) if !nm.is_empty() => {
                                self.diags.push(Diagnostic::err(
                                    "E0040",
                                    Self::bitfield_zero_width_msg(&disp),
                                    sp.clone(),
                                ));
                                1
                            },
                            Some(v) => v,
                        };
                        // ② 类型族 + ③ 精度。gcc 在无效那一格把类型换成 `unsigned int`
                        //（精度 32）再往下问 ⇒ `float a : 33;` 交两句（实测 O3）；
                        // `Undecided`（没折开的名字）两句都不交，别拿猜出来的精度问人。
                        let prec = match self.bitfield_type_face(&ty) {
                            BitfieldTypeFace::Invalid => {
                                self.diags.push(Diagnostic::err(
                                    "E0040",
                                    Self::bitfield_invalid_type_msg(&disp),
                                    sp.clone(),
                                ));
                                Some(32)
                            },
                            BitfieldTypeFace::Prec(p) => Some(p),
                            BitfieldTypeFace::Undecided => None,
                        };
                        if let Some(p) = prec {
                            if w > p as i128 {
                                self.diags.push(Diagnostic::err(
                                    "E0040",
                                    Self::bitfield_width_exceeds_msg(&disp),
                                    sp.clone(),
                                ));
                                w = p as i128;
                            }
                        }
                        // ④ 原子那一问排在前面那些之后（`gcc/c/c-decl.cc:7836` 在
                        // `check_bitfield_type_and_width` 的调用之后）；问的是 `%qE`，
                        // 匿名时整句换了（实测 `b/c2.sh` 的 M5）。
                        // `D702` 那一格：旗管的是「本条声明的类型里写过 `_Atomic`」，而 gcc 问的是
                        // 「**这一枚字段自己的类型**是不是原子的」⇒ 后面跟着 `*` 时那一位属于**所指**
                        //（实测 `_Atomic int *p : 3;` gcc 只交 `bit-field ‘p’ has invalid type`，
                        // 本站多交一句 ⇒ 修前红、修后 SAME）。写在 `*` 之后的那一形（`int * _Atomic p`）
                        // 属于指针自己、gcc 两句都交，本站的 `Type::Ptr` 没有原子那一格 ⇒ 界外 `D708`。
                        let d702_atomic_now = (d691_atomic_spec || self.atomic_spec_written)
                            && !matches!(ty, Type::Ptr(_));
                        if d702_atomic_now || matches!(ty, Type::Atomic(_)) {
                            self.diags.push(Diagnostic::err(
                                "E0040",
                                Self::bitfield_atomic_msg(&nm),
                                sp.clone(),
                            ));
                        }
                        // gcc 问完把越界/问不出的宽度换成哨兵值继续建字段 ⇒ AST 里留的是**修过**的那一枚。
                        Some(w.clamp(0, u32::MAX as i128) as u32)
                    }
                };
                let (bw_aligned, bw_packed) = self.skip_attributes_extract_aligned();
                let field_aligned = match bw_aligned {
                    Some(a) => Some(a),
                    None => field_aligned,
                };
                let field_packed = field_packed || bw_packed;
                // C11 匿名 struct/union 成员: 无字段名时作为匿名成员,
                // 贡献大小并展平字段到父结构。包括:
                //   struct { ... };     — 匿名内联定义 (标签名为空)
                //   struct tag { ... }; — 匿名引用已有标签 (标签名非空)
                // GCC/Clang 均支持两种形式。find_field() 已实现对
                // name 为空的 struct/union 字段做递归穿透查找。
                //
                // 区分:
                //   - 标签名为空 (匿名内联定义): 总是添加
                //   - 字段名非空: 普通命名字段, 添加
                //   - 标签名非空 + 字段名为空 + 类型有字段: 匿名引用已有
                //     完整类型 (如 `struct __filename_head;`), 添加
                //   - 标签名非空 + 字段名为空 + 类型无字段: 纯前向声明
                //     (如 `struct incomplete;`), 不贡献大小, 跳过
                let should_add = match &ty {
                    Type::Struct(tag, fields, _, false, _)
                    | Type::Union(tag, fields, _, false, _) => {
                        tag.is_empty() || !nm.is_empty() || !fields.is_empty()
                    },
                    _ => true, // 非 struct/union 类型总是添加
                };
                // D685 读者：字段落进类体**这一刻**问「这一枚类型完整吗」。
                // 问在 `should_add` 之内：那一格本来就挡掉的「纯前向声明那一枚成员」
                // （`struct T { struct S; };`）gcc 是**收**的（实测 `b/c2.sh` 的 B2，
                // 修前一版把报文交成了 `field ‘’…` —— 空名的过收红），问在外面就替它答了一句。
                // 必须问在这里而不是布局期：占位会被 `resolve_type_latest` 在其后回填
                // （实测 `b/c2.sh` 的 E5 —— 先使用再定义那一形 gcc 拒，而事后看的 AST 是完整的）。
                // 位域那一格**按类型族那一问的结果**放行（`D700`）：gcc 的
                // `check_bitfield_type_and_width` 在类型族那一问失败时把类型**换成 `unsigned int`**
                // 再往下走 ⇒ 后面的完整性那一问自然不再问（实测 `b/c2.sh` 的 B1/B5、`b/c3.sh` 的 W4、
                // 本站 `b/c1.sh` 的 T9/U1/T10/P1/P2：那一格 gcc 只交 `bit-field ‘b’ has invalid type`，
                // 另有其主）。而**枚举**本来就过类型族那一问（`ENUMERAL_TYPE` 是 `D691` 四族之一）
                // ⇒ gcc 在后面照交完整性那一句（实测本站 `b/c1.sh` 的 I1..I10：`rc=1` 且落产物是红线）。
                // 门不许整体放开：`incomplete_tag_type` 只认 struct/union/enum 三族，前两族
                // 正是被换掉的那一侧 —— 放开就撞回 `D685` 的既有断言（四本）。
                // D710 读者：字段是 **void** 那一问（`struct T { void f; };`）。gcc 在
                // `grokfield`（[`gcc/c/c-decl.cc:7975`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7975)）
                // 问，且那一格排在函数（8085）与完整性（8091）**之前**；限定不算豁免
                //（`union U { const void cv; };` 同句，实测 caret 在名字上）。
                // 门两格：**带位宽那一形不归这一问**（`void v : 3;` 的类型族那一问先把 void
                // 换成了 `unsigned int` ⇒ gcc 只交 `bit-field ‘v’ has invalid type`）；
                // **匿名的 `void;` 也不归**（`struct T { void; };` 两侧同 `rc=0` —— 什么都没声明）。
                // 每一枚声明符各一句（`void v, w;` 两句，实测 caret `1:17`/`1:20`）。
                if bw.is_none() && !nm.is_empty() && matches!(ty, Type::Void) {
                    self.diags.push(Diagnostic::err(
                        "E0043",
                        Self::declared_void_msg(&nm),
                        decl_sp.clone(),
                    ));
                }
                // D694 读者：函数那一问排在位域那一族**之后**、完整性那一问**之前**
                //（gcc 的 `grokfield`：7829 调 `check_bitfield_type_and_width`，8085 才问函数）。
                // 只在**没有冒号**那一形问：带位宽时类型族那一问已经把函数类型换成
                // `unsigned int` ⇒ gcc 后面拿不到 `FUNCTION_TYPE`（实测 `b/c1.sh` 的 B1/B2/B3
                // 只交位域那一句 ⇒ 本站在这里多交一句就是错）。
                if bw.is_none() {
                    if let Some((fnm, fsp)) = self.field_fn_declarator.take() {
                        self.diags.push(Diagnostic::err(
                            "E0042",
                            Self::field_as_function_msg(&fnm),
                            fsp,
                        ));
                    }
                }
                let d685_hit = if should_add && (bw.is_none() || matches!(ty, Type::Enum(..))) {
                    self.incomplete_tag_type(&ty)
                        .map(|_tag| Self::incomplete_field_msg(&nm))
                        .map(|m| (d685_code, m))
                } else {
                    None
                };
                if let Some((code, msg)) = d685_hit {
                    self.diags.push(Diagnostic::err(code, msg, d709_sp.clone()));
                }
                // D693 读者：柔性数组之后同层又出现一枚**声明了东西**的成员 ⇒ 在柔性那一枚上交一句
                //（实测 gcc 的指针落在柔性那一枚的声明符上，不是后面那枚字段；`int a[]; int b[];`
                // 只交一句、`int a[]; int y; int b[]; int z;` 交两句 ⇒ 交完就撤账）。
                // 一枚 union 不问（同层字段全在 0，实测 `b/c1.sh` 的 B3/B4 两侧同收）；
                // 光 tag 那一枚成员不声明东西 ⇒ 不算后面的字段（实测 B7，那一枚 gcc 只交 warning）。
                let d693_flex = !in_union && self.flexible_array_field(&ty);
                if should_add {
                    if let Some(fsp) = d693_pending.take() {
                        self.diags.push(Diagnostic::err(
                            "E0039",
                            Self::flexible_not_at_end_msg(),
                            fsp,
                        ));
                    }
                }
                // D711 记账：这一枚成员在 gcc 的 fieldlist 里是**哪一种**（名册与 `fs` 同步）。
                // 「无名 + 有 tag」那一形（`struct S { struct Q { int a; }; };`、`struct S { struct Q; };`）
                // 在 C 里什么也没声明 ⇒ gcc 不把它放进 fieldlist（实测它在那里只交一句
                // `declaration does not declare anything`）⇒ 连名额都不占（实测 `b/c1.sh` 的 N6/N7：
                // 占了就会替 gcc 多交一句）。
                if should_add {
                    let d711_ent = match &ty {
                        _ if !nm.is_empty() => Some(MemberNames::Named(
                            nm.clone(),
                            self.field_name_span
                                .clone()
                                .unwrap_or_else(|| decl_sp.clone()),
                        )),
                        Type::Struct(tg, _, _, _, _) | Type::Union(tg, _, _, _, _)
                            if tg.is_empty() =>
                        {
                            Some(MemberNames::Anon(
                                self.member_names_slot.take().unwrap_or_default(),
                            ))
                        },
                        Type::Struct(..) | Type::Union(..) => None,
                        _ => Some(MemberNames::Nameless),
                    };
                    if let Some(e) = d711_ent {
                        d711_names.push(e);
                    }
                }
                // `D755` 读者：成员位那一枚变长边界（名字与它的 span 此刻都在手上）。
                let d755_sp = self
                    .field_name_span
                    .clone()
                    .unwrap_or_else(|| decl_sp.clone());
                self.d755_check_member_vla(&nm, &d755_sp, &ty);
                // `D767` 读者（成员位）：同一问在成员名那一枚 token 上（实测
                // `struct S { _Alignas(1) int a; };` ⇒ gcc `1:28`）。
                self.d767_check_align_reduce(d767_field_asked, &ty, &nm, &d755_sp);
                if d693_flex {
                    d693_pending = Some(decl_sp);
                    self.d867_true_fam_fields.insert(nm.clone());
                }
                if should_add {
                    fs.push(Field {
                        name: nm,
                        ty,
                        offset: 0,
                        bit_width: bw,
                        bit_offset: 0,
                        quals: self.d742_decl_quals(),
                        ptr_quals: vec![],
                        field_align: field_aligned,
                        field_packed,
                    });
                }
                // 🔴 `D976`：本枚成员声明符读完，后面是一枚**裸名字**（不是 `,`/`;`/`:`/`}`，
                // 属性也已被上面那一枚 `skip_attributes_*` 吃过）⇒ 宿主在那一枚那一格交语法错，
                // 两档同问（`-std=gnu89` 里本站修前**整条收下并落产物** = 假收；`gnu23` 里它走
                // implicit-int 那一句 = 差文，同一格同一列 ⇒ 本枚一起收成宿主的句子）。
                // 排水借 🟢 `D680`/🟢 `D975` 那份唯一走法（跳到本条 `;`/`}` 再继续读后面的成员）。
                if self.cur.kind == TokKind::Ident || self.is_declaration_specifier() {
                    let nm = self.cur.text;
                    let sp = self.cur.span.clone();
                    self.diags.push(Diagnostic::err(
                        "E1191",
                        Self::member_after_declarator_msg(&nm),
                        sp,
                    ));
                    self.drain_member_decl_to_semi();
                    break;
                }
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                    continue;
                }
                if self.cur.kind == TokKind::Semi {
                    self.advance();
                }
                break;
            }
        }
        // D711 读者：**同名成员**那一问。gcc 在 `finish_struct` 里、`layout_type` **之前**问
        //（[`gcc/c/c-decl.cc:9700`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L9700)
        // 调 `detect_field_duplicates (fieldlist)`）⇒ 这一遍坐在**整枚类体所有成员句之后**；
        // 柔性数组那一问（`D693`）在它之前（实测 `b/c1.sh` 的 O1 两句的先后）。
        // 门照 gcc 的 early return（9188）：fieldlist 不足两枚 ⇒ 整遍不问 ——
        // 单枚匿名内层里的那两句由**内层体自己**那一遍交，外层不再问第二遍
        //（实测 `b/c1.sh` 的 N4/N5 各只一句）。
        if d711_names.len() >= 2 {
            let mut d711_htab = HashSet::new();
            let mut d711_out: Vec<(String, Span)> = vec![];
            Self::member_names_walk(&mut d711_names, &mut d711_htab, &mut d711_out);
            for (dnm, dsp) in d711_out {
                self.diags
                    .push(Diagnostic::err("E0044", Self::duplicate_member_msg(&dnm), dsp));
            }
        }
        // 本层的名册交给外层：只有「匿名 + 无 tag」那一枚成员会把它并进自己的账。
        self.member_names_slot = Some(d711_names);
        fs
    }

    fn parse_enum_body(&mut self) -> Vec<(Ident, Option<i64>)> {
        let mut vs = vec![];
        let mut nv: Option<i64> = Some(0);
        let mut d698_slip = false;
        // EOF 要进循环：`enum E {` / `enum E { A,` 在名字位就撞 EOF，句尾那句
        // (`expected identifier at end of input`) 只有进得去才发得出来；循环内的
        // EOF 分支负责报告并 `break`。
        while self.cur.kind != TokKind::RBrace {
            // D698 读者①：枚数的**名字位**。旧写法把顶层的逗号整枚跳过，于是
            // `enum E { , };` 那一族被静默收下并写出 `.o`（红线）；这里把它交回文法那一问。
            if self.cur.kind == TokKind::Eof {
                // `{` 之后就是 EOF，或一枚逗号之后 EOF ⇒ 文法仍停在名字位
                // （实测 `enum E {` 与 `enum E { A,` 都交 `expected identifier at end of input`）。
                self.report_enum_slip(&mut d698_slip, EnumSlip::Identifier);
                break;
            }
            if self.cur.kind != TokKind::Ident {
                self.report_enum_slip(&mut d698_slip, EnumSlip::Identifier);
                self.advance();
                continue;
            }
            let nm = match self.parse_ident() {
                Some(id) => id,
                None => {
                    self.advance();
                    continue;
                },
            };
            // 🔴 `D921`/⚪ `D910`：体内重名那一问不在这一格里答 —— 它归座位二（名册按（作用域, 名）
            // 记上一枚出现，伴句的类型按实量拼 `int`），本站不留第二份「成员重名」的自家句。
            let val = if self.cur.kind == TokKind::Assign {
                self.advance();
                // 枚举值必须是整型常量表达式，不能含逗号运算符 (A = 0, B 会误吞后续成员)。
                // 引用前面已定义枚举常量/字面量/算术/移位等表达式: Ident 在
                // parse_primary 已替换为 Expr::Int (见 enum_consts 查找), 因此
                // 只需对完整表达式做常量折叠。非整型常量表达式 (如变量引用)
                // 返回 None, 与旧行为一致: 按隐式递增赋值。
                if let Some(e) = self.parse_expr_bp(2) {
                    const_eval::eval(&e).ok().map(|v| v as i64)
                } else {
                    None
                }
            } else {
                None
            };
            // 立即登记: 同一 enum 内后续成员可引用本成员的值
            // (enum { A = 1, B = A + 1 }; 的 B 表达式解析时 A 必须已可查)。
            // 类型先用 Int 占位, 解析完整个 enum 后由调用方统一覆盖为
            // C23 底层类型 (值不受影响)。
            let v = match val {
                Some(v) => v,
                None => match nv {
                    Some(n) => n,
                    None => {
                        // 前一个成员已是 i64::MAX, 隐式值 = 前值 + 1 越界。
                        // GCC 对同样的输入报 "overflow in enumeration values"
                        // (旧实现直接 `v + 1` 溢出 panic)。
                        self.err_here(
                            "E0005",
                            "overflow in enumeration values".to_string(),
                            Some("implicit enumerator value exceeds the range of long long"),
                        );
                        0
                    },
                },
            };
            self.enum_consts.insert(nm.name.to_string(), (v, Type::Int));
            nv = v.checked_add(1);
            vs.push((nm, val));
            // D698 读者②：一枚枚数之后文法等的是 `,` 或 `}`。旧写法没有这一问 ——
            // `enum E { A B };` 里那枚 `B` 被当成下一枚枚数静默收下（红线），
            // EOF 停在同一位上也没人问（实测 gcc 交 `expected ‘,’ or ‘}’ at end of input`）。
            if self.cur.kind == TokKind::Comma {
                self.advance();
            } else if self.cur.kind != TokKind::RBrace {
                self.report_enum_slip(&mut d698_slip, EnumSlip::CommaOrBrace);
                if self.cur.kind == TokKind::Eof {
                    break;
                }
                self.advance();
            }
        }
        vs
    }

    /// 🔴 `D806` 判据座：C23 档里这七枚拼法是保留字，不许落在**名字位**（正册 `D796`
    /// 站量到「缺的是一枚保留字表」）。按实测量定：`int bool;` / `int static_assert = 1;`
    /// / `int true;` 等在 `gnu23` gcc `rc=1` 不落产物、本站 `rc=0` 落 `.o`；非 C23 三档
    /// 同一批拼法是普通标识符（两侧同收）⇒ 门只看 `is_c23`。表按实数只装这七枚：
    /// `thread_local` / `alignas` / `typeof_unqual` 等拼法在宿主或本站另有读法
    /// （`forms_ext.tsv` 逐枚点名别户），不并进本座、不新立诊断码。
    fn d806_c23_reserved_name(&self) -> bool {
        self.opts.is_c23
            && self.cur.kind == TokKind::Ident
            && crate::c23_keywords::is_reserved(&self.cur.text)
    }

    /// 🔴 `D777` 判据座：这四枚 C 保留字在词法表里仍是 `Ident`（本站靠文本比对认它们），
    /// 但 gcc 四档一律不许它们落在**声明符名位**（实测 16 形 × 四档 `rc=1` 不落产物，
    /// 修前本站把它们当普通标识符收下并落 `.o`）。判据只答「当前 token 是不是那四枚」；
    /// 三位读者都在名字位，串首的 `_Alignas(...)` / `_Static_assert(...)` 仍由
    /// 🟢 `D783` / 🟢 `D796` 各自那座先吃，不经过本座 ⇒ 正例一枚不误伤。
    /// 🔴 `D806` 复用这一座表（C23 保留字按档挂在同一处），读者一枚不增。
    fn d777_reserved_declarator_name(&self) -> bool {
        self.cur.kind == TokKind::Ident
            && (matches!(
                self.cur.text.as_str(),
                "_Alignas" | "_Static_assert" | "_Noreturn" | "_Generic"
            ) || self.d806_c23_reserved_name())
    }

    fn parse_typedef_name(&mut self) -> Option<Ident> {
        if self.cur.kind == TokKind::KwBool
            || (self.cur.kind == TokKind::Ident && !self.d777_reserved_declarator_name())
        {
            let id = Ident {
                name: self.cur.text,
                span: self.cur.span.clone(),
            };
            self.advance();
            Some(id)
        } else {
            self.err_here(
                "E0004",
                format!("expected identifier, got {:?}", self.cur.kind),
                Some("identifiers must start with a letter or '_'"),
            );
            None
        }
    }

    fn parse_ident(&mut self) -> Option<Ident> {
        if self.cur.kind != TokKind::Ident || self.d777_reserved_declarator_name() {
            self.err_here(
                "E0004",
                format!("expected identifier, got {:?}", self.cur.kind),
                Some("identifiers must start with a letter or '_'"),
            );
            return None;
        }
        let id = Ident {
            name: self.cur.text,
            span: self.cur.span.clone(),
        };
        self.advance();
        Some(id)
    }

    /// 解析一个或多个链式 designator: .a 或 .a.b.c 或 [0] 或 [0].a.b
    /// 返回单元素 (Field/Index) 或 Chain (多个).
    /// ISO C99 6.7.8/19: chain 顺序应用于子对象定位, 例如
    ///   struct { union { int x; int y; } u; } s = { .u.x = 1 };
    fn parse_designator(&mut self) -> Option<Designator> {
        let mut chain: Vec<Designator> = Vec::new();
        loop {
            if self.cur.kind == TokKind::Dot {
                self.advance();
                let field = self.parse_ident()?;
                chain.push(Designator::Field(field));
            } else if self.cur.kind == TokKind::LBracket {
                self.advance();
                let first = self.parse_expr()?;
                if self.cur.kind == TokKind::Ellipsis {
                    // GNU 数组范围设计符: [first ... last] = value (GCC 扩展)
                    // 范围内所有元素赋同一值。端点必须是常量表达式。
                    self.advance();
                    let last = self.parse_expr()?;
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    chain.push(Designator::Range(first, last));
                } else {
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    chain.push(Designator::Index(first));
                }
            } else {
                break;
            }
        }
        if chain.is_empty() {
            self.err_here("E0004", "expected designator ('.' or '[')", None);
            return None;
        }
        if chain.len() == 1 {
            Some(chain.into_iter().next().unwrap())
        } else {
            Some(Designator::Chain(chain))
        }
    }

    /// 保存/恢复解析器状态, 用于括号声明符的试探性解析。
    fn save_parse_state(&self) -> (Tok, Tok, usize, u32, u32) {
        (self.cur.clone(), self.peek.clone(), self.lex.pos, self.lex.line, self.lex.col)
    }

    fn restore_parse_state(&mut self, s: &(Tok, Tok, usize, u32, u32)) {
        self.cur = s.0.clone();
        self.peek = s.1.clone();
        self.lex.pos = s.2;
        self.lex.line = s.3;
        self.lex.col = s.4;
    }

    /// 尝试解析括号包裹的声明符组: `( declarator )` 及随后的
    /// `(params)` / `[dims]` 后缀, 支持递归嵌套:
    ///   `void ((*f)(void))`      — 声明符 `(*f)(void)` 整体加括号
    ///   `void ((*f) (void ()))`  — 参数为函数类型 `void ()`
    ///   `void ((g))`             — `((name))` 形式
    /// `ty` 为声明符左侧的基类型。成功返回 (完整类型, 名字);
    /// 无法识别时恢复现场并返回 None, 交回调用方按其他形式处理。
    /// `consume_suffix` 控制是否消费 `(params)` 函数后缀: 参数上下文
    /// 必须消费 (声明符即最终类型); 声明上下文若随后是函数体 `{`,
    /// 需回滚后不消费, 让通用声明路径统一处理函数定义。
    fn try_parse_paren_decl_group(
        &mut self,
        ty: Type,
        consume_suffix: bool,
    ) -> Option<(Type, Option<Ident>)> {
        let sv = self.save_parse_state();
        match self.parse_paren_decl_group_inner(ty, consume_suffix) {
            Some(v) => Some(v),
            None => {
                self.restore_parse_state(&sv);
                None
            },
        }
    }

    fn parse_paren_decl_group_inner(
        &mut self,
        ty: Type,
        consume_suffix: bool,
    ) -> Option<(Type, Option<Ident>)> {
        self.advance(); // (
        self.skip_attributes();
        self.skip_ptr_qualifiers();
        // 收集本层指针: (*name), (**name)
        let mut stars = 0;
        while self.cur.kind == TokKind::Star {
            self.advance();
            stars += 1;
            self.skip_ptr_qualifiers();
        }
        self.skip_attributes();
        // 名字: 直接标识符或更深层的括号声明符
        let (mut cur_ty, name) = if self.cur.kind == TokKind::LParen {
            self.parse_paren_decl_group_inner(ty, consume_suffix)?
        } else if self.cur.kind == TokKind::Ident {
            let id = Ident {
                name: self.cur.text,
                span: self.cur.span.clone(),
            };
            self.advance();
            (ty, Some(id))
        } else {
            // 抽象声明符 (无名): 不属于括号包裹的命名声明符, 交回上层
            return None;
        };
        for _ in 0..stars {
            cur_ty = Type::Ptr(TyBox::new(cur_ty.into()));
        }
        // 关闭本层括号
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        self.skip_attributes();
        // 后缀: D95 —— 闭括号之后是一条**后缀循环**（C11 6.7.6.2 的
        // `direct-declarator: ( declarator )` 之后仍可接 `[` type-qualifier-list `]`
        // 与 `(` params `)`），不是「只有函数指针那一种」。站上之前这里只认 `(params)`,
        // 于是 `void rowparam(int (row)[3])` 解析完 `(row)` 后把 `[3]` 留在输入里,
        // 参数表报 `expected ')', got LBracket`（实测, gcc 收并衰减成 `int *row`）。
        // 数组维度不在这里再写一份解析: `parse_array_suffix` 是 cast / sizeof / 变量
        // 声明共用的那份唯一真源（含多维从内向外结合与 `[]` / VLA 维度）。
        loop {
            if self.cur.kind == TokKind::LBracket {
                cur_ty = self.parse_array_suffix(cur_ty);
                self.skip_attributes();
                continue;
            }
            if consume_suffix && self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // 🔴 `D1027`：`()` 归途旗记到本枚。
                self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                let func_ty = Type::Func(
                    TyBox::new(cur_ty.into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                cur_ty = Type::Ptr(TyBox::new(func_ty.into()));
                self.skip_attributes();
                continue;
            }
            break;
        }
        Some((cur_ty, name))
    }

    /// 🔴 `D828`：形参表这一圈要按**位置**答名字查找（`int f(int n, int a[n])` 里后写的边界要看得见先写的形参，
    /// 而形参表之外的名字查找不许读这一本）⇒ 进出各一次保存/恢复，嵌套的形参表（函数指针形参）自己一本。
    fn parse_params(&mut self) -> Option<Vec<Param>> {
        let saved_proto = std::mem::take(&mut self.d828_proto_params);
        let out = self.parse_params_inner();
        self.d828_proto_params = saved_proto;
        out
    }

    /// 🔴 `D1009` 射程账的**唯一一进一出**：深度加一（宿主 `push_parm_scope` 那一枚
    /// `current_scope->parm_flag`；嵌套的形参表——函数指针那一臂——也算原型作用域，实测
    /// `void f(int (*)[*]);` 宿主零句 ⇒ 是深度不是 bool），出去时减一。
    /// 同一处把「本条声明写下过 `[*]`」与「声明起点」存档回档：宿主把形参表里那一格交给
    /// `start_function` 问（`arg_info->had_vla_unspec`），被子声明刷掉就答不出 ⇒ 本站出去时**或**回去。
    fn parse_params_inner(&mut self) -> Option<Vec<Param>> {
        let d1009_had = std::mem::take(&mut self.d1009_had_star_dim);
        let d1009_start = std::mem::replace(&mut self.d1009_decl_start, Span::point("", 0, 0));
        self.d1009_parm_scope += 1;
        let d1009_out = self.parse_params_inner_body();
        self.d1009_parm_scope -= 1;
        self.d1009_decl_start = d1009_start;
        self.d1009_had_star_dim = d1009_had || self.d1009_had_star_dim;
        d1009_out
    }

    fn parse_params_inner_body(&mut self) -> Option<Vec<Param>> {
        // 🔴 `D845` 的那一枚旗只许**外层那一臂**读一次：`std::mem::take` ⇒ 嵌套进来的这一层（形参位里的
        // 函数指针 declarator，实测 `int f(int (*g)(a)) {…}`）看到 false，照样问「声明」那一句。
        let d845_head = std::mem::take(&mut self.d845_func_declarator_head);
        let mut ps = vec![];
        self.last_variadic = false;
        if self.cur.kind == TokKind::KwVoid && self.peek.kind == TokKind::RParen {
            self.advance();
            self.d896_params_unspecified = false;
            return Some(ps);
        }
        if self.cur.kind == TokKind::RParen {
            self.d896_params_unspecified = true;
            return Some(ps);
        }
        if self.cur.kind == TokKind::Ellipsis {
            self.advance();
            self.last_variadic = true;
            self.d896_params_unspecified = false;
            return Some(ps);
        }
        // K&R 风格函数: 参数只有标识符, 没有类型 (如 func(a, b, c))
        // 检测: 当前是 Ident 且不是类型起始 (不是 typedef/typeof 等)
        // 且不是已知的 typedef 名 (避免参数名与 typedef 同名时误判)
        if self.cur.kind == TokKind::Ident
            && !self.is_type_start()
            && !self.typedefs.contains_key(self.cur.text.as_str())
        {
            let mut kr_names = vec![];
            let d845_at = self.cur.span.clone();
            let mut d849_pair: Option<(String, Span)> = None;
            while self.cur.kind == TokKind::Ident {
                let d849_nm = self.cur.text;
                let d849_sp = self.cur.span.clone();
                self.advance();
                // 🔴 `D849`：名字表里**挨着写**的两枚 Ident 不是两枚形参名，前一枚占的是「类型」那一格。
                // 实测 gcc 15.3.0（`.work_tmp/st_d849/ruler.py` M1/M2/M3/M12，两档 + `-fpermissive` 三组同判）：
                // `int f(undef_t a) {…}` / `int f(a b) {…}` ⇒ `error: unknown type name …`、`rc=1` **不落产物**；
                // 修前本站把 `undef_t` 也当成一枚形参名 ⇒ 只交 🟢 `D838` 那两句，`-fpermissive` 下两句都是
                // warning ⇒ `rc=0` 落产物（假收非法程序）。名字表只能靠 `,` 分隔，见到第二枚 Ident 就收手。
                if self.cur.kind == TokKind::Ident {
                    d849_pair = Some((d849_nm.to_string(), d849_sp));
                    break;
                }
                kr_names.push(d849_nm);
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                }
            }
            if let Some((nm, sp)) = d849_pair {
                self.d849_emit_unknown_type(&nm, &sp);
                return None;
            }
            // 返回特殊标记: 参数名列表, 类型默认为 int
            for name in &kr_names {
                self.d828_proto_params.insert(name.clone().to_string());
                ps.push(Param {
                    ty: Type::Int,
                    name: Some(Ident {
                        name: (*name),
                        span: Span::point("", 0, 0),
                    }),
                    span: Span::point("", 0, 0),
                    vla_dim: None,
                    quals: QualifierFlags::NONE,
                    home: None,
                    unproto_params: false,
                });
            }
            // 🔴 `D845`：这一臂若不在「可能带体」的函数 declarator 头上，就只能是指针 declarator、
            // 记录成员位、或别枚形参里的抽象函数类型 —— 那些形参表**不可能**有体 ⇒ gcc 一律交
            // 「声明」那一句（实测 `.work_tmp/st_d845/ruler.py` 的 J1/J2/J4/J6/J7/J9/J11/J12/J22/J23 十形，
            // 两档同判 `1:1 error: parameter names (without types) in function declaration`、`rc=1` 不落产物；
            // 修前本站十形全 `rc=0` 落产物 ⇒ 假收非法程序）。
            if !d845_head {
                self.d842_emit_param_names(&d845_at);
            }
            // 设置 is_kr 标志 (通过返回特殊 Param, 后续在 parse_var_or_func 中处理)
            self.d896_params_unspecified = true;
            return Some(ps);
        }
        // D1095: 形参名表**增量**同步。
        //
        // 修前每一轮循环都把**已解析的全部形参**重建成一张新表
        // (`ps.iter().filter_map(...).collect()`): n 枚形参 ⇒ n 次整表重建 ⇒
        // Θ(n²) 次 `String` 克隆。实测 10 万形参的函数 (`int f(int a0, …, int a99999)`)
        // 编译 **30 分钟以上仍未结束** —— `tests/targets/perf_regression.rs` 的
        // `perf_function_param_scaling` 因此长期红 (墙钟上限 60s, 缩放比上限 40)。
        // 对照组 `perf_extern_decl_scaling` (10 万个 `extern int gN;`) 绿 —— 那是
        // 10 万次**独立**声明, 每次 O(1), 不走本函数 ⇒ 退化只在这条路上。
        //
        // 改法: 只把**新写下**的那几枚并进去 (`ps` 在本函数内只增不减 —— 五处
        // `ps.push`, 无 pop/remove/truncate, 见本函数内 `ps.` 的全部变更点)。
        // 于是「增量补齐」与「整表重建」**同义**: 两者在每一轮循环开始时给出的
        // 都是「先头已写过的那些形参名」这一张表。
        //
        // 同义性还依赖一件既有事实: 本函数入口处这张表是**空的** —— 唯一的调用者
        // `parse_params` 先 `std::mem::take` 再调本函数 (嵌套的形参表——函数指针那一
        // 臂——自己一本), 所以「整表重建」在修前也从不携带外层的名字进来。
        let mut d828_synced = 0usize;
        loop {
            // 🔴 `D828`：本枚形参的 declarator（含它的 VLA 边界）要看得见**先头已写过**的那些形参名
            // （实测 `int f(int n, int a[n]) { return a[0]; }` 与 `int f(int n, int a[n]);` gcc 都收）。
            // 每轮同步一次 ⇒ 五臂的 `ps.push` 不必各自记账，也不许泄漏到形参表之外（外层在 `parse_params` 保存/恢复）。
            if d828_synced < ps.len() {
                for p in &ps[d828_synced..] {
                    if let Some(n) = &p.name {
                        self.d828_proto_params.insert(n.name.to_string());
                    }
                }
                d828_synced = ps.len();
            }
            // D680 读者①：形参位的说明符集合只含 `register`（C99 6.7.1/2）。
            // 报文要点名那一枚形参、答完还要把那一枚消费掉 ⇒ 全部收在
            // [`Parser::eat_rejected_param_storage_class`] 一处，这里只负责「在每一枚形参的
            // 头上问一次」（`void f(int a, extern int b, int c);` 实测 gcc 只报 `b` 那一形）。
            // D679: 同一枚形参 = 一枚新的声明说明符序列（`void f(static int a, static int b)`
            // 两条各自合法，不是 `duplicate ‘static’`）⇒ 在这一位开局清账。
            self.begin_specifier_run();
            self.eat_rejected_param_storage_class();
            // 函数指针参数: ret_type (*name)(params)
            // 由下面 parse_type() 之后的 LParen-Star 检查处理, 不再预测
            // 调用 parse_type (避免词法器位置不可回滚, 导致重复 parse_type
            // 拿到不一样的 token)
            let param_span = self.cur.span.clone();
            let mut ty = self.parse_type()?;
            // 普通路径可能漏掉指针: parse_type 已含 *, 这里再吞一层 qual
            self.skip_ptr_qualifiers();
            // 🔴 `D999`：形参自己那一层的顶层 qual —— 与 🟢 `D899` 对象那一侧同一配方（指针那一位只取
            // declarator 层，标量那一位取说明符 + declarator 的与）。本座下面还会为嵌套形参再调
            // `parse_type`/`parse_params`，那时账已被清 ⇒ **必须**在这一位抄下来。
            let d999_param_quals = if matches!(&ty, Type::Ptr(_)) {
                self.decl_quals
            } else {
                self.spec_quals | self.decl_quals
            };
            // 数组形参退化后那枚指针**自己不带 qual**：C11 6.7.6.3p15 说只有写在 `[` `]` 里面的
            // qualifiers 才落到退化后的指针上，而 `const int p[2]` / `const char *const p[]` 的
            // `const` 都属于元素（`*const` 那一枚也属于元素指针本身），不是形参那一层。
            // 本解析器的方括号 qualifier 目前只跳过、不记入 `Param.quals`，所以数组那一支恒为 NONE。
            // 旧口径误取 `self.decl_quals`，于是 `const char *const patterns[]` 里的 `patterns++`
            // 被当成「只读形参自增」（E1194），`scripts/mod/modpost.c` 的 `match()` 编不过。
            // 数组后缀把当前类型变成元素。保留它的顶层限定符，才能将
            // `T *const v[]` 调整为 `T *const *v`（如 Tcl_ObjCmdProc）。
            let d1001_elem_quals = d999_param_quals;
            // 嵌套函数指针参数: char *(*pfn)(const char *)
            // 也处理: ret (__attribute__((...)) *name)(params)
            let mut is_nested_fptr = false;
            let mut is_paren_param_decl = false;
            // 函数指针数组参数 `(*name [sizes])` 收集到的名字维度,
            // 在指针链构造完成后应用 (见下方 is_nested_fptr 分支尾部)。
            let mut name_arr_dims: Vec<ArraySize> = Vec::new();
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                is_nested_fptr = true;
            } else if self.cur.kind == TokKind::LParen
                && self.peek.kind == TokKind::Ident
                && self.peek.text == "__attribute__"
            {
                // 探测: 跳过属性后是 * (函数指针) 还是类型 (括号包参数声明)
                let sv_cur = self.cur.clone();
                let sv_peek = self.peek.clone();
                let sv_pos = self.lex.pos;
                let sv_line = self.lex.line;
                let sv_col = self.lex.col;
                self.advance(); // (
                self.skip_attributes();
                if self.cur.kind == TokKind::Star {
                    is_nested_fptr = true;
                } else if self.is_type_start() {
                    is_paren_param_decl = true;
                }
                self.cur = sv_cur;
                self.peek = sv_peek;
                self.lex.pos = sv_pos;
                self.lex.line = sv_line;
                self.lex.col = sv_col;
            }
            if is_nested_fptr {
                self.advance(); // (
                self.skip_attributes(); // 跳过 __attribute__((...))
                                        // 支持多级指针: (*name), (**name), (***name) 等
                let mut ptr_depth = 0;
                while self.cur.kind == TokKind::Star {
                    self.advance(); // *
                    ptr_depth += 1;
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                    ) {
                        self.advance();
                    }
                }
                if ptr_depth == 0 {
                    ptr_depth = 1; // 至少一级指针
                }
                let nm = if self.cur.kind == TokKind::Ident {
                    let id = Ident {
                        name: self.cur.text,
                        span: self.cur.span.clone(),
                    };
                    self.advance();
                    Some(id)
                } else if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                    // 括号包名字: (* const (name)(params)) 中的 (name)
                    self.advance(); // (
                    let id = Ident {
                        name: self.cur.text,
                        span: self.cur.span.clone(),
                    };
                    self.advance(); // name
                    self.expect(TokKind::RParen, "')'");
                    Some(id)
                } else {
                    None
                };
                self.skip_attributes();
                // 函数指针数组参数: `void (*p1 []) (int, int)` — 数组后缀
                // **先**作用于名字 (p1 是"函数指针的数组"), 之后外层
                // `(params)` 才作用于被指向类型 (C 声明符从内向外结合)。
                // 此前这里只认 `(`/`)`, 遇到 `[` 直接 E0001 拒解析 (pr90553)。
                // 「是不是数组」由 `name_arr_dims` 是否为空表达（包裹数组后缀的那一步就按它判），
                // 不另设冗余标志位：旧写法那个 `name_is_array` 只写不读，已删。
                if self.cur.kind == TokKind::LBracket {
                    // 先按原名收集维度; 真正的类型包裹推迟到指针链构造
                    // 完成后进行 (数组后缀不属于被指向类型)。
                    let mut dims = Vec::new();
                    while self.cur.kind == TokKind::LBracket {
                        self.advance();
                        let sz = if self.cur.kind != TokKind::RBracket {
                            let e = self.parse_expr()?;
                            if let Ok(v) = crate::const_eval::eval(&e) {
                                ArraySize::Const(v.max(0) as usize)
                            } else {
                                match &e {
                                    Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                                    _ => ArraySize::Var(Box::new(e)),
                                }
                            }
                        } else {
                            ArraySize::Const(0)
                        };
                        self.expect(TokKind::RBracket, "']'");
                        dims.push(sz);
                    }
                    name_arr_dims = dims;
                }
                // 括号包名字后可能有函数参数列表 (在关闭外层 ) 之前)
                // 如 (* const (funcp)(time_t)) 中的 (time_t)
                if self.cur.kind == TokKind::LParen && nm.is_some() {
                    self.advance();
                    let inner_params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 🔴 `D1027`：形参位置嵌套函数指针 `(*name)()` 的 `()` 归途旗记到本枚。
                    self.d1027_last_unproto =
                        inner_params.is_empty() && self.d896_params_unspecified;
                    let func_ty = Type::Func(
                        TyBox::new(ty.into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let mut wrapped: Type = func_ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(TyBox::new(wrapped.into()));
                    }
                    ty = wrapped;
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let inner_params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 🔴 `D1027`：形参位置嵌套函数指针 `int (*)()` 的 `()` 归途旗记到本枚。
                    self.d1027_last_unproto =
                        inner_params.is_empty() && self.d896_params_unspecified;
                    let func_ty = Type::Func(
                        TyBox::new(ty.into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    // 按指针深度包裹: (**name)(params) -> Ptr(Ptr(Func(...)))
                    let mut wrapped: Type = func_ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(TyBox::new(wrapped.into()));
                    }
                    ty = wrapped;
                } else if self.cur.kind == TokKind::LBracket {
                    // 指向数组的指针: `int (*pa)[3]` 是 Ptr(Array(Int,3)) ——
                    // 「指向 3 个 int 的数组的指针」，不是「3 个 int* 的数组」。
                    // 结合顺序必须与函数指针分支相反：数组后缀**先**作用于基类型，
                    // 再由内向外包 ptr_depth 层指针。
                    //
                    // 旧写法先包指针、再对指针类型加数组后缀，得到
                    // Array(Ptr(Int),3)：实测 sizeof(int (*pa)[3]) 返 24（= 3*8）
                    // 而 gcc 返 8；sizeof(*pa) 返 4 而 gcc 返 12；`pa[1][0] = 77`
                    // 写到了错误的偏移（调用方的 a[3] 保持 3）。于是
                    // `pa[i][j]` / `(*pa)[i]` 在 **-O0 就静默错值**，因为错的是类型
                    // 而不是某个优化 pass。局部变量路径是对的（对比 4146 行附近：
                    // 那里就是先加后缀再包指针），只有形参这条分支反了。
                    let arr_ty = self.parse_array_suffix(ty);
                    let mut wrapped: Type = arr_ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(TyBox::new(wrapped.into()));
                    }
                    ty = wrapped;
                } else {
                    // 无后续 (params): 只是多级指针, 不是函数指针
                    let mut wrapped: Type = ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(TyBox::new(wrapped.into()));
                    }
                    ty = wrapped;
                }
                // 应用名字上的数组维度 (函数指针数组参数):
                // `void (*p1 [])(int, int)` → Array(Ptr(Func(void,int,int)), 0)。
                // 参数按 C11 6.7.6.3p7 调整: 数组退化为指针, 即
                // Ptr(Ptr(Func(...))) —— 与 `void (**p1)(int, int)` 等价。
                if !name_arr_dims.is_empty() {
                    for sz in name_arr_dims.into_iter().rev() {
                        ty = Type::Array(TyBox::new(ty.into()), sz);
                    }
                    ty = match ty {
                        Type::Array(e, _) => Type::Ptr(e),
                        o => o,
                    };
                }
                // 函数指针参数后的属性: 如 `int (*cb)(params) ATTRIBUTE_UNUSED`
                self.skip_attributes();
                ps.push(Param {
                    ty,
                    name: nm,
                    span: param_span,
                    vla_dim: None,
                    quals: QualifierFlags::NONE,
                    home: None,
                    // 🔴 `D1027`：本枚类型成形点写下的 `()` 旗（`parse_type` 归途置位）。
                    unproto_params: std::mem::take(&mut self.d1027_last_unproto),
                });
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                    if self.cur.kind == TokKind::Ellipsis {
                        self.advance();
                        self.last_variadic = true;
                        break;
                    }
                    continue;
                }
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    self.last_variadic = true;
                }
                break;
            }
            // 括号包参数声明: `type (__attribute__((...)) type name)`
            // GCC 允许在参数声明外加括号, 如 int (__attribute__((__mode__(__SI__))) int foo)
            if is_paren_param_decl {
                self.advance(); // (
                self.skip_attributes(); // 跳过 __attribute__((...))
                                        // 重新解析内部类型 (覆盖外层类型)
                if let Some(inner_ty) = self.parse_type() {
                    ty = inner_ty;
                }
                self.skip_ptr_qualifiers();
                // 解析参数名
                let nm = if self.cur.kind == TokKind::Ident {
                    let id = Ident {
                        name: self.cur.text,
                        span: self.cur.span.clone(),
                    };
                    self.advance();
                    Some(id)
                } else {
                    None
                };
                self.skip_attributes();
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                ps.push(Param {
                    ty,
                    name: nm,
                    span: param_span,
                    vla_dim: None,
                    quals: QualifierFlags::NONE,
                    home: None,
                    unproto_params: false,
                });
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                    if self.cur.kind == TokKind::Ellipsis {
                        self.advance();
                        self.last_variadic = true;
                        break;
                    }
                    continue;
                }
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    self.last_variadic = true;
                }
                break;
            }
            // 内核宏 DECL_BUCKET_PARAMS 等使用 `size_t (name)` 在类型与参数名之间
            // 加括号, 避免被预处理时替换为多 token 表达式；`int (row)[3]` 也走这一形。
            // 合并时这里曾留下上游的另一份 `(name)` 分支（只认随后的 `(params)`，
            // 不吃 `[dims]` 也不交回共用尾巴）⇒ `int (row)[3]` 在 `[` 处炸
            // `expected ')', got LBracket`。统一交给下面那条共用尾巴。
            // 括号包裹的声明符组: `void ((*f)(void))`, `void ((g))`,
            // `void ((*f) (void ()))` 等 — 整个声明符 (可嵌套) 被外层
            // 括号包住, 前面的 LParen-Star / LParen-Ident 探测均不命中
            // (peek 是 LParen), 需递归解析括号声明符组。
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
                if let Some((pty, pname)) = self.try_parse_paren_decl_group(ty.clone(), true) {
                    ps.push(Param {
                        ty: pty,
                        name: pname,
                        span: param_span,
                        vla_dim: None,
                        quals: QualifierFlags::NONE,
                        home: None,
                        unproto_params: std::mem::take(&mut self.d1027_last_unproto),
                    });
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                        if self.cur.kind == TokKind::Ellipsis {
                            self.advance();
                            self.last_variadic = true;
                            break;
                        }
                        continue;
                    }
                    if self.cur.kind == TokKind::Ellipsis {
                        self.advance();
                        self.last_variadic = true;
                    }
                    break;
                }
            }
            let nm = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                // D95: `(name)` 是 C11 6.7.6.2/5 的括号声明符, 与裸 `name` 同义,
                // 所以这里只吃掉括号与名字, **后缀链一条都不自己处理** —— 闭括号之后的
                // `(params)`、`[dims]`、数组参数衰减 (C11 6.7.6.3/7) 全走下面那条所有
                // 具名参数共用的尾巴。站上之前这里另写了一份「只认 (params)」的分支并
                // push 出 Param, 把 `(row)[3]` 的数组后缀留给参数表去匹配, 实测
                // `void (cm)(int (row)[3])` 与 `int rp(int (row)[3])` 都炸
                // `error[E0001]: expected ')', got LBracket`（gcc 收下并衰减成 int *row）。
                // 内核宏 DECL_BUCKET_PARAMS 的 `size_t (name)`（防预处理展开）同走这一支。
                self.advance(); // (
                let id = Ident {
                    name: self.cur.text,
                    span: self.cur.span.clone(),
                };
                self.advance(); // ident
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                Some(id)
            } else if self.cur.kind == TokKind::Ident && !self.d806_c23_reserved_name() {
                let id = Ident {
                    name: self.cur.text,
                    span: self.cur.span.clone(),
                };
                self.advance();
                Some(id)
            } else {
                None
            };
            // C89 函数类型参数: `int getfrag(void *from, char *to, ...)`
            // 声明为函数类型的参数按 C11 6.7.6.3p8 调整为指向函数的指针.
            // 无名形式 (抽象函数类型参数 `void ()`) 同样适用: 921215-1 等
            // 函数指针参数声明的内层类型会用到。
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let inner_params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                ty = Type::Ptr(TyBox::new(
                    Type::Func(
                        TyBox::new(ty.into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    )
                    .into(),
                ));
            }
            // 参数名后的 __attribute__((unused)) 等
            self.skip_attributes();
            // 最外层 (首个) 数组维度为运行时表达式时记录: 退化成指针后
            // 该维度被丢弃, 但其副作用 (如 i++) 需在函数入口求值
            // (C11 6.9.1p10)。声明在此处 (LBracket 分支外) 以供 Param 构造读取
            let mut outermost_vla_dim: Option<Box<Expr>> = None;
            // 🔴 `D880` 站：无名那一枚的落点要留给元素那一句（实测 gcc 无名时点**第一枚 `[`**：
            // `int f(struct S [2])` 1:26、`void f(struct S [2])` 1:27、`int f(int x, struct S [3])` 1:33）
            let mut d880_first_bracket: Option<Span> = None;
            if self.cur.kind == TokKind::LBracket {
                // 多维数组参数按 C11 6.7.6.2p4 从内向外结合: `int a[][3]`
                // 是"未知行数的 int[3]", 收集维度后反转包裹. 参数退化时只
                // 剥最外层 (int a[][3] → int (*a)[3]), 内层数组结构必须
                // 保留, 因此维度顺序与声明处保持一致.
                let mut arr_sizes = Vec::new();
                while self.cur.kind == TokKind::LBracket {
                    if d880_first_bracket.is_none() {
                        d880_first_bracket = Some(self.cur.span.clone());
                    }
                    let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                    self.advance();
                    // 跳过 C99 数组参数限定符: [restrict] / [static N] / [const]
                    let mut d1009_static: Option<Span> = None; // 🔴 `D1009`：`static` 自己的落点
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst
                            | TokKind::KwVolatile
                            | TokKind::KwRestrict
                            | TokKind::KwStatic
                    ) || (self.cur.kind == TokKind::Ident
                        && matches!(
                            self.cur.text.as_str(),
                            "__restrict__" | "__restrict" | "__const__" | "__volatile__"
                        ))
                    {
                        if self.cur.kind == TokKind::KwStatic {
                            d1009_static = Some(self.cur.span.clone());
                        }
                        self.advance();
                    }
                    let d1009_star = self.d1009_star_dim(&d1009_lb); // 🔴 `D1009` 读者
                    let d1009_nodim = !d1009_star && self.cur.kind == TokKind::RBracket;
                    // 🔴 `D1009` 读者（`static` 那一格，真源 `gcc/c/c-parser.cc:5055`/`:5065`：两句同位不同句）。
                    // 宿主的顺序是「跳完限定符 → 认 `[*]` → 问 `static` 那一格 → 才读尺寸」；
                    // 问完 `static` + `[*]` 那一格宿主把 `star_seen` 复位 ⇒ 函数定义那一臂**不叠第二句**（实测）。
                    if let Some(sp) = d1009_static.clone() {
                        if d1009_star {
                            self.d1009_static_pair(&sp, true);
                            self.d1009_had_star_dim = false;
                        } else if d1009_nodim {
                            self.d1009_static_pair(&sp, false);
                        }
                    }
                    let arr_size = if d1009_star {
                        ArraySize::Const(0)
                    } else if self.cur.kind != TokKind::RBracket {
                        let e = self.parse_expr()?;
                        self.fold_array_dim(e)
                    } else {
                        self.d861_written_unsized_size()
                    };
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    if arr_sizes.is_empty() {
                        if let ArraySize::Var(se) = &arr_size {
                            outermost_vla_dim = Some(se.clone());
                        }
                    }
                    arr_sizes.push(arr_size);
                }
                // 🔴 `D869` 判据（形参那一臂）：逐圈旗先读，折叠照旧（退化在下一段）。
                let d869_flags = self.d869_take_dim_flags(arr_sizes.len());
                self.d869_note_unsized_element(&ty, &arr_sizes, &d869_flags, true);
                // 🔴 `D1001`：`rev()` 的第一圈包的就是**标量元素**那一层 ⇒ 说明符的 qual 只落在那一圈
                // （`const int p[2][2]` 调成 `const int (*p)[2]`：元素自己是一枚带 `const` 元素的数组）。
                let mut d1001_innermost = true;
                for sz in arr_sizes.into_iter().rev() {
                    ty = if d1001_innermost
                        && !d1001_elem_quals.is_empty()
                        && !matches!(&ty, Type::Array(..))
                    {
                        Type::Array(
                            TyBox::new(crate::ast::QualType::with_quals(ty, d1001_elem_quals)),
                            sz,
                        )
                    } else {
                        Type::Array(TyBox::new(ty.into()), sz)
                    };
                    d1001_innermost = false;
                }
            }
            // 数组后缀后的属性: char *argv[] __attribute__((unused))
            self.skip_attributes();
            // 🔴 `D880` 站的**元素那一臂**（判据是 🔴 `D886` 那一格，抄本/码仍是 🟢 `D685` 那一座）：
            // 形参写下的最外层数组在下一行就退化成指针 ⇒ 这一问必须在退化之前问，退化之后
            // `struct S a[2]` 与 `struct S *a` 在 AST 里同形、分不出来。实测十四形都问、**原型也问**
            // （`G8`/`H1`/`H2`/`H13`/`H15`/`H20`/`H26`–`H29`/`H31`/`H32`/`H33`/`H34`，
            // `.work_tmp/st_d880/gcc{,2,3,4}_gnu23.log`）；落点：有名点在形参自己的标识符上
            // （`G8` 1:26、`H15` 1:33、`H31` 1:36 那一枚**嵌套**形参也算），无名点第一枚 `[`
            // （`H26` 1:26、`H27` 1:27、`H28` 1:33）。
            if matches!(&ty, Type::Array(..)) {
                if let Some(tag) = self.incomplete_array_element(&ty) {
                    let at = match &nm {
                        Some(n) => n.span.clone(),
                        None => d880_first_bracket
                            .clone()
                            .unwrap_or_else(|| param_span.clone()),
                    };
                    self.push_incomplete_element_diag(&tag, &at);
                    // 这一枚声明符已经答过 ⇒ 本座的元素那一臂给它让位（多维形参两侧都看得见）
                    self.d885_element_asked
                        .push((param_span.line, param_span.col));
                    self.d869_pending.take();
                } else {
                    // 🔴 `D869` 读者（形参那一臂）：元素那一圈写下 `[]` ⇒ 两句同落形参自己的标识符
                    // （实测 `B3`/`B4`/`B22` 1:12 = `p`、无名那一形按 🟢 `D880` 同一让位）。
                    let (d869_nm, d869_at) = match &nm {
                        Some(n) => (n.name.as_str(), n.span.clone()),
                        None => (
                            "",
                            d880_first_bracket
                                .clone()
                                .unwrap_or_else(|| param_span.clone()),
                        ),
                    };
                    self.d869_flush_ask(d869_nm, &d869_at);
                }
            }
            let d999_was_array = matches!(&ty, Type::Array(..));
            let ty = match ty {
                // 数组参数退化为指针: 包括显式数组后缀 (int arr[]) 和
                // 类型本身就是数组的 typedef (如 va_list = __va_list_tag[1])
                Type::Array(e, _) => Type::Ptr(e),
                o => o,
            };
            // 与局部变量同一口径（见 4925 行那段）：指针型的 `spec_quals` 属于**所指
            // 对象**而不是指针本身，只取 `*` 之后的 `decl_quals`。数组参数走下面
            // `d999_was_array` 那一支，恒为 NONE（`volatile int a[]` 的 volatile
            // 属于元素，不属于退化后的指针）。
            // `Param.quals` 由本地 `d999_*` 真源给出。上游那份
            // `param_spec_quals | param_decl_quals` 快照算出来后没有读者，且它依赖的两枚
            // 快照必须在递归 parse_type() 之前取（见 D999 注），放到这里是错的。
            ps.push(Param {
                ty,
                name: nm,
                // 与本座其余四臂同口径（`param_span` = 这一枚形参的**起点**）：无名形参的落点要落在
                // 类型起点上（实测 🔴 `D880` 的 `G5` 1:17、`H11` 1:18 都在那一枚 `struct` 上）。
                span: param_span.clone(),
                quals: if d999_was_array {
                    crate::ast::QualifierFlags::NONE
                } else {
                    d999_param_quals
                },
                vla_dim: outermost_vla_dim.take(),
                home: None,
                // 🔴 `D1027`：本枚类型成形点写下的 `()` 旗（`parse_type` 归途置位）。
                unproto_params: std::mem::take(&mut self.d1027_last_unproto),
            });
            if self.cur.kind == TokKind::Comma {
                self.advance();
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    self.last_variadic = true;
                    break;
                }
                continue;
            }
            if self.cur.kind == TokKind::Ellipsis {
                self.advance();
                self.last_variadic = true;
            }
            break;
        }
        self.d896_params_unspecified = false;
        Some(ps)
    }

    fn parse_block(&mut self) -> Block {
        let mut items = vec![];
        // 当前块的遮蔽重命名映射: 原名 -> 新名
        // 仅在本块有效，不进入嵌套块 (嵌套块自行处理)
        let mut shadow_map: Vec<(String, String)> = vec![];
        // 🔴 `D817`：本层块的序号（`finish_scope` 那一问按层记账/发射）。
        self.d817_block_depth += 1;
        let mut closed_by_brace = false;
        loop {
            if self.cur.kind == TokKind::RBrace || self.cur.kind == TokKind::Eof {
                closed_by_brace = true;
                break;
            }
            // Duff's device: 在 switch 体内, case/default 可能出现在嵌套块中.
            // parse_block 在此中断, 让 parse_cases 处理 case 标签.
            if self.in_switch_depth > 0
                && matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault)
            {
                self.block_ended_with_case = true;
                // 块因 case/default 提前终止: 保存本块已建立的遮蔽改名映射,
                // 使 parse_cases 后续收集的、词法上仍在同一块内的 case 体和
                // 块内共享 label 继续按本块作用域解析, 直到匹配的 '}' 被消费。
                self.duff_shadow_stack.push(std::mem::take(&mut shadow_map));
                break;
            }
            // C23 [[attributes]]: 在块级作用域出现，静默跳过
            if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                self.parse_std_attributes();
            }
            if self.cur.kind == TokKind::Ident && self.cur.text == "_Static_assert" {
                let _ = self.parse_static_assert();
            // MSVC 扩展 __pragma: 块级作用域内也接受 (无操作)
            } else if self.cur.kind == TokKind::Ident && self.cur.text == "__pragma" {
                self.advance();
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let mut depth = 1i32;
                    while depth > 0 && self.cur.kind != TokKind::Eof {
                        if self.cur.kind == TokKind::LParen {
                            depth += 1;
                        } else if self.cur.kind == TokKind::RParen {
                            depth -= 1;
                        }
                        self.advance();
                    }
                }
            } else if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                let is_stmt = self.is_attribute_stmt();
                if is_stmt {
                    // __attribute__((...)) 作为独立语句 (如 ATTRIBUTE_FALLTHROUGH)
                    match self.parse_stmt() {
                        Some(s) => items.push(BlockItem::Stmt(s)),
                        None => {
                            self.advance();
                        },
                    }
                } else if self.is_decl_start() {
                    match self.parse_decl() {
                        Some(ds) => {
                            for d in ds {
                                let (d, new_mapping) = if self.in_function {
                                    self.rename_shadow_var(d)
                                } else {
                                    (d, None)
                                };
                                let mut d = d;
                                if !shadow_map.is_empty() {
                                    Self::apply_shadow_map_decl(&mut d, &shadow_map);
                                }
                                if let Some((old, new)) = new_mapping {
                                    shadow_map.push((old, new));
                                }
                                self.hoist_block_extern(&d);
                                items.push(BlockItem::Decl(d));
                            }
                        },
                        None => {
                            self.advance();
                        },
                    }
                } else {
                    // fallback: treat as statement
                    match self.parse_stmt() {
                        Some(s) => items.push(BlockItem::Stmt(s)),
                        None => {
                            self.advance();
                        },
                    }
                }
            } else if self.is_decl_start() {
                match self.parse_decl() {
                    Some(ds) => {
                        for d in ds {
                            let (d, new_mapping) = if self.in_function {
                                self.rename_shadow_var(d)
                            } else {
                                (d, None)
                            };
                            let mut d = d;
                            if !shadow_map.is_empty() {
                                Self::apply_shadow_map_decl(&mut d, &shadow_map);
                            }
                            if let Some((old, new)) = new_mapping {
                                shadow_map.push((old, new));
                            }
                            self.hoist_block_extern(&d);
                            items.push(BlockItem::Decl(d));
                        }
                    },
                    None => {
                        self.advance();
                    },
                }
            } else {
                match self.parse_stmt() {
                    Some(mut s) => {
                        if !shadow_map.is_empty() {
                            Self::apply_shadow_map_stmt(&mut s, &shadow_map);
                        }
                        items.push(BlockItem::Stmt(s));
                    },
                    None => {
                        self.advance();
                    },
                }
            }
        }
        // 🔴 `D817`：本层作用域关闭 ⇒ 真源 `finish_scope` 的发射位（Duff 那一支的 `}` 由
        // `parse_cases` 稍后代消费，本层还没关 ⇒ 不在这里flush）。
        let this_depth = self.d817_block_depth;
        self.d817_block_depth -= 1;
        if closed_by_brace {
            self.d817_flush_nested(this_depth);
        }
        Block {
            items,
            span: self.cur.span.clone(),
        }
    }

    /// 嵌套块遮蔽重命名: 如果变量名在外层作用域已存在,
    /// 生成唯一内部名。返回 (可能重命名后的声明, 新增映射)。
    fn rename_shadow_var(&mut self, decl: Decl) -> (Decl, Option<(String, String)>) {
        if let Decl::Var(ref v) = decl {
            // extern 声明引用全局符号, 不创建新的局部变量, 不参与遮蔽重命名
            if v.is_extern {
                return (decl, None);
            }
            let name = &v.name.name;
            // 检查名字是否在外层作用域或全局作用域中存在 (即被遮蔽)
            // 非嵌套函数时 globals 未加载到 locals, 需额外检查 self.globals
            // 以确保遮蔽全局变量的局部变量被正确重命名
            let shadowed = self.locals.exists_in_outer_scopes(name)
                || self.globals.contains_key(name.as_str())
                // 语句表达式内一律取唯一名 (见 force_unique_locals)。内核
                // `runtime_const_ptr(dentry_hashtable) + runtime_const_shift_right_32(...)`
                // 里的两个 `__ret` 是通用形状：基址被 shift 结果覆盖后
                // `d_hash` 返回 `index + 8*index`，`__d_lookup` 解引用崩溃。
                // static 局部不占帧槽（按名字绑全局数据段），保持原名。
                || (self.force_unique_locals > 0 && !v.is_static);
            return self.rename_shadow_var_if(decl, shadowed);
        }
        (decl, None)
    }

    /// 判据由调用方给：块内声明查外层作用域；for-init 声明与块内变量**同层**，
    /// 必须在 `parse_decl` **之前**快照名字集（`parse_decl` 已把声明自身插进
    /// locals，事后查 `contains_key` 恒真）。判据为真时改名并返回映射。
    fn rename_shadow_var_if(
        &mut self,
        decl: Decl,
        shadowed: bool,
    ) -> (Decl, Option<(String, String)>) {
        if !shadowed {
            return (decl, None);
        }
        if let Decl::Var(ref v) = decl {
            if v.is_extern {
                return (decl, None);
            }
            let name = &v.name.name;
            // 生成唯一名
            let new_name = format!("{}__dcc_shadow_{}", name, self.shadow_counter);
            self.shadow_counter += 1;
            let old_name = name;
            // 更新当前声明的名称
            let mut v = v.clone();
            v.name.name = new_name.clone().into();
            // C11 6.2.1p7：声明符的名字在它自己的初始化式里**已经可见**。外层没有同名
            // 绑定时，初始化式里对原名的裸引用指的就是本变量自己 —— 内核 paravirt 的
            // `PVOP_CALL_ARGS`（`unsigned long __edi = __edi, __esi = __esi, …`）是最常见
            // 一处。不跟着改名，这些引用会以「自由标识符」身份活到帧规划，被
            // `collect_free_idents` 当成没声明的对象收进变量区：实测 `irqentry_exit`
            // 与 `__schedule` 各多出 `__edi/__esi/__edx/__ecx/__eax` 五格（40B），且
            // 这五格与真正的影子槽（`__edi__dcc_shadow_*`）重复计费。
            //
            // 判据严格收窄到「外层确实没有这个名字」：外层有时（`{ int x = x; }`
            // 遮蔽外层 x）保持原名解析，与既有行为一致。
            let outer_has_old = self.locals.exists_in_outer_scopes(old_name)
                || self.globals.contains_key(old_name.as_str());
            if !outer_has_old {
                let mut d = Decl::Var(v.clone());
                Self::apply_shadow_map_decl(&mut d, &[(old_name.to_string(), new_name.clone())]);
                if let Decl::Var(nv) = d {
                    v = nv;
                }
            }
            // 添加新名到 self.locals (保留旧名, 以便 lookup 不报警告)
            // shadow_map 会负责重命名后续引用
            self.locals.insert(new_name.clone(), v.ty.clone());
            return (Decl::Var(v), Some((old_name.to_string(), new_name)));
        }
        (decl, None)
    }

    /// 汇总当前所有仍打开的 Duff 块的遮蔽改名映射。
    /// 内层 (栈顶) 优先: 同名时内层块的映射覆盖外层, 与作用域遮蔽顺序一致。
    fn active_duff_map(&self) -> Vec<(String, String)> {
        let mut merged: Vec<(String, String)> = Vec::new();
        for frame in &self.duff_shadow_stack {
            for (old, new) in frame {
                if let Some(slot) = merged.iter_mut().find(|(o, _)| o == old) {
                    slot.1 = new.clone();
                } else {
                    merged.push((old.clone(), new.clone()));
                }
            }
        }
        merged
    }

    /// 应用遮蔽映射到声明 (重命名初始化表达式中的引用)
    fn apply_shadow_map_decl(decl: &mut Decl, map: &[(String, String)]) {
        if let Decl::Var(v) = decl {
            if let Some(init) = &mut v.init {
                Self::apply_shadow_map_expr(init, map);
            }
        }
    }

    /// 收集块内声明的所有变量名 (含 extern, 不含 static local 全局定义).
    /// 用于在向内层块传播 shadow_map 时过滤掉被本块遮蔽的映射.
    fn collect_block_declared_names(items: &[BlockItem]) -> std::collections::HashSet<String> {
        let mut names = std::collections::HashSet::new();
        for item in items {
            match item {
                BlockItem::Decl(Decl::Var(v)) => {
                    // extern 声明也会遮蔽外层同名变量 (引用全局而非外层 local)
                    names.insert(v.name.name.to_string());
                },
                BlockItem::Decl(Decl::StructDef(sd)) => {
                    names.insert(sd.name.name.to_string());
                },
                BlockItem::Decl(Decl::UnionDef(ud)) => {
                    names.insert(ud.name.name.to_string());
                },
                BlockItem::Decl(Decl::EnumDef(ed)) => {
                    names.insert(ed.name.name.to_string());
                },
                BlockItem::Stmt(stmt) => {
                    // 递归进入嵌套语句 (块、循环、if 等) 收集声明
                    names.extend(Self::collect_stmt_declared_names(stmt));
                },
                _ => {},
            }
        }
        names
    }

    fn collect_stmt_declared_names(stmt: &Stmt) -> std::collections::HashSet<String> {
        let mut names = std::collections::HashSet::new();
        match stmt {
            Stmt::Block { b, .. } => {
                names.extend(Self::collect_block_declared_names(&b.items));
            },
            Stmt::If { then_, else_, .. } => {
                names.extend(Self::collect_stmt_declared_names(then_));
                if let Some(e) = else_ {
                    names.extend(Self::collect_stmt_declared_names(e));
                }
            },
            Stmt::While { body, .. } | Stmt::Do { body, .. } => {
                names.extend(Self::collect_stmt_declared_names(body));
            },
            Stmt::For { init, body, .. } => {
                if let Some(s) = init {
                    names.extend(Self::collect_stmt_declared_names(s));
                }
                names.extend(Self::collect_stmt_declared_names(body));
            },
            Stmt::Switch { cases, .. } => {
                for case in cases {
                    names.extend(Self::collect_block_declared_names(&case.body.items));
                }
            },
            Stmt::Label { stmt, .. } => {
                names.extend(Self::collect_stmt_declared_names(stmt));
            },
            _ => {},
        }
        names
    }

    /// 应用遮蔽映射到语句
    fn apply_shadow_map_stmt(stmt: &mut Stmt, map: &[(String, String)]) {
        match stmt {
            Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Stmt::Block { b, .. } => {
                // 嵌套块的 parse_block 有独立的 shadow_map (从空开始),
                // 不会继承外层 shadow_map. 因此必须在此显式传播.
                // 但本块可能声明了同名变量 (含 extern), 这些声明会遮蔽
                // 外层变量 — 必须过滤掉被本块遮蔽的映射, 否则会错误地
                // 把 extern 声明/引用也重命名为外层 shadow 名.
                let local_names = Self::collect_block_declared_names(&b.items);
                let filtered_map: Vec<(String, String)> = map
                    .iter()
                    .filter(|(old, _)| !local_names.contains(old))
                    .cloned()
                    .collect();
                for item in &mut b.items {
                    match item {
                        BlockItem::Stmt(s) => Self::apply_shadow_map_stmt(s, &filtered_map),
                        BlockItem::Decl(d) => Self::apply_shadow_map_decl(d, &filtered_map),
                    }
                }
            },
            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::apply_shadow_map_expr(cond, map);
                Self::apply_shadow_map_stmt(then_, map);
                if let Some(e) = else_ {
                    Self::apply_shadow_map_stmt(e, map);
                }
            },
            Stmt::While { cond, body, .. } | Stmt::Do { cond, body, .. } => {
                Self::apply_shadow_map_expr(cond, map);
                Self::apply_shadow_map_stmt(body, map);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(s) = init {
                    Self::apply_shadow_map_stmt(s, map);
                }
                if let Some(e) = cond {
                    Self::apply_shadow_map_expr(e, map);
                }
                if let Some(e) = step {
                    Self::apply_shadow_map_expr(e, map);
                }
                Self::apply_shadow_map_stmt(body, map);
            },
            Stmt::Switch { expr, cases, .. } => {
                Self::apply_shadow_map_expr(expr, map);
                for case in cases {
                    let local_names = Self::collect_block_declared_names(&case.body.items);
                    let filtered_map: Vec<(String, String)> = map
                        .iter()
                        .filter(|(old, _)| !local_names.contains(old))
                        .cloned()
                        .collect();
                    for item in &mut case.body.items {
                        match item {
                            BlockItem::Stmt(s) => Self::apply_shadow_map_stmt(s, &filtered_map),
                            BlockItem::Decl(d) => Self::apply_shadow_map_decl(d, &filtered_map),
                        }
                    }
                }
            },
            Stmt::Goto { .. }
            | Stmt::Continue { .. }
            | Stmt::Break { .. }
            | Stmt::Return { val: None, .. } => {},
            // asm goto 的操作数也是表达式，同样可能引用本作用域（尤其语句表达式内由
            // `force_unique_locals` 改名的）局部。漏掉这一臂，旧名会以自由标识符身份
            // 活到帧规划，被 `collect_free_idents` 收进变量区、分到一个从不写入的槽
            // ——实测 `futex_get_value_locked` 从 `-0x98(%r13)` 读用户指针，每次取用户
            // 内存都 fault 进慢路径，proc-maps-race 在 #115 上 3/3 超时。
            Stmt::AsmGoto { data, .. } => {
                let crate::ast::AsmGotoPayload {
                    outputs, inputs, ..
                } = &mut **data;
                for o in outputs {
                    Self::apply_shadow_map_expr(o, map);
                }
                for i in inputs {
                    Self::apply_shadow_map_expr(i, map);
                }
            },
            Stmt::GotoIndirect { expr, .. } => Self::apply_shadow_map_expr(expr, map),
            Stmt::Label { stmt, .. } => {
                Self::apply_shadow_map_stmt(stmt, map);
            },
            _ => {},
        }
    }

    /// 应用遮蔽映射到表达式 (重命名 Expr::Ident 引用)
    fn apply_shadow_map_expr(expr: &mut Expr, map: &[(String, String)]) {
        match expr {
            Expr::Ident { name, .. } => {
                for (old, new) in map {
                    if name.name == *old {
                        name.name = new.clone().into();
                        break;
                    }
                }
            },
            Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } | Expr::Comma { l, r, .. } => {
                Self::apply_shadow_map_expr(l, map);
                Self::apply_shadow_map_expr(r, map);
            },
            Expr::Call { callee, args, .. } => {
                Self::apply_shadow_map_expr(callee, map);
                for arg in args {
                    Self::apply_shadow_map_expr(arg, map);
                }
            },
            Expr::Unary { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::Cast { e, .. } | Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::Deref { e, .. } | Expr::AddrOf { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::Index { arr, idx, .. } => {
                Self::apply_shadow_map_expr(arr, map);
                Self::apply_shadow_map_expr(idx, map);
            },
            Expr::Member { expr, .. } => {
                Self::apply_shadow_map_expr(expr, map);
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::apply_shadow_map_expr(cond, map);
                Self::apply_shadow_map_expr(then_, map);
                Self::apply_shadow_map_expr(else_, map);
            },
            Expr::InitList { inits, .. } => {
                for init in inits {
                    match init {
                        InitItem::Expr(e) => Self::apply_shadow_map_expr(e, map),
                        InitItem::Designated {
                            value, designator, ..
                        } => {
                            Self::apply_shadow_map_expr(value, map);
                            // Also handle index expressions in designators
                            Self::apply_shadow_map_designator(designator, map);
                        },
                    }
                }
            },
            Expr::StmtExpr { block, .. } => {
                for item in &mut block.items {
                    match item {
                        BlockItem::Stmt(s) => Self::apply_shadow_map_stmt(s, map),
                        BlockItem::Decl(d) => Self::apply_shadow_map_decl(d, map),
                    }
                }
            },
            Expr::VaArg { ap, .. } => {
                Self::apply_shadow_map_expr(ap, map);
            },
            Expr::AsmExpr { data, .. } => {
                let crate::ast::AsmPayload {
                    outputs, inputs, ..
                } = &mut **data;
                for o in outputs {
                    Self::apply_shadow_map_expr(o, map);
                }
                for i in inputs {
                    Self::apply_shadow_map_expr(i, map);
                }
            },
            Expr::Real { e, .. } | Expr::Imag { e, .. } => {
                Self::apply_shadow_map_expr(e, map);
            },
            Expr::CompoundLit { inits, .. } => {
                for init in inits {
                    match init {
                        InitItem::Expr(e) => Self::apply_shadow_map_expr(e, map),
                        InitItem::Designated { value, .. } => {
                            Self::apply_shadow_map_expr(value, map);
                        },
                    }
                }
            },
            _ => {},
        }
    }

    /// 应用遮蔽映射到设计符中的索引表达式
    fn apply_shadow_map_designator(designator: &mut Designator, map: &[(String, String)]) {
        match designator {
            Designator::Index(e) => Self::apply_shadow_map_expr(e, map),
            Designator::Range(l, r) => {
                Self::apply_shadow_map_expr(l, map);
                Self::apply_shadow_map_expr(r, map);
            },
            Designator::Chain(items) => {
                for item in items {
                    Self::apply_shadow_map_designator(item, map);
                }
            },
            Designator::Field(_) => {},
        }
    }

    fn resolve_nonnull_params(params: &[Param], attrs: &ParsedAttrs) -> Vec<usize> {
        let Some(requested) = &attrs.nonnull_params else {
            return Vec::new();
        };
        if requested.is_empty() {
            return params
                .iter()
                .enumerate()
                .filter(|(_, p)| matches!(&p.ty, Type::Ptr(_)))
                .map(|(index, _)| index)
                .collect();
        }
        let mut indices: Vec<usize> = requested
            .iter()
            .copied()
            .filter(|index| {
                params
                    .get(*index)
                    .is_some_and(|p| matches!(&p.ty, Type::Ptr(_)))
            })
            .collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    }

    /// 属性里的数值实参：可以是字面量，也可以是**常量表达式**。必须是常量表达式：
    /// `include/acpi/acoutput.h` 的 `ACPI_PRINTF_LIKE(c)` 展开成
    /// `__attribute__((format(printf, 6, (6) + 1)))`，旧写法只认裸数字，于是第三个参数
    /// 读到 `6` 就停（`+ 1` 被后面的扫尾循环丢掉）⇒「第一个变参」的下标退化成格式串自己，
    /// 每一条转换说明符都比错一格：实测 `drivers/acpi/acpica/dswstate.o` 19 条 W0003
    /// （`%X` 拿到 `const char *`），而同一行里 `%p`/`%s` 因为类型巧合没报错。
    /// 全树这类误报共 ~350 条（ACPI 自带的 `acpi_debug_print`/`acpi_error`/`acpi_os_printf` 等）。
    fn attr_uint_arg(&mut self) -> Option<u32> {
        // 收集本槽的 token 文本直到 `,` 或 `)`（深度 0），拼成表达式后折叠。
        // 不用 `parse_expr_bp`：它在属性上下文里只吃到了第一个操作数（实测
        // `format(printf, 6, 6+1)` 折成 6 而非 7，而括号版 `(6)+1` 倒是能读），
        // 而拼文本再折叠对两种写法都给同一个答案（复用内联汇编位移那套判据，
        // 不另建第二个算术子集）。
        let mut text = String::new();
        let mut depth = 0usize;
        while !matches!(self.cur.kind, TokKind::Eof) {
            match self.cur.kind {
                TokKind::Comma | TokKind::RParen if depth == 0 => break,
                TokKind::LParen => {
                    depth += 1;
                    text.push('(');
                },
                TokKind::RParen => {
                    depth = depth.saturating_sub(1);
                    text.push(')');
                },
                _ => text.push_str(&self.cur.text),
            }
            self.advance();
        }
        if text.trim().is_empty() {
            return None;
        }
        let v = crate::codegen::x86_64::Codegen::eval_pure_numeric_arith(&text)?;
        u32::try_from(v).ok()
    }

    fn is_type_start(&self) -> bool {
        matches!(
            self.cur.kind,
            TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwLong
                | TokKind::KwVoid
                | TokKind::KwShort
                | TokKind::KwUnsigned
                | TokKind::KwSigned
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwStruct
                | TokKind::KwUnion
                | TokKind::KwEnum
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwInline
                | TokKind::KwRegister
                | TokKind::KwAuto
                | TokKind::KwTypedef
                | TokKind::KwAtomic
                // D676 [C99 6.8.1/5 + GCC 实测]: `restrict` 与 const/volatile/_Atomic 同族，
                // 是 type qualifier，块作用域那条「这是声明还是表达式」的分流必须以它起手。
                // 修前实测：`typedef int *ip; void h (void) { __restrict ip lx = 0; }`
                // gcc 收、dcc `E0006 expected expression, got KwRestrict`（**合法程序被拒**），
                // 而 `void g (void) { __restrict int lx; }` 两侧同拒却**问的不是同一件事**
                // （gcc: `invalid use of 'restrict'`，dcc: 同一句 E0006）——
                // 那一形撞在起始表上，永远走不到 `D668` 那座。
                // `const` / `volatile` / `_Atomic` 同位起手实测两侧同收（电池 p1/p2/p5），
                // 缺的就是这一类 ⇒ 起始表补一类，本站不动那张表的其它条目。
                | TokKind::KwRestrict
                | TokKind::KwFract
                | TokKind::KwAccum
                | TokKind::KwComplex
                | TokKind::KwImaginary
                | TokKind::KwDecimal32
                | TokKind::KwDecimal64
                | TokKind::KwDecimal128
                | TokKind::KwBool
                | TokKind::KwChar8
                | TokKind::KwChar16
                | TokKind::KwChar32
                | TokKind::KwInt128
                | TokKind::KwUInt128
        ) || (self.cur.kind == TokKind::Ident
            // 局部变量遮蔽 typedef: 若同名局部变量存在，不应视为类型起始
            && !self.locals.contains_key(&self.cur.text)
            // __seg_fs / __seg_gs / __seg_cs / __seg_ds / __seg_es / __seg_ss
            // 出现在类型最前 (如 `sizeof(__seg_gs int)`), 是类型起始.
            // __attribute__ 出现在类型之前 (如函数参数中
            // `__attribute__((vector_size(16))) int t`),
            // 也是类型起始; 否则 parse_params 会误判为 K&R 参数名.
            && (matches!(
                self.cur.text.as_str(),
                "__seg_fs"
                    | "__seg_gs"
                    | "__seg_cs"
                    | "__seg_ds"
                    | "__seg_es"
                    | "__seg_ss"
                    | "__attribute__"
            ) || Self::is_type_specifier_ident(&self.cur.text, &self.typedefs, self.opts.is_c23)))
    }

    /// 检查在 `unsigned` 被消费后, 当前 token 是否是可扩展类型的关键字.
    /// 用于判断 `unsigned` 是完整类型 (`unsigned x`) 还是类型前缀 (`unsigned char`).
    fn is_peek_type_start_after_unsigned(&self) -> bool {
        matches!(
            self.cur.kind,
            TokKind::KwChar
                | TokKind::KwInt
                | TokKind::KwShort
                | TokKind::KwLong
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwRestrict
                | TokKind::KwSigned
                | TokKind::KwUnsigned
                | TokKind::KwComplex
                | TokKind::KwImaginary
                | TokKind::KwInt128
                | TokKind::KwUInt128
        )
    }

    /// 检查当前 `__attribute__` 是独立语句还是声明前缀.
    /// 通过前瞻: 跳过 __attribute__((...)) 后检查后续 token.
    /// 若后续是 `;` 或语句上下文, 返回 true (独立语句).
    /// 若后续是 extern/static/typedef/类型关键字等, 返回 false (声明).
    fn is_attribute_stmt(&self) -> bool {
        // 计算当前 __attribute__ token 在源码中的字节偏移.
        // self.cur.span.line/col 是 1-based.
        let src = &self.lex.src;
        let target_line = self.cur.span.line as usize;
        let mut p = self
            .src_line_starts
            .get(target_line.saturating_sub(1))
            .copied()
            .unwrap_or(0) as usize;
        // p 现在指向目标行的起始, 加上 col-1 得到 token 起始位置
        p += (self.cur.span.col as usize).saturating_sub(1);
        // 跳过 __attribute__
        while p < src.len() && ((src[p] as char).is_ascii_alphanumeric() || src[p] == b'_') {
            p += 1;
        }
        // 跳过空白
        while p < src.len() && (src[p] as char).is_ascii_whitespace() {
            p += 1;
        }
        // 应该看到 ((
        if p + 1 < src.len() && src[p] == b'(' && src[p + 1] == b'(' {
            p += 2;
            let mut depth = 2i32;
            while p < src.len() && depth > 0 {
                if src[p] == b'(' {
                    depth += 1;
                } else if src[p] == b')' {
                    depth -= 1;
                }
                p += 1;
            }
            // 跳过空白
            while p < src.len() && (src[p] as char).is_ascii_whitespace() {
                p += 1;
            }
            // 检查后续字符
            if p < src.len() {
                let ch = src[p] as char;
                // `;` 表示独立语句
                if ch == ';' {
                    return true;
                }
                // `{` 表示独立语句 (do-while 宏等)
                if ch == '{' {
                    return true;
                }
                // 字母/下划线: 检查是否是声明关键字
                if ch.is_ascii_alphabetic() || ch == '_' {
                    let start = p;
                    while p < src.len() && (src[p] as char).is_ascii_alphanumeric()
                        || (p < src.len() && src[p] == b'_')
                    {
                        p += 1;
                    }
                    let word = std::str::from_utf8(&src[start..p]).unwrap_or("");
                    // 声明关键字 => 不是独立语句
                    return !matches!(
                        word,
                        "extern"
                            | "static"
                            | "typedef"
                            | "register"
                            | "inline"
                            | "void"
                            | "int"
                            | "char"
                            | "float"
                            | "double"
                            | "struct"
                            | "union"
                            | "enum"
                            | "const"
                            | "volatile"
                            | "unsigned"
                            | "signed"
                            | "long"
                            | "short"
                            | "_Bool"
                            | "bool"
                            | "__extension__"
                    );
                }
                // 其他字符 (如 `*`, `(` 等) => 可能是声明
                return false;
            }
        }
        // 默认: 作为语句处理
        true
    }

    /// 声明上下文允许把 `unknown_type value` 交给 parse_type 产生精确诊断，
    /// 但表达式中的 `(value * other)` 不能因此被误判为类型名。
    fn is_decl_start(&self) -> bool {
        // __attribute__: 在语句起始位置永远是声明 (gcc 扩展). 例如
        // 内核 BUILD_BUG_ON 宏展开: do { __attribute__((__noreturn__))
        // extern void f(void) __attribute__((__error__("..."))); ... } while (0)
        // 若不识别 __attribute__ 为声明起始, 解析器会落入 expression 分支
        // 而报 "expected ';', got KwExtern".
        if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            return true;
        }
        // 🔴 `D897`：语句位的 `名子 :` 是 **label**，就算这枚名子是 typedef 名也算 —— label 活在名词空间
        // 的另一格里。实测 15 形两档同读（`.work_tmp/st_d897/forms.tsv` 的 A1-A6/A12/A13/B8/B10/B11/
        // C2/D3/D7/D8）：`typedef int T; int f(void){ T: return 1; }` gcc `rc=0` **落产物**，本站从前
        // 交 `1:30 expected identifier, got Colon`、`rc=1` 不落产物 ⇒ 过拒真程序。住址：块派发先问
        // `is_decl_start()`（`is_type_start()` 不看后面的 token），因此还没走到 `parse_stmt` 的 label 臂
        // 就被读成声明。值位那一面不许动：`return T;` gcc 交 `expected expression before ‘T’`
        // （🟢 `D862` 那句，实测 D1 两档逐字同）。
        if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::Colon {
            return false;
        }
        // C11/C23 static_assert: 声明上下文 (parse_decl 中求值并丢弃)
        // `D796`：这一枚闸门原先也把非 C23 的 `static_assert` 报成「声明起始」⇒ 实测
        // `int static_assert; void f(void){ static_assert = 1; }` gcc `rc=0` 而本站 `rc=1`（过拒真程序）。
        if self.d796_static_assert_ahead() {
            return true;
        }
        // `D764`：`_Alignas(...)` 在块作用域也是**说明符**，不是表达式起始 —— 实测
        // `void f(void) { _Alignas(8) int v; }` gcc `rc=0` 收，本站旧形把它当隐式声明的函数名，
        // 一句 `expected ‘;’, got KwInt` 把真程序判死。
        if self.cur.kind == TokKind::Ident
            && (self.cur.text == "_Alignas" || (self.opts.is_c23 && self.cur.text == "alignas"))
        {
            return true;
        }
        self.is_type_start()
            || (self.cur.kind == TokKind::Ident
                && self.cur.text != "_Generic"
                && self.cur.text != "nullptr"
                // 局部变量遮蔽 typedef 时不应视为声明起始
                && !self.locals.contains_key(&self.cur.text)
                && Self::is_type_specifier_ident(&self.cur.text, &self.typedefs, self.opts.is_c23)
                && matches!(self.peek.kind, TokKind::Ident | TokKind::Star))
    }

    fn is_peek_type_start(&self) -> bool {
        matches!(
            self.peek.kind,
            TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwLong
                | TokKind::KwVoid
                | TokKind::KwShort
                | TokKind::KwUnsigned
                | TokKind::KwSigned
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwStruct
                | TokKind::KwUnion
                | TokKind::KwEnum
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwInline
                | TokKind::KwRegister
                | TokKind::KwAuto
                | TokKind::KwTypedef
                | TokKind::KwAtomic
                | TokKind::KwFract
                | TokKind::KwAccum
                | TokKind::KwComplex
                | TokKind::KwImaginary
                | TokKind::KwDecimal32
                | TokKind::KwDecimal64
                | TokKind::KwDecimal128
                | TokKind::KwBool
                | TokKind::KwChar8
                | TokKind::KwChar16
                | TokKind::KwChar32
                | TokKind::KwInt128
                | TokKind::KwUInt128
        ) || (self.peek.kind == TokKind::Ident
            // __seg_fs / __seg_gs / __seg_cs / __seg_ds / __seg_es / __seg_ss
            // 在类型最前 (sizeof/Alignof 等), 应识别为 peek 类型起始.
            && (matches!(
                self.peek.text.as_str(),
                "__seg_fs"
                    | "__seg_gs"
                    | "__seg_cs"
                    | "__seg_ds"
                    | "__seg_es"
                    | "__seg_ss"
            ) || Self::is_type_specifier_ident(&self.peek.text, &self.typedefs, self.opts.is_c23)))
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        let sp = self.cur.span.clone();
        match self.cur.kind {
            // case/default 在嵌套语句中出现 (如 switch 内 if 中的 case):
            // 作为空语句处理, switch 的 parse_cases/parse_cases_no_brace
            // 会在外层收集实际的 case 标签.
            TokKind::KwCase => {
                // 🔴 `D912`：`case` 落在 switch 之外 ⇒ gcc `case label not within a switch statement`
                // 落在那一枚 `case` 自己（实测 `S2` 1:16、多行形 `V4` 4:3）。switch 体内的**嵌套块**里
                // 写 case 不算出格（实测 `S4`/`S6` 两侧都收）⇒ 判据是 switch 的深度，不是块的深度。
                if self.in_switch_depth == 0 {
                    let sp0 = self.cur.span.clone();
                    self.diags.push(Diagnostic::err(
                        "E1171",
                        "case label not within a switch statement",
                        sp0,
                    ));
                }
                self.advance();
                let _low = self.parse_expr();
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    let _hi = self.parse_expr();
                }
                let _ = self.expect(TokKind::Colon, "':'");
                if matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault) {
                    return self.parse_stmt();
                }
                // 返回空语句作为占位
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::KwDefault => {
                // 🔴 `D912`：`default` 那一面 gcc 换一句 `‘default’ label not within a switch statement`
                // （实测 `S1` 1:16、`S5` 1:22、`S7` 1:28、多行形 `V3` 3:5 ⇒ 落点同样是关键字自己）。
                if self.in_switch_depth == 0 {
                    let sp0 = self.cur.span.clone();
                    self.diags.push(Diagnostic::err(
                        "E1170",
                        "‘default’ label not within a switch statement",
                        sp0,
                    ));
                }
                self.advance();
                let _ = self.expect(TokKind::Colon, "':'");
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::KwReturn => {
                self.advance();
                // 🔴 `D1005`：值自己解析报错 ⇒ 它是错误恢复折出来的节点（宿主的
                // `error_mark_node`），宿主不再对这枚值问类别转换。在 `parse_expr` 两侧各读一次
                // errorcount，判据只在「值解析期间新增」那一格上成立。
                let d1005_err_before = self
                    .diags
                    .iter()
                    .filter(|d| d.sev == crate::diagnostics::Severity::Error)
                    .count();
                let val = if self.cur.kind != TokKind::Semi {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                let d1005_val_failed = self
                    .diags
                    .iter()
                    .filter(|d| d.sev == crate::diagnostics::Severity::Error)
                    .count()
                    > d1005_err_before;
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                // 🔴 `D863`：本臂先前造完 `Stmt::Return` 一句不问 ⇒ 带值进 void、无值进非 void 两侧都收（假收）。
                self.d863_check_return(&val, &sp);
                // 🔴 `D1003`：非 void 函数吃一枚 void 值 ⇒ ①那一句落**值**位（与 🟢 `D863` 两问各一枚）。
                self.d1003_ask_return(&val);
                // 🔴 `D1005`：`ic_return` 那一问（与上面「般配」两问各一枚判据）。
                self.d1005_ask_return(&val, d1005_val_failed);
                Some(Stmt::Return { val, span: sp })
            },
            TokKind::Semi => {
                self.advance();
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::LBrace => {
                self.advance();
                // C11 6.2.1: 嵌套块引入新作用域
                // 使用 push/pop 代替 clone/restore, 消除 O(vars) 克隆
                self.locals.push_scope();
                let b = self.parse_block();
                if self.block_ended_with_case {
                    // Duff's device: 块因 case/default 而提前终止.
                    // 不消费 '}' (留给 parse_cases 处理).
                    // Scope 必须保留, 直到 parse_cases 消费此 '}' 时再 pop,
                    // 否则 case body { VdbeCursor *pC; ... } 声明的局部变量
                    // 会被过早销毁, 后续 pC->xxx 查找失败退化为 int.
                    self.block_ended_with_case = false;
                    self.pending_close_brace += 1;
                    // 收尾表与 pending_close_brace 一一对应; 是否属于某个 if 的
                    // then 分支由 KwIf 分支事后回填 (见 `duff_close_fixups`)。
                    self.duff_close_fixups.push(None);
                    Some(Stmt::Block { b, span: sp })
                } else {
                    self.locals.pop_scope();
                    if !self.expect(TokKind::RBrace, "'}'") {
                        return None;
                    }
                    Some(Stmt::Block { b, span: sp })
                }
            },
            TokKind::KwIf => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let cond = self.parse_expr()?;
                // 🔴 `D1003`：①族真值那一臂（`if (g())`／`while (g())`／`do … while (g())`）。
                self.d1003_ask_ignored(&cond);
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                let p0 = self.pending_close_brace;
                let then_ = Box::new(self.parse_stmt()?);
                // `if (c) { fallthrough; case X: ... } else ...`：case 标签落在
                // then 块里，块在 case 处提前终止（Duff 机制），此刻 token 是
                // case 而不是 else —— else 还在 case 体之后。推迟到 parse_cases
                // 消费该块 '}' 时再解析，这里先在对应的收尾表项上登记本 if
                // （表顶 = 最后压入 = 最外层块 = 本 then 块）。
                let then_ended_with_case = self.pending_close_brace > p0;
                if then_ended_with_case {
                    let skip = format!("__dcc_duff_skip_{}", self.shadow_counter);
                    self.shadow_counter += 1;
                    if let Some(slot) = self.duff_close_fixups.last_mut() {
                        *slot = Some((sp.clone(), skip));
                    }
                }
                let else_ = if !then_ended_with_case && self.cur.kind == TokKind::KwElse {
                    self.advance();
                    Some(Box::new(self.parse_stmt()?))
                } else {
                    None
                };
                Some(Stmt::If {
                    cond,
                    then_,
                    else_,
                    span: sp,
                })
            },
            TokKind::KwWhile => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let cond = self.parse_expr()?;
                // 🔴 `D1003`：①族真值那一臂（`if (g())`／`while (g())`／`do … while (g())`）。
                self.d1003_ask_ignored(&cond);
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // 循环深度在这里加/减：`break`/`continue` 的判据只有这一个来源。
                self.in_loop_depth += 1;
                let body = self.parse_stmt();
                self.in_loop_depth -= 1;
                Some(Stmt::While {
                    cond,
                    body: Box::new(body?),
                    span: sp,
                })
            },
            TokKind::KwDo => {
                self.advance();
                self.in_loop_depth += 1;
                let do_body = self.parse_stmt();
                self.in_loop_depth -= 1;
                let body = Box::new(do_body?);
                if !self.expect(TokKind::KwWhile, "'while'") {
                    return None;
                }
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let cond = self.parse_expr()?;
                // 🔴 `D1003`：①族真值那一臂（`if (g())`／`while (g())`／`do … while (g())`）。
                self.d1003_ask_ignored(&cond);
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Do {
                    body,
                    cond,
                    span: sp,
                })
            },
            TokKind::KwFor => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                // 🔴 `D864`：C89/GNU89 档里 `for` 的 init 声明本身非法（实测宿主 gcc 15.3.0 在
                // `-std=c89`/`-std=gnu89`/`-std=iso9899:1990` 三档同判、`-fpermissive` **不降**它，
                // `c99` 起收）。逐枚各一句（实测同一函数两枚 for 交两句），伴句只配全 TU 第一句，
                // 落点是那一枚 `for` 自己的 token（实测 `void f(void){ for (int i = 0; i < 2; i++) {} }`
                // ⇒ `1:15`、`void f(void) { for (int i = 0;;) {} }` ⇒ `1:16` ⇒ 不是 `int` 那一枚）。
                if self.opts.c89_mode && self.is_decl_start() {
                    let at = sp.clone();
                    self.diags.push(Diagnostic::err(
                        "E1157",
                        "‘for’ loop initial declarations are only allowed in C99 or C11 mode",
                        at.clone(),
                    ));
                    if !self.d864_note_spent {
                        self.d864_note_spent = true;
                        self.diags.push(Diagnostic::note(
                            "N0002",
                            "use option ‘-std=c99’, ‘-std=gnu99’, ‘-std=c11’ or ‘-std=gnu11’ to compile your code",
                            at,
                        ));
                    }
                }
                // 🔴 `D828`：`for` 的 init 声明只活到这一条语句结束（C99 6.8.5.3，实测宿主 gcc 15.3.0
                // `int f(void){ for (int i = 0; i < 3; i++) {} return i; }` 交
                // `‘i’ undeclared (first use in this function)`、`rc=1` 不落产物）。从前这一圈没闭合 ⇒ 体内
                // 声明的名字泄到体外，本站整条收。作用域要覆盖 cond/step/body，出体才弹。
                self.locals.push_scope();
                // C99 6.8.5.3：for-init 的声明有自己的作用域，循环结束就消失。
                // 没有这层作用域时，前一个 `for (int i…)` 的 `i` 留在 locals 里，
                // 同一个块里后一个 `for (int i…)` 会被误判为遮蔽而改名。
                self.locals.push_scope();
                // for-init 里的声明与块内声明一样要参与遮蔽重命名。
                // 现场（7.1 内核 `scoped_guard`）：宏把它展开成
                // `for (CLASS(_name, scope)(args), *done = NULL; ...)`，内外层
                // 两个守卫都叫 `scope`。块内声明有 rename_shadow_var 兜住，
                // for-init 没有 ⇒ 两个 `scope` 共用一帧槽（var_map 以名字索引），
                // 内层 spinlock 守卫覆写外层 mutex 守卫，外层清理时把 spinlock
                // 指针当 mutex 解，真正的 mm->mm_cid.mutex 永不释放：
                // `clone3`/`do_exit` 全部阻塞在 sched_mm_cid_fork/exit。
                // 映射只覆盖 cond/step/body —— 这正是 C 的 for-init 作用域。
                let mut init_shadow: Vec<(String, String)> = Vec::new();
                let init = if self.cur.kind == TokKind::Semi {
                    self.advance();
                    None
                } else if self.is_decl_start() {
                    // 快照：parse_decl 会把新声明插进 locals，必须在它之前记录
                    // 「这个块里已经有什么名字」，否则遮蔽判据对自身恒真。
                    let pre_names = self.locals.all_keys();
                    let dsp = self.cur.span.clone(); // 与 parse_stmt 的声明块同 span
                    let ds = self.parse_decl()?;
                    let mut items = Vec::new();
                    for d in ds {
                        let shadowed = match &d {
                            Decl::Var(v) => {
                                !v.is_extern
                                    && (pre_names.contains(v.name.name.as_str())
                                        || self.globals.contains_key(v.name.name.as_str())
                                        || (self.force_unique_locals > 0 && !v.is_static))
                            },
                            _ => false,
                        };
                        let (d, new_mapping) = if self.in_function {
                            self.rename_shadow_var_if(d, shadowed)
                        } else {
                            (d, None)
                        };
                        let mut d = d;
                        if !init_shadow.is_empty() {
                            Self::apply_shadow_map_decl(&mut d, &init_shadow);
                        }
                        if let Some((old, new)) = new_mapping {
                            init_shadow.push((old, new));
                        }
                        items.push(BlockItem::Decl(d));
                    }
                    Some(Box::new(Stmt::Block {
                        b: Block {
                            items,
                            span: dsp.clone(),
                        },
                        span: dsp,
                    }))
                } else {
                    Some(Box::new(self.parse_stmt()?))
                };
                let mut cond = if self.cur.kind == TokKind::Semi {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                if !self.expect(TokKind::Semi, "';'") {
                    self.locals.pop_scope();
                    return None;
                }
                // 🔴 `D1003`：①族真值臂的第四枚读者（实测 `for (;g();)` ⇒ 1:34 = 条件自己）。
                if let Some(d1003_c) = &cond {
                    let d1003_c = d1003_c.clone();
                    self.d1003_ask_ignored(&d1003_c);
                }
                let mut step = if self.cur.kind == TokKind::RParen {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                if !self.expect(TokKind::RParen, "')'") {
                    self.locals.pop_scope();
                    return None;
                }
                self.in_loop_depth += 1;
                let for_body = self.parse_stmt();
                self.in_loop_depth -= 1;
                let mut body = Box::new(for_body?);
                self.locals.pop_scope();
                if !init_shadow.is_empty() {
                    if let Some(e) = cond.as_mut() {
                        Self::apply_shadow_map_expr(e, &init_shadow);
                    }
                    if let Some(e) = step.as_mut() {
                        Self::apply_shadow_map_expr(e, &init_shadow);
                    }
                    Self::apply_shadow_map_stmt(&mut body, &init_shadow);
                }
                Some(Stmt::For {
                    init,
                    cond: cond.map(Box::new),
                    step: step.map(Box::new),
                    body,
                    span: sp,
                })
            },
            TokKind::KwBreak => {
                // gcc `break statement not within loop or switch`（落点是 `break` 关键字
                // 自己）。switch 里合法 ⇒ 判据是「循环深度 + switch 深度」。
                if self.in_loop_depth == 0 && self.in_switch_depth == 0 {
                    let at = self.cur.span.clone();
                    self.diags.push(Diagnostic::err(
                        "E1209",
                        "break statement not within loop or switch",
                        at,
                    ));
                }
                self.advance();
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Break { span: sp })
            },
            TokKind::KwContinue => {
                // gcc `continue statement not within a loop`：switch 不算循环。
                if self.in_loop_depth == 0 {
                    let at = self.cur.span.clone();
                    self.diags.push(Diagnostic::err(
                        "E1210",
                        "continue statement not within a loop",
                        at,
                    ));
                }
                self.advance();
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Continue { span: sp })
            },
            TokKind::KwSwitch => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                let expr = self.parse_expr()?;
                // 🔴 `D1011` 读者：量的类型不是整数 ⇒ 一句，落点是**量自己**的起点
                // （实测 `W23` 1:36 = `g()`、`S1` 1:22 = `1.5`、`S6` 1:42 = 聚合体名子）。
                let qty = expr.ty();
                if !self.d1011_switch_quantity_is_integer(&qty) {
                    let at = Self::d879_expr_span(&expr);
                    self.d1011_emit(at);
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LBrace {
                    self.advance();
                    self.in_switch_depth += 1;
                    let (cases, prelude) = self.parse_cases();
                    self.in_switch_depth -= 1;
                    if !self.expect(TokKind::RBrace, "'}'") {
                        return None;
                    }
                    Some(Stmt::Switch {
                        expr,
                        cases,
                        prelude,
                        span: sp,
                    })
                } else {
                    // 🔴 `D912`：不带花括号那一支的体**整条**都在 switch 的深度窗口里（prelude 由
                    // `parse_cases_no_brace` 交回来，发射位在 `emit/stmt.rs` 的分派链之后）。
                    self.in_switch_depth += 1;
                    let (cases, prelude) = self.parse_cases_no_brace();
                    self.in_switch_depth -= 1;
                    Some(Stmt::Switch {
                        expr,
                        cases,
                        prelude,
                        span: sp,
                    })
                }
            },
            TokKind::KwGoto => {
                self.advance();
                // goto *expr: 间接跳转 (GCC 扩展)
                if self.cur.kind == TokKind::Star {
                    self.advance();
                    let expr = self.parse_expr()?;
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    Some(Stmt::GotoIndirect {
                        expr: Box::new(expr),
                        span: sp,
                    })
                } else {
                    let t = self.parse_ident()?;
                    self.d911_note_label_use(&t.name, &t.span);
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    Some(Stmt::Goto {
                        target: t,
                        span: sp,
                    })
                }
            },
            // __attribute__((...)) 作为独立语句: 跳过属性和后续分号.
            // GCC 代码中常用 __attribute__((fallthrough)); 标记 switch case 贯穿.
            TokKind::Ident if self.cur.text == "__attribute__" => {
                self.skip_attributes();
                if self.cur.kind == TokKind::Semi {
                    self.advance();
                }
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            // asm goto 语句；普通 asm 在同 arm 内走 parse_expr
            TokKind::Ident if matches!(self.cur.text.as_str(), "__asm__" | "__asm" | "asm") => {
                if self.probe_asm_goto() {
                    self.advance(); // asm
                    self.skip_asm_qualifiers();
                    self.advance(); // goto
                    self.skip_asm_qualifiers();
                    // asm goto is always volatile per GCC semantics
                    if self.cur.kind != TokKind::LParen {
                        self.err_here("E0001", "expected '(' after asm goto", None);
                        return None;
                    }
                    self.advance(); // (
                                    // 解析汇编字符串
                    let mut asm_str = String::new();
                    while self.cur.kind == TokKind::StringLit {
                        asm_str.push_str(&Self::decode_string_literal(&self.cur.text));
                        self.advance();
                    }
                    // 解析 : outputs : inputs : clobbers : goto_labels
                    let mut outputs = vec![];
                    let mut output_names = vec![];
                    let mut output_constraints = vec![];
                    let mut inputs = vec![];
                    let mut input_names = vec![];
                    let mut input_constraints = vec![];
                    let mut clobbers = vec![];
                    let mut goto_labels = vec![];
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        let (o, n, c) = self.parse_asm_operand_list();
                        outputs = o;
                        output_names = n;
                        output_constraints = c;
                    }
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        let (o, n, c) = self.parse_asm_operand_list();
                        inputs = o;
                        input_names = n;
                        input_constraints = c;
                    }
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        clobbers = self.parse_asm_clobber_list();
                    }
                    if self.cur.kind == TokKind::Colon {
                        self.advance();
                        goto_labels = self.parse_asm_label_list();
                    }
                    // 诊断: 检查 asm 模板中引用的标签是否都在 goto label 列表中。
                    // 越界/缺失保持 W0004 warning，不阻断后续解析。
                    self.validate_asm_goto_labels(
                        &asm_str,
                        &goto_labels,
                        outputs.len() + inputs.len(),
                    );
                    // 语义校验: 约束前缀/重名/类型匹配/占位符数量
                    self.validate_asm_semantics(
                        &asm_str,
                        &outputs,
                        &output_names,
                        &output_constraints,
                        &inputs,
                        &input_names,
                        &input_constraints,
                        &sp,
                    );
                    if self.cur.kind == TokKind::RParen {
                        self.advance();
                    }
                    if self.cur.kind == TokKind::Semi {
                        self.advance();
                    }
                    Some(Stmt::AsmGoto {
                        data: Box::new(crate::ast::AsmGotoPayload {
                            asm_str,
                            outputs,
                            output_names,
                            output_constraints,
                            inputs,
                            input_names,
                            input_constraints,
                            clobbers,
                            goto_labels,
                            volatile: true, // asm goto is always volatile
                        }),
                        span: sp,
                    })
                } else {
                    // 🔴 `D1017`：这一臂的 asm 站在**语句开头** ⇒ 合法（实测 `G9`–`G11` 四档
                    // `rc=0` 落产物）。旗只吃一枚 token：`parse_unary` 那一臂读走即清 ⇒
                    // 汇编操作数里再套一枚 asm 仍按表达式位问。
                    self.d1017_asm_stmt = true;
                    let d1017_e = self.parse_expr();
                    self.d1017_asm_stmt = false;
                    let e = d1017_e?;
                    self.check_nodiscard_call(&e);
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    Some(Stmt::Expr { e, span: sp })
                }
            },
            // GNU 扩展: `__label__ name;` 块内局部 label 声明 (可多个, 逗号分隔)。
            // 声明本身无运行时代码; 后面的 goto 由 Stmt::Goto 处理。
            TokKind::Ident if self.cur.text == "__label__" => {
                self.advance();
                loop {
                    let nm = self.parse_ident()?;
                    self.d911_declare_block_label(&nm.name);
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                    } else {
                        break;
                    }
                }
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Expr {
                    e: Expr::Int {
                        v: 0,
                        span: sp.clone(),
                        ty: int_t(),
                    },
                    span: sp,
                })
            },
            TokKind::Ident if self.peek.kind == TokKind::Colon => {
                let nm = self.parse_ident()?;
                self.d911_note_label_def(&nm.name, &nm.span);
                self.advance();
                // switch 内 `label: case X:`：标签后直接跟 case/default
                if matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault | TokKind::RBrace) {
                    Some(Stmt::Label {
                        name: nm,
                        stmt: Box::new(Stmt::Block {
                            b: Block {
                                items: vec![],
                                span: sp.clone(),
                            },
                            span: sp.clone(),
                        }),
                        span: sp,
                    })
                } else {
                    Some(Stmt::Label {
                        name: nm,
                        stmt: Box::new(self.parse_stmt()?),
                        span: sp,
                    })
                }
            },
            _ if self.is_decl_start() => {
                let ds = self.parse_decl()?;
                let items = ds.into_iter().map(BlockItem::Decl).collect();
                Some(Stmt::Block {
                    b: Block {
                        items,
                        span: sp.clone(),
                    },
                    span: sp,
                })
            },
            _ => {
                let e = self.parse_expr()?;
                // C23 [[nodiscard]]: 调用结果被丢弃时发射警告
                self.check_nodiscard_call(&e);
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                Some(Stmt::Expr { e, span: sp })
            },
        }
    }
}
