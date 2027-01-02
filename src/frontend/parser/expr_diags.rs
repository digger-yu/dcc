impl<'a> Parser<'a> {
    /// 消费一个 Duff 内层块的 '}'（scope/shadow 栈同步收尾），并在该块属于某个
    /// `if` 的 then 分支时补完被推迟的收尾工作：
    ///
    /// ```c
    /// if (c) {
    ///     fallthrough;
    /// case X:            /* 标签落在 then 块里，块在 case 处结束 */
    ///     body
    /// } else
    ///     E;
    /// ```
    ///
    /// `}` 之后才是 else。GCC 语义：c 真走 body；c 假只走 E 并跳过 body；从
    /// switch 跳到 case X 也走 body。落到 AST 上：把 else 接回 if，在 `}` 处
    /// （body 之后）插一个跳过标签，假路径 `goto` 过去。没有 else 时同样要
    /// goto —— 否则假路径会直接落进紧随其后的 case 体。
    fn close_duff_nested_block(
        &mut self,
        items: &mut Vec<BlockItem>,
        cases: &mut [Case],
        prelude: &mut [BlockItem],
    ) {
        self.pending_close_brace -= 1;
        self.locals.pop_scope(); // 与 LBrace push_scope 配对
        self.duff_shadow_stack.pop(); // 该 Duff 块作用域结束
        let fix = if self.duff_close_fixups.is_empty() {
            None
        } else {
            self.duff_close_fixups.remove(0)
        };
        self.advance(); // consume the nested block's '}'
        let Some((if_span, skip_label)) = fix else {
            return;
        };
        // else 语句（若有）按仍打开的 Duff 块做遮蔽改名，与 parse_cases 里
        // 普通语句一致。
        let mut else_stmt = if self.cur.kind == TokKind::KwElse {
            self.advance();
            self.parse_stmt()
        } else {
            None
        };
        if let Some(e) = else_stmt.as_mut() {
            if !self.duff_shadow_stack.is_empty() {
                let m = self.active_duff_map();
                Self::apply_shadow_map_stmt(e, &m);
            }
        }
        let sp = self.cur.span.clone();
        let goto = Stmt::Goto {
            target: Ident {
                name: skip_label.clone().into(),
                span: sp.clone(),
            },
            span: sp.clone(),
        };
        // 假路径 = else（若有）+ 跳过 body。
        let new_else = match else_stmt {
            Some(e) => Stmt::Block {
                b: Block {
                    items: vec![BlockItem::Stmt(e), BlockItem::Stmt(goto)],
                    span: sp.clone(),
                },
                span: sp.clone(),
            },
            None => goto,
        };
        // 找到登记的那个 if（span 在函数内唯一）并接上 else。
        let target = cases
            .last_mut()
            .and_then(|c| Self::find_if_by_span(&mut c.body.items, &if_span))
            .or_else(|| Self::find_if_by_span(prelude, &if_span));
        match target {
            Some(Stmt::If { else_, .. }) => *else_ = Some(Box::new(new_else)),
            _ => {
                debug_assert!(false, "duff if fixup: if span not found");
            },
        }
        // 跳过标签插在 case 体当前末尾（即原来 '}' 的位置）：假路径从这里
        // 继续，真路径与跳转到 case 的路径都从上面的 body 落下来。
        items.push(BlockItem::Stmt(Stmt::Label {
            name: Ident {
                name: skip_label.into(),
                span: sp.clone(),
            },
            stmt: Box::new(Stmt::Block {
                b: Block {
                    items: vec![],
                    span: sp.clone(),
                },
                span: sp.clone(),
            }),
            span: sp,
        }));
    }

    /// 在语句树里按 span 找那个尚未收尾（else 还空着）的 `if`。
    fn find_if_by_span<'s>(items: &'s mut [BlockItem], want: &Span) -> Option<&'s mut Stmt> {
        fn walk<'s>(s: &'s mut Stmt, want: &Span) -> Option<&'s mut Stmt> {
            if matches!(s, Stmt::If { span, else_: None, .. } if span == want) {
                return Some(s);
            }
            match s {
                Stmt::Block { b, .. } => Parser::find_if_by_span(&mut b.items, want),
                Stmt::If { then_, else_, .. } => {
                    if let Some(f) = walk(then_, want) {
                        return Some(f);
                    }
                    else_.as_deref_mut().and_then(|e| walk(e, want))
                },
                Stmt::While { body, .. } | Stmt::Do { body, .. } | Stmt::For { body, .. } => {
                    walk(body, want)
                },
                Stmt::Switch { cases, prelude, .. } => {
                    for c in cases {
                        if let Some(f) = Parser::find_if_by_span(&mut c.body.items, want) {
                            return Some(f);
                        }
                    }
                    Parser::find_if_by_span(prelude, want)
                },
                Stmt::Label { stmt, .. } => walk(stmt, want),
                _ => None,
            }
        }
        for item in items.iter_mut() {
            if let BlockItem::Stmt(s) = item {
                if let Some(f) = walk(s, want) {
                    return Some(f);
                }
            }
        }
        None
    }

    fn parse_cases(&mut self) -> (Vec<Case>, Vec<BlockItem>) {
        let mut cases = vec![];
        let mut prelude: Vec<BlockItem> = vec![];
        loop {
            // Duff's device: 如果当前 '}' 是内层块的 (因 case 标签中断而未消费),
            // 消费它并继续解析, 而不是终止 switch.
            if self.cur.kind == TokKind::RBrace {
                if self.pending_close_brace > 0 {
                    // 此处尚无 case 体可容纳跳过标签；先落进前驱段。
                    let mut sink: Vec<BlockItem> = vec![];
                    self.close_duff_nested_block(&mut sink, &mut cases, &mut prelude);
                    prelude.extend(sink);
                    continue;
                }
                break; // switch body's '}'
            }
            if self.cur.kind == TokKind::Eof {
                break;
            }
            let sp = self.cur.span.clone();
            let (val, range_end) = if self.cur.kind == TokKind::KwCase {
                self.advance();
                let low = self.parse_expr();
                let mut hi = None;
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    hi = self.parse_expr();
                }
                let _ = self.expect(TokKind::Colon, "':'");
                (low, hi)
            } else if self.cur.kind == TokKind::KwDefault {
                self.advance();
                let _ = self.expect(TokKind::Colon, "':'");
                (None, None)
            } else {
                // 非 case/default 的起始位置: 这是 switch 体的「前驱段」
                // (C 允许 `switch(x){ foo: case 1: ... }` / `do{}while(0); case 1:`)。
                // 老代码按 token 裸跳过, 把 `foo:` 这样的 goto 标签直接吞掉,
                // 导致后面的 `goto foo;` 解析到一个从未发射的内部标签 ⇒ E1102。
                // 改为真实解析语句/声明, 并收集进 prelude; 解析器本身在遇到
                // case/default 或 switch 体的 '}' 时会自然停住 (parse_block /
                // parse_stmt 通过 `block_ended_with_case` / pending_close_brace
                // 协议交还控制权)。
                let mut items = vec![];
                loop {
                    if self.cur.kind == TokKind::Eof {
                        break;
                    }
                    if self.cur.kind == TokKind::RBrace {
                        if self.pending_close_brace > 0 {
                            self.close_duff_nested_block(&mut items, &mut cases, &mut prelude);
                            continue;
                        }
                        break; // switch 体的 }
                    }
                    if matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault) {
                        break;
                    }
                    if self.is_decl_start() {
                        match self.parse_decl() {
                            Some(ds) => {
                                for d in ds {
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
                            Some(s) => items.push(BlockItem::Stmt(s)),
                            None => {
                                self.advance();
                            },
                        }
                    }
                }
                prelude = items;
                continue;
            };
            let mut items = vec![];
            loop {
                // Duff's device: pending close brace from nested block
                if self.cur.kind == TokKind::RBrace {
                    if self.pending_close_brace > 0 {
                        self.close_duff_nested_block(&mut items, &mut cases, &mut prelude);
                        continue; // continue parsing case body
                    }
                    break; // switch body's '}'
                }
                if matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault | TokKind::Eof) {
                    break;
                }
                // C23 [[attributes]] in case body (e.g. [[fallthrough]])
                if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                    let attr_span = self.cur.span.clone();
                    self.parse_std_attributes();
                    if self.decl_attrs.is_fallthrough {
                        self.decl_attrs.is_fallthrough = false;
                        items.push(BlockItem::Stmt(Stmt::Fallthrough { span: attr_span }));
                    }
                    continue;
                }
                // __attribute__((...)) 作为独立语句 (如 ATTRIBUTE_FALLTHROUGH)
                // 必须在 is_decl_start() 之前检查, 否则 __attribute__
                // 会被 is_decl_start() 误判为声明起始而进入 parse_decl.
                if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                    // 检查后面是否有 extern/static/typedef 等声明关键字
                    // 如果只是 __attribute__((fallthrough)); 则作为语句处理
                    if self.is_attribute_stmt() {
                        // 探测是否是 fallthrough 属性, 用于 C23 诊断.
                        //
                        // 名字必须按 GCC 的「保留标识符」写法归一化：内核的伪关键字
                        // `fallthrough;` 经 `include/linux/compiler_attributes.h:214` 展开成
                        // `__attribute__((__fallthrough__))`（**双侧下划线**），而
                        // `__has_attribute(__fallthrough__)` 在 dcc 下为真，所以内核只发这一种
                        // 形态。原先只比裸名 `fallthrough` ⇒ 全部不认，实测 localmodconfig 全树
                        // 44 185 条 W0501（主体是 `include/linux/signal.h` 的 `_SIG_SET_OP` 与
                        // `include/linux/mm.h` 的位图宏，每个含它的 TU 刷一遍）。
                        // 复用 `src_line_starts` 直接给出绝对字节偏移，
                        // 避免 lexer 再从文件头数到目标行。
                        let line_start = self
                            .src_line_starts
                            .get((self.cur.span.line as usize).saturating_sub(1))
                            .copied()
                            .unwrap_or(0) as usize;
                        let attr_start =
                            line_start + (self.cur.span.col as usize).saturating_sub(1);
                        let is_fallthrough_attr = self
                            .lex
                            .gnu_attr_name_at_offset(attr_start)
                            .map(|n| n.trim_matches('_') == "fallthrough")
                            .unwrap_or(false);
                        let attr_span = self.cur.span.clone();
                        if let Some(_s) = self.parse_stmt() {
                            if is_fallthrough_attr {
                                items.push(BlockItem::Stmt(Stmt::Fallthrough { span: attr_span }));
                            } else {
                                items.push(BlockItem::Stmt(_s));
                            }
                            continue;
                        }
                    }
                }
                if self.is_decl_start() {
                    match self.parse_decl() {
                        Some(ds) => {
                            for mut d in ds {
                                // 词法上仍位于某个打开的 Duff 块内: 其初始化表达式
                                // 中的外层同名引用需改写为该块的 shadow 名。
                                if !self.duff_shadow_stack.is_empty() {
                                    let m = self.active_duff_map();
                                    Self::apply_shadow_map_decl(&mut d, &m);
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
                            if !self.duff_shadow_stack.is_empty() {
                                let m = self.active_duff_map();
                                Self::apply_shadow_map_stmt(&mut s, &m);
                            }
                            items.push(BlockItem::Stmt(s));
                        },
                        None => {
                            self.advance();
                        },
                    }
                }
            }
            cases.push(Case {
                val,
                range_end,
                body: Block {
                    items,
                    span: sp.clone(),
                },
                span: sp,
            });
        }
        (cases, prelude)
    }

    /// Parse case/default labels for switch without braces.
    /// Stops after parsing the first non-case statement (the switch body).
    /// 🔴 `D912`：`switch (expr)` **不带花括号**时，体就是紧跟的那**一条**语句；而那一条可以是
    /// 一串标签（`L: case 1: L2: case 2: …`）⇒ 整串都在体内。真源 `gcc/c/c-parser.cc` 的
    /// `c_parser_labeled_statement`：`switch` 的体是一条 `statement`，`statement` ::= `identifier :
    /// statement`，标签只登记进当前 `SWITCH_STMT` 的链条、**不重排语句**。旧写法一见到非 `case` 的
    /// 标签就整支不认（`cases` 为空 ⇒ 连体都不吃），标签的体遂被函数体循环当 **switch 之外**重读 ⇒
    /// `case` 报成出格（实测 `A11`/`A15`/`A23` 过拒），`switch (n) L: return 1; return 0;` 那一形
    /// 更把「只在无 case 匹配时该跳到 break」的语句发成了无条件执行（实测 `R1` 静默错值）。
    /// 花括号那一支（`parse_cases`）早已按 prelude 认同一形状 ⇒ 这里搬同一套；`parse_stmt` 的标签臂
    /// 在 `label:` 之后紧跟 `case`/`default`/`}` 时只吃标签、把子句交还给我们。
    fn parse_cases_no_brace(&mut self) -> (Vec<Case>, Vec<BlockItem>) {
        let mut cases: Vec<Case> = vec![];
        let mut prelude: Vec<BlockItem> = vec![];
        // 标签的体是普通语句（`switch (n) L: ;`）⇒ 那一条已经是全部体，后面不再收语句。
        let mut body_taken = false;
        loop {
            let sp = self.cur.span.clone();
            if self.cur.kind == TokKind::KwCase {
                self.advance();
                let low = self.parse_expr();
                let mut hi = None;
                if self.cur.kind == TokKind::Ellipsis {
                    self.advance();
                    hi = self.parse_expr();
                }
                let _ = self.expect(TokKind::Colon, "':'");
                cases.push(Case {
                    val: low,
                    range_end: hi,
                    body: Block {
                        items: vec![],
                        span: sp.clone(),
                    },
                    span: sp,
                });
                continue;
            }
            if self.cur.kind == TokKind::KwDefault {
                self.advance();
                let _ = self.expect(TokKind::Colon, "':'");
                cases.push(Case {
                    val: None,
                    range_end: None,
                    body: Block {
                        items: vec![],
                        span: sp.clone(),
                    },
                    span: sp,
                });
                continue;
            }
            if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::Colon {
                match self.parse_stmt() {
                    Some(s) => {
                        // 标签臂把子句交还 ⇒ 串还没完；否则它已把 switch 的全部体吃进这条标签。
                        body_taken = !matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault);
                        prelude.push(BlockItem::Stmt(s));
                    },
                    None => body_taken = true,
                }
                if body_taken {
                    break;
                }
                continue;
            }
            break;
        }
        // 子句之后的那**一条**语句 = 最后一枚子句的体；再往后的语句属于 switch 之外（实测 `A13`）。
        if !body_taken && !cases.is_empty() {
            let mut items = vec![];
            while self.cur.kind != TokKind::RBrace
                && self.cur.kind != TokKind::Eof
                && self.cur.kind != TokKind::KwCase
                && self.cur.kind != TokKind::KwDefault
            {
                // Stop if we see a non-case label (like `lbl:`)
                if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::Colon {
                    break;
                }
                if self.is_decl_start() {
                    // A declaration at the start of a new statement likely
                    // means we've left the switch body.
                    break;
                }
                match self.parse_stmt() {
                    Some(s) => items.push(BlockItem::Stmt(s)),
                    None => break,
                }
                // After one statement, stop (switch without braces has
                // only one statement as body, but case labels can chain)
                if !items.is_empty() {
                    break;
                }
            }
            if let Some(last) = cases.last_mut() {
                last.body.items = items;
            }
        }
        (cases, prelude)
    }

    // Pratt 表达式
    fn parse_expr(&mut self) -> Option<Expr> {
        self.parse_expr_bp(0)
    }

    fn parse_expr_bp(&mut self, min_bp: u8) -> Option<Expr> {
        // 检查递归深度
        if self.enter_recursion().is_err() {
            self.err_here(
                "E0001",
                "maximum recursion depth exceeded (expression too nested)",
                Some("simplify the expression or reduce parentheses nesting"),
            );
            return None;
        }
        let result = self.parse_expr_bp_inner(min_bp);
        self.leave_recursion();
        result
    }

    fn parse_expr_bp_inner(&mut self, min_bp: u8) -> Option<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            // 逗号运算符: bp=1, 最低优先级
            if self.cur.kind == TokKind::Comma && min_bp <= 1 {
                let sp = self.cur.span.clone();
                self.advance();
                let r = self.parse_expr_bp(1)?;
                let ty = r.ty();
                lhs = Expr::Comma {
                    l: Box::new(lhs),
                    r: Box::new(r),
                    span: sp,
                    ty,
                };
                continue;
            }
            if self.cur.kind == TokKind::Assign && min_bp <= 2 {
                let assign_sp = self.cur.span.clone();
                self.advance();
                // 右端解析期间自己报过错（如未声明标识符）⇒ 不再叠类别转换那一句，
                // 与 `D1005` 的 `ic_return` 同一口径（`d1005_val_failed`）。
                let d1005_err_before = self.d1005_err_count();
                let r = self.parse_expr_bp(2)?;
                let ty = lhs.ty();
                // C89 6.3.16: check const-qualified assignment target
                // 🔴 `D988`：两臂的只读一问并进同一座（🟢 `D987` 的「名子那一问」在其里）
                self.d988_check_write("assignment", &lhs, &assign_sp);
                // 🔴 `D1003`：②族那一臂 —— 实测宿主把赋值右端的 void 报在**赋值运算符**位（`x = g();` ⇒ `=`），
                // 不是①族那句（同一枚值、不同判据：这一臂要的是完整类型）。
                self.d1003_ask_use(&r, assign_sp.clone());
                // 赋值的隐式类别转换：`a = b`（不同 struct）、`i = p`（指针↔整数）
                // 此前静默落产物（实参/返回两座只覆盖调用点与 return）。
                self.d1005_ask_assign(&ty, &r, false, self.d1005_err_count() > d1005_err_before);
                lhs = Expr::Assign {
                    op: BinOp::Add,
                    l: Box::new(lhs),
                    r: Box::new(r),
                    span: assign_sp,
                    ty,
                };
                continue;
            }
            if let Some(op) = self.compound_op() {
                if min_bp <= 2 {
                    let compound_sp = self.cur.span.clone();
                    self.advance();
                    let r = self.parse_expr_bp(2)?;
                    // 展开 lhs += e → target = lhs + e
                    // 提取赋值目标 (如果 lhs 已是 Assign, 提取其目标)
                    let target = Self::assign_target(&lhs);
                    // C89 6.3.16: check const-qualified compound assignment target
                    self.d988_check_write("assignment", &target, &compound_sp);
                    // 🔴 `D1003`：复合赋值右端同一臂（实测 `x += g();` 落 1:38 = `+` 那一枚）。
                    self.d1003_ask_use(&r, compound_sp.clone());
                    let read = Box::new(lhs.clone()); // 读取当前值
                    let target_ty = target.ty();
                    let binop_ty = match target_ty {
                        Type::Ptr(_) if matches!(op, BinOp::Add | BinOp::Sub) => target_ty.clone(),
                        Type::Float | Type::Double | Type::LongDouble => target_ty.clone(),
                        // 复数复合赋值: c op= e 的中间结果类型即 c 的复数类型
                        // (C99 6.5.16.2), 窄内型 (_Complex char 等) 不得落
                        // 入整数提升回退 (int_t), 否则赋值端把复数 rvalue
                        // 误判为标量 (rax=地址被当值写入实部)
                        Type::Complex(_) | Type::Imaginary(_) => target_ty.clone(),
                        Type::Vector(_, _) => target_ty.clone(),
                        _ => {
                            // C99 6.5.17: compound assignment computes
                            // lhs op rhs then converts back to target type.
                            // For types >= int width, use target type directly
                            // to avoid spurious truncation/sign-extension.
                            if target_ty.size() >= 4 {
                                target_ty.clone()
                            } else {
                                int_t()
                            }
                        },
                    };
                    // For commutative operators on integer types, swap operands so
                    // RHS is evaluated first. This matches GCC's behavior for compound
                    // assignment: `x |= foo()` evaluates foo() before reading x, so
                    // side effects in foo() are visible when x is read.
                    // Exclude pointer/float/vector types: ptr+int has specific semantics,
                    // float addition may have different rounding, vector ops need special handling.
                    let is_integer = target_ty.is_int()
                        && !matches!(target_ty, Type::Ptr(_) | Type::Array(_, _));
                    let is_commutative = is_integer
                        && matches!(
                            op,
                            BinOp::Add | BinOp::Mul | BinOp::Or | BinOp::And | BinOp::Xor
                        );
                    let expanded = if is_commutative {
                        Expr::Binop {
                            op,
                            l: Box::new(r),
                            r: read,
                            span: self.cur.span.clone(),
                            ty: binop_ty,
                        }
                    } else {
                        Expr::Binop {
                            op,
                            l: read,
                            r: Box::new(r),
                            span: self.cur.span.clone(),
                            ty: binop_ty,
                        }
                    };
                    let assign_ty = target.ty();
                    lhs = Expr::Assign {
                        op: BinOp::Add,
                        l: Box::new(target),
                        r: Box::new(expanded),
                        span: self.cur.span.clone(),
                        ty: assign_ty,
                    };
                    continue;
                }
            }
            if self.cur.kind == TokKind::Question {
                // 三元优先级高于逗号(bp=1)。else 分支是 conditional-expression，
                // 不得用 bp=0，否则会吞掉 `_Generic(a?b:c, type: x)` 中的逗号。
                if 2 < min_bp {
                    break;
                }
                let cond = lhs;
                // 🔴 `D1003`：①族真值臂（实测 `return g() ? 1 : 2;` ⇒ 1:35 = 条件自己）。
                self.d1003_ask_ignored(&cond);
                self.advance();
                // GNU 扩展: x ?: y 等价于 x ? x : y
                let then_ = if self.cur.kind == TokKind::Colon {
                    cond.clone()
                } else {
                    self.parse_expr()?
                };
                // 🔴 `D1003`：两臂那一问的落点是 `:`（宿主的 COND_EXPR 节点位）。
                let d1003_colon = self.cur.span.clone();
                if !self.expect(TokKind::Colon, "':'") {
                    return None;
                }
                let else_ = self.parse_expr_bp(2)?;
                let d1003_arm_void = Self::d1003_void_val(&then_).is_some()
                    || Self::d1003_void_val(&else_).is_some();
                let then_ty = then_.ty();
                let else_ty = else_.ty();
                // C11 6.3.2.1p4 + 6.5.15p6：两臂先做左值转换 —— 数组名衰变成
                // 「指向元素的指针」、函数指示符衰变成「指向函数的指针」。漏掉函数
                // 这一支时 `c ? f : 0`（f 是函数）两臂是 `Func` 与 `int`：空指针常量
                // 规则匹配不上（只认 `Type::Ptr`），最后落到 `common_real_type` 折成
                // `int`。`sqlite3.c` 的 `!memDb?pagerStress:0` 就是这样把函数指针截成
                // 32 位传给 `sqlite3PcacheOpen` 的，写入/VACUUM 路径间接调用即
                // SIGSEGV（`sqlite3PcacheFetchStress` 跳到 0x555cae48）。
                let then_ty = Self::cond_arm_decay(&then_ty);
                let else_ty = Self::cond_arm_decay(&else_ty);
                // C11 6.5.15p6：一侧是指针、另一侧是**空指针常量**时，结果类型取那个
                // 指针的类型。这一步必须做：内核的 `__is_constexpr(x)` 就是
                //     sizeof(int) == sizeof(*(8 ? ((void *)((long)(x) * 0l)) : (int *)8)))
                // （`include/linux/compiler.h:322`）—— `x` 是常量时 `(long)(x)*0l` 是值为 0
                // 整型常量表达式，`(void *)` 它就成了空指针常量，类型应取 `(int *)`，
                // `sizeof(*(…))` 才等于 `sizeof(int)`。不实现这一条时类型落在 `void *`，
                // `sizeof(void)` 按 GNU 规则是 1 ⇒ `__is_constexpr` **永远为 0**：
                // 连带后果是内核那一族 `__builtin_choose_expr(__is_constexpr(…))` 全部选
                // 错边（实测 localmodconfig 全树 2 769 条 `W0010: !__is_constexpr(…) is true`，
                // 以及 `__BF_FIELD_CHECK`/`const_true` 的静态检查整片失效）。
                let cond_ty = if Self::is_null_pointer_const(&then_)
                    && matches!(else_ty, Type::Ptr(_))
                {
                    else_ty
                } else if Self::is_null_pointer_const(&else_) && matches!(then_ty, Type::Ptr(_)) {
                    then_ty
                } else if let (Type::Ptr(tp), Type::Ptr(ep)) = (&then_ty, &else_ty) {
                    // C11 6.5.15p6：两臂都是指针时，任一枚指向 `void` ⇒ 结果是 `void *`
                    // （另一枚的限定符并进结果）。实测 `v ? p : q`（`int *` / `void *`）
                    // 宿主按 `void *` 折，旧路径直接取 then 臂 ⇒ 静态断言 C18 误炸。
                    if matches!(tp.base, Type::Void) {
                        then_ty
                    } else if matches!(ep.base, Type::Void) {
                        else_ty
                    } else {
                        then_ty
                    }
                } else if matches!(then_ty, Type::Ptr(_)) {
                    then_ty
                } else if matches!(else_ty, Type::Ptr(_)) {
                    else_ty
                } else if matches!(then_ty, Type::Vector(_, _))
                    || matches!(else_ty, Type::Vector(_, _))
                {
                    // Vector ternary: if either branch is a vector,
                    // use the then-branch type.
                    then_ty
                } else if then_ty == else_ty {
                    then_ty
                } else if let Some(t) = Self::d1022_complex_result(&then_ty, &else_ty) {
                    t
                } else {
                    // 🔴 `D1022`：算术两臂的结果类型按**通常算术转换**折 ⇒ 与 🟢 那族二元运算同一座
                    // `Type::common_real_type`（实测 `v ? 1 : 2.5` 宿主按 `double` 问、
                    // `v ? 1u : -1l` 按 `long` ⇒ 口径一字不差；本站旧写法 `usual_arith_type` 把浮点
                    // 折回整数，于是 `switch (v ? 1 : 2.5)` 一类**整问不响**）。
                    then_ty.common_real_type(&else_ty)
                };
                // 【死臂里定义了标号就不能折】`1 ? 1 : ({ a : 1; })` 折掉的是 else 臂，
                // 而 `a` 的定义就在那个语句表达式里，外面的 `&&a` 仍指向它 ⇒ 发射期
                // `E1103: references internal label '.Ll_f_a' which has no entry in this
                // TU's symtab`（gcc-torture 的 `compile/pr17913.c`）。折叠就发生在**解析期**，
                // 比所有 —O 档的优化器都早（`-O0` 也同样中招），所以拦网必须在这里；
                // 此内联尚未发生，「有标号」就是源标签，不必再辨内联器自造。
                let dropped_has_label = match &cond {
                    Expr::Int { v, .. } => {
                        // 条件非 0 取 then，被丢的是 else；条件为 0 反之。
                        let dropped = if *v == 0 { &then_ } else { &else_ };
                        !crate::ast_dispatch::label_defs_of_expr(dropped).is_empty()
                    },
                    _ => false,
                };
                lhs = if dropped_has_label {
                    Expr::Cond {
                        cond: Box::new(cond),
                        then_: Box::new(then_),
                        else_: Box::new(else_),
                        span: self.cur.span.clone(),
                        ty: cond_ty,
                    }
                } else if let Expr::Int { v, .. } = &cond {
                    // Constant-fold ternary: 0 ? a : b → b, non-0 ? a : b → a
                    let mut picked = if *v == 0 { else_ } else { then_ };
                    // 但折叠不能把上面算出的**条件类型**丢掉：gcc 是先按 6.5.15p6 定类型、
                    // 再取被选中的那支的值。内核 `__is_constexpr(x)` 的三元的条件就是字面量
                    // `8`，只留臂类型时折出来是 `(void *)`，`sizeof(void)` 按 GNU 规则是 1 ⇒
                    // `sizeof(int) == 1` 永远为假 ⇒ `__is_constexpr` 恒 0（实测 5 个常量位全 0，
                    // gcc 给 1）。只对「指针 ⇄ 空指针常量」这一组补类型标注：值仍是 0，
                    // 不涉表示形式转换；整型/浮点的混型折叠不动（那需要真正的值转换）。
                    if let Type::Ptr(_) = &cond_ty {
                        let picked_ty = picked.ty();
                        let arm_is_void_ptr =
                            matches!(&picked_ty, Type::Ptr(p) if matches!(p.base, Type::Void));
                        if picked_ty != cond_ty
                            && (arm_is_void_ptr || Self::is_null_pointer_const(&picked))
                        {
                            let cast_span = self.cur.span.clone();
                            picked = Expr::Cast {
                                e: Box::new(picked),
                                span: cast_span,
                                ty: cond_ty.clone(),
                            };
                        }
                    }
                    picked
                } else {
                    Expr::Cond {
                        cond: Box::new(cond),
                        then_: Box::new(then_),
                        else_: Box::new(else_),
                        span: if d1003_arm_void {
                            d1003_colon.clone()
                        } else {
                            self.cur.span.clone()
                        },
                        ty: cond_ty,
                    }
                };
                if d1003_arm_void {
                    // 🔴 `D1003`：折叠那一臂（常量条件 ⇒ `1 ? g() : 2` 直接交 `g()`）宿主的节点位仍是 `:`
                    // ⇒ 把交下来的 span 写进那枚值自己（程序已 `rc=1` 不落产物 ⇒ 改动到不了 codegen）。
                    Self::d1003_respan(&mut lhs, d1003_colon.clone());
                }
                continue;
            }
            let (op, lbp, rbp) = match self.cur.kind {
                TokKind::OrOr => (BinOp::OrOr, 4u8, 5),
                TokKind::AndAnd => (BinOp::AndAnd, 5, 6),
                TokKind::Pipe => (BinOp::Or, 6, 7),
                TokKind::Caret => (BinOp::Xor, 7, 8),
                TokKind::Amp => (BinOp::And, 8, 9),
                TokKind::EqEq => (BinOp::EqEq, 9, 10),
                TokKind::Ne => (BinOp::Ne, 9, 10),
                TokKind::Lt => (BinOp::Lt, 10, 11),
                TokKind::Gt => (BinOp::Gt, 10, 11),
                TokKind::Le => (BinOp::Le, 10, 11),
                TokKind::Ge => (BinOp::Ge, 10, 11),
                TokKind::Shl => (BinOp::Shl, 11, 12),
                TokKind::Shr => (BinOp::Shr, 11, 12),
                TokKind::Plus => (BinOp::Add, 12u8, 13),
                TokKind::Minus => (BinOp::Sub, 12, 13),
                TokKind::Star => (BinOp::Mul, 13, 14),
                TokKind::Slash => (BinOp::Div, 13, 14),
                TokKind::Percent => (BinOp::Mod, 13, 14),
                _ => break,
            };
            if lbp < min_bp {
                break;
            }
            self.advance();
            let r = self.parse_expr_bp(rbp)?;
            // 比较与逻辑运算结果恒为 int，即使操作数是浮点
            let binop_ty = {
                let lt = lhs.ty();
                let rt = r.ty();
                // 数组在表达式中自动衰减为指向首元素的指针
                // (C99 6.3.2.1.3): 除 sizeof/&/字符串字面量初始化外, 数组名
                // 在表达式上下文一律退化为 T*.  此处实现 arr+int 形式,
                // 让 libdecnumber 等库能写 `*(bcdar+1)`.
                let lt = if let Type::Array(inner, _) = &lt {
                    Type::Ptr(inner.clone())
                } else {
                    lt
                };
                let rt = if let Type::Array(inner, _) = &rt {
                    Type::Ptr(inner.clone())
                } else {
                    rt
                };
                if matches!(
                    op,
                    BinOp::EqEq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::AndAnd
                        | BinOp::OrOr
                ) {
                    // 向量比较 (GCC 扩展): 结果类型同向量操作数, 逐元素
                    // 比较得到全 1 / 全 0 (原实现无条件返回 int_t, 向量
                    // 比较 + ~ 触发 scalar 路径, gen_vector_unary_into_slot
                    // 不被调用 → pr110817-1: ~((V){} <= 0) 中 not 作用
                    // rax 寄存器而非内存槽, v 未被取反)
                    if matches!(&lt, Type::Vector(_, _)) {
                        lt
                    } else if matches!(&rt, Type::Vector(_, _)) {
                        rt
                    } else {
                        int_t()
                    }
                } else {
                    let is_ca = matches!(&lt, Type::Complex(_));
                    let is_cb = matches!(&rt, Type::Complex(_));
                    let is_ia = matches!(&lt, Type::Imaginary(_));
                    let is_ib = matches!(&rt, Type::Imaginary(_));
                    let is_va = matches!(&lt, Type::Vector(_, _));
                    let is_vb = matches!(&rt, Type::Vector(_, _));
                    let is_fa = matches!(
                        &lt,
                        Type::Float | Type::Double | Type::LongDouble | Type::Float128
                    );
                    let is_fb = matches!(
                        &rt,
                        Type::Float | Type::Double | Type::LongDouble | Type::Float128
                    );
                    if is_va || is_vb {
                        if is_va {
                            lt
                        } else {
                            rt
                        }
                    } else if is_ca || is_cb {
                        // 复数算术结果仍为复数 (供 Cast 等类型推导):
                        // 实型取通常算术转换的公共实型 (C11 6.3.1.8 + G.6.4.4,
                        // `_Complex float` 与 `_Complex double` → `_Complex double`,
                        // `_Complex int` 与 `float` → `_Complex float`)。旧实现按
                        // `size()` 比较内型: 任取一侧 (`Complex(Float) +
                        // Complex(Double)` 标为 `Complex(Float)`, codegen 按窄
                        // inner spill/读取宽操作数位模式错位 —— complex-6
                        // test_float: 1.0 + 2.0i 实部丢失), 且 `int` 与 `float`
                        // 同宽时把整数当候选实型 (`zf = 3 + 4*_Complex_I` 的虚部
                        // 读出 4.0f 的位模式 1082130432)。
                        let real_of = |t: &Type| -> Type {
                            match t {
                                Type::Complex(ref i) | Type::Imaginary(ref i) => i.base.clone(),
                                other => other.clone(),
                            }
                        };
                        let wider = real_of(&lt).common_real_type(&real_of(&rt));
                        Type::Complex(TyBox::new(wider.into()))
                    } else if is_ia || is_ib {
                        // _Imaginary 算术类型推导: 实型同样走
                        // [`Type::common_real_type`] 单一真源 (旧写法只剥
                        // `Imaginary` 不剥 `Complex`, 于是 `_Complex double op
                        // _Imaginary float` 会把 `Complex(Double)` 整个当成内型,
                        // 造出嵌套复数; 且 size() 比较把 int 与 float 判为同宽)。
                        let real_of = |t: &Type| -> Type {
                            match t {
                                Type::Complex(ref i) | Type::Imaginary(ref i) => i.base.clone(),
                                other => other.clone(),
                            }
                        };
                        let wider = real_of(&lt).common_real_type(&real_of(&rt));
                        match op {
                            BinOp::Add | BinOp::Sub if is_ia && is_ib => {
                                // imag ± imag → imag
                                Type::Imaginary(TyBox::new(wider.into()))
                            },
                            BinOp::Mul | BinOp::Div if is_ia && is_ib => {
                                // imag * imag → real (负), imag / imag → real
                                wider
                            },
                            BinOp::Add | BinOp::Sub => {
                                // real ± imag → complex
                                Type::Complex(TyBox::new(wider.into()))
                            },
                            BinOp::Mul | BinOp::Div => {
                                // real * imag → imag, real / imag → imag
                                Type::Imaginary(TyBox::new(wider.into()))
                            },
                            _ => wider,
                        }
                    } else if is_fa || is_fb {
                        // 标量浮点臂: 与复数/虚数推导同一口径 (任一侧浮点 →
                        // 较宽浮点族, 否则整数 usual_arith_type)。
                        lt.common_real_type(&rt)
                    } else if matches!(op, BinOp::Add | BinOp::Sub) {
                        if matches!(op, BinOp::Sub)
                            && matches!(&lt, Type::Ptr(_))
                            && matches!(&rt, Type::Ptr(_))
                        {
                            // C11 6.5.6/9: 指针 − 指针的结果是 ptrdiff_t, 不是指针。
                            // 旧写法只判 `lt` 是 Ptr 就返回 `lt`, 于是 `endp - startp`
                            // 带着指针类型流到下标/赋值等消费点 (`nstore[endp - startp]`
                            // 的减法被下游按非整数下标拒绝, libiberty make-relative-prefix.c
                            // 与 putenv.c 各一处), 且 `Ptr` 在 codegen 侧抑制了本应发生的
                            // 值转换。codegen 的 ptr−ptr 元素数缩放只看操作数类型
                            // (emit/expr/dispatch.rs `is_ptr_sub`), 改结果类型不动它。
                            self.ptrdiff_ty()
                        } else if matches!(&lt, Type::Ptr(_)) {
                            lt
                        } else if matches!(op, BinOp::Add) && matches!(&rt, Type::Ptr(_)) {
                            rt
                        } else if matches!(&lt, Type::Int128 | Type::UInt128)
                            || matches!(&rt, Type::Int128 | Type::UInt128)
                        {
                            if matches!(&lt, Type::UInt128) || matches!(&rt, Type::UInt128) {
                                Type::UInt128
                            } else {
                                Type::Int128
                            }
                        } else {
                            Self::usual_arith_type(&lt, &rt)
                        }
                    } else if matches!(op, BinOp::Shl | BinOp::Shr) {
                        // C11 6.5.7: 移位运算结果类型 = 左操作数整数提升后的类型.
                        // 不使用通常算术转换 (右操作数仅为移位计数).
                        // `_Bool` 与窄整型一样按 6.3.1.1 提升到 `int`；漏掉它会让
                        // `(bool)fnptr << id` 的 Binop 类型停在 Bool，UBSan 的
                        // shift 检查随后按 1 bit 处理（内核 cgroup_init_subsys 的
                        // `have_fork_callback |= (bool)ss->fork << ss->id` 在
                        // id==8 时因此误报 shift-out-of-bounds）。
                        match &lt {
                            Type::Bool
                            | Type::Char
                            | Type::SChar
                            | Type::UChar
                            | Type::Short
                            | Type::UShort => Type::Int,
                            _ => lt,
                        }
                    } else if matches!(&lt, Type::Int128 | Type::UInt128)
                        || matches!(&rt, Type::Int128 | Type::UInt128)
                    {
                        if matches!(&lt, Type::UInt128) || matches!(&rt, Type::UInt128) {
                            Type::UInt128
                        } else {
                            Type::Int128
                        }
                    } else {
                        Self::usual_arith_type(&lt, &rt)
                    }
                }
            };
            // 🔴 `D1003`：①族的二元臂 —— 两枚操作数都要**值**（真源 `default_conversion`），
            // 逐枚各问、各落自己那一位（实测 `int f(void){ return g() + 1; }` ⇒ 1:35、
            // `return 1 + g();` ⇒ 1:39、`return 0 && g();` ⇒ 1:40 = 第二枚操作数）。
            // 下标／成员／`switch` 那一臂宿主交的是**别的句子**（`array subscript is not an integer`
            // 一族）⇒ 本行一枚不吞，那几处不挂读者。
            let d1003_bin_void =
                Self::d1003_void_val(&lhs).is_some() || Self::d1003_void_val(&r).is_some();
            self.d1003_ask_ignored(&lhs);
            self.d1003_ask_ignored(&r);
            lhs = Expr::Binop {
                op,
                l: Box::new(lhs),
                r: Box::new(r),
                span: self.cur.span.clone(),
                ty: binop_ty,
            };
            if d1003_bin_void {
                // 🔴 `D1003`：答过之后值位让位（`usual_arith_type` 会把 void 折成 void ⇒
                // 不让位则外层 `return` 读者再问一句，实测宿主每形只一句）。
                Self::d1003_mute(&mut lhs);
            }
        }
        Some(lhs)
    }

    fn compound_op(&self) -> Option<BinOp> {
        match self.cur.kind {
            TokKind::PlusEq => Some(BinOp::Add),
            TokKind::MinusEq => Some(BinOp::Sub),
            TokKind::StarEq => Some(BinOp::Mul),
            TokKind::SlashEq => Some(BinOp::Div),
            TokKind::PercentEq => Some(BinOp::Mod),
            TokKind::AmpEq => Some(BinOp::And),
            TokKind::PipeEq => Some(BinOp::Or),
            TokKind::CaretEq => Some(BinOp::Xor),
            TokKind::ShlEq => Some(BinOp::Shl),
            TokKind::ShrEq => Some(BinOp::Shr),
            _ => None,
        }
    }

    // 提取赋值目标: 如果 expr 是 Assign, 递归提取其目标; 否则克隆 expr
    fn assign_target(expr: &Expr) -> Expr {
        match expr {
            Expr::Assign { l, .. } => Self::assign_target(l),
            _ => expr.clone(),
        }
    }

    /// Extract the variable name from an assignment target expression.
    /// Returns Some(name) if the target is a simple identifier (possibly
    /// through deref/member chains), None otherwise.
    ///
    /// 仅对"直接对变量名赋值"且变量本身是非指针标量类型时返回 Some(name);
    /// 指针变量 (const T *p / T * const p) 通过 `*p = ...` 写所指对象时,
    /// 实际写的是堆/栈上的对象而非指针本身, 不应触发 E0030.
    /// C89 6.3.16 允许通过 const 指针写底层对象 (GCC/Clang 均如此).
    /// 🔴 `D987`：写入位点问「这一枚名子是不是只读」的唯一判据座。块作用域那一层读 `var_quals`
    /// （函数入口把那本清了，为的是不让上一枚函数的 `const` 局部串进这一枚），文件作用域那一层
    /// 只能读 🟢 `D899` 的名册（那本按作用域记、不清）⇒ 两本都要问，函数体里写只读对象才拦得住
    /// （实测 `R1`~`R3`/`R5`/`R9`/`R11`：本站修前 `rc=0` 落产物 = 假收非法程序）。
    /// 遮蔽那一面让位给**局部那一本**（实测 `R7` `const int g; int f(void){ int g; g = 1; }` 两侧都收）。
    fn d987_is_read_only(&self, name: &str) -> bool {
        if let Some(q) = self.var_qual_of(name) {
            return q.is_const();
        }
        self.d899_main_quals
            .get(name)
            .map(|list| {
                list.iter()
                    .any(|(q, sc)| q.is_const() && Self::d936_scope_is_file(sc))
            })
            .unwrap_or(false)
    }

    /// 🔴 `D999`：唯一判据座 —— 这一枚名子现在指的**是本枚函数的形参**吗？答它自己那一层的顶层 qual。
    /// 块作用域那一本（`var_quals`）**赢**：实测 `P10`「`void f(const int p){ { const int p = 0; p = 1; } }`」
    /// 宿主交 «assignment of read-only variable ‘p’»（点名的是内层那枚），而 `P9`（内层非 `const` 遮蔽）两侧都收
    /// ⇒ 遮蔽位既换句子族也换答案，一律让位给局部那一本。答 `None` = 这一枚名子不是形参（本行一枚不许多问）。
    /// 🔴 `D863` 的唯一判据座：`return` 的**值**与本枚函数的**返回类型**般配与否。
    /// 真源 [`gcc/c/c-typeck.cc:12834`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12834) 的 `c_finish_return`
    /// 分两臂，两臂问的都是**类型**而不是「有没有写值」：
    /// ①无值那一臂 [`…:12867`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12867)
    /// `if ((warn_return_type >= 0 || flag_isoc99) && valtype != NULL_TREE && TREE_CODE (valtype) != VOID_TYPE)`
    /// 再 `emit_diagnostic (flag_isoc99 ? DK_PERMERROR : DK_WARNING, …)` ⇒ 实测（`R3`/`R15`/`R21`/`R22`/`R26`/`R29` 五档）
    /// `gnu89` 档**零句**（`rc=0` 落产物，连伴句都没有），`c99`/`c11`/`c17`/`gnu23` 四档**逐枚同读为硬错**
    /// ⇒ 档位线在 **C99**，不在 C11（起手旧稿那句已被本轮读数改正）；
    /// ②带值那一臂 [`…:12884`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12884) 先看**值的类型**：
    /// `if (TREE_CODE (TREE_TYPE (retval)) != VOID_TYPE)` 才发 «‘return’ with a value, in function returning void»
    /// ⇒ `R25`「`void f(void){ return (void) 1; }`」五档全零句（那一支走 `ISO C forbids…`，`-pedantic` 才发），
    /// 而 `R20`「`int f(void){ return (void) 0; }`」走 [`…:12896`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12896) 的
    /// `convert_for_assignment` ⇒ 宿主那句是 `void value not ignored as it ought to be`（**另一判据 ⇒ 另登一户**）；
    /// 那一臂的 `permerror_opt` ⇒ 实测 `gnu89` 交 **warning**、`c99` 及以后交 **error**、`c11 -fpermissive` 交 **warning**
    /// （`R1`/`R4`/`R5`/`R6`/`R8`/`R9`/`R13`/`R16`/`R17`/`R19`/`R24`/`R27`/`R28`/`R30` 逐枚同读）
    /// ⇒ 软/硬那一岔按 `opts.c89_mode | opts.permissive` 走，与 🟢 `D864` 的档位旗同源、判据不同格。
    /// 落点两臂不同：带值那一臂落**值那一枚表达式**的起点（`R1` 1:22 = `1`，非 `return` 的 1:15），
    /// 无值那一臂落**关键字**（`R3` 1:14）—— 与真源那句注释一致
    /// （「LOC is the location of the return statement, or the location of the expression, if the statement has any」）；
    /// 例外是 `R16`「`return 1, 2;`」宿主落逗号（1:23 = 那一枚运算位）而本站交左端点（1:22）⇒ 差一枚落点，
    /// 照读数归 ⚪ `D955` 那一户，本座不许为它另开一臂。
    /// 伴句 «declared here» 只在主句真发出去时发（`if (warned_here)`）⇒ 本座发完主句才发伴句，一枚不落。
    fn d863_return_mismatch(&self, val: &Option<Expr>, sp: &Span) -> Option<(&'static str, Span)> {
        let (ret, _) = self.d863_ret.as_ref()?;
        let void_ret = matches!(ret, crate::ast::Type::Void);
        match val {
            Some(v) => {
                if !void_ret || matches!(v.ty(), crate::ast::Type::Void) {
                    return None;
                }
                Some(("value", Self::d879_expr_span(v)))
            },
            None => {
                if void_ret || self.opts.c89_mode {
                    return None;
                }
                Some(("novalue", sp.clone()))
            },
        }
    }

    /// 🔴 `D863` 唯一的发射座：`parse_jump` 的 `KwReturn` 臂问一句，主句 + 伴句成对发。
    /// 码：硬错 `E1196`、软档（`gnu89`/`-fpermissive`）`W1196`、伴句 `N0003`（一枚码一座）。
    fn d863_check_return(&mut self, val: &Option<Expr>, sp: &Span) {
        if self.opts.suppress_return_mismatch {
            return;
        }
        let Some((kind, loc)) = self.d863_return_mismatch(val, sp) else {
            return;
        };
        let msg = match kind {
            "value" => "‘return’ with a value, in function returning void",
            _ => "‘return’ with no value, in function returning non-void",
        };
        let soft = self.opts.permissive || self.opts.c89_mode;
        let decl_sp = self
            .d863_ret
            .as_ref()
            .map(|(_, s)| s.clone())
            .unwrap_or_else(|| sp.clone());
        if soft {
            self.diags.push(Diagnostic::warn("W1196", msg, loc));
        } else {
            self.diags.push(Diagnostic::err("E1196", msg, loc));
        }
        self.dcc_note_declared_here(decl_sp);
    }

    /// «declared here» 全树的**唯一**抄本：🟢 `D863` 先立（`N0003`），🔴 `D1012` 复用同一枚 ⇒ 文字仍只一枚。
    fn dcc_note_declared_here(&mut self, at: Span) {
        self.diags
            .push(Diagnostic::note("N0003", "declared here", at));
    }

    /// 🔴 `D1005`：`return` 那一臂的隐式**类别**转换（真源 `gcc/c/c-typeck.cc` 的
    /// `convert_for_assignment (…, ic_return, …)`）⇒ 与 🟢 `D1024`（`ic_argpass`）同一棵树、不同 errtype，
    /// **两户各一座**。三族措辞按 `.work_tmp/st_d1005/y_host_*.jsonl` 现量：指针↔**整数**走
    /// `[-Wint-conversion]`、指针↔指针走 `[-Wincompatible-pointer-types]`、其余走
    /// «incompatible types when returning type ‘X’ but ‘Y’ was expected»。**档位线只在前两族**
    /// （`gnu89`/`-fpermissive` 是 warning、其余硬错）；第三族**四档都硬错**（实测 `Y21` `gnu89` 亦 `rc=1`）。
    fn d1005_ask_return(&mut self, val: &Option<Expr>, val_failed: bool) {
        let Some(v) = val else { return };
        // 值自己报过错 ⇒ 宿主按 `error_mark_node` 不再问类别转换（实测 `d862`：
        // «expected expression before ‘T’» 之后没有第二句）。
        if val_failed {
            return;
        }
        let Some((ret, _)) = self.d863_ret.clone() else {
            return;
        };
        // void 返回那一问归 🟢 `D863`；非 void 返回吃一枚 void 值归 🔴 `D1003` ⇒ 本户一字不加。
        if matches!(ret, Type::Void) {
            return;
        }
        // 留痕（按 A/B 现量摘掉的一格）：起手曾照第一版的坐注在 decay 之前用
        // `d1003_void_val` 让位；本轮 `.work_tmp/st_d1005/find_f_tooth.py` 用同一枚构建
        // 对 12 个 void 值形做 A/B，摘掉这一格零枚差异 ⇒ `matches!(actual, Type::Void)`
        // 与下面「两臂算术」两格已把那一族全部接住，不立无读数的判据。
        // 目标 `_Bool` ⇒ 宿主把任意标量当真值，一句不问（实测 `_Bool f(int *p){ return p; }`
        // 两档 `rc=0` 零句；`c_conv_bool_*` 三枚夹具的 `return arr + 3` 同格）。
        if matches!(ret, Type::Bool) {
            return;
        }
        // 值顶层是**下标** ⇒ 本站另有 `E1003` 读者，宿主那一形只交那读者的一句
        // （实测 `c_subscript_type_errors` 的 `fp[0]`）⇒ 本户让位。
        if matches!(v, Expr::Index { .. }) {
            return;
        }
        // 值顶层是**调用**：只让「调用对象不是函数（`E1155`）」与「内建返回类型未知
        // （`W1015`）」两格（`d851 P3`、`wcs.c` 实测）；callee 是正常函数或函数指针时
        // 类别转换**照问**。整族让掉会假收非法程序：🔴 `D1007` 的 `C12`
        // `int (*(f(void)))(void){ int (*p)(void) = f; return p(); }` 里 `return p();`
        // 宿主交 «makes pointer from integer»（gnu23 硬错 `rc=1`），本站此前 `rc=0` 落产物
        // ⇒ 按实数把这一格收回来（⚪ `D1047` 残面的一格）。
        if let Expr::Call { callee, .. } = v {
            let ct = callee.ty();
            let callable = matches!(ct, Type::Func(..))
                || matches!(&ct, Type::Ptr(inner) if matches!(&inner.base, Type::Func(..)));
            let unknown_ret = self.diags.iter().any(|d| d.code == "W1015");
            if !callable || unknown_ret {
                return;
            }
        }
        let actual = Self::d1024_decay(&v.ty());
        if matches!(actual, Type::Void) || Self::types_compatible(&ret, &actual) {
            return;
        }
        // 只差限定符的那一对指针（`const int *` 喂 `int *`）宿主交的是
        // `[-Wdiscarded-qualifiers]` 那一族 warning（`rc=0` 落产物）⇒ 本户一字不问；
        // 复用 🟢 `D1024` 的同一枚判据（`types_compatible` 钻进所指类型）。
        if let (Type::Ptr(rq), Type::Ptr(aq)) = (&ret, &actual) {
            // C11 6.5.16.1/1 的 `void *` 一格：与实参分支共用同一判据
            // (实测 `void *f (void) { return (char*)p + i; }` 曾被误报 E1207)。
            if Self::d1024_void_ptr_assignable(rq, aq) {
                return;
            }
            // 🔴 `D1027`：指内同宽只差符号性 ⇒ `-Wpointer-sign`（默认关）不问。
            if Self::d1027_sign_only_pair(&rq.base, &aq.base) {
                return;
            }
            if Self::types_compatible(&rq.base, &aq.base) {
                return;
            }
        }
        // 两臂都是算术型 ⇒ 宿主走通常算术转换、一字不问（真源 `convert_for_assignment`）。
        // 实测 `Y9`「`int f(void){ return 1.5; }`」/`Y10`「`double f(void){ return 1; }`」四档
        // `rc=0` 落产物，`d943` 的 `_Bool → int` 同格 ⇒ 复用 🟢 `D1024` 的算术名册，不另立一份。
        if Self::d1024_is_arith(&ret) && Self::d1024_is_arith(&actual) {
            return;
        }
        // 值是不完整 tag 类型的对象 ⇒ 它的声明已交 «storage size … isn’t known»，宿主拿到的
        // 是 `error_mark_node` ⇒ 不再问类别转换（实测 `Y12` 四档只一句）。
        if self.incomplete_tag_type(&v.ty()).is_some() {
            return;
        }
        // 空指针常量喂指针：宿主一字不问（与 🟢 `D1024` 同一枚判据，实测 `Y5`/`Y6` 四档零句）。
        if matches!(ret, Type::Ptr(_)) && Self::d1024_null_ptr_const(v) {
            return;
        }
        let at = Self::d879_expr_span(v);
        let ptr_ret = matches!(ret, Type::Ptr(_));
        let ptr_act = matches!(actual, Type::Ptr(_));
        let is_int = |t: &Type| {
            matches!(
                t,
                Type::Bool
                    | Type::Char
                    | Type::SChar
                    | Type::UChar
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
                    | Type::Enum(..)
            )
        };
        let (msg, soft_ok, is_ptr_pair) = if ptr_ret != ptr_act && (is_int(&ret) || is_int(&actual))
        {
            let kind = if ptr_act {
                "makes integer from pointer without a cast"
            } else {
                "makes pointer from integer without a cast"
            };
            (
                format!(
                    "returning ‘{}’ from a function with return type ‘{}’ {} [-Wint-conversion]",
                    Self::d1024_spell(&actual),
                    Self::d1024_spell(&ret),
                    kind
                ),
                true,
                false,
            )
        } else if ptr_ret && ptr_act {
            (
                format!(
                    "returning ‘{}’ from a function with incompatible return type ‘{}’ [-Wincompatible-pointer-types]",
                    Self::d1024_spell(&actual),
                    Self::d1024_spell(&ret)
                ),
                true,
                true,
            )
        } else {
            (
                format!(
                    "incompatible types when returning type ‘{}’ but ‘{}’ was expected",
                    Self::d1024_spell(&actual),
                    Self::d1024_spell(&ret)
                ),
                false,
                false,
            )
        };
        // `-Wno-incompatible-pointer-types`：指针↔指针那一族整句关掉（内核构建靠它编译）。
        if is_ptr_pair && self.opts.suppress_incompatible_ptr_types {
            return;
        }
        if soft_ok && (self.opts.permissive || self.opts.c89_mode) {
            self.diags.push(Diagnostic::warn("W1207", msg, at));
        } else {
            self.diags.push(Diagnostic::err("E1207", msg, at));
        }
    }

    /// 赋值（`=`）与声明初始化器这两条路的隐式类别转换。
    ///
    /// 实参（`d1024_ask_arg_types` → E1205）与 `return`（`d1005_ask_return` → E1207）
    /// 一直有人看；**赋值与初始化器此前一条判据都没有** —— `struct S s; int i = s;`、
    /// `struct A a; struct B b; a = b;`、`int i; int *p; i = p;` 三类非法写法一律
    /// `rc=0` 落产物（gcc 对前两类是硬错，第三类至少交 `-Wint-conversion`）。
    ///
    /// 静默臂与 gcc `convert_for_assignment` 对齐：两边算术（含枚举/`_Bool`/复数）、
    /// 目标 `_Bool`、`void *`↔对象指针、空指针常量、退化后兼容、只差限定符 ⇒ 一字不问。
    /// 指针↔指针的不兼容**不在赋值侧开户**：那一族在实参/返回两座已覆盖调用点，
    /// 而赋值侧误伤面最大（内核与老代码里大量 `unsigned *` ↔ `int *` 式赋值），
    /// 留作已知边界。
    fn d1005_err_count(&self) -> usize {
        self.diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .count()
    }

    fn d1005_ask_assign(&mut self, to: &Type, from: &Expr, is_init: bool, failed: bool) {
        if failed || matches!(to, Type::Void) {
            return;
        }
        // `_Bool` 目标吃任意标量（与 return 座同一格，实测 `_Bool b = p;` 合法）。
        if matches!(to, Type::Bool) {
            return;
        }
        let actual = Self::d1024_decay(&from.ty());
        if matches!(actual, Type::Void) || Self::types_compatible(to, &actual) {
            return;
        }
        // 值顶层是调用：只让「调用对象不是函数」与「返回类型未知（W1015）」两格，
        // 与 `d1005_ask_return` 同判据。
        if let Expr::Call { callee, .. } = from {
            let ct = callee.ty();
            let callable = matches!(ct, Type::Func(..))
                || matches!(&ct, Type::Ptr(inner) if matches!(&inner.base, Type::Func(..)));
            if !callable || self.diags.iter().any(|d| d.code == "W1015") {
                return;
            }
        }
        // 两边算术 ⇒ 通常算术转换，宿主不问。
        if Self::d1024_is_arith(to) && Self::d1024_is_arith(&actual) {
            return;
        }
        if let (Type::Ptr(rq), Type::Ptr(aq)) = (to, &actual) {
            if Self::d1024_void_ptr_assignable(rq, aq) {
                return;
            }
            // 🔴 `D1027`：指内同宽只差符号性 ⇒ `-Wpointer-sign`（默认关）不问。
            if Self::d1027_sign_only_pair(&rq.base, &aq.base) {
                return;
            }
            // 指针↔指针：见函数头，暂不开户。
            return;
        }
        if matches!(to, Type::Ptr(_)) && Self::d1024_null_ptr_const(from) {
            return;
        }
        // 源对象是不完整 tag ⇒ 声明处已交 «storage size … isn’t known»，不再问。
        if self.incomplete_tag_type(&from.ty()).is_some() {
            return;
        }
        let at = Self::d879_expr_span(from);
        let to_s = Self::d1024_spell(to);
        let from_s = Self::d1024_spell(&actual);
        let ptr_to = matches!(to, Type::Ptr(_));
        let ptr_from = matches!(actual, Type::Ptr(_));
        if (ptr_to && Self::d1024_is_arith(&actual)) || (ptr_from && Self::d1024_is_arith(to)) {
            let kind = if ptr_from {
                "makes integer from pointer without a cast"
            } else {
                "makes pointer from integer without a cast"
            };
            let lead = if is_init {
                format!("initialization of ‘{to_s}’ from ‘{from_s}’")
            } else {
                format!("assignment to ‘{to_s}’ from ‘{from_s}’")
            };
            let msg = format!("{lead} {kind} [-Wint-conversion]");
            // 级别按宿主实测：`-Wint-conversion` 在**赋值/初始化**这一路上永远是 warning
            // （gnu89/gnu17/gnu2x 三档同判，rc=0）；升成 error 的只有实参（`E1205`）与
            // `return`（`E1207`）那两座。本站若跟着升档，`static int h = f2;` 这类
            // 宿主收下的写法会被误拒（`d742blk R13` 就是这么撞出来的）。
            self.diags.push(Diagnostic::warn("W1211", msg, at));
            return;
        }
        let msg = if is_init {
            format!("incompatible types when initializing type ‘{to_s}’ using type ‘{from_s}’")
        } else {
            format!("incompatible types when assigning to type ‘{to_s}’ from type ‘{from_s}’")
        };
        self.diags.push(Diagnostic::err("E1212", msg, at));
    }

    /// 🔴 `D1012` 账本的唯一写手：只在类型折得出**函数本体**（本体或指针指到的本体）时记一笔。
    fn d1012_note_proto_site(
        &mut self,
        name: &str,
        ty: &Type,
        sp: &Span,
        variadic: bool,
        proto: u8,
    ) {
        if !matches!(Self::d1012_proto_of(ty), Type::Func(..)) {
            return;
        }
        self.d1012_decls
            .insert(name.to_string(), (sp.clone(), proto, variadic));
    }

    fn d1012_ret_is_funcptr(ty: &Type) -> bool {
        let Type::Func(ret, _) = Self::d1012_proto_of(ty) else {
            return false;
        };
        let mut t: &Type = &ret.base;
        while let Type::Ptr(q) = t {
            t = &q.base;
        }
        matches!(t, Type::Func(..))
    }

    /// 「这一枚类型折到函数本体那一层」：函数设计符直接用，指针指到的取所指。
    fn d1012_proto_of(ty: &Type) -> Type {
        match ty {
            Type::Ptr(q) => q.base.clone(),
            t => t.clone(),
        }
    }

    /// 🔴 `D1024`：宿主把「空指针常量」那一格当指针用 ⇒ 一字不问
    /// （实测 `E1`「`h(0)`」、`E2`「`h((void *) 0)`」、`E3`「`h((int) 0)`」四档逐枚零句；
    /// 真源 `gcc/c/c-typeck.cc` 的 `null_pointer_constant` 那一问）。包着的 cast/括号不换答案。
    fn d1024_null_ptr_const(e: &Expr) -> bool {
        match e {
            Expr::Int { v, .. } => *v == 0,
            Expr::Cast { ty, e, .. } => {
                // C11 6.3.2.3p3：整数常量表达式 0，或这样的表达式转成 `void *`。
                // `(int)0` 仍是整数常量表达式（E3 宿主零句）；`(void *)0` 是那一枚
                // 空指针常量（E2）；`(int *)0`／`(char *)0` 等**非 void** 指针 cast
                // 不是空指针常量，必须继续按不兼容指针报（实测 gcc 同拒）。
                let keeps_null = matches!(
                    ty,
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
                        | Type::Enum(..)
                ) || matches!(ty, Type::Ptr(q) if matches!(&q.base, Type::Void));
                keeps_null && Self::d1024_null_ptr_const(e)
            },
            _ => false,
        }
    }

    /// 🔴 `D1024` 与 🟢 `D1012` **共用**的那一问：这一枚声明到底**规不规定参数**？
    /// 三态里 K&R 老式定义任何档都不规定、空括号 `()` 只在 `gnu23` 档规定（两户的实测同一份）。
    fn d1012_proto_prescribes(&self, proto: u8) -> bool {
        !(proto == 2 || (proto == 1 && !self.opts.is_c23))
    }

    /// 被调表达式**底下那枚名子**：`(h)`／`(*fp)`／`(&h)` 这些外层形状都不换名子（实测 `P17` 宿主点的还是 `fp`）。
    fn d1012_callee_name(e: &Expr) -> Option<String> {
        match e {
            Expr::Ident { name, .. } => Some(name.name.to_string()),
            Expr::Unary { e, .. } | Expr::Cast { e, .. } | Expr::Deref { e, .. } => {
                Self::d1012_callee_name(e)
            },
            _ => None,
        }
    }

    /// 🔴 `D1012` 唯一的判据座：实参枚数配不上**原型**里的参数枚数 ⇒ 交一句。三格全按实测划：
    /// ①参数表是空括号 `()` 写的 ⇒ 非 `gnu23` 档**不规定参数**、一字不问（`P5`／`P16`／`P21` 三档零句）；
    /// ②`...` 收尾 ⇒ 只问「少」，措辞 `expected at least N`（`P15`）；
    /// ③经指针调用 ⇒ 宿主无 FUNCTION_DECL 可依 ⇒ **不交伴句**（`P7`／`P17`）；
    /// ④名子没登记过 = 隐式声明那一问（🔴 `D851`）的地面 ⇒ 本户不问（`P12` 实测宿主也不问枚数）。
    fn d1012_arity_clash(
        &self,
        callee: &Expr,
        nargs: usize,
    ) -> Option<(String, usize, usize, bool, Option<Span>)> {
        // 伴句那一臂：只有**函数设计符**（名子自己的类型就是函数本体）才有 FUNCTION_DECL 可依；
        // 指针那一臂（`hp(1)`／`(*fp)(1)`）宿主一字不交伴句（实测 `P7`/`P17`）。
        let designator =
            matches!(callee, Expr::Ident { .. }) && matches!(callee.ty(), Type::Func(..));
        let name = Self::d1012_callee_name(callee)?;
        let Type::Func(_, ps) = Self::d1012_proto_of(&callee.ty()) else {
            return None;
        };
        // （`compile/pr43635.c` 的 `void (*(*x)(void))(float); (*x)();`）。这一形的声明符
        if !designator && Self::d1012_ret_is_funcptr(&callee.ty()) {
            return None;
        }
        let exp = ps.len();
        if exp == nargs {
            return None;
        }
        let (proto, variadic, decl_sp) = match self.d1012_decls.get(&name) {
            Some((sp, p, v)) => (*p, *v, sp.clone()),
            None => return None,
        };
        // `2`（K&R 老式）任何档都不规定参数；`1`（空括号 `()`）只在非 `gnu23` 档不规定
        // （实测 `P16` 四档零句 vs `P5`/`P21` 只 `gnu23` 档交 ⇒ 两态分岔，合成一态必错一头）。
        if !self.d1012_proto_prescribes(proto) {
            return None;
        }
        if variadic && nargs > exp {
            return None;
        }
        let note = if designator { Some(decl_sp) } else { None };
        Some((name, exp, nargs, variadic && nargs < exp, note))
    }

    /// 🔴 `D1012` 唯一的发射座：主句 + 伴句成对发。落点 = **被调那一枚表达式自己的起点**
    /// （实测 `P1` 1:29 = `h`、`P13` 1:39 = 赋值右端里的 `h`、`P14` 第二枚调用 1:42）。
    fn d1012_ask_arity(&mut self, callee: &Expr, nargs: usize, start: &Span) {
        let Some((name, exp, have, at_least, note)) = self.d1012_arity_clash(callee, nargs) else {
            return;
        };
        let msg = if at_least {
            format!("too few arguments to function ‘{name}’; expected at least {exp}, have {have}")
        } else if have > exp {
            format!("too many arguments to function ‘{name}’; expected {exp}, have {have}")
        } else {
            format!("too few arguments to function ‘{name}’; expected {exp}, have {have}")
        };
        let at = match callee {
            Expr::Ident { .. } => start.clone(),
            _ => Self::d879_expr_span(callee),
        };
        self.diags.push(Diagnostic::err("E1202", msg, at));
        if let Some(sp) = note {
            self.dcc_note_declared_here(sp);
        }
    }

    /// 🔴 `D1024`：类型先按 C 的实参那一问**退化**（数组→指针、函数设计符→指针）。
    fn d1024_decay(ty: &Type) -> Type {
        match ty {
            Type::Array(inner, _) => Type::Ptr(TyBox::new((**inner).clone())),
            Type::Func(..) => Type::Ptr(TyBox::new(ty.clone().into())),
            t => t.clone(),
        }
    }

    /// 🔴 `D1024` 的算术名册：整数族（含 `_Bool`、字符、枚举）+ 浮点族（含复数/虚数）。
    /// 两臂都在这本上 ⇒ 宿主一字不问（实测见发射座）。
    fn d1024_is_arith(ty: &Type) -> bool {
        matches!(
            ty,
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
                | Type::Float
                | Type::Double
                | Type::LongDouble
                | Type::Complex(_)
                | Type::Imaginary(_)
                | Type::Int128
                | Type::UInt128
                | Type::BitInt { .. }
                | Type::Enum(..)
        )
    }

    /// 实参/形参那一问里的**标量**：算术（含枚举、`_Bool`）与指针。结构体、联合体、向量、
    /// 数组退化后都不是 ⇒ 走 «incompatible type for argument» 那一族（实测 `A1`/`A2`/`A17`/`A18`）。
    fn d1024_is_scalar(ty: &Type) -> bool {
        matches!(
            ty,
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
                | Type::Float
                | Type::Double
                | Type::LongDouble
                | Type::Complex(_)
                | Type::Imaginary(_)
                | Type::BitInt { .. }
                | Type::Enum(..)
                | Type::Ptr(_)
        )
    }

    /// 宿主 `compatible_types_for_indirection_note_p` 那一问在本书里读成「去掉档位差就同一枚类型」
    /// （实测 `A5` `int*`→`int` 交 ‛*’ 句、`A23`/`B1` `char*`→`int` 与 `int`→`char*` 都不交；
    /// `B2` `int*`→`long` 也不交）。
    fn d1024_indirection_note(param: &Type, arg: &Type) -> Option<&'static str> {
        if let Type::Ptr(q) = arg {
            if Self::types_compatible(&q.base, param) {
                return Some("*");
            }
        }
        if let Type::Ptr(q) = param {
            if Self::types_compatible(&q.base, arg) {
                return Some("&");
            }
        }
        None
    }

    /// 伴句里 `‘X’` 的类型拼法：宿主 %qT 的口径（实测 `int *`、`long int`、`struct S`、`union U`、
    /// `_Bool`、`void (*)(void)`、`void (*)(int)`、数组形参已退化成 `int *`）。
    fn d1024_spell(ty: &Type) -> String {
        match ty {
            Type::Void => "void".to_string(),
            Type::Bool => "_Bool".to_string(),
            Type::Char => "char".to_string(),
            Type::SChar => "signed char".to_string(),
            Type::UChar => "unsigned char".to_string(),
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
            Type::Complex(q) => format!("complex {}", Self::d1024_spell(&q.base)),
            Type::Imaginary(q) => format!("imaginary {}", Self::d1024_spell(&q.base)),
            Type::Enum(nm, _, _) => format!("enum {nm}"),
            Type::Struct(nm, _, _, _, _) => format!("struct {nm}"),
            Type::Union(nm, _, _, _, _) => format!("union {nm}"),
            Type::Array(inner, _) => format!("{} []", Self::d1024_spell(&inner.base)),
            Type::Ptr(q) => match &q.base {
                Type::Func(ret, ps) if ps.is_empty() => {
                    format!("{} (*)(void)", Self::d1024_spell(&ret.base))
                },
                Type::Func(ret, ps) => format!(
                    "{} (*)({})",
                    Self::d1024_spell(&ret.base),
                    ps.iter()
                        .map(|p| Self::d1024_spell(&p.base))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                inner => format!("{} *", Self::d1024_spell(inner)),
            },
            Type::Func(ret, ps) if ps.is_empty() => {
                format!("{} (*)(void)", Self::d1024_spell(&ret.base))
            },
            Type::Func(ret, ps) => format!(
                "{} (*)({})",
                Self::d1024_spell(&ret.base),
                ps.iter()
                    .map(|p| Self::d1024_spell(&p.base))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            other => format!("{}", other),
        }
    }

    /// 🔴 `D1024` 唯一的发射座：逐枚实参问「类型配不配得上这一枚形参」。四族措辞、两档轻重
    /// （指针/整数互不相配那一族在 `c89_mode` 是 **warning**、其余档是 **error**；
    /// «incompatible type for argument» 四档都是 error —— 全按实测）。
    fn d1024_ask_arg_types(&mut self, callee: &Expr, args: &[Expr], _start: &Span) {
        let Some(name) = Self::d1012_callee_name(callee) else {
            return;
        };
        let Type::Func(_, ps) = Self::d1012_proto_of(&callee.ty()) else {
            return;
        };
        // 老式定义与空括号 `()` 都不规定参数（与 🟢 `D1012` 同一实测：`A15` 只在 `gnu23` 档问）；
        // 名子没登记过 = 隐式声明那一问（🟢 `D851`）的地面 ⇒ 本户一字不问。
        let proto = match self.d1012_decls.get(&name) {
            Some((_, p, _)) => *p,
            None => return,
        };
        if !self.d1012_proto_prescribes(proto) {
            return;
        }
        let decls = self.d1024_params.get(&name).cloned();
        let designator =
            matches!(callee, Expr::Ident { .. }) && matches!(callee.ty(), Type::Func(..));
        for (i, (pt, arg)) in ps.iter().zip(args.iter()).enumerate() {
            let param = Self::d1024_decay(&pt.base);
            let actual = Self::d1024_decay(&arg.ty());
            if Self::types_compatible(&param, &actual) {
                continue;
            }
            // 实参自己就是**被要的 `void` 值**（`(void) 0`、`g()`）⇒ 那一问归 🟢 `D1003`，
            // 宿主只交 «invalid use of void expression» 一句、类型那一问不再出口
            // （实测 `D1`/`D2`/`D3` 四档逐枚一句）。
            if matches!(actual, Type::Void) || Self::d1003_void_val(arg).is_some() {
                continue;
            }
            // 形参是 `_Bool` ⇒ 任意标量（含指针）按 C11 6.3.1.2p2 隐式转真值，宿主一字
            // 不问。glibc C23 `<assert.h>` 的 `assert(...)` 用
            // `sizeof(__assert_single_arg(__VA_ARGS__))` 做单表达式校验，指针实参因此会
            // 落到这一格（sqlite3 3.55 的 `assert(g.pStmt)`）。
            if matches!(param, Type::Bool) && Self::d1024_is_scalar(&actual) {
                continue;
            }
            // 两臂都是**算术**（含枚举、`_Bool`、复数）⇒ 宿主一字不问（实测 `A3`/`A4`/`A19`/`A20`/
            // `A21`/`A22`/`B8`/`B9`/`B11`/`C11` 逐枚 `rc=0` 零句）；这一问只管指针与非指针、
            // 指针与指针、以及非标量那一族。
            if Self::d1024_is_arith(&param) && Self::d1024_is_arith(&actual) {
                continue;
            }
            // 只差**限定符**的那一对指针（`const int *` 喂 `int *`）宿主交的是另一族 warning
            // （实测 `A10`/`B4`/`C9`/`C10` 全 `rc=0` 落产物）⇒ 本户一字不问，那一格按实数留残面。
            if let (Type::Ptr(pq), Type::Ptr(aq)) = (&param, &actual) {
                // C11 6.5.16.1/1 的 `void *` 一格 (与 return 分支共用同一判据)。
                if Self::d1024_void_ptr_assignable(pq, aq) {
                    continue;
                }
                // 🔴 `D1027`：形参写下的是 `()`（未原型化函数类型）⇒ 与实参那一枚
                // **同返回值**的函数指针相容（C11 6.7.6.3p15；GCC 实测
                // `int bar(int (*)(),…)` 收 `int (*)(struct s)`，compile/nested-1.c）。
                if self.d1027_decl_param_unproto(&name, i, &pq.base)
                    && matches!(aq.base, Type::Func(..))
                    && Self::types_compatible_func_ret(&pq.base, &aq.base)
                {
                    continue;
                }
                // 🔴 `D1027`：指内**同宽只差符号性** ⇒ 宿主只交默认关闭的 `-Wpointer-sign`
                // （split-path-3.c 的 `int *` vs `unsigned int *`、20001017-2.c 的
                // `long *` vs `unsigned long *`、980617-1.c 反向；四形实测 rc=0）。
                if Self::d1027_sign_only_pair(&pq.base, &aq.base) {
                    continue;
                }
                if Self::types_compatible(&pq.base, &aq.base) {
                    continue;
                }
                // gcc 把 `char *` / `signed char *` / `unsigned char *`
                // 三者之间只报 -Wpointer-sign（默认不开、不阻断编译），
                // 而非 -Wincompatible-pointer-types 硬错。crc-1.c 把字符串
                // 字面量交给 `const uint8_t *` 形参即此格。
                if matches!(
                    (&pq.base, &aq.base),
                    (Type::Char, Type::SChar)
                        | (Type::Char, Type::UChar)
                        | (Type::SChar, Type::Char)
                        | (Type::SChar, Type::UChar)
                        | (Type::UChar, Type::Char)
                        | (Type::UChar, Type::SChar)
                ) {
                    continue;
                }
                // C23 6.7.9.2p4：枚举与实现选定的字符/有符号/无符号整数
                // 类型相容。GCC 在 x86-64 上选 `unsigned int`（含
                // -fno-short-enums 档），`enum E *` 与 `unsigned *` 因此
                // 不报 -Wincompatible-pointer-types（pr71598-1/2）。
                let enum_int_pair = |a: &Type, b: &Type| matches!(a, Type::Enum(..)) && b.is_int();
                if enum_int_pair(&pq.base, &aq.base) || enum_int_pair(&aq.base, &pq.base) {
                    continue;
                }
            }
            // 透明联合（`__attribute__((transparent_union))`）那一格：宿主允许用任一成员的实参喂
            // 联合形参。判据一枚 = 属性在不在**这一枚类型**上（🔴 `D1034` 的名册 `d1034_transparent_unions`，
            // 键是字段表那枚 `Arc` 的地址）⇒ 旧的「匿名 + 全员同尺寸」代理已按实数退场：它对
            // `.work_tmp/st_d1024/forms.tsv` 的 `F2`（无属性匿名联合，宿主 1:71 硬错）放过、对
            // `T4`/`T5`/`T8`（有属性但成员尺寸不齐/带 tag/两枚实参）硬问 —— 两头都错。
            // 贴位按实测分两类：**类型位**（关键字后、体后、`}` 后 ⇒ 记 tag 的字段表）与
            // **typedef 声明位**（串首、类型与声明符之间、typedef 名之后 ⇒ 只记 typedef 自己的实例，
            // 同一 TU 里 tag 类型照旧不问 ⇒ `T11`/`T12`/`T18`）；贴在**无体** tag 重声明上宿主不作数
            // （`T20`）⇒ 那一臂不做。
            if let Type::Union(_, fields, _, _, _) = &param {
                if self
                    .d1034_transparent_unions
                    .contains(&(Arc::as_ptr(fields) as usize))
                    && fields.iter().any(|f| {
                        Self::types_compatible(&f.ty, &actual)
                            // `T6`：成员是 `void *`、实参是 `int *` —— 赋容性由
                            // `void *` 那一格判（gcc 收），不是类型相等。
                            || match (&f.ty, &actual) {
                                (Type::Ptr(fp), Type::Ptr(ap)) => {
                                    Self::d1024_void_ptr_assignable(fp, ap)
                                        || Self::types_compatible(&fp.base, &ap.base)
                                },
                                _ => false,
                            }
                    })
                {
                    continue;
                }
            }
            // 整数喂指针那一格：只有**空指针常量**宿主放过（实测 `E1`/`E2`/`E3` 零句、
            // `A6`/`B1`/`B10` 逐枚硬问）⇒ 这一格先答掉。
            // 空指针常量喂**任意**指针（含函数指针）：C11 6.3.2.3p3/p4 允许
            // `((void *) 0)` 转成任何指针类型 ⇒ 不要求 actual 自己不是指针。
            // 判据仍只认整数 0 与 `(void *)0`：`(char *)0`→`int *` 之类照旧报。
            if matches!(param, Type::Ptr(_)) && Self::d1024_null_ptr_const(arg) {
                continue;
            }
            let at = Self::d879_expr_span(arg);
            let n = i + 1;
            let perm = matches!(
                (&param, &actual),
                (Type::Ptr(_), Type::Ptr(_)) | (Type::Ptr(_), _) | (_, Type::Ptr(_))
            ) && !matches!(param, Type::Struct(..) | Type::Union(..))
                && Self::d1024_is_scalar(&param)
                && Self::d1024_is_scalar(&actual);
            // `-Wno-incompatible-pointer-types`：指针↔指针那一族整句关掉（内核构建靠它编译）；
            // 整数↔指针那一族仍归 `-Wint-conversion`，不受此旗标影响。
            if perm
                && matches!((&param, &actual), (Type::Ptr(_), Type::Ptr(_)))
                && self.opts.suppress_incompatible_ptr_types
            {
                continue;
            }
            let (msg, fix) = if !perm {
                (format!("incompatible type for argument {n} of ‘{name}’"), None)
            } else {
                // 「take the address」那一枚要 `lvalue_p`（实测 `E4`「`h(1)`」不交、`A6`/`B3`/`B19`
                // 交），「dereference」那一枚不问（实测 `E5` 连 `(int *) 0` 都交）⇒ 整枚字面量当
                // 实参时不许出口 ‛&’ 句。
                let fix = Self::d1024_indirection_note(&param, &actual)
                    .filter(|f| *f == "*" || !matches!(arg, Expr::Int { .. }));
                let kind = match (&param, &actual) {
                    (Type::Ptr(_), Type::Ptr(_)) => "from incompatible pointer type",
                    (Type::Ptr(_), _) => "makes pointer from integer without a cast",
                    (_, Type::Ptr(_)) => "makes integer from pointer without a cast",
                    _ => unreachable!(),
                };
                let tag = if kind == "from incompatible pointer type" {
                    "-Wincompatible-pointer-types"
                } else {
                    "-Wint-conversion"
                };
                (format!("passing argument {n} of ‘{name}’ {kind} [{tag}]"), fix)
            };
            if perm && (self.opts.c89_mode || self.opts.permissive) {
                self.diags
                    .push(Diagnostic::warn("W1002", msg.clone(), at.clone()));
            } else {
                self.diags
                    .push(Diagnostic::err("E1205", msg.clone(), at.clone()));
            }
            if let Some(f) = fix {
                let text = if f == "*" {
                    "possible fix: dereference with ‘*’"
                } else {
                    "possible fix: take the address with ‘&’"
                };
                self.diags.push(Diagnostic::note("N0006", text, at.clone()));
            }
            let note_at = match (&decls, designator) {
                (Some(ds), true) => ds.get(i).cloned().unwrap_or_else(|| at.clone()),
                _ => at.clone(),
            };
            self.diags.push(Diagnostic::note(
                "N0005",
                format!(
                    "expected ‘{}’ but argument is of type ‘{}’",
                    Self::d1024_spell(&param),
                    Self::d1024_spell(&actual)
                ),
                note_at,
            ));
        }
    }

    /// 🔴 `D1022` 的小座：`?:` 两臂里有**复数/虚数**时的结果类型（C11 6.5.15：实数与复数 ⇒ 公共复数型，
    /// 内型按通常算术转换取宽）。纯浮点/整数不在此座（走 🟢 那族二元的 `Type::common_real_type`）。
    fn d1022_complex_result(
        a: &crate::ast::Type,
        b: &crate::ast::Type,
    ) -> Option<crate::ast::Type> {
        use crate::ast::Type::*;
        let is_c = |t: &crate::ast::Type| matches!(t, Complex(_) | Imaginary(_));
        if !is_c(a) && !is_c(b) {
            return None;
        }
        let real = |t: &crate::ast::Type| -> crate::ast::Type {
            match t {
                Complex(x) | Imaginary(x) => x.base.clone(),
                t => t.clone(),
            }
        };
        let wide = real(a).common_real_type(&real(b));
        Some(if matches!(a, Complex(_)) || matches!(b, Complex(_)) {
            Complex(TyBox::new(wide.into()))
        } else {
            Imaginary(TyBox::new(wide.into()))
        })
    }

    fn d999_param_quals_of(&self, name: &str) -> Option<crate::ast::QualifierFlags> {
        if self.var_qual_of(name).is_some() {
            return None;
        }
        self.d999_param_quals.get(name).copied()
    }

    /// 🔴 `D988`：写入位点那一问的**唯一判据座** —— 🟢 `D987` 只问「这一枚**名子**是不是只读」，
    /// 本座按**层**问：写在第一枚 `*` 之前的 qual 属于所指（🟢 `D903` 的装配）、`const T a[N]` 的 qual
    /// 属于数组元素（🟢 `D984` 折别名那一层时进 `spec_quals`）、基对象只读时成员位也不能写。
    /// 原 🟢 `D987` 的 `assign_target_name` 对 `Ptr`/`Array`/`Func` 与 `Index`/`Deref`/`Member` 的**有意豁免**
    /// 由本座取代（夹具那本账现量：1168 枚文件里宿主自己只在一个名字上判过「只读写入」）。
    /// 答 `(句子那一族的种类, 宿主写进句子里的那一位)`。
    fn d988_read_only_lvalue(&self, e: &Expr) -> Option<(&'static str, String)> {
        match e {
            Expr::Ident { name, .. } => {
                // 🔴 `D999`：形参自己带 `const` ⇒ 宿主走 `PARM_DECL` 那一支，句子族是 `parameter`；
                // 问在 🟢 `D987` 那一座**之前**（实测 `P10`：内层遮蔽那枚由 `var_quals` 赢 ⇒ 本问答 `None`，
                // 仍交 `variable` 那一族）。
                if self
                    .d999_param_quals_of(&name.name)
                    .is_some_and(|q| q.is_const())
                {
                    Some(("parameter", name.name.to_string()))
                } else if self.d987_is_read_only(&name.name) {
                    Some(("variable", name.name.to_string()))
                } else {
                    None
                }
            },
            Expr::Deref { e: base, .. } => {
                if Self::d988_pointee_is_read_only(&base.ty()) {
                    Some(("location", Self::d988_lvalue_text(e)))
                } else {
                    None
                }
            },
            Expr::Index { arr, .. } => {
                let ro = match arr.ty() {
                    Type::Array(_, _) => self.d988_read_only_lvalue(arr).is_some(),
                    ty => Self::d988_pointee_is_read_only(&ty),
                };
                if ro {
                    Some(("location", Self::d988_lvalue_text(e)))
                } else {
                    None
                }
            },
            Expr::Member {
                expr: base,
                field,
                is_arrow,
                ..
            } if self.d988_base_is_read_only(base, *is_arrow) => {
                // 真源 `gcc/c-family/c-warn.cc` 的 `readonly_error`：`COMPONENT_REF` 且**基那一层**
                // 带 `TYPE_READONLY` ⇒ 句子换成 `… of member ‘a’ in read-only object`。
                Some(("member", field.name.to_string()))
            },
            Expr::Member {
                expr: base,
                field,
                is_arrow,
                ..
            } if Self::d990_field_is_read_only(&base.ty(), *is_arrow, &field.name) => {
                // 🔴 `D990`：同一棵 `COMPONENT_REF` 的**另一枝** —— 基不带 `const`、成员**自己**带 ⇒
                // 真源那句是 `… of read-only member ‘m’`（`readonly_error` 的 `else` 那一臂）。
                // 位域不在射程（宿主走 `location` 那一族的 *warning* ⇒ `d990_field_is_read_only` 里挡）。
                Some(("ro_member", field.name.to_string()))
            },
            _ => None,
        }
    }

    /// 🔴 `D997` 的唯一判据座：这枚**记录/联合类型**自己算不算只读 —— 真源
    /// [`gcc/c/c-typeck.cc:7330`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L7330) 的 `build_modify_expr` 在
    /// `TYPE_READONLY (lhstype)` 之外**多问一格** `RECORD_OR_UNION_TYPE_P && C_TYPE_FIELDS_READONLY`，
    /// 而那枚旗由 [`gcc/c/c-decl.cc:9592`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L9592) 的 `finish_struct`
    /// 打上：任一成员的类型带 `TYPE_READONLY` ⇒ 置 1，[`…:9596`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L9596)
    /// 再从嵌套的记录/联合成员**递归上抛**。三条边界全按实测钉（`.work_tmp/st_d997/forms_r.tsv` 三档逐枚同读）：
    /// ①**位域也算**（`K2`：只带 `const` 位域的记录，整枚赋值宿主判 «read-only variable» ⇒ 本座**不许**复用
    /// 🔴 `D990` 那个 `bit_width.is_none()` 豁免 —— 那一问只管「写位域本身」，宿主在那里只交 *warning*）；
    /// ②嵌套递归为真（`K3`）、`union` 同样（`K7`）；③`const` 属于**所指**的不算（`K8` `const int *p` 两侧都收）。
    /// 发射只走 🟢 `D988` 那一座，句子按宿主分三族：名子 ⇒ «read-only variable»（`K1`）、所指 ⇒ «read-only
    /// location ‘*p’»（`L1`）、下标 ⇒ «read-only location ‘arr[0]’»（`L2`）；**成员位的基不算**
    /// （`L3`「`q->m = b.m`」宿主交的是 🔴 `D990` 那句 «read-only member» ⇒ 本座不许并进 `d988_base_is_read_only`）。
    fn d997_record_has_read_only_field(&self, ty: &Type) -> bool {
        let (name, fields) = match ty {
            Type::Struct(n, fs, _, _, _) | Type::Union(n, fs, _, _, _) => (n, fs),
            _ => return false,
        };
        let owned;
        let fields: &[Field] = if fields.is_empty() {
            match self.struct_defs.get(name.as_str()) {
                Some((f, _, _, _, _)) => {
                    owned = f;
                    owned.as_slice()
                },
                None => return false,
            }
        } else {
            fields
        };
        fields
            .iter()
            .any(|f| f.quals.is_const() || self.d997_record_has_read_only_field(&f.ty))
    }

    /// 🔴 `D990` 的唯一判据座：成员**自己**那一层带不带 `const`。
    /// 真源 [`gcc/c-family/c-warn.cc:1866`](file:///root/gcc-15.3.0/gcc/c-family/c-warn.cc#L1866)
    /// 的 `readonly_error` 在 `COMPONENT_REF` 分支里先问基（`TYPE_READONLY (TREE_TYPE (TREE_OPERAND (arg, 0)))`），
    /// 基不带才问成员自己 ⇒ 与 🟢 `D988` 的『穿过只读那一层』同树不同枝。
    /// 两格豁免全按实测钉：①**位域**不交这一族（`B1`/`B3`/`P6`：宿主交的是 *warning*
    /// «assignment|increment of read-only location ‘s.ci’» 且 `rc=0` 落产物 ⇒ 升成硬错就是过拒）；
    /// ②那一枚成员的类型自己带 `const` **之外**的 qual 不算（`P3` `const char *m` 两侧都收、
    /// `P5` `volatile int m` 两侧都收）。数组成员算：`P7`「`const int a[2]` ⇒ 写 `s.a[0]`」宿主交
    /// «assignment of read-only location ‘s.a[0]’» ⇒ 本座答出只读后由 🟢 `D988` 的下标那一臂换成 location 那一族。
    fn d990_field_is_read_only(base_ty: &Type, is_arrow: bool, name: &str) -> bool {
        let mut rec = base_ty;
        if is_arrow {
            if let Type::Ptr(q) = rec {
                rec = &q.base;
            }
        }
        let fields: &[Field] = match rec {
            Type::Struct(_, fs, _, _, _) | Type::Union(_, fs, _, _, _) => fs,
            _ => return false,
        };
        find_field(fields, name)
            .map(|(f, _)| f.bit_width.is_none() && f.quals.is_const())
            .unwrap_or(false)
    }

    /// 🔴 `D997`：被写的**那整枚对象**的类型 —— 只在「整枚左值自己」这一格问 `C_TYPE_FIELDS_READONLY`。
    /// 名子那一支交 `variable` 那一族（`K1`/`K5`/`R1`/`V3`），所指／下标那一支交 `location` 那一族
    /// （`L1`「`*p = b`」/`L2`「`arr[0] = b`」）；成员位的基那一问**不读这里**（`V4`/`R2`：
    /// 写只读记录里的**非 const** 成员，宿主 `rc=0` 收 ⇒ 挂到按层判据上就是过拒），
    /// 箭头的基也不算（`L3`：宿主交的是 🔴 `D990` 那句 «read-only member»）。
    fn d997_written_object_is_a_read_only_record(&self, e: &Expr) -> bool {
        match e {
            Expr::Ident { .. } => self.d997_record_has_read_only_field(&e.ty()),
            Expr::Deref { e: base, .. } => match base.ty() {
                Type::Ptr(inner) => self.d997_record_has_read_only_field(&inner.base),
                _ => false,
            },
            Expr::Index { arr, .. } => match arr.ty() {
                Type::Array(inner, _) => self.d997_record_has_read_only_field(&inner.base),
                _ => false,
            },
            // 记录**值**的成员位（`W1`「`a.in = b.in`」，`in` 是带只读成员的记录）：宿主走 `COMPONENT_REF`
            // 的 `else` 那一臂 ⇒ 句子是 🔴 `D990` 那句 «assignment of read-only member ‘in’»（点名的是**成员**）。
            Expr::Member { .. } => self.d997_record_has_read_only_field(&e.ty()),
            _ => false,
        }
    }

    /// 指针/数组那一层的**所指**带不带 `const`（🟢 `D903` 的装配把那枚 qual 落在这里）。
    fn d988_pointee_is_read_only(ty: &Type) -> bool {
        // 🔴 `D1001`：所指那一层若是**数组**（多维形参调出来的 `const int (*p)[2]`），`const` 落在它的
        // **元素**上 ⇒ 要逐层往下看到真正被写的那一格。只穿数组、**不穿指针**：
        // `const int *p[2]`（`V15`）的 qual 在第一层就已答对，`const char *argv[]`（`V3`）的 `const`
        // 属于所指不属于元素 ⇒ 这一圈不许替它答。
        let mut cur = match ty {
            Type::Ptr(inner) | Type::Array(inner, _) => inner,
            _ => return false,
        };
        loop {
            if cur.quals.is_const() {
                return true;
            }
            match &cur.base {
                Type::Array(inner, _) => cur = inner,
                _ => return false,
            }
        }
    }

    /// 成员位的**基**只读与否：`const struct S x; x.a = 1`（点号那一支问基对象）与
    /// `const struct S *sp; sp->a = 1`（箭头那一支问所指那一层）两路，宿主的句子同形。
    fn d988_base_is_read_only(&self, base: &Expr, is_arrow: bool) -> bool {
        if is_arrow {
            return match base.ty() {
                Type::Ptr(inner) => inner.quals.is_const(),
                _ => false,
            };
        }
        self.d988_read_only_lvalue(base).is_some()
    }

    /// 宿主把那一枚左值**照写法**印进句子里（`*p`／`**pp`／`arr[0]`／`x.a`／`sp->a`）。
    fn d988_lvalue_text(e: &Expr) -> String {
        match e {
            Expr::Ident { name, .. } => name.name.to_string(),
            Expr::Deref { e: inner, .. } => format!("*{}", Self::d988_lvalue_text(inner)),
            Expr::Index { arr, idx, .. } => {
                format!("{}[{}]", Self::d988_lvalue_text(arr), Self::d988_lvalue_text(idx))
            },
            Expr::Member {
                expr: base,
                field,
                is_arrow,
                ..
            } => format!(
                "{}{}{}",
                Self::d988_lvalue_text(base),
                if *is_arrow { "->" } else { "." },
                field.name
            ),
            Expr::Int { v, .. } => v.to_string(),
            Expr::Cast { e: inner, .. } => Self::d988_lvalue_text(inner),
            _ => String::new(),
        }
    }

    /// 🔴 `D997`：整枚写入一枚「带只读成员的记录」时那一问的那一格答案（宿主按左值形状换句子族）。
    fn d997_whole_object_write(&self, lhs: &Expr) -> Option<(&'static str, String)> {
        if !self.d997_written_object_is_a_read_only_record(lhs) {
            return None;
        }
        match lhs {
            // 🔴 `D999`：句子族看**节点**不看答案的来路 —— 实测 `P18`「`void f(struct S a, struct S b){ a = b; }`」
            // 形参自己不带 `const`，宿主仍交 «read-only parameter ‘a’» ⇒ 这一臂只把名子那一族换成 parameter。
            Expr::Ident { name, .. } => {
                let kind = if self.d999_param_quals_of(&name.name).is_some() {
                    "parameter"
                } else {
                    "variable"
                };
                Some((kind, name.name.to_string()))
            },
            Expr::Deref { .. } | Expr::Index { .. } => {
                Some(("location", Self::d988_lvalue_text(lhs)))
            },
            Expr::Member { field, .. } => Some(("ro_member", field.name.to_string())),
            _ => None,
        }
    }

    /// 🔴 `D988` 唯一的发射座：赋值／复合赋值／后置自增自减／前置自增自减四条臂都到这里问一句。
    /// 🔴 `D997` 之后：按层那一问答「无」时**再问一格**（整枚写入带只读成员的记录），仍只许发射一句。
    /// 🟢 `D987` 那一族的原句（`assignment of read-only variable ‘x’` = `E0030`/`W0030`）**码与抄本一字不动**；
    /// 其余句子（location／member／increment／decrement）同归新码 `E1194`/`W1194` —— 一枚码一座。
    fn d988_check_write(&mut self, verb: &str, lhs: &Expr, sp: &Span) {
        let Some((kind, text)) = self
            .d988_read_only_lvalue(lhs)
            .or_else(|| self.d997_whole_object_write(lhs))
        else {
            return;
        };
        let msg = if kind == "member" {
            format!("{} of member '{}' in read-only object", verb, text)
        } else if kind == "ro_member" {
            // 🔴 `D990`：成员自己那一层的只读（宿主这句不叫「in read-only object」那一族）
            format!("{} of read-only member '{}'", verb, text)
        } else {
            format!("{} of read-only {} '{}'", verb, kind, text)
        };
        let hint = "variable was declared const";
        if kind == "variable" && verb == "assignment" {
            if self.opts.permissive {
                self.diags
                    .push(Diagnostic::warn("W0030", msg, sp.clone()).with_hint(hint));
            } else {
                self.diags
                    .push(Diagnostic::err("E0030", msg, sp.clone()).with_hint(hint));
            }
            return;
        }
        if self.opts.permissive {
            self.diags
                .push(Diagnostic::warn("W1194", msg, sp.clone()).with_hint(hint));
        } else {
            self.diags
                .push(Diagnostic::err("E1194", msg, sp.clone()).with_hint(hint));
        }
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        let sp = self.cur.span.clone();
        // __extension__ 前缀: GNU 扩展抑制标记 (complex.h 中 _Complex_I
        // 宏展开为 (__extension__ 1.0iF)), 无运行时语义, 透传解析内层表达式
        if self.cur.kind == TokKind::Ident && self.cur.text == "__extension__" {
            self.advance();
            return self.parse_unary();
        }
        match self.cur.kind {
            TokKind::Plus => {
                self.advance();
                let e = self.parse_unary()?;
                // 🔴 `D1003`：②族 —— 一元的值臂落**运算符**位（实测 `return -g();` ⇒ 1:35 = `-`、
                // `return !g();` ⇒ 1:35 = `!`）：真源是 `c_incomplete_type_error` 那一座，
                // 与 ①族「落操作数」分岔 ⇒ 同一判据、两族句子、两种落点。
                self.d1003_ask_use(&e, sp.clone());
                let ty = e.ty();
                // 🔴 `D1003`：②族答过之后值位让位 ⇒ 外层读者不再问第二句（宿主每形只一句）。
                let ty = if Self::d1003_void_val(&e).is_some() {
                    int_t()
                } else {
                    ty
                };
                Some(Expr::Unary {
                    op: UnOp::Plus,
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::Minus => {
                self.advance();
                let e = self.parse_unary()?;
                // 🔴 `D1003`：②族 —— 一元的值臂落**运算符**位（实测 `return -g();` ⇒ 1:35 = `-`、
                // `return !g();` ⇒ 1:35 = `!`）：真源是 `c_incomplete_type_error` 那一座，
                // 与 ①族「落操作数」分岔 ⇒ 同一判据、两族句子、两种落点。
                self.d1003_ask_use(&e, sp.clone());
                let ty = e.ty();
                // 🔴 `D1003`：②族答过之后值位让位 ⇒ 外层读者不再问第二句（宿主每形只一句）。
                // C11 6.5.3.3p4：一元 `-` 同样先做整型提升。原来直接沿用
                // e.ty()，`-var_1`（signed char）结果被记成 SChar，
                // `(signed char)(-var_1)` 的等宽转换被判 no-op，
                // 于是 128 没被重新截成 -128，随后 /3 得到 +42 而非 -42
                // （pr80362）。
                let ty = if Self::d1003_void_val(&e).is_some() {
                    int_t()
                } else {
                    ty.int_promotion()
                };
                Some(Expr::Unary {
                    op: UnOp::Neg,
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::Not => {
                self.advance();
                let e = self.parse_unary()?;
                // 🔴 `D1003`：②族 —— 一元的值臂落**运算符**位（实测 `return -g();` ⇒ 1:35 = `-`、
                // `return !g();` ⇒ 1:35 = `!`）：真源是 `c_incomplete_type_error` 那一座，
                // 与 ①族「落操作数」分岔 ⇒ 同一判据、两族句子、两种落点。
                self.d1003_ask_use(&e, sp.clone());
                Some(Expr::Unary {
                    op: UnOp::Not,
                    e: Box::new(e),
                    span: sp,
                    ty: int_t(),
                })
            },
            TokKind::Tilde => {
                self.advance();
                let e = self.parse_unary()?;
                // 🔴 `D1003`：②族 —— 一元的值臂落**运算符**位（实测 `return -g();` ⇒ 1:35 = `-`、
                // `return !g();` ⇒ 1:35 = `!`）：真源是 `c_incomplete_type_error` 那一座，
                // 与 ①族「落操作数」分岔 ⇒ 同一判据、两族句子、两种落点。
                self.d1003_ask_use(&e, sp.clone());
                // C11 6.5.3.3p4: ~ 的操作数先做整型提升，结果类型是**提升后**
                // 的类型。旧实现直接取 e.ty()，于是 `~(unsigned char)0` 的值类型
                // 记成 UChar：外层的 `(unsigned char)` 被视为等宽转换而不再掩码，
                // codegen 却按 int 发射 `notq`，把 0xFFFF...FF00 当成 uchar 的
                // 值零扩展 → 4294967040。fp-int-convert-*.c 的 HVAL 序列即此。
                let result_ty = e.ty().int_promotion();
                // 🔴 `D1003`：同一格让位。
                let result_ty = if Self::d1003_void_val(&e).is_some() {
                    int_t()
                } else {
                    result_ty
                };
                Some(Expr::Unary {
                    op: UnOp::BitNot,
                    e: Box::new(e),
                    span: sp,
                    ty: result_ty,
                })
            },
            TokKind::Star => {
                self.advance();
                let e = self.parse_unary()?;
                // 🔴 `D1003`：间接走 ①族（真源 `default_conversion` 在 `INDIRECT_REF` 之前问），
                // 落点是**操作数**（实测 `int f(void){ return *g(); }` ⇒ 1:36 = `g()`，不是 `*` 的 1:35）。
                self.d1003_ask_ignored(&e);
                // 🔴 `D1018`：`*vp`（`vp` 是 `void *`）⇒ 宿主的警告指 `*` 自己（实测 `N6` 1:19、
                // `N36` `const void *` 同格、`N37` `*(vp + 1)` 同格）。
                self.d1018_warn_void_pointee(&e.ty(), &sp);
                // 🔴 `D872`：解指指向不完整类型 ⇒ gcc 收「invalid use of undefined type ‘T’」
                // （实测 `B1`：`struct I *p; *p;` 本站原静默落产物）。复用既有的不完整类型码
                // `E0037`（`incomplete_tag_code`），不另立新码；完整类型（含 `C1` 对照）`incomplete_tag_type`
                // 一律答 `None` ⇒ 本座不误伤。只在**求值语境**问：`sizeof`/`_Alignof`/`typeof` 这类不求值
                // 操作数内 `d1018_complain` 被置 `false`（与 🔴 `D1018` 同一道屏障），那时解指不是「使用」、
                // 只由各自的尺寸/对齐那一座收（实测 `d861_sizeof_incomplete_types...`：gcc 只交 `E1158`）。
                if self.d1018_complain {
                    if let Type::Ptr(inner) = &e.ty() {
                        if let Some(tag) = self.incomplete_tag_type(&inner.base) {
                            self.diags.push(Diagnostic::err(
                                Self::incomplete_tag_code(),
                                format!("invalid use of undefined type ‘{}’", tag),
                                sp.clone(),
                            ));
                        }
                    }
                }
                let ty = if let Type::Ptr(inner) = &e.ty() {
                    inner.base.clone()
                } else if let Type::Array(elem, _) = &e.ty() {
                    // 数组在 `*e` 里先退化再解引用（C11 6.5.3.2p2 + 6.3.2.1p3）：`*arr`
                    // 就是首元素。旧写法只认 `Ptr`，其余一律退到 `int_t()` —— 于是
                    // `sizeof(*t)`（`t` 是函数指针数组）算成 4 而不是 8。gcc-torture 的
                    // `bcp-1.c` 用 `N(arr) = sizeof(arr)/sizeof(*arr)` 数元素，维度一旦
                    // 按初始化器推对，循环就多跑一倍 → 调到数组外 → `abort()`。
                    elem.base.clone()
                } else {
                    int_t()
                };
                Some(Expr::Deref {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::Amp => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = Type::Ptr(TyBox::new(e.ty().into()));
                Some(Expr::AddrOf {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            // &&label: GCC 扩展 label 地址 (词法分析器把 && 识别为 AndAnd)
            TokKind::AndAnd => {
                self.advance(); // &&
                if self.cur.kind == TokKind::Ident {
                    let label = self.parse_ident()?;
                    self.d911_note_label_use(&label.name, &label.span);
                    let ptr_ty = Type::Ptr(TyBox::new(Type::Void.into()));
                    Some(Expr::LabelAddr {
                        label,
                        span: sp,
                        ty: ptr_ty,
                    })
                } else {
                    self.err_here(
                        "E0001",
                        "expected label name after &&",
                        Some("use &&label for GNU label address extension"),
                    );
                    None
                }
            },
            TokKind::PlusPlus => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = e.ty();
                self.d988_check_write("increment", &e, &sp);
                // 🔴 `D1003`：②族落运算符；值位改交 `int` —— 宿主报完把那枚换成 `error_mark_node`，
                // 外层读者（`return`／赋值…）于是**不再问第二句**（实测宿主每形只一句）。
                self.d1003_ask_use(&e, sp.clone());
                let ty = if Self::d1003_void_val(&e).is_some() {
                    int_t()
                } else {
                    ty
                };
                Some(Expr::PreInc {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::MinusMinus => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = e.ty();
                self.d988_check_write("decrement", &e, &sp);
                // 🔴 `D1003`：同上（实测 `return --g();` ⇒ 1:35 = 运算符）。
                self.d1003_ask_use(&e, sp.clone());
                let ty = if Self::d1003_void_val(&e).is_some() {
                    int_t()
                } else {
                    ty
                };
                Some(Expr::PreDec {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            // __real__ expr: 取复数实部 (GCC 扩展; 对标量返回自身)
            TokKind::KwReal => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = match &e.ty() {
                    Type::Complex(inner) => inner.base.clone(),
                    Type::Imaginary(inner) => inner.base.clone(),
                    t => t.clone(),
                };
                Some(Expr::Real {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            // __imag__ expr: 取复数虚部 (对标量返回 0)
            TokKind::KwImag => {
                self.advance();
                let e = self.parse_unary()?;
                let ty = match &e.ty() {
                    Type::Complex(inner) => inner.base.clone(),
                    Type::Imaginary(inner) => inner.base.clone(),
                    t => t.clone(),
                };
                Some(Expr::Imag {
                    e: Box::new(e),
                    span: sp,
                    ty,
                })
            },
            TokKind::KwSizeof => {
                self.advance();
                if self.cur.kind == TokKind::LParen && self.is_peek_type_start() {
                    self.advance();
                    // 🔴 `D861`：类型操作数的落点 = 那一枚类型的**第一枚 token**（实测
                    // `int v = sizeof (struct Q);` ⇒ `1:17`、`int arr[sizeof (struct Q)];` ⇒ `1:17`、
                    // `sizeof (Q)`（typedef）⇒ `1:59` ⇒ 点在名字自己，不点在 `sizeof`）。
                    // 写成 typedef 名时 gcc 点**那一名** ⇒ 解析之前先把名字收下。
                    let d861_sp = self.cur.span.clone();
                    let d861_written = match self.cur.kind {
                        TokKind::Ident if self.typedefs.contains_key(self.cur.text.as_str()) => {
                            Some(self.cur.text)
                        },
                        _ => None,
                    };
                    // 🔴 `D861`：`[]` 与 `[0]` 只在**写下**那一面分得开 ⇒ 本枚操作数自己清一次、
                    // 只读它自己解析出来的那一枚旗（不许继承上一枚声明的旗）。
                    let d861_saved_unsized =
                        std::mem::replace(&mut self.array_suffix_written_unsized, false);
                    let mut ty = self.parse_type_operand_isolated()?;
                    let d861_unsized_written = std::mem::replace(
                        &mut self.array_suffix_written_unsized,
                        d861_saved_unsized,
                    );
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    // sizeof (type){...}: C99 复合字面量作为 sizeof 操作数
                    // sizeof (struct s){1, 2} 等价于 sizeof ((struct s){1, 2})
                    if self.cur.kind == TokKind::LBrace {
                        self.advance(); // 跳过 {
                        let mut inits = Vec::new();
                        while self.cur.kind != TokKind::RBrace {
                            let item = if self.cur.kind == TokKind::Dot
                                || self.cur.kind == TokKind::LBracket
                            {
                                let designator = self.parse_designator()?;
                                if !self.expect(TokKind::Assign, "'='") {
                                    return None;
                                }
                                let value = self.parse_expr_bp(2)?;
                                InitItem::Designated {
                                    designator: Box::new(designator),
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
                        let compound = Expr::CompoundLit {
                            ty,
                            inits,
                            span: sp.clone(),
                        };
                        Some(Expr::SizeofExpr {
                            e: Box::new(compound),
                            span: sp,
                        })
                    } else {
                        // 🔴 `D861`：复合字面量那一臂**不问**（gcc 在那里交的是另一族句子，
                        // 实测 S26 `sizeof (struct Q){1}` ⇒ `invalid use of undefined type` +
                        // `excess elements` ⇒ 归 🔴 `D868`，不在本座）。
                        let d861_unsized = d861_unsized_written
                            || d861_written
                                .as_ref()
                                .is_some_and(|w| self.d861_written_unsized.contains(w.as_str()));
                        self.d861_ask_type_operand(
                            "sizeof",
                            &ty,
                            &d861_sp,
                            d861_written.as_deref(),
                            d861_unsized,
                        );
                        Some(Expr::SizeofTy { ty, span: sp })
                    }
                } else {
                    // 🔴 `D861`：表达式臂照问，落点是操作数的**第一枚 token**（实测
                    // `sizeof *p` ⇒ `1:41` 指 `*`、`sizeof (*p)` ⇒ `1:51` 指 `(`、
                    // `sizeof p[0]` ⇒ `1:51` 指 `p`、`sizeof q` ⇒ `1:47` 指 `q`）；
                    // 点名按**类型**拼，不按对象名（实测 S9 `sizeof arr` ⇒ `int[]`）。
                    let d861_sp = self.cur.span.clone();
                    // 🔴 `D1018`：`sizeof` 的操作数不吃值 ⇒ `void *` 那一问闭嘴（实测 `N5`/`N32` 零句）。
                    let d1018_saved = std::mem::replace(&mut self.d1018_complain, false);
                    let e = self.parse_unary()?;
                    self.d1018_complain = d1018_saved;
                    let d861_unsized = match &e {
                        Expr::Ident { name, .. } => {
                            self.d861_written_unsized.contains(name.name.as_str())
                        },
                        _ => false,
                    };
                    if let Some(nm) = self.d861_incomplete_size_name(&e.ty(), None, d861_unsized) {
                        self.d861_ask_size("sizeof", &nm, &d861_sp);
                    }
                    Some(Expr::SizeofExpr {
                        e: Box::new(e),
                        span: sp,
                    })
                }
            },
            // _Alignof(type) 或 _Alignof(expr)；GNU 拼写 __alignof__ 可省括号
            TokKind::KwAlignof => {
                let d870_kw = self.cur.text;
                // GNU 扩展: `__alignof__ expr`（不带括号）在汇编常量和
                // BUILD_BUG_ON 里很常见，例如 vhost.c:2070
                //   BUILD_BUG_ON(__alignof__ *vq->avail > VRING_AVAIL_ALIGN_SIZE);
                // 标准拼写 `_Alignof` 仍要求括号。
                let gnu_alignof = self.cur.text == "__alignof__" || self.cur.text == "__alignof";
                self.advance();
                if self.cur.kind == TokKind::LParen {
                    self.advance();
                    if self.is_type_start() {
                        // 🔴 `D861`：`_Alignof` 只有**写在括号里的那一枚类型**要问（实测
                        // `_Alignof (struct Q)`／`alignof (struct Q)`／`__alignof__ (struct Q)`
                        // 三拼同句 `invalid application of ‘__alignof__’ …`，而
                        // `_Alignof (q)`（`q` 是不完整对象）gcc **收**、`rc=0` 落产物 ⇒
                        // 表达式臂不问：对齐不吃完整性）。
                        let d861_sp = self.cur.span.clone();
                        let d861_written = match self.cur.kind {
                            TokKind::Ident
                                if self.typedefs.contains_key(self.cur.text.as_str()) =>
                            {
                                Some(self.cur.text)
                            },
                            _ => None,
                        };
                        let d861_saved_unsized =
                            std::mem::replace(&mut self.array_suffix_written_unsized, false);
                        let ty = self.parse_type_operand_isolated()?;
                        let d861_unsized_written = std::mem::replace(
                            &mut self.array_suffix_written_unsized,
                            d861_saved_unsized,
                        );
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        let d861_unsized = d861_unsized_written
                            || d861_written
                                .as_ref()
                                .is_some_and(|w| self.d861_written_unsized.contains(w.as_str()));
                        self.d861_ask_type_operand(
                            "__alignof__",
                            &ty,
                            &d861_sp,
                            d861_written.as_deref(),
                            d861_unsized,
                        );
                        Some(Expr::AlignofTy { ty, span: sp })
                    } else {
                        // 🔴 `D1018`：同 `sizeof` —— 操作数不吃值（实测 `N33` `_Alignof (vp[i])` 零句）。
                        let d1018_saved = std::mem::replace(&mut self.d1018_complain, false);
                        let e = self.parse_expr()?;
                        self.d1018_complain = d1018_saved;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // __alignof__(func) where func has aligned(N) attribute:
                        // fold to the attribute value directly.  const_eval only
                        // looks at Type::align(), which has no link to the
                        // per-function func_alignments table.
                        // `D785`: 对象走的是同一条路 —— `var_alignments` 是同一座子的第二张表，
                        // 因为 `VarDecl.alignment` 与 `Type::align()` 之间同样没有通路。
                        Some(self.d870_fold_alignof_operand(e, sp))
                    }
                } else if gnu_alignof {
                    let e = self.parse_unary()?;
                    Some(Expr::AlignofExpr {
                        e: Box::new(e),
                        span: sp,
                    })
                } else {
                    // 🔴 `D870`：**不带括号**的那一支。实测宿主 gcc 15.3.0（`.work_tmp/st_d870/forms.tsv`
                    // 两档同读）：`__alignof__ q`／`alignof x`／`_Alignof x` 三种拼法**都收**（`V1`/`V2`/`V5`/`W1`
                    // 全 `rc=0` 落产物）⇒ 分界不在拼法、也不在 `_Alignof` 要括号（台账原来那样写是量的那一枚
                    // 形没带表达式），而在**括号之后是不是类型**：`_Alignof(int)` 走上面那一臂，
                    // `_Alignof x` 走这一臂。操作数是**一元表达式**（`V12` `__alignof__ x + 1` 折成
                    // `(__alignof__ x) + 1`，实测 gcc `rc=0`），`V17` 吃字面量也收。
                    // 那一枚 `(` 之后先是类型形状、其实是表达式（`(int){0}`／`((struct S*)0)->a`）的歧义
                    // 不在本臂：实测三形（`V10`/`W4`/`W10`）gcc 收、本站拒 ⇒ 新格按实测另登。
                    // 拼法只有一处例外（现量）：裸写的 `alignof` 是 **C23 才有的关键字**——`-std=gnu89`/
                    // `gnu99`/`gnu11`/`gnu17` 四档 gcc 都交 `‘alignof’ undeclared`、`rc=1` 不落产物，只有
                    // `-std=gnu23` 收（`alignof x` ⇒ `rc=0` 落产物）；`__alignof__`／`_Alignof` 两拼**每一档**都收
                    // （`V1`/`V2`/`W1` 两档同读）。⇒ 这一臂按 `is_c23` 让 `alignof` 那一拼回旧路。
                    if d870_kw == "alignof" && !self.opts.is_c23 {
                        self.err_here(
                            "E0001",
                            "expected '(' after _Alignof",
                            Some("_Alignof requires parentheses: _Alignof(type)"),
                        );
                        return None;
                    }
                    let d1018_saved = std::mem::replace(&mut self.d1018_complain, false);
                    let e = self.parse_unary()?;
                    self.d1018_complain = d1018_saved;
                    Some(self.d870_fold_alignof_operand(e, sp))
                }
            },
            // __extension__: 跳过, 继续解析下一个一元表达式
            TokKind::Ident if self.cur.text == "__extension__" => {
                self.advance();
                self.parse_unary()
            },
            // _Generic(controlling_expr, type: expr, ..., default: expr): C11 泛型选择
            TokKind::Ident if self.cur.text == "_Generic" => {
                self.advance();
                if !self.expect(TokKind::LParen, "'('") {
                    return None;
                }
                // 🔴 `D877`：实测 gcc 在这一位按「**类型或表达式**」解析 —— 一枚 typedef 名、一枚
                // 关键字类型、一枚 tag 都是合法的控制（`forms.tsv` `A1`/`A11`/`A12`、`forms2.tsv`
                // `B10`-`B13`/`B19` 全 `rc=0` 落产物），而**类型读完必须紧跟 `,`**，否则
                // `expected ‘,’ before <token>` 硬错、落点在**类型尾端紧挨着的那一格**（隔着几枚空格就往左
                // 退几格：`A2`/`A9`/`A17`/`B6`/`B18`/`B22`/`B25` 与 `forms3.tsv` `C1`-`C4`/`C6`/`C7` 逐枚实测）。
                // 控制位走**表达式**时 typedef 名照样是错（`A14` `sizeof T`、`A15` `-T` 实测都
                // `expected expression before ‘T’`）⇒ 🟢 `D862` 那一枚「控制位里 typedef 名合法」的旗整枚撤掉，
                // 界改由这一处的分流来定（不留向后兼容的旗）。
                let mut d877_ctrl_name: Option<String> = None;
                let d877_ctrl_ty = if self.d877_control_is_type_slot() {
                    let ty = self.parse_type()?;
                    if self.cur.kind == TokKind::LParen && self.d877_parens_are_declarator() {
                        // 类型尾上的 `(` 是抽象声明符的一环（实测 `T()`／`T(void)`／`T(int)` 三形 gcc 都收）
                        self.d877_skip_to_paren_close(0);
                    }
                    if self.cur.kind != TokKind::Comma {
                        self.d877_ask_comma_after_type();
                        // 一句就停：把 `_Generic(...)` 的尾巴吃掉（实测 gcc 在这一句之后不再补句；
                        // 本站的 `return None` 会让外层各落一句 ⇒ 守不住「一句一抄本」那一半）。
                        self.d877_skip_to_paren_close(1);
                        return Some(Expr::Int {
                            v: 0,
                            span: sp,
                            ty: Type::Int,
                        });
                    }
                    ty
                } else {
                    // 不能用 parse_expr()（会把逗号消费成逗号运算符）：bp=2 跳过逗号运算符，
                    // 把那枚逗号留给 association list。
                    let e = self.parse_expr_bp(2)?;
                    if let Expr::Ident { name, .. } = &e {
                        d877_ctrl_name = Some(name.name.to_string());
                    }
                    e.ty()
                };
                if !self.expect(TokKind::Comma, "','") {
                    return None;
                }
                // C11 6.5.1.1p2: 控制表达式经历 lvalue conversions (数组→指针、
                // 函数→指针) 后才与 association 类型比较。
                let ctrl_ty = match d877_ctrl_ty {
                    Type::Array(elem, _) => {
                        // 数组左值的元素限定符：dcc 把数组声明的 const/volatile
                        // 记在 VarDecl.quals（var_quals 表）上，Array 的元素
                        // TypeNode 本身不带。C11 6.3.2.1p3 的退化结果是指向
                        // **带限定符**元素的指针，所以比较前要把变量上的
                        // const/volatile 并进元素类型；否则
                        // `static const struct packed_field_u8 f[]` 配
                        // `const struct packed_field_u8 *` 会报
                        // no matching generic selection
                        // （drivers/net/ethernet/intel/*/ice_common.c 的
                        // pack_fields；gcc 选 const 分支）。
                        let mut elem = elem.clone();
                        if let Some(name) = d877_ctrl_name.as_ref() {
                            // 先查当前函数内可见的（局部能正确遮蔽全局），
                            // 再回退到文件作用域副本。
                            let q = self
                                .var_qual_of(name)
                                .or_else(|| self.global_var_quals.get(name).copied());
                            if let Some(q) = q {
                                elem.quals |= q;
                            }
                        }
                        Type::Ptr(elem)
                    },
                    Type::Func(ret, params) => {
                        Type::Ptr(TyBox::new(Type::Func(ret, params).into()))
                    },
                    t => t,
                };
                let debug_generic = std::env::var("DCC_DEBUG_GENERIC").is_ok();
                if debug_generic {
                    eprintln!("DEBUG-GENERIC ctrl_ty={:?} span={}:{}", ctrl_ty, sp.line, sp.col);
                }
                let mut result: Option<Expr> = None;
                let mut default_result: Option<Expr> = None;
                // 解析 association-list: type-name: expr 或 default: expr
                loop {
                    if self.cur.kind == TokKind::RParen {
                        break;
                    }
                    // default: expr
                    if (self.cur.kind == TokKind::Ident && self.cur.text == "default")
                        || self.cur.kind == TokKind::KwDefault
                    {
                        self.advance();
                        if !self.expect(TokKind::Colon, "':'") {
                            return None;
                        }
                        default_result = Some(self.parse_expr_bp(2)?);
                    } else {
                        // type-name: expr
                        let assoc_ty = self.parse_type()?;
                        if !self.expect(TokKind::Colon, "':'") {
                            return None;
                        }
                        let assoc_expr = self.parse_expr_bp(2)?;
                        // 类型匹配：指针的**元素限定符**必须参与（C11 6.5.2.1 的
                        // compatible type）；`types_compatible` 对指针只比 pointee
                        // 本体、忽略 quals ⇒ `const T *` 与 `T *` 两条 association
                        // 会同时命中第一条，`_Generic(tbl, const T*:g, T*:h)` 选错支。
                        if debug_generic {
                            eprintln!(
                                "DEBUG-GENERIC assoc={:?} compatible={}",
                                assoc_ty,
                                Self::d877_generic_matches(&ctrl_ty, &assoc_ty)
                            );
                        }
                        if result.is_none() && Self::d877_generic_matches(&ctrl_ty, &assoc_ty) {
                            result = Some(assoc_expr);
                        }
                    }
                    if self.cur.kind == TokKind::Comma {
                        self.advance();
                    }
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // 优先使用精确匹配, 否则使用 default
                let chosen = result.or(default_result);
                let sp2 = self.cur.span.clone();
                match chosen {
                    Some(e) => self.parse_postfix_suffix(e, sp2),
                    None => {
                        self.err_here(
                            "E0001",
                            "no matching generic selection",
                            Some("add a 'default' association to _Generic"),
                        );
                        None
                    },
                }
            },
            // nullptr: C23 空指针常量, 等价于 (void*)0
            TokKind::Ident if self.opts.is_c23 && self.cur.text == "nullptr" => {
                self.advance();
                let ptr_ty = Type::Ptr(TyBox::new(Type::Void.into()));
                Some(Expr::Int {
                    v: 0,
                    span: sp,
                    ty: ptr_ty,
                })
            },
            // C23 true/false 关键字常量 (仅 C23 模式;
            // 非 C23 模式由 stdbool.h 宏或枚举提供)
            TokKind::Ident
                if (self.cur.text == "true" || self.cur.text == "false") && self.opts.is_c23 =>
            {
                let v = if self.cur.text == "true" { 1 } else { 0 };
                self.advance();
                Some(Expr::Int {
                    v,
                    span: sp,
                    ty: Type::Bool,
                })
            },
            // 🔴 `D1017`：C 那一侧 `asm` **从来不是表达式** —— GNU 的「带输出操作数的内联汇编」写在
            // **语句位**那一臂（实测 `G9`/`G10`/`G11` 三形宿主与本站同 `rc=0` 落产物 ⇒ 语句位不动）。
            // 表达式位实测十七形（`G1`–`G8`、`G12`–`G20`）宿主逐枚只交**一句**语法错、`rc=1` 不落产物：
            // «expected expression before ‘__asm__’»（`asm` 那一拼照原字拼 ⇒ `G4`/`G20`），落
            // `__asm__` 自己那枚 token。本站旧形把它当普通表达式收下 ⇒ 假收（`rc=0` 落产物）或事后
            // 另交一句语义错（«invalid use of void expression»／«void value not ignored»／«switch
            // quantity not an integer» ⇒ `rc` 对、种类对，文字与落点都不对）。抄本与 🟢 `D862`
            // 同一枚 ⇒ 不立第二户。
            TokKind::Ident
                if self.cur.text == "__asm__"
                    || self.cur.text == "__asm"
                    || self.cur.text == "asm" =>
            {
                let d1017_stmt = self.d1017_asm_stmt;
                self.d1017_asm_stmt = false;
                if d1017_stmt {
                    // 语句位：这枚 asm **就是整条语句** ⇒ GNU asm 语句，宿主收 ⇒ 旧臂原样走。
                    self.advance();
                    let d1017_volatile = self.skip_asm_qualifiers();
                    return self.parse_asm_expr(sp, d1017_volatile);
                }
                let d1017_t = self.cur.text;
                self.advance();
                let d1017_volatile = self.skip_asm_qualifiers();
                self.d1017_say_expected_expr(&d1017_t, &sp);
                // 构造还是要**吃干净**（后面的 `;`／`,`／`)` 得接着解析），但语义那一问不许再答 ⇒
                // 宿主的实测就一句。
                self.d1017_mute = true;
                self.parse_asm_expr(sp.clone(), d1017_volatile);
                self.d1017_mute = false;
                Some(Expr::Int {
                    v: 0,
                    span: sp,
                    ty: Type::Int,
                })
            },
            // 语句表达式: ({...})
            TokKind::LParen if self.peek.kind == TokKind::LBrace => {
                // `D744`：文件作用域里逐枚各一句，且只报最外那一枚 ⇒ 先问，再据此压住内层。
                let d744_refused = self.d744_refuse_braced_group(&sp);
                self.advance(); // (
                self.advance(); // {
                let d744_outer = self.d744_in_refused_braced_group;
                self.d744_in_refused_braced_group = d744_outer || d744_refused;
                // C11 6.2.1 + GNU 的语句表达式：`({...})` 里的声明只活到这一枚组结束（与一枚
                // 嵌套块同一格）。从前这里没压作用域 ⇒ 组里那枚名子泄到外层那一枚块，
                // 🔴 `D896` 的主账跟着误报（实测 `int f(void){ int w = ({ int t = 2; t + 1; });
                // struct T t = { 1 }; }` 本站交 `conflicting types for ‘t’`、宿主 gcc 两句都不交）。
                //
                // 语句表达式自成一个**块作用域** (gcc: "the declarations are scoped
                // to the block")。不 push 的话块内声明落进外层作用域,
                // `rename_shadow_var` 的 `exists_in_outer_scopes` 看不到「外层已有
                // 同名对象」⇒ 不重命名, 两个不同对象共用一个名字。后端 var_map 按名
                // 唯一, 内层类型会顶掉外层: 实测 kernel/fork.c 的 `this_cpu_xchg`
                // 展开里, 外层 `TYPEOF_UNQUAL(...) pscr2_ret__` (指针) 被内层
                // `bool pscr2_ret__` 顶成 1 字节 ⇒ 存取都走 `_Bool` 归一化, 指针值
                // 退化成 0/1 (`alloc_thread_stack_node` 拿 1 当 vm_area 解引用)。
                self.locals.push_scope();
                // 块内局部一律取唯一名 (见 force_unique_locals): 兄弟语句表达式的
                // 同名局部本来互不相干, 后端按名索引 var_map 会把它们并成一格。
                self.force_unique_locals += 1;
                let b = self.parse_block();
                self.d744_in_refused_braced_group = d744_outer;
                self.force_unique_locals -= 1;
                if !self.expect(TokKind::RBrace, "'}'") {
                    self.locals.pop_scope();
                    return None;
                }
                self.locals.pop_scope();
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // 类型取最后一个表达式语句的类型
                let ty = b.items.last().map_or(Type::Void, |item| {
                    if let BlockItem::Stmt(Stmt::Expr { e, .. }) = item {
                        e.ty()
                    } else if let BlockItem::Stmt(Stmt::Return { val: Some(e), .. }) = item {
                        e.ty()
                    } else {
                        Type::Void
                    }
                });
                // 语句表达式后可跟后缀运算符，如 ({ ... })()
                let e = Expr::StmtExpr {
                    block: Box::new(b),
                    span: sp.clone(),
                    ty,
                };
                self.parse_postfix_suffix(e, sp)
            },
            TokKind::LParen if self.is_cast() => {
                self.advance();
                // __extension__ 作表达式前缀 (complex.h: (__extension__ 1.0iF)):
                // 后随非类型 token 时不是 cast, 按括号表达式解析
                if self.cur.kind == TokKind::Ident
                    && self.cur.text == "__extension__"
                    && !self.is_peek_type_start()
                {
                    self.advance();
                    let e = self.parse_expr()?;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    return Some(e);
                }
                // 在 cast 中可能出现位于 type 之前的 __attribute__((...)) 修饰符,
                // 例如 (__attribute__((__vector_size__ (16))) int)x.
                // parse_type_mode 已在类型说明符中处理 __attribute__,
                // 会通过 parse_attributes 安全地消耗并跳过未知属性.
                let mut ty = self.parse_type()?;
                // 解析完类型后, 类型与 * 之间可能出现 __attribute__((...)) 修饰符与
                // 多个 * 指针, 例如内核 percpu 的
                //   (typeof(*(p)) __attribute__((force))
                //    __attribute__((address_space(0))) *)p.
                // 循环处理: 每轮先剥除 attribute 和地址空间限定符 (如 __seg_gs),
                // 然后吃掉一个 *, 直到遇到 ( 或 ).
                loop {
                    while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                        let attrs = self.parse_attributes();
                        // 应用 vector_size: 将基类型包装为 Vector
                        if let Some(vsize) = attrs.vector_size {
                            let elem_size = ty.size().max(1);
                            let count = vsize / elem_size;
                            ty = Type::Vector(TyBox::new(ty.into()), count);
                        }
                    }
                    // 跳过地址空间限定符 (如 __seg_gs), 它们出现在类型和 * 之间
                    self.skip_ptr_qualifiers();
                    if self.cur.kind == TokKind::Star {
                        self.advance();
                        self.skip_ptr_qualifiers();
                        ty = Type::Ptr(TyBox::new(ty.into()));
                        continue;
                    }
                    break;
                }
                // 函数指针强制转换: (type (*)(params))expr
                // 嵌套函数指针 cast: (type (*(*)(inner_params))(outer_params))expr
                // 解析完类型后, 检查是否是 (* 模式
                if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                    self.advance(); // (
                    self.advance(); // *
                    while matches!(
                        self.cur.kind,
                        TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                    ) {
                        self.advance();
                    }
                    // 收集括号内的多级指针: (**), (***) 等
                    // 第一颗 * 已消费, 这里继续收集后续 *
                    let mut ptr_depth: usize = 1;
                    while self.cur.kind == TokKind::Star {
                        self.advance();
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                        ) {
                            self.advance();
                        }
                        ptr_depth += 1;
                    }
                    // 嵌套函数指针 cast: 在 (* 之后又遇到 (*, 即 (*(*)(inner))(outer)
                    if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                        self.advance(); // 内层 (
                        self.advance(); // 内层 *
                                        // 跳过限定符
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                        ) {
                            self.advance();
                        }
                        // 跳过内层名字 (无名 cast 时无名字, 直接 )
                        if self.cur.kind == TokKind::Ident {
                            self.advance();
                        }
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // 内层参数列表: (inner_params)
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
                        // 内层函数类型: Func(ty, inner_params)
                        let inner_func_ty = Type::Func(
                            TyBox::new(ty.into()),
                            inner_params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        // 关闭外层 (* 的 )
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        // 外层参数列表: (outer_params)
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
                        // 最终类型: Ptr(Func(Ptr(inner_func_ty), outer_params))
                        let inner_ptr_ty = Type::Ptr(TyBox::new(inner_func_ty.into()));
                        let outer_func_ty = Type::Func(
                            TyBox::new(inner_ptr_ty.into()),
                            outer_params.iter().map(|p| p.ty.clone().into()).collect(),
                        );
                        let ty = Type::Ptr(TyBox::new(outer_func_ty.into()));
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                        let e = self.parse_unary()?;
                        return Some(Expr::Cast {
                            ty,
                            e: Box::new(e),
                            span: sp,
                        });
                    }
                    // 简单函数指针 cast: (type (*)(params))expr
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let _params = self.parse_params()?;
                        if !self.expect(TokKind::RParen, "')'") {
                            return None;
                        }
                    }
                    // 按 ptr_depth 包裹指针: (**)(params) -> Ptr(Ptr(Func(...)))
                    let mut wrapped: Type = ty;
                    for _ in 0..ptr_depth {
                        wrapped = Type::Ptr(TyBox::new(wrapped.into()));
                    }
                    let ty = wrapped;
                    if !self.expect(TokKind::RParen, "')'") {
                        return None;
                    }
                    let e = self.parse_unary()?;
                    if !matches!(ty, Type::Void) {
                        // 🔴 `D1003`：②族（真源 `c-typeck.cc:252` 的完整类型一问）。
                        self.d1003_ask_use(&e, sp.clone());
                    }
                    return Some(Expr::Cast {
                        ty,
                        e: Box::new(e),
                        span: sp,
                    });
                }
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                // (type){...} 被 is_cast() 拦截, 但实际是复合字面量而非 cast
                if self.cur.kind == TokKind::LBrace {
                    self.advance(); // 跳过 {
                    let mut inits = Vec::new();
                    while self.cur.kind != TokKind::RBrace {
                        let item = if self.cur.kind == TokKind::Dot
                            || self.cur.kind == TokKind::LBracket
                        {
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
                            // GNU 旧式指定初始化器: field: value (等价于 .field = value)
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
                    // Infer array size from initializer count for compound
                    // literals: (int[]){1,2,3} → int[3]
                    if let Type::Array(elem, ArraySize::Const(0)) = &ty {
                        let count = Self::d739_array_len_from_inits(&elem.base, &inits);
                        ty = Type::Array(elem.clone(), ArraySize::Const(count));
                    }
                    let compound = Expr::CompoundLit {
                        ty: ty.clone(),
                        inits,
                        span: sp.clone(),
                    };
                    // 🔴 `D1003`：①族的初值臂在**表达式位**的那一岔（声明位在 d1003_check_decl）。
                    // 实测 `int f(void){ return (int[2]){g(), 1}[0]; }` ⇒ 1:44 = 元素自己。
                    {
                        let mut d1003_hits = Vec::new();
                        Self::d1003_init_voids(&compound, &mut d1003_hits);
                        for d1003_sp in d1003_hits {
                            self.d1003_say_ignored(d1003_sp);
                        }
                    }
                    // 🔴 `D879` 读者（复合字面量那一臂）：字面量自己带着类型 ⇒ 不必等声明符。
                    self.d879_check_designated(&ty, &compound);
                    // 复合字面量后可跟后缀运算符: (int[]){0,1,2}[i]
                    return self.parse_postfix_suffix(compound, sp);
                }
                let e = self.parse_unary()?;
                // 🔴 `D1003`：②族落 cast 自己（实测 `int f(void){ return (int) g(); }` ⇒ 1:35、
                // `int f(void){ return (int) (void) s; }` ⇒ 1:44 = **外层** cast）。
                // 命中那一格宿主的值是 `error_mark_node` ⇒ 严格转换那一问不再问（实测宿主只有这一句）。
                let d1003_void = !matches!(ty, Type::Void) && Self::d1003_void_val(&e).is_some();
                if d1003_void {
                    self.d1003_say_use(sp.clone());
                }
                // 严格类型检查: 整数截断 / 整数↔指针转换
                let src_ty = e.ty();
                if !d1003_void {
                    if let Some(diag) = self.check_strict_conversion(&src_ty, &ty, sp.clone()) {
                        self.diags.push(diag);
                    }
                }
                Some(self.desugar_cast_to_union(ty, e, sp))
            },
            // 函数指针强制转换: 当 is_cast() 未检测到时, 尝试解析 (type (*...))expr
            TokKind::LParen
                if matches!(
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
                        | TokKind::KwInt128
                        | TokKind::KwUInt128
                ) =>
            {
                // 推测性解析: 保存状态, 尝试解析为函数指针cast
                let saved_cur = self.cur.clone();
                let saved_peek = self.peek.clone();
                self.advance(); // (
                if let Some(ty) = self.parse_type() {
                    if self.cur.kind == TokKind::LParen && self.peek.kind == TokKind::Star {
                        self.advance(); // (
                        self.advance(); // *
                        while matches!(
                            self.cur.kind,
                            TokKind::KwConst | TokKind::KwVolatile | TokKind::KwRestrict
                        ) || (self.cur.kind == TokKind::Ident
                            && self.cur.text == "_ms_restrict")
                        {
                            self.advance();
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance(); // )
                            if self.cur.kind == TokKind::LParen {
                                self.advance();
                                let _params = self.parse_params();
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                    if self.cur.kind == TokKind::RParen {
                                        self.advance();
                                        let ty = Type::Ptr(TyBox::new(ty.into()));
                                        let e = self.parse_unary()?;
                                        return Some(Expr::Cast {
                                            ty,
                                            e: Box::new(e),
                                            span: sp,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                // 不是函数指针cast, 恢复并作为普通括号表达式
                self.cur = saved_cur;
                self.peek = saved_peek;
                let e = self.parse_expr()?;
                if !self.expect(TokKind::RParen, "')'") {
                    return None;
                }
                Some(e)
            },
            _ => self.parse_postfix(),
        }
    }

    /// GNU/标准类型说明符起始（用于 is_cast / typeof 等）
    fn is_type_specifier_ident(
        text: &str,
        typedefs: &std::collections::HashMap<String, Type>,
        is_c23: bool,
    ) -> bool {
        typedefs.contains_key(text)
            // C23 关键字 (仅 C23 模式)：🔴 `D943` 把 `bool` 也归进这一组（从前它「始终识别」）。
            || (is_c23
                && matches!(text, "bool" | "constexpr" | "typeof_unqual" | "alignas" | "thread_local"))
            || crate::cpp::va_list_abi_contract::is_va_list_type_name(text)
            || matches!(
                text,
                "typeof" | "__typeof__" | "__typeof" | "__auto_type" | "_Atomic" | "__extension__"
                    | "_BitInt" | "_Noreturn" | "_Thread_local" | "__thread"
                    | "_Float16" | "_Float32" | "_Float32x" | "_Float64" | "_Float64x"
                    | "_Float128" | "_Float128x" | "__float128" | "__bf16"
                    | "_ms_restrict" | "__declspec" | "__pragma" | "_Pragma"
            )
    }

    // 🔴 `D981`：一句一抄本 —— 宿主的句子本身是枚模板（`gcc/c/c-decl.cc` 的
    // `"%<_Float%d%s%> is not supported on this target"`）⇒ 拼写照实输入，不再按拼写各抄一份
    //（🟢 `D979` 的 `d979_float128x_msg` 并到这一格，码 `E1192` 仍只分配一次）。
    fn d981_floatn_unsupported_msg(spelling: &str) -> String {
        format!("‘{spelling}’ is not supported on this target")
    }

    /// 🔴 `D981`：本目标不在位的 `_Float*` 拼写在这一枚 token 自己那里拒掉，只交一句；
    /// 落点仍由 `self.cur.span` 自然对上（🟢 `D979` 量的那些列位照旧成立）。
    /// 产物由 `src/driver.rs` 那道 `has_errors` 闸拦下 ⇒ 不许再交第二句。
    fn d981_refuse_floatn(&mut self) {
        let msg = Self::d981_floatn_unsupported_msg(self.cur.text.as_str());
        self.diags
            .push(Diagnostic::err("E1192", msg, self.cur.span.clone()));
    }

    /// 🔴 `D980`：扩展/内置浮点拼写的**目标支持表**（唯一真源；实测 `.work_tmp/st_d980/t_gnu23.jsonl`
    /// 三枚宿主 × 十六形，两档同读）。不在表里的拼写一律在位 —— 那一问归 🟢 `D978`/🟢 `D979`。
    fn d980_spelling_in_scope(spelling: &str, arch: crate::cli::Arch) -> bool {
        match spelling {
            // 🟢 `D979` + 🔴 `D981`：15.3.0 的 `default_floatn_mode` 在「扩展」那一支里 `n == 128`
            // 根本没有候选（`gcc/tree.cc` 的 `case 128: break;`）⇒ 凡走默认钩子的后端都交不出这枚类型。
            "_Float128x" => false,
            // 🔴 `D981`：arm 那一整行 —— 实测两枚 arm 宿主（soft/hard float 读数逐枚相同）都拒
            // `_Float16`（`arm_floatn_mode` 只在 `arm_fp16_format == IEEE` 时才交 HFmode）、
            // `_Float64x`/`_Float128`（没有可用的 TFmode）。
            "_Float16" | "_Float64x" | "_Float128" => !matches!(arch, crate::cli::Arch::Arm),
            "__float128" => matches!(arch, crate::cli::Arch::X86_64),
            "_Decimal32" | "_Decimal64" | "_Decimal128" => {
                !matches!(arch, crate::cli::Arch::RiscV64 | crate::cli::Arch::Arm)
            },
            _ => true,
        }
    }

    /// 🔴 `D980`：一句一抄本（码 `E1193` 只在下面那一格分配）。
    fn d980_decimal_unsupported_msg() -> &'static str {
        "decimal floating-point not supported for this target"
    }

    /// 🔴 `D980`：本目标没有 DFP 时交宿主那一句，类型照旧建模 ⇒ 只此一句，产物由
    /// `src/driver.rs` 那道 `has_errors` 闸拦下（与 🟢 `D979` 同一走法）。
    fn d980_refuse_decimal_if_out_of_scope(&mut self, spelling: &str) {
        if !Self::d980_spelling_in_scope(spelling, self.opts.arch) {
            self.diags.push(Diagnostic::err(
                "E1193",
                Self::d980_decimal_unsupported_msg().to_string(),
                self.cur.span.clone(),
            ));
        }
    }

    fn is_cast(&self) -> bool {
        if self.cur.kind != TokKind::LParen {
            return false;
        }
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
                | TokKind::KwAtomic
                | TokKind::KwFract
                | TokKind::KwAccum
                | TokKind::KwBool
                | TokKind::KwChar8
                | TokKind::KwChar16
                | TokKind::KwChar32
                | TokKind::KwInt128
                | TokKind::KwUInt128
                | TokKind::KwComplex
                | TokKind::KwImaginary
        ) || (self.peek.kind == TokKind::Ident
            // 局部变量遮蔽 typedef 时不应视为 cast
            // (如 `int macro = ...; (macro ? ... : 0)` 中 macro 是变量非类型)
            && !self.locals.contains_key(&self.peek.text)
            && (Self::is_type_specifier_ident(&self.peek.text, &self.typedefs, self.opts.is_c23)
                || self.peek.text == "__attribute__"
                || self.peek.text == "__vector_size__"))
    }

    fn parse_postfix(&mut self) -> Option<Expr> {
        let sp = self.cur.span.clone();
        let e = self.parse_primary()?;
        self.parse_postfix_suffix(e, sp)
    }
}
