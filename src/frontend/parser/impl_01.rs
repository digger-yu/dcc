impl<'a> Parser<'a> {
    pub fn new(src: &'a [u8], file: &str, opts: ParseOptions) -> Self {
        let mut lex = Lexer::new(src, file);
        let cur = lex.next_tok();
        let peek = lex.next_tok();
        let src_line_starts = {
            let mut v = vec![0u32];
            for (i, b) in src.iter().enumerate() {
                if *b == b'\n' {
                    v.push((i + 1) as u32);
                }
            }
            v
        };
        let p = Self {
            src_line_starts,
            lex,
            cur,
            peek,
            diags: vec![],
            finished: false,
            typedefs: HashMap::new(),
            struct_defs: HashMap::new(),
            enum_defs: HashMap::new(),
            enum_consts: HashMap::new(),
            locals: ScopeChain::new(),
            var_quals: HashMap::new(),
            d999_param_quals: HashMap::new(),
            d863_ret: None,
            global_var_quals: HashMap::new(),
            const_locals: HashMap::new(),
            globals: HashMap::new(),
            func_alignments: HashMap::new(),
            var_alignments: HashMap::new(),
            typedef_alignments: HashMap::new(),
            func_decl_attrs: HashMap::new(),
            declarator_attrs: ParsedAttrs::default(),
            nodiscard_fns: HashSet::new(),
            in_function: false,
            d828_func_reported: HashSet::new(),
            d828_poisoned: HashSet::new(),
            d828_note_spent: false,
            d828_proto_params: HashSet::new(),
            d864_note_spent: false,
            d895_kind: HashMap::new(),
            d896_main: HashMap::new(),
            d896_unspec_proto: HashSet::new(),
            d1012_decls: HashMap::new(),
            unspec_func_typedefs: HashSet::new(),
            d1024_params: HashMap::new(),
            d896_params_unspecified: false,
            d911_labels: Vec::new(),
            d911_block_labels: Vec::new(),
            d911_block_label_first: HashMap::new(),
            d911_block_label_defs: HashSet::new(),
            d911_block_label_next: 0,
            d899_main_quals: HashMap::new(),
            d919_ret_quals: HashMap::new(),
            d919_written_ret_quals: HashMap::new(),
            d984_typedef_quals: HashMap::new(),
            d902_tag_defs: HashMap::new(),
            d922_redefined_tags: HashSet::new(),
            d929_tag_kind: HashMap::new(),
            d921_enum_defs: HashMap::new(),
            d921_enum_consts: HashMap::new(),
            d921_body_seq: 0,
            d901_main_static: HashMap::new(),
            d899_typeof_quals: crate::ast::QualifierFlags::NONE,
            d861_written_unsized: HashSet::new(),
            d905_written_zero: HashSet::new(),
            d744_in_refused_braced_group: false,
            d827_defined: HashSet::new(),
            d845_func_declarator_head: false,
            current_function: None,
            last_variadic: false,
            decl_storage: StorageClass::default(),
            d958_typedef_written: false,
            decl_attrs: ParsedAttrs::default(),
            std_attr_tail: ParsedAttrs::default(),
            d777_noreturn_spec_written: false,
            decl_auto_type: false,
            d688_auto_written: false,
            allow_named_type: false,
            spec_quals: QualifierFlags::NONE,
            spec_restrict_span: None,
            spec_storage_run: SpecStorageRun::default(),
            array_suffix_written_unsized: false,
            d1018_complain: true,
            d1017_mute: false,
            d1017_asm_stmt: false,
            d1034_transparent_unions: std::collections::HashSet::new(),
            d1027_decl_unproto: HashMap::new(),
            d1027_new_unproto: Vec::new(),
            d1027_last_unproto: false,
            d1007_group_paren: false,
            d869_dim_written: Vec::new(),
            d869_spec_written_unsized: false,
            d869_pending: None,
            d1009_parm_scope: 0,
            d1009_had_star_dim: false,
            d1009_decl_start: Span::point("", 0, 0),
            atomic_spec_written: false,
            field_fn_declarator: None,
            field_name_span: None,
            member_names_slot: None,
            d692_storage_pending: vec![],
            d712_storage_pending: vec![],
            d719_register_pending: vec![],
            d817_nested_pending: vec![],
            d817_block_depth: 0,
            d718_deduced: None,
            specifier_run_sp: None,
            decl_quals: QualifierFlags::NONE,
            spec_addr_space: AddrSpace::None,
            opts,
            shadow_counter: 0,
            force_unique_locals: 0,
            parse_depth: 0,
            paren_decl_ty: None,
            in_switch_depth: 0,
            in_loop_depth: 0,
            d1005_decl_err_mark: 0,
            block_ended_with_case: false,
            pending_close_brace: 0,
            duff_shadow_stack: Vec::new(),
            d885_element_asked: Vec::new(),
            d879_asked: Vec::new(),
            d867_fam: None,
            d867_true_fam_fields: HashSet::new(),

            duff_close_fixups: Vec::new(),
            hoisted_externs: Vec::new(),
            hoisted_extern_names: std::collections::HashSet::new(),
            token_count: 2, // cur + peek are pre-fetched
        };
        // 🔴 `D958`：这一族名字**不是**编译器内置的类型名 —— 宿主十档现量逐枚 `rc=1` 不落产物
        // （`nullptr_t`/`size_t`/… 都要靠 `<stddef.h>` 带进来）。白送它们 = 假收非法程序。
        // `__SIZE_TYPE__` 那一族才是编译器内置的（另一张表），不许跟着摘；头文件那一侧由预处理真读系统头。
        p
    }
    fn advance(&mut self) {
        self.cur = std::mem::replace(&mut self.peek, self.lex.next_tok());
        self.token_count += 1;
    }

    /// 增加递归深度并检查限制
    // `Diagnostic` 在整条 parser 错误链上复用, 不为单个深度查询装箱。
    #[allow(clippy::result_large_err)]
    fn enter_recursion(&mut self) -> Result<(), Diagnostic> {
        self.parse_depth += 1;
        // 64MB 栈线程足以处理深层嵌套 (如 limits-declparen.c 的 10000 层括号)
        if self.parse_depth > 16384 {
            return Err(Diagnostic::err(
                "E0001",
                "maximum recursion depth exceeded (expression too nested)",
                self.cur.span.clone(),
            ));
        }
        Ok(())
    }

    /// 减少递归深度
    fn leave_recursion(&mut self) {
        self.parse_depth = self.parse_depth.saturating_sub(1);
    }

    /// 解包指针/数组外层后比较 struct/union/enum 标签是否兼容
    /// 同标签且任一方不完整 (或字段完全相同) 即视为兼容类型
    fn tag_compatible(a: &Type, b: &Type) -> bool {
        fn unwrap(t: &Type) -> &Type {
            match t {
                Type::Ptr(inner) => unwrap(&inner.base),
                Type::Array(inner, _) => unwrap(&inner.base),
                other => other,
            }
        }
        match (unwrap(a), unwrap(b)) {
            (Type::Struct(an, af, _, false, _), Type::Struct(bn, bf, _, false, _)) => {
                an == bn && (af.is_empty() || bf.is_empty() || af == bf)
            },
            (Type::Union(an, af, _, false, _), Type::Union(bn, bf, _, false, _)) => {
                an == bn && (af.is_empty() || bf.is_empty() || af == bf)
            },
            // enum 同标签兼容: 前向声明 (空 values) 与完整定义视为同一类型
            (Type::Enum(an, av, _), Type::Enum(bn, bv, _)) => {
                an == bn && (av.is_empty() || bv.is_empty() || av == bv)
            },
            _ => false,
        }
    }

    /// 给定源行号, 查找 #pragma pack 历史中的当前 packing 对齐
    /// pack_history 按行号升序, 找到最后一个 l <= line 的条目即生效值
    pub fn pack_at_line(&self, line: u32) -> Option<usize> {
        let mut current: Option<usize> = None;
        for &(l, pack) in &self.opts.pack_history {
            if l <= line {
                current = pack;
            } else {
                break;
            }
        }
        current
    }

    /// 当前行处是否标记为弱符号 (#pragma weak name)
    pub fn is_weak_symbol(&self, name: &str) -> bool {
        self.opts.weak_symbols.contains(name)
    }

    /// 保存解析器/词法位置，供试探性解析后回退
    fn bookmark(&self) -> (usize, u32, u32, Tok, Tok) {
        (self.lex.pos, self.lex.line, self.lex.col, self.cur.clone(), self.peek.clone())
    }
    fn restore(&mut self, (pos, line, col, cur, peek): (usize, u32, u32, Tok, Tok)) {
        self.lex.pos = pos;
        self.lex.line = line;
        self.lex.col = col;
        self.cur = cur;
        self.peek = peek;
    }

    /// 🔴 `D958` 的措辞处（一句一抄本：`E1187` 配 typedef／`E1188` 多声明符／`E1189` 要初值／`E1190` 配 extern）。
    fn d958_typedef_msg() -> String {
        "\u{2018}constexpr\u{2019} used with \u{2018}typedef\u{2019}".to_string()
    }

    fn d958_extern_msg() -> String {
        "\u{2018}constexpr\u{2019} used with \u{2018}extern\u{2019}".to_string()
    }

    fn d958_single_declarator_msg() -> String {
        "\u{2018}constexpr\u{2019} may only be used with a single declarator".to_string()
    }

    fn d958_need_init_msg() -> String {
        "\u{2018}constexpr\u{2019} requires an initialized data declaration".to_string()
    }

    /// 落点：宿主这几句都落在**本条声明说明符串的起点**（文件作用域 `1:1`、块作用域那一条 `1:17`）
    /// ⇒ 与 🟢 `D712` 共用 `specifier_run_sp` 那一份，不许另拍一枚尺。
    fn d958_emit_run_start(&mut self, code: &'static str, msg: String) {
        let sp = self
            .specifier_run_sp
            .clone()
            .unwrap_or_else(|| self.cur.span.clone());
        self.diags.push(Diagnostic::err(code, msg, sp));
    }

    /// `constexpr` 被吃下的**唯一**动作（四圈读者共用：`parse_decl_body` 的串首一圈 + 说明符串三圈）。
    /// 重复那一问落在整串起点（宿主 `AC4 constexpr constexpr int x = 1;` 实测 `1:1`；本站修前一句不问、
    /// `rc=0` 落产物）。记账按**本条串**：`decl_attrs.is_constexpr` 由 🟢 `D679` 那座 `begin_specifier_run`
    /// 逐串重开 ⇒ 反面锚 `AC29 constexpr int x = 1; constexpr int y = 2;`（两条各带一枚）不许当成重复。
    fn d958_take_constexpr(&mut self) {
        if self.decl_attrs.is_constexpr {
            self.d958_emit_run_start("E1186", "duplicate \u{2018}constexpr\u{2019}".to_string());
        }
        self.decl_attrs.is_always_inline = true;
        self.decl_attrs.is_constexpr = true;
        self.spec_quals |= QualifierFlags::CONST;
        self.d958_ask_typedef_pair();
        self.advance();
    }

    /// 🔴 `D958`「`constexpr` 配 `typedef`」那一问的**唯一**发射处（两句式共用一份抄本与一枚 `E1187`）：
    /// typedef 分支入口与 `constexpr` 那一臂两处读者都调它 —— 谁先到谁问，故两序各只交一句
    /// （宿主 `AC8 constexpr typedef int CI;`／`AC27 typedef constexpr int CI;` 实测同一句、同落点 `1:1`）。
    fn d958_ask_typedef_pair(&mut self) {
        if self.decl_attrs.is_constexpr && self.d958_typedef_written {
            self.d958_emit_run_start("E1187", Self::d958_typedef_msg());
        }
    }

    /// 🔴 `D958` 三问共座（配 `typedef` 那一问**不在本臂** —— 实测 `storage.is_typedef` 到不了这一格，
    /// typedef 走另一条圈 ⇒ 不留空臂，那一问随座另找之后再落）。判据全按宿主现量分档：
    /// · `not_first` —— 本条串里再多跟一枚声明符就是另一问（`AC33` 宿主**只**交 `may only be used with a
    ///   single declarator`，不追问「要有初值」⇒ 本问交完就回，两问不许叠）；
    /// · 配 `extern` —— `AC34 constexpr extern int x = 1;`（宿主另带一句 `1:22 ‘x’ initialized and
    ///   declared ‘extern’`，那是「`extern` 带初值」的另一问 ⇒ 本站少那一句，`rc`/产物已同读，差文另登）；
    /// · 要有初值 —— 对象那枚 `init` 为空（`AC7` 标量／`AC28` 数组）或函数那一形（`AC30` 原型／`AC31` 定义，
    ///   宿主四形**同一句**）；`typedef` 那一形没有初值这一说 ⇒ 不问。
    /// 反面锚逐枚带初值（`AC1`/`AC2`/`AC3`/`AC5`/`AC6`/`AC29`/`AC35`）⇒ 一枚都不许跟着问。
    fn d958_ask_decls(
        &mut self,
        is_constexpr: bool,
        storage: StorageClass,
        ds: &[Decl],
        not_first: bool,
    ) {
        if !is_constexpr {
            return;
        }
        if storage.is_extern {
            self.d958_emit_run_start("E1190", Self::d958_extern_msg());
            return;
        }
        if not_first {
            self.d958_emit_run_start("E1188", Self::d958_single_declarator_msg());
            return;
        }
        let need_init = ds.iter().any(|d| match d {
            Decl::Var(v) => v.init.is_none(),
            Decl::Func(_) => true,
            _ => false,
        });
        if need_init {
            self.d958_emit_run_start("E1189", Self::d958_need_init_msg());
        }
    }

    fn err_here(&mut self, code: &'static str, msg: impl Into<String>, hint: Option<&str>) {
        let mut d = Diagnostic::err(code, msg, self.cur.span.clone());
        if let Some(h) = hint {
            d.hint = Some(h.into());
        }
        self.diags.push(d);
    }
    /// 整数字面量文本 → 值; **解析失败就登记诊断** (D61)。
    ///
    /// 旧形状是 free fn 里的 `parse_integer_literal_text(..).unwrap_or(0)`: 任何数字
    /// 分类 / 词法错误都从「报错」退化成「给你一个 0 且不吭声」, 于是缺陷被伪装成
    /// 一次成功编译 (D59 的 `0x004e` / `0x1e + 3` 都经此放大)。真源返回 `Option` 就是
    /// 为了让调用点**用掉**它。值仍回 0 以免在同一个 token 上报错刷屏, 但错误已登记
    /// → 退出码非 0, 不再存在「静默」。
    fn int_lit_here(&mut self) -> i128 {
        // 先克隆再调用: 调用点常在 `match self.cur.kind` 等分支里持有 &self,
        // 把 &self.cur.text 直接传进来会撞上 E0502。文本长度就是个位数字节。
        let text = self.cur.text;
        match parse_int_lit_opt(&text) {
            Some(v) => v,
            None => {
                self.err_here(
                    "E0001",
                    format!("malformed integer literal `{text}`"),
                    Some("数字文本在词法/分类与 const_text 真源之间不一致, 属编译器缺陷"),
                );
                0
            },
        }
    }
    /// 浮点字面量文本解析失败的**可见诊断** (D61), 返回给调用点当占位值用。
    ///
    /// 旧形状是四处 `unwrap_or(0.0)`: 任何浮点分类/解码错误都从「报错」退化成
    /// 「给你一个 0 且不吭声」。这里登记错误后仍给 0 作为已诊断过的占位值, 不刷屏。
    fn malformed_float_lit(&mut self, text: &str) -> Option<Expr> {
        self.err_here(
            "E0001",
            format!("malformed floating literal `{text}`"),
            Some("浮点解码应走 const_text 真源 (十进制/十六进制), 解不出属编译器缺陷"),
        );
        None
    }
    fn warn_here(&mut self, code: &'static str, msg: impl Into<String>, hint: Option<&str>) {
        let mut d = Diagnostic::warn(code, msg, self.cur.span.clone());
        if let Some(h) = hint {
            d.hint = Some(h.into());
        }
        self.diags.push(d);
    }
    /// C23 [[nodiscard]] 检查: 如果表达式是对 nodiscard 函数的调用,
    /// 且返回值被丢弃 (作为语句表达式), 发射警告.
    fn check_nodiscard_call(&mut self, e: &Expr) {
        if let Expr::Call { callee, span, .. } = e {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                if self.nodiscard_fns.contains(name.name.as_str()) {
                    self.diags.push(Diagnostic::warn(
                        "W0401",
                        format!(
                            "ignoring return value of '{}' declared with [[nodiscard]]",
                            name.name
                        ),
                        span.clone(),
                    ));
                }
            }
        }
    }
    /// 严格类型转换检查: 返回 Some(diag) 当出现以下情况:
    ///   1. 整型截断 (例如 (char)0x100, 由 warn_int_truncation 控制)
    ///   2. 整数 ↔ 指针隐式转换 (由 warn_int_conversion 控制)
    ///
    /// 仅在显式 (type)expr 强制转换路径触发; 隐式 cast 走 IR。
    fn check_strict_conversion(
        &self,
        from: &Type,
        to: &Type,
        sp: crate::diagnostics::Span,
    ) -> Option<Diagnostic> {
        use crate::ast::Type::*;
        let from_int_bits = match from {
            Bool | Char | SChar | UChar => Some(8),
            Short | UShort => Some(16),
            Int | UInt | Enum(_, _, _) => Some(32),
            Long | ULong => Some(64),
            LongLong | ULongLong => Some(64),
            Int128 | UInt128 => Some(128),
            _ => None,
        };
        let to_int_bits = match to {
            Bool | Char | SChar | UChar => Some(8),
            Short | UShort => Some(16),
            Int | UInt | Enum(_, _, _) => Some(32),
            Long | ULong => Some(64),
            LongLong | ULongLong => Some(64),
            Int128 | UInt128 => Some(128),
            _ => None,
        };
        // 整数截断: 仅当 const_eval 已可算 + 超出范围
        if let (Some(from_b), Some(to_b)) = (from_int_bits, to_int_bits) {
            if to_b < from_b && self.opts.warn_int_truncation {
                // 看是否紧跟字面量
                return Some(Diagnostic::warn(
                    "W0301",
                    format!(
                        "integer conversion from {} to {} bits may lose information",
                        from_b, to_b
                    ),
                    sp,
                ));
            }
        }
        // 整数 ↔ 指针转换
        let from_is_ptr = matches!(from, Ptr(_) | Func(_, _));
        let to_is_ptr = matches!(to, Ptr(_) | Func(_, _));
        if from_is_ptr != to_is_ptr && self.opts.warn_int_conversion {
            let dir = if from_is_ptr {
                "pointer to integer"
            } else {
                "integer to pointer"
            };
            return Some(Diagnostic::warn(
                "W0302",
                format!("implicit conversion from {} (use an explicit cast if intended)", dir),
                sp,
            ));
        }
        None
    }
    /// 解析类型到最新的 struct/union 定义。
    /// 用于 typedef 引用前向声明的 struct 时，获取已完成字段的版本。
    ///
    /// 只在**有 tag 名**时回查：匿名 struct/union 的 name 是空串，而 `struct
    /// { ... }` 定义会把这个空串当键写进 `struct_defs`。若空名也回查，
    /// `typedef struct {} netdevice_tracker;` 这种空类型就会在后续出现别的
    /// 匿名结构体后突然“长出”那一个的字段 —— 同一头文件在不同 TU 里 sizeof
    /// 各不相同（实测 0/2/4/24 都有），把 `struct inet6_dev` 之类跨 TU 的布局
    /// 撕成互不兼容的两套（内核里 idev->refcnt 一边 0x268 一边 0x280）。
    fn resolve_type_latest(&self, ty: &Type) -> Type {
        match ty {
            Type::Struct(name, fields, _, _, may_alias)
                if fields.is_empty() && !name.is_empty() =>
            {
                if let Some((f, _, a, reverse_sso, defined_may_alias)) =
                    self.struct_defs.get(name.as_str())
                {
                    // 🔴 「这一枚 tag 已经被**定义**过」的判据是 **align 被登记过**，不是字段非空：
                    // 前向占位写的是 (空字段, align 0)，而 GNU 空定义 `struct E { };` 折出来是
                    // (空字段, align ≥ 1) —— 两者只差这一枚 align（与 `D685` 的
                    // `incomplete_tag_type` 同一判据）。旧写法只认 `!f.is_empty()` ⇒
                    // `typedef struct E E; struct E { };` 之后别名永远停在占位上，
                    // `E x;` 交 E0045「storage size of 'x' isn't known」（`pr29201.c` 这一形；
                    // 同一 TU 里直接写 `struct E x;` 却能过，因为说明符那一臂会回查 `struct_defs`）。
                    if !f.is_empty() || *a != 0 {
                        return Type::Struct(
                            *name,
                            Arc::clone(f),
                            *a,
                            *reverse_sso,
                            *may_alias || *defined_may_alias,
                        );
                    }
                }
                ty.clone()
            },
            Type::Union(name, fields, _, _, may_alias) if fields.is_empty() && !name.is_empty() => {
                if let Some((f, _, a, reverse_sso, defined_may_alias)) =
                    self.struct_defs.get(name.as_str())
                {
                    // 同 `Struct` 那一臂：`typedef union U U; union U { };` 只在 align 上分得开。
                    if !f.is_empty() || *a != 0 {
                        return Type::Union(
                            *name,
                            Arc::clone(f),
                            *a,
                            *reverse_sso,
                            *may_alias || *defined_may_alias,
                        );
                    }
                }
                ty.clone()
            },
            _ => ty.clone(),
        }
    }
    /// `resolve_type_latest` 的递归版: 下钻**包装层** (Ptr / Array / Vector /
    /// Atomic / Complex / Imaginary / Func 的返回与参数), 把每一层里字段为空的
    /// 前向声明 struct/union 换成 `struct_defs` 里的最新定义。
    ///
    /// 成员的 `Field.ty` 在**声明该成员时**就冻结了: `struct VdbeFrame { Mem
    /// *aMem; }` 早于 `struct sqlite3_value {...}`, 于是该字段永远是
    /// `Ptr(Struct(空字段))`。顶层版只认裸 struct/union, 指不到 `Ptr` 里面
    /// 那一层, 于是 `pFrame->aMem[i]` 的元素步长取到 0 —— 下标不乘元素大小
    /// (SQLite 触发器 NEW./OLD. 读错内存单元的根因)。包装层之外的 struct
    /// 本体不必下钻: 它的字段各自再经本函数解析。
    fn resolve_type_latest_deep(&self, ty: &Type) -> Type {
        let deep_q = |q: &QualType| QualType {
            base: Self::resolve_type_latest_deep(self, &q.base),
            quals: q.quals,
            addr_space: q.addr_space,
        };
        match ty {
            Type::Ptr(q) => Type::Ptr(TyBox::new(deep_q(q))),
            Type::Array(q, n) => Type::Array(TyBox::new(deep_q(q)), n.clone()),
            Type::Vector(q, n) => Type::Vector(TyBox::new(deep_q(q)), *n),
            Type::Atomic(q) => Type::Atomic(TyBox::new(deep_q(q))),
            Type::Complex(q) => Type::Complex(TyBox::new(deep_q(q))),
            Type::Imaginary(q) => Type::Imaginary(TyBox::new(deep_q(q))),
            Type::Func(ret, params) => {
                Type::Func(TyBox::new(deep_q(ret)), params.iter().map(deep_q).collect())
            },
            other => self.resolve_type_latest(other),
        }
    }
    /// 登记 typedef；GCC 允许**兼容类型**的重复 typedef（同作用域必须是同一类型），
    /// 不同作用域的重名按遮蔽收（宿主头文件常见）。
    /// 🔴 `D1034` 写手第三臂：`transparent_union` 贴在 **typedef 声明**上时，宿主把属性记在
    /// **那一枚类型实例**上、不是 tag 类型上（实测 `T5` 收下、`T11`/`T12` 同一 TU 里 `union U`
    /// 自己照旧硬错；`T14` 的 `typedef uu uu2;` 那一层随实例一起走；`T20` 里贴在**无体**的 tag
    /// 重声明上宿主**不作数**）。本站给 typedef 换一枚新的字段表 `Arc` 记进名册，
    /// tag 自己的 `Arc` 不动。
    fn d1034_mark_typedef(&mut self, ty: Type) -> Type {
        if !self.decl_attrs.transparent_union {
            return ty;
        }
        match ty {
            Type::Union(nm, fields, align, reverse_sso, may_alias) => {
                let fresh = Arc::new((*fields).clone());
                self.d1034_transparent_unions
                    .insert(Arc::as_ptr(&fresh) as usize);
                Type::Union(nm, fresh, align, reverse_sso, may_alias)
            },
            other => other,
        }
    }

    /// 🔴 `D1027` 写手：把「这一枚函数声明/定义的逐枚形参 `()` 旗」记进名册。
    /// 与 `d1024_params`（伴句落点账）同一位写 —— 名子键不随类型克隆漂移。
    fn d1027_note_decl(&mut self, name: &str, params: &[crate::ast::Param]) {
        self.d1027_decl_unproto
            .insert(name.to_string(), params.iter().map(|p| p.unproto_params).collect());
    }

    /// 🔴 `D1027` 读者：被调名子 `name` 的第 `i` 枚形参写下的参数表是 `()`、且**这一枚**
    /// 类型是参数表为空的函数（`() == (void)` 在 `Type::Func` 里同形）⇒ 与带参原型
    /// 相容（C11 6.7.6.3p15）。写明 `(void)` 的那枚旗为 false ⇒ 照旧硬问
    /// （`int (*p)(void); int (*p)(int);` GCC 也拒，part04 的 E0007 锚本）。
    fn d1027_decl_param_unproto(&self, name: &str, i: usize, param: &Type) -> bool {
        let Some(flags) = self.d1027_decl_unproto.get(name) else {
            return false;
        };
        flags.get(i).copied().unwrap_or(false)
            && matches!(param, Type::Func(_, ps) if ps.is_empty())
    }

    /// 🔴 `D1027` 的返回值面：两枚函数类型只比**返回类型**相容（参数面由 `()` 旗放行）。
    fn types_compatible_func_ret(a: &Type, b: &Type) -> bool {
        let (Type::Func(ra, _), Type::Func(rb, _)) = (a, b) else {
            return false;
        };
        Self::types_compatible(&ra.base, &rb.base)
    }

    fn register_typedef(&mut self, name: &Ident, ty: Type) -> bool {
        // 🔴 `D896` 读者（typedef 那一臂）：同一作用域里同名同号（都是 typedef）而类型冲突 ⇒ 两句。
        // 问在 🟢 `D895` 那本账换新之前；旧写法在这里放过「两边都是整数别名」「任一边是 Named
        // 或 Ptr」两格 laxity ⇒ 实测 `typedef int T; typedef long T;`（H2）本站 `rc=0` **落产物**，
        // gcc 两档都 `rc=1` 交两句。
        let d896_asked = self.d896_ask_conflicting(
            &name.name,
            D895Kind::Typedef,
            &ty,
            &name.span,
            false,
            false,
            false,
        );
        // 🔴 `D895` 读者（typedef 那一臂）：同一作用域里这枚名子已经是对象/函数/枚举常量 ⇒ 两句。
        {
            let d895_spell = self.d895_type_spelling(&ty);
            self.d895_ask_cross_kind(
                &name.name,
                D895Kind::Typedef,
                d895_spell,
                false,
                &name.span,
                ty.clone(),
                d896_asked,
                self.decl_storage.is_static,
                self.decl_storage.is_extern,
            );
        }
        // 🔴 `D861` 读者（typedef 臂）：`typedef int IA[];` 写下的那枚空括号进名册 ⇒
        // `sizeof (IA)` 才认得出这是不完整类型（实测 T6/U11/Y4 三形 gcc 都 `rc=1` 不落产物）。
        self.d861_record_written_unsized(&name.name, &ty, false);
        if matches!(Self::d1012_proto_of(&ty), Type::Func(..)) {
            if self.d896_params_unspecified && !self.opts.is_c23 {
                self.unspec_func_typedefs.insert(name.name.to_string());
            } else {
                self.unspec_func_typedefs.remove(name.name.as_str());
            }
        } else {
            self.unspec_func_typedefs.remove(name.name.as_str());
        }
        // 🔴 `D984` 写位：记下别名**自己那一层**的顶层 qual。公式照对象那一臂那一问
        // （`Ptr` 只认 declarator 层，其余认 `spec_quals | decl_quals`）⇒ `typedef const int *P;`
        // 的 `const` 属于内层，别名自己不带；`typedef const int T;` 的别名自己带。
        self.d984_typedef_quals
            .insert(name.name.to_string(), self.d984_alias_top_quals(&ty));
        if self.typedefs.contains_key(name.name.as_str()) {
            // 🔴 `D896` 问过 ⇒ 同作用域而类型冲突，两句已交；账仍**换成最新那一枚**（实测 `H2`
            // 之后 `T x;` 按 `long` 走，与 🟢 `D895` 同一读法），`rc` 由本枚的硬错定下。
            // 没问过 ⇒ 要么类型相容、要么在更里一层的作用域里遮蔽（C 允许换类型，
            // 实测 `typedef int T; int f(void){ typedef long T; return sizeof (T); }` 两侧同收）⇒ 覆盖。
            // 旧写法在这里另有两格 laxity（两边都是整数别名 / 任一边是 `Named` 或 `Ptr` 就放行），
            // 撤掉的理由是实测：`typedef int T; typedef long T;`（H2）与
            // `typedef struct S { int a; } T; typedef int T;`（H3）gcc 都 `rc=1` 交两句，
            // 而本站 `rc=0` 落产物 = 假收非法程序。
            self.typedefs.insert(name.name.to_string(), ty);
            return !d896_asked;
        }
        self.typedefs.insert(name.name.to_string(), ty);
        true
    }
    /// 🔴 `D984`：别名自己那一层的顶层 qual —— 判据一枚，写位只此一处。
    fn d984_alias_top_quals(&self, ty: &Type) -> QualifierFlags {
        let q = if matches!(ty, Type::Ptr(_)) {
            self.decl_quals
        } else {
            self.spec_quals | self.decl_quals
        };
        q & (QualifierFlags::CONST | QualifierFlags::VOLATILE | QualifierFlags::RESTRICT)
    }
    /// 声明说明符后是否像声明符（非类型名）
    fn peek_decl_context(&self) -> bool {
        matches!(
            self.peek.kind,
            TokKind::Semi
                | TokKind::Comma
                | TokKind::Assign
                | TokKind::LParen
                | TokKind::Star
                | TokKind::LBracket
        )
    }
    /// typeof 括号内是类型形式还是表达式形式
    fn typeof_operand_is_type_form(&self) -> bool {
        if self.cur.kind == TokKind::Ident {
            // __builtin_* 是内建函数 (表达式), 永远按表达式形式解析 typeof,
            // 否则会被误判为类型形式而尝试把 `(__builtin_x())` 当类型解析失败.
            if self.cur.text.starts_with("__builtin_") {
                return false;
            }
            match self.cur.text.as_str() {
                "_Generic"
                | "nullptr"
                | "sizeof"
                | "__builtin_choose_expr"
                | "__builtin_offsetof"
                | "offsetof"
                | "__alignof__"
                | "_Alignof"
                | "__alignof"
                | "__builtin_types_compatible_p" => return false,
                _ => {},
            }
            let n = self.cur.text;
            if self.typedefs.contains_key(n.as_str()) {
                return true;
            }
            if self.locals.contains_key(&n) || self.globals.contains_key(n.as_str()) {
                return false;
            }
            // Enum constants are values, not types
            if self.enum_consts.contains_key(n.as_str()) {
                return false;
            }
        }
        if self.is_type_start() {
            return true;
        }
        if self.cur.kind == TokKind::Ident {
            return true;
        }
        false
    }
    fn has_storage_without_base(&self, base: &Option<Type>) -> bool {
        base.is_none()
            && (self.decl_storage.is_static
                || self.decl_storage.is_extern
                || self.decl_storage.is_register)
    }
    /// 🔴 `D966` 的那一问：说明符串只剩**限定符**（`const`/`volatile`/`restrict`/`_Atomic`）⇒ 这一枚声明
    /// 的类型默认成 `int`，必须走 🟢 `D721` 那一臂，不许落 `d849_emit_unknown_type`。
    /// 现量戳：`const c;` ⇒ `specifiers_only=true`、`spec_quals=1`、`peek=Semi`；`int f(const x){…}` ⇒
    /// **`specifiers_only=false`**、`spec_quals=1`、`peek=RParen` ⇒ 形参位从前被 `specifiers_only` 挡死，
    /// 故这一臂**不读**它。跟随 token（`)`/`,`/`;`/`=`）那格在牙复量里**摘掉不改读数**
    /// （`probe_green_zo`/`zp` 与摘后复量 `probe_green2_zo`/`zp` 五十六枚逐字段同）⇒ 不留没量到的校验。
    /// 旧三臂一字不动。
    /// 宿主两形交的都是同一句 `type defaults to ‘int’ in declaration of ‘NAME’ [-Wimplicit-int]`，
    /// 落点是**名子那一枚 token**（`1:7`/`1:13`），且形参位**只那一句**（从前本站带四句 cascade）。
    /// pre-C99 那一档宿主一句不问 ⇒ 归 🔴 `D968`（发射位的档旗），本枚不并。
    fn d966_qualifier_only(&self) -> bool {
        self.spec_quals.bits() != 0
    }

    fn expect(&mut self, k: TokKind, what: &str) -> bool {
        if self.cur.kind == k {
            self.advance();
            return true;
        }
        // DEBUG: show actual token for line mapping diagnosis
        if std::env::var("DCC_DEBUG_PARSE").is_ok() {
            eprintln!(
                "DEBUG-PARSE: expected {} got {:?} text={:?} line={} col={} file={}",
                what,
                self.cur.kind,
                self.cur.text,
                self.cur.span.line,
                self.cur.span.col,
                self.cur.span.file()
            );
            if self.cur.kind == TokKind::LParen && what == "')' " {}
        }
        self.err_here(
            "E0001",
            format!("expected {}, got {:?}", what, self.cur.kind),
            Some("check the syntax near this position"),
        );
        false
    }
    /// 将 __attribute__((mode(...))) 的模式名映射为对应的 Type
    /// SI=32bit, DI=64bit, HI=16bit, QI=8bit, word=pointer-sized
    /// SF=float, DF=double, TF=long double, pointer=uintptr
    fn mode_to_type(&self, mode: &str, is_unsigned: bool) -> Option<Type> {
        match mode {
            "QI" => Some(if is_unsigned { Type::UChar } else { Type::SChar }),
            "HI" => Some(if is_unsigned { Type::UShort } else { Type::Short }),
            "SI" => Some(if is_unsigned { Type::UInt } else { Type::Int }),
            "DI" => Some(if is_unsigned { Type::ULong } else { Type::Long }),
            "word" => Some(if is_unsigned { Type::ULong } else { Type::Long }),
            "SF" => Some(Type::Float),
            "DF" => Some(Type::Double),
            "TF" => Some(Type::LongDouble),
            "pointer" => Some(Type::ULong), // pointer-sized uint
            _ => None,
        }
    }
    /// 静默剥离 __attribute__((...)): GNU 扩展属性不影响代码生成
    fn skip_attributes(&mut self) {
        while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.advance(); // __attribute__
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            let mut depth = 2i32;
            while depth > 0 && self.cur.kind != TokKind::Eof {
                if self.cur.kind == TokKind::LParen {
                    depth += 1;
                } else if self.cur.kind == TokKind::RParen {
                    depth -= 1;
                }
                self.advance();
            }
        }
    }

    /// 跳过属性并提取 aligned 值和 packed 标记。
    /// 用于字段级 __attribute__((aligned(N))) 和 __attribute__((packed)) 解析。
    fn skip_attributes_extract_aligned(&mut self) -> (Option<usize>, bool) {
        let mut aligned: Option<usize> = None;
        let mut packed = false;
        while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.advance(); // __attribute__
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
              // 解析内部属性列表
            let mut depth = 2i32;
            while depth > 0 && self.cur.kind != TokKind::Eof {
                // 在 depth==2 时检测 "aligned" 和 "packed"。
                // 名字要先 trim 下划线再比：GNU 允许 `__aligned__` / `__packed__`
                // 拼写，内核的 `____cacheline_aligned` 正是
                // `__attribute__((__aligned__(SMP_CACHE_BYTES)))`。旧写法只认
                // 不带下划线的拼写，字段级 `__aligned__` 于是被静默丢弃——实测
                // `struct module` 的 `mem[] __module_memory_align` 少 8 字节
                // 填充（mem 0x138 vs gcc 0x140），`exit` 偏到 0x478，dcc 编的
                // 内核与外部模块（或反之）结构布局不一致。声明级
                // `parse_attributes` 一直 trim（见 "aligned" 分支），两处必须同口径。
                let attr_name = self.cur.text.trim_matches('_');
                if depth == 2 && self.cur.kind == TokKind::Ident && attr_name == "aligned" {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance(); // (
                                        // 进入参数括号要计入 depth：下面「跳过到匹配的 )」会吃掉一个
                                        // 右括号，若此处不 +1，attribute 自己的两个 `)` 就少配对一个，
                                        // 残留的 `)` 一直留给调用方 —— 实测
                                        // `__aligned(( + 0) ? : SMP_CACHE_BYTES)`（内核
                                        // `__cacheline_group_begin_aligned`）在结构体尾部报
                                        // E0003/E0004。旧代码因 `__aligned__` 拼写被忽略从不进这里。
                        depth += 1;
                        // 解析对齐值：与声明级 `aligned` 同一个坑 —— 字段级
                        // `__aligned(__LIBETH_XDP_BUFF_ALIGN)` 也是任意常量表达式
                        // （含 IS_ALIGNED/typeof），走统一求值入口。
                        if let Some(v) = self.parse_aligned_value() {
                            aligned = Some(v);
                        }
                        // 跳过到匹配的 )
                        let mut inner_depth = 1i32;
                        while inner_depth > 0 && self.cur.kind != TokKind::Eof {
                            if self.cur.kind == TokKind::LParen {
                                inner_depth += 1;
                            } else if self.cur.kind == TokKind::RParen {
                                inner_depth -= 1;
                            }
                            if inner_depth > 0 {
                                self.advance();
                            }
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance(); // )
                            depth -= 1;
                        }
                    } else {
                        // __attribute__((aligned)) 无参数默认为 16
                        aligned = Some(16);
                    }
                } else if depth == 2 && self.cur.kind == TokKind::Ident && attr_name == "packed" {
                    packed = true;
                    self.advance();
                } else if self.cur.kind == TokKind::LParen {
                    depth += 1;
                    self.advance();
                } else if self.cur.kind == TokKind::RParen {
                    depth -= 1;
                    self.advance(); // 总是前进, 包括最后一个 )
                } else {
                    self.advance();
                }
            }
        }
        (aligned, packed)
    }

    /// 解析 `aligned(...)` / `assume_aligned(...)` 的参数值。
    ///
    /// 主路径走通用表达式解析 + `const_eval`：内核对齐值是任意常量表达式
    /// （`IS_ALIGNED(sizeof(x), 16) ? 16 : …`、`(x + a - 1) & ~(a - 1)`、
    /// `typeof` 转换……），手写子集解析器总会漏；`const_eval` 内置的
    /// `__builtin_constant_p` / `__builtin_clz*` 也覆盖 `roundup_pow_of_two()`。
    /// 失败（语法错、非常量）时回退到 [`Self::parse_aligned_expr`] 并把试探
    /// 期间产生的诊断撤销，避免噪声。
    fn parse_aligned_value(&mut self) -> Option<usize> {
        let mark = self.bookmark();
        let diag_len = self.diags.len();
        let mut value = None;
        if let Some(e) = self.parse_expr_bp(2) {
            if self.cur.kind == TokKind::RParen {
                if let Ok(i) = crate::const_eval::eval(&e) {
                    if i > 0 {
                        value = Some(i as usize);
                    }
                }
            }
        }
        if value.is_some() {
            return value;
        }
        self.restore(mark);
        self.diags.truncate(diag_len);
        let mut depth = 0i32;
        self.parse_aligned_expr(&mut depth)
    }

    /// Parse a constant expression inside `__attribute__((aligned(...)))`.
    /// 支持：数字字面量、`sizeof(type)`、枚举常量、`+ - * /`、`<< >>`、
    /// 比较/逻辑运算、`?:`、`__builtin_constant_p` / `__builtin_clz*` / `__ilog2_*`。
    fn parse_aligned_expr(&mut self, depth: &mut i32) -> Option<usize> {
        let val = self.parse_aligned_cmp(depth);
        // 条件表达式（C 的 `c ? a : b` 与 GNU 省略中间的 `c ?: b`）。
        // 内核 `__cacheline_group_begin/end_aligned` 展开后的对齐就是
        // `(__VA_ARGS__ + 0) ? : SMP_CACHE_BYTES`：`__VA_ARGS__` 为空时
        // 就是 `0 ?: 64` ⇒ 64。旧实现不认识 `? :`，在参数里停住，
        // 剩下的 token 让 struct 声明尾部多出一个 `)`（实测
        // `include/net/netns/ipv4.h` 报 E0003/E0004）。
        if self.cur.kind == TokKind::Question {
            self.advance();
            let then_v = if self.cur.kind == TokKind::Colon {
                val
            } else {
                self.parse_aligned_expr(depth)
            };
            if self.cur.kind == TokKind::Colon {
                self.advance();
            }
            let else_v = self.parse_aligned_expr(depth);
            return match val {
                Some(c) if c != 0 => then_v,
                Some(_) => else_v,
                // 条件求不出常量：只有两支同值才算常量。
                None => match (then_v, else_v) {
                    (Some(a), Some(b)) if a == b => Some(a),
                    _ => None,
                },
            };
        }
        val
    }

    /// 比较/逻辑运算，结果为 0/1。`include/linux/log2.h` 的 `roundup_pow_of_two()`
    /// 展开后是 `sizeof(x) == 1 ? … : ((x) < 2 ? 0 : …) ? … : …`，旧实现只认
    /// `+ - << >>`，遇到 `==`/`<` 就提前返回：外层 `(` 没被消费，token 流错位，
    /// `drivers/net/wireless/intel/iwlwifi/mvm/mvm.h:715` 的 `__aligned(...)`
    /// 报一大片 E0003/E0004。
    fn parse_aligned_cmp(&mut self, depth: &mut i32) -> Option<usize> {
        let mut val = self.parse_aligned_additive(depth);
        while matches!(
            self.cur.kind,
            TokKind::EqEq
                | TokKind::Ne
                | TokKind::Lt
                | TokKind::Le
                | TokKind::Gt
                | TokKind::Ge
                | TokKind::AndAnd
                | TokKind::OrOr
        ) {
            let op = self.cur.kind;
            self.advance();
            let rhs = self.parse_aligned_additive(depth);
            val = match (val, rhs) {
                (Some(a), Some(b)) => Some(match op {
                    TokKind::EqEq => a == b,
                    TokKind::Ne => a != b,
                    TokKind::Lt => a < b,
                    TokKind::Le => a <= b,
                    TokKind::Gt => a > b,
                    TokKind::Ge => a >= b,
                    TokKind::AndAnd => a != 0 && b != 0,
                    _ => a != 0 || b != 0,
                } as usize),
                _ => None,
            };
        }
        val
    }

    /// `+ - << >>` 链（含左侧开头的单次运算，与原实现同口径）。
    fn parse_aligned_additive(&mut self, depth: &mut i32) -> Option<usize> {
        let result = self.parse_aligned_term(depth);
        // Handle +, -, <<, >> at this level, then let `parse_aligned_rest`
        // continue the chain; a non-operator token ends the expression.
        let op = match self.cur.kind {
            TokKind::Plus | TokKind::Minus | TokKind::Shl | TokKind::Shr => Some(self.cur.kind),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let rhs = self.parse_aligned_term(depth);
            let acc = match (result, rhs) {
                (Some(l), Some(r)) => Some(match op {
                    TokKind::Plus => l + r,
                    TokKind::Minus => l - r,
                    TokKind::Shl => l << r,
                    _ => l >> r,
                }),
                // 任一侧求不出常量 ⇒ 整个表达式无法求值。旧写法把
                // `1 << <unknown>` 折成 1（见 `1 << PWQ_SHIFT`），
                // 对齐被静默降级成自然对齐，比「放弃提升对齐」更危险。
                // 注意仍要把剩下的 `+ -` 链吃完：后面的 `? :` 还在等我们，
                // 直接 return 会把 token 流交给调用方而错位。
                _ => None,
            };
            self.parse_aligned_rest_opt(depth, acc)
        } else {
            result
        }
    }

    fn parse_aligned_rest(&mut self, depth: &mut i32, acc: usize) -> Option<usize> {
        self.parse_aligned_rest_opt(depth, Some(acc))
    }

    /// 循环吃掉 `+ - << >>` 链；`acc` 为 `None` 时仍继续消费 token，
    /// 只是结果不可求值。
    fn parse_aligned_rest_opt(&mut self, depth: &mut i32, mut acc: Option<usize>) -> Option<usize> {
        while matches!(self.cur.kind, TokKind::Plus | TokKind::Minus | TokKind::Shl | TokKind::Shr)
        {
            let op = self.cur.kind;
            self.advance();
            let rhs = self.parse_aligned_term(depth);
            acc = match (acc, rhs) {
                (Some(a), Some(r)) => Some(match op {
                    TokKind::Plus => a + r,
                    TokKind::Minus => a - r,
                    TokKind::Shl => a << r,
                    _ => a >> r,
                }),
                _ => None,
            };
        }
        acc
    }

    // `r == 0` 时整除结果取 `l`（不求值成「不可知」）是 `__aligned()` 的语义约定，
    // 不能换成 `checked_div`（那会把除零变成整体不可求值）。
    #[allow(clippy::manual_checked_ops)]
    fn parse_aligned_term(&mut self, depth: &mut i32) -> Option<usize> {
        let mut result = self.parse_aligned_atom(depth);
        while self.cur.kind == TokKind::Star || self.cur.kind == TokKind::Slash {
            let op = self.cur.kind;
            self.advance();
            let rhs = self.parse_aligned_atom(depth);
            match (result, rhs) {
                (Some(l), Some(r)) => {
                    result = Some(if op == TokKind::Star {
                        l * r
                    } else if r != 0 {
                        l / r
                    } else {
                        l
                    });
                },
                // `a op <unknown>` 不可求值: 整体作废, 不能退回 `a`。
                _ => result = None,
            }
        }
        result
    }

    fn parse_aligned_atom(&mut self, depth: &mut i32) -> Option<usize> {
        // 一元 `+`：内核对齐宏预处理后是 `( + 0) ? : SMP_CACHE_BYTES`
        // （`__VA_ARGS__` 为空时的形状）。旧实现落到 Unknown token 分支把
        // `+` 吃掉就返回，后面的 `0` 没人处理。
        if self.cur.kind == TokKind::Plus {
            self.advance();
            return self.parse_aligned_atom(depth);
        }
        // sizeof(type) or sizeof expr
        if self.cur.kind == TokKind::KwSizeof
            || (self.cur.kind == TokKind::Ident && self.cur.text == "sizeof")
        {
            self.advance();
            if self.cur.kind == TokKind::LParen {
                self.advance();
                *depth += 1;
                // Try to parse as sizeof(type)
                let ty = self.parse_type_name();
                let sz = match ty {
                    Some(t) => Some(t.size()),
                    None => {
                        // sizeof(expr)：`roundup_pow_of_two()` 展开里有
                        // `sizeof((sizeof(x)) - 1)`。这里求不出值，但必须把
                        // 括号内的表达式吃完，否则 token 流与括号计数错位。
                        let _ = self.parse_aligned_expr(depth);
                        None
                    },
                };
                // Consume closing ')'
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                    *depth -= 1;
                }
                return sz;
            }
            return Some(8); // fallback
        }
        // 函数/内建调用：内核对齐宏展开后含
        //   `__builtin_constant_p(sizeof(x))`（实参必为常量表达式 ⇒ 1）
        //   `63 - __builtin_clzll(n - 1)`、`__ilog2_u32/u64(n - 1)`
        // 其余未知函数（`__roundup_pow_of_two(...)`）无法求值，但必须把括号
        // 吃掉再返回 None —— 否则 token 流错位（iwlwifi/mvm/mvm.h:715）。
        if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::LParen {
            let name = self.cur.text;
            if name == "__builtin_constant_p" {
                self.skip_balanced_call();
                return Some(1);
            }
            let known = matches!(
                name.as_str(),
                "__builtin_clzll"
                    | "__builtin_clz"
                    | "__builtin_ctzll"
                    | "__builtin_ctz"
                    | "__ilog2_u32"
                    | "__ilog2_u64"
            );
            if known {
                self.advance(); // 函数名
                self.advance(); // '('
                let arg = self.parse_aligned_expr(depth);
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                return arg.map(|v| match name.as_str() {
                    // D3: clz/ctz 的宽度与算术都问那张唯一的表，前端不再自己算。
                    "__builtin_clz" | "__builtin_clzll" | "__builtin_ctz" | "__builtin_ctzll" => {
                        crate::const_eval::fold_int_intrinsic(&name, v as i128).unwrap_or_default()
                            as usize
                    },
                    // ilog2: 向下取整的二进制对数 = 63 - clzll(v)
                    _ => 63usize.saturating_sub(
                        crate::const_eval::fold_int_intrinsic("__builtin_clzll", v as i128)
                            .unwrap_or(64) as usize,
                    ),
                });
            }
            self.skip_balanced_call();
            return None;
        }
        // __alignof__(type) or __alignof__ expr
        if self.cur.kind == TokKind::KwAlignof {
            self.advance();
            if self.cur.kind == TokKind::LParen {
                self.advance();
                *depth += 1;
                let ty = self.parse_type_name();
                let al = ty.map(|t| t.align()).unwrap_or(8);
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                    *depth -= 1;
                }
                return Some(al);
            }
            return Some(8); // fallback
        }
        // 枚举常量（内核 `__aligned(1 << PWQ_SHIFT)`）。
        // 标识符在预处理后原样留下，而枚举体解析时已把值登记进
        // `enum_consts`；旧实现在这里落到「Unknown token」返回 None，
        // 再被 `(Some(l), None) => l` 折成 `1`，于是
        // `struct pool_workqueue { … } __aligned(1 << WORK_STRUCT_PWQ_SHIFT)`
        // 只剩自然对齐 4 ⇒ KMEM_CACHE 传 `.align = 8` ⇒ `init_pwq`
        // BUG_ON 触发。
        if self.cur.kind == TokKind::Ident {
            if let Some((v, _)) = self.enum_consts.get(self.cur.text.as_str()) {
                let v = *v;
                self.advance();
                return Some(v.max(1) as usize);
            }
        }
        // Numeric literal
        if self.cur.kind == TokKind::Number {
            let v = self.int_lit_here();
            self.advance();
            // 返回真实值，**不要把 0 折成 1**：这是子表达式，`0` 在三目条件、
            // `8 + 0`、`?:` 的中间项里都是有意义的操作数（旧写法把 `0` 折成 1，
            // 实测 `__aligned((0) ? 32 : 64)` 得 32、`__aligned((8 + 0) ? : 64)`
            // 得 9）。「对齐值必须 ≥ 1」的兜底在各调用点做（`if v > 0`）。
            return Some(v as usize);
        }
        // Parenthesized sub-expression
        if self.cur.kind == TokKind::LParen {
            self.advance();
            *depth += 1;
            let v = self.parse_aligned_expr(depth);
            if self.cur.kind == TokKind::RParen {
                self.advance();
                *depth -= 1;
            }
            return v;
        }
        // Unknown token – skip it
        self.advance();
        None
    }

    /// 跳过 `name(...)` 的完整实参表（从函数名开始，或从 `(` 开始均可）。
    fn skip_balanced_call(&mut self) {
        if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::LParen {
            self.advance();
        }
        if self.cur.kind != TokKind::LParen {
            return;
        }
        let mut depth = 0i32;
        while self.cur.kind != TokKind::Eof {
            match self.cur.kind {
                TokKind::LParen => depth += 1,
                TokKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        self.advance();
                        return;
                    }
                },
                _ => {},
            }
            self.advance();
        }
    }

    /// Try to parse a type name (for sizeof(type) inside attributes).
    fn parse_type_name(&mut self) -> Option<Type> {
        // Simple type keyword matching
        let base = match self.cur.text.as_str() {
            "void" => {
                self.advance();
                Some(Type::Void)
            },
            "char" => {
                self.advance();
                Some(Type::Char)
            },
            "signed" => {
                self.advance();
                if self.cur.text == "char" {
                    self.advance();
                    Some(Type::SChar)
                } else if self.cur.text == "int" || self.cur.text == "long" {
                    // signed int / signed long
                    if self.cur.text == "long" {
                        self.advance();
                        if self.cur.text == "long" {
                            self.advance();
                            Some(Type::LongLong)
                        } else {
                            Some(Type::Long)
                        }
                    } else {
                        self.advance();
                        Some(Type::Int)
                    }
                } else {
                    Some(Type::Int)
                }
            },
            "unsigned" => {
                self.advance();
                if self.cur.text == "char" {
                    self.advance();
                    Some(Type::UChar)
                } else if self.cur.text == "short" {
                    self.advance();
                    Some(Type::UShort)
                } else if self.cur.text == "long" {
                    self.advance();
                    if self.cur.text == "long" {
                        self.advance();
                        Some(Type::ULongLong)
                    } else {
                        Some(Type::ULong)
                    }
                } else if self.cur.text == "int" {
                    self.advance();
                    Some(Type::UInt)
                } else {
                    Some(Type::UInt)
                }
            },
            "short" => {
                self.advance();
                Some(Type::Short)
            },
            "int" => {
                self.advance();
                Some(Type::Int)
            },
            "long" => {
                self.advance();
                if self.cur.text == "long" {
                    self.advance();
                    Some(Type::LongLong)
                } else if self.cur.text == "double" {
                    self.advance();
                    Some(Type::LongDouble)
                } else {
                    Some(Type::Long)
                }
            },
            "__int128" | "__int128_t" => {
                self.advance();
                Some(Type::Int128)
            },
            "float" => {
                self.advance();
                Some(Type::Float)
            },
            "double" => {
                self.advance();
                Some(Type::Double)
            },
            "long" => {
                self.advance();
                Some(Type::Long)
            },
            _ => {
                // Try struct/union/enum name
                if self.cur.text == "struct" || self.cur.text == "union" || self.cur.text == "enum"
                {
                    let is_struct = self.cur.text;
                    self.advance();
                    let name = self.cur.text;
                    self.advance();
                    // Look up the type
                    let key = format!("{} {}", is_struct, name);
                    let key_sym = crate::symbol::Sym::intern(&key);
                    if let Some((fields, is_u, _align, reverse_sso, may_alias)) =
                        self.struct_defs.get(&key)
                    {
                        if *is_u {
                            Some(Type::Union(
                                key_sym,
                                Arc::clone(fields),
                                1,
                                *reverse_sso,
                                *may_alias,
                            ))
                        } else {
                            Some(Type::Struct(
                                key_sym,
                                Arc::clone(fields),
                                1,
                                *reverse_sso,
                                *may_alias,
                            ))
                        }
                    } else {
                        Some(Type::Named(key_sym))
                    }
                } else {
                    // Try typedef name
                    let name = self.cur.text;
                    if let Some(ty) = self.typedefs.get(name.as_str()).cloned() {
                        self.advance();
                        Some(self.resolve_type_latest(&ty))
                    } else {
                        None
                    }
                }
            },
        };
        // Handle pointer suffix
        let mut ty = base?;
        while self.cur.kind == TokKind::Star {
            self.advance();
            ty = Type::Ptr(TyBox::new(ty.into()));
        }
        Some(ty)
    }
    /// C usual arithmetic conversions: determine common type for integer binops
    ///
    /// 实现已上浮到 [`Type::usual_arith_type`] 作为全项目单一真源
    /// (C 前端 / SSA→AST 重建 / codegen 共用), 这里仅保留调用点写法。
    fn usual_arith_type(a: &Type, b: &Type) -> Type {
        a.usual_arith_type(b)
    }

    /// `ptrdiff_t` 的底层类型: 优先取当前 target 已登记的 `ptrdiff_t` typedef
    /// (构造时按数据模型内置注入, 系统头 `<stddef.h>` 可覆盖), 未登记时按
    /// [`ParseOpts::is_lp64`] 回退。供指针相减等「结果由实现定义」的推导使用。
    fn ptrdiff_ty(&self) -> Type {
        self.typedefs
            .get("ptrdiff_t")
            .cloned()
            .unwrap_or(if self.opts.is_lp64 { Type::Long } else { Type::Int })
    }

    /// D342 —— 表达式 → 数组维度的**唯一**折叠点（含 C11 6.7.6.3/1 的两条判据）。
    ///
    /// 站上之前这段在 `src/parser.rs` 里被抄了 **13 份**（`grep -c 'max(0) as usize'`），
    /// 于是任何判据都只能落在其中一份上：本站第一版只把判据写进
    /// `parse_array_suffix` 那一份，实测文件级 / 块级 / struct 成员 / typedef / 形参
    /// 五形**全部仍然 `rc=0`**（gcc 全部拒绝）。收口成一处之后，这五形与
    /// `parse_array_suffix` 的调用点共用同一条判据。
    /// 报错后仍按 `0` 定容：让同一次编译继续把后面的形状看完，同时不在类型里造出
    /// 「尺寸 = 巨大的 usize」这种更坏的值。
    fn fold_array_dim(&mut self, e: Expr) -> ArraySize {
        // 🔴 `D869`：这一支是「边界**写下**了东西」（真边界、VLA 表达式、或报错后按 0 定容）
        // ⇒ 逐圈旗记假。写在一枚座上：本函数四条return 全覆盖，调用点不必各记一遍。
        self.d869_dim_written.push(false);
        // `D756`：边界位的一枚逗号**不是整数常量表达式** ⇒ 不许让求值器替 gcc 把它折成常量。
        // 求值器照折逗号（🟢 `D748` 实测过），所以这一格必须在**折之前**看一眼：折过之后交给
        // `ArraySize::Const` ⇒ 🟢 `D746` 那座看见「已经是常量」根本没得问 ⇒ 该拒不拒、静默落坏 `.o`。
        // 那一枚 walk 与 🟢 `D748` 共用同一份（`sizeof`/`__alignof__` 是不求值操作数 ⇒ 屏障）。
        if crate::ir::d748_eats_comma_value(&e) {
            return ArraySize::Var(Box::new(e));
        }
        // 🔴 `D827`：条件里带址常量的三元**不是** ICE。上游求值器把「地址常量
        // 作条件」折成真（为内核 `.clen = (__cname) ? … : 0` 那一族），折过之后
        // `d827_fold_dims` 就再也看不见这一形 ⇒ 文件作用域的界只能折成 `Const`
        // 而没有 warning/error。这里先把它原样留成 `Var`，交给 D827 那一座决定
        // 降档 warning 还是 E1141。三元也可能嵌在边界表达式里
        // （`1 + ((long)&g ? 2 : 3)`）⇒ 递归找那一枚。
        if Self::d827_has_addrof_cond(&e) {
            return ArraySize::Var(Box::new(e));
        }
        if !Self::array_dim_ty_is_integer(&e.ty()) {
            self.err_here(
                "E1003",
                "size of array has non-integer type".to_string(),
                Some("array dimension must have an integer type (C11 6.7.6.3/1)"),
            );
        }
        if let Ok(v) = crate::const_eval::eval(&e) {
            if v < 0 {
                self.err_here(
                    "E1003",
                    format!("size of array is negative ({v})"),
                    Some("array size must be a positive integer constant (C11 6.7.6.3/1)"),
                );
            }
            ArraySize::Const(v.max(0) as usize)
        } else {
            match &e {
                Expr::Int { v, .. } => ArraySize::Const(*v as usize),
                _ => ArraySize::Var(Box::new(e)),
            }
        }
    }

    /// D342: 数组维度的类型判据, 口径是「只拒**明确不是整数**的那一侧」——
    /// 整数族 (含 `Bool`、`char` 族、枚举、以及 `size_t` / 实现定义的整型 typedef
    /// 这些走 `Integer`/别名的形状) 全收, 只有浮点、复数/虚数、指针、数组、函数、
    /// `void` 被拒。写成「收认识好的那一侧」会把新加的整型 typedef 与字面量类型
    /// 一起拒掉 —— 那是拿过度拒绝换债 (与 D94 的反向下标同一类教训)。
    fn array_dim_ty_is_integer(ty: &Type) -> bool {
        !matches!(
            ty,
            Type::Float
                | Type::Double
                | Type::LongDouble
                | Type::Complex(_)
                | Type::Imaginary(_)
                | Type::Ptr(_)
                | Type::Array(_, _)
                | Type::Func(_, _)
                | Type::Void
        )
    }

    /// 条件运算符两臂的「左值转换」中与指针相关的那两条：数组→指向元素的指针、
    /// 函数指示符→指向函数的指针（C11 6.3.2.1p4）。标量原样返回。
    fn cond_arm_decay(t: &Type) -> Type {
        match t {
            Type::Array(elem, _) => Type::Ptr(elem.clone()),
            Type::Func(..) => Type::Ptr(TyBox::new(t.clone().into())),
            _ => t.clone(),
        }
    }

    /// 该表达式是不是 **空指针常量**（C11 6.2.5p18）：值为 0 的整型常量表达式，以及
    /// 由它转成的指针类型。判据直接取自常量求值，不在这里再推一套常量折叠；
    /// 地址常量（`ConstValue::Addr`）不算「值为 0」。只给 `?:` 的 6.5.15p6 取型规则用。
    fn is_null_pointer_const(e: &Expr) -> bool {
        if !matches!(
            e.ty(),
            Type::Ptr(_)
                | Type::Array(_, _)
                | Type::Int
                | Type::UInt
                | Type::Long
                | Type::ULong
                | Type::LongLong
                | Type::ULongLong
                | Type::Short
                | Type::UShort
                | Type::Char
                | Type::SChar
                | Type::UChar
                | Type::Bool
        ) {
            return false;
        }
        matches!(
            crate::const_eval::eval_full(e, false),
            Ok(crate::const_eval::ConstValue::Int(0))
        )
    }

    /// 去除字符串字面量两端的引号
    fn strip_quotes(s: &str) -> String {
        let s = s.trim();
        if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
            s[1..s.len() - 1].to_string()
        } else {
            s.to_string()
        }
    }
    fn decode_string_literal(s: &str) -> String {
        let mut bytes = parse_str(s);
        if bytes.last() == Some(&0) {
            bytes.pop();
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
    /// 读取一个或多个相邻字符串字面量并拼接（GCC section 等属性常见）
    fn parse_concatenated_string_lit(&mut self) -> Option<String> {
        if self.cur.kind != TokKind::StringLit {
            return None;
        }
        let mut s = Self::strip_quotes(&self.cur.text);
        self.advance();
        while self.cur.kind == TokKind::StringLit {
            s.push_str(&Self::strip_quotes(&self.cur.text));
            self.advance();
        }
        Some(s)
    }
    /// 解析 `_BitInt` 之后的 `(` 整数常量表达式 `)`，返回位宽（求值失败按 32 兜底）。
    ///
    /// C23 6.7.2p8：宽度是**整数常量表达式**。GCC 用例里出现 `_BitInt(N + 7)`
    /// （宏展开后是 `8 + 7`）、`_BitInt(sizeof(x) * 8)` 这类形态。旧实现在三个
    /// declspec 循环里各复制了一份「只认单个 Number」的读法，表达式一来就按 32
    /// 兜底并把 `+` 留在原地 —— 随后整条声明按语法错终止（torture/bitint-83.c）。
    /// 宽度在本后端只影响底层类型分档（≤8/≤16/≤32/更宽），所以求值失败不报错。
    fn parse_bitint_width(&mut self) -> u32 {
        if self.cur.kind != TokKind::LParen {
            return 32;
        }
        self.advance();
        let width = match self.parse_expr_bp(2) {
            Some(e) => crate::const_eval::eval(&e)
                .ok()
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(32),
            None => 32,
        };
        // 兜底：把到 `)` 的残余吃掉，别把括号留给调用者（否则声明解析会在一个
        // 本该闭合的位置报错）；遇 `;`/`,`/文件尾则直接交回。
        while !matches!(
            self.cur.kind,
            TokKind::RParen | TokKind::Eof | TokKind::Semi | TokKind::Comma
        ) {
            self.advance();
        }
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
        width
    }
    /// 解析 __attribute__((...)) 并提取属性信息
    fn parse_attributes(&mut self) -> ParsedAttrs {
        let mut attrs = ParsedAttrs::default();
        while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.advance(); // __attribute__
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
            if self.cur.kind == TokKind::LParen {
                self.advance();
            } // (
              // 解析内部属性列表
            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                let name = self.cur.text.trim_matches('_').to_string();
                match name.as_str() {
                    "section" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(section) = self.parse_concatenated_string_lit() {
                                attrs.section = Some(section);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "aligned" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            // 走 `parse_aligned_expr`，别只认「第一个 Number」：内核的
                            // `__aligned(PAGE_SIZE)` / `__aligned(SMP_CACHE_BYTES)`
                            // 预处理后是 `((1UL) << 12)` 这样的常量表达式，旧的「取
                            // depth==1 上第一个数字字面量」写法会把对齐读成 1（或直接
                            // 读不到，退回自然对齐）。实测 `struct debug_store` 的
                            // `} __aligned(PAGE_SIZE);` 被算成 384 字节而不是 4096，
                            // 于是 `BUILD_BUG_ON(sizeof(struct debug_store) % PAGE_SIZE)`
                            // 被折成「断言失败」，整块留下对 `__compiletime_assert_*`
                            // 调用 ⇒ 链接期 undefined reference。
                            if let Some(v) = self.parse_aligned_value() {
                                attrs.alignment = Some(v);
                            }
                            // 兜底跳过表达式里没被消费的残余（如残缺的 `sizeof(x)`）。
                            // 必须按括号计数：直接跳到第一个 `)` 会把三元/内层括号的
                            // 那个 `)` 当成 aligned 参数的结束，剩下的 `)` 再抛给调用方
                            // （iwlwifi/mvm/mvm.h:715 的 E0004 就是这样）。
                            let mut skip_depth = 0i32;
                            while self.cur.kind != TokKind::Eof {
                                match self.cur.kind {
                                    TokKind::LParen => skip_depth += 1,
                                    TokKind::RParen => {
                                        if skip_depth == 0 {
                                            break;
                                        }
                                        skip_depth -= 1;
                                    },
                                    _ => {},
                                }
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        } else {
                            attrs.alignment = Some(16); // __attribute__((aligned)) 无参数默认16
                        }
                    },
                    "weak" => {
                        attrs.is_weak = true;
                        self.advance();
                    },
                    "visibility" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(visibility) = self.parse_concatenated_string_lit() {
                                attrs.visibility = Some(visibility);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "unused" => {
                        attrs.is_unused = true;
                        self.advance();
                    },
                    "cold" => {
                        attrs.is_cold = true;
                        self.advance();
                    },
                    "noinline" => {
                        attrs.is_noinline = true;
                        self.advance();
                    },
                    "always_inline" => {
                        attrs.is_always_inline = true;
                        self.advance();
                    },
                    "noreturn" | "Noreturn" => {
                        // noreturn / __noreturn__ 接受 trim 后的形式
                        // _Noreturn 在 trim 后变成 Noreturn (单下划线不匹配)
                        // 因为 stdnoreturn.h 的 noreturn 宏会被预处理器展开为 _Noreturn
                        attrs.is_noreturn = true;
                        self.advance();
                    },
                    "cleanup" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Ident {
                                attrs.cleanup_fn = Some(self.cur.text.clone().to_string());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "constructor" => {
                        attrs.is_constructor = true;
                        self.advance();
                        // optional priority: __attribute__((constructor(100)))
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Number {
                                let v = self.int_lit_here();
                                attrs.ctor_priority = Some(v as u16);
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "destructor" => {
                        attrs.is_destructor = true;
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Number {
                                let v = self.int_lit_here();
                                attrs.dtor_priority = Some(v as u16);
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "alias" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            // GCC 允许实参是任意常量表达式：`alias(("foo"))` 里的
                            // `("foo")` 是带括号的字符串常量表达式（tree-ssa/pr56727）。
                            // 旧写法只认裸字面量，碰到第二层 `(` 就地放弃，留下的
                            // `(` 让属性列表以「expected ';'」提前终止。
                            let mut depth = 0usize;
                            while self.cur.kind == TokKind::LParen {
                                self.advance();
                                depth += 1;
                            }
                            if let Some(alias) = self.parse_concatenated_string_lit() {
                                attrs.alias_name = Some(alias);
                            }
                            for _ in 0..depth {
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "format" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Ident {
                                attrs.format_kind = Some(self.cur.text.clone().to_string());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                            }
                            attrs.format_string_idx = self.attr_uint_arg();
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                            }
                            attrs.format_first_arg = self.attr_uint_arg();
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "no_sanitize" | "no_sanitize_address" | "no_address_safety_analysis" => {
                        // __attribute__((no_sanitize("address", "undefined")))
                        // __attribute__((no_sanitize_address))
                        // __attribute__((no_address_safety_analysis))
                        if name == "no_sanitize" {
                            self.advance();
                            if self.cur.kind == TokKind::LParen {
                                self.advance();
                                while self.cur.kind != TokKind::RParen
                                    && self.cur.kind != TokKind::Eof
                                {
                                    if self.cur.kind == TokKind::StringLit {
                                        let s = Self::strip_quotes(&self.cur.text);
                                        if !s.is_empty() {
                                            attrs.no_sanitize.push(s);
                                        }
                                        self.advance();
                                    } else {
                                        self.advance();
                                    }
                                    if self.cur.kind == TokKind::Comma {
                                        self.advance();
                                    }
                                }
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                }
                            }
                        } else {
                            attrs.no_sanitize.push(name.clone());
                            self.advance();
                        }
                    },
                    // `noinstr` 展开成 `__attribute__((__no_sanitize_coverage__))`
                    // （include/linux/compiler-gcc.h）。内核靠它把中断入口那一段
                    // 「preempt_count 还没更新」的代码排除在 KCOV 之外；丢掉这个
                    // 属性，`__sanitizer_cov_trace_pc` 就会在硬中断里、按任务上下文
                    // 记账，KCOV 自检（`kcov_mode` 已开但 area 未建）当场空指针。
                    "no_sanitize_coverage" => {
                        attrs.no_sanitize.push("coverage".to_string());
                        self.advance();
                    },
                    "target_clones" => {
                        // __attribute__((target_clones("default,avx2,avx512f")))
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                if self.cur.kind == TokKind::StringLit {
                                    let s = Self::strip_quotes(&self.cur.text);
                                    if !s.is_empty() {
                                        // split by comma
                                        for part in s.split(',') {
                                            let part = part.trim();
                                            if !part.is_empty() {
                                                attrs.target_clones.push(part.to_string());
                                            }
                                        }
                                    }
                                    self.advance();
                                } else {
                                    self.advance();
                                }
                                if self.cur.kind == TokKind::Comma {
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "copy" => {
                        // __attribute__((copy("fn"))) — 函数/变量符号别名
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(s) = self.parse_concatenated_string_lit() {
                                attrs.copy_fn = Some(s);
                            } else if self.cur.kind == TokKind::Ident {
                                attrs.copy_fn = Some(self.cur.text.clone().to_string());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "returns_nonnull" => {
                        attrs.returns_nonnull = true;
                        self.advance();
                        // optional (): __attribute__((returns_nonnull))
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                    "nonnull" => {
                        self.advance();
                        let mut indices = Vec::new();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                if let Some(index) = self.attr_uint_arg() {
                                    if index > 0 {
                                        indices.push(index as usize - 1);
                                    }
                                }
                                if self.cur.kind == TokKind::Comma {
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                        match &mut attrs.nonnull_params {
                            Some(current) if current.is_empty() => {},
                            Some(current) if indices.is_empty() => *current = Vec::new(),
                            Some(current) => current.append(&mut indices),
                            None => attrs.nonnull_params = Some(indices),
                        }
                    },
                    "retain" => {
                        attrs.is_retain = true;
                        self.advance();
                    },
                    "used" => {
                        attrs.is_used = true;
                        self.advance();
                    },
                    "flatten" => {
                        attrs.is_flatten = true;
                        self.advance();
                    },
                    "error" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(msg) = self.parse_concatenated_string_lit() {
                                attrs.error_msg = Some(msg);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "warning" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(msg) = self.parse_concatenated_string_lit() {
                                attrs.warning_msg = Some(msg);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "deprecated" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(msg) = self.parse_concatenated_string_lit() {
                                attrs.deprecated_msg = Some(msg);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "ifunc" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(resolver) = self.parse_concatenated_string_lit() {
                                attrs.ifunc_resolver = Some(resolver);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "asm_output" | "__asm_output__" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if let Some(tmpl) = self.parse_concatenated_string_lit() {
                                attrs.asm_output_template = Some(tmpl);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    "vector_size" | "__vector_size__" => {
                        self.advance(); // vector_size
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                                            // 支持常量表达式: vector_size(8 * sizeof(int))
                            if let Some(e) = self.parse_expr_bp(2) {
                                if let Ok(v) = crate::const_eval::eval(&e) {
                                    attrs.vector_size = Some(v as usize);
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            } // )
                        }
                    },
                    // __attribute__((naked)): 不生成 prologue/epilogue
                    "naked" => {
                        attrs.is_naked = true;
                        self.advance();
                    },
                    // __attribute__((may_alias)): 类型属性，禁用 TBAA
                    "may_alias" | "__may_alias__" => {
                        attrs.may_alias = true;
                        self.advance();
                    },
                    // __attribute__((packed/__packed__))
                    "packed" => {
                        attrs.is_packed = true;
                        self.advance();
                    },
                    // __attribute__((scalar_storage_order("big-endian"|"little-endian")))
                    "scalar_storage_order" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                            if let Some(order) = self.parse_concatenated_string_lit() {
                                attrs.scalar_storage_order = Some(order);
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((tls_model("model")))
                    // TLS 访问模型: "global-dynamic", "local-dynamic",
                    // "initial-exec", "local-exec"
                    "tls_model" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                            if self.cur.kind == TokKind::StringLit {
                                attrs.tls_model = Some(Self::decode_string_literal(&self.cur.text));
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance(); // )
                            }
                        }
                    },
                    // CUDA/HIP 属性拼写 (__attribute__((global)) 等形式):
                    // 只在 -fcuda / -fhip 时生效, 否则按未知属性跳过
                    "global" | "device" | "host" if self.opts.cuda || self.opts.hip => {
                        match name.as_str() {
                            "global" => attrs.is_global = true,
                            "device" => attrs.is_device = true,
                            _ => attrs.is_host = true,
                        }
                        self.advance();
                    },
                    // __attribute__((hot)): 热函数, 放入 .text.hot 段
                    "hot" => {
                        attrs.is_hot = true;
                        self.advance();
                    },
                    // __attribute__((pure)): 无副作用函数
                    "pure" => {
                        attrs.is_pure = true;
                        self.advance();
                    },
                    // __attribute__((const)): 纯函数 (不读全局内存)
                    "const" => {
                        attrs.is_const_attr = true;
                        self.advance();
                    },
                    // __attribute__((returns_twice)) / __returns_twice__:
                    // 可多次返回 (setjmp/vfork/getcontext 等)。两种拼写都要认:
                    // glibc 头在 __GNUC__>=11 时给 _setjmp 打的是 __returns_twice__
                    // (带双下划线), 只认裸名会让该属性静默失效。
                    "returns_twice" | "__returns_twice__" => {
                        attrs.returns_twice = true;
                        self.advance();
                    },
                    // __attribute__((no_instrument_function)):
                    // 禁止 profiling/fuzzer 插桩
                    "no_instrument_function" => {
                        attrs.no_instrument = true;
                        self.advance();
                    },
                    // 以下属性仅解析消费, 无 codegen 效果:
                    // noclone / noipa / nocf_check
                    "noclone" | "noipa" | "nocf_check" => {
                        self.advance();
                    },
                    // __attribute__((malloc)) 或 __attribute__((malloc (dealloc, argno))):
                    // 返回指针不别名已有内存; GCC11+ 支持带释放函数参数
                    "malloc" => {
                        attrs.is_malloc = true;
                        self.advance();
                        // 解析可选的 (dealloc_fn, argno) 参数
                        if self.cur.kind == TokKind::LParen {
                            self.advance(); // (
                                            // 第一个参数: 释放函数名 (标识符)
                            if self.cur.kind == TokKind::Ident || self.cur.kind == TokKind::Star
                            // 容错
                            {
                                attrs.malloc_dealloc = Some(self.cur.text.clone().to_string());
                                self.advance();
                            }
                            // 第二个参数: 参数序号 (数字)
                            if self.cur.kind == TokKind::Comma {
                                self.advance(); // ,
                                if self.cur.kind == TokKind::Number {
                                    attrs.malloc_dealloc_argno = Some(self.int_lit_here() as u32);
                                    self.advance();
                                }
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance(); // )
                            }
                        }
                    },
                    // __attribute__((alloc_size(N[,M]))): 分配大小参数索引
                    "alloc_size" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            let mut idx1 = 0u32;
                            let mut idx2: Option<u32> = None;
                            if self.cur.kind == TokKind::Number {
                                idx1 = self.int_lit_here() as u32;
                                self.advance();
                            }
                            if self.cur.kind == TokKind::Comma {
                                self.advance();
                                if self.cur.kind == TokKind::Number {
                                    idx2 = Some(self.int_lit_here() as u32);
                                    self.advance();
                                }
                            }
                            attrs.alloc_size = Some((idx1, idx2));
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((assume_aligned(N))): 返回指针对齐
                    // N can be a number, sizeof(type), __alignof__(type),
                    // or a simple arithmetic expression of these.
                    "assume_aligned" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            attrs.assume_aligned = self.parse_aligned_value();
                            // skip to closing RParen
                            while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof
                            {
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((warn_unused_result))
                    "warn_unused_result" => {
                        attrs.warn_unused_result = true;
                        self.advance();
                    },
                    // __attribute__((sentinel)): 可变参需 NULL 结尾
                    "sentinel" => {
                        attrs.is_sentinel = true;
                        self.advance();
                        // optional (N) argument
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                    // __attribute__((format_arg(N)))
                    "format_arg" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            if self.cur.kind == TokKind::Number {
                                attrs.format_arg_idx = Some(self.int_lit_here() as u32);
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    // __attribute__((transparent_union)): struct 字段
                    // 作为透明联合处理
                    "transparent_union" => {
                        attrs.transparent_union = true;
                        self.advance();
                    },
                    // __attribute__((externally_visible)): 阻止 LTO
                    // 将符号转为 hidden visibility
                    "externally_visible" => {
                        attrs.externally_visible = true;
                        self.advance();
                    },
                    // 以下属性仅消费, 无 codegen 效果:
                    "no_reorder" | "no_split_stack" => {
                        self.advance();
                    },
                    "optimize" | "patchable_function_entry" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                    // __attribute__((mode(__DI__))): 类型模式映射
                    "mode" | "__mode__" => {
                        self.advance();
                        if self.cur.kind == TokKind::LParen {
                            self.advance();
                            // 模式名可以是 __DI__/DI 等标识符
                            if self.cur.kind == TokKind::Ident {
                                attrs.mode_name = Some(self.cur.text.trim_matches('_').to_string());
                                self.advance();
                            }
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                        }
                    },
                    _ => {
                        self.advance();
                        // 跳过未知属性的完整参数列表，不能把其内部右括号
                        // 误当成 __attribute__((...)) 的结束。
                        if self.cur.kind == TokKind::LParen {
                            let mut depth = 0i32;
                            loop {
                                if self.cur.kind == TokKind::LParen {
                                    depth += 1;
                                } else if self.cur.kind == TokKind::RParen {
                                    depth -= 1;
                                    self.advance();
                                    if depth == 0 {
                                        break;
                                    }
                                    continue;
                                }
                                self.advance();
                                if self.cur.kind == TokKind::Eof {
                                    break;
                                }
                            }
                        }
                    },
                }
                if self.cur.kind == TokKind::Comma {
                    self.advance();
                }
            }
            if self.cur.kind == TokKind::RParen {
                self.advance();
            } // )
            if self.cur.kind == TokKind::RParen {
                self.advance();
            } // )
        }
        attrs
    }
    /// 合并两组属性 (b 覆盖 a 中的同名字段)
    fn merge_attrs(a: ParsedAttrs, b: ParsedAttrs) -> ParsedAttrs {
        let mut r = a;
        r.merge(b);
        r
    }
    /// 解析 C23 标准属性 `[[...]]`：提取语义效果而非静默跳过。
    ///
    /// 支持两种形式：
    /// * 无命名空间：`[[deprecated("msg")]]`、`[[fallthrough]]`、`[[nodiscard]]`、
    ///   `[[maybe_unused]]`、`[[noreturn]]`、`[[unsequenced]]`、`[[reproducible]]`；
    /// * `gnu::` 命名空间：`[[gnu::always_inline]]`、`[[gnu::packed]]`、
    ///   `[[gnu::aligned(16)]]`、`[[gnu::section(".x")]]` 等，映射到与
    ///   `__attribute__((...))` 相同的字段（见 `apply_gnu_std_attribute`）；
    ///   也接受 `[[using gnu: noreturn, packed]]` 这一形。
    ///
    /// 一条 `[[...]]` 里可以有**多条**属性（顶层逗号分隔）—— 旧实现整串当一个名字比
    /// 字符串，`[[deprecated, nodiscard]]` 只生效第一条，现在逐条应用。
    /// 无命名空间的未知属性交 `W0505`（gcc 对未知标准属性同样是 warning）；
    /// `gnu::` 的未知名字静默接受 —— GNU 属性集远超 dcc 的实现范围，逐名告警只会
    /// 淹掉真问题。
    fn parse_std_attributes(&mut self) {
        while self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
            let attr_span = self.cur.span.clone();
            self.advance(); // [
            self.advance(); // [
                            // 收集属性内容
            let mut attr_text = String::new();
            let mut depth = 2i32;
            while depth > 0 && self.cur.kind != TokKind::Eof {
                if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                    depth += 2;
                    self.advance();
                    self.advance();
                    continue;
                }
                if self.cur.kind == TokKind::RBracket && self.peek.kind == TokKind::RBracket {
                    depth -= 2;
                    if depth == 0 {
                        self.advance(); // ]
                        break;
                    }
                    self.advance();
                    self.advance();
                    continue;
                }
                if !attr_text.is_empty() || self.cur.kind != TokKind::Comma {
                    attr_text.push_str(&self.cur.text);
                    attr_text.push(' ');
                }
                self.advance();
            }
            if self.cur.kind == TokKind::RBracket {
                self.advance(); // ]
            }
            // 逐条应用：`[[a, b]]` 是两条属性，不是一条名字叫 "a , b" 的属性。
            let mut applied = ParsedAttrs::default();
            let mut using_ns: Option<String> = None;
            for raw in Self::split_std_attr_list(attr_text.trim()) {
                let mut entry = raw.trim();
                if let Some(rest) = entry.strip_prefix("using") {
                    // `[[using gnu: noreturn, packed]]`：冒号前是命名空间，冒号后是首条属性。
                    if let Some((ns, first)) = rest.split_once(':') {
                        using_ns = Some(ns.trim().to_string());
                        entry = first.trim();
                    }
                }
                if entry.is_empty() {
                    continue;
                }
                let (ns, body) = Self::split_std_attr_ns(entry);
                let ns = ns.or(using_ns.as_deref());
                self.apply_std_attribute(&mut applied, ns, body, &attr_span);
            }
            // 立即作用到本条声明，并**过账**到 `std_attr_tail`：`parse_decl` 在
            // `parse_attributes()` 之后会 `decl_attrs = default()` 清掉上一条声明的残值，
            // 那一步会把这里刚写下的效果一起抹掉，所以清完账要按这笔过账补回。
            self.std_attr_tail.merge(applied.clone());
            self.decl_attrs.merge(applied);
        }
    }

    /// 把 `[[...]]` 内部按**顶层**逗号切开：括号内、字符串内的逗号不切
    /// （`[[gnu::format(printf, 1, 2)]]` 是一条属性）。
    fn split_std_attr_list(text: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut depth = 0i32;
        let mut in_str = false;
        let mut escaped = false;
        for ch in text.chars() {
            if in_str {
                cur.push(ch);
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_str = false;
                }
                continue;
            }
            match ch {
                '"' => {
                    in_str = true;
                    cur.push(ch);
                },
                '(' => {
                    depth += 1;
                    cur.push(ch);
                },
                ')' => {
                    depth -= 1;
                    cur.push(ch);
                },
                ',' if depth == 0 => {
                    let t = cur.trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                    cur.clear();
                },
                _ => cur.push(ch),
            }
        }
        let t = cur.trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
        out
    }

    /// 切出命名空间：`gnu :: always_inline` → `(Some("gnu"), "always_inline")`。
    /// 收集期逐 token 串接，`::` 被写成 `: :`（两个冒号 token 各带一个空格），
    /// 所以两种写法都要认。
    fn split_std_attr_ns(entry: &str) -> (Option<&str>, &str) {
        if let Some(i) = entry.find("::") {
            return (Some(entry[..i].trim()), entry[i + 2..].trim());
        }
        if let Some(i) = entry.find(": :") {
            return (Some(entry[..i].trim()), entry[i + 3..].trim());
        }
        (None, entry.trim())
    }

    /// 拆出属性名与括号参数文本（参数内部空格由 token 串接带入）。
    fn std_attr_head(entry: &str) -> (&str, Option<&str>) {
        match entry.find('(') {
            Some(i) => {
                let close = entry.rfind(')').unwrap_or(entry.len());
                let args = if close > i { &entry[i + 1..close] } else { "" };
                (entry[..i].trim(), Some(args.trim()))
            },
            None => (entry, None),
        }
    }

    /// 从参数文本里取第一个字符串字面量的内容（`section("x")` / `deprecated("m")`）。
    fn std_attr_string_arg(args: Option<&str>) -> Option<String> {
        let args = args?;
        let start = args.find('"')?;
        let end = args.rfind('"')?;
        if end > start {
            Some(args[start + 1..end].to_string())
        } else {
            None
        }
    }

    /// 从参数文本里取十进制整数（`aligned(16)` / `vector_size(32)`）。
    /// 只认纯数字字面量：表达式形式（`aligned(2*sizeof(int))`）留给
    /// `__attribute__` 路径，这里保底不动，绝不把表达式误读成一个数。
    fn std_attr_int_arg(args: Option<&str>) -> Option<usize> {
        let a = args?.trim();
        let digits: String = a.chars().filter(|c| !c.is_whitespace()).collect();
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        digits.parse::<usize>().ok()
    }

    /// 应用一条 `[[...]]` 属性。`ns` 为 `None` 表示无命名空间（C23 标准属性）。
    /// 效果写进 `target` 而不是 `self.decl_attrs`：调用方要能把这批效果既作用到
    /// 本条声明、又过账到 `std_attr_tail`（见 `parse_std_attributes` 的注释）。
    fn apply_std_attribute(
        &mut self,
        target: &mut ParsedAttrs,
        ns: Option<&str>,
        entry: &str,
        span: &Span,
    ) {
        let (name, args) = Self::std_attr_head(entry);
        if name.is_empty() {
            return;
        }
        let gnu_ns = ns.is_some();
        match name {
            "deprecated" => {
                // [[deprecated]] / [[deprecated("msg")]]
                let msg = Self::std_attr_string_arg(args).unwrap_or_default();
                let msg = if msg.is_empty() { "deprecated".to_string() } else { msg };
                target.deprecated_msg = Some(msg);
            },
            // [[fallthrough]]: 标记 switch case 有意贯穿（`check_implicit_fallthrough` 读它）
            "fallthrough" => target.is_fallthrough = true,
            // [[nodiscard]]: 返回值不应被忽略，调用结果被丢弃时发射警告
            "nodiscard" => target.is_nodiscard = true,
            // [[maybe_unused]]: 抑制未使用警告
            "maybe_unused" => target.is_unused = true,
            // [[noreturn]]: 函数不返回
            "noreturn" => target.is_noreturn = true,
            // C23 函数无副作用 / 结果仅依赖参数 ⇒ 等价 always_inline 提示
            "unsequenced" | "reproducible" => target.is_always_inline = true,
            // gnu:: 命名空间下的其余名字映射到 __attribute__ 的同一批字段
            _ if gnu_ns => self.apply_gnu_std_attribute(target, name, args),
            // 无命名空间的未知属性：gcc 交 `'<name>' attribute directive ignored`
            _ => {
                self.diags.push(
                    Diagnostic::warn(
                        "W0505",
                        format!("'{}' attribute directive ignored", name),
                        span.clone(),
                    )
                    .with_hint(
                        "C23 only defines a fixed set of attributes; use `__attribute__` for \
                         implementation extensions"
                            .to_string(),
                    ),
                );
            },
        }
    }

    /// `[[gnu::name]]` → `__attribute__((name))` 的字段映射。
    /// 未列出的名字静默接受（GCC 的 GNU 属性集远大于本实现，逐名告警无意义）。
    fn apply_gnu_std_attribute(
        &mut self,
        target: &mut ParsedAttrs,
        name: &str,
        args: Option<&str>,
    ) {
        match name {
            "always_inline" => target.is_always_inline = true,
            "noinline" => target.is_noinline = true,
            "noreturn" => target.is_noreturn = true,
            "unused" | "maybe_unused" => target.is_unused = true,
            "used" => target.is_used = true,
            "packed" => target.is_packed = true,
            "may_alias" => target.may_alias = true,
            "transparent_union" => target.transparent_union = true,
            "weak" => target.is_weak = true,
            "hot" => target.is_hot = true,
            "cold" => target.is_cold = true,
            "naked" => target.is_naked = true,
            "pure" => target.is_pure = true,
            "const" => target.is_const_attr = true,
            "malloc" => target.is_malloc = true,
            "returns_nonnull" => target.returns_nonnull = true,
            "warn_unused_result" => target.warn_unused_result = true,
            "retain" => target.is_retain = true,
            "flatten" => target.is_flatten = true,
            "no_instrument_function" => target.no_instrument = true,
            "constructor" => target.is_constructor = true,
            "destructor" => target.is_destructor = true,
            "aligned" => {
                // `[[gnu::aligned(16)]]`；不带参数是「按目标最大对齐」，与
                // `__attribute__((aligned))` 一样记 16。
                target.alignment = Some(Self::std_attr_int_arg(args).unwrap_or(16));
            },
            "vector_size" => {
                if let Some(n) = Self::std_attr_int_arg(args) {
                    target.vector_size = Some(n);
                }
            },
            "section" => {
                if let Some(s) = Self::std_attr_string_arg(args) {
                    target.section = Some(s);
                }
            },
            "visibility" => {
                if let Some(v) = Self::std_attr_string_arg(args) {
                    target.visibility = Some(v);
                }
            },
            "cleanup" => {
                if let Some(a) = args {
                    let a = a.trim();
                    if !a.is_empty() && a.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        target.cleanup_fn = Some(a.to_string());
                    }
                }
            },
            // 其余 GNU 名字（format/alloc_size/target_clones/ifunc/...）：
            // 这些属性带复杂参数，本入口没有 token 流可回放，静默接受不改语义。
            _ => {},
        }
    }

    /// 剥离 __asm__("label"): GNU asm 标签, 不影响代码生成
    /// C23 `constexpr` 初值检查（6.7.1：initializer must be a constant expression）。
    /// 返回 `Some((消息, hint))` 表示不合法，条目错就报，不静默放行。
    ///
    /// 三档判据（与宿主 gcc 逐形对齐）：
    /// * **聚合初始化列表** `{...}`：逐元素问 —— `constexpr struct S s = {1};` 合法，
    ///   `{f()}` 交 `initializer element is not constant`。旧实现把整个 `InitList`
    ///   丢给 `eval_full`，于是一枚全常量的聚合初值也被误拒（假收非法程序的反向错误）；
    /// * **指针**：C23 只许空指针初值 ⇒ `constexpr int *p = &g;` / `= (int*)16` 交
    ///   `‘constexpr’ pointer initializer is not null`；
    /// * **其余**：`eval_full` 折得出就合法（整数/浮点/枚举/字符串地址皆然）。
    fn constexpr_init_violation(
        init: &Expr,
        ty: &Type,
        fenv: bool,
    ) -> Option<(&'static str, &'static str)> {
        if let Expr::InitList { inits, .. } = init {
            for item in inits {
                let e = match item {
                    InitItem::Expr(e) => e,
                    InitItem::Designated { value, .. } => value,
                };
                if let Some(v) = Self::constexpr_init_violation(e, ty, fenv) {
                    return Some(v);
                }
            }
            return None;
        }
        if matches!(ty, Type::Ptr(_)) {
            return match const_eval::eval_full(init, fenv) {
                Ok(crate::const_eval::ConstValue::Int(0)) => None,
                Ok(_) => Some((
                    "\u{2018}constexpr\u{2019} pointer initializer is not null",
                    "a constexpr pointer may only be initialized with a null pointer constant",
                )),
                Err(_) => Some((
                    "initializer element is not constant",
                    "C23 constexpr variables must be initialized with a constant expression",
                )),
            };
        }
        match const_eval::eval_full(init, fenv) {
            Ok(_) => None,
            Err(_) => Some((
                "constexpr variable requires constant initializer",
                "C23 constexpr variables must be initialized with a constant expression",
            )),
        }
    }

    fn skip_asm_label(&mut self) -> Option<String> {
        if self.cur.kind == TokKind::Ident
            && (self.cur.text == "__asm__" || self.cur.text == "__asm" || self.cur.text == "asm")
            && self.peek.kind == TokKind::LParen
        {
            self.advance(); // asm
            self.advance(); // (
            let mut label = String::new();
            while self.cur.kind == TokKind::StringLit {
                label.push_str(&Self::decode_string_literal(&self.cur.text));
                self.advance();
            }
            if label.is_empty() {
                if self.cur.kind == TokKind::Ident {
                    // 宏尚未展开为字符串: asm(__ASM_FORM_RAW) / asm(rsp)
                    label = self.cur.text.clone().to_string();
                    self.advance();
                } else {
                    // 复杂实参 (如 __stringify(rsp)): 跳过平衡括号
                    let mut depth = 1i32;
                    while depth > 0 && self.cur.kind != TokKind::Eof {
                        if self.cur.kind == TokKind::LParen {
                            depth += 1;
                        }
                        if self.cur.kind == TokKind::RParen {
                            depth -= 1;
                            if depth == 0 {
                                self.advance();
                                break;
                            }
                        }
                        self.advance();
                    }
                }
            }
            if self.cur.kind == TokKind::RParen {
                self.advance();
            }
            return Some(label);
        }
        None
    }

    fn skip_post_decl_modifiers(&mut self) -> ParsedAttrs {
        let mut attrs = ParsedAttrs::default();
        loop {
            if let Some(label) = self.skip_asm_label() {
                attrs.asm_label = Some(label);
                continue;
            }
            if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                attrs = Self::merge_attrs(attrs, self.parse_attributes());
                continue;
            }
            break;
        }
        attrs
    }

    /// 🔴 `D828`：「这一枚名字在本处**声明过没有**」那一问的唯一读者。名册就是解析器自己一路记着的那几本
    /// （`locals` 是按块推入弹出的作用域链、`globals` 只装**已见过**的文件作用域声明 ⇒ 两本天然按位置答，
    /// 实测 gcc 那一侧 `int v = T2; typedef int T2;` 与 `void f(void){ g2 = x; int x; }` 都算未声明）。
    /// tag（`struct_defs`/`enum_defs`）**故意不在这里**：C 里 tag 名不是值（实测
    /// `struct S {int a;}; int v = S;` gcc 交 `‘S’ undeclared here (not in a function)`）。
    /// 与 🟢 `D805` 的隐式函数声明闸共用这一座（同一份名册、别各算一遍）。
    fn d828_declared(&self, name: &str) -> bool {
        self.locals.contains_key(name)
            || self.globals.contains_key(name)
            || self.typedefs.contains_key(name)
            || self.enum_consts.contains_key(name)
            || self.d828_proto_params.contains(name)
    }

    /// 🔴 `D828` 的发射位：未声明标识符那一问。实测宿主 gcc 15.3.0 在 `-std=gnu23`/`-std=gnu89`/
    /// `-fpermissive` **三组同判**（硬错、`rc=1` 不落产物、不是 permerror）：
    ///   * 函数体位 ⇒ `error: ‘X’ undeclared (first use in this function)`，落在**那一枚名字自己的** `(行:列)`；
    ///     每函数每名一句；本 TU **第一枚函数体内**的报句后面伴一句
    ///     `note: each undeclared identifier is reported only once for each function it appears in`（同位）；
    ///   * 文件作用域位 ⇒ `error: ‘X’ undeclared here (not in a function)`，每名一句、**永不伴那枚 note**，
    ///     并且那枚名字从此在全 TU 不再报（实测 `int v = zz; int f(void){ return zz; }` 只一句）。
    /// 调用位（名字后面紧跟 `(`）不在这里答 —— 那是 🟢 `D805` 的隐式声明那一问。
    /// 一句一抄本：两臂只差括号里那半句上下文 ⇒ 一座一码（`E1156`），不各写一遍 `push`。
    fn d828_ask(&mut self, name: &str, sp: &Span) {
        if self.d828_declared(name) || self.d828_poisoned.contains(name) {
            return;
        }
        let msg = if self.in_function {
            if !self.d828_func_reported.insert(name.to_string()) {
                return;
            }
            format!("‘{name}’ undeclared (first use in this function)")
        } else {
            self.d828_poisoned.insert(name.to_string());
            format!("‘{name}’ undeclared here (not in a function)")
        };
        let in_body = self.in_function;
        self.diags.push(Diagnostic::err("E1156", msg, sp.clone()));
        if in_body && !self.d828_note_spent {
            self.d828_note_spent = true;
            self.diags.push(Diagnostic::note(
                "N0001",
                "each undeclared identifier is reported only once for each function it appears in",
                sp.clone(),
            ));
        }
    }

    fn note_implicit_function_call(&mut self, name: &Ident) -> bool {
        // 调用位多一道闸：intrinsic 那一族（`__builtin_*`/`__atomic_*`/`__sync_*`/`__compiletime_assert_*`）
        // 本来就**可调用**，不该按隐式声明答（🟢 `D851` 的第一臂）。值位没这道闸（实测
        // `int f(void){ return __builtin_va_arg_marker; }` gcc 照交 `undeclared`）。
        if self.d828_declared(&name.name) || is_intrinsic_callee(&name.name) {
            return false;
        }
        self.d805_emit_implicit_function_decl(&name.name, &name.span);
        true
    }

    /// 🔴 `D805`：隐式函数声明那一问的**唯一发射位**。实测 gcc 15.3.0 在 `-std=gnu11`/`-std=gnu17`/
    /// `-std=gnu23`/裸档**四组同判**：`error: implicit declaration of function ‘X’
    /// [-Wimplicit-function-declaration]`、`rc=1` 不落产物；只有 `-fpermissive` 才把同一句降回
    /// warning 且 `rc=0` 落产物（`.work_tmp/st_d805/ruler.py` 十一形 × 五组旗）。
    /// ⇒ 档位跟 🟢 `D721`/`D838`/`D842`/`D845`/`D846` 同一族规则（跟 `permissive` 分岔），
    /// **不跟 GNU 档**：修前正是 `src/driver.rs` 那道闸把 `Gnu99`/`Gnu11`/`Gnu17`/`Gnu23` 也算成「放过」⇒ 假收；
    /// 本站按实测把它收窄到 C89/GNU89 两档（那两档 gcc 一句不交，见下面那一臂）。
    fn d805_emit_implicit_function_decl(&mut self, name: &str, sp: &Span) {
        let msg =
            format!("implicit declaration of function ‘{name}’ [-Wimplicit-function-declaration]");
        // 🔴 `D805` 的另一臂：C89/GNU89 那一档语言本身允许隐式声明 ⇒ gcc **一句不交**、`rc=0` 落产物
        // （实测 `-std=gnu89`/`-std=c89`/`-std=iso9899:1990` 三档同判）。修前本站在那一档交一枚 `W1000`
        // ⇒ 同侧多一句（不是红线），本站一并按实测改成静默。
        if self.opts.allow_implicit_function_decl && !self.opts.permissive {
            return;
        }
        // 🔴 `-Wno-implicit-function-declaration` 那一臂：宿主 gcc 实测把它关成**零句**且 `rc=0`
        // （`gcc -std=gnu11 -Wno-implicit-function-declaration -c` 无输出），不是降成 warning。
        // 排在 `permissive` 之前 —— 开关是「关掉这一问」，不是「降一档」。
        if self.opts.suppress_implicit_function_decl {
            return;
        }
        if self.opts.permissive {
            self.diags.push(Diagnostic::warn("W1000", msg, sp.clone()));
        } else {
            self.diags.push(Diagnostic::err("E0017", msg, sp.clone()));
        }
    }

    /// 🔴 `D851` 的反面那一闸：隐式声明进来的那枚名字在 gcc 眼里就是 `int ()`（C11 6.3.2.2「assumed to
    /// return int」）⇒ **可调用**，不许问 `called object …` 那一句。实测宿主 gcc 15.3.0：
    /// `int main(void){ return undef_fn(1); }` 在 `-std=gnu23 -fpermissive` 与 `-std=gnu89` 两支都
    /// `rc=0` 且落产物；不给这一枚 callee 打函数类型时本站交 `called object ‘undef_fn’ is not a
    /// function or function pointer` 且 `rc=1` 不落产物 ⇒ 那是本枚改坏的过拒，不是既存的。
    /// 只在 `note_implicit_function_call` 认下来（名字不在任何名册里）那一支打：`int x; x(1);` 那一族的
    /// 名字在 `locals` 里、登记的是对象类型 ⇒ 不打，照旧问那一句。
    /// 🔴 `D742`：C23 `constexpr` 变量**隐含 `const`**，可这一臂写在 `parse_type_mode` 之前，而后者每次解析
    /// 类型说明符都把 `spec_quals` 洗成 `NONE`（那是「限定符只在本条声明里有效」那一族规矩，见
    /// `src/parser.rs` 的 `parse_type_mode` 开头）⇒ CONST 到 VarDecl 落账时已经没了：实测
    /// `constexpr int c = 7; int v = c;` 宿主 gcc 15.3.0 `rc=0` 落产物，而只看 `spec_quals` 时本站交
    /// `E1006 initializer element is not constant` 且不落产物 ⇒ 那是本枚改坏的多拒。这座把「本条声明是
    /// constexpr」补成一枚 CONST（十一处 VarDecl 的 `quals` 同一个读者）。
    fn d742_decl_quals(&self) -> QualifierFlags {
        self.d742_decl_quals_with(self.decl_attrs.is_constexpr)
    }

    /// 同一座，只是 `constexpr` 那一枚旗从**本条声明自己的**那份 `ParsedAttrs` 快照读
    /// （`self.decl_attrs` 在声明符解析途中会被再洗一次，实测拿不到 ⇒ 读者自备快照）。
    fn d742_decl_quals_with(&self, is_constexpr: bool) -> QualifierFlags {
        self.d742_decl_quals_from(self.spec_quals, is_constexpr)
    }

    /// 同一座，只是那份 iso-C qual 的底子从外面递进来：`D1006` 那一臂在声明符解析途中
    /// 把 `self.spec_quals | self.decl_quals` 冻结成局部，读旗时成员已经洗过 ⇒ 自备底子，
    /// `constexpr` 那一枚 CONST 仍由本座统一补。
    fn d742_decl_quals_from(&self, base: QualifierFlags, is_constexpr: bool) -> QualifierFlags {
        let mut q = base.iso_c();
        if is_constexpr {
            q |= QualifierFlags::CONST;
        }
        q
    }

    fn d851_stamp_implicit_callee(callee: &mut Expr) {
        if let Expr::Ident { ty, .. } = callee {
            *ty = Type::Func(TyBox::new(Type::Int.into()), Vec::new());
        }
    }

    fn lookup_ident_type(&self, name: &str) -> Type {
        // 变量/函数/typedef 的登记类型同样是声明时的冻结副本, 可能带着当时的
        // 前向声明占位 (`struct S *tbl[4];` 早于 `struct S{...}`): 与
        // `type_of_member` 同源, 取出时按 `struct_defs` 的最新定义回填, 否则
        // `tbl[2]` 的元素步长取 0 (下标不乘元素大小)。
        if let Some(ty) = self.locals.get(name) {
            return self.resolve_type_latest_deep(ty);
        }
        if let Some(ty) = self.globals.get(name) {
            return self.resolve_type_latest_deep(ty);
        }
        if let Some(ty) = self.typedefs.get(name) {
            return self.resolve_type_latest_deep(ty);
        }
        int_t()
    }

    fn call_result_type(&self, callee: &Expr) -> Type {
        // 内置调用的返回类型宽度记账: 唯一真源是 `src/cpp/builtin_symbols.rs`
        // (D3 —— 原先这里是一份按名字枚举的巨型 match, 与 C++ 侧的内置
        // 原型表各写一遍且无交叉校验)。表答不了才落到下面的特判。
        if let Expr::Ident { name, .. } = callee {
            if let Some(ty) = crate::cpp::builtin_symbols::c_call_result_type(&name.name) {
                return ty;
            }
            // 复数族: 结果是**由名字后缀决定的** `_Complex T`, 不是签名层面的属性,
            // 所以内置符号表不建模它 (与 `__builtin_va_arg` 的"类型决定结果"同族)。
            if matches!(
                name.name.as_str(),
                "__builtin_cpow"
                    | "__builtin_cpowf"
                    | "__builtin_cpowl"
                    | "__builtin_cexpi"
                    | "__builtin_cexpif"
                    | "__builtin_cexpil"
                    | "__builtin_conj"
                    | "__builtin_conjf"
                    | "__builtin_conjl"
            ) {
                return Type::Complex(TyBox::new(if name.name.ends_with('l') {
                    Type::LongDouble.into()
                } else if name.name.ends_with('f') {
                    Type::Float.into()
                } else {
                    Type::Double.into()
                }));
            }
            // 向量操作: 结果元素类型依赖实参 (暂时按 int 记账, 与合一前一致)
            if matches!(name.name.as_str(), "__builtin_shufflevector" | "__builtin_convertvector") {
                return int_t();
            }
            // libm 数学内建的统一判据：`__builtin_<name>[f|l]` 的返回类型。
            // 这里覆盖的范围比下面的手写 match 宽得多（acos/exp2/nearbyint/
            // hypot/ldexp/cabs/cimag/csqrt/...）；手写 match 里已有的条目值
            // 与本表一致，谁先命中都得到同一结果。缺了这条判据时，未登记的
            // 数学内建会走 W1015「assuming int」，浮点结果被当整数搬运/截断
            // —— `tree-ssa/ldexp.c` 的 `ldexp` 就是因此静默算错。
            // 名字表与 codegen 的 libm 转发共用 `crate::libm_builtins`，
            // 不允许两边各写一份（曾经 fmod 只有一处登记，半程报错半程算错）。
            if let Some(t) = crate::libm_builtins::result_type(name.name.as_str()) {
                return t;
            }
            // fN/fNx 宽度后缀变体（`__builtin_inff16` / `__builtin_nanf32x` /
            // `__builtin_inff64x` / `__builtin_inff128` …）的返回类型按**同一张**
            // 后缀表程序化回答。漏这一臂时它们退化成 int：调用点会插一条
            // int→浮点转换，把 codegen 已经装进 xmm0/st(0) 的 ±Inf/NaN 位型
            // 覆写成整数垃圾 —— isinf 全宽度夹具的 7..14 / 27..34 全因此读 0
            // （`_Float16 h = __builtin_inff16();` 实测 h 是个栈地址数量级的值）。
            if let Some((stem, base)) = Self::float_builtin_suffix(name.name.as_str()) {
                // 常量家族（nan/nans/inf/huge_val）与所有 fN 版数学内建的
                // 返回宽度都由后缀决定。`__builtin_fabsf64` 等此前不在手写表里，
                // 退化成 int → `__typeof` 声明互相冲突且调用点多插 int→X 转换，
                // 把 libm 已装进 xmm0/st(0) 的浮点结果覆写成整数垃圾。
                if matches!(stem.as_str(), "nan" | "nans" | "inf" | "huge_val") {
                    return base;
                }
                let stem_name = format!("__builtin_{}", stem);
                if let Some(t) = crate::libm_builtins::result_type(&stem_name) {
                    // 整数返回族 (ilogb/lrint/llround/谓词) 的宽度与后缀无关；
                    // 其余实/复数返回取后缀表映射的类型。
                    if matches!(&t, Type::Int | Type::Long | Type::LongLong) {
                        return t;
                    }
                    if matches!(&t, Type::Complex(_)) {
                        return Type::Complex(TyBox::new(base.into()));
                    }
                    return base;
                }
            }
            match name.name.as_str() {
                "__builtin_fma" => return Type::Double,
                "__builtin_fmaf" => return Type::Float,
                "__builtin_fmal" => return Type::LongDouble,
                // NaN / 无穷常量内建: 返回对应宽度的实浮点。
                // 缺这些臂时 `callee.ty()` 对未声明内置退化成 int, 赋值处会多插
                // 一条 cvtsi2sd, 把内建已装进 xmm0 的位模式覆写成 (double)垃圾
                // —— `__builtin_inf()` / `__builtin_nan("")` 因此都产有限值
                // (n==n 为 1、i>1e308 为 0), iseqsig/nan 类测试随之 abort。
                // fN 后缀变体 (nanf32/inff64x/...) 已由上面的
                // `float_builtin_suffix` 程序化覆盖, 这里只补无后缀与传统 f/l。
                "__builtin_nan" | "__builtin_nans" | "__builtin_inf"
                | "__builtin_huge_val" => return Type::Double,
                "__builtin_nanf" | "__builtin_nansf" | "__builtin_inff"
                | "__builtin_huge_valf" => return Type::Float,
                "__builtin_nanl" | "__builtin_nansl" | "__builtin_infl"
                | "__builtin_huge_vall" => return Type::LongDouble,
                // 数学函数
                "__builtin_sqrtf" | "__builtin_ceilf" | "__builtin_floorf" |
                "__builtin_roundf" | "__builtin_truncf" |
                "__builtin_fminf" | "__builtin_fmaxf" => return Type::Float,
                "__builtin_sqrt" | "__builtin_ceil" | "__builtin_floor" |
                "__builtin_round" | "__builtin_trunc" |
                "__builtin_fmin" | "__builtin_fmax" => return Type::Double,
                "__builtin_sqrtl" | "__builtin_ceill" | "__builtin_floorl" |
                "__builtin_roundl" | "__builtin_truncl" |
                "__builtin_fminl" | "__builtin_fmaxl" |
                "__builtin_powl" | "__builtin_logl" | "__builtin_expl" |
                "__builtin_sinl" => return Type::LongDouble,
                "__builtin_pow" | "__builtin_powf" |
                "__builtin_powi" |
                "__builtin_log" | "__builtin_logf" |
                "__builtin_exp" | "__builtin_expf" |
                "__builtin_sin" | "__builtin_sinf" => return Type::Double,
                // __builtin_powif/powil: 整数指数幂的 float/long double 变体
                "__builtin_powif" => return Type::Float,
                "__builtin_powil" => return Type::LongDouble,
                // 复数函数
                "__builtin_cpow" | "__builtin_cpowf" | "__builtin_cpowl" |
                "__builtin_cexpi" | "__builtin_cexpif" | "__builtin_cexpil" |
                // __builtin_conj/conjf/conjl: 复数共轭, 返回同精度复数
                "__builtin_conj" | "__builtin_conjf" | "__builtin_conjl" => {
                    return Type::Complex(TyBox::new(
                        if name.name.ends_with('l') { Type::LongDouble.into() }
                        else if name.name.ends_with('f') { Type::Float.into() }
                        else { Type::Double.into() }
                    ))
                }
                // 内存/指针函数
                // 裸 `alloca` 与 `__builtin_alloca` 在 codegen 里是**同一条**拦截臂
                // （`special/builtins.rs` 的 `"__builtin_alloca" | "alloca"`），产出的
                // 是 64 位栈地址；类型账本若按 `int` 记，`int *p = alloca(n);` 在
                // `DCC_INT32` 下会多插 `movsxd`，把栈地址截成低 32 位（941202-1 段错误）。
                "alloca" | "__builtin_alloca" | "__builtin_alloca_with_align" |
                "__builtin_alloca_uninitialized" |
                // 透传指针的内建：codegen 直接把实参指针交付在结果寄存器里，
                // 类型账本必须也是指针，否则 `int *p = __builtin_preserve_access_index(&x)`
                // 在 `DCC_INT32` 下会多插 `movsxd` 把地址截成低 32 位（实测段错误）。
                "__builtin_extract_return_addr" | "__builtin_preserve_access_index" |
                "__builtin_memchr" | "__builtin_stack_save" | "__builtin_stack_restore" |
                // 分配器返回 void*: 缺这些臂会把返回值当 int, 指针高位被截掉
                // (pr52402: `char *p = __builtin_malloc(...)` 得 32 位残值)。
                "__builtin_malloc" | "__builtin_calloc" | "__builtin_realloc" |
                "__builtin_aligned_alloc" | "__builtin_assume_aligned" |
                "__builtin_apply_args" | "__builtin_apply" | "__builtin_return" => {
                    return Type::Ptr(TyBox::new(Type::Void.into()))
                }
                // __builtin_imaxabs 返回 intmax_t（x86_64 即 long）
                "__builtin_imaxabs" => return long_t(),
                // 返回 int 的 builtin
                "__builtin_va_arg_pack" | "__builtin_memcmp_eq" |
                "__builtin_setjmp" | "__builtin_clz" | "__builtin_ctz" |
                "__builtin_clzl" | "__builtin_ctzl" |
                "__builtin_clzll" | "__builtin_ctzll" |
                "__builtin_popcount" | "__builtin_popcountl" | "__builtin_popcountll" |
                "__builtin_ilogb" | "__builtin_ilogbf" | "__builtin_ilogbl" |
                "__builtin_iseqsig" | "__builtin_iseqsigf" | "__builtin_iseqsigl" |
                "__builtin_isinf_sign" | "__builtin_isinf_signf" |
                "__builtin_isinf_signl" | "__builtin_iscntrl" |
                "__builtin_add_overflow_p" | "__builtin_sub_overflow_p" |
                "__builtin_clzg" | "__builtin_ctzg" |
                "__builtin_va_arg_pack_len" |
                "__builtin___snprintf_chk" | "__builtin_memcmp" |
                "__builtin_strncmp" | "__builtin_strncasecmp" |
                "__builtin_ffs" | "__builtin_ffsl" | "__builtin_ffsll" |
                "__builtin_parity" | "__builtin_parityl" | "__builtin_parityll" |
                // C23 泛型奇偶校验：位宽随实参类型，返回 int。
                "__builtin_parityg" |
                "__builtin_clrsb" | "__builtin_clrsbl" | "__builtin_clrsbll" |
                "__builtin_printf" | "__builtin_fprintf" |
                "__builtin_snprintf" | "__builtin_vsnprintf" |
                "__builtin_sprintf" |
                "__builtin_abs" | "__builtin_labs" | "__builtin_llabs" |
                "__builtin_mul_overflow_p" |
                "__builtin_add_overflow" | "__builtin_sub_overflow" | "__builtin_mul_overflow" => {
                    return int_t()
                }
                // 返回 size_t 的 builtin
                // `__builtin_dynamic_object_size` 与 `__builtin_object_size` 同型：
                // 内核 `include/linux/compiler*.h` 里 `__compiletime_assert`/`__counted_by`
                // 系把它当 `size_t` 用（`arch/x86/coco/sev/core.c` 实测），漏列会让
                // 64 位结果被当 int 截断，且每次调用报一条 W1015。
                "__builtin_object_size" | "__builtin_dynamic_object_size" | "__builtin_strlen" => {
                    return Type::ULong
                }
                // 返回 uint32_t 的 CRC-32 续算族
                "__builtin_crc32_data8" | "__builtin_crc32_data16" | "__builtin_crc32_data32"
                | "__builtin_crc32_data64" => return Type::UInt,
                // 返回 float 的 builtin
                "__builtin_modff" | "__builtin_fmodf" |
                "__builtin_fabsf" |
                "__builtin_copysignf" => {
                    return Type::Float
                }
                // 返回 double 的 builtin
                "__builtin_copysign" | "__builtin_modf" |
                "__builtin_fabs" => {
                    return Type::Double
                }
                // 返回 long double 的 builtin
                "__builtin_modfl" | "__builtin_fmodl" |
                "__builtin_fabsl" |
                "__builtin_copysignl" => {
                    return Type::LongDouble
                }
                // 返回 void* 的 builtin
                "__builtin_memcpy" | "__builtin_memset" | "__builtin_memmove" |
                "__builtin_mempcpy" |
                "__builtin_return_address" | "__builtin_frame_address" |
                "__builtin_dwarf_cfa" => {
                    return Type::Ptr(TyBox::new(Type::Void.into()))
                }
                // 返回 char* 的 builtin
                "__builtin_strdup" | "__builtin_strndup" |
                "__builtin_stpncpy" | "__builtin_strncat" | "__builtin_strncpy" |
                "__builtin_strcat" |
                "__builtin_strcpy" | "__builtin_stpcpy" => {
                    return Type::Ptr(TyBox::new(Type::Char.into()))
                }
                // 返回 void 的 builtin (无返回值, 不需要警告)
                "__builtin_va_end" | "__builtin_clear_padding" |
                "__builtin___clear_cache" | "__builtin_abort" |
                "__builtin_exit" | "__builtin_unwind_init" | "__builtin_longjmp" |
                "__builtin_va_start" | "__builtin_c23_va_start" => return Type::Void,
                // 返回 long 的 builtin
                "__builtin_expect" => return Type::Long,
                // 返回 unsigned 的 builtin
                "__builtin_bswap16" | "__builtin_bswap32" => return Type::UInt,
                "__builtin_bswap64" => return Type::ULong,
                // GCC 14: uint128_t __builtin_bswap128 (uint128_t)
                "__builtin_bswap128" => return Type::UInt128,
                // Vector 操作 (返回类型依赖参数, 暂时返回 int)
                "__builtin_shufflevector" | "__builtin_convertvector" => return int_t(),
                _ => {}
            }
        }

        match callee.ty() {
            Type::Func(ret, _) => ret.base.clone(),
            Type::Ptr(inner) => match inner.into_qt().base {
                Type::Func(ret, _) => ret.base.clone(),
                ref other => other.clone(),
            },
            other => other,
        }
    }

    /// `__builtin_tgmath(funcs..., args...)` 的解析期分派。
    ///
    /// 候选函数占前缀（函数声明或 `__builtin_*` 数学名），尾部实参按
    /// “通常算术转换”合成选择类型（纯整型 → double）；再挑参数类型匹配的
    /// 候选，退化成普通调用。dcc 把 `_Float16/_Float32` 退化为 float、
    /// `_Float32x/_Float64` 退化为 double，同宽度的两个候选无法区分，
    /// 此时取列表中第一个同宽度者（GCC 的 `_FloatN` 精确定位测试依赖
    /// 原始类型拼写，这一层退化是已知边界）。
    fn lower_builtin_tgmath(&mut self, args: Vec<Expr>, sp: Span) -> Expr {
        // 1. 前缀候选: 函数类型 / `__builtin_*` 数学内建名。
        let mut nfunc = 0usize;
        while nfunc < args.len() {
            if Self::func_sig(&args[nfunc].ty()).is_some() {
                nfunc += 1;
                continue;
            }
            if let Expr::Ident { name, .. } = &args[nfunc] {
                if name.name.starts_with("__builtin_") {
                    nfunc += 1;
                    continue;
                }
            }
            break;
        }
        if nfunc == 0 || nfunc == args.len() {
            self.diags.push(Diagnostic::err(
                "E0018",
                "__builtin_tgmath needs leading function candidates and trailing arguments",
                sp.clone(),
            ));
            return Expr::Int {
                v: 0,
                span: sp,
                ty: int_t(),
            };
        }
        // 2. 选择类型: 尾部实参按算术转换合并; 纯整型落到 double。
        let (mut rank, mut cplx) = (0u8, false);
        for a in &args[nfunc..] {
            let (r, c) = Self::tgmath_class(&a.ty());
            rank = rank.max(r);
            cplx |= c;
        }
        if rank == 0 {
            rank = 2;
            cplx = false;
        }
        // 3. 候选匹配: 先按 (等级, 复数性), 再退到同等级, 最后 double。
        let mut chosen = None;
        let mut same_rank = None;
        let mut dbl = None;
        for i in 0..nfunc {
            let prm = Self::tgmath_candidate_param(&args[i]);
            if prm == (rank, cplx) {
                chosen = Some(i);
                break;
            }
            if prm.0 == rank && same_rank.is_none() {
                same_rank = Some(i);
            }
            if prm == (2, false) && dbl.is_none() {
                dbl = Some(i);
            }
        }
        let idx = chosen.or(same_rank).or(dbl).unwrap_or(0);
        let ret = Self::func_sig(&args[idx].ty())
            .map(|(r, _)| r)
            .unwrap_or_else(|| self.call_result_type(&args[idx]));
        Expr::Call {
            callee: Box::new(args[idx].clone()),
            args: args[nfunc..].to_vec(),
            span: sp,
            ty: ret,
        }
    }

    /// 函数类型 → (返回类型, 参数类型表)。
    fn func_sig(t: &Type) -> Option<(Type, Vec<QualType>)> {
        match t {
            Type::Func(ret, params) => Some((ret.base.clone(), params.clone())),
            Type::Ptr(inner) => match &inner.base {
                Type::Func(ret, params) => Some((ret.base.clone(), params.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    /// tgmath 候选取参类型: 函数声明取首参; 未声明的 `__builtin_*`
    /// 数学内建按名字后缀推（f→float, l→long double, fN/fNx→基础类型）。
    fn tgmath_candidate_param(e: &Expr) -> (u8, bool) {
        if let Some((_, params)) = Self::func_sig(&e.ty()) {
            if let Some(p) = params.first() {
                return Self::tgmath_class(&p.base);
            }
        }
        if let Expr::Ident { name, .. } = e {
            // fN/fNx 后缀先于裸 f/l 判断（f128 不能当成 f 后缀）。
            if let Some((_, base)) = Self::float_builtin_suffix(&name.name) {
                return Self::tgmath_class(&base);
            }
            let bare = name.name.strip_prefix("__builtin_").unwrap_or(&name.name);
            if bare.ends_with('f') && bare.len() > 1 {
                return (1, false);
            }
            if bare.ends_with('l') && bare.len() > 1 {
                return (3, false);
            }
        }
        (2, false)
    }

    /// (等级, 是否复数): 0=整型/指针, 1=float, 2=double, 3=long double, 4=binary128。
    fn tgmath_class(t: &Type) -> (u8, bool) {
        match t {
            Type::Float => (1, false),
            Type::Double => (2, false),
            Type::LongDouble => (3, false),
            Type::Float128 => (4, false),
            Type::Complex(inner) => {
                let (r, _) = Self::tgmath_class(&inner.base);
                (if r == 0 { 2 } else { r }, true)
            },
            Type::Imaginary(inner) => {
                let (r, _) = Self::tgmath_class(&inner.base);
                (if r == 0 { 2 } else { r }, true)
            },
            _ => (0, false),
        }
    }

    /// 扩展浮点 (_FloatN/_FloatNx) 内建的 fN/fNx 宽度后缀 → (stem, 降级基础浮点类型).
    /// 仅识别宽度后缀 (f16/f32/f32x/f64/f64x/f128/f128x), 不含传统 f/l 后缀
    /// (后者已由 `call_result_type` 的显式分支覆盖). 用于程序化解析 `__builtin_*`
    /// 返回类型与 libm 转发名, 避免为每个 fN 变体逐一枚举.
    fn float_builtin_suffix(name: &str) -> Option<(String, Type)> {
        let n = name.strip_prefix("__builtin_")?;
        // 'q' 后缀 = binary128（GCC 的 __builtin_nanq / __builtin_nansq /
        // __builtin_infq / __builtin_huge_valq，与 f128 变体同义）。
        // 只认 NaN/Inf 家族：其余 'q' 结尾的名字（如 __builtin_sqrtq）
        // 不是 GCC 内建，不能被当成 binary128 内建。
        if let Some(stem) = n.strip_suffix('q') {
            if matches!(stem, "nan" | "nans" | "inf" | "huge_val") {
                return Some((stem.to_string(), Type::Float128));
            }
            return None;
        }
        // 顺序敏感: 长后缀 (f32x/f64x/f128x) 必须先于其短前缀 (f32/f64/f128).
        let pairs: &[(&str, Type)] = &[
            ("f16", Type::Float),
            // _Float32x 在 x86-64 上是 binary64, 与 parse_type_mode 的
            // `_Float32x → Type::Double` 退化映射保持一致 (旧值 LongDouble
            // 会让 _Float32x 内建的返回类型/转发宽度全部错一档)。
            ("f32x", Type::Double),
            // f128/f128x = binary128 → 与 parse_type_mode 的
            // `_Float128/_Float128x/__float128 → Type::Float128` 保持一致。
            // 旧值 LongDouble 会让 `__builtin_nanf128` 只产出 8 字节 double
            // 位型 (高半是垃圾), 且 libm 转发落到 long double 通道。
            ("f128x", Type::Float128),
            ("f32", Type::Float),
            ("f64x", Type::LongDouble),
            ("f128", Type::Float128),
            ("f64", Type::Double),
        ];
        for (s, t) in pairs {
            if let Some(stem) = n.strip_suffix(s) {
                return Some((stem.to_string(), t.clone()));
            }
        }
        None
    }

    /// 分类谓词: 返回 int (无论精度后缀).
    fn is_float_predicate_stem(stem: &str) -> bool {
        matches!(
            stem,
            "isnan"
                | "isnormal"
                | "isinf"
                | "isinf_sign"
                | "isfinite"
                | "isunordered"
                | "fpclassify"
                | "isgreater"
                | "isgreaterequal"
                | "isless"
                | "islessequal"
                | "islessgreater"
                | "iseqsig"
                | "signbit"
                | "issignaling"
                | "issubnormal"
                | "iscanonical"
                | "iszero"
        )
    }

    /// 整数返回的数学内建 → 正确的整数类型 (结果在 rax, 非浮点寄存器).
    /// ilogb→int, lrint/lround→long, llrint/llround→long long.
    fn int_math_result_type(stem: &str) -> Option<Type> {
        match stem {
            "ilogb" => Some(Type::Int),
            "lrint" | "lround" => Some(Type::Long),
            "llrint" | "llround" => Some(Type::LongLong),
            _ => None,
        }
    }

    fn type_of_member(&self, base: &Expr, field: &Ident, is_arrow: bool) -> Type {
        let aggregate = if is_arrow {
            match base.ty() {
                Type::Ptr(inner) => inner.base.clone(),
                // `p->f` 的 p 也可以是**数组**成员（`struct S a[3]; a->f` ≡ `(*a).f`，
                // 数组退化成首元素指针）。codegen 查字段用的 `member_target_ty` 同样展开
                // 数组，这里不展开就落在 `_ => int_t()` 上 ⇒ 成员类型被抹成 `int`：
                // `a->z = ptr` 的赋值右值会按 4 字节符号扩展截断（sqlite open_db 崩溃根因）。
                Type::Array(elem, _) => elem.base.clone(),
                other => other,
            }
        } else {
            base.ty()
        };
        match aggregate {
            // 第 4 位是 `reverse_sso`（`scalar_storage_order`）：成员类型的
            // 推导与字节序无关，不能把 SSO 结构体排斥在外 —— 旧写法只接
            // `false`，SSO 结构体的每个成员都被抹成 `int`（后续赋值按 4 字节
            // 截断：实测 `char *p` 字段只写入低 32 位）。
            Type::Struct(ref name, ref fields, _, _, _)
            | Type::Union(ref name, ref fields, _, false, _) => {
                // 仅当嵌入字段为空（前向声明）时才查 struct_defs；
                // 匿名 struct 名同为 ""，不能覆盖已嵌入的正确字段。
                let resolved = if fields.is_empty() {
                    self.struct_defs
                        .get(name.as_str())
                        .map(|(f, _, _, _, _)| f.as_ref())
                        .unwrap_or(fields.as_ref())
                } else {
                    fields.as_ref()
                };
                find_field(resolved, &field.name)
                    .map(|(found, _)| {
                        // 字段类型是声明时冻结进 `Field.ty` 的旧副本, 里面可能
                        // 还带着该 struct 当时的前向声明占位 (`Mem *aMem` 早于
                        // `struct sqlite3_value{...}`), 取出时按最新定义回填。
                        let ty = self.resolve_type_latest_deep(&found.ty);
                        if let Some(bw) = found.bit_width {
                            // C11 6.3.1.1: bit-field integer promotion.
                            // If int can represent all values → int.
                            // Else if unsigned int can → unsigned int.
                            // Else → original type.
                            let is_unsigned = matches!(
                                ty,
                                Type::UInt
                                    | Type::ULong
                                    | Type::ULongLong
                                    | Type::UShort
                                    | Type::UChar
                                    | Type::Bool
                            );
                            if is_unsigned {
                                if bw <= 31 {
                                    Type::Int
                                } else if bw <= 32 {
                                    Type::UInt
                                } else {
                                    ty
                                }
                            } else if bw <= 32 {
                                Type::Int
                            } else {
                                ty
                            }
                        } else {
                            ty
                        }
                    })
                    .unwrap_or_else(int_t)
            },
            _ => int_t(),
        }
    }

    fn index_result_type(base: &Expr) -> Type {
        match base.ty() {
            Type::Ptr(inner) | Type::Array(inner, _) => inner.base.clone(),
            Type::Vector(inner, _) => inner.base.clone(),
            _ => int_t(),
        }
    }

    /// 探测 `asm [qualifiers]* goto` 而不消耗 token
    fn probe_asm_goto(&mut self) -> bool {
        if !matches!(self.cur.text.as_str(), "__asm__" | "__asm" | "asm") {
            return false;
        }
        let bm = self.bookmark();
        self.advance();
        self.skip_asm_qualifiers();
        let is_goto = self.cur.kind == TokKind::KwGoto
            || (self.cur.kind == TokKind::Ident && self.cur.text == "goto");
        self.restore(bm);
        is_goto
    }

    /// 跳过 asm/__asm__ 与括号之间的限定符（volatile、inline 等）
    /// 返回是否包含 volatile 限定符
    fn skip_asm_qualifiers(&mut self) -> bool {
        let mut is_volatile = false;
        loop {
            match self.cur.kind {
                TokKind::KwVolatile | TokKind::KwConst => {
                    is_volatile = true;
                    self.advance();
                },
                TokKind::KwInline => {
                    self.advance();
                },
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "__volatile__"
                            | "__volatile"
                            | "__const__"
                            | "__const"
                            | "__inline__"
                            | "__inline"
                            | "inline"
                    ) =>
                {
                    if self.cur.text == "__volatile__"
                        || self.cur.text == "__volatile"
                        || self.cur.text == "__const__"
                        || self.cur.text == "__const"
                    {
                        is_volatile = true;
                    }
                    self.advance();
                },
                _ => break,
            }
        }
        is_volatile
    }

    /// 解析内联汇编表达式: asm("..." : outs : ins : clobbers)
    fn parse_asm_expr(&mut self, sp: Span, is_volatile: bool) -> Option<Expr> {
        if self.cur.kind == TokKind::LParen {
            self.advance();
        } else {
            self.err_here(
                "E0001",
                "expected '(' after asm",
                Some("asm requires parentheses: asm(\"instructions\" : ...)"),
            );
            return None;
        }
        let mut asm_str = String::new();
        while self.cur.kind == TokKind::StringLit {
            asm_str.push_str(&Self::decode_string_literal(&self.cur.text));
            self.advance();
        }
        let mut outputs = vec![];
        let mut output_names = vec![];
        let mut output_constraints = vec![];
        let mut inputs = vec![];
        let mut input_names = vec![];
        let mut input_constraints = vec![];
        let mut clobbers = vec![];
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
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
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
        Some(Expr::AsmExpr {
            data: Box::new(crate::ast::AsmPayload {
                asm_str,
                outputs,
                output_names,
                output_constraints,
                inputs,
                input_names,
                input_constraints,
                clobbers,
                volatile: is_volatile,
            }),
            span: sp,
            ty: Type::Void,
        })
    }
    /// 解析 asm 操作数列表 (逗号分隔的表达式, 到冒号或右括号结束)
    fn parse_asm_operand_list(&mut self) -> (Vec<Expr>, Vec<Option<String>>, Vec<String>) {
        let mut ops = vec![];
        let mut names = vec![];
        let mut constraints = vec![];
        while self.cur.kind != TokKind::Colon
            && self.cur.kind != TokKind::RParen
            && self.cur.kind != TokKind::Eof
        {
            let name = if self.cur.kind == TokKind::LBracket {
                self.advance();
                let mut n = String::new();
                while self.cur.kind != TokKind::RBracket && self.cur.kind != TokKind::Eof {
                    if !n.is_empty() {
                        n.push(' ');
                    }
                    n.push_str(&self.cur.text);
                    self.advance();
                }
                if self.cur.kind == TokKind::RBracket {
                    self.advance();
                }
                Some(n.trim().to_string())
            } else {
                None
            };
            names.push(name);
            // GCC 约束字符串，实际表达式位于随后的括号中。
            // 相邻字符串字面量按 C 语义拼接：内核 `__pcpu_reg_8(mod, x)` 展开成
            // `"=" "r" (pfo_val__)`，只取第一个字面量会把 `"r"` 当成函数名、
            // 把输出左值解析成 `Call{callee:"r"}` —— 非 Ident 左值让写回静默丢弃，
            // `this_cpu_read()` 于是读到从未写过的栈槽（内核早期启动实测）。
            let mut constraint = String::new();
            while self.cur.kind == TokKind::StringLit {
                constraint.push_str(&Self::decode_string_literal(&self.cur.text));
                self.advance();
            }
            constraints.push(constraint);
            let expr = if self.cur.kind == TokKind::LParen {
                self.advance();
                let e = self.parse_expr_bp(2);
                if self.cur.kind == TokKind::RParen {
                    self.advance();
                }
                e
            } else {
                self.parse_expr_bp(2)
            };
            if let Some(e) = expr {
                ops.push(e);
            } else {
                break;
            }
            if self.cur.kind == TokKind::Comma {
                self.advance();
            }
        }
        (ops, names, constraints)
    }
    /// 解析 asm clobber 列表 (逗号分隔的字符串)
    fn parse_asm_clobber_list(&mut self) -> Vec<String> {
        let mut clobbers = vec![];
        while self.cur.kind != TokKind::Colon
            && self.cur.kind != TokKind::RParen
            && self.cur.kind != TokKind::Eof
        {
            clobbers.push(Self::strip_quotes(&self.cur.text));
            self.advance();
            if self.cur.kind == TokKind::Comma {
                self.advance();
            }
        }
        clobbers
    }
    /// 解析 asm goto label 列表 (逗号分隔的标识符)
    fn parse_asm_label_list(&mut self) -> Vec<Ident> {
        let mut labels = vec![];
        while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
            if let Some(id) = self.parse_ident() {
                labels.push(id);
            }
            if self.cur.kind == TokKind::Comma {
                self.advance();
            }
        }
        labels
    }

    /// 验证 asm goto 模板中的 `%lN` / `%l[name]` 标签引用。
    ///
    /// 这些诊断必须保持 warning: Linux 内核等代码可能通过配置或
    /// 宏展开产生暂不可解析的 asm goto 标签引用，dcc 应继续解析。
    fn validate_asm_goto_labels(&mut self, asm_str: &str, goto_labels: &[Ident], op_count: usize) {
        use std::collections::HashSet;

        let label_names: HashSet<&str> = goto_labels.iter().map(|l| l.name.as_str()).collect();
        let label_count = goto_labels.len();
        let mut pos = 0;
        let bytes = asm_str.as_bytes();

        while pos < bytes.len() {
            if bytes[pos] != b'%' {
                pos += 1;
                continue;
            }

            pos += 1;
            if pos >= bytes.len() {
                break;
            }
            if bytes[pos] == b'%' {
                pos += 1;
                continue;
            }
            if bytes[pos] != b'l' {
                pos += 1;
                continue;
            }

            pos += 1;
            if pos < bytes.len() && bytes[pos] == b'[' {
                // %l[name]: 命名标签引用
                pos += 1;
                let start = pos;
                while pos < bytes.len() && bytes[pos] != b']' {
                    pos += 1;
                }
                let name = &asm_str[start..pos];
                if pos < bytes.len() {
                    pos += 1; // skip ']'
                }
                if !name.is_empty() && !label_names.contains(name) {
                    self.warn_here(
                        "W0004",
                        format!(
                            "asm goto references label '{}' which is not in the label list",
                            name
                        ),
                        Some("add the label to the goto label list"),
                    );
                }
            } else if pos < bytes.len() && bytes[pos].is_ascii_digit() {
                // %lN: 数字标签引用。支持 dcc 历史兼容的 label-local
                // 索引 N，也支持 GCC 的全操作数索引 op_count + N。
                let start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                let idx_text = &asm_str[start..pos];
                let in_range = idx_text.parse::<usize>().ok().is_some_and(|n| {
                    n < label_count || n.checked_sub(op_count).is_some_and(|i| i < label_count)
                });
                if !in_range {
                    self.warn_here(
                        "W0004",
                        format!(
                            "asm goto references label index {} which is out of range (have {} labels)",
                            idx_text, label_count
                        ),
                        Some("check the label index or add missing labels"),
                    );
                }
            }
        }
    }

    /// 解析 GCC asm 约束前缀 (= 输出, + 读写, & early-clobber)
    /// 返回 (is_output, is_inout, early_clobber, match_digit)
    /// match_digit: Some(n) 表示 "与第 n 个操作数共用寄存器", None 表示无
    fn parse_asm_constraint_flags(constraint: &str) -> (bool, bool, bool, Option<u32>) {
        let mut is_output = false;
        let mut is_inout = false;
        let mut early = false;
        let mut match_digit: Option<u32> = None;
        let mut s = constraint.trim();
        while !s.is_empty() {
            match s.chars().next() {
                Some('=') => {
                    is_output = true;
                    s = &s[1..];
                },
                Some('+') => {
                    is_output = true;
                    is_inout = true;
                    s = &s[1..];
                },
                Some('&') => {
                    early = true;
                    s = &s[1..];
                },
                Some('%') => {
                    s = &s[1..];
                },
                Some(c) if c.is_ascii_digit() => {
                    let mut val: u32 = 0;
                    while let Some(d) = s.chars().next() {
                        if !d.is_ascii_digit() {
                            break;
                        }
                        val = val.wrapping_mul(10).wrapping_add(d.to_digit(10).unwrap());
                        s = &s[1..];
                    }
                    match_digit = Some(val);
                },
                _ => break,
            }
        }
        (is_output, is_inout, early, match_digit)
    }

    /// 验证 asm 操作数的语义约束 (约束前缀、重名、类型匹配、占位符数量)
    #[allow(clippy::too_many_arguments)]
    fn validate_asm_semantics(
        &mut self,
        asm_str: &str,
        outputs: &[Expr],
        output_names: &[Option<String>],
        output_constraints: &[String],
        inputs: &[Expr],
        input_names: &[Option<String>],
        input_constraints: &[String],
        sp: &Span,
    ) {
        use std::collections::HashSet;
        if self.d1017_mute {
            return;
        }
        let output_count = outputs.len();
        let total_ops = output_count + inputs.len();

        // 0.0 约束数组 vs 表达式数组长度不匹配 (防御性: parse_asm_operand_list 异常分支)
        if output_constraints.len() != output_names.len() || output_names.len() != output_count {
            let expected = output_count;
            if output_constraints.len() != expected {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm output constraint count ({}) != output operand count ({})",
                        output_constraints.len(),
                        expected
                    ),
                    sp.clone(),
                ));
            }
            if output_names.len() != expected {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm output name count ({}) != output operand count ({})",
                        output_names.len(),
                        expected
                    ),
                    sp.clone(),
                ));
            }
        }
        let input_count = inputs.len();
        if input_constraints.len() != input_names.len() || input_names.len() != input_count {
            if input_constraints.len() != input_count {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm input constraint count ({}) != input operand count ({})",
                        input_constraints.len(),
                        input_count
                    ),
                    sp.clone(),
                ));
            }
            if input_names.len() != input_count {
                self.diags.push(Diagnostic::err(
                    "E0014",
                    format!(
                        "asm input name count ({}) != input operand count ({})",
                        input_names.len(),
                        input_count
                    ),
                    sp.clone(),
                ));
            }
        }

        // 0. 匹配约束 (matching constraint) 数字越界检测 (W0008)
        //    输入约束中的数字 (如 "0", "1") 表示与对应编号操作数共用寄存器.
        //    mini-asm 兼容策略: 这些原本由 GCC hard error 的非法操作数
        //    不阻断编译, 交给后端 warning + nop fallback 继续发射.
        for (input_idx, constraint) in input_constraints.iter().enumerate() {
            let (_, _, _, match_digit) = Self::parse_asm_constraint_flags(constraint);
            if let Some(n) = match_digit {
                let n_usize = n as usize;
                if n_usize >= output_count {
                    self.diags.push(Diagnostic::warn(
                        "W0008",
                        format!(
                            "matching constraint references invalid operand number '{}' for input operand {}",
                            n, input_idx
                        ),
                        sp.clone(),
                    ).with_hint(
                        if output_count == 0 {
                            "no output operands defined; matching constraints normally require outputs".into()
                        } else {
                            format!(
                                "matching constraint digits normally reference an output operand (0 to {}); use a regular constraint if you intended an independent input",
                                output_count.saturating_sub(1)
                            )
                        }
                    ));
                }
                if n_usize >= total_ops {
                    self.diags.push(Diagnostic::warn(
                        "W0008",
                        format!(
                            "matching constraint references operand {} but only {} operand(s) provided",
                            n, total_ops
                        ),
                        sp.clone(),
                    ).with_hint(
                        "add the missing operand or fix the matching constraint digit"
                    ));
                }
            }
        }
        // 输出约束中的匹配约束: 输出本身不应带匹配数字.
        for (output_idx, constraint) in output_constraints.iter().enumerate() {
            let (_, _, _, match_digit) = Self::parse_asm_constraint_flags(constraint);
            if let Some(n) = match_digit {
                self.diags.push(Diagnostic::warn(
                    "W0008",
                    format!(
                        "matching constraint digit '{}' not allowed in output operand {} constraint",
                        n, output_idx
                    ),
                    sp.clone(),
                ).with_hint(
                    "output operands already define their own number; use '+' for read-write output instead"
                ));
            }
        }

        // 1. 输出约束必须含 '=' 或 '+' 前缀 (E0014)
        for (i, c) in output_constraints.iter().enumerate() {
            let stripped = c.trim();
            if !stripped.starts_with('=') && !stripped.starts_with('+') {
                self.diags.push(
                    Diagnostic::err(
                        "E0014",
                        format!(
                            "output operand {} constraint '{}' missing '=' or '+' prefix",
                            i, c
                        ),
                        sp.clone(),
                    )
                    .with_hint("add '=' for write-only or '+' for read-write output"),
                );
            }
        }
        // 2. 重复操作数名检测 (W0008, 对齐 mini-asm warning+nop 策略)
        let mut seen_names: HashSet<&str> = HashSet::new();
        for name in output_names.iter().chain(input_names.iter()).flatten() {
            if !name.is_empty() && !seen_names.insert(name.as_str()) {
                self.diags.push(
                    Diagnostic::warn(
                        "W0008",
                        format!("duplicate asm operand name '{}'", name),
                        sp.clone(),
                    )
                    .with_hint("each named operand must have a unique name"),
                );
            }
        }
        // 3. 命名/位置操作数混用 (W0007):
        //    GNU C 明确允许混用命名和位置操作数, Linux 内核大量使用此模式
        //    (通过宏展开生成). GCC 自身不警告此行为, dcc 也不应警告.
        //    保留检测逻辑但不再发出诊断.
        // 4. 约束与表达式类型不匹配 (W0005) 在 codegen 层统一完成，
        //    以 matched constraint、多重约束和显式寄存器分类为准。
        // 5. 模板占位符数量与操作数数量不匹配 (W0008)
        let total_ops = outputs.len() + inputs.len();
        // GCC 的模板编号把每个 `+` 输出的隐式输入半排在全部显式操作数之后，
        // 所以 `+a` 单独一个操作数时 %1 合法（pr110228 的 `%q1`），而 `=` 输出
        // 没有输入半（%1 越界）。这里只影响模板越界判定，不动匹配约束那条。
        let template_ops = total_ops
            + output_constraints
                .iter()
                .filter(|c| c.trim().starts_with('+'))
                .count();
        let bytes = asm_str.as_bytes();
        let mut pos = 0;
        let mut max_idx: Option<usize> = None;
        while pos < bytes.len() {
            if bytes[pos] == b'%' {
                pos += 1;
                if pos >= bytes.len() {
                    break;
                }
                // 跳过 %% 转义
                if bytes[pos] == b'%' {
                    pos += 1;
                    continue;
                }
                // 跳过修饰符字母 (b/w/h/k/q/a/P)
                let mut had_l_modifier = false;
                while pos < bytes.len()
                    && matches!(bytes[pos], b'b' | b'w' | b'h' | b'k' | b'q' | b'a' | b'P' | b'l')
                {
                    if bytes[pos] == b'l' {
                        had_l_modifier = true;
                    }
                    pos += 1;
                    if pos >= bytes.len() {
                        break;
                    }
                }
                if pos >= bytes.len() {
                    break;
                }
                if bytes[pos] == b'[' {
                    // %l[name] 是 goto label 引用, 非操作数引用
                    if had_l_modifier {
                        // 跳过整个 %[...] 块
                        while pos < bytes.len() && bytes[pos] != b']' {
                            pos += 1;
                        }
                        if pos < bytes.len() {
                            pos += 1; // skip ']'
                        }
                    } else {
                        // 命名操作数引用 %[name]: 验证名称存在
                        pos += 1;
                        let start = pos;
                        while pos < bytes.len() && bytes[pos] != b']' {
                            pos += 1;
                        }
                        if pos < bytes.len() {
                            pos += 1; // skip ']'
                        }
                        let name = &asm_str[start..pos.saturating_sub(1)];
                        if !name.is_empty() {
                            let all_names_flat: Vec<&str> = output_names
                                .iter()
                                .chain(input_names.iter())
                                .filter_map(|n| n.as_deref())
                                .collect();
                            if !all_names_flat.contains(&name) {
                                self.diags.push(
                                    Diagnostic::warn(
                                        "W0008",
                                        format!(
                                            "asm template references unnamed operand \
                                         '%[{}]' which does not exist; emitted as nop",
                                            name
                                        ),
                                        sp.clone(),
                                    )
                                    .with_hint("check the operand name or add it to the list"),
                                );
                            }
                        }
                    }
                } else if bytes[pos].is_ascii_digit() {
                    let start = pos;
                    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                        pos += 1;
                    }
                    // %lN 是 goto label 引用, 不计入普通操作数索引
                    if !had_l_modifier {
                        if let Ok(idx) = asm_str[start..pos].parse::<usize>() {
                            max_idx = Some(max_idx.map_or(idx, |m: usize| m.max(idx)));
                        }
                    }
                } else {
                    pos += 1;
                }
            } else {
                pos += 1;
            }
        }
        if let Some(max) = max_idx {
            if max >= template_ops && template_ops > 0 {
                self.diags.push(
                    Diagnostic::warn(
                        "W0008",
                        format!(
                            "asm template references operand %{} but only {} \
                         operand(s) provided; emitted as nop",
                            max, template_ops
                        ),
                        sp.clone(),
                    )
                    .with_hint("add the missing operand or fix the template index"),
                );
            }
        }
    }

    /// 把体内「块作用域的 extern 声明」复制一份到文件作用域，按名字去重。
    ///
    /// 为什么要上提（C11 6.2.2p4 + 6.7p2-3：`{ extern int x; … }` 指明外层全局对象，
    /// 链接是 external，本块不创建对象）：这条声明留在体内时，SSA 侧已经按「不是局部」
    /// 处理它（`ssa::build::lower_block` / `ssa::lower::collect_local_decls` 都跳过 extern），
    /// 重建函数体时就把这条声明丢了；codegen 随后再看时既不知道全局表里有这个名字，
    /// 只能在「体内被引用的未知名字」兜底臂上把它当成局部分一个栈槽 ——
    /// `{ extern int gt; p = &gt; }` 于是交出栈地址。SQLite 测试套的 `Sqlitetest2_Init`
    /// 正好用这种声明把六个 io-error 变量 `Tcl_LinkVar` 给 Tcl，链错后 io-error 故障注入
    /// 整体失效（单跑 altermalloc2 的 ioerr 循环只剩 1 个用例，gcc 是 20；在 quick.test
    /// 里同一个循环反而失控到 100 万+ 用例）。
    ///
    /// 上提到文件作用域后，codegen 的全局采集本来就会把 `extern` 纯声明登成
    /// SHN_UNDEF 条目，于是“这个名字属于全局”在**任何一档、任何一条入口**上都成立；
    /// 体内那条声明继续留着（名称解析与调试信息需要它），它不占存储也不占帧内槽。
    fn hoist_block_extern(&mut self, d: &Decl) {
        let Decl::Var(v) = d else { return };
        if !(v.is_extern && v.init.is_none() && self.in_function) {
            return;
        }
        if self.hoisted_extern_names.contains(v.name.name.as_str()) {
            return;
        }
        self.hoisted_extern_names.insert(v.name.name.to_string());
        self.hoisted_externs.push(Decl::Var(v.clone()));
    }
}
