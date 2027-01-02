impl<'a> Parser<'a> {
    /// 迭代处理 (* 链: 从内到外构建函数指针类型.
    /// 替代递归实现,避免深层嵌套导致栈溢出.
    /// star_stack: 收集到的每层 (* 的 (ty, attrs), 栈底是最外层, 栈顶是最内层
    fn process_star_chain_iterative(
        &mut self,
        mut ty: Type,
        mut attrs: ParsedAttrs,
        storage: StorageClass,
        _star_stack: Vec<(Type, ParsedAttrs)>,
    ) -> Option<Vec<Decl>> {
        // 先检查是否有额外 * 层: (**name), (***name) 等
        let mut extra_stars = 0;
        while self.cur.kind == TokKind::Star {
            self.advance();
            extra_stars += 1;
            self.skip_ptr_qualifiers();
        }
        // 括号包名字
        // 🔴 `D1007`：`(*(*(f(void))))(void)` 这类双 `(*` 链里，包名字的括号**同样**
        // 能带参数表（与 `parse_func_ptr_inner_inner` 的 6670 那一臂同一形状）。旧路径
        // 在这里直接 `expect(')')` ⇒ `expected ')', got LParen` 过拒真程序（C10 四档实测）。
        let mut d1007_group_params: Option<Vec<Param>> = None;
        let mut d1007_group_variadic = false;
        // C 允许声明符中的名字用额外括号包裹；名字还可以带数组后缀
        // `(*(name[N]))[M]`（名字是数组，元素类型由 `*` 与括号外后缀构成）。
        // 内核现场: drivers/media/usb/gspca/spca508.c:1339
        //   static const u16 (*(init_data_tb[]))[2] = { ... };
        // 旧代码在 `(` name 之后直接 expect `)`，遇到 `[` 报 E0001。
        // 名字数组是声明符的最外层 direct-declarator，维度留到 decl_ty
        // 构造完成后统一包上去。
        let mut name_array_dims: Vec<ArraySize> = Vec::new();
        let name = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
            self.advance(); // (
            let id = self.parse_ident()?;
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
                let _ = self.expect(TokKind::RBracket, "']'");
                name_array_dims.push(sz);
            }
            // 🔴 `D1007`：组里那一枚 declarator **自己也能带参数表** ——
            // `int (*(f(void)))(void);` 的 `(` f `(void)` `)`。站上之前只认
            // `( name )` ⇒ 停在 `expected ')', got LParen`（过拒真程序）。
            if self.cur.kind == TokKind::LParen {
                self.advance(); // 组内参数表的 (
                let ps = self.parse_params()?;
                d1007_group_variadic = self.last_variadic;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                d1007_group_params = Some(ps);
            }
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            id
        } else {
            self.parse_ident()?
        };
        // 🔴 `D1007` 第二臂：组里的参数表是**函数自己的形参**。下面会把 `ty` 折成
        // 被指向函数的形状 ⇒ 先把「折之前」的基类型与后面的外层参数表收好，
        // 定义收尾要用它们算 f 的返回类型。
        let mut d1007_base_ty: Option<Type> = None;
        let mut d1007_outer_params: Option<Vec<Param>> = None;
        if let Some(ps) = d1007_group_params.clone() {
            d1007_base_ty = Some(ty.clone());
            ty =
                Type::Func(TyBox::new(ty.into()), ps.iter().map(|p| p.ty.clone().into()).collect());
            // 🔴 `D1020` 读者②（组里那枚名字那一臂）：组的参数表之后**紧跟第二枚 `(`**（不是 `)`）
            // ⇒ 这一枚名字建出来的返回值位是函数。实测 `int (*(g(void))(int));` 宿主 1:8 点组里的
            // `g`；而 `int (*(f(void)))(void)` 那一形组后紧跟 `)` ⇒ 合法（🟢 `D1007` 正面），不许问。
            if self.cur.kind == TokKind::LParen {
                self.d1020_emit(&name.name, name.span.clone());
                self.d1020_eat_paren_group();
            }
        }
        // (*name)(params): 函数指针变量，名字后直接是 ) 而非 (
        // 例如: void (*(*x)(void))(float) 中的内层 (*x)
        if self.cur.kind == TokKind::RParen {
            self.advance(); // 关闭 (*name)
                            // 收集数组后缀
            let mut array_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                self.advance();
                let d1009_star = self.d1009_star_dim(&d1009_lb); // 🔴 `D1009` 读者
                let sz = if d1009_star {
                    ArraySize::Const(0)
                } else if self.cur.kind != TokKind::RBracket {
                    let e = self.parse_expr()?;
                    self.fold_array_dim(e)
                } else {
                    self.d861_written_unsized_size()
                };
                self.expect(TokKind::RBracket, "']'");
                array_sizes.push(sz);
            }
            // 构造类型: 数组后缀属于被指向类型
            // int (*a)[N] → Ptr(Array(int, N))
            // 注意: ty 此时不含 Ptr (* 在括号内已被消费)
            // 需要构造 Ptr(Array(ty, N))
            let mut decl_ty = if !array_sizes.is_empty() {
                let mut base = ty.clone();
                let d869_flags = self.d869_take_dim_flags(array_sizes.len());
                self.d869_note_unsized_element(&base, &array_sizes, &d869_flags, true);
                for sz in array_sizes.into_iter().rev() {
                    base = Type::Array(TyBox::new(base.into()), sz);
                }
                // extra_stars 属于被指向类型层面
                for _ in 0..extra_stars {
                    base = Type::Ptr(TyBox::new(base.into()));
                }
                // 包裹指针: (*name) 中的 * 表示结果是 Ptr(...)
                Type::Ptr(TyBox::new(base.into()))
            } else {
                ty.clone()
            };
            // 🔴 `D869` 读者（`int (*p)[3][];` 那一臂）：实测两句同落 1:7 = 括号里的名子。
            if self.d869_pending.is_some() {
                self.d869_flush_ask(&name.name, &name.span);
            }
            // 函数参数列表 (如果后面是 ( 而非 ) 或 ,)
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params()?;
                d1007_outer_params = Some(params.clone());
                self.expect(TokKind::RParen, "')'");
                // 🔴 `D1027`：`()` 归途旗记到本枚（组内函数指针对象 `(*name)(params)`）。
                self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                let func_ty = Type::Func(
                    TyBox::new(decl_ty.clone().into()),
                    params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                decl_ty = Type::Ptr(TyBox::new(func_ty.into()));
            }
            // 额外的 * 层: (**fn5) 中的第二个 * 添加额外的指针层
            for _ in 0..extra_stars {
                decl_ty = Type::Ptr(TyBox::new(decl_ty.into()));
            }
            // 🔴 `D1007` 第二臂：组里有参数表 ⇒ 这枚名字是**函数**；后面是 `{` 就是函数
            // 定义（不是函数指针对象声明）。旧路径在这里把 f 注册成 `Decl::Var` ⇒ 遇到
            // `{` 交 «expected ';'» 过拒真程序（`C2`/`C5`/`C12`/`C13`/`C14` 四档实测）。
            // 声明臂（组参数表 + `;`）一律照旧走下面的 `Decl::Var` ⇒ 零回归。
            if let (Some(ps), Some(base)) = (d1007_group_params.as_ref(), d1007_base_ty.as_ref()) {
                if self.cur.kind == TokKind::LBrace {
                    // 组参数表 + `{` ⇒ **函数定义**，不是函数指针对象声明
                    // (`C2`/`C5`/`C10`/`C13` 四档实测)。此刻 decl_ty / 外层参数表
                    // 描述的是「指向被指函数的指针」= f 的返回类型。
                    let ret_ty = if let Some(op) = d1007_outer_params.as_ref() {
                        Type::Ptr(TyBox::new(
                            Type::Func(
                                TyBox::new(base.clone().into()),
                                op.iter().map(|p| p.ty.clone().into()).collect(),
                            )
                            .into(),
                        ))
                    } else {
                        Type::Ptr(TyBox::new(base.clone().into()))
                    };
                    return self.d1007_finish_group_def(
                        name,
                        ret_ty,
                        ps.clone(),
                        attrs,
                        storage,
                        d1007_group_variadic,
                    );
                }
            }
            // 名字自带的数组后缀: (*(name[N]))[M] 的 `name[N]` 是最外层
            for sz in std::mem::take(&mut name_array_dims).into_iter().rev() {
                decl_ty = Type::Array(TyBox::new(decl_ty.into()), sz);
            }
            // 注册变量
            self.locals.insert(name.name.to_string(), decl_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.to_string(), decl_ty.clone());
            }
            attrs.merge(self.parse_attributes());
            let d719_paren_asm = self.skip_asm_label().is_some();
            // D692 读者（括号声明符那一臂）：`struct S (*fp)[3];` 的元素那一格。
            // 这一臂折出来的是 `Ptr(Array(…))`，而探针本来就要钻 `Ptr`
            //（`D685` 那一课的 W5：成员位同一形状 gcc 也交那一句）。
            let d692_sp = name.span.clone();
            let d692_nm = name.name;
            let d692_init = self.cur.kind == TokKind::Assign;
            // D688 读者（括号声明符臂）：`auto int (*fp)(void);` 一句、落在 `fp` 上。
            self.ask_file_scope_auto(&d692_nm, &d692_sp, false);
            // D719 读者（括号声明符那一臂）：register int (*fp)(void); 一句、落点指括号里的名字。
            self.ask_file_scope_register(
                &d692_nm,
                &d692_sp,
                RegisterDeclSite::Object,
                d719_paren_asm,
                storage,
            );
            self.ask_object_storage_size(
                &decl_ty,
                &d692_nm,
                &d692_sp,
                storage.is_extern,
                d692_init,
            );
            // 🔴 `D861` 读者（括号声明符那一臂）：同前两臂。
            self.d861_record_written_unsized(&d692_nm, &decl_ty, d692_init);
            let init = if self.cur.kind == TokKind::Assign {
                self.advance();
                let d730_e = self.parse_expr_bp(2)?;
                Some(Self::d730_unwrap_direct_compound_lit(d730_e, &decl_ty, false))
            } else {
                None
            };
            // 经括号声明符构造的数组（`static const u16 (*(tb[]))[2] = {…}`、
            // 以及 `(*name[])[N]` 一类）要按初始化器补齐不完整维度。
            // 不补的话对象尺寸与 sizeof 都是 0（实测 sizeof=0，而 gcc 给 16）；
            // 与 6862 那支的推导保持一致，并同步重新登记符号表。
            decl_ty = crate::ast::deduce_incomplete_array_dim(decl_ty, init.as_ref());
            self.locals.insert(name.name.to_string(), decl_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.to_string(), decl_ty.clone());
            }
            if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            let sp = name.span.clone();
            self.leave_recursion();
            return Some(vec![Decl::Var(Box::new(VarDecl {
                ty: decl_ty,
                name,
                init,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: attrs.section,
                alignment: attrs.alignment,
                is_weak: attrs.is_weak,
                visibility: attrs.visibility,
                is_unused: attrs.is_unused,
                register_name: attrs.register_name,
                home: None,
                cleanup_fn: attrs.cleanup_fn,
                is_thread_local: storage.is_thread_local,
                no_sanitize: attrs.no_sanitize.clone(),
                alias_name: attrs.alias_name.clone(),
                copy_fn: attrs.copy_fn.clone(),
                is_retain: attrs.is_retain,
                is_used_attr: attrs.is_used,
                quals: self.d742_decl_quals_with(attrs.is_constexpr),
                addr_space: self.spec_addr_space,
                tls_model: attrs.tls_model.clone(),
                asm_label: attrs.asm_label.clone(),
            }))]);
        }
        // (*name(params)): 返回指针的函数
        // (*name(params1))(params2): 返回函数指针的函数
        // (*name)(params) / (*name[N])(params): 函数指针（数组）
        if self.cur.kind == TokKind::LParen {
            self.advance();
            let inner_params = self.parse_params()?;
            // `f` 自己的形参是否是变参：必须在解析**第二个**参数表之前抓住，
            // 否则 `self.last_variadic` 此时已经是被指向函数（params2）的结论。
            let inner_variadic = self.last_variadic;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            // 关闭 (*...) 分组
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            // 外层函数参数列表 (params2)
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let outer_params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // `int *(*f(params1)(params2)` 这个形状里：
                //   params1 是 **f 自己的形参**；
                //   params2 属于**被指向的那个函数**，它是返回类型的一部分。
                // 旧代码把两个列表用反了（拿 params2 当 f 的形参、把 params1 塑进
                // 被指向函数），于是 `f` 看起来不收参数：调用点传的参数没人接，
                // 体里读 `init` 只能靠发射期懒注册拿到一个 Int 猜的栈槽。
                // 实测（与 gcc 对拍）：`int *(*f(int init))(void) { val = init; … }`
                // gcc rc=0、dcc rc=1（修前旧二进制也是 rc=1）。
                let pointed_func = Type::Func(
                    TyBox::new(ty.clone().into()),
                    outer_params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                let ret_ty = Type::Ptr(TyBox::new(pointed_func.into()));
                // `f` 自己的类型也要登进 globals：只有一层参数表那条分支会做这件事
                // （见下面 `(*name(params))` 那一支），两支不对称的话，函数名被当值用
                // 时（`(void)make_fnptr;`）解析器认不出它是个函数，只能退到
                // `var_offset` 的兜底路径——给一个函数分配**对象**栈槽。
                let self_func_ty = Type::Func(
                    TyBox::new(ret_ty.clone().into()),
                    inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                if !self.in_function {
                    self.globals.insert(name.name.to_string(), self_func_ty);
                }
                attrs.merge(self.parse_attributes());
                self.skip_asm_label();
                self.locals.load_globals(&self.globals);
                self.in_function = true;
                let saved_func = self.current_function.replace(name.name.to_string());
                let saved_d863 = self.d863_ret.replace((ret_ty.clone(), name.span.clone()));
                for p in &inner_params {
                    if let Some(nm) = &p.name {
                        self.locals.insert(nm.name.to_string(), p.ty.clone());
                    }
                }

                // Store forward declaration alignment if not present
                // (similar to parse_top_stmt at line 3873-3877)
                self.func_alignments
                    .entry(name.name.to_string())
                    .or_insert(attrs.alignment.unwrap_or(8).max(1));
                let body = if self.cur.kind == TokKind::LBrace {
                    self.advance();
                    let b = self.parse_block();
                    if !self.expect(TokKind::RBrace, "'}'") {
                        return None;
                    }
                    Some(b)
                } else {
                    if !self.expect(TokKind::Semi, "';' or '{'") {
                        return None;
                    }
                    None
                };
                attrs.merge(self.parse_attributes());
                self.locals.load_globals(&self.globals);
                self.in_function = false;
                self.current_function = saved_func;
                self.d863_ret = saved_d863;
                let sp = name.span.clone();
                self.leave_recursion();

                // Pre-compute alignment before moving `name`
                let resolved_alignment = Some(
                    self.func_alignments
                        .get(name.name.as_str())
                        .map(|&forward_align| {
                            let def_align = attrs.alignment.unwrap_or(8).max(1);
                            // Prefer larger alignment
                            forward_align.max(def_align)
                        })
                        .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
                );

                // D688 读者（函数那一臂）：`auto void f(void);` 一句、落在 `f` 上；
                // 函数**定义**那一格 gcc 交的是 warning（`function definition declared ‘auto’`）⇒ 不问。
                self.ask_file_scope_auto(&name.name, &sp, true);
                // D719 读者（函数定义那一臂）：register int f(void){…} ⇒ 第三句、落点指名字。
                self.ask_file_scope_register(
                    &name.name,
                    &sp,
                    RegisterDeclSite::FuncDef,
                    false,
                    storage,
                );
                return Some(vec![Decl::Func(Box::new(FuncDecl {
                    ret_ty,
                    name,
                    nonnull_params: Self::resolve_nonnull_params(&inner_params, &attrs),
                    params: inner_params,
                    body,
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: resolved_alignment,
                    is_weak: attrs.is_weak,
                    visibility: attrs.visibility,
                    is_unused: attrs.is_unused,
                    is_cold: attrs.is_cold,
                    is_hot: attrs.is_hot,
                    is_noinline: attrs.is_noinline,
                    is_always_inline: attrs.is_always_inline,
                    is_inline: attrs.is_inline,
                    is_variadic: inner_variadic,
                    is_constructor: attrs.is_constructor,
                    is_destructor: attrs.is_destructor,
                    alias_name: attrs.alias_name.clone().or(attrs.copy_fn.clone()),
                    is_nested: false,
                    upvars: vec![],
                    is_old_style: false,
                    format_kind: attrs.format_kind,
                    format_string_idx: attrs.format_string_idx,
                    format_first_arg: attrs.format_first_arg,
                    no_sanitize: attrs.no_sanitize.clone(),
                    target_clones: attrs.target_clones.clone(),
                    returns_nonnull: attrs.returns_nonnull,
                    ctor_priority: attrs.ctor_priority,
                    dtor_priority: attrs.dtor_priority,
                    is_retain: attrs.is_retain,
                    is_used_attr: attrs.is_used,
                    is_flatten: attrs.is_flatten,
                    error_msg: attrs.error_msg.clone(),
                    warning_msg: attrs.warning_msg.clone(),
                    deprecated_msg: attrs.deprecated_msg.clone(),
                    ifunc_resolver: attrs.ifunc_resolver.clone(),
                    asm_output_template: attrs.asm_output_template.clone(),
                    is_global: attrs.is_global,
                    is_device: attrs.is_device,
                    is_host: attrs.is_host,
                    is_naked: attrs.is_naked,
                    is_noreturn: attrs.is_noreturn,
                    is_pure: attrs.is_pure,
                    is_const_attr: attrs.is_const_attr,
                    returns_twice: attrs.returns_twice,
                    no_instrument: attrs.no_instrument,
                    is_malloc: attrs.is_malloc,
                    malloc_dealloc: attrs.malloc_dealloc.clone(),
                    malloc_dealloc_argno: attrs.malloc_dealloc_argno,
                    alloc_size: attrs.alloc_size,
                    assume_aligned: attrs.assume_aligned,
                    warn_unused_result: attrs.warn_unused_result,
                    is_sentinel: attrs.is_sentinel,
                    format_arg_idx: attrs.format_arg_idx,
                    is_nodiscard: attrs.is_nodiscard,
                    asm_label: attrs.asm_label.clone(),
                }))]);
            }
            // (*name(params)) — 返回指针的函数，无外层参数表。
            // `(*name(params))[N]` 的返回类型是「指向 T[N] 的指针」：
            //   `static const u16 (*vc5_hdmi_find_yuv_csc_coeffs(...))[4]`
            // （drivers/gpu/drm/vc4/vc4_hdmi.c）。旧实现不看 `[`，直接期待
            // `;`/`{`，报 E0001 并把函数体当成文件作用域代码。
            let ret_base = if self.cur.kind == TokKind::LBracket {
                self.parse_array_suffix(ty.clone())
            } else {
                ty.clone()
            };
            let ptr_ty = Type::Ptr(TyBox::new(ret_base.into()));
            let func_ty = Type::Func(
                TyBox::new(ptr_ty.clone().into()),
                inner_params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            attrs.merge(self.parse_attributes());
            self.skip_asm_label();
            if !self.in_function {
                self.globals.insert(name.name.to_string(), func_ty.clone());
            }
            // Store forward declaration alignment (similar to other paths)
            self.func_alignments
                .entry(name.name.to_string())
                .or_insert(attrs.alignment.unwrap_or(8).max(1));
            let body = if self.cur.kind == TokKind::LBrace {
                self.advance();
                self.locals.load_globals(&self.globals);
                self.in_function = true;
                let saved_func = self.current_function.replace(name.name.to_string());
                let saved_d863 = self.d863_ret.replace((ptr_ty.clone(), name.span.clone()));
                for p in &inner_params {
                    if let Some(nm) = &p.name {
                        self.locals.insert(nm.name.to_string(), p.ty.clone());
                    }
                }
                let b = self.parse_block();
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                self.locals.load_globals(&self.globals);
                self.in_function = false;
                self.current_function = saved_func;
                self.d863_ret = saved_d863;
                Some(b)
            } else {
                if !self.expect(TokKind::Semi, "';' or '{'") {
                    return None;
                }
                None
            };
            let sp = name.span.clone();
            self.leave_recursion();

            // Pre-compute alignment before moving `name`
            let resolved_alignment = Some(
                self.func_alignments
                    .get(name.name.as_str())
                    .map(|&forward_align| {
                        let def_align = attrs.alignment.unwrap_or(8).max(1);
                        // Prefer larger alignment
                        forward_align.max(def_align)
                    })
                    .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
            );

            // D688 读者（函数那一臂）：`auto void f(void);` 一句、落在 `f` 上；
            // 函数**定义**那一格 gcc 交的是 warning（`function definition declared ‘auto’`）⇒ 不问。
            self.ask_file_scope_auto(&name.name, &sp, true);
            // D719 读者（函数定义那一臂）：register int f(void){…} ⇒ 第三句、落点指名字。
            self.ask_file_scope_register(
                &name.name,
                &sp,
                RegisterDeclSite::FuncDef,
                false,
                storage,
            );
            return Some(vec![Decl::Func(Box::new(FuncDecl {
                ret_ty: ptr_ty,
                name,
                nonnull_params: Self::resolve_nonnull_params(&inner_params, &attrs),
                params: inner_params,
                body,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: attrs.section,
                alignment: resolved_alignment,
                is_weak: attrs.is_weak,
                visibility: attrs.visibility,
                is_unused: attrs.is_unused,
                is_cold: attrs.is_cold,
                is_hot: attrs.is_hot,
                is_noinline: attrs.is_noinline,
                is_always_inline: attrs.is_always_inline,
                is_inline: attrs.is_inline,
                is_variadic: self.last_variadic,
                is_constructor: attrs.is_constructor,
                is_destructor: attrs.is_destructor,
                alias_name: attrs.alias_name.clone().or(attrs.copy_fn.clone()),
                is_nested: false,
                upvars: vec![],
                is_old_style: false,
                format_kind: attrs.format_kind,
                format_string_idx: attrs.format_string_idx,
                format_first_arg: attrs.format_first_arg,
                no_sanitize: attrs.no_sanitize.clone(),
                target_clones: attrs.target_clones.clone(),
                returns_nonnull: attrs.returns_nonnull,
                ctor_priority: attrs.ctor_priority,
                dtor_priority: attrs.dtor_priority,
                is_retain: attrs.is_retain,
                is_used_attr: attrs.is_used,
                is_flatten: attrs.is_flatten,
                error_msg: attrs.error_msg.clone(),
                warning_msg: attrs.warning_msg.clone(),
                deprecated_msg: attrs.deprecated_msg.clone(),
                ifunc_resolver: attrs.ifunc_resolver.clone(),
                asm_output_template: attrs.asm_output_template.clone(),
                is_global: attrs.is_global,
                is_device: attrs.is_device,
                is_host: attrs.is_host,
                is_naked: attrs.is_naked,
                is_noreturn: attrs.is_noreturn,
                is_pure: attrs.is_pure,
                is_const_attr: attrs.is_const_attr,
                returns_twice: attrs.returns_twice,
                no_instrument: attrs.no_instrument,
                is_malloc: attrs.is_malloc,
                malloc_dealloc: attrs.malloc_dealloc.clone(),
                malloc_dealloc_argno: attrs.malloc_dealloc_argno,
                alloc_size: attrs.alloc_size,
                assume_aligned: attrs.assume_aligned,
                warn_unused_result: attrs.warn_unused_result,
                is_sentinel: attrs.is_sentinel,
                format_arg_idx: attrs.format_arg_idx,
                is_nodiscard: attrs.is_nodiscard,
                asm_label: attrs.asm_label.clone(),
            }))]);
        }
        // 标准函数指针变量: type (*name)(params) 或 type (*name[N])(params)
        let array_sizes = {
            let mut sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                self.advance();
                let d1009_star = self.d1009_star_dim(&d1009_lb); // 🔴 `D1009` 读者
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
                sizes.push(arr_size);
            }
            sizes
        };
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        // 处理 `(*name)[N]` 形式: 指向数组的指针 (局部变量)
        // 例如: pmd_t (*early_pgts)[512] = ...;
        let outer_array_sizes = {
            let mut sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                self.advance();
                let d1009_star = self.d1009_star_dim(&d1009_lb); // 🔴 `D1009` 读者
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
                sizes.push(arr_size);
            }
            sizes
        };
        if self.cur.kind == TokKind::LParen {
            self.advance();
            let params = self.parse_params()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            let func_ty = Type::Func(
                TyBox::new(ty.clone().into()),
                params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            let mut ptr_ty = Type::Ptr(TyBox::new(func_ty.into()));
            // 🔴 `D1027`：`()` 归途旗记到本枚（函数指针数组参数）。
            self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
            let d869_flags = self.d869_take_dim_flags(array_sizes.len());
            self.d869_note_unsized_element(&ptr_ty, &array_sizes, &d869_flags, true);
            for sz in array_sizes.into_iter().rev() {
                ptr_ty = Type::Array(TyBox::new(ptr_ty.into()), sz);
            }
            // 🔴 `D869` 读者（函数指针数组那一臂）：同上，两句落名子位。
            if self.d869_pending.is_some() {
                self.d869_flush_ask(&name.name, &name.span);
            }
            attrs.merge(self.parse_attributes());
            self.skip_asm_label();
            self.locals.insert(name.name.to_string(), ptr_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.to_string(), ptr_ty.clone());
            }
            let init = if self.cur.kind == TokKind::Assign {
                self.advance();
                Some(self.parse_expr_bp(2)?)
            } else {
                None
            };
            // 经括号声明符构造的数组（`static int (*ext[])(sqlite3*) = {…}`）同样要按
            // 初始化器补维度。5957 那次登记用的是推导前（Const(0)）的类型，这里推导完
            // 再登记一次，让符号表与 VarDecl 持同一个类型 —— 否则存储尺寸与 sizeof 分叉。
            ptr_ty = crate::ast::deduce_incomplete_array_dim(ptr_ty, init.as_ref());
            self.locals.insert(name.name.to_string(), ptr_ty.clone());
            if !self.in_function {
                self.globals.insert(name.name.to_string(), ptr_ty.clone());
            }
            // 多声明符支持: int (*b)(), (*c)();
            // 只在不是多声明符（下一个 token 不是逗号）时才消费分号
            if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            let sp = name.span.clone();
            self.leave_recursion();
            return Some(vec![Decl::Var(Box::new(VarDecl {
                ty: ptr_ty,
                name,
                init,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: attrs.section,
                alignment: attrs.alignment,
                is_weak: attrs.is_weak,
                visibility: attrs.visibility,
                is_unused: attrs.is_unused,
                register_name: attrs.register_name,
                home: None,
                cleanup_fn: attrs.cleanup_fn,
                is_thread_local: storage.is_thread_local,
                no_sanitize: attrs.no_sanitize.clone(),
                alias_name: attrs.alias_name.clone(),
                copy_fn: attrs.copy_fn.clone(),
                is_retain: attrs.is_retain,
                is_used_attr: attrs.is_used,
                quals: self.d742_decl_quals_with(attrs.is_constexpr),
                addr_space: self.spec_addr_space,
                tls_model: attrs.tls_model.clone(),
                asm_label: attrs.asm_label.clone(),
            }))]);
        }
        // 不是函数指针, 只是带括号的声明符 (罕见)
        // 处理 `(*name)[N]` 形式: 指向数组的指针
        attrs.merge(self.parse_attributes());
        self.skip_asm_label();
        let mut ptr_ty = if !outer_array_sizes.is_empty() {
            // 先构造内层数组类型: Array(ty, N1, N2, ...)
            let mut inner_ty = ty;
            let d869_flags = self.d869_take_dim_flags(outer_array_sizes.len());
            self.d869_note_unsized_element(&inner_ty, &outer_array_sizes, &d869_flags, true);
            for sz in outer_array_sizes.into_iter().rev() {
                inner_ty = Type::Array(TyBox::new(inner_ty.into()), sz);
            }
            // 然后构造指针类型: Ptr(inner_array)
            Type::Ptr(TyBox::new(inner_ty.into()))
        } else {
            Type::Ptr(TyBox::new(ty.into()))
        };
        // 括号**内**的维度（`int (*ap[])[2]` 里那个 `[]`）说的是“ap 本身是数组”，必须套
        // 在 Ptr 外面。旧实现把它丢了，ap 被当成一个指针：`sizeof(ap)/sizeof(ap[0])` 得 1
        // 而不是 2，从第 2 个元素起读到的是相邻内存。
        for sz in array_sizes.into_iter().rev() {
            ptr_ty = Type::Array(TyBox::new(ptr_ty.into()), sz);
        }
        let init = if self.cur.kind == TokKind::Assign {
            self.advance();
            Some(self.parse_expr_bp(2)?)
        } else {
            None
        };
        // 与函数指针分支同理：按初始化器补不完整维度，并把这个类型同步登记到符号表。
        ptr_ty = crate::ast::deduce_incomplete_array_dim(ptr_ty, init.as_ref());
        self.locals.insert(name.name.to_string(), ptr_ty.clone());
        if !self.in_function {
            self.globals.insert(name.name.to_string(), ptr_ty.clone());
        }
        if !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        let sp = name.span.clone();
        Some(vec![Decl::Var(Box::new(VarDecl {
            ty: ptr_ty,
            name,
            init,
            span: sp,
            is_extern: storage.is_extern,
            is_static: storage.is_static,
            section: attrs.section,
            alignment: attrs.alignment,
            is_weak: attrs.is_weak,
            visibility: attrs.visibility,
            is_unused: attrs.is_unused,
            register_name: attrs.register_name,
            home: None,
            cleanup_fn: attrs.cleanup_fn,
            is_thread_local: storage.is_thread_local,
            no_sanitize: attrs.no_sanitize.clone(),
            alias_name: attrs.alias_name.clone(),
            copy_fn: attrs.copy_fn.clone(),
            is_retain: attrs.is_retain,
            is_used_attr: attrs.is_used,
            quals: self.d742_decl_quals_with(attrs.is_constexpr),
            addr_space: self.spec_addr_space,
            tls_model: attrs.tls_model.clone(),
            asm_label: attrs.asm_label.clone(),
        }))])
    }

    fn parse_decl_specifiers(&mut self) -> Option<Type> {
        let ty = self.parse_type_mode(true)?;
        // 🔴 `D937` 住址①第二处：`void`/`_Bool`/`char8_t`/tag 那几枚类型说明符在第二圈里**立刻 `break`**
        // （有的整条 tag 路径自己 `return`），于是那一族的存储类尾巴从没被这一圈看见 ——
        // 实测 `void typedef g;`（gcc 六档 `rc=0` 落产物）与 `enum E typedef g;`、
        // `struct S { int a; } typedef S;` 三形本站全留在流上当名字位读。
        // 这一位是**声明**的出口（`specifiers_only` 为 `true` 的那一条路），类型名位
        // （`parse_type` ⇒ `parse_type_mode(false)`）不走这里 ⇒  casting `(void) x` 那种语境不被波及。
        // 推导位（`auto x = 1;`、`__auto_type`）那一形**不在这条出口的路上**：类型已经在
        // `parse_type_mode` 里早退交出去了，串尾若还有说明符，gcc 问的是那一族的句子
        //（实测 `auto _Thread_local int x;` ⇒ gcc 只一句 `‘_Thread_local’ used with ‘auto’`，
        // 残差另登 ⚪ `D722`）⇒ 排水在那一形会把后面的类型说明符留在流上、多两三句自家话。
        if !self.decl_auto_type {
            while self.d937_take_scspec_after_type() || self.d941_take_quals_ahead_of_scspec() {}
        }
        Some(ty)
    }

    /// 🔴 `D941`：`void const typedef g;` 那一族 —— 限定符夹在**已经在第二圈里 `break` 的那几枚类型**
    /// （`void`/`_Bool`/`char8_t`/`char16_t`/`char32_t`）与存储类之间时，🟢 `D937` 的排水停在限定符上。
    /// 只在**限定符串的串尾站着存储类**时才动手（实测 `void const v;`、`void const *p;`、`_Bool const v2;`
    /// 三形两档本来与宿主同读 ⇒ 那一面一律不许被这一臂碰到），而吃限定符走的是声明符那一条路上
    /// **同一座**读者 [`Parser::skip_ptr_qualifiers`] ⇒ `decl_quals` 那本账与 🟢 `D899` 的顶层限定符读法不变。
    /// `restrict` 不在这一臂的集合里：`void restrict typedef g;` 实测 gcc 交 `invalid use of ‘restrict’`
    /// 而全站没有那座（⇒ 🔴 `D944`），把它吃进说明符串会把「差文」变成「假收落产物」。
    fn d941_take_quals_ahead_of_scspec(&mut self) -> bool {
        if !Self::d941_qual_token(self.cur.kind, &self.cur.text) {
            return false;
        }
        let sv = self.save_parse_state();
        while Self::d941_qual_token(self.cur.kind, &self.cur.text) {
            self.advance();
        }
        let scspec_ahead = matches!(
            self.cur.kind,
            TokKind::KwTypedef
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwRegister
                | TokKind::KwInline
                | TokKind::KwAuto
        );
        self.restore_parse_state(&sv);
        if !scspec_ahead {
            return false;
        }
        self.skip_ptr_qualifiers();
        true
    }

    /// 🔴 `D941`：那一臂的 token 表（只 `const`/`volatile` 两族的拼写 + `_Atomic`，不含 restrict）。
    fn d941_qual_token(kind: TokKind, text: &str) -> bool {
        matches!(kind, TokKind::KwConst | TokKind::KwVolatile | TokKind::KwAtomic)
            || matches!(text, "__const__" | "__const" | "__volatile__" | "__volatile")
    }

    /// 🔴 `D937`：吃掉一枚函数说明符/存储类，按实测共八枚拼写（`inline`/`static`/`extern`/
    /// `register`/`typedef`/`auto`/三枚 thread 拼写）。名字里的 "after_type" 说的是它**主要的**
    /// 住处（类型说明符之后那一圈 + 声明的出口）；🟢 `D679` 前置那一圈的三枚 thread 拼写也交这一座，
    /// 为的是 `tls_named_thread` 那一枚拼写位全文件只有一处写。推导位那一枚 `auto` 不归这一座
    /// （第一圈的 `KwAuto` 臂在前，按 🟢 `D718` 的门折成推导）。
    /// 判据不另立：记账全部走 🟢 `D679` 那座相容表（[`Parser::note_storage_class`]），
    /// 旗全部写进本条声明的 `decl_storage`（`parse_decl_body` 在说明符读完时才抄成局部 `storage`）。
    /// `auto` 那一枚在这一位**总是** storage class（🟢 `D718` 的同一格：类型到达后推导位就被撤掉），
    /// 但 🟢 `D688` 那句问不问仍按同一判据（后面还跟着别的存储类、或存储类那一格已被别人占着 ⇒ 不问）。
    /// 返回 `false` = 当前这一枚不是这一族的 token（调用方据此 `break`/继续）。
    fn d937_take_scspec_after_type(&mut self) -> bool {
        let spelling = match self.cur.kind {
            TokKind::KwInline => "inline",
            TokKind::KwStatic => "static",
            TokKind::KwExtern => "extern",
            TokKind::KwRegister => "register",
            TokKind::KwTypedef => "typedef",
            TokKind::KwAuto => "auto",
            _ => match self.cur.text.as_str() {
                "_Thread_local" => "_Thread_local",
                "__thread" => "__thread",
                "thread_local" if self.opts.is_c23 => "thread_local",
                _ => return false,
            },
        };
        let sp = self.cur.span.clone();
        if spelling != "inline" {
            self.note_storage_class(spelling, &sp);
        }
        match spelling {
            "inline" => self.decl_attrs.is_inline = true,
            "typedef" => self.decl_storage.is_typedef = true,
            "static" => self.decl_storage.is_static = true,
            "extern" => self.decl_storage.is_extern = true,
            "register" => self.decl_storage.is_register = true,
            "auto" => {
                let sc_follows = matches!(
                    self.peek.kind,
                    TokKind::KwStatic | TokKind::KwExtern | TokKind::KwRegister
                );
                let slot_taken = (self.spec_storage_run.seen.is_some()
                    && self.spec_storage_run.seen != Some(SpecStorageClass::Auto))
                    || self.spec_storage_run.thread.is_some();
                if !(sc_follows || slot_taken) {
                    self.d688_auto_written = true;
                }
            },
            _ => {
                self.decl_storage.is_thread_local = true;
                self.decl_storage.tls_named_thread = spelling == "__thread";
            },
        }
        self.advance();
        true
    }

    /// 基类型（void/_Bool/__int128/_Fract/_Accum 等会 `break` 的那类）之后是否
    /// 紧跟一个**只能属于声明说明符、不可能是声明符**的 token。
    ///
    /// 为什么需要：C11 6.7.2 允许声明说明符任意排列，`static void inline f()`
    /// 合法（gcc-dg torture/stackalign/inline-1.c）；但上面那些臂在设完 base 后
    /// 直接 break，把 `inline` 丢给了声明符解析 → `expected identifier, got
    /// KwInline`。而 `_Bool _Bool;` 里的第二个 `_Bool` 在本解析器里是合法的
    /// 声明符名字（KwBool 也认作标识符），不能因为「后面还有关键字」就继续吞，
    /// 所以只放行确定不是声明符的 token。
    fn post_type_specifier_follows(&self) -> bool {
        matches!(
            self.cur.kind,
            TokKind::KwInline
                | TokKind::KwStatic
                | TokKind::KwExtern
                | TokKind::KwRegister
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwRestrict
                | TokKind::KwAtomic
        ) || (self.cur.kind == TokKind::Ident
            && matches!(
                self.cur.text.as_str(),
                "__attribute__"
                    | "__asm__"
                    | "__asm"
                    | "__extension__"
                    | "_Noreturn"
                    | "_Alignas"
                    | "__thread"
                    | "_Thread_local"
            ))
            || (self.cur.kind == TokKind::Ident && self.cur.text == "alignas" && self.opts.is_c23)
    }

    fn parse_type(&mut self) -> Option<Type> {
        self.parse_type_mode(false)
    }

    /// D676: 「写在当前这一格的 `restrict`，它后面还有声明符吗？」
    /// 下一格就是 `;` ⇒ 这一条是**空声明**，那一格写的不是限定符而是那条声明的尾巴。
    /// gcc 实测（`-std=gnu11 -c`）：`int restrict;` 交
    /// `warning: useless type name in empty declaration` 且 **rc=0**；
    /// `struct S { int restrict; };` 交 `declaration does not declare anything` 且 rc=0；
    /// `typedef int *ip; ip restrict;` 同收。
    /// 另两形 `int restrict = 4;` / `int restrict, x;` gcc 是**语法错**（rc=1），
    /// 本站不改那一半（两侧同拒，问的仍是别的）。
    /// 这一问是 `D668` 那座落地后按实测照出的**过收**：修前 D668 对这三格一并答了「拒」。
    fn declarator_can_follow(&self) -> bool {
        !matches!(self.peek.kind, TokKind::Semi)
    }

    /// D677: 「这一条声明可以只有说明符、没有声明符吗？」——与 D676 那一问是同一格的
    /// 正反两面: 那里问「`restrict` 后面还有声明符吗」, 这里问「声明符这一格是不是空的」。
    /// C99 6.7.1 那句「一条声明至少要声明一枚声明符」在参考实现里**不是硬错**:
    /// gcc `-std=gnu11 -c` 实测对 `int;` / `char;` / `unsigned;` / `const int;` /
    /// `typedef int T; T;` / `int restrict;` 交
    /// `warning: useless type name in empty declaration` 且 **`rc=0`**。
    /// 这一问只在**整条声明的开头**问一次: `int x, ;` 里逗号续读的那一枚仍然要拒
    /// （实测两侧同拒）。无名 typedef 那一臂（`typedef union {…};`）答的是同一问,
    /// 故两处共用这座。
    fn declarator_may_be_empty(&self) -> bool {
        matches!(self.cur.kind, TokKind::Semi)
    }

    /// D677 那句提醒的**唯一措辞处**（与 gcc 同句 `useless type name in empty declaration`）。
    fn useless_type_name_msg() -> String {
        "useless type name in empty declaration".to_string()
    }

    /// D677 唯一收口: `;` 就在眼前 ⇒ 这是一条空声明, 收下并 warn, 不产生任何 Decl。
    ///
    /// `D777`（`A12`）：唯一例外是说明符串里**逐字**写过 `_Noreturn` —— gcc 四档都交
    /// `error: ‘_Noreturn’ in empty declaration`（属性拼法只警告，见字段注释）⇒ 这里
    /// 改用硬错、不再补那条 warning（本站这一格只交一句，与既有格数一致）。
    fn eat_empty_declaration(&mut self) -> bool {
        if !self.declarator_may_be_empty() {
            return false;
        }
        let sp = self.cur.span.clone();
        if self.d777_noreturn_spec_written {
            self.d777_noreturn_spec_written = false;
            self.diags.push(Diagnostic::err(
                "E0004",
                Self::empty_decl_msg(EmptyDeclMsg::InEmptyDecl("_Noreturn".to_string())),
                sp,
            ));
        } else {
            self.diags
                .push(Diagnostic::warn("W0503", Self::useless_type_name_msg(), sp));
        }
        self.advance(); // ;
        true
    }

    /// D678 的角色表：这一枚 token 在「没有类型、也没有声明符」那一问里算哪一类。
    /// 白名单按实测量定（`.work_tmp/st_d678/b/c1.sh` + `c2.sh`，44 形），没量过的拼写一律
    /// `NotSpec` ⇒ 那一问不成立、照旧交给 `E0003`（任何类型关键字、名字、`{`、`_Nullable` 全在里面）。
    /// 词法器早把 `__const` / `__inline` / `__inline__` / `__restrict` / `__volatile` 折成对应
    /// `Kw*`（`src/tokens.rs:25-39`）⇒ Ident 那一臂只留真能走到的两枚 spelling
    /// （`__thread` / `_Thread_local`），不给收不到的拼写造分支（`D668` 那一课的计数规矩）。
    fn empty_decl_spec_role(&self) -> EmptyDeclRole {
        match self.cur.kind {
            TokKind::KwTypedef
            | TokKind::KwStatic
            | TokKind::KwExtern
            | TokKind::KwRegister
            | TokKind::KwAuto => EmptyDeclRole::Storage,
            TokKind::KwInline => EmptyDeclRole::Inline,
            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict | TokKind::KwAtomic => {
                EmptyDeclRole::Qualifier
            },
            TokKind::Ident if matches!(self.cur.text.as_str(), "__thread" | "_Thread_local") => {
                EmptyDeclRole::ThreadLocal
            },
            _ => EmptyDeclRole::NotSpec,
        }
    }

    /// D678 那几句报文的**唯一措辞处**（逐句与 gcc 同文；那对引号是 gcc 自己的 U+2018/U+2019）。
    fn empty_decl_msg(kind: EmptyDeclMsg) -> String {
        match kind {
            EmptyDeclMsg::UselessStorage => {
                "useless storage class specifier in empty declaration".to_string()
            },
            EmptyDeclMsg::UselessQualifier => {
                "useless type qualifier in empty declaration".to_string()
            },
            EmptyDeclMsg::UselessThreadLocal(spec) => {
                format!("useless ‘{}’ in empty declaration", spec)
            },
            EmptyDeclMsg::FileScope(spec) => {
                format!("‘{}’ in file-scope empty declaration", spec)
            },
            EmptyDeclMsg::InEmptyDecl(spec) => format!("‘{}’ in empty declaration", spec),
        }
    }

    /// D678 唯一一座：把「这一条声明是不是只有说明符、既没有类型也没有声明符」探一遍
    /// （走 token 再 `restore_parse_state`，不改位置），答 `(gcc 那句, 是否收下)`，
    /// `None` = 这一问不成立。与 `D677` 那座共用「`;` 就在眼前」那一问（`declarator_may_be_empty`
    /// 的那一半在这里由探针的落点代答）。
    /// 分档按实测四句：一枚真 storage class ⇒ 收 + `UselessStorage`；只有类型限定符 ⇒ 收 +
    /// `UselessQualifier`；只有 `_Thread_local` / `__thread` ⇒ 收 + 按拼写点名的那一句；
    /// `inline` 在场 ⇒ 拒（gcc 两档同一句）；文件作用域的 `register` / `auto` ⇒ 拒
    /// （gcc 那句带 `file-scope`；C23 的 `auto` 两档同一句，实测 `-std=gnu2x`）。
    /// **两枚 storage class 一律不答**：`static extern;` gcc 交 `multiple storage classes in
    /// declaration specifiers`、`extern extern;` 交 `duplicate ‘extern’` ⇒ 那是另一问
    /// （按实测单立 `D679`），本站不许把 `rc=1` 抬成 `rc=0`。
    fn storage_only_empty_declaration(&mut self) -> Option<(String, bool)> {
        let sv = self.save_parse_state();
        let mut storage = 0u8;
        let mut auto_seen = false;
        let mut register_seen = false;
        let mut inline_seen = false;
        let mut thread_local = String::new();
        let mut qualifier_seen = false;
        let mut any = false;
        loop {
            match self.empty_decl_spec_role() {
                EmptyDeclRole::NotSpec => break,
                role => {
                    match role {
                        EmptyDeclRole::Storage => {
                            storage += 1;
                            if self.cur.kind == TokKind::KwAuto {
                                auto_seen = true;
                            }
                            if self.cur.kind == TokKind::KwRegister {
                                register_seen = true;
                            }
                        },
                        EmptyDeclRole::Inline => inline_seen = true,
                        EmptyDeclRole::Qualifier => qualifier_seen = true,
                        EmptyDeclRole::ThreadLocal => {
                            thread_local = self.cur.text.clone().to_string()
                        },
                        EmptyDeclRole::NotSpec => unreachable!(),
                    }
                    any = true;
                    self.advance();
                },
            }
        }
        let ends_at_semi = self.declarator_may_be_empty();
        self.restore_parse_state(&sv);
        if !any || !ends_at_semi || storage >= 2 {
            return None;
        }
        if inline_seen {
            return Some((
                Self::empty_decl_msg(EmptyDeclMsg::InEmptyDecl("inline".to_string())),
                false,
            ));
        }
        if storage == 1 {
            if auto_seen && self.opts.is_c23 {
                return Some((
                    Self::empty_decl_msg(EmptyDeclMsg::InEmptyDecl("auto".to_string())),
                    false,
                ));
            }
            if (auto_seen || register_seen) && !self.in_function {
                let spec = if auto_seen { "auto" } else { "register" };
                return Some((
                    Self::empty_decl_msg(EmptyDeclMsg::FileScope(spec.to_string())),
                    false,
                ));
            }
            return Some((Self::empty_decl_msg(EmptyDeclMsg::UselessStorage), true));
        }
        if !thread_local.is_empty() {
            return Some((
                Self::empty_decl_msg(EmptyDeclMsg::UselessThreadLocal(thread_local)),
                true,
            ));
        }
        if qualifier_seen {
            return Some((Self::empty_decl_msg(EmptyDeclMsg::UselessQualifier), true));
        }
        None
    }

    /// D679 一处措辞：那张相容表的**全部句子**只住这里。逐字同 `gcc -std=gnu11 -Wall -c`
    /// 的实测（`.work_tmp/st_d679/b/c1.sh` 主族 / `c2.sh` 白名单 / `c3.sh` 逐文本），
    /// 那对引号是 gcc 自己的 U+2018/U+2019。
    fn storage_class_combo_msg(combo: &SpecStorageCombo) -> String {
        match combo {
            SpecStorageCombo::Duplicate(spelling) => format!("duplicate ‘{}’", spelling),
            // thread 那一族**不**点名写下的拼写：混着写也交同一句（实测 `_Thread_local __thread`）
            SpecStorageCombo::DuplicateThread => {
                "duplicate ‘_Thread_local’ or ‘__thread’".to_string()
            },
            SpecStorageCombo::ThreadBefore(after) => format!("‘__thread’ before ‘{}’", after),
            SpecStorageCombo::Multiple => {
                "multiple storage classes in declaration specifiers".to_string()
            },
            SpecStorageCombo::ThreadWith(thread, other) => {
                format!("‘{}’ used with ‘{}’", thread, other)
            },
        }
    }

    /// D679 唯一一座：把「眼前这一枚 storage class」记进这一串，答「这一枚撞出了哪几句」。
    /// 判据与**内部次序**逐枚照 `gcc/c/c-decl.cc` 的 `declspecs_add_scspec`：
    /// ① 臂内那一句 —— thread 撞已记下的 `auto`/`register`/`typedef`；GNU 那枚拼写写在
    ///    `extern`/`static` **之前**（实测 `__thread extern`，而 `_Thread_local extern` 收）。
    /// ② `duplicate` —— 同一枚写两遍（thread 用固定那句，两枚 thread 的拼写互不点名）。
    /// ③ `multiple` —— 两枚**不同**的真 storage class；gcc 此时**不覆盖** `seen` ⇒
    ///    其后每再吃一枚就再撞一次（实测 `static extern register` 两句 multiple）。
    /// ④ 收下这一枚之后 —— thread 族撞 `auto`/`register`/`typedef`（报文用
    ///    `__thread`·`_Thread_local` 二选一，C23 的 `thread_local` 写作 `_Thread_local`，
    ///    实测 `b/c3.sh` 的 Z4）；`extern`/`static` 与 thread 相容 ⇒ 不撞。
    /// 一次调用可交 0..2 句 ⇒ 返回 `Vec`（实测 `extern extern extern` 逐枚各交一句 duplicate）。
    fn storage_class_combo_step(run: &mut SpecStorageRun, spelling: &str) -> Vec<SpecStorageCombo> {
        let mut out = Vec::new();
        let cls = match spelling {
            "auto" => SpecStorageClass::Auto,
            "extern" => SpecStorageClass::Extern,
            "register" => SpecStorageClass::Register,
            "static" => SpecStorageClass::Static,
            "typedef" => SpecStorageClass::Typedef,
            // 其余全归 thread 那一族：`_Thread_local` / `__thread` / C23 `thread_local`
            _ => {
                let dupe = run.thread.is_some();
                match run.seen {
                    Some(SpecStorageClass::Auto) => out.push(SpecStorageCombo::ThreadWith(
                        spelling.to_string(),
                        "auto".to_string(),
                    )),
                    Some(SpecStorageClass::Register) => out.push(SpecStorageCombo::ThreadWith(
                        spelling.to_string(),
                        "register".to_string(),
                    )),
                    Some(SpecStorageClass::Typedef) => out.push(SpecStorageCombo::ThreadWith(
                        spelling.to_string(),
                        "typedef".to_string(),
                    )),
                    // 与 `extern`/`static` 相容 ⇒ 只记账（实测 T5-T8/T10/T12 全 clean）
                    _ => run.thread = Some(spelling.to_string()),
                }
                if dupe {
                    out.push(SpecStorageCombo::DuplicateThread);
                }
                return out; // 这一枚**不占** storage class 的名额
            },
        };
        if run.thread.as_deref() == Some("__thread") {
            let before = match cls {
                SpecStorageClass::Extern => Some("extern"),
                SpecStorageClass::Static => Some("static"),
                _ => None,
            };
            if let Some(after) = before {
                out.push(SpecStorageCombo::ThreadBefore(after));
            }
        }
        if run.seen == Some(cls) {
            out.push(SpecStorageCombo::Duplicate(spelling.to_string()));
        }
        match run.seen {
            // 两枚不同 ⇒ gcc 那一句、且 `seen` 留着**第一枚**
            Some(prev) if prev != cls => out.push(SpecStorageCombo::Multiple),
            Some(_) => {},
            None => {
                run.seen = Some(cls);
                if cls != SpecStorageClass::Extern && cls != SpecStorageClass::Static {
                    if let Some(thread) = run.thread.take() {
                        // 报文里那一枚 thread 用 gcc 那两个拼写之一（C23 的 `thread_local`
                        // 折成 `_Thread_local`），而**写下的**那一枚只在臂内那一句里原样点名
                        let shown = if thread == "__thread" {
                            "__thread"
                        } else {
                            "_Thread_local"
                        };
                        out.push(SpecStorageCombo::ThreadWith(
                            shown.to_string(),
                            spelling.to_string(),
                        ));
                    }
                }
            },
        }
        out
    }

    /// D679 读者①（逐枚记账）：说明符循环每吃一枚 storage class 就问这座一次。
    /// `closed` 那一串（形参位的整串回放已经答完整串）只更状态、不再交报文。
    fn note_storage_class(&mut self, spelling: &str, sp: &Span) {
        let combos = Self::storage_class_combo_step(&mut self.spec_storage_run, spelling);
        // `D719`：幸存的那枚随本条声明抄一份（读者在函数体那一臂之后跑，读 self 会读到体内那条）。
        self.decl_storage.survivor = self.spec_storage_run.seen;
        if !combos.is_empty() {
            // 🔴 `D939`：说明符串自己已经报过 `multiple storage classes` ⇒ 「typedef 带初值」
            // 那一句在 gcc 那里不再问（实测 `static typedef int s2 = 1;` 只一句）。
            self.decl_storage.scspec_in_error = true;
        }
        if self.spec_storage_run.closed {
            return;
        }
        for combo in combos {
            self.diags.push(Diagnostic::err(
                "E0036",
                Self::storage_class_combo_msg(&combo),
                sp.clone(),
            ));
        }
    }

    /// D679 读者②（整串回放）：形参位的说明符串里**所有** storage class 逐枚走一遍这座。
    /// gcc 在那一位**先**答相容表、**后**答 `D680` 那句（实测 `void f (static register int x)`
    /// 首错 `multiple storage classes in declaration specifiers`、第二句才是
    /// `storage class specified for parameter ‘x’`），而本站形参位那一枚是被 `D680` 的消费腿
    /// **先吃掉**的 ⇒ 不回放到整串就答不出首错。回放完把这一串标 `closed`：随后循环里那些
    /// token 的逐枚记账只更状态（同一枚不交两遍报文）。
    fn replay_storage_class_run(&mut self) {
        let sv = self.save_parse_state();
        let mut spellings: Vec<String> = Vec::new();
        loop {
            if let Some((spelling, _sp)) = self.storage_class_rejected_here(StorageSpecSite::Field)
            {
                spellings.push(spelling);
            } else if !self.is_declaration_specifier() {
                break; // 声明符、`,`、`)` ⇒ 这一串的尾巴
            }
            self.advance();
        }
        self.restore_parse_state(&sv);
        for spelling in spellings {
            self.note_storage_class(&spelling, &self.cur.span.clone());
        }
        self.spec_storage_run.closed = true;
    }

    /// D679 一串的开局：一条声明 / 一枚形参 / 一条 K&R 形参类型声明 = 一枚新的说明符序列 ⇒
    /// 那张表从零记起（不清账就会把上一条声明的那一枚算进来：实测 `static int a; static int b;`
    /// 是两条合法声明，不是 `duplicate ‘static’`）。
    /// D712 的那一道门：本枚 TU 里现在有没有**错**（warning 不算 —— gcc 那一格看的是 errorcount）。
    fn has_error_diag(&self) -> bool {
        self.diags
            .iter()
            .any(|d| d.sev == crate::diagnostics::Severity::Error)
    }

    /// D712 的一本账（实测 `b/c1.sh` 的 R1/R2）：同一枚名的两枚暂定定义在 gcc 那里合成
    /// **一枚 decl** ⇒ 只一笔，落点取**最后一枚**的名字；已记过名就把落点换掉、不换顺序
    ///（实测 `void w; void v; void v;` 交 w 在前）。
    fn push_storage_size_pending(&mut self, name: String, sp: Span) {
        match self
            .d712_storage_pending
            .iter_mut()
            .find(|(n, _)| *n == name)
        {
            Some(old) => old.1 = sp,
            None => self.d712_storage_pending.push((name, sp)),
        }
    }

    fn begin_specifier_run(&mut self) {
        self.spec_storage_run = SpecStorageRun::default();
        // D688：`auto` 那一枚算 storage class 还是算推导，按**这一串**记（上一条不许继承）。
        self.d688_auto_written = false;
        // D718：推导位那一枚也按**这一串**记（上一条不许继承，同 `D688`）。
        self.d718_deduced = None;
        // 🔴 `D958`：`typedef` 那一枚事实同样按串记 ⇒ `constexpr int a; typedef constexpr int T;`
        // 这类邻着的两条声明不许互相污染（反面锚见 `gen_d958.py` 的锚表）。
        self.d958_typedef_written = false;
        // 🔴 `D777`：`_Noreturn` 拼写同样按串记（空声明那一问只认本条写下的那一枚）。
        self.d777_noreturn_spec_written = false;
        // 🔴 `D869`：逐圈旗、说明符那一枚 typedef 的旗、以及折叠座记下的「元素写下成 `[]`」那一格
        // 都只属于**这一串**说明符 ⇒ 上一条声明读不到数就不许递给下一条。
        self.d1009_had_star_dim = false;
        self.d1009_decl_start = self.cur.span.clone();
        self.d869_dim_written.clear();
        self.d869_spec_written_unsized = false;
        self.d869_pending = None;
        // D712: 本条声明的起点（gcc 的带初值那一句按这一枚落点，实测 `void vi = 0;` ⇒ `1:1`）。
        self.specifier_run_sp = Some(self.cur.span.clone());
    }

    /// D685 唯一一座：「这一枚类型**在此刻**是不是那一枚还没定义的 tag？」
    /// 不完整那一枚在本站的登记形状是实测出来的：前向占位写的是「空字段 + **align 0**」
    /// （说明符那一臂的 `Type::Struct(nm, empty, 0, false, _)`），而 `struct S {};` 那一枚
    /// GNU 空定义**是完整的**（实测 `.work_tmp/st_d685/b/c2.sh` 的 E1/E3/E4 两侧同收）⇒
    /// 分界不能只看字段空不空，还要看 align 有没有被登记过。
    /// 枚举那一侧用「表里有没有它」当分界：`enum E;` 那一臂**不写** `enum_defs`（实测 K3 拒），
    /// 而 `enum E {}` 与 C23 的 `enum E : unsigned char;` 都写 ⇒ 都算完整（后者是
    /// C23 6.7.2.2 的「定了底层类型就定了尺寸」；前者撞的是另一问，见 `D690`）。
    /// 答 `Some(点名那种写法)`：`struct S` / `union U` / `enum E` —— 数组元素那一句点名的
    /// 正是这一枚（实测 `b/c3.sh` 的 W1/W2 连 tag 的种类一起点），字段那一句点的是字段名。
    /// `Type::Named`（没折出来的名字）⇒ **不收**：语法层猜不出完整与否，同 `D668` 那一格。
    /// `D692`/`D712` 那一句的三个交句处（块作用域那一臂当场、两本账各自在末尾）共用这一座
    /// ⇒ `"E0045"` 与那句措辞各只留**一份字面**。
    fn push_storage_size_diag(&mut self, name: &str, sp: &Span) {
        self.diags
            .push(Diagnostic::err("E0045", Self::storage_size_unknown_msg(name), sp.clone()));
    }

    /// 带初值那一句的两个交句处（`D712` 的 void 那一臂 + `D692` 的那一问）共用这一座，
    /// 落点都由这一座取**声明起点**（实测 `D712` 的 V6：两枚声明符同指 `1:1`）。
    fn push_init_incomplete_diag(&mut self, name: &str, fallback: &Span) {
        self.diags.push(Diagnostic::err(
            "E0046",
            Self::init_incomplete_msg(name),
            self.specifier_run_sp
                .clone()
                .unwrap_or_else(|| fallback.clone()),
        ));
    }

    /// 元素那一句的两位读者（成员位 `D706` + 变量位 `D692`）共用这一座 ⇒ 一枚码一份措辞。
    fn push_incomplete_element_diag(&mut self, tag: &str, sp: &Span) {
        self.diags.push(Diagnostic::err(
            Self::incomplete_tag_code(),
            Self::incomplete_element_msg(tag),
            sp.clone(),
        ));
    }

    // ============ 🔴 `D861`：`sizeof` / `__alignof__` 吃不完整类型 ============

    /// 🔴 `D861` 的那一句的**唯一抄本**。两面只差一个词（实测宿主 gcc 15.3.0）：`sizeof` 与
    /// `__alignof__` —— 而 `__alignof__` 那一枚连 `_Alignof`／`alignof`／`__alignof__` 三种写法
    /// 都这么印（实测 `.work_tmp/st_d861/forms2.tsv` 的 T2/T3/T4 三形同句）。
    fn d861_sizeof_msg(op: &str, name: &str) -> String {
        format!("invalid application of ‘{}’ to incomplete type ‘{}’", op, name)
    }

    /// 🔴 `D861` 的**唯一发射位** ⇒ `"E1158"` 的字面全树只出现这一次。
    fn d861_ask_size(&mut self, op: &str, name: &str, sp: &Span) {
        self.diags
            .push(Diagnostic::err("E1158", Self::d861_sizeof_msg(op, name), sp.clone()));
    }

    /// 🔴 `D861`：数组后缀那一圈里「`[` 之后紧跟 `]`」= **写下过空括号**。`[]` 与 GNU 的 `[0]`
    /// 折出来同形（都是 `ArraySize::Const(0)`）⇒ 不在这里记一笔，后面谁也分不开（同一道坎
    /// 🟢 `D693` 在字段那一圈已经记了，实测这一格在**变量/typedef 那几圈**从来没记过 ⇒
    /// `extern int arr[]; int f(void){ return sizeof arr; }` 全站没人问）。记号只在此处推前，
    /// 每一枚声明符读走即清（`d861_record_written_unsized`）。
    fn d861_written_unsized_size(&mut self) -> ArraySize {
        self.array_suffix_written_unsized = true;
        // 🔴 `D869`：同一格再按**圈**记一次（逐声明符那一枚 bool 分不出「空括号写在哪一圈」）。
        self.d869_dim_written.push(true);
        ArraySize::Const(0)
    }

    /// 🔴 `D861` 的名册读者：本枚声明符**写下**过空括号 `[]` 吗？对象名与 typedef 名同桌记账，
    /// 折得出尺寸（真边界、或吃到初值）就**退账**。取走即清：同一声明里两枚声明符各记各的
    /// （同 🟢 `D693` 那一圈 `int x[], y;` 的读法）。**形参不进这一座**：数组形参衰减成指针，
    /// 实测 `int f(int a[]){ return sizeof a; }` gcc 只 warning、`rc=0` 落产物。
    fn d861_record_written_unsized(&mut self, name: &str, ty: &Type, has_init: bool) {
        if name.is_empty() {
            return;
        }
        let written = std::mem::replace(&mut self.array_suffix_written_unsized, false);
        // 🔴 `D905`：同一处把**另一面**记上 —— 写下 `[0]` 才算一枚完整类型。带初值那一形
        //（`char b[] = "ab"`）不算：它的尺寸由初值折出来，`[]` 那一面 already 让位。
        if written || has_init || !matches!(ty, Type::Array(_, ArraySize::Const(0))) {
            self.d905_written_zero.remove(name);
        } else {
            self.d905_written_zero.insert(name.to_string());
        }
        match ty {
            Type::Array(_, ArraySize::Const(0)) if written && !has_init => {
                self.d861_written_unsized.insert(name.to_string());
            },
            _ => {
                self.d861_written_unsized.remove(name);
            },
        }
    }

    /// 🔴 `D869` 的折叠座（唯一一座判据 + 唯一一处发射）：多维数组**只有第一维**允许空着。
    /// 真源 [`gcc/c/c-decl.cc:7529`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7529) `grokdeclarator`
    /// 的「Complain about arrays of incomplete types」：`!COMPLETE_TYPE_P (type)` ⇒ 主句
    /// «array type has incomplete element type %qT»，且**只有** `TREE_CODE (type) == ARRAY_TYPE`
    /// 才追一句 `inform`（有 declarator 名点那一枚名、没有就省），随后 `type = error_mark_node`
    /// ⇒ 再往外圈**只一对句子**（实测 `int a[2][3][]` 宿主一对、文字仍是 `‘int[]’`）。
    /// 本站的维度是**倒序折叠**的（`arr_sizes.into_iter().rev()`：先包最内圈）⇒ 「元素那一圈写没写下 `[]`」
    /// 只能逐圈知道（🟢 `D861` 那枚逐声明符的旗分不出 `a[][3]`/`a[3][]`/`a[3][0]` 三形）⇒ 旗从
    /// `d869_dim_written` 取，**基类型那一圈**来自说明符里的 typedef（`d869_spec_written_unsized`，
    /// `typedef int T[]; T t[3];` 宿主问、`typedef int Z[0]; Z z[3];` 宿主不问）。
    fn d869_note_unsized_element(
        &mut self,
        base: &Type,
        sizes: &[ArraySize],
        written: &[bool],
        named: bool,
    ) {
        // 基类型那一圈来自说明符里的 typedef（`typedef int T[]; T t[3];` 宿主问、
        // `typedef int Z[0]; Z z[3];` 宿主不问）⇒ 旗在说明符解析那一臂推前。
        let spec = std::mem::take(&mut self.d869_spec_written_unsized);
        let mut elem_unsized = spec && matches!(base, Type::Array(_, ArraySize::Const(0)));
        let mut cur = base.clone();
        for (sz, w) in sizes.iter().zip(written.iter()).rev() {
            if elem_unsized {
                // 宿主答过就把元素换成 `error_mark_node` ⇒ 再往外圈**只一对**句子（实测 `int a[2][3][]`
                // 一对、文字仍 `‘int[]’`；而 `int a[2][][3]` 那一对的文字是 `‘int[][3]’` ⇒ 拼的是
                // **此刻手上那一枚元素**，不是最内圈）。
                let spelling = self.d861_size_spelling(&cur);
                self.d869_pending = Some((spelling, named));
                return;
            }
            cur = Type::Array(TyBox::new(cur.into()), sz.clone());
            elem_unsized = *w;
        }
    }

    /// 🔴 `D869`：取走本枚声明符**逐圈**写下的那几枚旗（折叠那一步按写下顺序倒着用）。
    /// 只取最后 `k` 枚：一枚声明符的后缀是连着读完的 ⇒ 它自己那几枚一定在栈顶；尺寸表达式里
    /// 万一嵌了别的声明符（`int a[sizeof (int [2][])]` 那一形），多出来的留在账上、下一次取走。
    fn d869_take_dim_flags(&mut self, k: usize) -> Vec<bool> {
        let n = self.d869_dim_written.len();
        if k >= n {
            std::mem::take(&mut self.d869_dim_written)
        } else {
            self.d869_dim_written.split_off(n - k)
        }
    }

    // ============ 🔴 `D1009`：`[*]` 数组形参（C99 6.7.5.2p4）============

    /// 🔴 `D1009` 语法座（全站唯一认 `[*]` 的一格；真源 `gcc/c/c-parser.cc:5046` 的两枚 lookahead
    /// `CPP_MULT` + `CPP_CLOSE_SQUARE`）。调用位 = `[` 已经吃掉之后、限定符也跳过之后（宿主同一顺序）：
    /// 认就吃掉 `*` 交 `true`，不认一枚都不消费（`int p[* 3]` 那一形不当 `[*]` ⇒ 照旧走表达式那一臂）。
    /// 判据顺手在这一座问，落点交的是**本圈的 `[`**（宿主 `error_at (loc, …)` 的 loc 就是它，
    /// 实测 `int a[*];` ⇒ 1:6、`typedef int A[*];` ⇒ 1:14、`int (*q)[*];` ⇒ 1:9、`int m[*]` ⇒ 1:17、
    /// `sizeof (int [*])` ⇒ 1:47）。
    /// 形状那一格：`[*]` 折成 `ArraySize::Const(0)`，但 🟢 `D869` 的**逐圈旗交 `false`** ——
    /// 宿主那一圈走 `size_varies = true`（`gcc/c/c-decl.cc:7526`）⇒ 元素在宿主眼里**完整**（VLA 有运行时尺寸），
    /// 与「写下的 `[]`」不是同一判据；实测 `void f(int p[3][*]);` 宿主零句 ⇒ 拿 `[]` 那一旗去答就是过拒。
    /// 🔴 `D1003` 唯一的判据座：这枚**值表达式**折出来的类型是不是 `void`，答宿主那一句要落的位。
    /// 真源 [`gcc/c/c-typeck.cc:2807`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L2807) `default_conversion`
    /// 先 `STRIP_TYPE_NOPS` 再 `EXPR_LOC_OR_LOC (exp, input_location)` ⇒ 落点是那枚 void 值**自己**的起点。
    /// 语句表达式与逗号表达式的「值」在**内层** ⇒ 递归进去取那一枚的位（实测 `int f(void){ return ({ (void)0; }); }`
    /// 落 1:24 = 内层那枚 cast、`int f(void){ return (g(), g()); }` 落 1:39 = 末位那枚 `g()`、
    /// `int f(void){ return ({ g(); }); }` 落 1:38；反面锚 `int f(void){ return ({ (void)0; 1; }); }` 零句
    /// ⇒ 值位不是 void 就不作答）。末位不是表达式语句（`({ ; })`／声明）⇒ 也不作答：
    /// 宿主那一形的读数从没在册，不许顺手把合法形拒掉。
    fn d1003_void_val(e: &Expr) -> Option<Span> {
        match e {
            // 逗号：值 = 末位，**落点是逗号运算符**（`Expr::Comma` 的 span 正是那一枚）。实测
            // `int f(void){ return (g(), g()); }` ⇒ 1:39 = `,` 而不是第二枚 `g()` 的 1:41；
            // 类型天然取末位 ⇒ 反面锚 `int f(void){ return (g(), 1); }`（值 int）不作答。
            Expr::Comma { .. } => {
                if matches!(e.ty(), crate::ast::Type::Void) {
                    Some(Self::d879_expr_span(e))
                } else {
                    None
                }
            },
            // 语句表达式：宿主的节点位按**语句数**分岔 —— 末位是唯一一枚语句时 GCC 把那枚值直接交出去
            // （`({ (void)0; })` ⇒ 1:24 = 内层 cast、`({ g(); })` ⇒ 1:38 = 内层 call），
            // 多过一枚语句时节点位在 `{`（`({ 1; (void)0; })` ⇒ 1:36 = `{`）。
            // 末位不是表达式语句（`({ ; })`／末位是声明）⇒ 不作答：宿主那一形从没在册。
            Expr::StmtExpr { block, .. } => {
                let last = match block.items.last() {
                    Some(crate::ast::BlockItem::Stmt(crate::ast::Stmt::Expr {
                        e: last, ..
                    })) => last,
                    _ => return None,
                };
                Self::d1003_void_val(last)
            },
            // 三元：值要被要的时候，臂里只要有一枚 void 值，宿主就问（`int f(void){ return 1 ? g() : 2; }`
            // ⇒ 1:43 = `:`）。建造位把 `:` 交进 `span` 只在**臂里有 void** 那一格 ⇒
            // 合法三元的 span 一律不动（`void f(void){ 1 ? g() : 2; }` 宿主零句 ⇒ 值没被要就不问）。
            Expr::Cond { then_, else_, .. } => {
                if Self::d1003_void_val(then_).is_some() || Self::d1003_void_val(else_).is_some() {
                    Some(Self::d879_expr_span(e))
                } else {
                    None
                }
            },
            _ => {
                if !matches!(e.ty(), crate::ast::Type::Void) {
                    return None;
                }
                if Self::d1003_void_is_borrowed(e) {
                    return None;
                }
                Some(Self::d879_expr_span(e))
            },
        }
    }

    /// 🔴 `D1006` 唯一的判据座：「参数表里**写过类型**（原型已成型）却又跟着一段 K&R 类型表」。
    /// 判据只一枚、读者两枚：①K&R 入口那一臂问出 `E1199`；②🟢 `D844` 的 C23 那句
    /// `old-style function definition` 在这一形**让位**（实测宿主报完硬错就不再交那一句，
    /// `int f(int x) int x; { return 1; }` 在 `gnu23` 只有本站那一句）。
    /// 🔴 `D1017` 的抄本座：表达式位吃到一枚**不能开头**的东西 ⇒ 宿主那句
    /// «expected expression before ‘X’»（码 `E1159`）。🟢 `D862`（类型名写在表达式位）与
    /// 🔴 `D1017`（`asm` 写在表达式位）**两位读者共用这一枚抄本** ⇒ 一句一抄本、不立第二户。
    fn d1017_say_expected_expr(&mut self, t: &str, sp: &Span) {
        self.diags.push(Diagnostic::err(
            "E1159",
            format!("expected expression before ‘{}’", t),
            sp.clone(),
        ));
    }

    fn d1006_mixed_list(params: &[Param], kr_type_list: bool) -> bool {
        kr_type_list && params.iter().any(|p| !Self::d838_is_defaulted_param(p))
    }

    /// 🔴 `D1003` 的「`void` 是**借来的**」那一格：类型位写着 `void`，但值本身并不是一枚 void 值 ——
    /// 宿主在这一手要么另有类型（带输出操作数的 `asm` 表达式 = 第一枚输出的类型），要么那一问归
    /// 别家且 GCC 把树换成了 `error_mark_node`（被调者不是函数类型 ⇒ 🟢 `D851` 那句）。
    /// 实测尺：`.work_tmp/st_d1003/ab_host_*.jsonl`（四档同判）+ 门链 3/11 的 8 枚邻居翻红。
    fn d1003_void_is_borrowed(e: &Expr) -> bool {
        match e {
            Expr::AsmExpr { data, .. } => !data.outputs.is_empty(),
            Expr::Call { callee, .. } => {
                !matches!(callee.ty(), crate::ast::Type::Func(..))
                    && !matches!(callee.ty(), crate::ast::Type::Ptr(inner)
                        if matches!(inner.base, crate::ast::Type::Func(..)))
            },
            _ => false,
        }
    }

    /// 🔴 `D1003` 唯一的发射座：两句一族同一枚码 `E1198`（一枚码一处分配），抄本两枚在两位读者手里，
    /// 本座只负责落下（照 🟢 `D1009` 的 `d1009_emit` 同一形制）。
    /// 🔴 `D1006` 唯一的发射座：一枚码一处分配（`E1199`），一句一抄本。
    /// 落点 = declarator 的**函数名**（实测 `int f(int x) int x; { return 1; }` ⇒ 1:5）。
    /// 软硬不分档：宿主五档逐枚同硬错、`rc=1` 不落产物（在册 🟢 `D966` 那行「另户」里从没落家的
    /// `ZO4` 就是这一句 ⇒ 本轮按实数补户）。
    fn d1006_emit(&mut self, at: &Span) {
        self.diags.push(Diagnostic::err(
            "E1199",
            "old-style parameter declarations in prototyped function definition".to_string(),
            at.clone(),
        ));
    }

    fn d1003_emit(&mut self, msg: &str, at: Span) {
        self.diags
            .push(Diagnostic::err("E1198", msg.to_string(), at));
    }

    /// 🔴 `D1003` ①族的**唯一抄本**（一句一抄本：读者只交落点，文字不许在两处各写一遍）。
    fn d1003_say_ignored(&mut self, at: Span) {
        self.d1003_emit("void value not ignored as it ought to be", at);
    }

    /// 🔴 `D1003` ②族的**唯一抄本**。
    fn d1003_say_use(&mut self, at: Span) {
        self.d1003_emit("invalid use of void expression", at);
    }

    /// ①族那一臂的读者入口：「这枚值被当成值要」⇒ 主句落**那枚值自己**的起点。
    /// 🔴 `D1018` 唯一的警告座：基数是 `void *` 而被**解指/下标/`->`** 时宿主那一枚
    /// «dereferencing ‘void *’ pointer»（真源 `c-typeck.cc` 的 `c_warn_void_pointee` 一路：
    /// `build_unary_op` 的 `INDIRECT_REF`、`pointer_int_sum`、`build_x_binary_op` 的 `MEM_REF`）。
    /// 落点 = 运算符自己（实测 `N6` 1:19 = `*`、`N1` 1:28 = `[`、`N35` 1:37 = `->`）；
    /// 软硬不分档（实测 36 形四档逐枚同色 ⇒ 与 `permerror_opt` 那几族不同）。
    fn d1018_warn_void_pointee(&mut self, ty: &Type, at: &Span) {
        if !self.d1018_complain {
            return;
        }
        if !matches!(ty, Type::Ptr(inner) if matches!(inner.base, Type::Void)) {
            return;
        }
        self.diags.push(Diagnostic::warn(
            "W1003",
            "dereferencing ‘void *’ pointer".to_string(),
            at.clone(),
        ));
    }

    fn d1003_ask_ignored(&mut self, e: &Expr) {
        if let Some(at) = Self::d1003_void_val(e) {
            self.d1003_say_ignored(at);
        }
    }

    /// ②族那一臂的读者入口：「这枚值要的是**完整类型**」（真源 [`gcc/c/c-typeck.cc:252`]
    /// `c_incomplete_type_error` 的 `case VOID_TYPE`）⇒ 判据同一枚，落点由读者给：实测赋值那枚 `=`、
    /// 一元运算符、cast 的 `(`、实参自己各落一位（宿主在这一臂报的是**要值的那一枚运算**，不是值）。
    fn d1003_ask_use(&mut self, e: &Expr, at: Span) {
        if Self::d1003_void_val(e).is_some() {
            self.d1003_say_use(at);
        }
    }

    /// ②族落在**值自己**那一位的读者（实参那一臂：实测 `int h(int); int f(void){ return h(g()); }`
    /// ⇒ 1:49 = 实参起点、`h((void) 0)` ⇒ 1:49 = 那枚 cast 起点 ⇒ 同一句、落点跟着值走）。
    /// 只在**枚数对得上**时问：`void h(void); h(g())` 宿主先交 «too many arguments» 且不再问这一句
    /// （真源：实参的 `convert_for_assignment` 在参数表配不上的那一格根本走不到）。
    fn d1003_ask_arg(&mut self, e: &Expr) {
        if let Some(at) = Self::d1003_void_val(e) {
            self.d1003_say_use(at);
        }
    }

    /// 🔴 `D1003` 的**让位**那一格：宿主每形只交一句，报完把值换成 `error_mark_node` ⇒
    /// 外层读者（`return`／赋值／条件…）不该再问第二句。本站的值位改交 `int` 兑现同一格
    /// （程序已经 `rc=1` 不落产物 ⇒ 改掉的类型到不了 codegen）。判据仍是 `d1003_void_val` 一枚，
    /// 本座只在**已经答过**的那一岔上被叫到。
    /// 🔴 `D1003` 的**节点位交出去**那一格：把顶层那一枚表达式的 span 换成宿主读到的那一位
    /// （三元折叠那一臂的 `:`）。判据仍只有 `d1003_void_val` 一枚，本座只动 span。
    fn d1003_respan(e: &mut Expr, sp: Span) {
        match e {
            Expr::Call { span, .. }
            | Expr::Cast { span, .. }
            | Expr::Comma { span, .. }
            | Expr::StmtExpr { span, .. }
            | Expr::Binop { span, .. }
            | Expr::Unary { span, .. }
            | Expr::Cond { span, .. }
            | Expr::Deref { span, .. }
            | Expr::Index { span, .. } => *span = sp,
            _ => {},
        }
    }

    fn d1003_mute(e: &mut Expr) {
        match e {
            Expr::Call { ty, .. }
            | Expr::Cast { ty, .. }
            | Expr::Comma { ty, .. }
            | Expr::StmtExpr { ty, .. }
            | Expr::Binop { ty, .. }
            | Expr::Unary { ty, .. }
            | Expr::Cond { ty, .. }
            | Expr::Deref { ty, .. }
            | Expr::Index { ty, .. } => *ty = int_t(),
            _ => {},
        }
    }

    /// 初值列里**逐枚**照出「值是 void」的那一枚，按写下的顺序（宿主逐枚各一句）。
    fn d1003_init_voids(e: &Expr, out: &mut Vec<Span>) {
        match e {
            Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                for item in inits {
                    let value = match item {
                        crate::ast::InitItem::Expr(v) => v,
                        crate::ast::InitItem::Designated { value, .. } => value,
                    };
                    Self::d1003_init_voids(value, out);
                }
            },
            _ => {
                if let Some(sp) = Self::d1003_void_val(e) {
                    out.push(sp);
                }
            },
        }
    }

    /// 把上面报过的那一枚换成常量：宿主 `convert_for_assignment` 报完把值换成 `error_mark_node`
    /// ⇒ 后面「初值不是常量」那一问（`src/ir.rs` 的 `E1006`，降低阶段读 AST）跟着闭嘴。
    /// 程序已经 `rc=1` 不落产物 ⇒ 换掉的值到不了codegen。
    fn d1003_eat_void(e: &mut Expr) {
        let inits = match e {
            Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => inits,
            _ => return,
        };
        for item in inits.iter_mut() {
            let value = match item {
                crate::ast::InitItem::Expr(v) => v,
                crate::ast::InitItem::Designated { value, .. } => value,
            };
            let mut hit = Vec::new();
            Self::d1003_init_voids(value, &mut hit);
            if hit.is_empty() {
                continue;
            }
            let sp = Self::d879_expr_span(value);
            *value = Expr::Int {
                v: 0,
                span: sp,
                ty: int_t(),
            };
        }
    }

    /// 🔴 `D1003` 的**唯一初值读者**（挂在 🟢 `D879` 同一层，理由在那一层的在册注里：`parse_decl`
    /// 的臂有十来处，逐臂挂读者必漏）。逐枚各一句（实测 `void g(void); int x = g();` ⇒ 1:36、
    /// `int a[2] = { g(), 1 };` ⇒ 1:28、`struct S { int m; } s = { .m = g() };` ⇒ 1:46、
    /// `typedef void V; V v = g();` ⇒ 1:50 落在 🟢 `D710` 那句**之后**）。
    /// 反面锚按宿主钉：`void g(void); int f(void){ return (g(), 1); }` 的逗号值位是 `int` ⇒ 不作答。
    fn d1003_check_decl(&mut self, d: &mut Decl) {
        let Decl::Var(v) = d else { return };
        let Some(init) = v.init.as_ref() else {
            return;
        };
        let mut hits = Vec::new();
        Self::d1003_init_voids(init, &mut hits);
        if hits.is_empty() {
            return;
        }
        for sp in hits {
            self.d1003_say_ignored(sp);
        }
        if let Some(init) = v.init.as_mut() {
            Self::d1003_eat_void(init);
        }
    }

    /// 🔴 `D1003` 的 `return` 读者：**非 void 函数**吃一枚 void 值 ⇒ ①族落值位。
    /// 与 🟢 `D863` 的「返回类型是不是 void」两问各一枚判据（在册那行写明不许并）；
    /// 反面锚按宿主钉死：`void f(void){ return (void) 1; }`／`void f(void){ return g(); }` 零句
    /// ⇒ 返回类型本身就是 void 时这一臂根本不问（`convert_to_void` 那一格）。
    fn d1003_ask_return(&mut self, val: &Option<Expr>) {
        let Some((ret, _)) = self.d863_ret.as_ref() else {
            return;
        };
        let void_ret = matches!(ret, crate::ast::Type::Void);
        if void_ret {
            return;
        }
        if let Some(v) = val {
            self.d1003_ask_ignored(v);
        }
    }

    fn d1009_star_dim(&mut self, bracket: &Span) -> bool {
        if !(self.cur.kind == TokKind::Star && self.peek.kind == TokKind::RBracket) {
            return false;
        }
        self.advance(); // *
        if self.d1009_parm_scope == 0 {
            self.d1009_star_outside_proto(bracket);
        } else {
            // 原型作用域内 ⇒ 宿主一句不问，只把「本条声明写下过 `[*]`」记进 `had_vla_unspec` 那一格
            self.d1009_had_star_dim = true;
        }
        self.d869_dim_written.push(false);
        true
    }

    /// 🔴 `D1009` 的句子座：两句 `static` 与一句 `[*]` 都走这一处发射 ⇒ **一枚码 `E1197` 一处分配**。
    fn d1009_emit(&mut self, msg: &str, at: &Span) {
        self.diags
            .push(Diagnostic::err("E1197", msg.to_string(), at.clone()));
    }

    /// 🔴 `D1009` 判据座（原型作用域之外那一臂；真源 `gcc/c/c-decl.cc:5346`）。
    fn d1009_star_outside_proto(&mut self, at: &Span) {
        self.d1009_emit("‘[*]’ not allowed in other than function prototype scope", at);
    }

    /// 🔴 `D1009` 的**函数定义**那一臂（真源 `gcc/c/c-decl.cc:8445` 的
    /// `if (funcdef_flag && arg_info->had_vla_unspec) (void) error (…)`：句子不带 loc ⇒ 落声明起点，
    /// 实测 `void f(int p[*]) { p[0] = 1; }` 三形都 1:1）。读者 = 「声明符折完、下面就是 `{`」那一格。
    fn d1009_ask_funcdef(&mut self) {
        if !std::mem::take(&mut self.d1009_had_star_dim) {
            return;
        }
        let at = self.d1009_decl_start.clone();
        self.d1009_star_outside_proto(&at);
    }

    /// 🔴 `D1009`：`static` 与 `[*]`／无尺寸打架那两句（真源 `gcc/c/c-parser.cc:5055`/`:5065`，
    /// 落点是 `static` 自己）。两句各一枚、不许并：实测 `p[static *]` ⇒ «… with an unspecified variable
    /// length array size»，`p[static][3]` ⇒ «… without an array size»（同位不同句）。
    fn d1009_static_pair(&mut self, at: &Span, star: bool) {
        let msg = if star {
            "‘static’ may not be used with an unspecified variable length array size"
        } else {
            "‘static’ may not be used without an array size"
        };
        self.d1009_emit(msg, at);
    }

    fn d869_flush_ask(&mut self, name: &str, at: &Span) {
        let Some((spelling, named)) = self.d869_pending.take() else {
            return;
        };
        self.push_incomplete_element_diag(&spelling, at);
        let msg = if name.is_empty() || !named {
            "declaration of multidimensional array must have bounds for all dimensions except the first"
                .to_string()
        } else {
            format!(
                "declaration of ‘{}’ as multidimensional array must have bounds for all dimensions except the first",
                name
            )
        };
        self.diags.push(Diagnostic::note("N0004", msg, at.clone()));
    }

    /// 🔴 `D866` 那一句的唯一抄本（实测宿主 gcc 15.3.0：`int f(void){ int a[]; }` ⇒
    /// `1:18 error: array size missing in ‘a’`，点在**声明符的标识符**上）。
    fn d866_missing_bound_msg(name: &str) -> String {
        format!("array size missing in ‘{}’", name)
    }

    /// 🔴 `D866`：块作用域写下空括号的数组、又没有初值 ⇒ gcc 停在**声明那一句**。两面按实测分开
    /// （`.work_tmp/st_d866/{forms,forms2,forms3}.tsv`，两档同读）：①推导位（`auto`、`_Thread_local`、
    /// `register`、带限定符都算）交 `array size missing in ‘a’`（`A1`/`A8`/`B2`/`B3`/`B4`/`B9`/`B13`/`B15`/`B20`）；
    /// ②`static` 换的是 🟢 `D712` 那一句 `storage size of ‘a’ isn’t known`（`A12`/`B16`）⇒ 复用已有那座，
    /// 本站不另立抄本；③`extern` 两面都不问（`A5`/`A6`/`B11` 收、`A2`/`B19` 文件作用域是试探定义那一族，
    /// 只伴 ⚪ 的 `array ‘a’ assumed to have one element`）。判据只认**写下的空括号**那一枚旗
    /// （`d861_written_unsized_size`）：`[]` 与 GNU 的 `int a[0]` 折出来同形（`ArraySize::Const(0)`），
    /// 只看形状会把 gcc 收的那一形硬拒 = 过拒真程序。一枚声明符一句（`B8` 两枚各一句）；
    /// 指针吃数组不问（`B5` `int (*p)[];`）⇒ 判据只看**本枚对象自己的类型**是不是那一格数组。
    /// 必须在 `d861_record_written_unsized` **之前**读：那一格把旗取走即清。
    fn d866_ask_missing_bound(
        &mut self,
        name: &str,
        sp: &Span,
        ty: &Type,
        is_extern: bool,
        is_static: bool,
        has_init: bool,
    ) {
        if name.is_empty() || !self.in_function || has_init || is_extern {
            return;
        }
        if !self.array_suffix_written_unsized || !matches!(ty, Type::Array(_, ArraySize::Const(0)))
        {
            return;
        }
        if is_static {
            self.push_storage_size_diag(name, sp);
        } else {
            self.diags.push(Diagnostic::err(
                "E1164",
                Self::d866_missing_bound_msg(name),
                sp.clone(),
            ));
        }
    }

    /// 🔴 `D870`：`__alignof__` 吃**表达式**那一支的折位（括号臂与不带括号那一臂共用）。
    /// 对象名带 `__attribute__((aligned(N)))` 时 gcc 直接给那个值，而 `Type::align()` 与
    /// `var_alignments`／`func_alignments` 两张表之间没有通路 ⇒ 在解析位就折成字面量（🟢 `D785` 那一课）。
    /// `D789`：`var_alignments` 是层栈，只认「当前仍在作用域栈上的最近一层」；一层都看不见就
    /// 交回 `AlignofExpr` 按类型天然对齐算（`char` ⇒ 1），不许拿已出块的同名声明顶替。
    fn d870_fold_alignof_operand(&mut self, e: Expr, sp: Span) -> Expr {
        // 20001109-1.c/-2.c: 实测 gcc 对 __alignof__ 答 4
        let raw = e.ty();
        if Self::d870_open_tag(&raw) {
            let late = self.resolve_type_latest_deep(&raw);
            if !Self::d870_open_tag(&late) {
                return Expr::Int {
                    v: late.align() as i128,
                    span: sp,
                    ty: Type::UInt,
                };
            }
        }
        match &e {
            Expr::Ident { name, .. } => self
                .func_alignments
                .get(name.name.as_str())
                .copied()
                .or_else(|| {
                    self.var_alignments
                        .get(name.name.as_str())
                        .and_then(|layers| {
                            layers.iter().rev().find_map(|(scope_id, align)| {
                                if self.locals.has_scope(*scope_id) {
                                    Some(*align)
                                } else {
                                    None
                                }
                            })
                        })
                })
                .map(|a| Expr::Int {
                    v: a as i128,
                    span: sp.clone(),
                    ty: Type::UInt,
                }),
            _ => None,
        }
        .unwrap_or_else(|| Expr::AlignofExpr {
            e: Box::new(e),
            span: sp,
        })
    }

    fn d870_open_tag(ty: &Type) -> bool {
        match ty {
            Type::Struct(name, f, ..) | Type::Union(name, f, ..) => {
                !name.is_empty() && f.is_empty()
            },
            Type::Ptr(q)
            | Type::Atomic(q)
            | Type::Array(q, _)
            | Type::Vector(q, _)
            | Type::Complex(q)
            | Type::Imaginary(q) => Self::d870_open_tag(&q.base),
            _ => false,
        }
    }

    /// `_Generic` 的 association 匹配：指针比较把**元素限定符**算进去。
    /// `types_compatible` 是 `_Generic` 的相容读法但忽略 quals；对
    /// `const T *` / `T *` 这两条同时在场的 association，忽略 quals 会让第一条
    /// 通吃（内核 `pack_fields()` 的 `static const T f[]` 因此选错支）。
    fn d877_generic_matches(ctrl: &Type, assoc: &Type) -> bool {
        match (ctrl, assoc) {
            (Type::Ptr(a), Type::Ptr(b)) => {
                a.quals == b.quals && Self::types_compatible(&a.base, &b.base)
            },
            _ => Self::types_compatible(ctrl, assoc),
        }
    }

    /// 🔴 `D877`：`_Generic` 的控制位起手是不是一枚**类型**。实测 gcc 在那里按「类型或表达式」解析
    /// （`_Generic(T, …)`／`_Generic(int, …)`／`_Generic(struct S, …)` 都 `rc=0` 落产物），但同名对象
    /// 把 typedef 遮掉时那一枚是**表达式**（`int T = 1; _Generic(T + 1, …)` 两侧同收）⇒ 沿用 🟢 `D862`
    /// 那座已经量过的遮蔽账，不另立一张表。
    fn d877_control_is_type_slot(&self) -> bool {
        if self.cur.kind == TokKind::Ident
            && (self.locals.contains_key(&self.cur.text)
                || self.globals.contains_key(self.cur.text.as_str())
                || self.d828_proto_params.contains(self.cur.text.as_str()))
        {
            return false;
        }
        self.is_type_start()
    }

    /// 🔴 `D877`：控制位那一枚类型尾上的 `(` 是不是**抽象声明符**的一环（实测 `T()`／`T(void)`／`T(int)`
    /// 三形 gcc 都 `rc=0` 落产物，而 `T(3)` 那一形 gcc 拒）。分界按实测只看组里有没有**字面量**：没有就
    /// 算参数表、吃掉；有就留给「少一枚逗号」那一句（gcc 在那里换一句 `expected ‘)’ before …` ⇒ 差文）。
    /// 扫描走既有的 save/restore，扫完退回原位。
    fn d877_parens_are_declarator(&mut self) -> bool {
        let saved = self.save_parse_state();
        let mut ok = false;
        let mut depth = 0u32;
        while self.cur.kind != TokKind::Eof {
            match self.cur.kind {
                TokKind::LParen => depth += 1,
                TokKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        ok = true;
                        break;
                    }
                },
                TokKind::Number | TokKind::FloatLit | TokKind::StringLit | TokKind::CharLit => {
                    break
                },
                _ => {},
            }
            self.advance();
        }
        self.restore_parse_state(&saved);
        ok
    }

    /// 🔴 `D877` 的吃尾巴助手：从给定的深度起把括号吃到闭合（抽象声明符那一组起手就是 `(` ⇒ 深度 0；
    /// 那一问落定之后人在 `_Generic(` 的**里面** ⇒ 深度 1）。
    fn d877_skip_to_paren_close(&mut self, mut depth: u32) {
        while self.cur.kind != TokKind::Eof {
            match self.cur.kind {
                TokKind::LParen => depth += 1,
                TokKind::RParen => depth -= 1,
                _ => {},
            }
            self.advance();
            if depth == 0 {
                return;
            }
        }
    }

    /// 🔴 `D877` 的落点：gcc 把这一句落在**类型尾端紧挨着**的那一格 ⇒ 往回退掉眼前这一枚 token 之前的
    /// 空格串（实测 `forms3.tsv`：零枚空格不退、两三枚照退；只有 tab 那一形 `C5` 按制表位展开 ⇒ 残差另记）。
    /// 这一枚 token 不在当前这份缓冲里（`#include` 进来的那一位）时退不动，按原位落。EOF 没有自己的
    /// span 可用（实测 `_Generic(T ` 那一形 gcc 落在 `T` 之后那一格）⇒ 改按 lexer 的游标退尾后的空格。
    fn d877_comma_landing(&self) -> Span {
        if self.cur.kind == TokKind::Eof {
            // EOF 的 span 不带位置 ⇒ 从缓冲末尾往回退掉尾后的空格，那一格就是类型尾端紧挨着的那一格。
            let mut idx = self.lex.pos.min(self.lex.src.len());
            while idx > 0 && self.lex.src.get(idx - 1).copied() == Some(b' ') {
                idx -= 1;
            }
            let line_start = self.lex.src[..idx]
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            return Span {
                file_id: self.lex.file,
                line: 1 + self.lex.src[..idx].iter().filter(|b| **b == b'\n').count() as u32,
                col: 1 + (idx - line_start) as u32,
                ..self.cur.span.clone()
            };
        }
        let sp = &self.cur.span;
        if sp.line == 0 || sp.file_id != self.lex.file {
            return sp.clone();
        }
        let mut off = 0usize;
        for _ in 1..sp.line {
            match self.lex.src[off..].iter().position(|b| *b == b'\n') {
                Some(p) => off += p + 1,
                None => return sp.clone(),
            }
        }
        let mut idx = off + (sp.col as usize).saturating_sub(1);
        let mut col = sp.col;
        while idx > off && self.lex.src.get(idx - 1).copied() == Some(b' ') {
            col = col.saturating_sub(1);
            idx -= 1;
        }
        Span { col, ..sp.clone() }
    }

    /// 🔴 `D877`：控制位那一枚类型读完必须紧跟 `,`。一枚 `_Generic` 一句、句子之后不再补句。
    /// token 的拼法用 🟢 `D698` 那座已有的共享助手（[`Parser::gcc_token_descriptor`]），EOF 那一格
    /// 与它同形：不换 descriptor 而换句尾（实测 `_Generic(T ` ⇒ `expected ‘,’ at end of input`）。
    fn d877_ask_comma_after_type(&mut self) {
        let desc = self.gcc_token_descriptor();
        let sp = self.d877_comma_landing();
        let msg = Self::gcc_expected_msg("expected ‘,’", desc.as_deref());
        self.diags.push(Diagnostic::err("E1165", msg, sp));
    }

    /// 🔴 `D895`/`D896` 共用的拼法座：伴句与 `; have ‘…’` 里那一枚类型按 gcc 的 **declarator
    /// 拼法**打。🟢 `D895` 那本钉过的一形不动（`int`／`int[2]`／`struct S`／`enum E`／
    /// `unsigned char`／`void(void)`／`long double`），🔴 `D896` 站按实测补四格：
    /// ①限定符贴在**所指那一层**前面（`const char *`／`volatile int *`，实测 K7/K8/J7/H11；
    ///   **顶层**限定符不在 `Type` 里 ⇒ `const int v;` 折成 `int`，与 gcc 伴句同形，实测 J5/J6）；
    /// ②指向数组/函数的指针写成 `int (*)[3]`／`int (*)(void)`（实测 K5/K6/L11）；
    /// ③多枚参数之间是**逗号两空格**（实测 M2 `int(int,  int,  int)`）；
    /// ④`_Complex` 打 `complex double`（实测 K18）。
    /// 拼法按 (前段, 后段) 两段合成、名字位永远空着：`*` 与维度各按声明符的阅读顺序接位
    /// （`int *p[3]` ⇒ `int *[3]`，`int a[2][3]` ⇒ `int[2][3]`）。
    fn d895_type_spelling(&self, ty: &Type) -> String {
        let parts = self.d895_spell_parts(ty);
        Self::d895_join(parts)
    }

    /// 两段拼一段：名字右边那一截含 `*` 时前面空一格（`int *`／`int (*)(void)`），
    /// 只有维度或参数表时不空（`int[2]`／`void(void)`）。
    fn d895_join((pre, post): (String, String)) -> String {
        if post.contains('*') {
            format!("{} {}", pre, post)
        } else {
            format!("{}{}", pre, post)
        }
    }

    /// 一段类型拼成的 (前段, 后段)：后段是名字**右边**到得了的那一截（`*`／`[3]`／`(int)`）。
    fn d895_spell_parts(&self, ty: &Type) -> (String, String) {
        match ty {
            Type::Ptr(q) => {
                let (pre, post) = self.d895_spell_q_parts(q);
                // 星号挨着名字：纯星号后段再套一层只是多一枚星（`char **`）；后段以维度或
                // 参数表开头时星号要括起来才绑得紧（`int (*)[3]`／`int (*)(void)`）。
                let post = if post.is_empty() {
                    "*".to_string()
                } else if post.chars().all(|c| c == '*') {
                    format!("*{}", post)
                } else {
                    format!("(*){}", post)
                };
                (pre, post)
            },
            Type::Array(q, sz) => {
                let (pre, post) = self.d895_spell_q_parts(q);
                let dim = match sz {
                    ArraySize::Const(0) => "[]".to_string(),
                    ArraySize::Const(n) => format!("[{}]", n),
                    ArraySize::Var(_) => "[]".to_string(),
                };
                // 只有星号在名字左边 ⇒ 本层维度接其后；已有维度 ⇒ 外层在前（`int[2][3]`）。
                let post = if post.is_empty() || post.chars().all(|c| c == '*') {
                    format!("{}{}", post, dim)
                } else {
                    format!("{}{}", dim, post)
                };
                (pre, post)
            },
            Type::Func(ret, params) => {
                let (pre, mut post) = self.d895_spell_q_parts(ret);
                let args = if params.is_empty() {
                    "void".to_string()
                } else {
                    params
                        .iter()
                        .map(|q| Self::d895_join(self.d895_spell_q_parts(q)))
                        .collect::<Vec<_>>()
                        .join(",  ")
                };
                post.push_str(&format!("({})", args));
                (pre, post)
            },
            other => (self.d861_base_spelling(other), String::new()),
        }
    }

    /// `QualType` 那一层的拼法：限定符接在所指类型前面（`const char *` 的那个 `const`）。
    fn d895_spell_q_parts(&self, q: &QualType) -> (String, String) {
        let (pre, post) = self.d895_spell_parts(&q.base);
        (format!("{}{}", Self::d895_qual_pre(q), pre), post)
    }

    /// 限定符那一截：只由 `QualType` 携带的那些层打出来（实测 `const char *`／`volatile int *`）。
    /// `restrict`/`_Atomic` 按 gcc 的同一顺序接在所指类型前面。
    fn d895_qual_pre(q: &QualType) -> String {
        let mut out = String::new();
        if q.quals.contains(crate::ast::QualifierFlags::CONST) {
            out.push_str("const ");
        }
        if q.quals.contains(crate::ast::QualifierFlags::VOLATILE) {
            out.push_str("volatile ");
        }
        if q.quals.contains(crate::ast::QualifierFlags::RESTRICT) {
            out.push_str("restrict ");
        }
        out
    }

    /// 作用域那一格按实测是**三元组**：在不在函数里 + 哪一枚函数 + 那一枚块的深度。
    /// 只看块深度不够：函数体的第一层声明在本站的读法里深度与文件作用域同格（实测 `E12`
    /// `typedef int T; int f(void){ int T = 1; }` 遮蔽合法、gcc `rc=0` 落产物，深度却相同），
    /// 而体内再套一层时深度才涨（实测 `G4` `int f(void){ typedef int T; { int T = 1; } }` 也 `rc=0`）。
    /// 🔴 `D895`/🔴 `D896` 两问都按这一格判「是不是同一作用域」⇒ 只算一次。
    fn d895_scope_key(&self) -> String {
        format!(
            "{}|{}|{}",
            self.in_function,
            self.current_function.clone().unwrap_or_default(),
            self.locals.cur_id()
        )
    }

    /// 🔴 `D895`/🔴 `D896` 共用的伴句：`previous {declaration|definition} of ‘X’ with type …`，
    /// 点**先前那一枚名子**。`definition` 那一截按账里的是不是定义分（实测 H13 `int v = 1;` ⇒
    /// `previous definition`，H1 `int v;` ⇒ `previous declaration`）；typedef 那一枚名子按实测
    /// 带 `{aka}`（J16 `‘u8’ {aka ‘unsigned char’}`），对象/函数不带。
    fn d895_previous_note(
        prev: &(D895Kind, Span, String, bool, String, Type),
        name: &str,
    ) -> Diagnostic {
        let prev_type = if matches!(prev.0, D895Kind::Typedef) {
            format!("‘{}’ {{aka ‘{}’}}", name, prev.2)
        } else {
            format!("‘{}’", prev.2)
        };
        let word = if prev.3 { "definition" } else { "declaration" };
        Self::d895_previous_note_at(word, name, &prev_type, &prev.1)
    }

    /// 作用域那一格的第一枚「在不在文件作用域」——只这一份抄本（🔴 `D925` 的让路判据与 🔴 `D936`
    /// 的取名读的是同一枚事实：`d895_scope_key` 的第一格就是 `in_function`）。
    fn d936_scope_is_file(s: &str) -> bool {
        s.starts_with("false|")
    }

    /// 🔴 `D936` 的「这一枚是不是一枚**新实体**」——与 🟢 `D925` 让路那一格读同一枚事实：
    /// 块作用域里的函数**声明**（非定义）说的还是外面那一枚 ⇒ 就地换；其余（块作用域的对象、
    /// typedef、枚常量、以及块作用域里的函数定义 = GNU 嵌套函数）都是本块里的新实体 ⇒ 追加。
    fn d936_is_new_entity(kind: D895Kind, scope: &str, is_definition: bool) -> bool {
        !(matches!(kind, D895Kind::Func) && !is_definition && !Self::d936_scope_is_file(scope))
    }

    /// 🔴 `D936`：一枚名子**逐枚留档**之后，「这一枚该与哪一枚先前的声明比」按实测三面取：
    /// ①先取**同一枚作用域**里最新的那一枚（实测 `S3` `int f(void){ int v = 1; { int v = 2; } int v = 3; }`
    /// 伴句点同块的 1:18 而非内块的 1:28）；②没有同作用域的那一枚时取**文件作用域**那一枚
    /// （🟢 `D925` 那一格的读法：块作用域的函数声明递到文件作用域那枚实体上；实测 `R1`/`R5`/`R6`/`R9`/
    /// `S7`/`S8`/`S16` 七形的伴句都点文件作用域那枚 ⇒ 块里那一枚不许把外面那枚抹掉）；
    /// ③两处都没有才退回最新一枚（实测 `S9`/`S13`：两枚函数体各写一次、文件作用域再定义时两句都不问）。
    /// 先前这四本账（种类、主账、顶层 qual、存储类）只按名子存**一枚** ⇒ 块作用域的一枚声明把外面那枚
    /// 抹掉 ⇒ 文件作用域的后续声明读到「作用域不同」而整问让路（本站九形假收 + 落产物）。
    fn d936_pick<T: Clone>(
        roster: &HashMap<String, Vec<T>>,
        name: &str,
        scope: &str,
        scope_of: impl Fn(&T) -> &str,
    ) -> Option<T> {
        let list = roster.get(name)?;
        list.iter()
            .rev()
            .find(|e| scope_of(e) == scope)
            .or_else(|| {
                list.iter()
                    .rev()
                    .find(|e| Self::d936_scope_is_file(scope_of(e)))
            })
            .or_else(|| list.last())
            .cloned()
    }

    /// 入账两名：**一枚新实体**（追加，块出去还在）与**同一枚实体换新**（就地换）。后者只给
    /// 「块作用域里的函数声明」——🟢 `D925` 那一格说的就是文件作用域那枚实体 ⇒ 实测
    /// `void g(void); int f(void){ void g(void); } void g(int x) {}` 的伴句点**块里那一枚**（1:33）
    /// 而不是文件作用域那枚（1:6），若把它当新实体追加就少这一挪（本站一度照出来）。
    /// `shadow == false` ⇒ 一枚新实体（块作用域的对象/typedef、以及函数定义 = GNU 嵌套函数）。
    fn d936_push<T>(
        roster: &mut HashMap<String, Vec<T>>,
        name: &str,
        entry: T,
        scope_of: impl Fn(&T) -> &str,
        shadow: bool,
    ) {
        let list = roster.entry(name.to_string()).or_default();
        if !shadow {
            if let Some(slot) = list
                .iter_mut()
                .rev()
                .find(|e| Self::d936_scope_is_file(scope_of(e)))
            {
                *slot = entry;
                return;
            }
        }
        list.push(entry);
    }

    /// 🔴 `D895` 的那一枚共用判据：**作用域分格只让给「块作用域里给函数写的那一枚声明」**。
    /// 按实测让路的只有这一格：函数标识符在块作用域**再声明一次**（不是定义）有 external linkage、
    /// 说的是同一枚实体 ⇒ 两面都问（`Z3`/`Z5`/`W9` 换种类，`Z9`/`Z10`/`Z16`/`Z17`/`Z18`/`Y10`/`W1`
    /// 同种类，`AA1`/`AA5` 两枚各在块里）；而对面那一位必须是**普通名册里的对象或函数**——
    /// typedef（`W1`/`W2`/`AA9`）与枚常量（`W3`/`W4`）都不接这块（同一格里照问：`J16`/`E1` 一族）。
    /// 「文件作用域一枚函数 + 块作用域一枚对象」是遮蔽，两句都不问（`Z1`/`Z4`/`Z6`/`Z7` 四形 gcc 全
    /// `rc=0` 落产物 ⇒ 本站先按「任一侧带函数就让路」量错过）。
    /// 块作用域里的函数**定义**是 GNU 那一族的嵌套函数（一枚**新实体**）⇒ 自己不算接得上的一枚，
    /// 也不接外面那枚（`W5`/`W6`/`W8`/`W11`/`X9`/`AA7` 六形 gcc 全 `rc=0`；同一块里的两枚才比：
    /// `AA3`/`AA4` 作用域同格 ⇒ 不经这一格就问）。对象（`Z8`/`Z19`/`Z20`/`J3`/`J4`/`N2`/`N3`）
    /// 与 typedef（`Z12`/`Z13`/`Y2`）仍按作用域分格。
    fn d925_scope_splits(
        prev_kind: D895Kind,
        prev_scope: &str,
        prev_is_def: bool,
        kind: D895Kind,
        scope: &str,
        new_is_def: bool,
    ) -> bool {
        if prev_scope == scope {
            return false;
        }
        let block_func_decl = |k: D895Kind, s: &str, is_def: bool| {
            matches!(k, D895Kind::Func) && !is_def && !Self::d936_scope_is_file(s)
        };
        let attaches = |k: D895Kind, s: &str, is_def: bool| {
            matches!(k, D895Kind::Object | D895Kind::Func)
                && (Self::d936_scope_is_file(s) || block_func_decl(k, s, is_def))
        };
        !(block_func_decl(prev_kind, prev_scope, prev_is_def) && attaches(kind, scope, new_is_def)
            || block_func_decl(kind, scope, new_is_def)
                && attaches(prev_kind, prev_scope, prev_is_def))
    }

    /// 🔴 `D895`：同一作用域里换了种类 ⇒ 两句。硬错点在**这一枚新声明符的标识符**上（实测 `E1` 1:20、
    /// `F3` 1:21、`G11` 1:30），伴句点在**先前那一枚名子**上（`E1` 1:13、`G2` 1:6）。问过之后账仍然
    /// **换成最新那一枚**（实测 `E18`/`E19` 一轮两句、下一轮换种类还要再来两句 ⇒ 一枚声明符各一轮）。
    /// 遮蔽与同种类都不问：作用域不同 ⇒ 不问（`E12`/`E13`/`G4`），种类相同 ⇒ 那一问归 🔴 `D896`。
    fn d895_ask_cross_kind(
        &mut self,
        name: &str,
        kind: D895Kind,
        spelling: String,
        is_definition: bool,
        sp: &Span,
        ty: Type,
        d896_asked: bool,
        // 🔴 `D923` 的存储类必须由**调用点**给（取自已成形的声明），不能在这里读
        // `self.decl_storage`：`d895_check_decl` 跑在函数体解析**之后**，体内任何一条
        // 局部声明都会把 `decl_storage` 洗成「非 static」，于是
        // `static inline int f(void){ int y; } static int f(void);` 会假报 E1177
        // （内核 TU 上 42 处，见 docs/design/alloc-arena-interning-plan.md §8.10）。
        written_static: bool,
        written_extern: bool,
    ) {
        if name.is_empty() {
            return;
        }
        let scope = self.d895_scope_key();
        let prev = Self::d936_pick(&self.d895_kind, name, &scope, |e| &e.4);
        // 🔴 `D896` 的主账：Object/Func 一族比的是**主那一枚类型**，而伴句的落点跟着**最近一次
        // 合上的声明符**走（实测 J1 `int v; int v; int v[2];` 的伴句点第二枚 1:12，而 P1
        // `int v; long v; float v;` 第二轮还点第一枚 1:5 ⇒ 合上才挪、冲突不挪）。
        // 换了作用域（遮蔽，实测 J3/J4/N2/N3 两句都不许）或本枚相容 ⇒ 记账；本枚刚问过 ⇒ 不动。
        if matches!(kind, D895Kind::Object | D895Kind::Func) && !d896_asked {
            Self::d936_push(
                &mut self.d896_main,
                name,
                (kind, sp.clone(), spelling.clone(), is_definition, scope.clone(), ty.clone()),
                |e| &e.4,
                Self::d936_is_new_entity(kind, &scope, is_definition),
            );
            // 🔴 `D899`：顶层 qual 跟着主账走同一格（合上才挪、冲突不挪）；读的是**本枚声明**
            // 刚写过的那一格（`var_quals` 在 declarator 登记时就写好）。
            let d899_q = self
                .var_qual_of(name)
                .unwrap_or(crate::ast::QualifierFlags::NONE);
            Self::d936_push(
                &mut self.d899_main_quals,
                name,
                (d899_q, scope.clone()),
                |e| &e.1,
                Self::d936_is_new_entity(kind, &scope, is_definition),
            );
            // 🔴 `D919`：返回那一格的 qual 跟着主账同一格挪 —— 合上才挪、冲突不挪
            // （实测 `Y15` 三枚连写问两句、第二句的伴句仍点第一枚 1:11）。
            if matches!(kind, D895Kind::Func) {
                Self::d936_push(
                    &mut self.d919_ret_quals,
                    name,
                    (
                        self.d919_written_ret_quals
                            .get(name)
                            .copied()
                            .unwrap_or(crate::ast::QualifierFlags::NONE),
                        scope.clone(),
                    ),
                    |e| &e.1,
                    Self::d936_is_new_entity(kind, &scope, is_definition),
                );
            }
        }
        Self::d936_push(
            &mut self.d895_kind,
            name,
            (kind, sp.clone(), spelling, is_definition, scope.clone(), ty),
            |e| &e.4,
            Self::d936_is_new_entity(kind, &scope, is_definition),
        );
        // 🔴 `D901`：存储类那张账**每枚声明都挪落点**（实测 `S15` 连问两句、第二句的伴句点中间那一枚）。
        // 🔴 `D924`/🔴 `D923`：`static` 那一格**不许被一枚没写 `static` 的声明抹掉**的两面，按实测各自成格：
        // 对象侧只有「光写 `extern`」那一枚沿用先前那一位（`X2`/`X9`/`Z1` 三面 gcc 都收或照旧问，
        // 而一枚不写 `extern` 的 `int v;` 把格子换成 `false` —— 实测 `S15` 的第二问）；
        // 函数侧**任何**一枚没写 `static` 的都沿用（`Z6` `static void f(void); void f(void); static void f(void);`
        // gcc 两句都不交，而 `Y2`/`Y3`/`Z10` 三面「非 static 跟在 static 之后」全收）。
        if matches!(kind, D895Kind::Object | D895Kind::Func) {
            let sticky = match kind {
                D895Kind::Func => !written_static,
                D895Kind::Object => written_extern && !written_static,
                _ => false,
            };
            let keep = sticky
                && Self::d936_pick(&self.d901_main_static, name, &scope, |e| &e.2)
                    .map(|p| p.0)
                    .unwrap_or(false);
            Self::d936_push(
                &mut self.d901_main_static,
                name,
                (written_static || keep, written_extern, scope.clone(), sp.clone()),
                |e| &e.2,
                Self::d936_is_new_entity(kind, &scope, is_definition),
            );
        }
        let Some(prev) = prev else { return };
        if Self::d925_scope_splits(prev.0, &prev.4, prev.3, kind, &scope, is_definition)
            || prev.0 == kind
        {
            return;
        }
        self.diags.push(Diagnostic::err(
            "E1166",
            format!("‘{}’ redeclared as different kind of symbol", name),
            sp.clone(),
        ));
        self.diags.push(Self::d895_previous_note(&prev, name));
    }

    /// 🔴 `D896` 的唯一判据：同一作用域、同一种类而**类型冲突**。按实测只有三格相容：
    /// ①`Type` 自己相等（`int v; int v;`／`int v = 1; int v;`／`int f(int a); int f(int b);`／
    ///   `int f(); int f(void);` 空参数表与 `(void)` 在本站折成同一枚 ⇒ 同收，实测 J10/J12/J17/J18/H15）；
    /// ②同 tag 而任一方不完整（🟢 内核那一族 `extern struct pid *cad_pid;` + `struct pid *cad_pid;`，
    ///   实测 K11/L10/H8 的前半同收）；
    /// ③数组只有一边写下过边界（`extern int a[]; int a[3];`，实测 H9/H10/K9/K10/L6 同收）。
    /// 不相等就冲突，**不**借用 `types_compatible`：那一座是 `_Generic` 的相容读法，实测按它判会把
    /// `char`/`signed char`、`int`/`unsigned`、`void *`/`char *` 三对都折成相容，而 gcc 三对都问
    /// （实测 K1/K3/K20 两侧都 `rc=1` 不落产物）。`_Atomic` 那一格问的是限定符、不是类型 ⇒
    /// 交 🔴 `D899` 那句 `conflicting type qualifiers`（实测 L8/L9），本座一句不抢。
    /// 🔴 `D911` 唯一登记位：一枚 label **定义**落进名册。重名 ⇒ gcc 两句：硬错在第二枚名子上
    /// `duplicate label ‘X’`，伴句在第一枚名子上（与 🟢 `D895`/🟢 `D896` 同一枚 `E1167`、同一份抄本；
    /// 类型那一格 gcc 印 `void` —— label 自己占名词空间的另一格，实测 `V2` 4:3 + 2:3）。
    fn d911_note_label_def(&mut self, name: &str, sp: &Span) {
        // 🟢 `__label__` 声明过的名字绑到**最内层那枚声明实例**：兄弟块各自重开一枚，
        // 内核 `__get_user` 一族的多次展开因此互不相撞。同一实例里定义两次仍是 E1168。
        self.d911_prune_block_labels();
        let block_inst = self
            .d911_block_labels
            .iter()
            .rev()
            .find(|(_, n, _)| n == name)
            .map(|(_, _, id)| *id);
        if let Some(id) = block_inst {
            if self.d911_block_label_defs.insert(id) {
                self.d911_block_label_first.insert(id, sp.clone());
                if let Some(frame) = self.d911_labels.last_mut() {
                    if !frame.0.iter().any(|(n, _)| n == name) {
                        frame.0.push((name.to_string(), sp.clone()));
                    }
                }
                return;
            }
            let first = self
                .d911_block_label_first
                .get(&id)
                .cloned()
                .unwrap_or_else(|| sp.clone());
            self.d911_emit_duplicate_label(name, sp, &first);
            return;
        }
        let dup_first = self.d911_labels.last_mut().and_then(|frame| {
            if let Some((_, first)) = frame.0.iter().find(|(n, _)| n == name) {
                Some(first.clone())
            } else {
                frame.0.push((name.to_string(), sp.clone()));
                None
            }
        });
        if let Some(first) = dup_first {
            self.d911_emit_duplicate_label(name, sp, &first);
        }
    }

    /// `duplicate label ‘X’` + 第一枚落点的伴句（🔴 `D911`）。
    fn d911_emit_duplicate_label(&mut self, name: &str, sp: &Span, first: &Span) {
        let prev = (
            D895Kind::Object,
            first.clone(),
            "void".to_string(),
            true,
            String::new(),
            Type::Void,
        );
        self.diags.push(Diagnostic::err(
            "E1168",
            format!("duplicate label ‘{}’", name),
            sp.clone(),
        ));
        self.diags.push(Self::d895_previous_note(&prev, name));
    }

    /// 🟢 GNU `__label__ name;`：把 `name` 登记成**当前块**的局部标签（新实例号）。
    /// 深度取 `locals` 当前层；块出去后深度回退，登记由 `d911_prune_block_labels` 自然失效。
    fn d911_declare_block_label(&mut self, name: &str) {
        self.d911_prune_block_labels();
        let depth = self.locals.depth();
        let id = self.d911_block_label_next;
        self.d911_block_label_next += 1;
        self.d911_block_labels.push((depth, name.to_string(), id));
    }

    /// 丢掉已经离开作用域的 `__label__` 登记（按 `locals` 深度回退判）。
    fn d911_prune_block_labels(&mut self) {
        let depth = self.locals.depth();
        self.d911_block_labels.retain(|(d, _, _)| *d <= depth);
    }

    /// 🔴 `D860`：用到一枚 label —— `goto X` 与 `&&X` 记在同一格里（实测两侧都算「用」）。
    fn d911_note_label_use(&mut self, name: &str, sp: &Span) {
        if let Some(frame) = self.d911_labels.last_mut() {
            frame.1.push((name.to_string(), sp.clone()));
        }
    }

    /// 🔴 `D860` 的结算位：函数体读完 ⇒ 名册里没有的用到**逐枚各一句**（实测 `V5` 两形两句，本站
    /// 从前并成一句）。落点按实测是**那一枚用到它的位置**（`V1` 2:3 = `goto` 自己）；顺序按实测是
    /// **使用顺序的倒序**（`V5`：`goto lab2;` 在前、`goto zz;` 在后 ⇒ gcc 先报 `zz` 再报 `lab2`）。
    /// 已知残差：用到与函数定义写在**同一行**时 gcc 把落点折到函数起点（`u1.c` 1:1、`w1.c` 5:1），
    /// 本站仍落在 `goto` 自己 ⇒ ⚪ `D915`。
    fn d911_finish_label_frame(&mut self) {
        let Some(frame) = self.d911_labels.pop() else {
            return;
        };
        let mut seen: Vec<String> = vec![];
        let mut unresolved: Vec<(String, Span)> = vec![];
        for (name, use_sp) in frame.1.iter().rev() {
            if frame.0.iter().any(|(d, _)| d == name) || seen.contains(name) {
                continue;
            }
            seen.push(name.clone());
            unresolved.push((name.clone(), use_sp.clone()));
        }
        if let Some(parent) = self.d911_labels.last_mut() {
            for (name, sp) in unresolved.into_iter().rev() {
                parent.1.push((name, sp));
            }
            return;
        }
        for (name, use_sp) in unresolved {
            self.diags.push(Diagnostic::err(
                "E1169",
                format!("label ‘{}’ used but not defined", name),
                use_sp,
            ));
        }
    }

    // `sizeof(i)` 不该报 `E1158`（`20001018-1.c` 实测）
    fn prior_complete_array_type(&self, name: &str) -> Option<Type> {
        for t in [self.locals.get(name), self.globals.get(name)] {
            if let Some(Type::Array(_, ArraySize::Const(n))) = t {
                if *n > 0 {
                    return t.cloned();
                }
            }
        }
        None
    }

    /// 🔴 `D905`：一枚数组**写下的整串**下标尺寸（外层在前，与宿主的 `have ‘int[0][2]’` 同序）；
    /// 只要有一层是不完整的空括号或 VLA 就答 `None` —— 那一形不参与「尺寸不等」那一问，
    /// 正是 `d896_conflicting` 里那枚短路要保护的形状（`AA5`/`AA6`/`B12`~`B15`）。
    fn d905_dims(&self, ty: &Type, complete_zero: bool) -> Option<Vec<usize>> {
        let mut dims: Vec<usize> = Vec::new();
        let mut cur = ty;
        while let Type::Array(inner, sz) = cur {
            match sz {
                ArraySize::Const(n) if *n > 0 => {
                    dims.push(*n);
                    cur = &inner.base;
                },
                ArraySize::Const(0) if complete_zero => {
                    dims.push(0);
                    cur = &inner.base;
                },
                _ => return None,
            }
        }
        Some(dims)
    }

    /// 🔴 `D905` 的那一问：两枚**都是完整**数组而尺寸不等 ⇒ 撞。先前那一枚「写下的是 `[0]` 还是 `[]`」
    /// 取自主账里存下的**拼法串**（🟢 `D861` 那张名册已被本枚声明覆盖 ⇒ 不能再当先前的账读）；
    /// 本枚这一面读 `d905_written_zero`。
    fn d905_zero_bound_clash(
        &self,
        prev: &Type,
        prev_spelling: &str,
        new: &Type,
        name: &str,
    ) -> bool {
        let a = self.d905_dims(prev, prev_spelling.contains("[0]"));
        let b = self.d905_dims(new, self.d905_written_zero.contains(name));
        match (a, b) {
            (Some(x), Some(y)) => {
                x.len() == y.len() && x != y && (x.contains(&0) || y.contains(&0))
            },
            _ => false,
        }
    }

    /// 🔴 `D905` 的拼法座：写下 `[0]` 时把最外那一枚 `[]` 换成 `[0]`（宿主的顺序是**外层在前**：
    /// `int m[0][2]` ⇒ `have ‘int[0][2]’`）。只在本枚声明确实写下过 `[0]` 时动手 ⇒ 反面锚一枚不碰。
    fn d905_zero_bound_spelling(&self, ty: &Type, name: &str) -> String {
        let spelled = self.d895_type_spelling(ty);
        if self.d905_written_zero.contains(name) {
            if let Some(pos) = spelled.find("[]") {
                let mut out = spelled[..pos].to_string();
                out.push_str("[0]");
                out.push_str(&spelled[pos + 2..]);
                return out;
            }
        }
        spelled
    }

    fn d896_conflicting(&self, prev: &Type, new: &Type) -> bool {
        // 🔴 `D922`：档位那一问排在内容短路之前（两条 `conflicting types` 的句子
        // 拼法与 `struct S` 逐字一样，只有类型身份不同）。
        if self.d922_tag_redefined_pair(prev, new) {
            return true;
        }
        if prev == new {
            return false;
        }
        if matches!(prev, Type::Atomic(_)) || matches!(new, Type::Atomic(_)) {
            return false;
        }
        if Self::tag_compatible(prev, new) || self.d896_same_named_tag(prev, new) {
            return false;
        }
        // 函数那一格要**钻进去**：tag 藏在返回与参数里，顶层看不见（实测 libiberty
        // `pex-unix.c`/`pex-common.c`/`simple-object.c` 三枚真文件：两句拼法逐字相同而照交 = 过拒真程序）
        if let (Type::Func(r1, p1), Type::Func(r2, p2)) = (prev, new) {
            let items_same = p1.len() == p2.len()
                && !self.d896_conflicting(&r1.base, &r2.base)
                && !p1
                    .iter()
                    .zip(p2)
                    .any(|(a, b)| self.d896_conflicting(&a.base, &b.base));
            if items_same {
                return false;
            }
        }
        if let (Type::Array(ea, sa), Type::Array(eb, sb)) = (prev, new) {
            let open = |s: &ArraySize| matches!(s, ArraySize::Const(0));
            // gcc 只要求元素类型一致（C11 6.7.6.2p6；`20010202-1.c`/`pr77754-5.c`）
            let vm = |s: &ArraySize| matches!(s, ArraySize::Var(_));
            if (open(sa) || open(sb) || vm(sa) || vm(sb))
                && !self.d896_conflicting(&ea.base, &eb.base)
            {
                return false;
            }
        }
        // 判据得把指针钻下去才摸得到上面那条变长维规则（`20010202-1.c` 实测）
        if let (Type::Ptr(a), Type::Ptr(b)) = (prev, new) {
            if a.quals == b.quals
                && a.addr_space == b.addr_space
                && !self.d896_conflicting(&a.base, &b.base)
            {
                return false;
            }
        }
        // `const struct sockaddr *` 照收（`pr34885.c` 的 `sendto`、`pr46866.c` 同形）
        for (u, o) in [(prev, new), (new, prev)] {
            if let Type::Union(_, fields, ..) = u {
                if self
                    .d1034_transparent_unions
                    .contains(&(Arc::as_ptr(fields) as usize))
                {
                    if let Some(f) = fields.first() {
                        if !self.d896_conflicting(
                            &Self::d1034_no_restrict(&f.ty),
                            &Self::d1034_no_restrict(o),
                        ) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    fn d1034_no_restrict(ty: &Type) -> Type {
        let strip = |q: &QualType| QualType {
            base: Self::d1034_no_restrict(&q.base),
            quals: QualifierFlags::from_bits(q.quals.bits() & !QualifierFlags::RESTRICT.bits()),
            addr_space: q.addr_space,
        };
        match ty {
            Type::Ptr(q) => Type::Ptr(TyBox::new(strip(q))),
            Type::Array(q, n) => Type::Array(TyBox::new(strip(q)), n.clone()),
            other => other.clone(),
        }
    }

    /// 🔴 `D896` 第三格：一枚**具名** tag 就是同一枚类型（C11 6.2.5p22）。本站的 `Type::Struct`
    /// 还带着字段、对齐、`reverse_sso` 这些折算出来的元数据 ⇒ 同一枚 tag 在原型与定义两处可以折得
    /// `!=`（实测 libiberty `pex-unix.c`/`pex-common.c`/`simple-object.c` 三枚真文件：硬错与伴句的
    /// 拼法**逐字相同**而两句照交 = 过拒真程序）。指针与数组那一层先钻过去再比 tag；**匿名** tag
    /// 不算（每一回写都是新的一枚）。
    /// 🔴 `D899` 伴句那一格的实测分界：带 tag 的记录留着顶层 qual，标量折掉。
    fn d899_note_keeps_qual(ty: &Type) -> bool {
        matches!(ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _))
    }

    /// 顶层 qual 的拼法（顺序按 gcc：`const volatile`）。
    /// 🔴 `D899`：一枚名子名下的**全部**顶层限定符 —— 写下的（`var_quals`）与名册里记着的。 /// 实测 `typeof(N)` 折的是这一枚合起来的账，不是「写过什么」那半张。
    /// 一处留档的作用域串形如 `<是否嵌套|文件>|<函数名>|<序号>`（`false|…` = 文件作用域）。
    /// 判它「在本函数里看得见吗」：文件作用域的那一格谁都能读，函数那一格只给同名函数。
    fn d899_scope_visible_here(sc: &str, cur: Option<&str>) -> bool {
        if Self::d936_scope_is_file(sc) {
            return true;
        }
        match cur {
            Some(c) => sc.split('|').nth(1) == Some(c),
            None => false,
        }
    }

    fn d899_effective_quals(&self, name: &str) -> crate::ast::QualifierFlags {
        let mut q = self
            .var_qual_of(name)
            .unwrap_or(crate::ast::QualifierFlags::NONE);
        if let Some(list) = self.d899_main_quals.get(name) {
            // 只认**本函数**（以及文件作用域）那一份：这张表按名子攒全 TU 的留档，
            // 跨函数一律 OR 进来会把另一个函数里 `const` 的 `rseq` 借给本函数的
            // `struct rseq *rseq`，`typeof(rseq)` 于是凭空带上 `const`
            // （内核 `rseq_set_ids_get_csaddr` 的 E0030 假错就是这个形状）。
            let cur = self.current_function.as_deref();
            for (prev, sc) in list {
                if Self::d899_scope_visible_here(sc, cur) {
                    q = crate::ast::QualifierFlags::from_bits(q.bits() | prev.bits());
                }
            }
        }
        q
    }

    /// 🔴 `D899`：这一枚声明符**自己写下的**顶层 qual —— 一座判据、四位读者
    /// （数组臂、带初值臂、`;` 臂、`,` 臂）。`Ptr` 只认 declarator 那一层，其余认说明符串。
    /// `_Atomic` 前缀在 `Type` 里没有归宿、只留在 `atomic_spec_written` 那枚旗上 ⇒ 非指针那一格
    /// 在这里按实测并进 `ATOMIC`（`Q4` 修前 `rc=0` 落产物 = 假收非法程序）；指针那一格
    /// `_Atomic int *p` 的原子位属于所指、不许记到 `p` 自己头上（与 🟢 `D702` 同一分界）。
    fn d899_written_quals(&self, ty: &Type) -> crate::ast::QualifierFlags {
        if matches!(ty, Type::Ptr(_)) {
            return self.decl_quals;
        }
        let written = self.spec_quals | self.decl_quals;
        if self.atomic_spec_written {
            crate::ast::QualifierFlags::from_bits(
                written.bits() | crate::ast::QualifierFlags::ATOMIC.bits(),
            )
        } else {
            written
        }
    }

    /// 🔴 `D899`：把 `typeof(N)` 带来的那一截并进这一支 declarator 的顶层限定符账。
    fn d899_with_typeof(&self, base: crate::ast::QualifierFlags) -> crate::ast::QualifierFlags {
        crate::ast::QualifierFlags::from_bits(base.bits() | self.d899_typeof_quals.bits())
    }

    /// 🔴 `D919`：把「这一枚函数 declarator 写下的顶层 qual」按档折成返回类型那一格的账。
    /// 真源 `gcc/c/c-decl.cc` 的 `grokdeclarator`：`flag_isoc23 ⇒ 0`、`flag_isoc11 ⇒ &= TYPE_QUAL_ATOMIC`、
    /// 否则全留。只取 `const`/`volatile`/`_Atomic` 三位 —— `restrict` 归指针那一层（实测在本问之外）。
    /// 唯一写位在 `parse_var_or_func` 的函数 declarator 那一臂（牙齿「摘掉写位」咬的就是这一枚）。
    fn d919_fold_ret_quals(&self) -> crate::ast::QualifierFlags {
        use crate::ast::QualifierFlags as Q;
        let written = self.spec_quals | if self.atomic_spec_written { Q::ATOMIC } else { Q::NONE };
        let kept = match self.opts.ret_qual_fold {
            crate::cli::RetQualFold::Fold => Q::NONE,
            crate::cli::RetQualFold::KeepAtomic => written & Q::ATOMIC,
            crate::cli::RetQualFold::Keep => written,
        };
        kept & (Q::CONST | Q::VOLATILE | Q::ATOMIC)
    }

    /// 🔴 `D919` 的判据一枚：两枚返回 qual 成不成对。**`volatile` 不算** ——
    /// `gcc/c/c-typeck.cc:2115` 的 `function_types_compatible_p` 把两侧的 `volatile` 都剥掉再比，
    /// 只为此交一句 `function return types not compatible due to ‘volatile’`（那一句另登 ⚪）。
    fn d919_ret_quals_clash(
        prev: crate::ast::QualifierFlags,
        new: crate::ast::QualifierFlags,
    ) -> bool {
        let without_vol = |q: crate::ast::QualifierFlags| {
            crate::ast::QualifierFlags::from_bits(
                q.bits() & !crate::ast::QualifierFlags::VOLATILE.bits(),
            )
        };
        without_vol(prev) != without_vol(new)
    }

    /// 🔴 `D919` 的两面措辞：qual 写在类型拼法**之前**（实测 `Y8` 的 `; have ‘const int(void)’` 与
    /// `Y1` 的伴句 `‘const int(void)’` 各带自己那一枚）。措辞仍复用 🟢 `D899` 那份 `d899_qual_pre`。
    fn d919_spell_with_ret_quals(spell: String, q: crate::ast::QualifierFlags) -> String {
        let pre = Self::d899_qual_pre(q);
        if pre.is_empty() {
            spell
        } else {
            format!("{} {}", pre, spell)
        }
    }

    /// `previous declaration/definition of ‘X’ with type ‘T’` 那一句的唯一住处：🟢 `D895`/`D900`
    /// 那两座与本枚 🔴 `D921` 的伴句共用一份抄本、一枚码（`type_spell` 已带书名号）。
    fn d895_previous_note_at(word: &str, name: &str, type_spell: &str, sp: &Span) -> Diagnostic {
        Diagnostic::note(
            "E1167",
            format!("previous {} of ‘{}’ with type {}", word, name, type_spell),
            sp.clone(),
        )
    }

    /// 🔴 `D902`/`D921` 那句伴句 `originally defined here` 的唯一住处（一句一抄本）。
    fn d902_note_originally_here(&mut self, sp: &Span) {
        self.diags
            .push(Diagnostic::note("E1175", "originally defined here", sp.clone()));
    }

    /// 🔴 `D921` 的三句抄本，各住一处（一句一抄本）。
    fn d921_redeclaration_of_enum_msg(nm: &str) -> String {
        format!("redeclaration of ‘enum {}’", nm)
    }

    fn d921_conflicting_redefinition_of_enum_msg(ty_spell: &str) -> String {
        format!("conflicting redefinition of enum ‘{}’", ty_spell)
    }

    fn d921_redeclaration_of_enumerator_msg(nm: &str) -> String {
        format!("redeclaration of enumerator ‘{}’", nm)
    }

    fn d921_conflicting_redeclaration_of_enumerator_msg(nm: &str) -> String {
        format!("conflicting redeclaration of enumerator ‘{}’", nm)
    }

    /// 🔴 `D921` 座位一·开体那一半：C17 及以前，同一作用域里同一枚具名 enum tag **定义**第二遍 ⇒
    /// 一句 `redeclaration of ‘enum E’`（落点在新 tag 名子）+ 伴句 `originally defined here`
    /// （落在上一枚定义的 tag 名子）。实测这一句**不看成员**（`Q1 {A}`↔`{B}`、`P1 {A}`↔`{A}` 同问），
    /// 与 🟢 `D902` 的 struct/union 那一问不同（那一枚 C23 档还换一句抄本，本枚 C23 整档不问这一句）。
    /// 返回值 = 上一枚定义的（名子落点, 签名），留给收体那一半比。
    fn d921_enum_tag_open(
        &mut self,
        nm: &str,
        nm_sp: &Span,
    ) -> Option<(Span, (bool, Vec<(String, i64)>))> {
        if nm.is_empty() {
            return None;
        }
        let key = (self.d895_scope_key(), nm.to_string());
        let prev = self.d921_enum_defs.get(&key).cloned();
        if !self.opts.is_c23 {
            if let Some((prev_sp, _)) = &prev {
                self.diags.push(Diagnostic::err(
                    "E1179",
                    Self::d921_redeclaration_of_enum_msg(nm),
                    nm_sp.clone(),
                ));
                self.d902_note_originally_here(prev_sp);
            }
        }
        prev
    }

    /// 🔴 `D921` 座位一·收体那一半：C23 档成员（名 + 值）与底层类型旗**一字不差**的重定义整句不问
    /// （`P1`～`P3`/`W16`/`V7` 实测四档全收），换了才问一句 `conflicting redefinition of enum ‘enum E’`。
    /// 落点按实量在**本体内最后一枚枚常量的名子**上（`Q1` 1:24、`Q5` 1:27 那枚是**多出来的** `B`、
    /// `Q3` 1:30、`V2` 1:31 ⇒ 不是 tag 名子，也不是第一枚），且**没有伴句**。最后把本枚定义挪进名册
    /// （`P8`/`X1` 三枚连写问两句、第二句的伴句点第二枚 ⇒ 每枚定义都挪）。
    fn d921_enum_tag_close(
        &mut self,
        nm: &str,
        nm_sp: &Span,
        prev: Option<(Span, (bool, Vec<(String, i64)>))>,
        sig: (bool, Vec<(String, i64)>),
        last_sp: Option<Span>,
    ) {
        if nm.is_empty() {
            return;
        }
        if self.opts.is_c23 {
            if let Some((_, prev_sig)) = &prev {
                if prev_sig != &sig {
                    let ty = Type::Enum(Sym::intern(nm), std::sync::Arc::new(Vec::new()), None);
                    let spell = self.d861_base_spelling(&ty);
                    let sp = last_sp.clone().unwrap_or_else(|| nm_sp.clone());
                    self.diags.push(Diagnostic::err(
                        "E1180",
                        Self::d921_conflicting_redefinition_of_enum_msg(&spell),
                        sp,
                    ));
                }
            }
        }
        let key = (self.d895_scope_key(), nm.to_string());
        // 🔴 `D921` 反面一格：**空体不算一枚定义**（实测 `K2 { }; { A };` 一句不问、`P5 { }; { };`
        // 两句不问 ⇒ 空体不进名册；而 `K1 { A }; { };` 与 `K3 { A }; { A }; { };` 那一问照问、
        // C23 的落点退回 tag 名子（体内没枚常量可站）。
        if !sig.1.is_empty() {
            self.d921_enum_defs.insert(key, (nm_sp.clone(), sig));
        }
    }

    /// 🔴 `D921` 座位二（同 ⚪ `D910`）：一枚枚常量的名字在本作用域里**已经有用过**那一问。三面按实测划：
    /// ①**同一体内重名** ⇒ 普通那一句，伴句的类型拼 `int`（`Z1 { A, A, A }` 两句 1:13/1:10 与
    ///   1:16/1:13 ⇒ 名册随体内每一枚挪；隐式值还**连着递增**：`{ A = 5, A }` 的第二枚 A 值 = 6 ⇒
    ///   `V3 { A = 5, A }; { A = 6 };` 在 C23 不问枚常量、`V4` 的 `{ A = 5 }` 问）。
    /// ②**别家 tag／匿名**重用同名 ⇒ 普通那一句，伴句拼 `enum E`／`enum <anonymous>`，**两档同读、不看值**
    ///   （`R2`/`R6`/`Y12`/`U10`）。
    /// ③**同一枚 tag 的上一枚定义**重用同名 ⇒ C17 及以前照样问普通那一句（`W14` 值相同也问），
    ///   C23 只在**值不同**时换成 `conflicting redeclaration of enumerator`（`Q4`/`W3`/`V4`/`V8` 问、
    ///   `V3`/`Q5` 不问）。
    /// 另按 `V1`/`Z4`/`W2`/`W9` 划一格：本体内某一名**已经打在「已完成的 enum」上问过** ⇒ 本体内该名
    /// 再出现不再问（`V1 { A }; { A, A, A };` 在 C17 只问一枚），而**名册照样挪**（`R6` 三家用同名 A、
    /// 第三枚的伴句点第二家；`Z1` 的两枚都打在体内 ⇒ 照样逐枚问）。
    fn d921_ask_enumerator(
        &mut self,
        seq: u64,
        body_tag: &str,
        name: &str,
        sp: &Span,
        val: i64,
        asked: &mut HashSet<String>,
    ) {
        let key = (self.d895_scope_key(), name.to_string());
        let prev = self.d921_enum_consts.get(&key).cloned();
        // 🔴 `D921` 的反面一格：这名子**如今**在 🟢 `D895` 那张种类账里不是枚常量（`U3`
        // `enum E { A }; int A; enum E { A };` ⇒ gcc 只交跨种类那两句，枚常量这一问整问让路）。
        let still_enumerator = match Self::d936_pick(&self.d895_kind, name, &key.0, |e| &e.4) {
            Some((k, _, _, _, _, _)) => matches!(k, D895Kind::EnumConst),
            None => true,
        };
        if let Some((p_sp, p_val, p_owner, p_seq)) = prev {
            if !still_enumerator {
                // 让路：不问（名册在下面照样挪）。
            } else if asked.contains(name) {
                // 本体内这名已在「已完成的 enum」那一格问过了 ⇒ 不再问（名册在下面照样挪）。
            } else if p_seq == seq {
                self.d921_push_enumerator(false, name, sp, &p_sp, "‘int’");
            } else {
                let same_tag = !body_tag.is_empty() && p_owner == body_tag;
                let conflicting = self.opts.is_c23 && same_tag;
                if !conflicting || p_val != val {
                    let spell = self.d921_owner_spelling(&p_owner);
                    self.d921_push_enumerator(conflicting, name, sp, &p_sp, &spell);
                    asked.insert(name.to_string());
                }
            }
        }
        self.d921_enum_consts
            .insert(key, (sp.clone(), val, body_tag.to_string(), seq));
    }

    /// 🔴 `D921` 座位二的两句各一位：`conflicting` 那一面只在 C23 的「同一枚 tag 值不同」那一格。
    fn d921_push_enumerator(
        &mut self,
        conflicting: bool,
        name: &str,
        sp: &Span,
        prev_sp: &Span,
        owner_spell: &str,
    ) {
        let (code, msg) = if conflicting {
            ("E1182", Self::d921_conflicting_redeclaration_of_enumerator_msg(name))
        } else {
            ("E1181", Self::d921_redeclaration_of_enumerator_msg(name))
        };
        self.diags.push(Diagnostic::err(code, msg, sp.clone()));
        self.diags
            .push(Self::d895_previous_note_at("definition", name, owner_spell, prev_sp));
    }

    /// 🔴 `D921` 伴句里那枚主人的拼法：匿名那一格交给 🟢 `D861` 那座（实测 `enum <anonymous>`），
    /// 本站不留第二份拼法表。
    fn d921_owner_spelling(&self, owner: &str) -> String {
        let ty = Type::Enum(Sym::intern(owner), std::sync::Arc::new(Vec::new()), None);
        format!("‘{}’", self.d861_base_spelling(&ty))
    }

    /// 🔴 `D902` 的唯一座位：同一作用域里同一枚 tag **定义**第二遍。三格按实测：
    /// ①种类要同（`struct S` 与 `union S` 各占一格，实测 `G1`/`G2` 两族互不见）；
    /// ②作用域要同（实测 `G10` 两枚函数体里各定义一枚 `struct L` ⇒ gcc 两句都不交）；
    /// ③**档位**：C17 及以前成员一字不差也照问（`G1`-`G8`/`G11`/`G12`/`G15`/`G16`/`G18` 四档同读），
    ///    C23 只问「成员不同」那一面，且换一句 `redefinition of struct or union ‘struct S’`
    ///    （实测 `G6`/`G14`：`gnu23`/`c23` 交这一句，早四档交 `redefinition of ‘struct S’`）。
    /// 硬错落在**第二枚 tag 的名子**（实测 `G1` 1:29）、伴句 `originally defined here` 落在**第一枚**
    /// （`G1` 1:8）；`G18` 三枚连问两句、伴句跟着挪 ⇒ 本册每次问也每次挪。
    /// 🔴 `D929`/⚪ `D907` 那句的唯一住处（一句一抄本）。
    fn defined_as_wrong_kind_of_tag_msg(nm: &str) -> String {
        format!("\u{2018}{}\u{2019} defined as wrong kind of tag", nm)
    }

    /// 🔴 `D927` 站的邻格量新座：同一作用域里一枚 tag 名**换了种类** ⇒ 一句
    /// `‘X’ defined as wrong kind of tag`，落点在**这一枚出现的 tag 名子**。三面按实测划：
    /// ①一次出现算一位，**定义、前向声明、使用位都算**（`T5` `struct S; union S { int a; };` 问 1:17、
    /// `U1` `union S { int a; }; struct S;` 问 1:28、`V2` 的 `sizeof (union S)` 也问）；
    /// ②名册**每次出现都挪**且比的是**上一枚**（`V1` 三枚连写问两句 1:17/1:25；`V3`
    /// `union S {…}; struct S; union S;` 连回头那一枚也照问 1:28/1:37 ⇒ 不是与「第一枚」比）；
    /// ③**分作用域**（`U6`/`U7`/`U8`：块作用域里同名另一种两档都收 ⇒ 与 🟢 `D902` 同一枚键）。
    /// 种类换了之后本站**仍把新种类记进去**（不换 `struct_defs` 那本旧账 —— 那一本按名合表是
    /// 🔴 `D922` 的另一问），本座只管那一句。
    fn d929_ask_wrong_kind(&mut self, kind: char, nm: &str, nm_sp: &Span) {
        if nm.is_empty() {
            return;
        }
        let key = (self.d895_scope_key(), nm.to_string());
        if let Some(prev) = self.d929_tag_kind.get(&key).copied() {
            if prev != kind {
                self.diags.push(Diagnostic::err(
                    "E1178",
                    Self::defined_as_wrong_kind_of_tag_msg(nm),
                    nm_sp.clone(),
                ));
            }
        }
        self.d929_tag_kind.insert(key, kind);
    }

    fn d902_note_tag_def(
        &mut self,
        is_union: bool,
        nm: &str,
        fields: &[crate::ast::Field],
        sp: Option<Span>,
    ) {
        let Some(sp) = sp else { return };
        if nm.is_empty() {
            return;
        }
        let kind = if is_union { 'u' } else { 's' };
        let kw = if is_union { "union" } else { "struct" };
        let sig = self.d902_field_sig(fields);
        let key = (self.d895_scope_key(), kind, nm.to_string());
        if let Some((prev_sp, prev_sig)) = self.d902_tag_defs.get(&key).cloned() {
            let same = prev_sig == sig;
            if !self.opts.is_c23 || !same {
                let msg = if self.opts.is_c23 {
                    format!("redefinition of struct or union ‘{kw} {nm}’")
                } else {
                    format!("redefinition of ‘{kw} {nm}’")
                };
                self.diags.push(Diagnostic::err("E1174", msg, sp.clone()));
                // 🔴 `D922`：这一枚 tag 在本作用域里已经不是「同一枚定义」了 ⇒
                // 记下名字，供 `d896_conflicting` 按档位问类型同一性。
                self.d922_redefined_tags
                    .insert((key.0.clone(), kind.to_string(), nm.to_string()));
                self.d902_note_originally_here(&prev_sp);
            }
        }
        self.d902_tag_defs.insert(key, (sp, sig));
    }

    /// 🔴 `D902` 用来判「成员一字不差」的签名座：成员名 + 拼法（拼法仍复用 🟢 `D896` 站立的
    /// `d895_type_spelling`，本站不留第二份拼法表）。
    fn d902_field_sig(&self, fields: &[crate::ast::Field]) -> String {
        fields
            .iter()
            .map(|f| format!("{}:{}", f.name, self.d895_type_spelling(&f.ty)))
            .collect::<Vec<_>>()
            .join(";")
    }

    fn d899_qual_pre(q: crate::ast::QualifierFlags) -> String {
        let mut out = String::new();
        if q.is_const() {
            out.push_str("const");
        }
        if q.is_volatile() {
            out.push_str(if out.is_empty() { "volatile" } else { " volatile" });
        }
        if q.is_atomic() {
            out.push_str(if out.is_empty() { "_Atomic" } else { " _Atomic" });
        }
        out
    }

    /// 🔴 `D922`：C17 及以前，同一枚具名 tag **定义两遍**之后，跨在重定义两侧的
    /// 同名记录是**两枚不同的类型**（C11 6.2.5p22；`G4`/`G5` 六档实测：
    /// gnu89/c99/c11/c17 交 `conflicting types`，gnu23/c23 两侧都收）。
    /// 三格一起才答：①两侧是同一枚具名 struct/union tag；②这枚 tag 本作用域里
    /// 被 🟢 `D902` 问过重定义（名册有它）；③两枚声明各自指向的不是同一枚
    /// `fields` 实例（前向声明/使用位由 `struct_defs` 回填 ⇒ 与定义共享同一枚
    /// `Arc`，不会误伤合法重声明）。判据排在 `prev == new` / `tag_compatible`
    /// 两枚短路**之前**：那两枚折的是内容，本座问的是定义实例。
    /// **档位线不住在本座**（`H7`/`H8` 六档实测）：C23 且成员一字不差的冗余
    /// tag 定义 ⇒ `D902` 不发射 `redefinition`、名册不写 ⇒ 本座自然不答（`G4`/`G5`
    /// gnu23 收）；C23 成员不同、以及 C17 及以前的所有重定义 ⇒ `D902` 发射并
    /// 写名册 ⇒ 本座照问 `conflicting types`。
    fn d922_tag_redefined_pair(&self, a: &Type, b: &Type) -> bool {
        fn core(t: &Type) -> &Type {
            match t {
                Type::Ptr(inner) => core(&inner.base),
                Type::Array(inner, _) => core(&inner.base),
                other => other,
            }
        }
        let (na, fa, nb, fb, kind) = match (core(a), core(b)) {
            (Type::Struct(na, fa, _, _, _), Type::Struct(nb, fb, _, _, _)) => (na, fa, nb, fb, "s"),
            (Type::Union(na, fa, _, _, _), Type::Union(nb, fb, _, _, _)) => (na, fa, nb, fb, "u"),
            _ => return false,
        };
        if na.is_empty() || na != nb {
            return false;
        }
        let key = (self.d895_scope_key(), kind.to_string(), na.to_string());
        self.d922_redefined_tags.contains(&key) && !Arc::ptr_eq(fa, fb)
    }

    fn d896_same_named_tag(&self, a: &Type, b: &Type) -> bool {
        fn core(t: &Type) -> &Type {
            match t {
                Type::Ptr(inner) => core(&inner.base),
                Type::Array(inner, _) => core(&inner.base),
                other => other,
            }
        }
        fn named(t: &Type) -> Option<(&'static str, &str)> {
            match t {
                Type::Struct(n, _, _, _, _) if !n.is_empty() => Some(("s", n)),
                Type::Union(n, _, _, _, _) if !n.is_empty() => Some(("u", n)),
                Type::Enum(n, _, _) if !n.is_empty() => Some(("e", n)),
                _ => None,
            }
        }
        match (named(core(a)), named(core(b))) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        }
    }

    /// 🔴 `D896`：同一作用域、同一种类、类型冲突 ⇒ gcc 两句。硬错点在**这一枚新声明符的标识符**上
    /// （实测 H1 1:12、J15 1:64、K6 1:23），伴句点在**先前那一枚名子**上（H1 1:5、K5 1:7）。
    /// 伴句与 🔴 `D895` 同一枚码、同一份抄本。判据按实测读**两枚不同的账**：对象/函数一族比**主账**
    /// （同一作用域第一枚，实测 P1/Q1/Q2/Q4/Q5/Q6 六形的伴句都点第一枚），typedef 一族比**最新一枚**
    /// （实测 P4 `typedef int T; typedef long T; typedef float T;` 的第二句点 1:29 的 ‘T’ {aka ‘long int’}）。
    fn d896_ask_conflicting(
        &mut self,
        name: &str,
        kind: D895Kind,
        new: &Type,
        sp: &Span,
        new_is_def: bool,
        new_static: bool,
        new_extern: bool,
    ) -> bool {
        if name.is_empty() {
            return false;
        }
        let scope = self.d895_scope_key();
        let prev = match kind {
            D895Kind::Object | D895Kind::Func => {
                Self::d936_pick(&self.d896_main, name, &scope, |e| &e.4)
            },
            _ => Self::d936_pick(&self.d895_kind, name, &scope, |e| &e.4),
        };
        let Some(prev) = prev else { return false };
        // 🔴 `D925`：分格那一面交给共用的判据（只让给「块作用域里给函数写的那一枚声明」）。
        if Self::d925_scope_splits(prev.0, &prev.4, prev.3, kind, &scope, new_is_def)
            || prev.0 != kind
        {
            return false;
        }
        // 🔴 `D919`：函数**返回那一格**的顶层 qual 不成对 ⇒ 交 `E0007` 那一对句子（发射位仍只有
        // 🟢 `D896` 那一座，本枚只把「合不合」这一问答出来，措辞由那两座各自的前缀位负责）。
        // 这一问排在 🟢 `D900` 的 `redefinition` **之前**（实测 `Y10`：两枚都是定义时宿主交的还是
        // `conflicting types`），也**不受**第四格「空括号让路」的影响（实测 `Y17`：让路只让参数那一面，
        // 返回这一格照问），且只管**函数 declarator** 这一支（对象位归 🟢 `D899`）。
        let mut d919_prev_q = crate::ast::QualifierFlags::NONE;
        let mut d919_new_q = crate::ast::QualifierFlags::NONE;
        let mut d919_clash = false;
        if matches!(kind, D895Kind::Func) {
            d919_prev_q = Self::d936_pick(&self.d919_ret_quals, name, &scope, |e| &e.1)
                .map(|(q, _)| q)
                .unwrap_or(crate::ast::QualifierFlags::NONE);
            d919_new_q = self
                .d919_written_ret_quals
                .get(name)
                .copied()
                .unwrap_or(crate::ast::QualifierFlags::NONE);
            d919_clash = Self::d919_ret_quals_clash(d919_prev_q, d919_new_q);
        }
        // 第四格的按档那一枚：括号里**什么参数都没写** ⇒ 非 C23 档不规定参数，与任何原型相容；
        // 新写的一枚（`d896_params_unspecified`）与先前写下空括号的那一枚（`d896_unspec_proto`）都要让路。
        if matches!(kind, D895Kind::Func)
            && !d919_clash
            && ((self.d896_params_unspecified && !self.opts.is_c23)
                || self.d896_unspec_proto.contains(name))
        {
            return false;
        }
        let mut conflicting = self.d896_conflicting(&prev.5, new);
        // 🔴 `D1027`：形参里写下的函数指针参数表是 `()` ⇒ 那一枚**不规定参数**，
        // 与任何同返回值的函数指针相容（C11 6.7.6.3p15；gcc 15.3.0 实测：
        //   `void bar(int (*)()); void bar(int (*)(int));`          rc=0
        //   `void bar(int (*)(int)); void bar(int (*)());`          rc=0
        //   `void bar(int (*)()); void bar(int (*)(int, char *));`  rc=0（个数不看）
        //   `void bar(int (*)()); void bar(char *(*)(int));`        E0007（返回不同）
        //   `void bar(int (*)()); void bar(int (*)(void));`         rc=0
        //）。账上此刻是 **prev** 那一枚写下的旗（写手 `d1027_note_decl` 在 ask 之后才
        // 覆盖）；new 那一枚的旗直接读它自己的 `Param.unproto_params`——类型层不带
        // `()` 与 `(void)` 的区分位，旗只能这样对齐枚位。
        if conflicting && matches!(kind, D895Kind::Func) {
            if let (Type::Func(r1, p1), Type::Func(r2, p2)) = (&prev.5, new) {
                let prev_flags = self
                    .d1027_decl_unproto
                    .get(name)
                    .cloned()
                    .unwrap_or_default();
                let new_flags = self.d1027_new_unproto.clone();
                let unproto = |i: usize, v: &[bool]| v.get(i).copied().unwrap_or(false);
                fn fn_ret_of(q: &QualType) -> &Type {
                    match &q.base {
                        Type::Ptr(inner) => match &inner.base {
                            Type::Func(r, _) => &r.base,
                            other => other,
                        },
                        other => other,
                    }
                }
                let pair_ok = p1.iter().zip(p2).enumerate().all(|(i, (a, b))| {
                    // 旗枚：`()` 不规定参数 ⇒ 这一枚与**任何**同返回值的函数指针相容；
                    // 比的是剥掉指针层之后那枚函数类型的返回（`Ptr(Func)` 一层；间接
                    // 多层的先只管一层 —— torture 语料就是一层）。非旗枚：照比。
                    if unproto(i, &prev_flags) || unproto(i, &new_flags) {
                        !self.d896_conflicting(fn_ret_of(a), fn_ret_of(b))
                    } else {
                        !self.d896_conflicting(&a.base, &b.base)
                    }
                });
                // 数量不齐时：有旗的那一侧让路（`()` 不规定个数）。
                let count_ok = p1.len() == p2.len()
                    || prev_flags.iter().any(|f| *f)
                    || new_flags.iter().any(|f| *f);
                if pair_ok && count_ok && !self.d896_conflicting(&r1.base, &r2.base) {
                    conflicting = false;
                }
            }
        }
        // 🔴 `D905`：上面那一枚「任一侧 `Const(0)` 即算合」的短路是为不完整的 `[]` 立的；
        // 写下的 `[0]` 是一枚完整类型 ⇒ 两枚都完整而尺寸不等时要把这一格按宿主问回来。
        if !conflicting {
            conflicting = self.d905_zero_bound_clash(&prev.5, &prev.2, new, name);
        }
        // 🔴 `D922`：本户按档位改判出来的「类型不合」不许把 🟢 `D899` 的顶层限定符
        // 那一问吃掉（实测 `Q7` `const struct S { int a; } v; struct S { int a; } v;`
        // C17 及以前宿主交的仍是 `conflicting type qualifiers`）。两位读者各只一枚问。
        if !conflicting || self.d922_tag_redefined_pair(&prev.5, new) {
            // 🔴 `D899`：顶层限定符不合 ⇒ gcc 另一句（没有 `; have ‘…’` 那一截），
            // 伴句仍同一份 `E1167` 抄本。实测两面：先前是标量时伴句把顶层 qual 折掉
            // （`Q1` 印 `int`），先前是带 tag 的记录时留着（`Q7`/`Q22` 印 `const struct S`）。
            let new_q = self
                .var_qual_of(name)
                .unwrap_or(crate::ast::QualifierFlags::NONE);
            let prev_q = Self::d936_pick(&self.d899_main_quals, name, &scope, |e| &e.1)
                .map(|(q, _)| q)
                .unwrap_or(crate::ast::QualifierFlags::NONE);
            if new_q != prev_q && matches!(kind, D895Kind::Object) {
                let mut prev = prev.clone();
                if Self::d899_note_keeps_qual(&prev.5) {
                    let pre = Self::d899_qual_pre(prev_q);
                    if !pre.is_empty() {
                        prev.2 = format!("{} {}", pre, prev.2);
                    }
                }
                self.diags.push(Diagnostic::err(
                    "E1172",
                    format!("conflicting type qualifiers for ‘{}’", name),
                    sp.clone(),
                ));
                self.diags.push(Self::d895_previous_note(&prev, name));
                return true;
            }
        }
        // 🔴 `D900`：两枚**都是定义**（对象有初值、函数有体）⇒ `redefinition of ‘X’`。这一问排在
        // 类型那一问**之前**、排在顶层 qual 那一问**之后**（实测 `Q19` `const int v = 1; int v = 2;`
        // 交的是 🟢 `D899` 那句，`R12` 两枚 qual 相同才交本句；`R3` 类型也不相容时本句仍抢先）。
        // 伴句仍复用 `E1167` 那一份抄本（该抄本自 🟢 `D901` 起**六位**读者）。落点在新声明符的标识符。
        // 🔴 `D919`：返回那一格不成对时本问抢先（实测 `Y10` 两枚都是定义 ⇒ 宿主交的还是
        // `conflicting types`）⇒ 🟢 `D900` 那一臂外面套这一枚闸，臂本身一字未动（改钉留痕在册）。
        if !d919_clash && prev.3 && new_is_def && matches!(kind, D895Kind::Object | D895Kind::Func)
        {
            self.diags.push(Diagnostic::err(
                "E1173",
                format!("redefinition of ‘{}’", name),
                sp.clone(),
            ));
            self.diags.push(Self::d895_previous_note(&prev, name));
            return true;
        }
        if conflicting || d919_clash {
            let have = self.d905_zero_bound_spelling(new, name);
            // 🔴 `D919` 的两面措辞：各按自己写下的那一层顶层 qual 前缀（实测 `Y8` 的 have 带、
            // `Y1` 的伴句带、`Y20`/`V2` 那两枚差文也一并翻正）。非函数那一族这两枚旗恒为 `NONE`
            // ⇒ 前缀为空、拼法一字不变。
            let have = Self::d919_spell_with_ret_quals(have, d919_new_q);
            let mut prev = prev.clone();
            prev.2 = Self::d919_spell_with_ret_quals(prev.2.clone(), d919_prev_q);
            self.diags.push(Diagnostic::err(
                "E0007",
                format!("conflicting types for ‘{}’; have ‘{}’", name, have),
                sp.clone(),
            ));
            self.diags.push(Self::d895_previous_note(&prev, name));
            return true;
        }
        // 🔴 `D901`：类型合上、顶层 qual 也合、也不是「两枚都是定义」⇒ 最后问存储类那一格。
        // 对象侧两面都问（`S1`/`S2`），但新写的一边只是 `extern` 时不问（`S3`）；函数侧（🔴 `D923`）
        // **单向** —— 只有新写的一边是 `static` 才问（`Y1`/`Y4`/`Y8`/`Y10`/`Z7`/`Z8` 问，
        // `Y2`/`Y3`/`Z6`/`Z9`/`Z10` 五面反方向全收），且**不看作用域**（`Y10` 块作用域一枚原型、
        // 文件作用域给 `static` 定义 ⇒ 照问，伴句点块里那一枚）；作用域那一格只关对象侧
        // （`S11`/`S12` 遮蔽不问）。两句各一枚码、落点都在**本枚声明符的标识符**；伴句仍复用
        // `E1167` 那份抄本（第六位读者）。
        if matches!(kind, D895Kind::Object | D895Kind::Func) {
            if let Some((prev_static, _prev_extern, prev_scope, prev_sp)) =
                Self::d936_pick(&self.d901_main_static, name, &scope, |e| &e.2)
            {
                let asks = if matches!(kind, D895Kind::Func) {
                    // 🔴 `D925`：块作用域里给函数写 `static` 那一枚刚交过 🟢 `D927` 的
                    // `invalid storage class for function`（本枚作废）⇒ 存储类这一问不再问
                    //（实测 `X18`/`X19` 两档都只有那一句）。
                    new_static && !prev_static && !self.in_function
                } else {
                    prev_scope == scope && new_static != prev_static && !(prev_static && new_extern)
                };
                if asks {
                    let code = if new_static { "E1177" } else { "E1176" };
                    let msg = if new_static {
                        format!("static declaration of ‘{}’ follows non-static declaration", name)
                    } else {
                        format!("non-static declaration of ‘{}’ follows static declaration", name)
                    };
                    self.diags.push(Diagnostic::err(code, msg, sp.clone()));
                    // 伴句点**最近那一枚**（存储类那张账挪得快过主账）；措辞仍按主账那一格走。
                    let mut p2 = prev.clone();
                    p2.1 = prev_sp;
                    self.diags.push(Self::d895_previous_note(&p2, name));
                    return true;
                }
            }
        }
        false
    }

    /// 🔴 `D896` 的**声明位读者**：与 🟢 `D895` 同一枚收口（`parse_decl` 外面那一层），因为
    /// 声明符臂有十来处、数组与指针那几臂在写名册之前就 `return`（实测 `int v; int v[2];` 走到
    /// 数组臂一句不交 ⇒ 🔴 `D896` 站前的红）。问在 🟢 `D895` 那本账**换新之前**，两问各判各的：
    /// 种类换了归 `E1166`，种类没换而类型冲突归本座。
    fn d896_check_decl(&mut self, d: &Decl) -> bool {
        match d {
            Decl::Var(v) => {
                let d1012_asked = self.d896_ask_conflicting(
                    &v.name.name,
                    D895Kind::Object,
                    &v.ty,
                    &v.name.span,
                    v.init.is_some(),
                    v.is_static,
                    v.is_extern,
                );
                self.d1012_note_proto_site(
                    &v.name.name,
                    &v.ty,
                    &v.name.span,
                    false,
                    u8::from(self.d896_params_unspecified),
                );
                d1012_asked
            },
            Decl::Func(f) => {
                let ty = Type::Func(
                    TyBox::new(f.ret_ty.clone().into()),
                    f.params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                // 🔴 `D1027`：本枚写下的逐枚 `()` 旗暂存，`d896_ask_conflicting` 读它当
                // new 侧的旗（账上那本此刻是 prev 的；ask 之后才把本枚写进账）。
                self.d1027_new_unproto = f.params.iter().map(|p| p.unproto_params).collect();
                // 🔴 `D1027` 写手：`parse_decl` 出口这一臂也过一遍（`Decl::Func` 从这里
                // 进 `d896_ask_conflicting`，本账与 `d1024_params` 同位换新）—— 记在
                // ask **之后**：账上要留的是 prev 那一枚写下的旗，先记就把 prev 覆盖掉。
                let asked = self.d896_ask_conflicting(
                    &f.name.name,
                    D895Kind::Func,
                    &ty,
                    &f.name.span,
                    f.body.is_some() && !self.gnu89_inline_only_decl(f),
                    f.is_static,
                    f.is_extern,
                );
                if self.d896_params_unspecified && !self.opts.is_c23 {
                    self.d896_unspec_proto.insert(f.name.name.to_string());
                }
                // 🔴 `D1012` 读者②：`parse_decl` 出口那一臂（声明与定义的 `Decl::Func` 都从这里过）。
                self.d1012_note_proto_site(
                    &f.name.name,
                    &ty,
                    &f.name.span,
                    f.is_variadic,
                    if f.is_old_style {
                        2
                    } else {
                        u8::from(self.d896_params_unspecified)
                    },
                );
                // 🔴 `D1024` 写手①：伴句要落在**形参类型**自己，与枚数那一问用的名子起点不同格。
                self.d1024_params.insert(
                    f.name.name.to_string(),
                    f.params
                        .iter()
                        .map(|p| {
                            p.name
                                .as_ref()
                                .map(|n| n.span.clone())
                                .unwrap_or_else(|| p.span.clone())
                        })
                        .collect(),
                );
                // 🔴 `D1027` 写手：ask 之后才记账（账上留的是 prev 那一枚的旗）。
                self.d1027_note_decl(f.name.name.as_str(), &f.params);
                asked
            },
            _ => false,
        }
    }

    /// 🔴 `D861` 的唯一判据座：「这一枚类型折不出尺寸，gcc 怎么点名？」三面按实测划：
    /// ① tag 只有声明没有定义 ⇒ `struct Q`／`union U`／`enum E`（🟢 `D685` 那一座的探针复用）；
    /// ② 数组写下的是**空括号** `[]` ⇒ 不完整，而 GNU 的 `int x[0]` 有尺寸 0、gcc **照收**
    ///    （U1/U5/U6 三面同判 ⇒ 分界只能在「写下的那一枚」，`Const(0)` 里两者同形）；
    /// ③ 写成 typedef 名时 gcc 点**那一名**（实测 S6 `typedef struct T T` ⇒ `‘T’`、
    ///    S25 `typedef struct Q Q` ⇒ `‘Q’`），不点折出来的 tag。
    /// 已知残差：别名有层数时 gcc 还追 ` {aka ‘…’}`（实测 T5/T6/U11/Y4）⇒ 那一截归 ⚪ `D685`
    /// 的 `{aka}` 那一格，本座只保证种类/落点/`rc`/产物四面同。
    fn d861_incomplete_size_name(
        &self,
        ty: &Type,
        written: Option<&str>,
        unsized_written: bool,
    ) -> Option<String> {
        if let Some(tag) = self.incomplete_tag_type(ty) {
            return Some(written.unwrap_or(&tag).to_string());
        }
        if unsized_written && matches!(ty, Type::Array(_, ArraySize::Const(0))) {
            return Some(match written {
                Some(w) => w.to_string(),
                None => self.d861_size_spelling(ty),
            });
        }
        None
    }

    /// 🔴 `D861` 的类型拼法座：数组按**写下的顺序**（外层在前）把维度接在元素后面
    /// （实测 `extern int arr[][3]` ⇒ `int[][3]`，倒过来就成了 `int[3][]` 是另一问），
    /// 标量按 gcc 的正则顺序（`long unsigned int`、`short unsigned int`、`unsigned char`、
    /// `_Bool`、`long double`，实测 W1–W11）。这一座只在**已经判定**不完整时被走到 ⇒
    /// 拼错少的是文本、不是产物，不会过拒真程序。
    fn d861_size_spelling(&self, ty: &Type) -> String {
        let mut dims: Vec<String> = Vec::new();
        let mut cur = ty.clone();
        while let Type::Array(inner, sz) = cur {
            dims.push(match sz {
                ArraySize::Const(0) => "[]".to_string(),
                ArraySize::Const(n) => format!("[{}]", n),
                ArraySize::Var(_) => "[]".to_string(),
            });
            cur = inner.base.clone();
        }
        let mut out = self.d861_base_spelling(&cur);
        for d in &dims {
            out.push_str(d);
        }
        out
    }

    fn d861_base_spelling(&self, ty: &Type) -> String {
        match ty {
            Type::Void => "void".to_string(),
            Type::Bool => "_Bool".to_string(),
            Type::Char => "char".to_string(),
            Type::SChar => "signed char".to_string(),
            Type::UChar => "unsigned char".to_string(),
            Type::Char8 => "char8_t".to_string(),
            Type::Char16 => "char16_t".to_string(),
            Type::Char32 => "char32_t".to_string(),
            Type::Short => "short int".to_string(),
            Type::UShort => "short unsigned int".to_string(),
            Type::Int => "int".to_string(),
            Type::UInt => "unsigned int".to_string(),
            Type::Long => "long int".to_string(),
            Type::ULong => "long unsigned int".to_string(),
            Type::LongLong => "long long int".to_string(),
            Type::ULongLong => "long long unsigned int".to_string(),
            Type::Float => "float".to_string(),
            Type::Double => "double".to_string(),
            Type::LongDouble => "long double".to_string(),
            // 🔴 `D896`：`_Complex`/`_Imaginary` 按实测打 `complex double`／`imaginary float`
            // （实测 K18 `double v; _Complex double v;` ⇒ `; have ‘complex double’`）。🟢 `D861`
            // 那一座只在**折不出尺寸**时走到本座，而复数类型有尺寸 ⇒ 这两臂不会被它读到。
            Type::Complex(q) => format!("complex {}", self.d861_base_spelling(&q.base)),
            Type::Imaginary(q) => format!("imaginary {}", self.d861_base_spelling(&q.base)),
            Type::Ptr(inner) => format!("{} *", self.d861_base_spelling(&inner.base)),
            Type::Struct(nm, _, _, _, _) | Type::Union(nm, _, _, _, _) => {
                let kind = if matches!(ty, Type::Union(..)) {
                    "union"
                } else {
                    "struct"
                };
                if nm.is_empty() {
                    format!("{} <anonymous>", kind)
                } else {
                    format!("{} {}", kind, nm)
                }
            },
            Type::Enum(nm, _, _) => {
                if nm.is_empty() {
                    "enum <anonymous>".to_string()
                } else {
                    format!("enum {}", nm)
                }
            },
            other => format!("{}", other),
        }
    }

    /// 🔴 `D861` 的**类型操作数**读者（`sizeof (T)` 与 `_Alignof (T)`）：元素那一问先答 ——
    /// 实测 S24 `sizeof (struct Q [2])` ⇒ `array type has incomplete element type ‘struct Q’`
    /// 一句、**不叠**尺寸那一句 ⇒ 答过就回。指针**不算**数组那一问（实测 T11 `sizeof (struct Q *)`
    /// 两侧同收 ⇒ 这里不走 🟢 `D685` 那枚会钻 `Ptr` 的探针，只钻**真数组**的元素）。
    fn d861_ask_type_operand(
        &mut self,
        op: &str,
        ty: &Type,
        sp: &Span,
        written: Option<&str>,
        unsized_written: bool,
    ) {
        if let Type::Array(inner, _) = ty {
            if let Some(tag) = self.incomplete_tag_type(&inner.base) {
                self.push_incomplete_element_diag(&tag, sp);
                return;
            }
        }
        if let Some(name) = self.d861_incomplete_size_name(ty, written, unsized_written) {
            self.d861_ask_size(op, &name, sp);
        }
    }

    /// D692 的那一问（变量位）。gcc 把它分在**两趟**里：数组那一格当场问
    ///（`array type has incomplete element type`，与成员位同一座判据、同一枚码），标量那一格
    /// 在 `finish_decl` —— 块作用域当场，文件作用域推到本枚 TU 末尾
    ///（[`gcc/c/c-parser.cc:2016`](file:///root/gcc-15.3.0/gcc/c/c-parser.cc#L2016) 遍历
    /// `incomplete_record_decls`），于是「后面补得上 tag 就当没问」那一格才成立。
    /// 三格按实测划：①**数组那一格只交元素句**（`struct S a[2] = {0};` gcc 既不交大小句、
    /// 也不交「带初值」那一句）；②`extern` 且**无初值**不问（`extern struct S ex;` 收），
    /// 带初值就变成定义 ⇒ 照问（`extern struct S e2 = {0};` 两句）；③匿名那一枚
    /// （类体里光 tag 那一枚）不归这一问 —— `name` 为空先挡。
    fn ask_object_storage_size(
        &mut self,
        ty: &Type,
        name: &str,
        sp: &Span,
        is_extern: bool,
        has_init: bool,
    ) {
        if name.is_empty() {
            return;
        }
        if let Some(tag) = self.incomplete_array_element(ty) {
            self.push_incomplete_element_diag(&tag, sp);
            return;
        }
        if self.incomplete_tag_type(ty).is_none() || (is_extern && !has_init) {
            return;
        }
        if has_init {
            self.push_init_incomplete_diag(name, sp);
        }
        if self.in_function {
            self.push_storage_size_diag(name, sp);
        } else {
            self.d692_storage_pending
                .push((name.to_string(), sp.clone(), ty.clone()));
        }
    }

    /// `D688` 唯一一座：文件作用域那条声明写了 `auto`（C23 6.7.1/9）。
    /// gcc 的判据全在 [`gcc/c/c-decl.cc:7166`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7166)：
    /// `current_scope == file_scope` 且 `storage_class == csc_auto` ⇒
    /// `error_at (loc, "file-scope declaration of %qE specifies %<auto%>", name)` ——
    /// `%qE` 是**这一枚声明符** ⇒ 一枚声明符一句、落点指名字（实测 `auto int y, z;` 两句在
    /// `1:10`/`1:13`）。三格按实测划：①**推导那一格不问**（C23 的 `auto y = 1;` 两侧同 `rc=0`，
    /// 而 `auto int q = 1;` 写了类型就算 storage class ⇒ 照问）；②**重复仍问**
    /// （`auto auto int d;` 两句：`duplicate ‘auto’` + 本句）；③**函数定义那一格不问**
    /// （gcc 在那里交的是 warning `function definition declared ‘auto’`，`rc=0`）。
    /// 判据是**幸存的那枚** storage class 而不是「撞没撞」：gcc 在两枚不同时只交一句、
    /// **从不覆盖**已记下那一枚（[`gcc/c/c-decl.cc:13178`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L13178)
    /// 那一格没有写回）⇒ 先写的 `auto` 幸存就照问（实测 `gnu11` 的 `auto extern int x;` 两句、
    /// `auto _Thread_local int x;` 两句），先写别的就不问（`static auto int z;` 只一句）。
    /// C23 那一档另有一格：先写的 `auto` 站在**推导位**，类型到达时才折成 storage class
    ///（[`gcc/c/c-decl.cc:12063`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L12063)：那一格已被
    /// 别的 storage class / thread / constexpr 占住就**不折**）⇒ 那一臂只写「站在推导位」的
    /// 那一格：不写 `d688_auto_written`，座里 `!written` 那一格读不到别的（一枚判据一枚旗）。
    fn ask_file_scope_auto(&mut self, name: &str, sp: &Span, is_func_body: bool) {
        if name.is_empty() || self.in_function || is_func_body || !self.d688_auto_written {
            return;
        }
        if self.spec_storage_run.seen != Some(SpecStorageClass::Auto) {
            return;
        }
        self.diags
            .push(Diagnostic::err("E0047", Self::file_scope_auto_msg(name), sp.clone()));
    }

    /// `D688` 那句措辞的唯一住处（逐字同 `gcc -std=gnu2x -Wall -c`，引号 U+2018/U+2019）。
    fn file_scope_auto_msg(name: &str) -> String {
        format!("file-scope declaration of ‘{}’ specifies ‘auto’", name)
    }

    /// `D719` 唯一一座：文件作用域写了 `register`（C23 6.7.1/6：`register` 只许在块或函数作用域）。
    /// 三句住三处，本站按同一分档（实测 `.work_tmp/st_d719/b/c1.sh`）：
    /// ①**对象位**那一句出自**输出期**（[`gcc/varasm.cc:1515`](file:///root/gcc-15.3.0/gcc/varasm.cc#L1515)：
    /// 汇编名不是 `*` 开头 且 `DECL_REGISTER`）⇒ 本站挂 TU 末尾、排在 `D692`/`D712` 两本之后，
    /// 且**这一枚声明符带了 `__asm__("rN")` 绑定就豁免**（`register int r __asm__("rax");` 两侧同收，
    /// 而 `register int r, s __asm__("rax");` 只豁免 `s` 那一枚 ⇒ 豁免读的是本枚声明符）；
    /// ②**函数原型**那一句 [`…/c-decl.cc:8133`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L8133)、
    /// ③**函数定义**那一句 [`…:7098`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7098)（两句同位指名字，
    /// 第三句不点名 ⇒ 与 `D688` 的函数那一臂**换向**：那一臂 gcc 交的是 pedwarn、这一臂交的是 error）。
    /// 门读的是**幸存的那枚 storage class**（与 `D688` 同一格判据）：`register static int a;` 幸存
    /// `register` ⇒ 照问（实测两句），`static register int a;` 不幸存 ⇒ 只交相容表那一句。
    fn ask_file_scope_register(
        &mut self,
        name: &str,
        sp: &Span,
        site: RegisterDeclSite,
        has_reg_asm: bool,
        storage: StorageClass,
    ) {
        if name.is_empty() {
            return;
        }
        if self.in_function {
            // 🔴 `D927`：块作用域里给**函数**写 `static`/`register` ⇒ 同一句、同一处座位、同一份抄本，
            // **逐枚各一句**（实测 `B13` 两枚各问 1:28/1:49、`C5` 两枚函数体各问一次）。对象位不收
            // （`B10` `static int v;`、`B11` `static void (*p)(void);` 两侧都收）；`extern` 不收（`B8`）；
            // `_Thread_local` 那一枚在块作用域走的是 🟢 `D778` 那句（`C1` 实测同串）。
            // 函数**定义**（`B14`）与原型同句 —— 与文件作用域那一面反着：那里 `register` 的定义交
            // `function definition declared ‘register’`。
            // 🔴 `D817` 再量（本轮把这一臂的两侧读齐）：`register` 那一支的**定义**不交这一句 ——
            // 真源 [`gcc/c/c-decl.cc:7096`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7096) 在
            // `funcdef_flag` 时先交 «function definition declared ‘register’» 并把幸存的存储类**抹成
            // `csc_none`** ⇒ [`…:8132`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L8132) 那一问读不到了
            // （实测 `F9`/`F16` 三档同读：宿主一句 `function definition declared ‘register’`、本站修前
            // 一句 `invalid storage class`，两侧同 `rc=1` 不落产物）。`static` 的定义仍走本句
            // （[`…:8145`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L8145) 的 `csc_static` 那一支，
            // 实测 `F8`/`F13` 逐字同读）。
            if matches!(site, RegisterDeclSite::FuncProto | RegisterDeclSite::FuncDef)
                && matches!(
                    storage.survivor,
                    Some(SpecStorageClass::Static) | Some(SpecStorageClass::Register)
                )
            {
                if matches!(site, RegisterDeclSite::FuncDef)
                    && storage.survivor == Some(SpecStorageClass::Register)
                {
                    self.diags.push(Diagnostic::err(
                        "E0048",
                        Self::funcdef_declared_register_msg(),
                        sp.clone(),
                    ));
                } else {
                    self.diags.push(Diagnostic::err(
                        "E0048",
                        Self::invalid_storage_class_for_function_msg(name),
                        sp.clone(),
                    ));
                }
            }
            return;
        }
        if storage.survivor != Some(SpecStorageClass::Register) {
            return;
        }
        match site {
            RegisterDeclSite::Object => {
                if has_reg_asm {
                    return;
                }
                self.d719_register_pending
                    .push((name.to_string(), sp.clone()));
            },
            RegisterDeclSite::FuncProto => self.diags.push(Diagnostic::err(
                "E0048",
                Self::invalid_storage_class_for_function_msg(name),
                sp.clone(),
            )),
            RegisterDeclSite::FuncDef => self.diags.push(Diagnostic::err(
                "E0048",
                Self::funcdef_declared_register_msg(),
                sp.clone(),
            )),
        }
    }

    /// `D719` 那三句措辞的唯一住处（三份字面、一句一抄本）。
    fn register_name_not_specified_msg(name: &str) -> String {
        format!("register name not specified for ‘{}’", name)
    }

    fn invalid_storage_class_for_function_msg(name: &str) -> String {
        format!("invalid storage class for function ‘{}’", name)
    }

    fn funcdef_declared_register_msg() -> String {
        "function definition declared ‘register’".to_string()
    }

    /// 🔴 `D817` 块作用域那一问的唯一判据座：`auto` 贴**函数** declarator。
    /// 真源 [`gcc/c/c-decl.cc:1339`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L1339) 的 `finish_scope`
    /// 在 `FUNCTION_DECL` 分支问 `!TREE_PUBLIC && !DECL_INITIAL && !b->nested && scope != file_scope
    /// && scope != external_scope` ⇒ «nested function ‘f’ declared but never defined»。
    /// 三格读法（全部实测，`.work_tmp/st_d817/forms_f.tsv`/`forms_h.tsv` × 三档）：
    /// ①只有 `auto` 那一支会走到这里 —— 块作用域**不带**存储类的 `void f(void);` 是 `TREE_PUBLIC`
    /// （`F11` 两侧都收），`extern` 更不必说（`F4`）；②**声明**位只记账、不发射（发射位是块关闭，
    /// 见 [`Parser::d817_flush_nested`]）⇒ 同一层里随后给了定义就撤销（`F17` `duplicate_decls` 把
    /// `DECL_INITIAL` 并进先那一枚）；③**定义**位（`auto void f(void){}`）不记账也不发射 ——
    /// 宿主 [`…:7094`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7094) 那句 `function definition declared
    /// ‘auto’` 在块作用域带 `OPT_Wpedantic` ⇒ `-Wall` 不交（`F12` 两侧零句）。
    /// 文件作用域那一臂归 🟢 `D688`（`ask_file_scope_auto`，另一句、另一判据）⇒ 本座一问不许并过去。
    fn d817_ask_nested_fn(&mut self, name: &str, sp: &Span, is_def: bool, storage: StorageClass) {
        if !self.in_function || name.is_empty() {
            return;
        }
        if is_def {
            // 撤销读的是**名子**，不读存储类：`F17`「auto void f(void); void f(void){}」里后那一枚
            // 什么也没写，宿主仍并成同一枚 `FUNCTION_DECL`（`duplicate_decls`）⇒ 零句。
            // 而**换了层就不并**：`H4`「auto void f(void); { void f(void){} }」里定义在块中块，
            // 宿主仍交 `1:25` 那一句 ⇒ 撤销只按同一层。
            let depth = self.d817_block_depth;
            self.d817_nested_pending
                .retain(|(n, _, d)| !(n == name && *d == depth));
            return;
        }
        if storage.survivor != Some(SpecStorageClass::Auto) {
            return;
        }
        self.d817_nested_pending
            .push((name.to_string(), sp.clone(), self.d817_block_depth));
    }

    /// 🔴 `D817` 唯一的发射座：本层块关闭时把该层仍挂着的「声明了没定义」逐枚交出去。
    /// 落点是**声明符的标识符**（实测 `F3` `1:25` = `auto void f(void);` 里 `f` 那一格）。
    /// 发射序是**本层声明的倒序** —— 真源 `finish_scope` 走的是那一层的 `names` 链，链头是
    /// **最后绑上去**的那一枚（实测 `H6` `auto void f(void); auto void h(void);` ⇒ 宿主先 `1:44 ‘h’`
    /// 后 `1:25 ‘f’`）；本座排在块内其余句子之后（实测 `H7`：先 `1:46 invalid storage class`
    /// 后 `1:25 nested function`）。
    fn d817_flush_nested(&mut self, depth: usize) {
        let mine: Vec<(String, Span)> = self
            .d817_nested_pending
            .iter()
            .filter(|(_, _, d)| *d == depth)
            .map(|(n, s, _)| (n.clone(), s.clone()))
            .collect();
        self.d817_nested_pending.retain(|(_, _, d)| *d != depth);
        for (name, sp) in mine.into_iter().rev() {
            self.diags.push(Diagnostic::err(
                "E1195",
                Self::nested_function_never_defined_msg(&name),
                sp,
            ));
        }
    }

    /// `D817` 那句措辞的唯一住处（逐字同 `gcc -std=gnu2x -Wall -c`，引号 U+2018/U+2019）。
    fn nested_function_never_defined_msg(name: &str) -> String {
        format!("nested function ‘{name}’ declared but never defined")
    }

    /// `D718` 那一问的一座：说明符串里站着**推导位**那一枚 token 时的三句。
    /// gcc 的三臂共用同一判据 `any_auto_type_p`：声明符形状那一臂
    /// [`gcc/c/c-parser.cc:2738`](file:///root/gcc-15.3.0/gcc/c/c-parser.cc#L2738)（`__auto_type`，
    /// **不剥** attrs）与 `…:2746`（C23 `auto`，剥掉 `cdk_attrs` 后仍须是 `cdk_id`）、
    /// 没初值那一臂 `…:2946`/`…:3091`、逗号那一臂 `…:3046`。
    /// 落点是**整串说明符的起点**（实测 `const auto x;` ⇒ `1:1`、块作用域 ⇒ 那一行 `auto` 的列）
    /// ⇒ 与 `D688`/`D719` 的「指本枚声明符的名字」正好反向。
    /// 三臂同一格判据 ⇒ 只许一座；`plain_id` 只在形状那一臂读，`has_init`/`more` 只在后两臂读。
    /// 座交完句就宣布**本条声明判死**（返回值 = 调用方要跳到 `;` 之后并停止本条声明的其余问）。
    fn ask_auto_deduced(&mut self, plain_id: bool, has_init: bool, more: bool) -> bool {
        let kind = match self.d718_deduced {
            Some(k) => k,
            None => return false,
        };
        let sp = self
            .specifier_run_sp
            .clone()
            .unwrap_or_else(|| self.cur.span.clone());
        let (tok, std_auto) = if kind == DeducedAutoKind::Std {
            ("auto", true)
        } else {
            ("__auto_type", false)
        };
        let msg = if !plain_id {
            Self::auto_needs_plain_declarator_msg(tok, std_auto)
        } else if !has_init {
            Self::auto_needs_initializer_msg(tok)
        } else if more {
            Self::auto_single_declarator_msg(tok)
        } else {
            return false;
        };
        self.diags.push(Diagnostic::err("E0049", msg, sp));
        true
    }

    /// `D718` 交完句把本条声明**读完**（gcc 三臂都 `c_parser_skip_to_end_of_block_or_statement`）：
    /// 不读完就把 `= 1, b = 2` 吐回上一圈 ⇒ 多两三句语法错（同 `D712` 那一臂的教训）。
    /// 停在 `}` 之前：块作用域那一臂少了 `;` 时不许吃掉外层的花括号。
    fn skip_deduced_decl_end(&mut self) {
        let mut depth = 0i32;
        loop {
            match self.cur.kind {
                TokKind::Semi => {
                    self.advance();
                    break;
                },
                TokKind::Eof => break,
                TokKind::LBrace => {
                    depth += 1;
                    self.advance();
                },
                TokKind::RBrace => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    self.advance();
                },
                _ => self.advance(),
            }
        }
    }

    /// `D730` 唯一一座：**整枚**声明初值是一枚复合字面量、且那一枚字面量的类型与对象类型
    /// **同一枚**时，gcc 把它带的初始化列直接折进对象本身（实测 `int x = (int){7};` ⇒ `.long 7`、
    /// 块作用域 `int b = (int){6};` ⇒ `movl $6`，两侧都不留匿名对象），而本站的花括号初值那一臂
    /// 早已把这列折对了（实测 `int g = {7};` / `int b = {6};` 两侧同值）⇒ 这里只换形状，不新写发射。
    /// 类型**不同一枚**那一格（`int x = (long){7};`）与「初值里还套着运算」那一格
    /// （`int x = (int){7} + 1;`）gcc 交 `initializer element is not constant` ⇒ 归 ⚪ `D734`。
    /// `D739` 唯一一座：**省略边界那一问 —— 这一枚初值列把数组撑成几枚元素**。
    /// C 的规则：初值列只有一枚**字符串字面量**时，它摊开成元素本身（含收尾那一枚 0），
    /// 不是「一枚元素」—— 实测 gcc `sizeof((char[]){"xy"}) == 3`、`sizeof((char[]){"x"}) == 2`，
    /// 本站旧形两处都答 `1`。宽字符（元素宽度 > 1）按元素宽度折算字节，与声明符那一臂同一条规则。
    /// 声明符臂（`char s[] = "xy"`）与复合字面量的三臂都只读这里，不许第二座自算。
    fn d739_array_len_from_inits(elem: &Type, inits: &[InitItem]) -> usize {
        if let [InitItem::Expr(Expr::String { data, .. })] = inits {
            let elem_sz = elem.size().max(1);
            let num_elems = if elem_sz > 1 {
                data.len().div_ceil(elem_sz)
            } else {
                data.len()
            };
            return num_elems.max(1);
        }
        // C11 6.7.9p22：稀疏指定下标 `[13] = 8` 的长度是**最大下标 + 1**，不是
        // 初始化项的个数。此处从前直接交 `inits.len()`，于是
        // `static const unsigned char a[] = { [13] = 8 };` 被定为 1 字节，
        // 后面的指定项全部落在数组外（sparse designated 夹具 rc=1）。
        // 判据复用 `ast::count_init_elements`（`deduce_incomplete_array_dim`
        // 的同一真源），brace elision / 指定下标 / 字符串三种口径只此一份。
        crate::ast::count_init_elements(elem, inits)
    }

    /// `D744`：语句表达式 `({...})` 落在文件作用域 ⇒ gcc 逐枚各一句
    /// `braced-group within expression allowed only inside a function`，不落产物。
    /// 判据是**语法**而非取值：`sizeof` 里也问（N4）、数组边界那一格也问（N5/N10）；
    /// 嵌套只报最外那一枚（N1/N2）⇒ 已拒的那一枚之内层不再问。块作用域 gcc 收 ⇒ 不碰。
    /// 返回「本枚是否已拒」，调用处据此压住内层。
    fn d744_refuse_braced_group(&mut self, span: &Span) -> bool {
        if self.in_function || self.d744_in_refused_braced_group {
            return false;
        }
        self.diags.push(Diagnostic::err(
            "E1139",
            "braced-group within expression allowed only inside a function".to_string(),
            span.clone(),
        ));
        true
    }

    /// `D746`：文件作用域的一枚数组边界**不是整数常量表达式** ⇒ gcc 那句
    /// `variably modified ‘NAME’ at file scope` 落在**声明符的名字**那一枚 token 上，
    /// 并且**一枚维度问一次**（`int arr[k][k];` 在同一枚 `1:16` 交两句，实测 `b/c2.sh` E22）。
    /// 射程只到**这一枚声明自己**：形参位那一格 gcc 交的是 `'k' undeclared here (not in a function)`
    /// （归名字查找那一族，实测 E17）；**记录成员位**那句落成员名（实测 E15/E16 `1:27`），
    /// 但 dcc 的 `Field` 现在不带 span ⇒ 那一枚读者另登 ⚪，本站不硬凑。
    /// `D721`：implicit-int 那一句的**唯一发射位**（从前两处站点各写一份不点名的 `W0001` 抄本 ⇒ 本站并一）。
    /// 句子照宿主 gcc 15.3.0 抄：**点名、弯引号、带 `[-Wimplicit-int]`、档位 error**。
    /// 实测两档同判（`.work_tmp/st_d721b/ruler.py` 的 `-std=gnu17` 与 `-std=gnu23` 两轮读数逐行相同）⇒ 不按方言分岔；
    /// 落点是**声明符名字那一枚 token**（`x;` `1:1`、`const c;` `1:7`、`extern x;` `1:15`、`* p;` `1:3`）。
    fn d721_emit_implicit_int(&mut self, name: Option<&str>, sp: &Span) {
        let msg = match name {
            Some(n) => format!("type defaults to ‘int’ in declaration of ‘{n}’ [-Wimplicit-int]"),
            None => "type defaults to ‘int’ [-Wimplicit-int]".to_string(),
        };
        // 🔴 `D968` 的档界（发射位）：pre-C99 一句不问，且必须在 `permissive` **之前** ——
        // 实测 `gcc -std=gnu89 -fpermissive` 仍零句 ⇒ 档界压过降档，不许把那句请回来。
        if self.d968_pre_c99_is_silent() {
            return;
        }
        // 🔴 `-Wno-implicit-int` 那一臂：宿主 gcc 实测把它关成**零句**且 `rc=0`
        // （`gcc -std=gnu11 -Wno-implicit-int -c` 无输出、`-std=c11` 同判），不是降成 warning。
        // 与上一条档界的关系：c89/gnu89 本来就不问，开关只作用于「会问的那几档」。
        if self.opts.suppress_implicit_int {
            return;
        }
        // `-fpermissive` 那一臂：实测 gcc 15.3.0 把同一句降回 warning 且 `rc=0` 落产物
        // （`gcc -std=gnu23 -fpermissive -c tests/disasm_snapshots_x86_64/cmpsf-1/input.c` ⇒ 三句 warning）
        if self.opts.permissive {
            self.diags.push(Diagnostic::warn("W0001", msg, sp.clone()));
        } else {
            self.diags.push(Diagnostic::err("E1152", msg, sp.clone()));
        }
    }

    /// 🔴 `D968` 的那一问（发射位侧）：这一档的隐式 int 是**合法语法** ⇒ 🟢 `D721` 那一句一句不问。
    /// 实测 `-std=c89`/`-std=gnu89`（含再喂 `-fpermissive`）宿主零句、`rc=0` 落产物 ⇒ 只读档旗 `c89_mode`，
    /// **不读** `allow_implicit_int`（那一枚在 GNU 档恒真，与档界不同判据）。与 🟢 `D954` 那两座的同名臂分开：
    /// 那两座问「老式名字表按档」，本座问「🟢 `D721` 那句自己的档位」。
    fn d968_pre_c99_is_silent(&self) -> bool {
        self.opts.c89_mode
    }

    /// 🔴 `D838` 的那一问：这一枚形参是不是老式名字表里类型默认成 `int` 的那一枚。
    /// 记号就在 🟢 `D721` 同源的合成位（`parse_params` 的老式名字表那一臂）：那里把形参自己
    /// 与名字两边的 span 都钉成 `Span::point("", 0, 0)`，真写出来的形参带真 span ⇒ 零 span 即记号。
    /// `parse_func_ptr_inner` 那两处也合成零 span，但走的是函数指针 declarator（另一枚判据，见 🔴 `D842` 的邻居）。
    fn d838_is_defaulted_param(p: &Param) -> bool {
        p.span.line == 0
            && p.span.col == 0
            && p.name
                .as_ref()
                .is_some_and(|n| n.span.line == 0 && n.span.col == 0)
    }

    /// 🔴 `D842` 的落点：实测 gcc 那句恒在**本条声明所在行的第 1 列**（`int f(a, b);` ⇒ `1:1`），
    /// 与 🔴 `D838` 定义那一句的「函数名那一枚 token」异位。列恒 1 的形状与 🟢 `D763`/🟢 `D827` 同，
    /// 判据不同 ⇒ 另立一座，不动那两位。
    fn d838_decl_landing(sp: &Span) -> Span {
        Span::range(sp.file(), sp.line, 1, 1)
    }

    /// `E0009` 的**唯一发射位**（🔴 `D849` 站并座：`parse_type` 那一位与形参表「类型 + 名」那一位
    /// 是同一句话的两个读者）。报文是本站自己的直引号族（宿主 gcc 那句是
    /// `unknown type name ‘X’` ⇒ 句子差归 ⚪ `D843`/⚪ `D847` 那一圈，本枚只管**档位与产物**）。
    fn d849_emit_unknown_type(&mut self, name: &str, sp: &Span) {
        self.diags.push(
            Diagnostic::err("E0009", format!("unknown type or typedef '{name}'"), sp.clone())
                .with_hint("declare the typedef before using it"),
        );
    }

    /// 🔴 `D842` 那一句的**唯一发射位**：形参只给名不给类型的**声明** ⇒ 一句、落本行第 1 列。
    /// 两座读者共用（函数 declarator 那一臂与 🔴 `D845` 的指针 declarator 那一臂），因为 gcc 在两处交的是
    /// **同一句**（实测同一把尺 I3/I4 与 J1/J2/J4/J6/J7/J9/J11/J12 逐字同）⇒ 一句一抄本、一枚码一处分配。
    fn d842_emit_param_names(&mut self, sp: &Span) {
        let land = Self::d838_decl_landing(sp);
        let msg = "parameter names (without types) in function declaration \
                   [-Wdeclaration-missing-parameter-type]";
        // 🔴 `D954` 的声明侧：实测 gcc 15.3.0 在 `-std=c89`/`-std=gnu89` 交的是**同一句**、
        // 同一落点（本行第 1 列），但档位是 warning 且 `rc=0` **落产物**
        // （`probe_pre_zn.json` ZN1-ZN5/ZN7，指针 declarator 那一臂 ZN1 同）；`-std=c17` 起才是
        // error ⇒ 名字表在 pre-C99 是合法语法，这一句按档降，`-fpermissive` 那一臂原样不动。
        if self.opts.permissive || self.opts.c89_mode {
            self.diags
                .push(Diagnostic::warn("W0033", msg.to_string(), land));
        } else {
            self.diags
                .push(Diagnostic::err("E1154", msg.to_string(), land));
        }
    }

    /// 🔴 `D838`＋🔴 `D842`＋🔴 `D844` 的读者：老式名字表那一圈的三类句子。
    /// 实测（`.work_tmp/st_d838/ruler.py`，gcc 15.3.0 与本站同一把尺）：
    /// · **有体**（定义）⇒ 每枚无名形参各一句 `type of ‘NAME’ defaults to ‘int’`，落**函数名**那一枚 token
    ///   （`static int f(a) {…}` ⇒ `1:12`）；`-std=gnu23`/裸档在它**之前**多交一句 `old-style function definition`，
    ///   `-std=gnu17` 不交；两档都 `rc=1` 不落产物。
    /// · **无体**（声明）⇒ 只交**一句** `parameter names (without types) in function declaration`，落行首列 1。
    /// · 形参类型写在 K&R 类型表里（`void g(x) int x; { }`）⇒ 那一问**不问该枚形参**（实测
    ///   `void g(x, y) int x; { }` 只对没写到的 `y` 交那一句），只交 C23 那一枚 warning。
    /// `-fpermissive` 实测把前两类 error 各降回 warning 且 `rc=0` 落产物 ⇒ 与 🟢 `D721` 同一档规则。
    /// 🔴 `D954`：这两类 error 的**档位还读方言**——pre-C99 那一档名字表是合法语法 ⇒
    /// 定义侧一句不问、声明侧降回 warning（两臂各在发射位里读 `opts.c89_mode`）。
    fn d838_ask_params(
        &mut self,
        params: &[Param],
        typed: &HashSet<String>,
        kr_type_list: bool,
        defines: bool,
        name: &Ident,
        sp: &Span,
    ) {
        let all_defaulted: Vec<&str> = params
            .iter()
            .filter(|p| Self::d838_is_defaulted_param(p))
            .filter_map(|p| p.name.as_ref().map(|n| n.name.as_str()))
            .collect();
        let defaulted: Vec<&str> = all_defaulted
            .iter()
            .copied()
            .filter(|n| !typed.contains(*n))
            .collect();
        let old_style_list = !params.is_empty() && (kr_type_list || !all_defaulted.is_empty());
        if !old_style_list {
            return;
        }
        if !defines {
            if defaulted.is_empty() {
                return;
            }
            self.d842_emit_param_names(sp);
            return;
        }
        if self.opts.is_c23 && !Self::d1006_mixed_list(params, kr_type_list) {
            self.diags.push(Diagnostic::warn(
                "W0031",
                "old-style function definition [-Wold-style-definition]",
                name.span.clone(),
            ));
        }
        // 🔴 `D954` 的定义侧：pre-C99 那一档老式名字表**合法** ⇒ 实测 gcc `-std=c89`/`-std=gnu89`
        // 对 `int f(x) { … }`、`int f(x, y) { … }`、`const int f(zz) { … }`、部分类型表
        // `int f(a, b) int b; { … }` **一句不问**、`rc=0` 落产物（`probe_pre_zk.json` ZK1-ZK4、
        // `probe_pre_zl.json` ZL2/ZL4-ZL6、`probe_pre_zn.json` ZN6），`-std=c99` 起才是 error。
        // ⇒ 这一问只在 C99 以后问；上面 C23 那一句 `old-style function definition` 按 `is_c23`
        // 走，实测 gcc 在 pre-C99 默认不开 ⇒ 不受本闸门影响。
        if self.opts.c89_mode {
            return;
        }
        for n in defaulted {
            let msg = format!("type of ‘{n}’ defaults to ‘int’ [-Wimplicit-int]");
            if self.opts.permissive {
                self.diags
                    .push(Diagnostic::warn("W0032", msg, name.span.clone()));
            } else {
                self.diags
                    .push(Diagnostic::err("E1153", msg, name.span.clone()));
            }
        }
    }

    /// 🔴 `D880`：函数**定义**里的形参吃不完整类型 ⇒ gcc 硬答 `parameter N (‘x’) has incomplete type`、
    /// `rc=1` 不落产物；修前本站一句不交、`rc=0` **落产物**（`.work_tmp/st_d880/pre_gnu23.log` 十七形）。
    /// 座位与 🟢 `D838` 那一座同位（同一枚 `defines` 事实：`{` 就在眼前），因为它问的就是「这一枚形参在
    /// 这一枚**定义**里有没有大小」——实测只有**原型**那一臂不问（`G2` `void f(struct S s);` 收、`H16` 收），
    /// 而**数组形参的元素那一问原型也问**（`H2` `int f(struct S a[]);` ⇒ 元素句、`rc=1`）⇒ 元素那一臂不看
    /// `defines`，那是 🟢 `D685` 的既有判据、既有抄本、既有码（本座只多递一枚读者）。
    /// 元素那一问**两位读者分工**（腿 L1/L4/L8 量的就是这一张分工表）：最外层数组那一格由
    /// `parse_params_inner` 的退化位答（`G8`/`H1`/`H15`/`H20`/`H33`，退化后就分不出数组与指针了），
    /// 藏在那枚指针后面的那一格只有本座答得到（`G30`/`H21`/`H30`/`H38` `struct S (*p)[2]`）；
    /// 多维形参（`H5`/`H37` 两维、`H39` 三维）两位都看得见 ⇒ gcc 只一句，靠 `d885_element_asked` 让位。
    /// 落点：有名那一枚点在**形参自己的标识符**上（实测 `G1` 1:26、`G6` 1:33、`G18` 1:32、`H15` 1:33），
    /// 无名那一枚点在**类型起点**（`G5` 1:17、`H11` 1:18）⇒ 抄本也随之少掉 ` (‘x’)` 那半截
    /// （`parameter 1 has incomplete type`）。编号按形参表里的**位序**（`G4` 1/2、`G19` 1/3、`G20` 两枚
    /// 函数各自从 1 起）。不答的两侧按实测留着：嵌套 declarator 里的形参（`G7`
    /// `int f(void (*g)(struct S s))` gcc 收）、指针形参（`G17`/`H17`）、以及 tag 在形参表里**第一次**出现
    /// 时那句 `declared inside parameter list` 的 warning（`G9`/`G10`/`G19`/`G24`/`G33` ⇒ 本站另登一格）。
    fn d880_ask_incomplete_params(&mut self, params: &[Param], defines: bool) {
        for (i, p) in params.iter().enumerate() {
            let at = match &p.name {
                Some(n) => n.span.clone(),
                None => p.span.clone(),
            };
            if let Some(tag) = self.incomplete_array_element(&p.ty) {
                // 这一问**一枚声明符只一句**（实测 `H5` 两维、`H39` 三维、`H41` 匿名都只一句）。最外层
                // 数组那一格由退化位答（`G8`/`H1`/`H15`/`H20`/`H33`），藏在那枚指针后面的那一格只有这里
                // 答得到（`G30`/`H21`/`H30`/`H38`）⇒ 退化位已经答过的（多维 ⇒ 两侧都看得见）在这里让位。
                if !self.d885_element_asked.contains(&(p.span.line, p.span.col)) {
                    self.push_incomplete_element_diag(&tag, &at);
                }
                continue;
            }
            if !defines || self.incomplete_tag_type(&p.ty).is_none() {
                continue;
            }
            let msg = match &p.name {
                Some(n) => format!("parameter {} (‘{}’) has incomplete type", i + 1, n.name),
                None => format!("parameter {} has incomplete type", i + 1),
            };
            self.diags.push(Diagnostic::err("E1161", msg, at));
        }
    }
}
