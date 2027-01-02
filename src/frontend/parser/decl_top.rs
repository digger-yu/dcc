impl<'a> Parser<'a> {
    pub fn program(&mut self) -> (Program, Vec<Diagnostic>) {
        let mut decls = vec![];
        while self.cur.kind != TokKind::Eof {
            if self.cur.kind == TokKind::Semi {
                self.advance();
                continue;
            }
            match self.parse_decl() {
                Some(mut d) => {
                    for item in &mut d {
                        // `D827`：登记「本枚之前已有定义」的名字 —— 边界里的址要认得**已定义**的对象才降档，
                        // 故先问本枚、再把本枚的名字记进名册（自指那一形 gcc 交 undeclared，归 🔴 `D828`）。
                        let d827_new = match item {
                            Decl::Var(v) if !v.is_extern => Some(v.name.name.to_string()),
                            _ => None,
                        };
                        self.d746_check_file_scope_vla(item);
                        if let Some(nm) = d827_new {
                            self.d827_defined.insert(nm.to_string());
                        }
                    }
                    decls.extend(d);
                },
                None => {
                    if !self.finished {
                        self.advance();
                    } else {
                        break;
                    }
                },
            }
        }
        // D712 的交句那一格：「大小不知」在 gcc 那里排在**本枚 TU 末尾**，且
        // 「已经有别的错」就整格不问（实测 `b/c1.sh` 的 M1..M5：`static void sv; void v;`
        // 只交 `variable or field ‘sv’ declared void` 那一句、`void vi = 0; void v;` 只交
        // 带初值那一句）。本站把这一格照抄成同一枚判据：本枚 diags 里没有**错**才交。
        // D692 的交句那一格：本枚 TU 末尾按**登记表回填之后**再问一次 ——
        // 补得上 tag 的那几枚就当没问（实测 `b/c1.sh` 的 R1..R5），补不上的按写下序交。
        // 那一趟**不带**「已经有别的错就不交」那一格（实测 T1：`struct S x; int q = "s";`
        // 里 `x` 那一句仍交得出，只是排在后面）⇒ 与 `D712` 那本账分两本、两本各一道门。
        let d692_pending = std::mem::take(&mut self.d692_storage_pending);
        for (nm, sp, ty) in d692_pending {
            let latest = self.resolve_type_latest(&ty);
            if self.incomplete_tag_type(&latest).is_some() {
                self.push_storage_size_diag(&nm, &sp);
            }
        }
        let d712_pending = std::mem::take(&mut self.d712_storage_pending);
        if !self.has_error_diag() {
            for (nm, sp) in d712_pending {
                self.push_storage_size_diag(&nm, &sp);
            }
        }
        // `D719` 的那一本排在**两本之后**：gcc 的那一句出自输出期（`varasm.cc:1515`），
        // 而 `D692`/`D712` 那两本出自解析期末（`c-parser.cc:2013`）⇒ 实测
        // `struct S; register struct S x;` 先 `storage size of ‘x’` 后 `register name…`。
        // 这一本**不带**「有别的错就不交」那一格（实测 `auto register int r;` 三句齐）。
        let d719_pending = std::mem::take(&mut self.d719_register_pending);
        for (nm, sp) in d719_pending {
            self.diags.push(Diagnostic::err(
                "E0048",
                Self::register_name_not_specified_msg(&nm),
                sp,
            ));
        }

        // 体内块作用域 extern 声明的上提结果补到文件作用域（先于任何后续 pass）
        decls.extend(std::mem::take(&mut self.hoisted_externs));
        // C23 [[fallthrough]] 诊断: 在 switch case 末尾缺失标注时给出提示.
        self.check_implicit_fallthrough(&decls);
        (
            Program {
                decls,
                arena: crate::node_pool::NodePool::default(),
                fenv_access: self.opts.fenv_access,
                fp_contract: self.opts.fp_contract,
                cx_limited_range: self.opts.cx_limited_range,
            },
            std::mem::take(&mut self.diags),
        )
    }

    /// 从 case body 末尾向前查找最后一条"有效语句"（跳过空语句、标签）.
    /// 返回找到的语句的引用，空 body 返回 None.
    fn last_effective_stmt(body: &Block) -> Option<&Stmt> {
        for item in body.items.iter().rev() {
            match item {
                BlockItem::Stmt(s) => match s {
                    // 空语句跳过
                    Stmt::Expr { e, .. } if Self::is_null_stmt_expr(e) => continue,
                    // 标签：递归看被标记的语句
                    Stmt::Label { stmt, .. } => return Self::last_effective_stmt_of_labeled(stmt),
                    // Block：递归进入找最后一条
                    Stmt::Block { b, .. } => {
                        if let Some(s) = Self::last_effective_stmt(b) {
                            return Some(s);
                        }
                        continue;
                    },
                    _ => return Some(s),
                },
                BlockItem::Decl(_) => continue,
            }
        }
        None
    }

    fn last_effective_stmt_of_labeled(s: &Stmt) -> Option<&Stmt> {
        match s {
            Stmt::Label { stmt, .. } => Self::last_effective_stmt_of_labeled(stmt),
            Stmt::Block { b, .. } => Self::last_effective_stmt(b),
            Stmt::Expr { e, .. } if Self::is_null_stmt_expr(e) => None,
            _ => Some(s),
        }
    }

    /// 判断表达式是否是空语句占位 (Expr::Int { v: 0 })
    fn is_null_stmt_expr(e: &Expr) -> bool {
        matches!(e, Expr::Int { v: 0, .. })
    }

    /// 登记变量限定符。`var_quals` 按本地 D899/D987 的标量口径记账
    /// （`d899_effective_quals` / `d987_is_read_only` 都直接 `.get(name).copied()`），
    /// 遮蔽那一面由 `locals` 的作用域查名负责，不在这里再叠一层深度表。
    fn register_var_qual(&mut self, name: &str, q: QualifierFlags) {
        let d = self.locals.depth();
        if !self.in_function {
            // 文件作用域：另存一份永不清除的副本（见 `global_var_quals` 注释）。
            // 函数体内的 static 局部不在此列 —— 它们的可见性受块作用域约束，
            // 由 `var_quals` 的深度判据处理。
            self.global_var_quals.insert(name.to_string(), q);
        }
        // 同一层（或更深层残留）的同名旧账被这一枚声明**遮蔽**：`var_qual_of` 只看
        // 「深度 ≤ 当前」的最后一条，不删就会被上一条更深的旧账顶掉。内核
        // `struct rseq *rseq = …;` 之后 `typeof(rseq)` 带上前面某个
        // `for (const __auto_type rseq = …)` 漏下来的 `const`（E0030 假错）就是这一格。
        if let Some(list) = self.var_quals.get_mut(name) {
            list.retain(|(rd, _)| *rd < d);
        }
        self.var_quals
            .entry(name.to_string())
            .or_default()
            .push((d, q));
    }

    /// 查当前作用域里**看得到**的那一份限定符。
    fn var_qual_of(&self, name: &str) -> Option<QualifierFlags> {
        let d = self.locals.depth();
        self.var_quals
            .get(name)
            .and_then(|list| list.iter().rev().find(|(rd, _)| *rd <= d).map(|(_, q)| *q))
    }

    /// 登记「const 局部 + 常量初值」的名字→值（与 [`Self::register_var_qual`] 同口径）。
    ///
    /// 只被解析期的静态断言消费：`_Static_assert` 要 ICE，而 C 标准不把 const
    /// 局部算进去；GCC 到 `-O2` 才折（`-O0` 报「expression in static assertion is
    /// not constant」）。内核 `drivers/nvme/common/auth.c` 的 `label_len` 就是这个形状。
    /// 初值先按当前可见的 const 局部表求值，因此 `const int b = a + 1;` 这种链条
    /// 也能折；折不动就不登记（宁可报「非常量」，不要登记一个错值）。
    fn register_const_value(&mut self, name: &str, quals: QualifierFlags, init: &Expr) {
        if !self.in_function || name.is_empty() || !quals.contains(QualifierFlags::CONST) {
            return;
        }
        let visible = self.visible_const_locals();
        let Ok(v) = const_eval::eval_with_locals(init, &visible, self.opts.fenv_access) else {
            return;
        };
        let d = self.locals.depth();
        self.const_locals
            .entry(name.to_string())
            .or_default()
            .push((d, v));
    }

    /// 当前作用域**看得到**的 const 局部值（同名取最内层）。
    fn visible_const_locals(&self) -> HashMap<String, i128> {
        let d = self.locals.depth();
        let mut m = HashMap::new();
        for (name, list) in &self.const_locals {
            if let Some((_, v)) = list.iter().rev().find(|(rd, _)| *rd <= d) {
                m.insert(name.clone(), *v);
            }
        }
        m
    }

    /// 是否为「按定义不返回」的内建调用（`__builtin_unreachable()` / `__builtin_trap()`）。
    /// 只抽成小函数是为了上面那条注释能贴在 `stmt_terminates` 里读得通，
    /// 而不是把五层嵌套的 `matches!` 塞进匹配臂。
    fn is_noreturn_builtin_call(e: &Expr) -> bool {
        if let Expr::Call { callee, .. } = e {
            if let Expr::Ident { name, .. } = &**callee {
                return name.name == "__builtin_unreachable" || name.name == "__builtin_trap";
            }
        }
        false
    }

    /// 判断 switch case 体最后一条语句是否会终止控制流 (break/return/continue/goto).
    /// 用于 GCC `-Wimplicit-fallthrough` 等价诊断.
    fn stmt_terminates(s: &Stmt) -> bool {
        match s {
            Stmt::Break { .. }
            | Stmt::Return { .. }
            | Stmt::Continue { .. }
            | Stmt::Goto { .. }
            | Stmt::GotoIndirect { .. } => true,
            Stmt::Fallthrough { .. } => true, // fallthrough 视为一种终止（有意贯穿）
            // `__builtin_unreachable()` / `__builtin_trap()` 按定义不返回：内核的
            // `BUG()` 在 x86 上展开成 `emit_trap_instr(); __builtin_unreachable();`
            // （`arch/x86/include/asm/bug.h`），末尾就是这一条。不认它就把
            // `arch/x86/kernel/kprobes/core.c:948` 那种以 `BUG();` 收尾的 case 判成
            // 隐式贯穿（gcc 不报）。
            // if/while 等复合语句, 全部路径终止才视为终止.
            Stmt::If { then_, else_, .. } => {
                Self::stmt_terminates(then_)
                    && else_.as_ref().is_some_and(|e| Self::stmt_terminates(e))
            },
            Stmt::Block { b, .. } => {
                Self::last_effective_stmt(b).is_some_and(Self::stmt_terminates)
            },
            Stmt::Label { stmt, .. } => Self::stmt_terminates(stmt),
            Stmt::Switch { .. } => true, // switch 内的 break 已在内部处理
            Stmt::While { .. } | Stmt::For { .. } | Stmt::AsmGoto { .. } => false,
            // `do { … } while (0)` 是内核宏的标准包装形状（`BUG()` 就是它，体内末尾
            // 是 `__builtin_unreachable();`）。条件恒假 ⇒ 循环体恰好执行一次且不回头，
            // 终止性等价于体内最后一条语句；不认它就报 `arch/x86/kernel/kprobes/core.c:948`
            // 这种以 `BUG();` 收尾的 case（gcc 不报）。而 `while (0)`/`for (;;)` 不进这一臂：
            // 条件恒假的 while 是零次执行，控制流照常往下走，不是终止。
            Stmt::Do { body, cond, .. } => {
                matches!(crate::const_eval::eval(cond), Ok(0)) && Self::stmt_terminates(body)
            },
            Stmt::Expr { e, .. } => Self::is_noreturn_builtin_call(e),
            // C++ 零成本 EH: 受保护调用正常返回后落到下一条语句, 落地垫序言
            // 本身也不是终止语句, 两者都不影响 fallthrough 判定.
            Stmt::Invoke { .. } | Stmt::EhLandingPad { .. } => false,
        }
    }

    /// 从 case body 中查找第一个 Fallthrough 语句的 span（用于 misplaced 警告定位）.
    fn find_fallthrough_span(body: &Block) -> Option<Span> {
        for item in &body.items {
            match item {
                BlockItem::Stmt(Stmt::Fallthrough { span }) => return Some(span.clone()),
                BlockItem::Stmt(Stmt::Block { b, .. }) => {
                    if let Some(s) = Self::find_fallthrough_span(b) {
                        return Some(s);
                    }
                },
                _ => {},
            }
        }
        None
    }

    /// 递归扫描 Program 中所有 switch 案例, 检查未标注的隐式贯穿.
    /// 诊断级别与 GCC `-Wimplicit-fallthrough` 一致.
    fn check_implicit_fallthrough(&mut self, decls: &[Decl]) {
        if !self.opts.warn_implicit_fallthrough {
            return;
        }
        for d in decls {
            self.check_fallthrough_decl(d);
        }
    }

    fn check_fallthrough_decl(&mut self, d: &Decl) {
        match d {
            Decl::Func(f) => {
                if let Some(body) = &f.body {
                    for item in &body.items {
                        if let BlockItem::Stmt(s) = item {
                            self.check_fallthrough_stmt(s);
                        }
                    }
                }
            },
            Decl::Var(_)
            | Decl::StructDef(_)
            | Decl::UnionDef(_)
            | Decl::EnumDef(_)
            | Decl::Typedef { .. }
            | Decl::GlobalAsm { .. } => {},
        }
    }

    fn check_fallthrough_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Switch { cases, .. } => {
                let n = cases.len();
                for (i, c) in cases.iter().enumerate() {
                    // 最后一个 case 之后即退出 switch, 不存在贯穿.
                    if i + 1 == n {
                        continue;
                    }
                    // 空 case 体是合法的 (允许 fallthrough 而无需标注).
                    if c.body.items.is_empty() {
                        continue;
                    }
                    // 找到 case 体最后一条有效语句（跳过空语句、标签、声明）.
                    let last = Self::last_effective_stmt(&c.body);
                    match last {
                        // 最后一条有效语句是 fallthrough：合法标注
                        Some(Stmt::Fallthrough { .. }) => {},
                        // 最后一条有效语句终止控制流：不会贯穿
                        Some(s) if Self::stmt_terminates(s) => {},
                        // 根本没有有效语句，而且连声明也没有：这一支只是又一组 `case` 标签
                        // （`case A: case B:` 那种共享体的写法），没有语句被跨过。gcc 实测
                        // 对这种写法不报（ft3.c 的 `e_case`），而 `case 1: int y = 2;` 这种
                        // **只有一句声明**的仍要报（同实测的 `decl_bare`），所以不能一律跳过。
                        // `items.is_empty()` 盖不住前者：展开后本支体里还剩一条空语句占位，
                        // `last_effective_stmt` 只能返回 None（实测 `arch/x86/kernel/cpu/bugs.c:2945`）。
                        None if !c
                            .body
                            .items
                            .iter()
                            .any(|it| matches!(it, BlockItem::Decl(_))) => {},
                        // 其他情况：未标注的隐式贯穿
                        _ => {
                            // 如果 body 中有 fallthrough 但不在最后，额外发 misplaced 警告
                            if let Some(mis_span) = Self::find_fallthrough_span(&c.body) {
                                self.diags.push(Diagnostic::warn(
                                    "W0502",
                                    "fallthrough attribute is not at the end of a case label",
                                    mis_span,
                                ).with_hint("move `[[fallthrough]];` to the last statement before the next case label"));
                            }
                            self.diags.push(Diagnostic::warn(
                                "W0501",
                                "implicit fallthrough between switch cases (use [[fallthrough]] to mark intentional fallthrough)",
                                c.span.clone(),
                            ).with_hint("add `[[fallthrough]];` at the end of the case body to silence this warning"));
                        },
                    }
                }
                // 递归检查 case 体内部嵌套的 switch / break / ...
                for c in cases {
                    for item in &c.body.items {
                        if let BlockItem::Stmt(s) = item {
                            self.check_fallthrough_stmt(s);
                        }
                    }
                }
            },
            Stmt::Block { b, .. } => {
                for item in &b.items {
                    if let BlockItem::Stmt(s) = item {
                        self.check_fallthrough_stmt(s);
                    }
                }
            },
            Stmt::If { then_, else_, .. } => {
                self.check_fallthrough_stmt(then_);
                if let Some(e) = else_ {
                    self.check_fallthrough_stmt(e);
                }
            },
            Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Do { body, .. } => {
                self.check_fallthrough_stmt(body);
            },
            Stmt::Label { stmt, .. } => {
                self.check_fallthrough_stmt(stmt);
            },
            _ => {},
        }
    }

    /// 🔴 `D879` 的**唯一声明位读者**：`parse_decl` 的臂有十来处、每一处都把 `VarDecl` 直接 `return`
    /// 出去 ⇒ 逐臂挂读者既会漏臂又违反「一座一读者」（实测把读者只挂在声明符尾巴那一臂 ⇒ 文件作用域
    /// 的 `struct S s = { .b = 1 };` 一句不交）。这一层只加一枚外壳：声明完成之后把「类型 + 初值」交给本座。
    fn parse_decl(&mut self) -> Option<Vec<Decl>> {
        let mut d879_decls = self.parse_decl_body();
        if let Some(items) = &mut d879_decls {
            for item in items {
                // 🔴 `D1003`：初值那一臂（逐枚各一句，报完让位 `E1006`）。
                self.d1003_check_decl(item);
                self.d879_check_decl(item);
                let d896_asked = self.d896_check_decl(item);
                self.d895_check_decl(item, d896_asked);
                self.d1020_check_decl(item);
            }
        }
        d879_decls
    }

    fn parse_decl_body(&mut self) -> Option<Vec<Decl>> {
        // 一条声明 = 一枚新的声明说明符序列 ⇒ 相容表从零记起。
        self.begin_specifier_run();
        // 赋值的 `ic_assign`/`ic_init` 让位基线：本条声明此前是否已经报过错。
        self.d1005_decl_err_mark = self.d1005_err_count();
        // __GIMPLE: GCC 内部 IR 语法，跳过整个函数声明
        // 检测: 如果当前声明包含 __GIMPLE, 跳过到函数体结束
        if self.cur.kind == TokKind::Ident && self.cur.text == "__GIMPLE" {
            // 向前扫描找到函数体 { ... } 并跳过
            while self.cur.kind != TokKind::LBrace
                && self.cur.kind != TokKind::Semi
                && self.cur.kind != TokKind::Eof
            {
                self.advance();
            }
            if self.cur.kind == TokKind::LBrace {
                self.advance();
                let mut depth = 1i32;
                while depth > 0 && self.cur.kind != TokKind::Eof {
                    if self.cur.kind == TokKind::LBrace {
                        depth += 1;
                    } else if self.cur.kind == TokKind::RBrace {
                        depth -= 1;
                    }
                    if depth > 0 {
                        self.advance();
                    }
                }
                if self.cur.kind == TokKind::RBrace {
                    self.advance();
                }
            } else if self.cur.kind == TokKind::Semi {
                self.advance();
            }
            return Some(vec![]);
        }
        // __extension__: GNU 扩展前缀，直接跳过
        if self.cur.kind == TokKind::Ident && self.cur.text == "__extension__" {
            self.advance();
        }
        // C23 [[attributes]]: 逐条提取语义效果（未知的按 gcc 的 -Wattributes 交 warning）
        // 本条的过账本从这里起账，防止上一条声明残留的效果被 `decl_attrs` 重置后的补账带进来。
        self.std_attr_tail = ParsedAttrs::default();
        self.parse_std_attributes();
        // constexpr: C23 编译期常量声明.
        // 变量: 隐含 const + static, 必须常量初始化; 函数: 等价 inline + always_inline.
        while self.cur.kind == TokKind::Ident && self.opts.is_c23 && self.cur.text == "constexpr" {
            self.d958_take_constexpr();
            self.parse_std_attributes();
        }
        // _Static_assert(expr, msg): C11 编译期断言; C23 static_assert 同义
        // `D796`：拼法要过模式旗 —— 非 C23 里 `static_assert` 是普通标识符，不许当断言吃下。
        if self.d796_static_assert_ahead() {
            return self.parse_static_assert().map(|_| vec![]);
        }
        // 预处理未完全展开的静态分支 key 声明 → 语义补全为 extern struct static_key_{false,true}
        if self.cur.kind == TokKind::Ident && self.cur.text.starts_with("_DECLARE_STATIC_KEY_") {
            return self.parse_static_key_decl();
        }
        // 解析声明开头的 __attribute__: GCC 扩展, 如 __attribute__((section(".init.text"))) int foo()
        let leading_attrs = self.parse_attributes();
        self.decl_storage = StorageClass::default();
        // 保留 C23 标志: 上面已解析, 重置 decl_attrs 后需恢复
        let was_constexpr = self.decl_attrs.is_constexpr;
        let was_nodiscard = self.decl_attrs.is_nodiscard;
        self.decl_attrs = ParsedAttrs::default();
        self.decl_attrs.is_constexpr = was_constexpr;
        self.decl_attrs.is_nodiscard = was_nodiscard;
        // 串首 `[[...]]` 的整笔效果补回（`constexpr`/`nodiscard` 之外还有
        // `[[gnu::packed]]`/`[[gnu::always_inline]]`/`[[deprecated]]` 等）；
        // `take()` 保证不会漏到下一条声明。
        let std_tail = std::mem::take(&mut self.std_attr_tail);
        self.decl_attrs.merge(std_tail);
        // 🔴 `D1034` 写手第四臂：串首那一枚属性也属于**本条声明**（实测 `T17`
        // `__attribute__((transparent_union)) typedef union U {…} uu;` 宿主 `rc=0`）⇒ 上面那枚重置
        // 把它抹了，这里把透明那一旗记回本条的账（其余属性照旧只由 `leading_attrs` 自己那一路应用）。
        if leading_attrs.transparent_union {
            self.decl_attrs.transparent_union = true;
        }
        // 文件级 asm: 必须在 skip_asm_label 之前, 因为 __asm__("...") 与 asm 标签共享相同 token 模式
        if self.cur.kind == TokKind::Ident && (self.cur.text == "__asm__" || self.cur.text == "asm")
        {
            let sp = self.cur.span.clone();
            self.advance();
            // 可选的 volatile/const/inline
            let global_asm_volatile = self.skip_asm_qualifiers();
            // 解析带约束的内联汇编表达式
            if self.cur.kind == TokKind::LParen {
                if let Some(Expr::AsmExpr { data, span, .. }) =
                    self.parse_asm_expr(sp.clone(), global_asm_volatile)
                {
                    let crate::ast::AsmPayload {
                        asm_str,
                        outputs,
                        output_names,
                        output_constraints,
                        inputs,
                        input_names,
                        input_constraints,
                        clobbers,
                        ..
                    } = *data;
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    return Some(vec![Decl::GlobalAsm {
                        asm_str,
                        outputs,
                        output_names,
                        output_constraints,
                        inputs,
                        input_names,
                        input_constraints,
                        clobbers,
                        span,
                    }]);
                }
                return None;
            } else {
                self.err_here(
                    "E0001",
                    "expected '(' after asm",
                    Some("asm requires parentheses: asm(\"instructions\" : ...)"),
                );
                return None;
            }
        }
        // 跳过声明开头的 __asm__("label") (在文件级 asm 之后, 避免误吞)
        self.skip_asm_label();
        // D678: 一条「只有 storage class / 类型限定符，既没有类型也没有声明符」的声明。
        // gcc 按那一枚说明符分四档作答（判据见 `storage_only_empty_declaration`）：
        // 收下的一半把整条消费掉、不产出任何 Decl；拒的一半只换报文，
        // 位置交给原有的恢复（与修前 `E0003` 同一控制流 ⇒ `rc` 不动）。
        if let Some((msg, accepted)) = self.storage_only_empty_declaration() {
            let sp = self.cur.span.clone();
            self.diags.push(if accepted {
                Diagnostic::warn("W0504", msg, sp)
            } else {
                Diagnostic::err("E0032", msg, sp)
            });
            if !accepted {
                return None;
            }
            while self.cur.kind != TokKind::Semi && self.cur.kind != TokKind::Eof {
                self.advance();
            }
            self.advance(); // ;
            return Some(vec![]);
        }
        // typedef
        if self.cur.kind == TokKind::KwTypedef {
            // 🔴 `D958`：记下「本条串写了 `typedef`」并问那一序（`constexpr` 已在串首那一圈吃过）。
            self.d958_typedef_written = true;
            self.d958_ask_typedef_pair();
            // D679: `typedef` 不在 `parse_type_mode` 的循环里吃（本站那一臂自己 advance），
            // 于是「typedef 在前」的组合必须由这一臂在 `advance()` **之前**记账 ——
            // 否则 `typedef extern int T;` 只看得见 `extern`，答不出 `multiple`（实测 D4）。
            let td_sp = self.cur.span.clone();
            self.note_storage_class("typedef", &td_sp);
            self.advance();
            let mut ty = self.parse_type_mode(true)?;
            // mode 和 vector_size 均已由 parse_type_mode → finish_type 处理:
            // mode 先改变基类型大小, 然后 vector_size 将基类型包装为 Vector.
            // typedef 路径无需额外处理这两个属性.
            // 🔴 `D1034` 写手第三臂落点甲：说明符尾巴上的属性会被 `parse_ptr_suffix` 里的
            // `skip_ptr_qualifiers` **整枚丢弃**（`T5` 实测 ⇒ 属性到不了下面那一臂）⇒ 在这里先接住，
            // 只记透明那一旗（其余属性照旧交给后缀那一路），变量声明位不记（实测 `T15` 宿主
            // «attribute ignored» 且照旧硬问）。
            if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                let d1034_spec_tail = self.parse_attributes();
                if d1034_spec_tail.transparent_union {
                    self.decl_attrs.transparent_union = true;
                }
            }
            ty = self.parse_ptr_suffix(ty);
            // typedef ret_type ((*name)(params)) —— 声明符整体多包一层括号
            // (C11 6.7.6)。与 struct 成员处的 DR_STE_CTX_BUILDER 同形；
            // 此前 `((` 两个既有分支均不命中, 名字解析在 `(` 上报 E0004。
            if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
                let sv = self.save_parse_state();
                self.advance(); // 外层 (
                self.advance(); // 内层 (
                if self.cur.kind == TokKind::Star {
                    self.advance(); // *
                    self.skip_ptr_qualifiers();
                    let name = self.parse_typedef_name()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 内层参数列表: (*name)(params) 中的 (params)
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let params = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // 关闭外层 )
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // 🔴 `D1027`：`()` 归途旗记到本枚（函数指针 typedef）。
                        self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                        let func_ty = Type::Func(
                            TyBox::new(ty.into()),
                            params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        let ptr_ty = Type::Ptr(TyBox::new(func_ty.into()));
                        let sp = name.span.clone();
                        self.skip_post_decl_modifiers();
                        if !self.expect(TokKind::Semi, "';'") {
                            return None;
                        }
                        if !self.register_typedef(&name, ptr_ty.clone()) {
                            return None;
                        }
                        return Some(vec![Decl::Typedef {
                            name,
                            ty: ptr_ty,
                            span: sp,
                        }]);
                    }
                }
                // 其他 `((` 形状 (如 `typedef T ((name))`): 回滚交回原路径
                self.restore_parse_state(&sv);
            }
            // typedef ret_type (name)(params) — 无 * 的函数 typedef
            // `(` 后是 `__attribute__` / `__seg_*` 时不是名字，是函数指针声明符里
            // 写在 `*` 前的属性，必须交给下面的 (`(*name)`) 分支
            // （efistub.h:216 的 `typedef void (__efiapi *efi_event_notify_t)(...)`）。
            if self.cur.kind == TokKind::LParen
                && self.peek.kind == TokKind::Ident
                && !self.paren_decl_attr_ahead()
            {
                self.advance(); // (
                let name = self.parse_typedef_name()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let func_ty = Type::Func(
                        TyBox::new(ty.into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let sp = name.span.clone();
                    // 函数指针 typedef 后的属性: typedef void (*fp)(void) __attribute__((noreturn));
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&name, func_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name,
                        ty: func_ty,
                        span: sp,
                    }]);
                }
                // D95: `typedef T (name)[N]` —— 括号声明符闭括号之后仍可接数组后缀
                // (C11 6.7.6.2/5「括号里的声明符与不带括号同解」, 于是
                // `typedef int *(TP)[3]` 与 `typedef int *TP[3]` 同为「3 个 int*」)。
                // 站上之前这支只认 `(params)`, 把 `[` 留回输入流, 落到下面的裸名字
                // 路径当场报 `error[E0004]: expected identifier, got LBracket`（实测）;
                // 维度解析不另写一份, 直接用 cast / sizeof / 变量声明共用的
                // [`Parser::parse_array_suffix`]。
                if self.cur.kind == TokKind::LBracket {
                    let sp = name.span.clone();
                    ty = self.parse_array_suffix(ty);
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&name, ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef { name, ty, span: sp }]);
                }
            }
            // 函数指针 typedef: typedef ret_type (*name)(params)
            // 嵌套函数指针 typedef: typedef ret_type (*(*name)(params1))(params2)
            // 属性/段限定符写在 `*` 前: typedef ret_type (__attribute__((ms_abi)) *name)(params);
            // `__efiapi` 正是这样展开的（efistub.h:216/751）—— 只看 `(` 后是不是 `*`
            // 会把 `__attribute__` 当成 typedef 名字，随后 expect(')') 报 E0001。
            // 吃掉外层的 ( 与 * (此时 cur 从 ( / * 变为 name 或 内层 ( / * )
            let mut attr_before_star = false;
            if self.paren_decl_attr_ahead() {
                let sv = self.save_parse_state();
                self.advance(); // 外层 (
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
                    self.advance(); // 外层 (
                }
                self.advance(); // 外层 *
                                // 跳过 const/volatile/restrict
                while matches!(
                    self.cur.kind,
                    TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                ) {
                    self.advance();
                }
                // 嵌套: cur 是内层 ( 且 peek 是内层 *
                if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                    self.advance(); // 内层 (
                    self.advance(); // 内层 *
                    let inner_name = self.parse_typedef_name()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 内层参数列表: 形如 (int)
                    let inner_params = if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let ps = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        ps
                    } else {
                        vec![]
                    };
                    // 内层函数返回类型是 ty (ret_type). 内层函数类型: Func(ty, inner_params).
                    let inner_func_ty = Type::Func(
                        TyBox::new(ty.clone().into()),
                        inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    // 关闭外层 (* 的 )
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 外层参数列表: 形如 (void)
                    let outer_params = if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let ps = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        ps
                    } else {
                        vec![]
                    };
                    // 外层函数返回类型是内层函数指针 (Ptr(inner_func_ty)).
                    let inner_ptr_ty = Type::Ptr(TyBox::new(inner_func_ty.into()));
                    let outer_func_ty = Type::Func(
                        TyBox::new(inner_ptr_ty.into()),
                        outer_params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let final_ty = Type::Ptr(TyBox::new(outer_func_ty.into()));
                    let sp = inner_name.span.clone();
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&inner_name, final_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name: inner_name,
                        ty: final_ty,
                        span: sp,
                    }]);
                }
                // 简单函数指针: typedef ret_type (*name)(params)
                // 🔴 `D1007` typedef 臂：`typedef int (*(T(void)))(void);` —— 包名字的那对
                // 括号里**自己也能带参数表**（与 `parse_func_ptr_inner_inner` 的 6670 那一臂
                // 同一形状）。旧路径直接 `parse_typedef_name()` ⇒ cur 是 `(` ⇒
                // «expected identifier, got LParen» 过拒真程序（C9 四档实测。
                // 组参数表按实数只消费、不折进 typedef 的类型（T 的完整函数类型建模
                // 属残面，本臂只解「过拒」；`T t;` 的声明/产物四档 SAME）。
                let (name, _d1007_group_params) =
                    if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
                        self.advance(); // 包名字的 (
                        let id = self.parse_typedef_name()?;
                        let mut gp = Vec::new();
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // 组内参数表的 (
                            gp = self.parse_params()?;
                            if !self.expect(TokKind::RParen, "')'") {
                                return None;
                            }
                        }
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        (id, gp)
                    } else {
                        (self.parse_typedef_name()?, Vec::new())
                    };
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    let params = self.parse_params()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 🔴 `D1027`：`()` 归途旗记到本枚（函数指针 typedef）。
                    self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
                    let func_ty = Type::Func(
                        TyBox::new(ty.into()),
                        params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    let ptr_ty = Type::Ptr(TyBox::new(func_ty.into()));
                    let sp = name.span.clone();
                    // 函数指针 typedef 后的属性: typedef void (*entry_func)(void) __attribute__((noreturn));
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&name, ptr_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name,
                        ty: ptr_ty,
                        span: sp,
                    }]);
                } else if self.cur.kind == TokKind::LBracket {
                    // typedef int (*arrp)[3]; —— 「指向数组的指针」的 typedef。
                    // 这条分支此前只认函数指针（`)` 后必须是 `(`），所以
                    // `typedef int (*arrp)[3];` 在 gcc 能过的写法上连报 E0004/E0001/E0003
                    // 三条错。与形参路径 `int (*pa)[3]` 是同一个声明符形状，那边
                    // 刚因为「先包指针再加数组后缀」的结合顺序错过一次，这里直接把
                    // 顺序写对：数组后缀**先**作用于基类型，再包一层指针。
                    let arr_ty = self.parse_array_suffix(ty);
                    let ptr_ty = Type::Ptr(TyBox::new(arr_ty.into()));
                    let sp = name.span.clone();
                    self.skip_post_decl_modifiers();
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    if !self.register_typedef(&name, ptr_ty.clone()) {
                        return None;
                    }
                    return Some(vec![Decl::Typedef {
                        name,
                        ty: ptr_ty,
                        span: sp,
                    }]);
                }
            }
            // GCC 扩展: 允许无名的 typedef 声明 (如 `typedef union { ... };`)
            // 这种情况下没有实际的 typedef 名称, 直接跳过
            // 🔴 `D777` 读者③：typedef 臂自己那一处名字位（不吃四枚保留字，落到下面既有硬拒）。
            // 形状保持原来的 `match`（🟢 `D677` 的形状本钉无名 typedef 那一臂的读法）。
            let name = match self.cur.kind {
                TokKind::Ident | TokKind::KwBool if !self.d777_reserved_declarator_name() => {
                    let id = Ident {
                        name: self.cur.text,
                        span: self.cur.span.clone(),
                    };
                    self.advance();
                    Some(id)
                },
                // GCC 扩展: 无名 typedef —— 与变量声明臂（D677）答的是同一问。
                _ if self.declarator_may_be_empty() => None,
                _ => {
                    self.err_here(
                        "E0004",
                        format!("expected identifier, got {:?}", self.cur.kind),
                        Some("identifiers must start with a letter or '_'"),
                    );
                    None
                },
            };
            let name = match name {
                Some(n) => n,
                None => {
                    // 无名 typedef: 跳过, 期望分号
                    if !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    return Some(vec![]);
                },
            };
            let sp = name.span.clone();
            // 函数 typedef: typedef ret_type name(params)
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
                // 函数 typedef 后的属性
                self.skip_post_decl_modifiers();
                if !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                if !self.register_typedef(&name, func_ty.clone()) {
                    return None;
                }
                return Some(vec![Decl::Typedef {
                    name,
                    ty: func_ty,
                    span: sp,
                }]);
            }
            // 数组 typedef: typedef T name[N] / name[]
            // 多维数组按 C11 6.7.6.2p4 从内向外结合: `T name[2][8]` 是
            // "2 个 T[8]" (最内层元素先与 [8] 结合). 收集全部维度后反转
            // 再逐层包裹, 与函数指针数组的 array_sizes.rev() 实现一致.
            let mut arr_sizes = Vec::new();
            while self.cur.kind == TokKind::LBracket {
                let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                self.advance();
                let arr_size = if self.cur.kind != TokKind::RBracket {
                    // 跳过 const/static/restrict 限定符
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst
                            | TokKind::KwVolatile
                            | TokKind::KwRestrict
                            | TokKind::KwStatic
                    ) {
                        self.advance();
                    }
                    if self.d1009_star_dim(&d1009_lb) {
                        ArraySize::Const(0)
                    } else if self.cur.kind == TokKind::RBracket {
                        self.d861_written_unsized_size()
                    } else {
                        let e = self.parse_expr()?;
                        self.fold_array_dim(e)
                    }
                } else {
                    self.d861_written_unsized_size()
                };
                if !self.expect(TokKind::RBracket, "']'") {
                    return None;
                }
                arr_sizes.push(arr_size);
            }
            // 🔴 `D869` 读者（typedef 那一臂）：实测 `typedef int T[3][];` 两句同落 1:13 = `T`，
            // 而 `typedef int T[][3];` 宿主零句 ⇒ 判据只认**元素那一圈**写下的 `[]`。
            let d869_flags = self.d869_take_dim_flags(arr_sizes.len());
            self.d869_note_unsized_element(&ty, &arr_sizes, &d869_flags, true);
            for sz in arr_sizes.into_iter().rev() {
                ty = Type::Array(TyBox::new(ty.into()), sz);
            }
            self.d869_flush_ask(&name.name, &sp);
            // typedef 名称后的属性: 解析 __attribute__((vector_size(N), aligned(N), ...))
            // 使用 parse_attributes 而非 try_parse_vector_attr, 因为属性列表中
            // 可能有多个属性 (如 vector_size + may_alias), try_parse_vector_attr
            // 只处理 vector_size 并在遇到逗号等其他属性时无法正确消耗所有 token.
            if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                let attrs = self.parse_attributes();
                // `D790`：贴在 typedef 上的 `aligned(N)` 此前只在这枚局部变量里活了一瞬，
                // 换账成 `Decl::Typedef` 后 `Type` 没有对齐槽、`d785` 又只认对象 ⇒
                // `A z;` 的 `__alignof__(z)` 落回类型天然的 4（gcc 答 2）。按名字记进
                // 旁表，引用别名时喂回 `decl_attrs.alignment`（见 `parse_type_mode`）。
                if let Some(a) = attrs.alignment {
                    self.typedef_alignments.insert(name.name.to_string(), a);
                }
                // 🔴 `D1034`：属性写在 typedef 名之后也算**本条 typedef 声明**的（实测 `T12` 宿主收下）
                // ⇒ 记进本条的账，交给下面的第三臂统一换实例。
                if attrs.transparent_union {
                    self.decl_attrs.transparent_union = true;
                }
                // 应用 vector_size: 将基类型包装为 Vector
                if let Some(vsize) = attrs.vector_size {
                    let elem_size = ty.size().max(1);
                    let count = vsize / elem_size;
                    ty = Type::Vector(TyBox::new(ty.into()), count);
                }
                // 应用 mode 属性: 改变基类型的大小
                if let Some(ref mode) = attrs.mode_name {
                    let is_unsigned = matches!(
                        ty,
                        Type::UInt | Type::ULong | Type::ULongLong | Type::UChar | Type::UShort
                    );
                    if let Some(mode_ty) = self.mode_to_type(mode, is_unsigned) {
                        ty = mode_ty;
                    }
                }
                if attrs.may_alias {
                    ty = ty.mark_may_alias();
                }
            }
            // 🔴 `D1034` 写手第三臂落点：本条 typedef 声明读过属性 ⇒ 换这一枚类型实例再登记。
            ty = self.d1034_mark_typedef(ty);
            let base_ty = ty.clone();
            if !self.register_typedef(&name, ty.clone()) {
                return None;
            }
            let mut all_decls = vec![Decl::Typedef { name, ty, span: sp }];
            // 支持多声明符 typedef: typedef int foo, *bar, baz();
            while self.cur.kind == TokKind::Comma {
                self.advance();
                // 解析额外指针后缀
                let mut decl_ty = base_ty.clone();
                decl_ty = self.parse_ptr_suffix(decl_ty);
                // 解析数组后缀
                while self.cur.kind == TokKind::LBracket {
                    let d1009_lb = self.cur.span.clone(); // 🔴 `D1009`：本圈 `[` 的落点
                    self.advance();
                    let arr_size = if self.cur.kind != TokKind::RBracket {
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst
                                | TokKind::KwVolatile
                                | TokKind::KwRestrict
                                | TokKind::KwStatic
                        ) {
                            self.advance();
                        }
                        if self.d1009_star_dim(&d1009_lb) {
                            ArraySize::Const(0)
                        } else if self.cur.kind == TokKind::RBracket {
                            self.d861_written_unsized_size()
                        } else {
                            let e = self.parse_expr()?;
                            self.fold_array_dim(e)
                        }
                    } else {
                        self.d861_written_unsized_size()
                    };
                    if !self.expect(TokKind::RBracket, "']'") {
                        return None;
                    }
                    decl_ty = Type::Array(TyBox::new(decl_ty.into()), arr_size);
                }
                let next_name = self.parse_typedef_name()?;
                let next_sp = next_name.span.clone();
                if !self.register_typedef(&next_name, decl_ty.clone()) {
                    return None;
                }
                all_decls.push(Decl::Typedef {
                    name: next_name,
                    ty: decl_ty,
                    span: next_sp,
                });
            }
            if !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            return Some(all_decls);
        }
        // struct/union/enum 定义或声明
        if matches!(self.cur.kind, TokKind::KwStruct | TokKind::KwUnion | TokKind::KwEnum) {
            // 只用声明说明符（不含 *）：每个声明符各自 parse_ptr_suffix
            // 否则 `struct T *a, *b` 会把第一个 * 吃进 ty，导致 b 变成 T**
            self.decl_attrs.merge(leading_attrs.clone());
            let ty = self.parse_decl_specifiers()?;
            let storage = self.decl_storage;
            // struct/union/enum 定义之后的存储类（`struct S { … } extern __thread a;`）从前由
            // 这一位自己一圈吃掉。🔴 `D937` 之后那一圈住进 [`Parser::d937_take_scspec_after_type`]
            // —— 出口在 `parse_decl_specifiers`（tag 路径与一般路径同一个出口），这里因此不再需要
            // 第二圈：`D808`/`D820` 那两问读的还是同一本 `decl_storage`（含 `tls_named_thread` 那一枚
            // 拼写位，现在只有一处写），`_Thread_local` 照样进 `.tbss`。
            let attrs = Self::merge_attrs(leading_attrs, std::mem::take(&mut self.decl_attrs));
            if self.cur.kind == TokKind::Semi {
                // 单独的 struct/union/enum 定义: 发射类型定义声明以便 IR 层保留类型信息 (5.1 修复)
                let span = self.cur.span.clone();
                let type_decl = match &ty {
                    Type::Struct(name, fields, _, _, may_alias) => {
                        let tag_name = name.strip_prefix("struct ").unwrap_or(name);
                        Some(Decl::StructDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string().into(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: false,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Union(name, fields, _, false, may_alias) => {
                        let tag_name = name.strip_prefix("union ").unwrap_or(name);
                        Some(Decl::UnionDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string().into(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: true,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Enum(name, variants, _) => {
                        let tag_name = name.strip_prefix("enum ").unwrap_or(name);
                        let variant_idents: Vec<(Ident, Option<i64>)> = variants
                            .iter()
                            .map(|(n, v)| {
                                (
                                    Ident {
                                        name: n.clone().into(),
                                        span: span.clone(),
                                    },
                                    Some(*v),
                                )
                            })
                            .collect();
                        Some(Decl::EnumDef(crate::ast::EnumDef {
                            name: Ident {
                                name: tag_name.to_string().into(),
                                span: span.clone(),
                            },
                            variants: variant_idents,
                            span,
                        }))
                    },
                    _ => None,
                };
                self.advance();
                return Some(type_decl.into_iter().collect());
            }
            // 支持 `struct T *a, *b;` 多声明符
            let mut decls = vec![];
            // D677: 与一般臂同一套账（tag 那一臂的 tag-only 路径先到，这里只是保险）
            let mut empty_taken = false;
            let mut first = true;
            let saved_auto = self.decl_auto_type;
            // 说明符里的基类型 cv（`const unsigned char *a, *b` 的 const）属于**每一个**
            // 声明符：第一个带 `*` 的声明符会把 `spec_quals` 折进所指那一层后清空
            // （`parse_ptr_suffix` 的 `d903_inner`），不恢复就把第二个起的 const 丢了。
            let base_spec_quals = self.spec_quals;
            let base_decl_quals = self.decl_quals;
            while let Some(ds) = self.parse_var_or_func(ty.clone(), attrs.clone(), storage, first) {
                // 🔴 `D937` 住址②：声明符折完之后、任何**对象专属**的那几问之前，按旗换登记。
                let ds = self.d937_take_typedefs(ds, storage.is_typedef, storage.scspec_in_error);
                self.d767_ask_decls(attrs.alignas_asked, &ds);
                self.d785_note_var_alignments(&ds);
                self.d778_ask_decls(&ds, storage.tls_named_thread, storage.is_extern);
                self.d808_ask_decls(&ds, storage);
                // 🔴 `D958`：`constexpr` 的语义约束（要有初值／只许一枚声明符／配 `extern`）共用这一座 ——
                // 走到这一格，本条声明的存储类快照（`storage`）与这枚声明符折出来的形状（`ds`：带不带
                // 初值、是对象还是函数）都同时在手里，`not_first` 递的是「本条串里已经不是第一枚声明符」。
                self.d958_ask_decls(attrs.is_constexpr, storage, &ds, !decls.is_empty());
                empty_taken |= ds.is_empty();
                decls.extend(ds);
                first = false;
                if self.cur.kind != TokKind::Comma {
                    break;
                }
                // D718 读者（逗号那一臂）：走到这一格说明上一枚声明符**有初值**（没初值早就在
                // 形状/初值那两臂判死了）⇒ 推导位再多跟一枚声明符就是 `may only be used with a single declarator`。
                if self.ask_auto_deduced(true, true, true) {
                    self.skip_deduced_decl_end();
                    empty_taken |= true;
                    decls.clear();
                    break;
                }
                self.advance();
                // 多声明符 (__auto_type a = 1, b = 2;): 恢复 auto 标志供下一声明符使用
                self.decl_auto_type = saved_auto;
                // 每个声明符都重新带上说明符里的基类型 cv（见上方快照）。
                self.spec_quals = base_spec_quals;
                self.decl_quals = base_decl_quals;
            }
            if decls.is_empty() && !empty_taken {
                None
            } else {
                Some(decls)
            }
        } else {
            // 将声明开头的属性 (如 __attribute__((vector_size(N))))
            // 提前合并到 decl_attrs, 使 finish_type() 能正确应用
            // vector_size 等类型修饰属性.
            self.decl_attrs.merge(leading_attrs.clone());
            let ty = self.parse_decl_specifiers()?;
            // __GIMPLE: GCC 内部 IR 语法, 跳过整个函数声明
            if self.cur.kind == TokKind::Ident && self.cur.text == "__GIMPLE" {
                while self.cur.kind != TokKind::LBrace
                    && self.cur.kind != TokKind::Semi
                    && self.cur.kind != TokKind::Eof
                {
                    self.advance();
                }
                if self.cur.kind == TokKind::LBrace {
                    self.advance();
                    let mut depth = 1i32;
                    while depth > 0 && self.cur.kind != TokKind::Eof {
                        if self.cur.kind == TokKind::LBrace {
                            depth += 1;
                        } else if self.cur.kind == TokKind::RBrace {
                            depth -= 1;
                        }
                        if depth > 0 {
                            self.advance();
                        }
                    }
                    if self.cur.kind == TokKind::RBrace {
                        self.advance();
                    }
                } else if self.cur.kind == TokKind::Semi {
                    self.advance();
                }
                return Some(vec![]);
            }
            // 单独的 struct/union/enum 定义: `__declspec(...) struct S { int x; };`
            // 解析说明符后类型是 struct/union/enum, 而当前 token 是分号,
            // 发射类型定义声明以便 IR 层保留类型信息 (5.1 修复).
            if matches!(
                ty,
                Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) | Type::Enum(_, _, _)
            ) && self.cur.kind == TokKind::Semi
            {
                let span = self.cur.span.clone();
                let type_decl = match &ty {
                    Type::Struct(name, fields, _, _, may_alias) => {
                        let tag_name = name.strip_prefix("struct ").unwrap_or(name);
                        Some(Decl::StructDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string().into(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: false,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Union(name, fields, _, false, may_alias) => {
                        let tag_name = name.strip_prefix("union ").unwrap_or(name);
                        Some(Decl::UnionDef(crate::ast::StructDef {
                            name: Ident {
                                name: tag_name.to_string().into(),
                                span: span.clone(),
                            },
                            fields: (**fields).clone(),
                            is_union: true,
                            may_alias: *may_alias,
                            span,
                        }))
                    },
                    Type::Enum(name, variants, _) => {
                        let tag_name = name.strip_prefix("enum ").unwrap_or(name);
                        let variant_idents: Vec<(Ident, Option<i64>)> = variants
                            .iter()
                            .map(|(n, v)| {
                                (
                                    Ident {
                                        name: n.clone().into(),
                                        span: span.clone(),
                                    },
                                    Some(*v),
                                )
                            })
                            .collect();
                        Some(Decl::EnumDef(crate::ast::EnumDef {
                            name: Ident {
                                name: tag_name.to_string().into(),
                                span: span.clone(),
                            },
                            variants: variant_idents,
                            span,
                        }))
                    },
                    _ => None,
                };
                self.advance();
                return Some(type_decl.into_iter().collect());
            }
            let storage = self.decl_storage;
            // leading_attrs 已在 parse_decl_specifiers 前合并到
            // decl_attrs; finish_type 可能已消费 vector_size,
            // 剩余属性仍保留在 decl_attrs 中.
            let attrs = std::mem::take(&mut self.decl_attrs);
            let mut decls = vec![];
            // D677: 空声明（只有说明符、没有声明符）也算**已消费**的一条声明。
            // `Some(vec![])` 只出自 `parse_var_or_func` 里那一枚读者，所以「这一枚是不是
            // 空声明」在这里读得出来 —— 不看它就是把 `int;` 当成解析失败。
            let mut empty_taken = false;
            let mut first = true;
            let saved_auto = self.decl_auto_type;
            // 与 tag 那一臂同一条：基类型 cv 属于每一个声明符，不在声明符之间消耗掉。
            let base_spec_quals = self.spec_quals;
            let base_decl_quals = self.decl_quals;
            while let Some(ds) = self.parse_var_or_func(ty.clone(), attrs.clone(), storage, first) {
                // 🔴 `D937` 住址②：声明符折完之后、任何**对象专属**的那几问之前，按旗换登记。
                let ds = self.d937_take_typedefs(ds, storage.is_typedef, storage.scspec_in_error);
                self.d767_ask_decls(attrs.alignas_asked, &ds);
                self.d802_ask_decls(attrs.alignas_written, &ds);
                self.d785_note_var_alignments(&ds);
                self.d778_ask_decls(&ds, storage.tls_named_thread, storage.is_extern);
                self.d808_ask_decls(&ds, storage);
                // 🔴 `D958`：`constexpr` 的语义约束（要有初值／只许一枚声明符／配 `extern`）共用这一座 ——
                // 走到这一格，本条声明的存储类快照（`storage`）与这枚声明符折出来的形状（`ds`：带不带
                // 初值、是对象还是函数）都同时在手里，`not_first` 递的是「本条串里已经不是第一枚声明符」。
                self.d958_ask_decls(attrs.is_constexpr, storage, &ds, !decls.is_empty());
                empty_taken |= ds.is_empty();
                decls.extend(ds);
                first = false;
                if self.cur.kind != TokKind::Comma {
                    break;
                }
                // D718 读者（逗号那一臂）：走到这一格说明上一枚声明符**有初值**（没初值早就在
                // 形状/初值那两臂判死了）⇒ 推导位再多跟一枚声明符就是 `may only be used with a single declarator`。
                if self.ask_auto_deduced(true, true, true) {
                    self.skip_deduced_decl_end();
                    empty_taken |= true;
                    decls.clear();
                    break;
                }
                self.advance();
                // 多声明符 (__auto_type a = 1, b = 2;): 恢复 auto 标志供下一声明符使用
                self.decl_auto_type = saved_auto;
                // 每个声明符都重新带上说明符里的基类型 cv（见上方快照）。
                self.spec_quals = base_spec_quals;
                self.decl_quals = base_decl_quals;
            }
            if decls.is_empty() && !empty_taken {
                None
            } else {
                Some(decls)
            }
        }
    }

    /// 🔴 `D937` 住址②：名字登记那一位按旗换本账。
    /// 声明符那一大圈（[`Parser::parse_var_or_func`]）本来就把这一族的每一种形状都折成了**正确**的
    /// `Type`（光名、指针、数组、函数、函数指针、逗号多声明符），缺的只是登记到哪本账：
    /// 对象那两本（`locals`/`globals`）要退回，`typedefs` 那一本 + `Decl::Typedef` 要补上，
    /// 而 🔴 `D895`/🔴 `D896` 那两句由 [`Parser::register_typedef`] 自己问（与串首那一臂同一座、
    /// 同一 kinds 表 ⇒ 不另起一问）。
    /// 退回只退**本条声明刚写下**的那一枚：`locals` 退当前最内一层（遮蔽外层的对象时不动外层），
    /// `globals` 只在文件作用域退（块作用域那一条压根没往里写）。
    /// 带初值那一形（`int typedef x = 1;`）由 [`Parser::d939_ask_typedef_init`] 先交一句硬错，
    /// 换账照旧走同一臂（🔴 `D939` 实测：gcc 也立 `TYPE_DECL`，只是把初值丢掉）。
    fn d937_take_typedefs(
        &mut self,
        ds: Vec<Decl>,
        is_typedef: bool,
        scspec_in_error: bool,
    ) -> Vec<Decl> {
        if !is_typedef {
            return ds;
        }
        ds.into_iter()
            .map(|d| match d {
                Decl::Var(v) if !v.name.name.is_empty() => {
                    // 🔴 `D939`：带初值那一形不再照旧走对象路 —— 写过 `typedef` 的声明里
                    // 任何一枚声明符带初值就是一句硬错（实测 `int typedef x = 1;` 两档
                    // gcc `rc=1` 不落产物、本站修前 `rc=0` 落产物）。交完本句仍把这一枚登记成
                    // 类型（gcc 只是把 `initialized` 置回 false），故下面的换账照旧走。
                    if v.init.is_some() && !scspec_in_error {
                        self.d939_ask_typedef_init(&v.name.name, &v.name.span);
                    }
                    let (name, ty) = (v.name.clone(), v.ty.clone());
                    // `D790`：换账成 `Decl::Typedef` 之前把属性对齐留下 —— 之后
                    // `d785_note_var_alignments` 只认 `Decl::Var`，这一枚就永远丢了。
                    // 同名重声明而这一枚没写属性时把旧账退掉（与 `typedefs` 同寿命）。
                    if let Some(a) = v.alignment {
                        self.typedef_alignments.insert(name.name.to_string(), a);
                    } else {
                        self.typedef_alignments.remove(name.name.as_str());
                    }
                    self.locals.remove(&name.name);
                    if !self.in_function {
                        self.globals.remove(name.name.as_str());
                    }
                    self.var_quals.remove(name.name.as_str());
                    self.global_var_quals.remove(name.name.as_str());
                    // 🔴 `D712` 那本**攒到 TU 末尾**才交的账也是对象专属的：`void typedef g;`、
                    // `struct S typedef g;`、`enum E typedef g;` 三形 gcc 全静默（实测 `T1`/`T9`/`T13`），
                    // 而声明符那一大圈在折出 Decl 之前就把名字记进去了 ⇒ 换登记时一并退掉。
                    self.d712_storage_pending.retain(|(n, _)| **n != *name.name);
                    self.d692_storage_pending
                        .retain(|(n, _, _)| **n != *name.name);
                    self.register_typedef(&name, ty.clone());
                    Decl::Typedef {
                        span: name.span.clone(),
                        name,
                        ty,
                    }
                },
                Decl::Func(f) if f.body.is_none() && !f.name.name.is_empty() => {
                    let (name, ret) = (f.name.clone(), f.ret_ty.clone());
                    let ty = Type::Func(
                        TyBox::new(ret.into()),
                        f.params.iter().map(|p| p.ty.clone().into()).collect(),
                    );
                    self.locals.remove(&name.name);
                    if !self.in_function {
                        self.globals.remove(name.name.as_str());
                    }
                    self.register_typedef(&name, ty.clone());
                    Decl::Typedef {
                        span: name.span.clone(),
                        name,
                        ty,
                    }
                },
                other => other,
            })
            .collect()
    }

    /// `D796`：这一枚**拼法**是不是编译期断言的起始 —— `_Static_assert` 各模式都是，
    /// `static_assert` 只在 C23 是关键字。实测 gcc 15.3.0：`-std=gnu11`/`gnu17`/`c11` 里
    /// `static_assert(1, "ok");` 两句语法拒且**不落产物**（那里它是一枚普通标识符）；
    /// `gnu2x`/`gnu23`/`c23` 才 `rc=0` 收下。树里原先三处闸门都不读 `opts.is_c23` ⇒ 四档一律假收。
    fn d796_static_assert_ahead(&self) -> bool {
        self.cur.kind == TokKind::Ident
            && (self.cur.text == "_Static_assert"
                || (self.opts.is_c23 && self.cur.text == "static_assert"))
    }

    fn parse_static_assert(&mut self) -> Option<()> {
        let span = self.cur.span.clone();
        self.advance();
        if !self.expect(TokKind::LParen, "'('") {
            return None;
        }
        let condition = self.parse_expr_bp(2)?;
        // `D788`：消息位是 `Option`，不许用默认文本顶替「没写」这一格 —— 实测 gcc 在无消息那一形
        // 只交 `static assertion failed`（**没有冒号**），带消息那一形才是 `static assertion failed: "msg"`。
        let mut message: Option<String> = None;
        if self.cur.kind == TokKind::Comma {
            self.advance();
            if self.cur.kind == TokKind::StringLit {
                let mut buf = String::from_utf8_lossy(&parse_str(&self.cur.text))
                    .trim_end_matches('\0')
                    .to_string();
                self.advance();
                // C 允许相邻字符串字面量拼接: "foo" "bar" → "foobar"
                // 内核的 BUILD_BUG_ON_MSG 宏会用到 "..." " is true" 形式.
                while self.cur.kind == TokKind::StringLit {
                    let more = String::from_utf8_lossy(&parse_str(&self.cur.text))
                        .trim_end_matches('\0')
                        .to_string();
                    buf.push_str(&more);
                    self.advance();
                }
                message = Some(buf);
            } else {
                self.err_here(
                    "E0012",
                    "expected string literal in _Static_assert",
                    Some("the second argument must be a diagnostic string"),
                );
                return None;
            }
        }
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        if !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        // 在求值失败时附加条件表达式文本 (GCC 兼容: 错误消息后追加 "evaluates to <text>")
        let cond_text = format!("{}", const_eval::ExprDebug(&condition));
        // 先按纯 ICE 求；折不动时用当前可见的 const 局部表再折一次 —— GCC 在
        // `-O2` 下会把 `const size_t n = sizeof(arr) - 1;` 这种局部当常量用
        // （`-O0` 不），内核的 `static_assert(label_len <= 255)` 靠的就是它。
        let result = match const_eval::eval(&condition) {
            Err(_) => {
                let visible = self.visible_const_locals();
                const_eval::eval_with_locals(&condition, &visible, self.opts.fenv_access)
            },
            ok => ok,
        };
        match result {
            Ok(0) => {
                // `D788`：条件折出 0 ⇒ 与 gcc 同样**硬拒且不落产物**（旧形降级成警告 W0010，
                // 于是非法程序带着 `.o` 出去 —— 红线）。
                self.d788_emit_assert_failed(message.as_deref(), &span);
            },
            Ok(_) => {},
            Err(ConstEvalError::DivisionByZero) => self.diags.push(Diagnostic::err(
                "E0011",
                format!("division by zero in static assertion (evaluates to: {})", cond_text),
                span,
            )),
            Err(_) => self.diags.push(Diagnostic::err(
                "E0011",
                format!(
                    "{} (not an integer constant expression: {})",
                    message.as_deref().unwrap_or(D788_ASSERT_BASE),
                    cond_text
                ),
                span,
            )),
        }
        Some(())
    }

    /// `D788`：条件折得出**且折成 0** ⇒ 与 gcc 一样硬拒（那句只此一座发射）。
    /// 消息位是量出来的：写消息的形是 `static assertion failed: "msg"`（消息带直引号、相邻字面量
    /// 先拼成一条、空串也照原样交 `: ""`），C23 的无消息形只交 `static assertion failed`（**没有冒号**）
    /// ⇒ 「没写」不能拿默认文本顶上。落点是 `_Static_assert` 那一枚 token（实测
    /// `void f(void){ _Static_assert(0,"in"); }` 的 `1:15` 就是它），不是条件、也不是消息。
    fn d788_emit_assert_failed(&mut self, message: Option<&str>, sp: &Span) {
        let text = match message {
            Some(m) => format!("{D788_ASSERT_BASE}: \"{m}\""),
            None => D788_ASSERT_BASE.to_string(),
        };
        self.diags.push(Diagnostic::err("E1148", text, sp.clone()));
    }

    /// 将 `_DECLARE_STATIC_KEY_0(name)` / `_1(name)` 及
    /// `_DECLARE_STATIC_KEY_IS_ENABLED(cfg)(name)` 补全为 Linux jump_label 外部声明。
    fn parse_static_key_decl(&mut self) -> Option<Vec<Decl>> {
        let span = self.cur.span.clone();
        let macro_name = self.cur.text;
        self.advance();
        // __PASTE 未完全展开时残留 _DECLARE_STATIC_KEY_IS_ENABLED(cfg)(name)
        let enabled = if macro_name == "_DECLARE_STATIC_KEY_IS_ENABLED" {
            if self.cur.kind == TokKind::LParen {
                self.advance();
                while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                    self.advance();
                }
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
            }
            false
        } else {
            let suffix = macro_name.strip_prefix("_DECLARE_STATIC_KEY_")?;
            match suffix {
                "0" => false,
                "1" => true,
                _ => {
                    self.err_here(
                        "E0001",
                        format!("unknown static key macro '{macro_name}'"),
                        Some("expected _DECLARE_STATIC_KEY_0 or _DECLARE_STATIC_KEY_1"),
                    );
                    return None;
                },
            }
        };
        let struct_name = if enabled { "static_key_true" } else { "static_key_false" };
        if !self.struct_defs.contains_key(struct_name) {
            self.struct_defs
                .insert(struct_name.to_string(), (Arc::new(vec![]), false, 4, false, false));
        }
        if !self.expect(TokKind::LParen, "'('") {
            return None;
        }
        let name = if self.cur.kind == TokKind::Ident {
            let ident = Ident {
                name: self.cur.text,
                span: self.cur.span.clone(),
            };
            self.advance();
            ident
        } else {
            self.err_here("E0001", "expected identifier in static key declaration", None);
            return None;
        };
        if !self.expect(TokKind::RParen, "')'") {
            return None;
        }
        if !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        let ty = Type::Struct(Sym::intern(struct_name), Arc::new(vec![]), 8, false, false);
        self.globals.insert(name.name.to_string(), ty.clone());
        Some(vec![Decl::Var(Box::new(VarDecl {
            ty,
            name,
            init: None,
            span,
            is_extern: true,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            register_name: None,
            home: None,
            cleanup_fn: None,
            is_thread_local: false,
            no_sanitize: vec![],
            alias_name: None,
            copy_fn: None,
            is_retain: false,
            is_used_attr: false,
            quals: QualifierFlags::NONE,
            addr_space: AddrSpace::None,
            tls_model: None,
            asm_label: None,
        }))])
    }

    fn parse_var_or_func(
        &mut self,
        ty: Type,
        leading_attrs: ParsedAttrs,
        storage: StorageClass,
        first: bool,
    ) -> Option<Vec<Decl>> {
        // __auto_type/C23 auto: parse_type_mode 设置了 decl_auto_type 标志,
        // 在此立即归属给当前声明符并清除, 防止 init 表达式内嵌套声明
        // (如语句表达式中的局部变量) 误消费该标志
        let auto_owned = self.decl_auto_type;
        self.decl_auto_type = false;
        // 🔴 `D919` 的账在**进入 declarator 这一支**时抄（唯一写位）：返回那一格的顶层 qual 只属于
        // 这一条声明自己的说明符，而参数表会重开一轮说明符 ⇒ 读参数之后再抄就把参数的 qual 记到了
        // 返回那一格上（实测 `Y5` `int g(const int x); int g(int x) { return x; }` 两枚都该合 ⇒ 过拒）。
        let d919_ret_q = self.d919_fold_ret_quals();
        // D718 读者（形状那一臂）：推导位只认「一枚光名字（C23 那一族可带 attrs）」那一种声明符。
        // 括号 / 数组 / 函数 / `*` 开头 ⇒ gcc 在**读初值之前**就判死本条声明（`b/c2.sh` 的 G1/G2/G7/G8）。
        let d718_attrs = self.cur.kind == TokKind::Ident
            && matches!(self.cur.text.as_str(), "__attribute__" | "__asm__" | "__asm");
        let d718_plain = !matches!(self.cur.kind, TokKind::Star | TokKind::LParen)
            && (!(self.cur.kind == TokKind::Ident
                && matches!(self.peek.kind, TokKind::LBracket | TokKind::LParen))
                || d718_attrs);
        if !d718_plain && self.ask_auto_deduced(false, false, false) {
            self.skip_deduced_decl_end();
            return Some(vec![]);
        }

        // 本声明符的属性暂存从零开始：上一层声明符（多声明符列表里的前一个名字）
        // 累积的属性不得传染给下一个。
        self.declarator_attrs = ParsedAttrs::default();
        // 函数指针声明/定义: type (*name)(params)
        // (* 表示这不是普通变量名, 而是函数指针声明
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            self.advance(); // (
            self.advance(); // *
            return self.parse_func_ptr_inner(ty, leading_attrs, storage);
        }
        // 函数指针带属性: type (__attribute__((...)) *name)(params)
        // `(` 后跟 `__attribute__` 而非 `*`, 需跳过属性后判断
        if self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && self.peek.text == "__attribute__"
        {
            self.advance(); // (
            let inner_attrs = self.parse_attributes();
            if self.cur.kind == TokKind::Star {
                // 确认是函数指针: (__attribute__(...) *name)
                let merged = Self::merge_attrs(leading_attrs, inner_attrs);
                self.advance(); // *
                return self.parse_func_ptr_inner(ty, merged, storage);
            }
            // 不是函数指针, 继续正常声明流程 (属性已消费)
        }
        // 函数指针带段寄存器限定符: type (__seg_fs/__seg_gs *name)(params)
        // `(` 后跟段寄存器限定符 (x86 per-cpu 访问) 而非 `*`.
        // 与函数指针带属性同构, 只是限定符在 * 之前.
        if self.cur.kind == TokKind::LParen
            && self.peek.kind == TokKind::Ident
            && matches!(
                self.peek.text.as_str(),
                "__seg_fs" | "__seg_gs" | "__seg_cs" | "__seg_ds" | "__seg_es" | "__seg_ss"
            )
        {
            self.advance(); // (
            self.skip_ptr_qualifiers(); // 跳过 __seg_* 限定符
            if self.cur.kind == TokKind::Star {
                self.advance(); // *
                return self.parse_func_ptr_inner(ty, leading_attrs, storage);
            }
            // 不是函数指针, 继续正常声明流程 (限定符已消费)
        }
        // 限定符在基类型与 * 之间 (如 const, __seg_gs 等)
        // 先捕获基本类型后的属性 (如 void __attribute__((used)) func()),
        // 再跳过指针限定符 (skip_ptr_qualifiers 会丢弃属性, 故须先捕获),
        // 最后再捕获限定符后可能残留的属性 (如 void const __attribute__((used)) *p).
        let mid_attrs = self.parse_attributes();
        // 限定符在基类型与 * 之间: `T const *p` 中 const 属于 pointed-to 类型
        // 保存当前 decl_quals, 在 skip_ptr_qualifiers 后恢复
        let saved_dq = self.decl_quals;
        self.skip_ptr_qualifiers();
        // 如果后面有 *, 则 skip_ptr_qualifiers 消费的限定符属于 pointed-to 类型
        // 如果后面没有 *, 则限定符属于变量本身
        if self.cur.kind == TokKind::Star {
            // 有限定符在 * 之前: 属于 pointed-to 类型, 不属于变量
            self.decl_quals = saved_dq;
        }
        // 否则: skip_ptr_qualifiers 设置的 decl_quals 属于变量, 保留
        let mid_attrs = Self::merge_attrs(mid_attrs, self.parse_attributes());
        // D677: 「这一条声明有声明符吗」唯一一问。位置夹在**说明符尾巴之后、声明符本体之前**:
        // 前面 `skip_ptr_qualifiers` 才把 `ip restrict;` 里那枚限定符收掉（typedef 名那一臂
        // 在 `parse_type_mode` 里提前返回, 它够不到第二圈说明符循环），而再往后的
        // `parse_ptr_suffix` 已经在吃声明符 —— 实测 `int *;` gcc 是**拒**（有声明符, 只是残缺），
        // 所以那一格不许问。`first` 同样是这一问的一部分: C99 6.7/2 要求 init-declarator-list
        // 的每一枚都带声明符, 只有整条声明的首枚可空（`int x, ;` 实测两侧同拒）。
        if first && self.eat_empty_declaration() {
            return Some(vec![]);
        }
        let ty = self.parse_ptr_suffix(ty);
        // 函数指针: void * (*name)(params) — * 已被 parse_ptr_suffix 吃掉, 现在是 (
        if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            self.advance(); // (
            self.advance(); // *
            let merged = Self::merge_attrs(leading_attrs, mid_attrs);
            return self.parse_func_ptr_inner(ty, merged, storage);
        }
        // 函数指针: void *(__attribute__((...)) *name)(params)
        // 上面的属性分支（约 4185 行）在 parse_ptr_suffix **之前**检查, 基类型
        // 本身就是指针时那里 cur 还是 `*`, 检查落空; 吃掉基类型 `*` 后 `(` 才
        // 露出来。站点: `efi_char16_t *(__efiapi *convert_...)(...)`
        // （efistub.h:184/187/202/204, `__efiapi` = `__attribute__((ms_abi))`）。
        if self.paren_decl_attr_ahead() {
            let sv = self.save_parse_state();
            self.advance(); // (
            let inner_attrs = self.parse_attributes();
            self.skip_ptr_qualifiers();
            if self.cur.kind == TokKind::Star {
                self.advance(); // *
                let merged =
                    Self::merge_attrs(Self::merge_attrs(leading_attrs, mid_attrs), inner_attrs);
                return self.parse_func_ptr_inner(ty, merged, storage);
            }
            // 括号内没有 `*`: 只是给名字加属性, 交回下面的声明符路径。
            self.restore_parse_state(&sv);
        }
        // 解析变量/函数名前的 __attribute__: 如 int __attribute__((unused)) x;
        // 并把指针链里撞到的属性（`int *__weak f(void)`）一并合进来。
        let mut pre_attrs = Self::merge_attrs(
            Self::merge_attrs(Self::merge_attrs(leading_attrs, mid_attrs), self.parse_attributes()),
            std::mem::take(&mut self.declarator_attrs),
        );
        self.skip_asm_label();
        // __asm__ 后的 __attribute__: 如 var __asm__("name") __attribute__((visibility("hidden")))
        pre_attrs = Self::merge_attrs(pre_attrs, self.parse_attributes());
        // 括号包函数名防宏展开: size_t (htab_size) (htab_t h)
        // 也处理括号化声明符: int *(p[25]) 等价于 int *p[25]
        self.d1007_group_paren = false;
        let name = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::LParen {
            // 多层括号包裹的声明符组: `void ((g));`, `cb ((fp));` 等。
            // C 允许声明符整体加任意层括号, 递归解析后通过 paren_decl_ty
            // 把完整类型传给后续声明逻辑。
            let sv = self.save_parse_state();
            match self.try_parse_paren_decl_group(ty.clone(), true) {
                // 常规路径: 括号组 (含函数后缀) 成功解析且其后不是函数体
                Some((pty, Some(id))) if self.cur.kind != TokKind::LBrace => {
                    self.paren_decl_ty = Some(pty);
                    id
                },
                // 括号组后紧跟函数体: 函数定义 (如 `int ((f))(int) { }`)。
                // 参数后缀已在试探中消费, 回滚到声明符起点后改用不消费
                // 后缀的模式, 让后续通用声明路径统一处理参数与函数体。
                Some((_, Some(_))) => {
                    self.restore_parse_state(&sv);
                    match self.try_parse_paren_decl_group(ty.clone(), false) {
                        Some((pty, Some(id))) => {
                            self.paren_decl_ty = Some(pty);
                            id
                        },
                        _ => self.parse_ident()?,
                    }
                },
                Some((_, None)) | None => {
                    self.restore_parse_state(&sv);
                    self.parse_ident()?
                },
            }
        } else if self.paren_decl_attr_ahead() {
            // 括号里先属性后名字: `void *(__attribute__((unused)) p)`。基类型
            // 不带 `*` 的形式已在上面被属性分支吃掉外层 `(`, 这里接住带 `*` 的那一种。
            self.advance(); // (
            self.skip_attributes();
            self.skip_ptr_qualifiers();
            let id = self.parse_ident()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            id
        } else if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
            self.advance(); // (
            let id = self.parse_ident()?;
            // 检查是否是括号化声明符: (name[...]) 或 (name(...))
            if self.cur.kind == TokKind::LBracket || self.cur.kind == TokKind::LParen {
                // 括号化声明符: 恢复状态, 让后续逻辑处理
                // 但我们需要先消费外层 (, 解析 name, 然后在 name 后处理 [ 或 (
                // 不能简单恢复, 因为 ( 已消费. 改为: 直接在此处理数组/函数后缀
                if self.cur.kind == TokKind::LBracket {
                    // 括号化数组声明符: int *(p[25])
                    // ty 已经是 int*, 需要包装为 array
                    let mut arr_ty = ty.clone();
                    let mut arr_sizes = Vec::new();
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
                        arr_sizes.push(arr_size);
                    }
                    for sz in arr_sizes.into_iter().rev() {
                        arr_ty = Type::Array(TyBox::new(arr_ty.into()), sz);
                    }
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // 返回特殊标记: 使用空名, 但设置 ty 为数组类型
                    // 后续代码会用 name_for_decl 和 ty
                    // 我们需要一种方式把 arr_ty 传出去
                    // 简单方案: 把 arr_ty 存到一个临时变量, 后面覆盖 ty
                    // 但 ty 是函数参数... 改为: 返回 id, 并在外部处理
                    // 实际上这里可以直接返回 id, 然后让后续 array 逻辑不再触发
                    // 因为 array 已经在 parens 内解析完了
                    // 但问题是 ty 不可变... 需要用 unsafe 或重构
                    // 最简方案: 把解析完的 arr_ty 通过一个字段传出
                    // 或者: 在此处直接构造 VarDecl 返回
                    // 为了最小改动, 使用 self 的一个临时字段
                    self.paren_decl_ty = Some(arr_ty);
                    id
                } else if self.cur.kind == TokKind::LParen {
                    // 括号化函数声明符: int (name)(params)
                    // 先消费内层 (, 解析参数, 然后期望 )
                    // 但函数参数解析在后面统一处理, 这里只需消费外层 (
                    // 让后续的 LParen 检查来处理函数参数
                    // 问题: 外层 ( 已消费, 内层 ( 还在
                    // 方案: 恢复状态, 不消费外层 (, 让后面逻辑处理
                    // 但后面逻辑只处理 (name) 形式...
                    // 改为: 消费外层 (, 解析 name, 然后让后续的 ( 检查处理函数参数
                    // 即: 不消费内层 (, 直接返回 id, 后续代码会看到 ( 并处理
                    // 🔴 `D1007`：外层那枚 `(` 从此**欠着**，由参数表交回那一格收。
                    self.d1007_group_paren = true;
                    // 括号化函数声明符: int (name(params))
                    // 参数表由后面的通用路径解析（需要它来构造 Func 类型与形参名），
                    // 这里只登记「参数表后还要吃一个 )」；见字段注释。
                    id
                } else {
                    id
                }
            } else {
                // 普通 (name) 形式
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                id
            }
        } else if self.cur.kind == TokKind::LParen && self.peek.kind != TokKind::Star {
            // 无名函数定义: int () { ... } — IR 阶段报 E1002
            Ident {
                name: String::new().into(),
                span: self.cur.span.clone(),
            }
        } else {
            self.parse_ident()?
        };
        // C23 [[attributes]]: 在变量/函数名后出现，静默跳过
        self.parse_std_attributes();
        // 变量名后的 __asm__ 和 __attribute__: 如 type name __asm__("label") __attribute__((visibility("hidden")))
        // register asm("rN"): 变量名后的 asm 标签属于寄存器绑定, 需要保存
        // 到 register_name 而非当作普通 asm 标签丢弃。普通变量的 asm 标签
        // 留给后续声明处理路径 (约 4074 行) 设置 asm_label。
        let is_register_asm = storage.is_register
            && matches!(self.cur.kind, TokKind::Ident)
            && matches!(self.cur.text.as_str(), "__asm__" | "asm")
            && self.peek.kind == TokKind::LParen;
        if is_register_asm {
            if let Some(asm_label) = self.skip_asm_label() {
                pre_attrs.register_name = Some(asm_label);
            }
        }
        let trailing_attrs = self.parse_attributes();
        // 合并尾随属性到 pre_attrs (如 int b __attribute__((alias("a"))))
        pre_attrs = Self::merge_attrs(pre_attrs, trailing_attrs);
        let sp = name.span.clone();
        let name_for_decl = name.clone();
        // 括号化声明符: 如果 paren_decl_ty 被设置, 覆盖 ty
        let mut ty = ty;
        if let Some(paren_ty) = self.paren_decl_ty.take() {
            ty = paren_ty;
        }
        // 🔴 `D869` 读者（对象名位那一臂）：类型名那一支（`typeof(int[2][]) x;`）在**说明符**里就把
        // 元素问出了口，那时手上没有 declarator 名字 ⇒ 句子在这一格才补，两句落本枚名字位
        //（实测 1:11 = `x`、伴句**没有**名子）。数组后缀写在后面的那一形由后面那位读者答。
        if self.d869_pending.is_some() {
            self.d869_flush_ask(&name_for_decl.name, &sp);
        }
        let d1007_close_group = std::mem::take(&mut self.d1007_group_paren);
        if self.cur.kind == TokKind::LParen {
            self.advance();
            // 🟢 `D838`/`D842` 那一座读得到 `Decl::Func` 里的 `Param` ⇒ 这一臂自己按「体在不在」分岔，
            // 🔴 `D845` 的那一问要让位给它（实测 `int *f(a) {…}` 也走这一臂 ⇒ 返回指针的定义同样不漏）。
            self.d845_func_declarator_head = true;
            let params = self.parse_params()?;
            self.d845_func_declarator_head = false;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            // 🔴 `D1007`：组欠的那一枚 `)` 在这里兑现 —— declarator 形如 `(name(params)` 时，
            // 参数表之后眼前那枚 `)` 只能属于组（宿主 grammar 里 declarator 到 `)` 才闭合）。
            // 收下之后 `cur` 便是 `{` ⇒ 直接落回已在场的函数定义臂，不另立第二座收尾。
            if d1007_close_group && self.cur.kind == TokKind::RParen {
                self.advance();
            }
            // `R (f(params))`：参数表外那一层配对括号由上面的 `d1007_group_paren`
            // 兑现；旧上游路径另记了一枚计数并在同一格再吃一枚 `)` ⇒ 合并后双吃，
            // `int (f(void)){…}` 停在 `{` 上交 expected ')'。计数机制已删除。
            // Save the variadic flag: parse_block below may call parse_params()
            // again for nested function pointer types in the body, which resets
            // last_variadic. We need to preserve the function's own variadicity.
            let saved_is_variadic = self.last_variadic;
            // 🔴 `D1012` 读者③的快照：形参表**刚交回**这一格的旗（K&R 类型表在后头会把它刷掉，
            // 实测 `P16` ⇒ 只能在此刻取，记账推到 `is_old_style` 定下来之后）。
            let d1012_empty_parens = self.d896_params_unspecified;
            // K&R 风格函数: 参数后跟类型声明, 然后是函数体
            let mut is_old_style = false;
            // 🔴 `D838` 的那一账：K&R 类型表里**已给出类型**的形参名（实测 `void g(x, y) int x; { }`
            // gcc 只对没给出的 `y` 交 `type of ‘y’ defaults to ‘int’`，`x` 不问）。
            let mut d838_typed: HashSet<String> = HashSet::new();
            let params = if (params.is_empty() || params.iter().all(|p| p.ty == Type::Int))
                && self.cur.kind != TokKind::LBrace
                && self.cur.kind != TokKind::Semi
                && self.is_type_start()
                && !(self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__")
            {
                is_old_style = true;
                // 🔴 `D1006`：参数表里**写过类型**（原型已成型）而后面又跟一段 K&R 类型表 ⇒ 非法形状。
                // 判据只此一枚：全员「类型没写」（纯 K&R）时不许问 —— 那一形宿主收（`gnu89` 零句、
                // `gnu23` 只交 🟢 `D844` 的 `old-style function definition` ⇒ 同位不同句、两问各一枚）。
                if Self::d1006_mixed_list(&params, true) {
                    self.d1006_emit(&name_for_decl.span);
                }
                // 解析 K&R 参数类型声明
                let mut kr_params = params;
                while self.is_type_start() && self.cur.kind != TokKind::LBrace {
                    // D680 读者③：K&R 那一圈「参数类型声明表」问的是**同一件事**（那一枚声明
                    // 描述的是形参），所以复用读者①那一句报文，只是住处不同。
                    // 实测 `void f(x) static int x; {}` gcc 交 `storage class specified for
                    // parameter ‘x’`（`b/c1.sh` 的 P12），修前本站整条静默收下。
                    // D679: 这一条也是**一枚新的说明符序列**（`void f(a,b) static int a; register
                    // int b; {}` 是两条声明，不是 `multiple`）⇒ 先清账再问。
                    self.begin_specifier_run();
                    self.eat_rejected_param_storage_class();
                    // `b` 退化成 `struct{…}`，`b->b0` 判成 E1142（`920428-5.c`）；
                    let kr_spec_typedef = {
                        let as_td = |t: &Tok| -> Option<String> {
                            if t.kind == TokKind::Ident
                                && self.typedefs.contains_key(t.text.as_str())
                            {
                                Some(t.text.clone().to_string())
                            } else {
                                None
                            }
                        };
                        as_td(&self.cur).or_else(|| {
                            let lead = matches!(
                                self.cur.kind,
                                TokKind::KwRegister
                                    | TokKind::KwStatic
                                    | TokKind::KwExtern
                                    | TokKind::KwAuto
                                    | TokKind::KwConst
                                    | TokKind::KwVolatile
                                    | TokKind::KwRestrict
                                    | TokKind::KwInline
                            );
                            if lead {
                                as_td(&self.peek)
                            } else {
                                None
                            }
                        })
                    };
                    let parsed_ty = self.parse_type()?;
                    // parse_type() 会消费指针后缀 (如 `int *` → Ptr(Int)).
                    // 但在 K&R 声明 `int *out, lo, hi;` 中, `*` 只属于 `out`,
                    // 不属于 `lo` 或 `hi`. 因此需要分离基础类型和指针层数.
                    //
                    // D(cc1-configure): 逐层剥 `*` 时必须保留**每一层 QualType 的
                    // quals** —— `const Bytef *buf;` 的 const 住在 Ptr 内层的
                    // QualType 上, 旧写法只取 `.base` 就把它丢了, 定义得到的函数
                    // 类型是 `unsigned char *` 而原型是 `const unsigned char *`,
                    // 报 conflicting types (zlib adler32_z / crc32 全族首错).
                    // `parsed_ty` 本身就是**第一枚**声明符的完整类型 (含全部指针
                    // 层与内层 quals), 原样使用即可; 基础层与它的 quals 留给后续
                    // 声明符 (`const T *a, b;` 的 b 是 `const T`).
                    let (true_base_ty, base_quals) = match kr_spec_typedef
                        .as_ref()
                        .and_then(|n| self.typedefs.get(n).cloned())
                    {
                        Some(tt) => {
                            let q = QualType::new(tt);
                            (q.base, q.quals)
                        },
                        None => {
                            let mut inner = QualType::new(parsed_ty.clone());
                            while let Type::Ptr(next) = &inner.base {
                                inner = (**next).clone();
                            }
                            (inner.base, inner.quals)
                        },
                    };
                    let base_ty = true_base_ty.clone();
                    // 第一个声明符: 类型含指针/数组后缀
                    if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                        // 函数指针声明符: type (*name)(params) / type (**name)()
                        self.advance(); // (
                        let mut star_count = 0usize;
                        while self.cur.kind == TokKind::Star {
                            self.advance();
                            star_count += 1;
                        }
                        self.skip_ptr_qualifiers();
                        self.parse_attributes();
                        let kr_name = if self.cur.kind == TokKind::Ident {
                            let n = self.cur.text;
                            self.advance();
                            Some(n)
                        } else {
                            None
                        };
                        self.expect(TokKind::RParen, "')'");
                        let mut decl_ty = if self.cur.kind == TokKind::LBracket {
                            self.parse_array_suffix(base_ty.clone())
                        } else {
                            base_ty.clone()
                        };
                        // 外层函数参数列表
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            let fparams = self.parse_params().unwrap_or_default();
                            self.expect(TokKind::RParen, "')'");
                            // 🔴 `D1027`：`()` 归途旗记到本枚（K&R 臂里的函数形）。
                            self.d1027_last_unproto =
                                fparams.is_empty() && self.d896_params_unspecified;
                            decl_ty = Type::Func(
                                TyBox::new(decl_ty.into()),
                                fparams.iter().map(|p| p.ty.clone().into()).collect(),
                            );
                        }
                        for _ in 0..star_count {
                            decl_ty = Type::Ptr(TyBox::new(decl_ty.into()));
                        }
                        if let Some(ref kr_name_str) = kr_name {
                            for p in &mut kr_params {
                                if let Some(n) = &p.name {
                                    if n.name == *kr_name_str {
                                        p.ty = decl_ty.clone();
                                        d838_typed.insert(kr_name_str.clone().to_string());
                                    }
                                }
                            }
                        }
                    } else if self.cur.kind == TokKind::Ident {
                        let name = self.cur.text;
                        self.advance();
                        // 第一枚声明符的完整类型就是 parse_type() 交回的那一份:
                        // 各层 `*` 与内层 QualType 的 quals 都在 (`const Bytef *buf`
                        // 的 const 在 Ptr 内层)。只有数组后缀要重新装配最外层。
                        let decl_ty = if self.cur.kind == TokKind::LBracket {
                            self.parse_array_suffix(parsed_ty)
                        } else {
                            parsed_ty
                        };
                        // 形参自己的顶层 qual 与原型路径 `d999_param_quals`
                        // 同口径: 指针形参只取 declarator 层 (`* const`), 标量
                        // 形参取说明符层 (`const int x` 的 const)。
                        let top_quals = if matches!(decl_ty, Type::Ptr(_)) {
                            self.decl_quals
                        } else {
                            self.spec_quals | self.decl_quals
                        };
                        for p in &mut kr_params {
                            if let Some(n) = &p.name {
                                if n.name == name {
                                    p.ty = decl_ty.clone();
                                    p.quals = top_quals;
                                    d838_typed.insert(name.clone().to_string());
                                }
                            }
                        }
                    }
                    // 后续声明符: , *name 或 , name[] 共享同一基础类型
                    while self.cur.kind == TokKind::Comma {
                        self.advance();
                        // 后续声明符共享基础类型: `const T *a, b;` 的 b 仍是
                        // `const T`; 带 `*` 时把基础层的 quals 交给指针装配,
                        // 于是 `const T *a, *b;` 的两个所指都保留 const。
                        let has_ptr = self.cur.kind == TokKind::Star;
                        let decl_ty = if has_ptr {
                            self.parse_ptr_suffix_with_quals(base_ty.clone(), base_quals)
                        } else {
                            base_ty.clone()
                        };
                        let base_is_ptr = has_ptr || matches!(decl_ty, Type::Ptr(_));
                        let decl_ty = self.parse_array_suffix(decl_ty);
                        if self.cur.kind == TokKind::Ident {
                            let name = self.cur.text;
                            self.advance();
                            for p in &mut kr_params {
                                if let Some(n) = &p.name {
                                    if n.name == name {
                                        p.ty = decl_ty.clone();
                                        // 数组形参的 const 属于元素, 不写进形参自身。
                                        if !base_is_ptr
                                            && !matches!(p.ty, Type::Ptr(_) | Type::Array(..))
                                        {
                                            p.quals = base_quals;
                                        }
                                        d838_typed.insert(name.clone().to_string());
                                    }
                                }
                            }
                        }
                    }
                    if self.cur.kind == TokKind::Semi {
                        self.advance();
                    }
                }
                kr_params
            } else {
                params
            };
            // 函数声明后: 解析 __attribute__ 和 __asm__ 标签
            let post_attrs = self.skip_post_decl_modifiers();
            let mut attrs = Self::merge_attrs(pre_attrs, post_attrs);

            // 如果是函数定义(有函数体)，从之前的声明中继承属性
            // 特别是 no_instrument 等关键属性必须从声明继承到定义
            if let Some(prev_attrs) = self.func_decl_attrs.get(name_for_decl.name.as_str()) {
                // 从声明继承关键属性（如果定义时没有显式设置）
                if !attrs.no_instrument && prev_attrs.no_instrument {
                    attrs.no_instrument = true;
                }
                // `int w(void) __weak;` + 不带属性的定义：gcc 把该符号当弱定义发，
                // 不继承就会发成 GLOBAL，与别的 TU 里的强定义撞成 multiple definition。
                if !attrs.is_weak && prev_attrs.is_weak {
                    attrs.is_weak = true;
                }
                // 可以继承其他关键属性...
            }

            // 保存或更新函数声明的属性（用于后续定义继承）
            self.func_decl_attrs
                .insert(name_for_decl.name.to_string(), attrs.clone());

            // 进入函数: 从全局变量表恢复, 清除局部变量
            // 🔴 `D903`：落进**所指那一层**的 qual 不属于返回那一格的顶层（`const int *f(void)`
            // 的函数类型不带 `const`）⇒ 从上面抄好的那一格里减掉；不减就成了过拒真程序。
            let d919_ret_q = match &ty {
                Type::Ptr(inner) => crate::ast::QualifierFlags(d919_ret_q.0 & !inner.quals.0),
                _ => d919_ret_q,
            };
            // 🔴 `D919`：把上面抄好的那一格记进「本枚」账，按名子存（声明合并那一问在整条
            // `parse_decl` 之后才走）。
            self.d919_written_ret_quals
                .insert(name_for_decl.name.to_string(), d919_ret_q);
            let func_ty = Type::Func(
                TyBox::new(ty.clone().into()),
                params.iter().map(|p| p.ty.clone().into()).collect(),
            );
            // 🔴 `D1027`：定义臂**不在此记账** —— 定义也走 `parse_decl` 出口的 `Decl::Func`
            // 臂，那里在 `d896_ask_conflicting` **之后**统一写手（账上要留 prev 的旗，
            // 提前写会把上一枚的旗覆盖成本枚的，ask 就读不到 prev 了）。
            // 🔴 `D1020` 读者①（名字直接带参数表那一臂）：后面**又跟一枚参数表** ⇒ 建出来的
            // 返回值位是一枚函数。实测 `int h(void)(int);` 宿主 1:5 点名字、`rc=1` 不落产物。
            if self.cur.kind == TokKind::LParen {
                self.d1020_emit(&name_for_decl.name, name_for_decl.span.clone());
                self.d1020_eat_paren_group();
            }
            // 检测是否是嵌套函数 (在外层函数体内)
            let is_nested_func = self.in_function;
            let parent_locals = if is_nested_func {
                let mut snap = self.locals.snapshot();
                snap.0
                    .last_mut()
                    .unwrap()
                    .insert(name_for_decl.name.to_string(), func_ty.clone());
                snap
            } else {
                (vec![], vec![])
            };
            if !is_nested_func {
                // Store both type and alignment for potential forward decl -> def merge
                self.globals
                    .insert(name_for_decl.name.to_string(), func_ty.clone());
                // Only set alignment from forward declaration if not already present
                // (avoid overwriting with default from definition without attributes)
                self.func_alignments
                    .entry(name_for_decl.name.to_string())
                    .or_insert(attrs.alignment.unwrap_or(8).max(1));
            }
            // 非嵌套函数: 清空 locals, 让 lookup_ident_type 回退到 globals。
            // 嵌套函数: 保留父作用域链 — 函数体解析期间必须能看到父函数
            // 局部变量与先前定义的兄弟嵌套函数 (GCC 语义), 否则类型解析
            // 会误报 implicit declaration 并误判引用类型。
            if !is_nested_func {
                self.locals.clear();
                // var_quals 也需清理: 否则上一个函数内的 const 局部变量
                // (如 static const unsigned char x[]) 的限定符会泄漏到
                // 下一个函数同名参数 (如 u64 x), 导致误报 E0030.
                // 注意不能「只保留 depth<=1」— 函数体顶层的局部变量同样登记在
                // depth==1，留着就正好是这里要防的泄漏。文件作用域的限定符
                // 另存于 `global_var_quals`，供 _Generic 退化使用。
                self.var_quals.clear();
                // `global_var_quals` 是**文件作用域**限定符的永久副本（`register_var_qual`
                // 只在 `!in_function` 时写它），专门给 `_Generic` 的数组退化读；
                // 这里清掉它，`static const T tbl[]` 的元素 const 就再也找不回来
                // （内核实测：`_Generic(tbl, const T*:…, T*:…)` 选错支）。
                // 🔴 `D999`：形参那一本与 `var_quals` 同一条命（上一枚函数的形参不许串进这一枚）
                self.d999_param_quals.clear();
                // const 局部值表同理: 旧函数的值不能成为新函数里同名的「常量」。
                self.const_locals.clear();
            } else {
                // 形参入独立作用域, 与父帧隔离; 自身名入作用域支持递归调用
                self.locals.push_scope();
                self.locals
                    .insert(name_for_decl.name.to_string(), func_ty.clone());
            }
            self.in_function = true;
            let saved_func = self
                .current_function
                .replace(name_for_decl.name.to_string());
            // 🔴 `D863`：与上面那枚名子同轨（`ty` 在这一格就是 declarator 归给我们的返回类型）
            let saved_d863 = self
                .d863_ret
                .replace((ty.clone(), name_for_decl.span.clone()));
            // 🔴 `D828`：每函数一本「已报过的未声明名」（实测同一枚名在两枚函数里各一句、在同一枚函数里只一句）
            // ⇒ 与 `current_function` 同一位保存/恢复，嵌套函数出去后父体那一本照旧。
            let saved_d828_reported = std::mem::take(&mut self.d828_func_reported);
            // 🔴 `D911`：名册按函数一本。文件作用域那一枚函数开工前先把栈清干净 —— 早退路径可能
            // 没弹干净，串到下一枚函数会把同名 label 误报 duplicate（实测 `D3`/`D6` 两函数同名互不见）。
            if !is_nested_func {
                self.d911_labels.clear();
                self.d911_block_labels.clear();
                self.d911_block_label_first.clear();
                self.d911_block_label_defs.clear();
            }
            self.d911_labels.push((Vec::new(), Vec::new()));
            for p in &params {
                if let Some(nm) = &p.name {
                    self.locals.insert(nm.name.to_string(), p.ty.clone());
                    // 🔴 `D999`：名子 → 形参自己那一层的顶层 qual（发射那一座按这一枚换句子族）
                    self.d999_param_quals.insert(nm.name.to_string(), p.quals);
                }
            }
            // 形参只对函数**定义**的 body 有意义。没有 body 的声明（原型）里
            // 参数名的作用域到 `)` 就结束了，插进 locals 只会残留成后续同名
            // 全局声明的错误类型（参见 retain_globals 的注释）。
            if self.cur.kind == TokKind::LBrace {
                for p in &params {
                    if let Some(nm) = &p.name {
                        self.locals.insert(nm.name.to_string(), p.ty.clone());
                    }
                }
            }
            // 🔴 `D838`/`D842`/`D844` 读者：这三句要排在**体内任何诊断之前**（实测 gcc 把
            // `old-style function definition` 与逐枚形参那几句都发在体之前）⇒ 问在体开解析之前，
            // 「体在不在」用与下一行同一枚事实（`{` 就在眼前），不另立一份判据。
            let d838_defines = self.cur.kind == TokKind::LBrace;
            // 🔴 `D1012` 读者③：定义/带体声明那一臂，`is_old_style` 此刻已定 ⇒ 三态一次算清。
            self.d1012_decls.insert(
                name_for_decl.name.to_string(),
                (
                    name_for_decl.span.clone(),
                    if is_old_style { 2 } else { u8::from(d1012_empty_parens) },
                    saved_is_variadic,
                ),
            );
            // 🔴 `D1024` 写手②：定义臂（`void h(int a) {}`）同样按形参类型起点记一笔。
            self.d1024_params.insert(
                name_for_decl.name.to_string(),
                params
                    .iter()
                    .map(|p| {
                        p.name
                            .as_ref()
                            .map(|n| n.span.clone())
                            .unwrap_or_else(|| p.span.clone())
                    })
                    .collect(),
            );
            // 🔴 `D1009` 读者（函数定义那一臂，真源 `gcc/c/c-decl.cc:8445` 的
            // `if (funcdef_flag && arg_info->had_vla_unspec) error (...)`）：`[*]` 只在**原型**里合法，
            // 带体的定义补那一句（句子不带 loc ⇒ 落声明起点，实测三形都 1:1）。
            if d838_defines {
                self.d1009_ask_funcdef();
            }
            self.d838_ask_params(
                &params,
                &d838_typed,
                is_old_style,
                d838_defines,
                &name_for_decl,
                &sp,
            );
            // 🔴 `D880`：形参吃不完整类型（含它的数组元素那一问）问在**体之前** ⇒ 与 🟢 `D838`
            // 那几句同一段先后，实测 `struct S; int f(struct S s){ struct T t; return 0; }` 两句的
            // 顺序就是「参数句 1:26 → 大小句 1:40」（`.work_tmp/st_d880/gcc_gnu23.log` `G15`）。
            self.d880_ask_incomplete_params(&params, d838_defines);
            let body = if self.cur.kind == TokKind::LBrace {
                self.advance();
                let b = self.parse_block();
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                Some(b)
            } else {
                // 函数声明 (无 body): 期待 ';' 或 ',' (多声明符如 void f(), g();)
                if self.cur.kind == TokKind::Semi {
                    self.advance();
                } else if self.cur.kind != TokKind::Comma
                    && !self.expect(TokKind::Semi, "';' or '{'")
                {
                    return None;
                }
                None
            };
            // 🔴 `D828`：本函数那一本「已报过的未声明名」在这一位退回（嵌套与平两路都过这里）
            self.d911_finish_label_frame();
            self.d828_func_reported = saved_d828_reported;
            // Restore the variadic flag that was saved before parse_block().
            // parse_block may call parse_params() for nested function pointer
            // types, which resets last_variadic to false.
            self.last_variadic = saved_is_variadic;
            // 恢复外层函数的 in_function 状态
            let nonnull_params = Self::resolve_nonnull_params(&params, &attrs);
            if is_nested_func {
                // 将嵌套函数体内的 locals 展平为单 HashMap (供 collect_upvars 使用)
                // 仅展平本函数自己的作用域 (参数 + 函数体), 跳过解析期间
                // 可见的父作用域链 — 否则父变量会被误认为局部变量,
                // upvar 捕获判定 (不在 child_flat 但在 parent_flat) 失效
                let child_flat = {
                    let mut m = HashMap::new();
                    for scope in self.locals.scopes.iter().skip(parent_locals.0.len()) {
                        for (k, v) in scope {
                            m.insert(k.clone(), v.clone());
                        }
                    }
                    m
                };
                self.locals.restore(parent_locals.clone());
                self.in_function = true;
                // 🔴 `D925`：体（或那一枚 `;`）过完就退回**外层那一枚**函数名 —— 先前只退回
                // `in_function`、名字留着嵌套那一枚，实测体内后续声明的作用域那一格因此换了主人
                // （`scope_key` 的三元组读它）。块作用域一枚函数**声明**也走这条路 ⇒ 先前连
                // 「块作用域」那一格都记到被声明的那枚函数上去。
                self.current_function = saved_func.clone();
                self.d863_ret = saved_d863.clone();
                // 将 parent_locals 展平; 剔除函数类型条目 (兄弟嵌套函数
                // 是可见的函数声明而非可捕获的变量, 不应作为 upvar 捕获)
                let parent_flat = {
                    let mut m = HashMap::new();
                    for scope in &parent_locals.0 {
                        for (k, v) in scope {
                            if !matches!(v, Type::Func(_, _)) {
                                m.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    m
                };
                // 检测嵌套函数捕获的外层变量
                let upvars = {
                    let mut captured = Vec::new();
                    if let Some(ref b) = body {
                        Self::collect_upvars(&b.items, &child_flat, &parent_flat, &mut captured);
                    }
                    // VLA 形参维度表达式 (int a[2][++N]) 也可能捕获外层
                    // 变量: 维度表达式在形参类型里而不在函数体里,
                    // collect_upvars 看不到, 但序言求值 (++N 副作用) 需要
                    // 静态链访问 N (pr22061-3/4)
                    for p in &params {
                        Self::collect_upvars_param(p, &child_flat, &parent_flat, &mut captured);
                    }
                    captured
                };
                // 函数声明后不再解析额外属性 (避免吞掉下一个声明的属性)
                // #pragma weak name 在 codegen 体现为 STB_WEAK 绑定
                // 嵌套函数/函数原型返回外层作用域时必须恢复 `current_function`：
                // 内核 `BUILD_BUG_ON` 会展开成函数体内的
                // `extern void __compiletime_assert_NNN(void);`，它走的就是
                // is_nested_func 分支。旧代码只在非嵌套分支恢复，于是外层函数的
                // `__func__` 被改写成断言桩名（kobject 调试日志里的
                // `__compiletime_assert_509`）。
                self.current_function = saved_func;
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                if attrs.is_nodiscard {
                    self.nodiscard_fns.insert(name_for_decl.name.to_string());
                }

                // Pre-compute alignment before creating FuncDecl
                let resolved_alignment = Some(
                    self.func_alignments
                        .get(name_for_decl.name.as_str())
                        .map(|&forward_align| {
                            let def_align = attrs.alignment.unwrap_or(8).max(1);
                            // Prefer larger alignment
                            forward_align.max(def_align)
                        })
                        .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
                );

                // D688 读者（函数那一臂）：`auto void f(void);` 一句、落在 `f` 上；
                // 函数**定义**那一格 gcc 交的是 warning（`function definition declared ‘auto’`）⇒ 不问。
                self.ask_file_scope_auto(&name_for_decl.name, &sp, body.is_some());
                // D719 读者（函数那一臂）：原型交 invalid storage class for function、
                // 定义交 function definition declared register（两句同位指名字、第三句不点名）。
                self.ask_file_scope_register(
                    &name_for_decl.name,
                    &sp,
                    if body.is_some() {
                        RegisterDeclSite::FuncDef
                    } else {
                        RegisterDeclSite::FuncProto
                    },
                    false,
                    storage,
                );
                // 🔴 `D817` 读者（函数那一臂，块作用域）：`auto` 贴 declarator 的声明到本层块
                // 关闭仍没定义 ⇒ «nested function ‘f’ declared but never defined»（发射位在
                // `parse_block` 的出口，不在这里）。
                self.d817_ask_nested_fn(&name_for_decl.name, &sp, body.is_some(), storage);
                Some(vec![Decl::Func(Box::new(FuncDecl {
                    ret_ty: ty,
                    name: name_for_decl,
                    params,
                    nonnull_params,
                    body,
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: resolved_alignment,
                    is_weak: attrs.is_weak || pragma_weak,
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
                    is_nested: is_nested_func,
                    upvars,
                    is_old_style,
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
                }))])
            } else {
                // 非嵌套函数: 用 retain 移除函数体内新增的局部条目, 避免 O(n) 克隆 globals
                self.locals.retain_globals(&self.globals);
                self.in_function = false;
                // 恢复外层 current_function
                self.current_function = saved_func;
                self.d863_ret = saved_d863;
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                if attrs.is_nodiscard {
                    self.nodiscard_fns.insert(name_for_decl.name.to_string());
                }

                // Pre-compute alignment before creating FuncDecl
                let resolved_alignment = Some(
                    self.func_alignments
                        .get(name_for_decl.name.as_str())
                        .map(|&forward_align| {
                            let def_align = attrs.alignment.unwrap_or(8).max(1);
                            // Prefer larger alignment
                            forward_align.max(def_align)
                        })
                        .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
                );

                // D688 读者（函数那一臂）：`auto void f(void);` 一句、落在 `f` 上；
                // 函数**定义**那一格 gcc 交的是 warning（`function definition declared ‘auto’`）⇒ 不问。
                self.ask_file_scope_auto(&name_for_decl.name, &sp, body.is_some());
                // D719 读者（函数那一臂）：原型交 invalid storage class for function、
                // 定义交 function definition declared register（两句同位指名字、第三句不点名）。
                self.ask_file_scope_register(
                    &name_for_decl.name,
                    &sp,
                    if body.is_some() {
                        RegisterDeclSite::FuncDef
                    } else {
                        RegisterDeclSite::FuncProto
                    },
                    false,
                    storage,
                );
                // 🔴 `D817` 读者（函数那一臂，块作用域）：`auto` 贴 declarator 的声明到本层块
                // 关闭仍没定义 ⇒ «nested function ‘f’ declared but never defined»（发射位在
                // `parse_block` 的出口，不在这里）。
                self.d817_ask_nested_fn(&name_for_decl.name, &sp, body.is_some(), storage);
                Some(vec![Decl::Func(Box::new(FuncDecl {
                    ret_ty: ty,
                    name: name_for_decl,
                    params,
                    nonnull_params,
                    body,
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: resolved_alignment,
                    is_weak: attrs.is_weak || pragma_weak,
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
                    is_old_style,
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
                }))])
            }
        } else if self.cur.kind == TokKind::LBracket {
            let mut arr_ty = ty;
            // 多维数组从内向外结合 (C11 6.7.6.2p4): `T a[2][8]` 是
            // "2 个 T[8]", 收集维度后反转包裹, 与函数指针数组一致.
            let mut arr_sizes = Vec::new();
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
                arr_sizes.push(arr_size);
            }
            // 🔴 `D869` 读者（对象那一臂）：判据只读**逐圈**旗（折叠照旧在本处），两句落本枚 declarator 的名字位。
            let d869_flags = self.d869_take_dim_flags(arr_sizes.len());
            self.d869_note_unsized_element(&arr_ty, &arr_sizes, &d869_flags, true);
            for sz in arr_sizes.into_iter().rev() {
                arr_ty = Type::Array(TyBox::new(arr_ty.into()), sz);
            }
            self.d869_flush_ask(&name_for_decl.name, &sp);
            let mut arr_attrs = pre_attrs.clone();
            arr_attrs.merge(self.parse_attributes());
            let arr_asm_label = self.skip_asm_label();
            let d719_arr_asm = arr_asm_label.is_some();
            if let Some(asm_label) = arr_asm_label {
                if storage.is_register && arr_attrs.register_name.is_none() {
                    arr_attrs.register_name = Some(asm_label);
                } else {
                    arr_attrs.asm_label = Some(asm_label);
                }
            }
            // 初始化器可引用当前声明符自身 (如 E e[2] = { {0, &e[1]}, ... })。
            // 必须在 parse_expr_bp 之前注册类型, 否则 lookup_ident_type
            // 查不到 "e" 返回默认 int_t(), 导致 &e[1] 中 Index 元素类型被
            // 当作 int, stride=4 而非 struct E 的 16 字节 (pr39100)。
            // D692 读者（数组臂）：同一座 —— 数组那一格按实测只交元素那一句。
            // D688 读者（数组臂）：`auto int arr[2];` 一句、落在 `arr` 上。
            self.ask_file_scope_auto(&name_for_decl.name, &sp, false);
            // D719 读者（数组那一臂）：本问挂 TU 末尾，豁免读本枚声明符的 asm 绑定。
            self.ask_file_scope_register(
                &name_for_decl.name,
                &sp,
                RegisterDeclSite::Object,
                d719_arr_asm,
                storage,
            );
            self.ask_object_storage_size(
                &arr_ty,
                &name_for_decl.name,
                &sp,
                storage.is_extern,
                matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace),
            );
            // 🔴 `D866` 读者（数组那一臂）：块作用域写下空括号又没有初值 ⇒ 停在声明那一句。
            self.d866_ask_missing_bound(
                &name_for_decl.name,
                &sp,
                &arr_ty,
                storage.is_extern,
                storage.is_static,
                matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace),
            );
            // 🔴 `D861` 读者（数组那一臂）：写下过空括号 `[]` 的对象名要进名册，`sizeof` 那一座
            // 只认这张表（`[]` 与 `[0]` 折出来同形）。
            self.d861_record_written_unsized(
                &name_for_decl.name,
                &arr_ty,
                matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace),
            );
            if storage.is_extern && matches!(arr_ty, Type::Array(_, ArraySize::Const(0))) {
                if let Some(prior) = self.prior_complete_array_type(&name_for_decl.name) {
                    arr_ty = prior;
                }
            }
            let mut decl_q: Option<QualifierFlags> = None;
            if !name_for_decl.name.is_empty() {
                self.locals
                    .insert(name_for_decl.name.to_string(), arr_ty.clone());
                let var_q = self.d899_with_typeof(self.d899_written_quals(&arr_ty));
                self.register_var_qual(&name_for_decl.name, var_q);
                decl_q = Some(var_q);
            }
            let init = if matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace) {
                // C23 允许省略 '=' 的大括号初始化: int a[] {1,2,3}
                // 注意: '{' 不能在这里吃掉, 必须交给 parse_expr 的 InitList 分支处理
                if self.cur.kind == TokKind::Assign {
                    self.advance();
                }
                let d730_e = self.parse_expr_bp(2)?;
                Some(Self::d730_unwrap_direct_compound_lit(d730_e, &arr_ty, false))
            } else {
                None
            };
            // `D739`: a bare string initialiser is one initialiser item for
            // incomplete array-size deduction.
            if let (Type::Array(elem, ArraySize::Const(0)), Some(init)) = (&arr_ty, &init) {
                let synthetic: [InitItem; 1];
                let inits_opt: Option<&[InitItem]> = match init {
                    Expr::InitList { inits, .. } => Some(inits),
                    Expr::String { .. } => {
                        synthetic = [InitItem::Expr(init.clone())];
                        Some(&synthetic)
                    },
                    _ => None,
                };
                if let Some(inits) = inits_opt {
                    let count = Self::d739_array_len_from_inits(&elem.base, inits);
                    if count > 0 {
                        arr_ty = Type::Array(elem.clone(), ArraySize::Const(count));
                    }
                }
            }

            // const 局部的常量初值登记（_Static_assert 用，见 `register_const_value`）。
            // 必须在 parse_expr_bp 之前拿到限定符：初始化解里可能有语句表达式，
            // 内层声明会改写 spec_quals/decl_quals。
            if let (Some(q), Some(init_expr)) = (decl_q, init.as_ref()) {
                self.register_const_value(&name_for_decl.name, q, init_expr);
            }
            // 从初始化器补齐不完整维度：`data[] = {1,2,3}` → `data[3]`，
            // `char s[] = "str"` → 带 NUL 的长度。规则本体在
            // `ast::deduce_incomplete_array_dim`（单一真源，brace elision 按
            // `init_scalar_capacity` 分组，pr80622），括号声明符那两条分支共用它。
            arr_ty = crate::ast::deduce_incomplete_array_dim(arr_ty, init.as_ref());
            self.locals
                .insert(name_for_decl.name.to_string(), arr_ty.clone());
            if !self.in_function {
                self.globals
                    .insert(name_for_decl.name.to_string(), arr_ty.clone());
            }
            if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                return None;
            }
            Some(vec![Decl::Var(Box::new(VarDecl {
                ty: arr_ty,
                name: name_for_decl,
                init,
                span: sp,
                is_extern: storage.is_extern,
                is_static: storage.is_static,
                section: arr_attrs.section,
                alignment: arr_attrs.alignment,
                is_weak: arr_attrs.is_weak,
                visibility: arr_attrs.visibility,
                is_unused: arr_attrs.is_unused,
                register_name: arr_attrs.register_name,
                home: None,
                cleanup_fn: arr_attrs.cleanup_fn,
                is_thread_local: storage.is_thread_local,
                no_sanitize: arr_attrs.no_sanitize.clone(),
                alias_name: arr_attrs.alias_name.clone(),
                copy_fn: arr_attrs.copy_fn.clone(),
                is_retain: arr_attrs.is_retain,
                is_used_attr: arr_attrs.is_used,
                quals: self.d742_decl_quals(),
                addr_space: self.spec_addr_space,
                tls_model: arr_attrs.tls_model.clone(),
                asm_label: arr_attrs.asm_label.clone(),
            }))])
        } else {
            // extern 变量可以是 void 类型: 内核使用 `extern const void __nosave_begin, __nosave_end;`
            // 作为链接器 section 标记, 实际类型/大小由链接脚本决定.
            let allow_void = storage.is_extern;
            if matches!(ty, Type::Void) && !allow_void {
                // 🔴 `D937`：`void typedef g;` 站着的是**类型位**，不是对象位 —— gcc 六档静默收下
                // （实测 `T1`/`M1`/`T11`/`T17`），而这一臂交的两问（`D710` 的 declared void /
                // `D712` 的 storage size）都是对象专属，且它 `return Some(vec![])` ⇒ 漏斗那一臂
                // 连一枚 Decl 都收不到、名字也从没进 `typedefs` 那本账
                // （实测 `void typedef g; g *p;` 的后半句因此读不出来）。
                // 只在**没写裸花括号**时走这一本（`void typedef v = 1;` 那一格见 🔴 `D939`：
                // 本句优先、🟢 `D712` 那句让位，同一枚声明只交一句）；
                // 声明符的尾巴照旧读完，`return None` 那一格的教训不变（旧写法把 `__asm__` 吐回
                // 说明符圈会多两三句 `expected type, got …`）。
                if storage.is_typedef && self.cur.kind != TokKind::LBrace {
                    if self.cur.kind == TokKind::Assign && !storage.scspec_in_error {
                        self.d939_ask_typedef_init(&name_for_decl.name, &sp);
                        self.advance();
                        let _ = self.parse_expr_bp(2);
                    }
                    while self.skip_asm_label().is_some() {}
                    if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                        return None;
                    }
                    let void_ty = ty.clone();
                    self.register_typedef(&name_for_decl, void_ty.clone());
                    return Some(vec![Decl::Typedef {
                        span: sp.clone(),
                        name: name_for_decl,
                        ty: void_ty,
                    }]);
                }
                // D710 那一问的非字段那一臂。gcc 的豁免条件（[`gcc/c/c-decl.cc:7971`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7971)）
                // 是「非字段 且 非函数类型 且（`extern` 或（文件作用域 且 非 `static`/`register`））」，
                // 实测三形各钉一格：`static void sv;` 与块里的 `void v;` 交
                // `variable or field ‘X’ declared void`（与字段同一句），而文件作用域**不带存储类**的
                // `void v;` 不交这一句、交的是 `storage size of ‘v’ isn’t known`
                //（另一问 ⇒ 由 `D712` 站接走，见下面那一臂）⇒ 两位读者各交各的句，不许互抄。
                let d710_exempt = !self.in_function && !(storage.is_static || storage.is_register);
                if !d710_exempt {
                    self.diags.push(Diagnostic::err(
                        "E0043",
                        Self::declared_void_msg(&name_for_decl.name),
                        sp.clone(),
                    ));
                    let d719_void_asm2 =
                        self.skip_asm_label().is_some() || pre_attrs.register_name.is_some();
                    self.ask_file_scope_register(
                        &name_for_decl.name,
                        &sp,
                        RegisterDeclSite::Object,
                        d719_void_asm2,
                        storage,
                    );
                    return None;
                }
                // D688 读者（void 那一臂）：`auto void v;` 一句、落在名字上。
                // 那一臂原本的「大小不知」不必再挡一层：`D712` 的交句那一格本来就读
                // `has_error_diag`（[`src/parser.rs:3167`](file:///root/dcc/src/parser.rs#L3167)），
                // 本句一交那一格就把它挡下了（变异腿 N6 量过：撤掉「本句」也照不到大小句）。
                // 实测：`auto void v;` 与 `auto void v, w;` 各只交本句（gcc 同），
                // `auto void v = 1;` 除本句外照交「有初值」那一句（那一格不是 deferred 账）。
                self.ask_file_scope_auto(&name_for_decl.name, &sp, false);
                // D719 读者（void 那一臂）：豁免读本枚声明符的 asm 绑定
                //（实测 register void v __asm__ 绑定那一形只交 declared void 那一句）。
                let d719_void_asm =
                    self.skip_asm_label().is_some() || pre_attrs.register_name.is_some();
                self.ask_file_scope_register(
                    &name_for_decl.name,
                    &sp,
                    RegisterDeclSite::Object,
                    d719_void_asm,
                    storage,
                );
                // D712 读者：豁免那一臂不是「不收」，是换一问（两句按有没有初值分）。
                // 交完句要把这一枚声明符**读完**：旧写法 `return None` 把 `= 0`/`__asm__("…")`
                // 吐回说明符圈 ⇒ 实测多两三句 `expected type, got …`（修前 `b/c1.sh` 的 V2/V5/V10/V11）。
                while self.skip_asm_label().is_some() {}
                let d712_init = matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace);
                if d712_init {
                    self.push_init_incomplete_diag(&name_for_decl.name, &sp);
                    if self.cur.kind == TokKind::Assign {
                        self.advance();
                    }
                    let _ = self.parse_expr_bp(2);
                } else {
                    self.push_storage_size_pending(name_for_decl.name.to_string(), sp.clone());
                }
                if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                // 空 vec：本条声明的其余声明符交给调用方那一圈继续读（同 D677 的保险臂）。
                return Some(vec![]);
            }
            // 变量名后可能有 __attribute__((unused)) 和 __asm__("label") 等
            // GNU 允许两者以任意顺序出现, 如:
            //   type name __asm__("label") __attribute__((visibility("hidden")))
            // 因此用循环解析, 直到既没有 __attribute__ 也没有 __asm__
            let var_attrs = self.parse_attributes();
            let mut attrs = Self::merge_attrs(pre_attrs, var_attrs);
            loop {
                let mut progressed = false;
                // __asm__("label"): 可能是 asm 标签或 register asm("rN")
                if let Some(asm_label) = self.skip_asm_label() {
                    if storage.is_register && attrs.register_name.is_none() {
                        attrs.register_name = Some(asm_label);
                    } else {
                        // GNU asm 标签, 覆盖 ELF 符号名
                        attrs.asm_label = Some(asm_label);
                    }
                    progressed = true;
                }
                // __asm__ 后的 __attribute__: 如 var __asm__("label") __attribute__((...))
                if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                    attrs = Self::merge_attrs(attrs, self.parse_attributes());
                    progressed = true;
                }
                if !progressed {
                    break;
                }
            }
            // D692 读者（普通臂）：变量位上的「大小折不出来」那一问。
            // D688 读者（普通臂）：文件作用域写了 `auto` 那一问，一枚声明符一句。
            self.ask_file_scope_auto(&name_for_decl.name, &sp, false);
            // D719 读者（普通那一臂）：豁免读 attrs.register_name（register asm 绑定的那一格）。
            self.ask_file_scope_register(
                &name_for_decl.name,
                &sp,
                RegisterDeclSite::Object,
                attrs.register_name.is_some(),
                storage,
            );
            self.ask_object_storage_size(
                &ty,
                &name_for_decl.name,
                &sp,
                storage.is_extern,
                matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace),
            );
            // 🔴 `D866` 读者（普通那一臂）：块作用域写下空括号又没有初值 ⇒ 停在声明那一句。
            self.d866_ask_missing_bound(
                &name_for_decl.name,
                &sp,
                &ty,
                storage.is_extern,
                storage.is_static,
                matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace),
            );
            // 🔴 `D861` 读者（普通那一臂）：同数组臂，写下过 `[]` 的名字进名册。
            self.d861_record_written_unsized(
                &name_for_decl.name,
                &ty,
                matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace),
            );
            // D718 读者（初值那一臂）：gcc 在推导位那一臂查的是 **`=` 那一枚 token**
            //（`c_parser_next_token_is (parser, CPP_EQ)`，[`gcc/c/c-parser.cc:2924`](file:///root/gcc-15.3.0/gcc/c/c-parser.cc#L2924)）
            // ⇒ 本站自造的那一格「C23 允许 `int x {5}` 省略 `=`」**不算**初值：实测 `auto x {5};` ⇒
            // gcc 交的本句就是 `‘auto’ requires an initialized data declaration`（`b/c5.sh` 的 L1）。
            if self.ask_auto_deduced(true, self.cur.kind == TokKind::Assign, false) {
                self.skip_deduced_decl_end();
                return Some(vec![]);
            }
            if matches!(self.cur.kind, TokKind::Assign | TokKind::LBrace) {
                // C23 允许省略 '=' 的大括号初始化: int x {5}
                // '{' 由 parse_expr 的 InitList 分支处理 (标量也可用花括号初始化)
                if self.cur.kind == TokKind::Assign {
                    self.advance();
                }
                // D725 读者（推导位吃 `= {` 那一格）：推导位那一臂要的是**一枚表达式**而不是
                // initializer —— gcc 走 `c_parser_expression`（`{` 不是表达式开头）⇒ 交
                // `expected expression before ‘{’ token` 落在 `{` 那一枚 token 上并判死本条声明；
                // 普通声明那一臂才走 initializer（`int i = {1};` 两侧同收 ⇒ 分界在推导位，不在花括号）。
                if self.d718_deduced.is_some() && self.cur.kind == TokKind::LBrace {
                    self.err_here("E0050", "expected expression before ‘{’ token", None);
                    self.skip_deduced_decl_end();
                    return Some(vec![]);
                }
                // 初始化器可引用当前声明符（sizeof(*v)、typeof(v) 等）
                let mut decl_q: Option<QualifierFlags> = None;
                let saved_var_quals = self.spec_quals | self.decl_quals;
                if !name_for_decl.name.is_empty() {
                    self.locals
                        .insert(name_for_decl.name.to_string(), ty.clone());
                    // For pointer types, spec_quals applies to pointee, not the pointer.
                    // Use decl_quals (from after *) for pointer types.
                    let var_q = self.d899_with_typeof(self.d899_written_quals(&ty));
                    self.register_var_qual(&name_for_decl.name, var_q);
                    decl_q = Some(var_q);
                }
                let init = self.parse_expr_bp(2)?;
                // `D730`：整枚初值是复合字面量 ⇒ 换成它带的那一枚初始化列。
                let init = Self::d730_unwrap_direct_compound_lit(init, &ty, auto_owned);
                // 标量/聚合初值的隐式类别转换：`int i = s;`（聚合→标量）、`int i = p;`
                // 此前一律 rc=0 落产物。花括号初始化器（`{…}`）走元素逐个判的既有通道，
                // 数组/函数类型（`char s[] = "x"`、`int a[3] = {…}`）也有各自的规则 ⇒ 都跳过。
                if !auto_owned
                    && !matches!(init, Expr::InitList { .. } | Expr::CompoundLit { .. })
                    && !matches!(ty, Type::Array(..) | Type::Func(..))
                {
                    self.d1005_ask_assign(
                        &ty,
                        &init,
                        true,
                        self.d1005_err_count() > self.d1005_decl_err_mark,
                    );
                }
                // const 局部的常量初值登记（_Static_assert 用），口径见前一个声明点。
                if let Some(q) = decl_q {
                    self.register_const_value(&name_for_decl.name, q, &init);
                }
                // C23 constexpr 变量: 初始化器必须是编译期常量（6.7.1）。
                // 聚合逐元素问、指针只许空指针、标量走常量折叠 —— 判据见
                // `Self::constexpr_init_violation`。
                if attrs.is_constexpr {
                    if let Some((msg, hint)) =
                        Self::constexpr_init_violation(&init, &ty, self.opts.fenv_access)
                    {
                        self.err_here("E0011", msg, Some(hint));
                    }
                }
                let decl_ty = if auto_owned { init.ty() } else { ty.clone() };
                // 允许多声明符: T *a = 0, *b = 0;
                if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
                    return None;
                }
                self.locals
                    .insert(name_for_decl.name.to_string(), decl_ty.clone());
                if !self.in_function {
                    self.globals
                        .insert(name_for_decl.name.to_string(), decl_ty.clone());
                }
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                Some(vec![Decl::Var(Box::new(VarDecl {
                    ty: decl_ty,
                    name: name_for_decl,
                    init: Some(init),
                    span: sp,
                    is_extern: storage.is_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: attrs.alignment,
                    is_weak: attrs.is_weak || pragma_weak,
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
                    quals: self.d742_decl_quals_from(saved_var_quals, attrs.is_constexpr),
                    addr_space: self.spec_addr_space,
                    tls_model: attrs.tls_model.clone(),
                    asm_label: attrs.asm_label.clone(),
                }))])
            } else if self.cur.kind == TokKind::Semi {
                // A function-typed no-initialiser declarator is a declaration,
                // not a tentative definition.
                let func_decl_extern = matches!(ty, Type::Func(..));
                self.locals
                    .insert(name_for_decl.name.to_string(), ty.clone());
                let var_q = self.d899_with_typeof(self.d899_written_quals(&ty));
                self.register_var_qual(&name_for_decl.name, var_q);
                if !self.in_function {
                    self.globals
                        .insert(name_for_decl.name.to_string(), ty.clone());
                }
                self.advance();
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                Some(vec![Decl::Var(Box::new(VarDecl {
                    ty,
                    name: name_for_decl,
                    init: None,
                    span: sp,
                    is_extern: storage.is_extern || func_decl_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: attrs.alignment,
                    is_weak: attrs.is_weak || pragma_weak,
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
            } else if self.cur.kind == TokKind::Comma {
                // 同上：多声明符列表（`ft f1, f2;`）里每一个无初值的函数类型名字都是声明。
                let func_decl_extern = matches!(ty, Type::Func(..));
                self.locals
                    .insert(name_for_decl.name.to_string(), ty.clone());
                let var_q = self.d899_with_typeof(self.d899_written_quals(&ty));
                self.register_var_qual(&name_for_decl.name, var_q);
                if !self.in_function {
                    self.globals
                        .insert(name_for_decl.name.to_string(), ty.clone());
                }
                let pragma_weak = self.is_weak_symbol(&name_for_decl.name);
                Some(vec![Decl::Var(Box::new(VarDecl {
                    ty,
                    name: name_for_decl,
                    init: None,
                    span: sp,
                    is_extern: storage.is_extern || func_decl_extern,
                    is_static: storage.is_static,
                    section: attrs.section,
                    alignment: attrs.alignment,
                    is_weak: attrs.is_weak || pragma_weak,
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
            } else {
                self.err_here(
                    "E0002",
                    format!("expected ';', '=', '(', got {:?}", self.cur.kind),
                    Some("declaration must end with ';' or have an initializer"),
                );
                None
            }
        }
    }

    /// 🔴 `D1007` 第二臂的收尾座：组参数表 + `{` 的**函数定义**。
    ///
    /// `int (*(f(void)))(void){ … }` 里 `f` 是函数（形参是组里那一对括号），
    /// 返回「指向 `void(void)` 的指针」；直接按 `Decl::Var` 收会停在 `{` 上交
    /// «expected ';'» 过拒真程序（`C2`/`C5`/`C10`/`C13` 四档实测）。
    /// 声明臂（组参数表 + `;`）不走这里，仍按对象声明收。
    fn d1007_finish_group_def(
        &mut self,
        name: Ident,
        ret_ty: Type,
        params: Vec<Param>,
        mut attrs: ParsedAttrs,
        storage: StorageClass,
        variadic: bool,
    ) -> Option<Vec<Decl>> {
        let func_ty = Type::Func(
            TyBox::new(ret_ty.clone().into()),
            params.iter().map(|p| p.ty.clone().into()).collect(),
        );
        attrs.merge(self.parse_attributes());
        self.skip_asm_label();
        if !self.in_function {
            self.globals.insert(name.name.to_string(), func_ty);
        }
        self.func_alignments
            .entry(name.name.to_string())
            .or_insert(attrs.alignment.unwrap_or(8).max(1));
        let body = if self.cur.kind == TokKind::LBrace {
            self.advance();
            self.locals.load_globals(&self.globals);
            self.in_function = true;
            let saved_func = self.current_function.replace(name.name.to_string());
            let saved_d863 = self.d863_ret.replace((ret_ty.clone(), name.span.clone()));
            for p in &params {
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
        let resolved_alignment = Some(
            self.func_alignments
                .get(name.name.as_str())
                .map(|&forward_align| {
                    let def_align = attrs.alignment.unwrap_or(8).max(1);
                    forward_align.max(def_align)
                })
                .unwrap_or_else(|| attrs.alignment.unwrap_or(8).max(1)),
        );
        // D688 读者（函数那一臂）：`auto void f(void);` 一句、落在 `f` 上；
        // 函数**定义**那一格 gcc 交的是 warning ⇒ 不问。
        self.ask_file_scope_auto(&name.name, &sp, true);
        // D719 读者（函数定义那一臂）：register int f(void){…} ⇒ 第三句、落点指名字。
        self.ask_file_scope_register(&name.name, &sp, RegisterDeclSite::FuncDef, false, storage);
        let nonnull_params = Self::resolve_nonnull_params(&params, &attrs);
        Some(vec![Decl::Func(Box::new(FuncDecl {
            ret_ty,
            name,
            params,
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
            is_variadic: variadic,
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
            nonnull_params,
        }))])
    }

    fn parse_func_ptr_inner(
        &mut self,
        ty: Type,
        leading_attrs: ParsedAttrs,
        storage: StorageClass,
    ) -> Option<Vec<Decl>> {
        // 合并时上游把 `parse_func_ptr_inner_inner` 折进了
        // `process_star_chain_iterative`, 但漏掉了这里对连续 `(*(*(…` 的压栈：
        // 不压的话 `int (*(*(f(void))))(void);` 的内层 `(` 会被当成名字位，
        // 停在 `expected identifier, got LParen`（C10 四档实测）。
        // 说明符里写在 base 前的 const/volatile（`const int (*q)[4]`）属于所指
        // 最内层基类型；括号声明符这条通路不像 parse_ptr_suffix 那样折进第一层
        // QualType，必须在这里保留并最后写到基类型叶子的 QualType 边上，否则
        // `int (*)[4]` 与 `const int (*)[4]` 被判成兼容。
        let base_quals = self.spec_quals;
        if !base_quals.is_empty() {
            self.spec_quals = QualifierFlags::NONE;
        }
        self.skip_ptr_qualifiers();
        let mut attrs = Self::merge_attrs(leading_attrs, self.parse_attributes());
        let mut star_stack: Vec<(Type, ParsedAttrs)> = Vec::new();
        while self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
            star_stack.push((ty.clone(), attrs.clone()));
            self.advance(); // (
            self.advance(); // *
            self.skip_ptr_qualifiers();
            attrs = Self::merge_attrs(attrs, self.parse_attributes());
            // 最内层 `(*name` 交给下面那一座；只有继续 `(*(` 才再压一层。
            if self.cur.kind != TokKind::LParen || self.peek.kind != TokKind::Star {
                break;
            }
        }
        let decls = if star_stack.is_empty() {
            self.process_star_chain_iterative(ty, attrs, storage, star_stack)?
        } else {
            self.process_star_chain_with_stack(ty, attrs, storage, star_stack)?
        };
        if base_quals.is_empty() {
            return Some(decls);
        }
        let rewritten = decls
            .into_iter()
            .map(|d| match d {
                Decl::Var(mut v) => {
                    v.ty = Self::apply_base_quals_on_leaf(v.ty, base_quals);
                    if self.locals.contains_key(v.name.name.as_str()) {
                        self.locals.insert(v.name.name.to_string(), v.ty.clone());
                    }
                    if self.globals.contains_key(v.name.name.as_str()) {
                        self.globals.insert(v.name.name.to_string(), v.ty.clone());
                    }
                    Decl::Var(v)
                },
                Decl::Func(mut f) => {
                    f.ret_ty = Self::apply_base_quals_on_leaf(f.ret_ty, base_quals);
                    Decl::Func(f)
                },
                other => other,
            })
            .collect();
        Some(rewritten)
    }

    /// 把声明说明符层的 cv 限定符写到括号声明符构造出的类型树里最内层基类型
    /// 的 QualType 边上。`Ptr(Array(Int))` 里 const 落在 Array 的元素 QualType，
    /// `Ptr(Func(ret=Int))` 里落在 Func 的返回 QualType。
    fn apply_base_quals_on_leaf(ty: Type, quals: QualifierFlags) -> Type {
        if quals.is_empty() {
            return ty;
        }
        let is_wrapper = |t: &Type| {
            matches!(
                t,
                Type::Ptr(_)
                    | Type::Array(_, _)
                    | Type::Func(..)
                    | Type::Vector(_, _)
                    | Type::Atomic(_)
                    | Type::Complex(_)
                    | Type::Imaginary(_)
            )
        };
        let descend = |q: TyBox, quals: QualifierFlags| -> QualType {
            let base = q.base.clone();
            if is_wrapper(&base) {
                q.into_qt()
                    .with_base(Self::apply_base_quals_on_leaf(base, quals))
            } else {
                q.into_qt().add_quals(quals)
            }
        };
        match ty {
            Type::Ptr(q) => Type::Ptr(TyBox::new(descend(q, quals))),
            Type::Array(q, sz) => Type::Array(TyBox::new(descend(q, quals)), sz),
            Type::Vector(q, sz) => Type::Vector(TyBox::new(descend(q, quals)), sz),
            Type::Atomic(q) => Type::Atomic(TyBox::new(descend(q, quals))),
            Type::Complex(q) => Type::Complex(TyBox::new(descend(q, quals))),
            Type::Imaginary(q) => Type::Imaginary(TyBox::new(descend(q, quals))),
            Type::Func(ret, params) => {
                let q = descend(ret, quals);
                Type::Func(TyBox::new(q), params)
            },
            other => other,
        }
    }

    /// 连续 `(*(*(…` 链的逐层收尾。合并时这一座被并进 `process_star_chain_iterative`，
    /// 但那一座只服务「单层 `(*name`」的形状；多层压栈仍需这套逐层「可选参数表 →
    /// 关闭 `)` → 包一层 Ptr」的走法，否则内层的 `)` 会被当成声明结束。
    fn process_star_chain_with_stack(
        &mut self,
        ty: Type,
        mut attrs: ParsedAttrs,
        storage: StorageClass,
        mut star_stack: Vec<(Type, ParsedAttrs)>,
    ) -> Option<Vec<Decl>> {
        let mut extra_stars = 0;
        while self.cur.kind == TokKind::Star {
            self.advance();
            extra_stars += 1;
            self.skip_ptr_qualifiers();
        }
        let mut d1007_group_params: Option<Vec<Param>> = None;
        let mut d1007_group_variadic = false;
        let name = if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Ident {
            self.advance(); // (
            let id = self.parse_ident()?;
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

        let mut current_ty = ty.clone();
        for _ in 0..extra_stars {
            current_ty = Type::Ptr(TyBox::new(current_ty.into()));
        }
        if self.cur.kind != TokKind::RParen {
            self.err_here(
                "E0002",
                "expected ')' after identifier in function pointer declaration",
                Some("check the declaration syntax"),
            );
            for _ in 0..(1 + star_stack.len()).min(self.parse_depth as usize) {
                self.leave_recursion();
            }
            return None;
        }

        self.advance(); // 关闭 (*name)

        let mut array_sizes = Vec::new();
        while self.cur.kind == TokKind::LBracket {
            let d1009_lb = self.cur.span.clone();
            self.advance();
            let d1009_star = self.d1009_star_dim(&d1009_lb);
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

        if !array_sizes.is_empty() {
            let mut base = current_ty.clone();
            let d869_flags = self.d869_take_dim_flags(array_sizes.len());
            self.d869_note_unsized_element(&base, &array_sizes, &d869_flags, true);
            for sz in array_sizes.into_iter().rev() {
                base = Type::Array(TyBox::new(base.into()), sz);
            }
            current_ty = Type::Ptr(TyBox::new(base.into()));
            self.d869_flush_ask(&name.name, &name.span);
        }

        let layer_count = star_stack.len();
        let mut layer_params: Vec<Option<Vec<Type>>> = Vec::with_capacity(layer_count);
        // 🔴 `D1027`：逐层记「这一层的参数表是 `()` 归途」（构造 Func/Ptr 后按层补册）。
        let mut layer_unproto: Vec<bool> = Vec::with_capacity(layer_count);
        for i in 0..layer_count {
            let mut got: Option<Vec<Type>> = None;
            let mut layer_mark = false;
            if self.cur.kind == TokKind::LParen {
                self.advance();
                let params = self.parse_params()?;
                if !self.expect(TokKind::RParen, "')'") {
                    for _ in 0..(1 + layer_count).min(self.parse_depth as usize) {
                        self.leave_recursion();
                    }
                    return None;
                }
                layer_mark = params.is_empty() && self.d896_params_unspecified;
                got = Some(params.iter().map(|p| p.ty.clone()).collect());
            }
            layer_unproto.push(layer_mark);
            layer_params.push(got);
            if i + 1 < layer_count && self.cur.kind == TokKind::RParen {
                self.advance();
            }
            if let Some((_, layer_attrs)) = star_stack.pop() {
                attrs = Self::merge_attrs(attrs, layer_attrs);
            }
        }

        // 最外层那一枚 `)` 由 caller 留下的 `(*` 对应, 仍要在流里。
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
        let mut outer_unproto = false;
        let mut outer_params: Option<Vec<Type>> = None;
        if self.cur.kind == TokKind::LParen {
            self.advance();
            let params = self.parse_params()?;
            if !self.expect(TokKind::RParen, "')'") {
                return None;
            }
            outer_unproto = params.is_empty() && self.d896_params_unspecified;
            outer_params = Some(params.iter().map(|p| p.ty.clone()).collect());
        }

        fn qparams(ps: Vec<Type>) -> Vec<crate::ast::QualType> {
            ps.into_iter().map(|t| t.into()).collect()
        }
        let mut final_ty = current_ty.clone();
        if let Some(ps) = outer_params {
            final_ty = Type::Func(TyBox::new(final_ty.into()), qparams(ps));
        }
        for i in (0..=layer_count).rev() {
            if i < layer_count {
                if let Some(ps) = layer_params.get(i).cloned().flatten() {
                    final_ty = Type::Func(TyBox::new(final_ty.into()), qparams(ps));
                }
            }
            final_ty = Type::Ptr(TyBox::new(final_ty.into()));
        }
        // 🔴 `D1027`：最外层（或仅有的一层）Ptr(Func) 的 `()` 归途旗记到本枚。
        self.d1027_last_unproto = outer_unproto || layer_unproto.last().copied().unwrap_or(false);

        if let Some(ps) = d1007_group_params.as_ref() {
            if self.cur.kind == TokKind::LBrace {
                return self.d1007_finish_group_def(
                    name,
                    final_ty,
                    ps.clone(),
                    attrs,
                    storage,
                    d1007_group_variadic,
                );
            }
        }

        self.locals.insert(name.name.to_string(), final_ty.clone());
        if !self.in_function {
            self.globals.insert(name.name.to_string(), final_ty.clone());
        }
        attrs.merge(self.parse_attributes());
        self.skip_asm_label();
        let init = if self.cur.kind == TokKind::Assign {
            self.advance();
            Some(self.parse_expr_bp(2)?)
        } else {
            None
        };
        if self.cur.kind != TokKind::Comma && !self.expect(TokKind::Semi, "';'") {
            return None;
        }
        let sp = name.span.clone();
        Some(vec![Decl::Var(Box::new(VarDecl {
            ty: final_ty,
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
}
