impl<'a> Parser<'a> {
    fn d746_check_file_scope_vla(&mut self, d: &mut Decl) {
        let (name, sp, ty) = match d {
            Decl::Var(v) => (&v.name.name, &v.name.span, &mut v.ty),
            Decl::Typedef { name, ty, .. } => (&name.name, &name.span, ty),
            _ => return,
        };
        // `D827`：边界折得出定长、但折的过程里吃了一枚**址常量** ⇒ gcc 挑完边界仍只 pedwarn。
        // 折出来的那一枚长度写回类型 ⇒ 布局按它算（实测 `arr[(long)&g ? 2 : 3]` gcc 的 `arr` 是 8 字节）。
        // 两者不冲突。旧写法每枚声明克隆一整张名册 —— `limits-externalid.c`
        let mut d827_folded = 0usize;
        Self::d827_fold_dims(ty, &self.d827_defined, &mut d827_folded);
        for _ in 0..d827_folded {
            self.d746_emit_vla_sentence(name, sp, true);
        }
        for _ in 0..Self::d746_var_dim_count(ty) {
            self.d746_emit_vla_sentence(name, sp, false);
        }
    }

    /// `D827`：逐枚维度问一遍「能不能折成含址的定长」；折成的那枚写回 `ArraySize::Const` 并计数，
    /// 折不成的留给 🟢 `D746` 原有的 error 那一档 ⇒ 一枚维度只问一次、两档不重不漏。
    /// 落点：实测 gcc 那句 warning 恒在**本枚声明所在行的第 1 列**（`int g; int arr[...];` 同句同行，
    /// warning 落 `1:1`、同形的 error 落声明符名字那枚 token）。形状与 🟢 `D763` 那一座同（列恒 1），
    /// 但那一座的五枚守本各写着「对齐那三句之外不许再有读者」⇒ 本站另立一座，不动那三位。
    fn d827_warn_landing(sp: &Span) -> Span {
        Span::range(sp.file(), sp.line, 1, 1)
    }

    fn d827_fold_dims(ty: &mut Type, defined: &HashSet<String>, folded: &mut usize) {
        if let Type::Array(elem, sz) = ty {
            if let ArraySize::Var(e) = sz {
                if let Some(n) = Self::d827_bound_symbolic(e, defined) {
                    *sz = ArraySize::Const(n as usize);
                    *folded += 1;
                }
            }
            Self::d827_fold_dims(&mut elem.base, defined, folded);
        } else if let Type::Ptr(inner) | Type::Atomic(inner) = ty {
            Self::d827_fold_dims(&mut inner.base, defined, folded);
        }
    }

    /// `D827`：条件表达式里是否吃过一枚取址（`&obj`）。只用于「三元边界不是 ICE」的
    /// 预判 —— 目录里凡是「址当条件」的那一族都归 D827 的两档，不许被常量求值器提前折掉。
    fn d827_contains_addrof(e: &Expr) -> bool {
        match e {
            Expr::AddrOf { .. } => true,
            Expr::Cast { e, .. } | Expr::Unary { e, .. } => Self::d827_contains_addrof(e),
            Expr::Binop { l, r, .. } => {
                Self::d827_contains_addrof(l) || Self::d827_contains_addrof(r)
            },
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::d827_contains_addrof(cond)
                    || Self::d827_contains_addrof(then_)
                    || Self::d827_contains_addrof(else_)
            },
            _ => false,
        }
    }

    /// `D827`：表达式里是否嵌着一枚「条件吃过取址」的三元（边界可以是一整段算式）。
    fn d827_has_addrof_cond(e: &Expr) -> bool {
        match e {
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::d827_contains_addrof(cond)
                    || Self::d827_has_addrof_cond(then_)
                    || Self::d827_has_addrof_cond(else_)
            },
            Expr::Cast { e, .. } | Expr::Unary { e, .. } => Self::d827_has_addrof_cond(e),
            Expr::Binop { l, r, .. } => {
                Self::d827_has_addrof_cond(l) || Self::d827_has_addrof_cond(r)
            },
            _ => false,
        }
    }

    /// 边界本身折成定长、且折的过程**吃过址常量** ⇒ `Some(长度)`；址常量当**值**用（`int arr[(long)&g];`）
    /// 或条件折不出（`(long)&g + 1 ? 2 : 3`、`(long)&g > 0 ? 2 : 3`、`(long)&g == 1 ? 2 : 3`）⇒ `None`。
    fn d827_bound_symbolic(e: &Expr, defined: &HashSet<String>) -> Option<i128> {
        let (v, sym) = Self::d827_fold(e, defined, false)?;
        if sym && v > 0 {
            Some(v)
        } else {
            None
        }
    }

    fn d827_fold(e: &Expr, defined: &HashSet<String>, sym: bool) -> Option<(i128, bool)> {
        match e {
            Expr::Int { v, .. } => Some((*v, sym)),
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                let (take_then, csym) = Self::d827_cond_truth(cond, defined)?;
                Self::d827_fold(if take_then { then_ } else { else_ }, defined, sym || csym)
            },
            Expr::Binop { op, l, r, .. } if matches!(op, BinOp::Add | BinOp::Sub) => {
                let a = Self::d827_fold(l, defined, sym)?;
                let b = Self::d827_fold(r, defined, sym)?;
                let v = if matches!(op, BinOp::Add) { a.0 + b.0 } else { a.0 - b.0 };
                Some((v, a.1 || b.1))
            },
            _ => None,
        }
    }

    /// 条件的真假：址常量本身 ⇒ 非零；`址 == 0` ⇒ 假、`址 != 0` ⇒ 真（其余比较折不出，实测 `== 1`、`> 0` 都不降档）；
    /// 再退一步问纯常量（`sym` 带着走，保证 `(long)0 ? 2 : 3` 那种**没吃址**的形不在本枚说话）。
    fn d827_cond_truth(c: &Expr, defined: &HashSet<String>) -> Option<(bool, bool)> {
        if Self::d827_is_sym_addr(c, defined) {
            return Some((true, true));
        }
        if let Expr::Binop { op, l, r, .. } = c {
            let (a, b) = (l.as_ref(), r.as_ref());
            let hit = |x: &Expr, y: &Expr| -> Option<bool> {
                if Self::d827_is_sym_addr(x, defined) && matches!(y, Expr::Int { v: 0, .. }) {
                    return Some(true);
                }
                None
            };
            if let Some(_f) = hit(a, b).or_else(|| hit(b, a)) {
                return match op {
                    BinOp::EqEq => Some((false, true)),
                    BinOp::Ne => Some((true, true)),
                    _ => None,
                };
            }
        }
        let (v, s) = Self::d827_fold(c, defined, false)?;
        Some((v != 0, s))
    }

    /// 「址常量」那一枚形状：`&已定义对象`，或经**指针宽度**整型 cast（`(long)`/`(unsigned long)`/两枚 `long long`）
    /// 的那一枚。实测 `(int)&g` 不在此列（gcc 交 error，且另交一句 `-Wpointer-to-int-cast`，那一句另有户头）。
    fn d827_is_sym_addr(e: &Expr, defined: &HashSet<String>) -> bool {
        let target = match e {
            Expr::AddrOf { e, .. } => e.as_ref(),
            Expr::Cast {
                ty: Type::Long | Type::ULong | Type::LongLong | Type::ULongLong,
                e,
                ..
            } => match e.as_ref() {
                Expr::AddrOf { e, .. } => e.as_ref(),
                _ => return false,
            },
            _ => return false,
        };
        matches!(target, Expr::Ident { name, .. } if defined.contains(name.name.as_str()))
    }

    /// `E1141` 那一句的**唯一发射位**：🟢 `D746` 的 TU 主循环与 🔴 `D755` 的成员位共用这一份，
    /// 句子、码、形状都不立第二抄本。
    fn d746_emit_vla_sentence(&mut self, name: &str, sp: &Span, d827_sym: bool) {
        let msg = format!("variably modified ‘{name}’ at file scope");
        if d827_sym {
            // `D827`：同一句、同一枚名字，**降档成 warning 且落产物**，落点恒在本枚声明所在行的第 1 列。
            self.diags
                .push(Diagnostic::warn("E1151", msg, Self::d827_warn_landing(sp)));
        } else {
            self.diags.push(Diagnostic::err("E1141", msg, sp.clone()));
        }
    }

    /// `D763`：**对齐位**（`_Alignas(表达式)`）折不出整数常量表达式那一问的唯一发射位。
    /// 实测 `int k = 2; _Alignas(k) int v;` ⇒ gcc `1:1 requested alignment is not an integer constant`、
    /// `rc=1` **不落产物**；同一枚声明换到下一行 ⇒ `3:1`，而同一行里两枚声明时 gcc 仍报 `1:1`
    /// ⇒ 落点取「`_Alignas` 那一枚的**行**、列恒 1」，不是 `const int c` 那种带 token 的列。
    fn d763_emit_align_not_const(&mut self, sp: &Span) {
        self.diags.push(Diagnostic::err(
            "E1143",
            "requested alignment is not an integer constant".to_string(),
            Self::d763_align_landing(sp),
        ));
    }

    /// 对齐那两句（🔴 `D763` 的「不是整数常量」、`D766` 的「不是 2 的正幂」）**共用的落点那一枚事实**：
    /// 行取 `_Alignas` 那一枚 token 的行、列恒 1。实测 `int k = 2; _Alignas(k) int v;` ⇒ `1:1`；
    /// 声明换到下一行 ⇒ `3:1`；同一行两枚声明 ⇒ 仍 `1:1`；块作用域单行形同样 `1:1`（`D764` 站复量）。
    fn d763_align_landing(sp: &Span) -> Span {
        Span::range(sp.file(), sp.line, 1, 1)
    }

    /// `D766`：折得出数、但**不是 2 的正幂**那一问。实测 `int v; _Alignas(3) ...` 一句 `1:1`
    /// `requested alignment ‘3’ is not a positive power of 2`（句子**带值** ⇒ 一抄本），
    /// 负数同句带原值（`‘-8’`）；`_Alignas(0)` 实测两侧同收 = 回落默认对齐 ⇒ 那一格闭嘴。
    fn d766_emit_align_not_power_of_two(&mut self, sp: &Span, v: i128) {
        self.diags.push(Diagnostic::err(
            "E1144",
            format!("requested alignment ‘{}’ is not a positive power of 2", v),
            Self::d763_align_landing(sp),
        ));
    }

    /// `D780`：那一枚**上界**只许一处分配（问它一次、句子 printed 一次都走这里）。
    /// 实测 gcc 的上界是 268435456 = 1<<28，且**恰好取到它的那一形两侧同收** ⇒ 问的是 `>` 不是 `>=`。
    fn d780_max_align() -> i128 {
        268435456
    }

    /// `D780`：正幂但**超过上界**那一问。实测 `_Alignas(536870912) int v;` ⇒
    /// gcc `1:1 requested alignment ‘536870912’ exceeds maximum 268435456`、`rc=1` 不落产物。
    /// **先后有格**：「不是 2 的正幂」问在先（实测 `3000000000` 那一形两侧同交 🟢 `D766` 那一句）。
    fn d780_emit_align_exceeds_max(&mut self, sp: &Span, v: i128) {
        self.diags.push(Diagnostic::err(
            "E1145",
            format!("requested alignment ‘{}’ exceeds maximum {}", v, Self::d780_max_align()),
            Self::d763_align_landing(sp),
        ));
    }

    /// `D783`：这一枚 token 是不是 `_Alignas(...)` / `alignas(...)`。判据只此一处 —— 说明符循环的
    /// 两圈与 typedef 名之后那一圈都读它，两种拼法不会在一处认、另一处不认（`alignas` 只在 C23 模式：
    /// 实测 `typedef int T; T alignas(4) v;` 在 gnu17 被 gcc 语法拒，而 `_Alignas` 各模式都吃）。
    fn d783_alignas_ahead(&self) -> bool {
        self.cur.kind == TokKind::Ident
            && ((self.cur.text == "alignas" && self.opts.is_c23) || self.cur.text == "_Alignas")
    }

    /// `D783`：吃掉一枚 `_Alignas(...)` 并把索取值并进 `decl_attrs`。口径与原两臂一字不差：
    /// 折成 0 ⇒ 闭嘴（回落默认对齐，实测 gcc 同收）；负数或非正幂 ⇒ 🟢 `D766` 那句；
    /// 正幂但超上界 ⇒ 🟢 `D780` 那句（先后量过）；折不出（含 🟢 `D756` 的逗号值位）⇒ 🟢 `D763` 那句；
    /// 每一次都把索取值记进 `alignas_asked`（🟢 `D767` 的「不许降低」读它，属性那一轨不进这一格）。
    /// 🔴 `D809`：`_Alignas`（C23 还可写 `alignas`）后面必须紧跟 `(`。
    /// 宿主四档逐字 `expected ‘(’ before …`，三族措辞按当前 token 分：
    /// 关键字/标识符印带引号的原文、`Semi` 印 `‘;’ token`、数字印 `numeric constant`；
    /// 落点 = 缺括号那一枚 token 的起点（实测 `A1` 1:10 / `A5` 1:15）。
    /// 词法/档位门复用 🟢 `D783` 的 `d783_alignas_ahead`（`alignas` 只在 C23 认）。
    fn d809_emit_expected_lparen(&mut self) {
        // 三族措辞不另抄：descriptor 与 `before` 那两份抄本都只在 🟢 `D698`/`D877` 的座里。
        let desc = self.gcc_token_descriptor();
        let at = self.cur.span.clone();
        let msg = Self::gcc_expected_msg("expected ‘(’", desc.as_deref());
        self.diags.push(Diagnostic::err("E1208", msg, at));
        // 🔴 `D809` recovery：`;` / 数字不是类型起点；留着会让后续类型臂在**同一位置**
        // 再交一句 `expected type, got …`（`A3`/`A4` 四档实测）。宿主只交一句 ⇒
        // 由本座吃掉这两枚，后面照常解析；关键字/标识符那一族不动（`A1`/`A5` 等四档 SAME）。
        if matches!(self.cur.kind, TokKind::Semi | TokKind::Number) {
            self.advance();
        }
    }

    /// `D781`：[expr.const]/4 —— 移位计数 ≥ 左操作数类型宽度时该表达式不是**整数
    /// 常量表达式**（gcc 15.3.0：`requested alignment is not an integer constant`）。
    /// `const_eval` 的 Shl 臂只挡 ≥128（i128 宽度），`1 << 40` 被 32 位
    /// `normalize_int_value` 截成 `0`，再被下面「`_Alignas(0)` 闭嘴」那一支吞掉
    /// ⇒ 假收非法程序。这里只做**形状判据**，不动 `const_eval::eval`（63 个调用点）。
    fn d781_shift_is_not_an_ice(e: &Expr) -> bool {
        let oversized = |op: &BinOp, l: &Expr, r: &Expr| {
            if !matches!(op, BinOp::Shl | BinOp::Shr) {
                return false;
            }
            let bits = l.ty().size() as i128 * 8;
            crate::const_eval::eval(r).ok().is_some_and(|k| k >= bits)
        };
        match e {
            Expr::Binop { op, l, r, .. } => {
                oversized(op, l, r)
                    || Self::d781_shift_is_not_an_ice(l)
                    || Self::d781_shift_is_not_an_ice(r)
            },
            Expr::Unary { e: x, .. } | Expr::Cast { e: x, .. } => Self::d781_shift_is_not_an_ice(x),
            Expr::Index { arr, idx, .. } => {
                Self::d781_shift_is_not_an_ice(arr) || Self::d781_shift_is_not_an_ice(idx)
            },
            Expr::Member { expr, .. } => Self::d781_shift_is_not_an_ice(expr),
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::d781_shift_is_not_an_ice(cond)
                    || Self::d781_shift_is_not_an_ice(then_)
                    || Self::d781_shift_is_not_an_ice(else_)
            },
            _ => false,
        }
    }

    fn d783_take_alignas(&mut self) {
        let d763_sp = self.cur.span.clone();
        self.advance();
        if self.cur.kind != TokKind::LParen {
            // 🔴 `D809`：从前这里直接 `return` ⇒ 后面的 token 被当类型、一句不交、
            // `rc=0` 落产物（假收非法程序）。按宿主四档实测交 `expected ‘(’ before …`。
            self.d809_emit_expected_lparen();
            return;
        }
        self.advance();
        // `D802`：括号这一形一旦吃下就记「写过」—— 与后面折出什么值无关（`_Alignas(0)` 也要记）。
        self.decl_attrs.alignas_written = true;
        if self.is_type_start() && self.cur.kind != TokKind::Number {
            // alignas(type)：取该类型的对齐值
            if let Some(t) = self.parse_type() {
                let a = t.align();
                let cur = self.decl_attrs.alignment.unwrap_or(0);
                self.decl_attrs.alignment = Some(cur.max(a));
                Self::d767_note_alignas_asked(&mut self.decl_attrs, a);
            }
        } else if let Some(e) = self.parse_expr_bp(2) {
            // 🟢 `D756` 的值位：`_Alignas((1, 8))` 折得成数也**不是**整数常量表达式。
            let d763_comma = crate::ir::d748_eats_comma_value(&e);
            // `D781`：越界移位不是 ICE —— 即使 `eval` 把它截成 0，也不许走
            // 「`_Alignas(0)` 闭嘴」那一支，要落进 `d763_emit_align_not_const`。
            let d763_folded = if d763_comma || Self::d781_shift_is_not_an_ice(&e) {
                None
            } else {
                crate::const_eval::eval(&e).ok()
            };
            if let Some(v) = d763_folded {
                if v == 0 {
                    // `_Alignas(0)`：实测两侧同收 ⇒ 这一问闭嘴
                } else if v < 0 || v & (v - 1) != 0 {
                    self.d766_emit_align_not_power_of_two(&d763_sp, v);
                } else if v > Self::d780_max_align() {
                    self.d780_emit_align_exceeds_max(&d763_sp, v);
                } else {
                    let cur = self.decl_attrs.alignment.unwrap_or(0);
                    self.decl_attrs.alignment = Some(cur.max(v as usize));
                    Self::d767_note_alignas_asked(&mut self.decl_attrs, v as usize);
                }
            } else {
                self.d763_emit_align_not_const(&d763_sp);
            }
        }
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
    }
    /// 同一条声明里多枚 `_Alignas` 取最大 ⇒ `max` 只此一笔。
    fn d767_note_alignas_asked(attrs: &mut ParsedAttrs, v: usize) {
        attrs.alignas_asked = Some(attrs.alignas_asked.unwrap_or(0).max(v));
    }

    /// `D767`：`_Alignas` 不许把对齐降低。实测 `_Alignas(1) int v;` ⇒
    /// gcc `1:17 ‘_Alignas’ specifiers cannot reduce alignment of ‘v’`、`rc=1` 不落产物；
    /// 落点是**声明符名**那一枚 token（与 🟢 `D763`/`D766`/`D780` 那句的「行首列 1」**不同位**）。
    fn d767_emit_align_reduces(&mut self, name: &str, sp: &Span) {
        self.diags.push(Diagnostic::err(
            "E1146",
            format!("‘_Alignas’ specifiers cannot reduce alignment of ‘{name}’"),
            sp.clone(),
        ));
    }

    /// `D767` 的那一问：索取值低于类型天然对齐 ⇒ 一句。名字为空（匿名声明）时不问——
    /// gcc 那句要点名，无名可点就没有那一问（实测 `struct S { _Alignas(1) int; };` 不交）。
    fn d767_check_align_reduce(&mut self, asked: Option<usize>, ty: &Type, name: &str, sp: &Span) {
        if let Some(a) = asked {
            if !name.is_empty() && a < ty.align() {
                self.d767_emit_align_reduces(name, sp);
            }
        }
    }

    /// `D778`：块作用域（函数作用域）的对象既没写 `static` 也没写 `extern`、却写了 `_Thread_local` ⇒
    /// gcc `function-scope ‘v’ implicitly auto and declared ‘_Thread_local’`、`rc=1` 不落产物。
    /// 落点是**声明符名**那一枚 token（与 🟢 `D767` 同位，与 🟢 `D763`/`D766`/`D780` 的「行首列 1」不同座）。
    /// 拼法实测：`__thread` 写 `‘__thread’`，C23 的 `thread_local` 写 `‘_Thread_local’`。
    fn d778_emit_implicit_auto_thread_local(&mut self, name: &str, sp: &Span, named_thread: bool) {
        let kw = if named_thread { "__thread" } else { "_Thread_local" };
        self.diags.push(Diagnostic::err(
            "E1147",
            format!("function-scope ‘{name}’ implicitly auto and declared ‘{kw}’"),
            sp.clone(),
        ));
    }

    /// `D808`：TLS 那一族三枚拼法贴到**函数 declarator** 上时没人问 —— 本座补那一圈。
    /// gcc 15.3.0 的三臂（逐形实测，`.work_tmp/st_d808/b/c1.sh`）：
    /// · 文件作用域 + 原型 ⇒ `invalid storage class for function ‘f’`（与 D719 同一句、同一枚码）；
    /// · 文件作用域 + 定义 ⇒ `function definition declared ‘_Thread_local’`（点名**拼法**：`__thread` 写
    ///   `‘__thread’`，C23 的 `thread_local` 也写 `‘_Thread_local’` —— 与 D778 同一套点名规矩；与 D719
    ///   那句 `function definition declared ‘register’` 同模板、不同字面）；
    /// · 块作用域 ⇒ 没写 `static`/`extern` 时走 D778 那句（函数 declarator 也是「隐式 auto 的声明位」），
    ///   写了 `static` 或 `extern` 时回到 `invalid storage class for function`（实测
    ///   `void g(void){ extern _Thread_local void f(void); }` ⇒ 后者）。
    /// 「经 typedef 的函数类型」算函数 declarator（实测 `typedef void FT(void); _Thread_local FT fp;` ⇒
    /// `invalid storage class for function ‘fp’`，两侧同 `1:41`）；指针位 `_Thread_local void (*fp)(void);` 合法不收。
    /// （另两形本站先撞语法那一族、轮不到本问 ⇒ 🔴 `D816`「存储类写在类型名之后」与
    /// 🔴 `D819`「`typeof(函数类型)`」，两格的实测都在台账里。）
    /// 与对象位相反：`static`/`extern` 在文件作用域**不豁免**本问（实测 `static _Thread_local void f(void);`
    /// 仍交第一句）⇒ 不许把 D778 的闸门整个搬过来。
    /// 块作用域的 `Decl::Var`（函数类型经 typedef 折出来）**不属本站**：那一格是 D778 读者的地盘
    /// （它按 `Decl::Var` + `v.is_thread_local` 问，与类型无关）⇒ 本站再问一次就是**多占别人的格**
    /// （实测 `void g(void){ typedef void FT(void); _Thread_local FT fp; }` gcc 一句、本站曾两句）。
    /// 逐枚声明符各一句（实测 `_Thread_local void f(void), g(void);` ⇒ 两句，各指本枚名字）。
    fn d808_ask_decls(&mut self, decls: &[Decl], storage: StorageClass) {
        if !storage.is_thread_local {
            return;
        }
        for d in decls {
            let (name, sp, is_def, from_var) = match d {
                Decl::Func(f) if !f.name.name.is_empty() => {
                    (f.name.name.to_string(), f.name.span.clone(), f.body.is_some(), false)
                },
                Decl::Var(v)
                    if Self::d802_is_function_declarator(&v.ty) && !v.name.name.is_empty() =>
                {
                    (v.name.name.to_string(), v.name.span.clone(), false, true)
                },
                _ => continue,
            };
            if self.in_function {
                if !storage.is_static && !storage.is_extern {
                    if from_var {
                        continue;
                    }
                    self.d778_emit_implicit_auto_thread_local(&name, &sp, storage.tls_named_thread);
                } else {
                    self.d808_emit_invalid_on_function(&name, &sp);
                }
            } else if is_def {
                self.d808_emit_funcdef_declared_tls(&sp, storage.tls_named_thread);
            } else {
                self.d808_emit_invalid_on_function(&name, &sp);
            }
        }
    }

    /// `D808`：那一臂的发射座。措辞读 D719 的唯一抄本，码也共用 `E0048`（同一句同一族）。
    fn d808_emit_invalid_on_function(&mut self, name: &str, sp: &Span) {
        self.diags.push(Diagnostic::err(
            "E0048",
            Self::invalid_storage_class_for_function_msg(name),
            sp.clone(),
        ));
    }

    /// `D808`：函数**定义**那一臂的措辞（点名拼法，不点名函数名 —— 实测列却指名字那一枚 token）。
    fn d808_emit_funcdef_declared_tls(&mut self, sp: &Span, named_thread: bool) {
        let kw = if named_thread { "__thread" } else { "_Thread_local" };
        self.diags.push(Diagnostic::err(
            "E1150",
            format!("function definition declared ‘{kw}’"),
            sp.clone(),
        ));
    }

    /// `D778` 读者（对象那一圈）：逐枚声明符各问一次（实测 `_Thread_local int v, w;` ⇒ 两句）。
    /// 问的是**幸存下来的那一枚存储类**：写了 `static` 或 `extern` 就闭嘴（实测两侧同收）。
    fn d778_ask_decls(&mut self, decls: &[Decl], named_thread: bool, written_extern: bool) {
        if !self.in_function {
            return;
        }
        for d in decls {
            if let Decl::Var(v) = d {
                // 读的是**写下的** `extern`：函数类型的无初值声明会被标成
                // `is_extern`（声明而非试探性定义），但用户没写 extern ⇒ 宿主的
                // `_Thread_local FT fp;` 仍交 E1147（D808 的 typedef 那一格）。
                if v.is_thread_local && !v.is_static && !written_extern && !v.name.name.is_empty() {
                    self.d778_emit_implicit_auto_thread_local(
                        &v.name.name,
                        &v.name.span,
                        named_thread,
                    );
                }
            }
        }
    }

    /// `D785` 读者（对象那一圈）：把每一枚**对象**声明的生效对齐记进名字表，供 `__alignof__(对象)` 在解析期折。
    /// 生效值 = **声明写下的那一枚**（没写就退回类型天然的）。不许并成 `max`：实测
    /// `__attribute__((aligned(1))) int x;` ⇒ gcc `__alignof__(x)` 答 **1**（尺寸仍是 4）、
    /// `typedef int A[4] __attribute__((aligned(2))); A z;` ⇒ 2 ⇒ 属性能**降低**这一问的答案；
    /// 而 `_Alignas` 想降低会被 🟢 `D767` 那句拒掉 ⇒ 两者不冲突。
    /// `D789`：每枚声明按 `(当前块身份, 生效对齐)` **叠一层**，不再按名字覆盖。出块之后
    /// 读侧会跳过已 pop 的层（见 `d870_fold_alignof_operand`），块外那一读自动回到外层声明；
    /// 反向形（外层带 `_Alignas`、内层不带）同样由层栈交回外层的那一枚值。
    fn d785_note_var_alignments(&mut self, decls: &[Decl]) {
        let scope_id = self.locals.cur_id();
        for d in decls {
            if let Decl::Var(v) = d {
                if v.alignment.is_none() && Self::d870_open_tag(&v.ty) {
                    continue;
                }
                let eff = v.alignment.unwrap_or_else(|| v.ty.align()).max(1);
                self.var_alignments
                    .entry(v.name.name.to_string())
                    .or_default()
                    .push((scope_id, eff));
            }
        }
    }

    /// `D767` 读者（对象那一圈）：一条声明里的每一枚**对象**声明符各问一次
    /// （实测 `_Alignas(1) int v, w;` ⇒ 两句、各在名字那一枚 token 上）。
    fn d767_ask_decls(&mut self, asked: Option<usize>, decls: &[Decl]) {
        for d in decls {
            if let Decl::Var(v) = d {
                self.d767_check_align_reduce(asked, &v.ty, &v.name.name, &v.name.span);
            }
        }
    }

    /// `D802`：`_Alignas`/`alignas` 贴在**函数** declarator 上 ⇒ gcc `alignment specified for function ‘f’`、
    /// `rc=1` 不落产物。实测两个位置同一句：前置 `_Alignas(8) void f(void);` 落 **`1:18`**、
    /// 夹位 `typedef int T; T _Alignas(8) f(void);` 落 **`1:30`** —— 都是**函数名**那一枚 token
    /// （与 🟢 `D767`/`D778` 同类位置、不同一句；与 🟢 `D763`/`D766`/`D780` 的「行首列 1」不同座）。
    fn d802_emit_align_on_function(&mut self, name: &str, sp: &Span) {
        self.diags.push(Diagnostic::err(
            "E1149",
            format!("alignment specified for function ‘{name}’"),
            sp.clone(),
        ));
    }

    /// `D802` 的那一问：这一枚声明符**最终**是不是函数。
    /// 只读 🟢 `D767` 的 `alignas_asked` 载体 ⇒ 属性那一轨天然不进（实测
    /// `__attribute__((aligned(8))) void f(void);` 与 `void f(void) __attribute__((aligned(32)));` gcc 都 `rc=0` 收）。
    /// 也不穿 `Ptr` ⇒ 指针到函数是对象（实测 `_Alignas(8) int (*fp)(void);` 与
    /// `struct S { _Alignas(8) void (*op)(void); };` 两侧同收）。
    fn d802_is_function_declarator(ty: &Type) -> bool {
        matches!(ty, Type::Func(_, _))
    }

    /// `D802` 读者：一条声明里的每一枚**函数**声明符各问一次
    /// （实测 `_Alignas(8) int f(void), g(void);` ⇒ 两句、各在名字那一枚 token 上）。
    /// 名字为空（匿名声明符）时不问 —— gcc 那句要点名。
    /// 🔴 `D1020` 的判据座（只答一次）：这枚声明符**建完之后**，返回值位是不是仍是一枚函数。
    /// 名字在这一层还可能是一枚 typedef（`typedef int F(void); F h(void);` 的返回值位写的是 `F`），
    /// 故判据先**解别名再问**（`resolve_type_latest_deep`，与 🟢 `D919`/🟢 `D984` 同一枚解别名座）——
    /// 真源 `gcc/c/c-decl.cc` 的 `grokdeclarator` 也是在类型全部解完之后才看返回值那一格。
    /// 🔴 `D1011` 的判据座（真源 [`gcc/c/c-typeck.cc`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc) 的
    /// `switch` 量那一问：**整数才算**）。判据是「整数」不是「不是 `void`」⇒ 与 🟢 `D1003` 两问不并户
    /// （实测 `switch (1.5)` 宿主同样只交这一句）。整数名册**复用** `Type::is_int()`（`src/ast.rs`），
    /// 本站不再立第二枚名册；`Enum` 按 C 的兼容 `int` 作答，C23 写了底层类型时穿到底层那一格问同一枚。
    fn d1011_switch_quantity_is_integer(&self, ty: &Type) -> bool {
        match self.resolve_type_latest_deep(ty) {
            Type::Enum(_, _, Some(inner)) => self.d1011_switch_quantity_is_integer(&inner.base),
            Type::Enum(..) => true,
            t => t.is_int(),
        }
    }

    /// 🔴 `D1011` 唯一的抄本（一句一抄本：读者只交落点，文字不许在两处各写一遍）。
    fn d1011_emit(&mut self, at: Span) {
        self.diags
            .push(Diagnostic::err("E1201", "switch quantity not an integer".to_string(), at));
    }

    fn d1020_return_is_function(&self, ty: &Type) -> bool {
        matches!(self.resolve_type_latest_deep(ty), Type::Func(..))
    }

    /// 🔴 `D1020` 的恢复那一格：问完之后把多出来的那枚参数表消费掉（宿主是**先建完类型再问**，
    /// 语法那一圈本来就像常吃掉后缀 ⇒ 本站不留一串语法 cascade 给它）。
    fn d1020_eat_paren_group(&mut self) {
        if self.cur.kind != TokKind::LParen {
            return;
        }
        let mut depth = 0usize;
        loop {
            match self.cur.kind {
                TokKind::LParen => depth += 1,
                TokKind::RParen => depth = depth.saturating_sub(1),
                _ => {},
            }
            self.advance();
            if depth == 0 {
                break;
            }
        }
    }

    /// 🔴 `D1020` 唯一的抄本（一句一抄本，读者只交名字与落点）。
    fn d1020_emit(&mut self, name: &str, at: Span) {
        self.diags.push(Diagnostic::err(
            "E1200",
            format!("‘{}’ declared as function returning a function", name),
            at,
        ));
    }

    /// 🔴 `D1020` 读者：一条声明里**每一枚**这样的声明符各问一句，落点是名字那一枚 token。
    /// 名字为空不许问（宿主那句要点名）。
    fn d1020_check_decl(&mut self, d: &Decl) {
        // 两臂同一判据、各按自己的树位：`Decl::Func.ret_ty` **本身就是**返回值那一格，
        // 而 `Decl::Var` 的 `ty` 是整枚声明符类型 ⇒ 要先穿过一层函数才算到返回值位
        // （实测 `typedef int F(void); F h(void);` 的树落 `FuncDecl{ret_ty: Func(int (void))}`）。
        let (name, sp, ret) = match d {
            Decl::Var(v) => match &v.ty {
                Type::Func(r, _) => (v.name.name.to_string(), v.name.span.clone(), r.base.clone()),
                _ => return,
            },
            Decl::Func(f) => (f.name.name.to_string(), f.name.span.clone(), f.ret_ty.clone()),
            _ => return,
        };
        if name.is_empty() || !self.d1020_return_is_function(&ret) {
            return;
        }
        self.d1020_emit(&name, sp);
    }

    fn d802_ask_decls(&mut self, written: bool, decls: &[Decl]) {
        if !written {
            return;
        }
        for d in decls {
            match d {
                Decl::Func(f) => {
                    if !f.name.name.is_empty() {
                        self.d802_emit_align_on_function(&f.name.name, &f.name.span);
                    }
                },
                // `typedef int FT(void); FT _Alignas(8) f;` —— 树里这一形落进 `Var` 而类型是函数
                // ⇒ gcc 照样点名那句（实测 `1:38`）。
                Decl::Var(v)
                    if Self::d802_is_function_declarator(&v.ty) && !v.name.name.is_empty() =>
                {
                    self.d802_emit_align_on_function(&v.name.name, &v.name.span);
                },
                _ => {},
            }
        }
    }

    /// `D755`：**记录成员位**的同一枚问。实测 `struct S { int a[(1, 2)]; };` ⇒
    /// gcc `1:16 variably modified ‘a’ at file scope`，落点就是**成员名**那一枚 token ⇒
    /// 解析成员声明符时名字与 span 都在手上（台账里「要先给 `Field` 补 span」那条旧前提由
    /// `D756` 电池作废）。表与句子都复用 🟢 `D746`，一枚维度问一次。
    fn d755_check_member_vla(&mut self, name: &str, sp: &Span, ty: &Type) {
        if name.is_empty() {
            return;
        }
        // 界（实测 `b/c1.sh` 的 B13/B14）：**块作用域**里的记录成员带变长边界 gcc 照收（`rc=0` 落产物），
        // 那句只在**文件作用域**问 ⇒ 与 🟢 `D746` 的「块作用域的 VLA 是合法扩展，不许一起拒」同一条界。
        if self.in_function || self.d1009_parm_scope > 0 {
            return;
        }
        for _ in 0..Self::d746_var_dim_count(ty) {
            self.d746_emit_vla_sentence(name, sp, false);
        }
    }

    /// `D746` 的那张表：数一数和这枚声明符**同属一枚声明**的 VLA 维度。
    /// `int (*q)[k]` 的那一枚维度属于 `q` ⇒ 穿 `Ptr`/`Atomic` 一层再数（实测 E13 `1:18`）；
    /// 函数类型那一侧不数（形参各自是别的声明符）。
    fn d746_var_dim_count(ty: &Type) -> usize {
        match ty {
            Type::Array(elem, sz) => {
                usize::from(matches!(sz, ArraySize::Var(_))) + Self::d746_var_dim_count(&elem.base)
            },
            Type::Ptr(inner) | Type::Atomic(inner) => Self::d746_var_dim_count(&inner.base),
            _ => 0,
        }
    }

    /// `D745`：成员查找落在**一枚明确不是记录**的对象上 ⇒ gcc 那句由成员查找答，
    /// 落点是 `.`/`->` 那一枚**运算符 token**（实测 `1:21` 对应 `x.a` 里那枚 `.`）。
    /// 口径与 D342 那把尺同一路：**只拒明确不是的那一侧** ——
    /// `Struct`/`Union`（含前向声明那一形，gcc 另有 `invalid use of undefined type`）、
    /// `Named`（typedef 名，`aMem->z` 那一路全靠它）、`Atomic`、`Void`（归 ⚪ `D710` 那一族）一概不问。
    /// `->` 先把数组退化/指针展开一层再看（`int a[2]; a->b` gcc 也交这句）。
    fn d745_member_on_non_record(&mut self, base: &Expr, field: &str, arrow: bool, op_sp: &Span) {
        // 🔴 `D1010`：基数是**一枚 void 值**（`void g(void); g().m`／`g()->m`）⇒ 不许走 `src/ir.rs`
        // 的「隐式声明那一猜」。分岔必须排在 `agg` 那一圈**之前**：`->` 的基数不是指针时在册的
        // `D753` 那一臂会先把控制流拿走（实测 `M4` 修前只交 `W1010` ⇒ 根本没走到本座的判断）。
        //   · `->` 臂：宿主先要**值** ⇒ 交 🟢 `D1003` 那句、落 void 值自己的起点
        //     （`M4` 1:35、`M32` 1:56）—— 同一判据不立第二户 ⇒ 直接调在册的读者 `d1003_ask_ignored`；
        //   · 点臂：答本座同一句、落同一枚运算符 token（`M1` 1:59、`M23` 1:46 ⇒ 抄本仍只一枚）。
        let d1010_void_value = matches!(base.ty(), Type::Void);
        if d1010_void_value && arrow {
            self.d1003_ask_ignored(base);
            return;
        }
        let agg = if arrow {
            match base.ty() {
                Type::Ptr(inner) => inner.into_qt().base,
                Type::Array(elem, _) => elem.into_qt().base,
                // 函数名先衰减成一枚指针 ⇒ 取成员问的是函数本身，gcc 交的就是上面那一句
                // （实测 `.work_tmp/st_d753/b/d1.sh` T33：`int f(void); int v = f->a;`）
                f @ Type::Func(..) => f,
                // 既不是指针、也不衰减成指针的那一侧另有那枚带类型名的句子（`D753` 站）
                other => {
                    self.d753_arrow_on_non_pointer(&other, op_sp);
                    return;
                },
            }
        } else {
            base.ty()
        };
        // `void` 那一枚要分两侧：**对象**是 void 归 ⚪ `D710` 那句（本站不问）；
        // 但 `void *p; p->a` gcc 交的就是这一句（实测 `b/post_d1.log` D2）⇒ 只有穿过一层指针才认。
        let void_via_ptr = arrow && matches!(agg, Type::Void);
        // 🔴 `D1010` 的点臂：基数是 void **值** ⇒ 本座那一枚抄本照答。`void` **对象**（`void v; v.m`）
        // 不走这一格：本站在声明处就把 `void v;` 丢了、`v` 落成 undeclared ⇒ 由原有的「明确不是记录」
        // 那一臂答（实测 `M7`/`M8` 本句与宿主同，差的是 undeclared 那一句 ⇒ 在册 ⚪ `D710`）。
        if !(void_via_ptr || d1010_void_value || Self::d745_definitely_not_record(&agg)) {
            return;
        }
        self.diags.push(Diagnostic::err(
            "E1140",
            format!("request for member ‘{field}’ in something not a structure or union"),
            op_sp.clone(),
        ));
    }

    /// 🔴 `D865`：记录**完整**而那一枚成员不在名册上 ⇒ gcc 在**运算符 token** 那一枚硬答
    /// `‘T’ has no member named ‘x’`、`rc=1` 不落产物。修前这一问只由 `src/ir.rs` 的降级警告
    /// 答（`W1009 unknown aggregate member 'x' (incomplete struct?)`、`rc=0` **落产物** ⇒
    /// 读一枚不存在的字段静默按偏移 0 算）。座位从降级那一处挪到解析器的成员查找，量的就是
    /// **落点**：gcc 点 `.`/`->` 那一枚 token（实测 `A1` 1:49、`A3` 1:50、`A17` 1:58 ⇒
    /// `.` 退一格、`->` 退两格），只有这一位还拿着它（与 🟢 `D745` 同一枚 span、同一次调用）。
    /// 不答的两侧都按实测留着：①只有 tag 没有字段（回填也补不上）⇒ gcc 另有
    /// `invalid use of undefined type ‘struct S’`（🔴 `D872`）；②类型明确不是记录 ⇒
    /// 🟢 `D745`/🟢 `D753` 那两句先答，本座不叠。近名提示 `; did you mean ‘a’?`
    /// 与它把落点从运算符换到名上那一面 ⇒ ⚪ `D858`；typedef 名那一面（`‘S_t’ {aka ‘struct S’}`、
    /// 匿名 typedef 的 `‘A’`）⇒ ⚪ `D685` 的 `{aka}` 那一格；`const struct S` 的限定符前缀
    /// 本站丢 ⇒ 本站新登记的那一格。
    fn d865_missing_member(&mut self, base: &Expr, field: &Ident, arrow: bool, op_sp: &Span) {
        let agg = if arrow {
            match base.ty() {
                Type::Ptr(inner) => inner.base.clone(),
                Type::Array(elem, _) => elem.base.clone(),
                other => other,
            }
        } else {
            base.ty()
        };
        let (kind, nm, fields) = match &agg {
            Type::Struct(nm, f, _, _, _) => ("struct", nm, f),
            Type::Union(nm, f, _, _, _) => ("union", nm, f),
            _ => return,
        };
        // 名册与 `type_of_member` 同一位读者：嵌进来的那一枚为空（前向声明）时按最新定义回填。
        let hit = if fields.is_empty() {
            match self.struct_defs.get(nm.as_str()) {
                Some((defs, _, _, _, _)) => find_field(defs, &field.name).is_some(),
                None => return,
            }
        } else {
            find_field(fields, &field.name).is_some()
        };
        if hit {
            return;
        }
        self.d865_emit_missing_member(kind, &Self::bitfield_name(nm), &field.name, op_sp);
    }

    /// `E1160` 的**唯一发射位**：码在这一处分配、抄本在这一处住；落点由读者给。🟢 `D865` 的读者给
    /// `.`/`->` 那一枚**运算符 token**，🔴 `D879` 的读者给**指定位的那一枚名子**（实测 `E1` 1:38）。
    fn d865_emit_missing_member(&mut self, kind: &str, subject: &str, field: &str, sp: &Span) {
        self.diags.push(Diagnostic::err(
            "E1160",
            format!("‘{} {}’ has no member named ‘{}’", kind, subject, field),
            sp.clone(),
        ));
    }

    /// 一枚 `VarDecl` 带着「声明符类型 + 初值」⇒ 本座按类型走指定位。函数声明、无初值那一族都走不到
    /// 发射位（`d879_walk` 只认 `InitList` 与 `CompoundLit`）。
    /// 🔴 `D895` 的声明读者：一枚座位读 `parse_decl` 吐出的**每一条**声明（对象与函数两族的声明符臂
    /// 都从这一位过，实测 `G7` `int v[2];` 与 `G9`/`G10` 的函数原型/定义都不在声明符那一条臂上落笔）。
    /// 种类按 `Decl` 的形状分；`definition` 与 `declaration` 按「带不带初值 / 有没有函数体」分
    /// （实测 `G1` 带初值、`G2`/`G10` 有函数体 ⇒ `previous definition`；`E2`/`G7`/`G9` 没有 ⇒ `declaration`）。
    fn gnu89_inline_only_decl(&self, f: &FuncDecl) -> bool {
        self.opts.gnu89_inline && f.is_inline && !f.is_static
    }

    fn d895_check_decl(&mut self, d: &Decl, d896_asked: bool) {
        match d {
            Decl::Var(v) => {
                // 🔴 `D895`：种类按**类型**分，不按语法外形分。`extern typeof(f) f;`
                // （内核 `EXPORT_SYMBOL_GPL(f)` 的展开形态）与 `typedef` 出来的函数声明
                // 都落成 `VarDecl`，携带的却是函数类型；按对象登记就会与先前那枚真正的
                // 函数定义撞 `E1166 redeclared as different kind of symbol`。
                let is_func_ty = matches!(v.ty, Type::Func(..));
                let kind = if is_func_ty { D895Kind::Func } else { D895Kind::Object };
                // 🔴 `D905`：主账里那串拼法要留下「写下的是 `[0]`」这一枚事实 —— 下一枚声明问
                // 「先前那一枚完整吗」时只能从这里读（🟢 `D861` 的名册已被本枚覆盖）。
                let spelling = self.d905_zero_bound_spelling(&v.ty, &v.name.name);
                let ty = v.ty.clone();
                self.d895_ask_cross_kind(
                    &v.name.name,
                    kind,
                    spelling,
                    v.init.is_some(),
                    &v.name.span,
                    ty,
                    d896_asked,
                    v.is_static,
                    v.is_extern,
                );
            },
            Decl::Func(f) => {
                let ty = Type::Func(
                    TyBox::new(f.ret_ty.clone().into()),
                    f.params.iter().map(|p| p.ty.clone().into()).collect(),
                );
                let spelling = self.d895_type_spelling(&ty);
                self.d895_ask_cross_kind(
                    &f.name.name,
                    D895Kind::Func,
                    spelling,
                    f.body.is_some() && !self.gnu89_inline_only_decl(f),
                    &f.name.span,
                    ty,
                    d896_asked,
                    f.is_static,
                    f.is_extern,
                );
            },
            _ => {},
        }
    }

    fn d879_check_decl(&mut self, d: &Decl) {
        if let Decl::Var(v) = d {
            if let Some(init) = &v.init {
                self.d867_fam = None;
                let ty = v.ty.clone();
                self.d879_check_designated(&ty, init);
                // 🔴 `D867`：非静态存储期的对象初始化柔性数组成员 ⇒ gcc 收
                // `non-static initialization of a flexible array member`。静态存储期
                // （文件作用域变量、`static` 局部）gcc 收 ⇒ 不在此问。
                if let Some(sp) = self.d867_fam.take() {
                    if self.in_function && !v.is_static {
                        self.diags.push(Diagnostic::err(
                            "U8",
                            "non-static initialization of a flexible array member".to_string(),
                            sp,
                        ));
                    }
                }
            }
        }
    }

    /// 🔴 `D879`：初值**指定位**吃不存在的成员。与 🟢 `D865` 同一枚句子、同一枚码、**不同判据与不同落点**
    /// （那一位问表达式 `s.b`、点在运算符上；本位问 `struct S s = { .b = 1 }`、点在名子上，实测
    /// `.work_tmp/st_d879/probe_gnu23.log` 的 `E1` 1:38、`E4` 1:66、`E17` 1:38 + 1:46），修前本站**一句不交**、
    /// `rc=0` **落产物**（往一枚不存在的槽上写）。判据只有一条：按目标类型走到那一步，**记录完整**（含
    /// `struct_defs` 回填）而名册没有这一枚名子。不答的两侧按实测留着：①那一枚**不是记录** ⇒
    /// 🔴 `D884` 那句 `field name not in record or union initializer`（`E18`/`E22`）；②下标指定位打在非数组上 ⇒
    /// 🔴 `D883`（`E21`）。这两族本座一句不抢（反面尺按码核过）。反过来，**前向声明而从未定义**那一族
    /// 本座**照问**：`struct Q; struct Q q = { .b = 1 };`（`E23`）gcc 与本站都交 `1:27 ‘struct Q’ has no member
    /// named ‘b’` ⇒ 不因「记录不完整」而哑；那一形其余两句（不完整类型那两问）归 🔴 `D872`。
    /// 伴句 `excess elements in struct initializer`（⚪ `D776`）与
    /// `(near initialization for …)`（⚪ `D856`）都不在本座尺内。
    fn d879_check_designated(&mut self, ty: &Type, init: &Expr) {
        match init {
            Expr::InitList { inits, .. } => self.d879_walk(ty, inits),
            Expr::CompoundLit { ty: lty, inits, .. } => {
                let lty = lty.clone();
                self.d879_walk(&lty, inits)
            },
            _ => {},
        }
    }

    /// 一枚初值列按目标类型走下去：记录 ⇒ 位置项按字段序、指定位按链；数组 ⇒ 逐位往元素走；
    /// **都不是**（标量/指针那一格）⇒ 指定位那一问照问（🔴 `D883`/🔴 `D884` 的落点，实测 `F14`
    /// `int v = { [0] = 1 };` 与 `F21` `struct S *p = { [0] = 1 };` 都问），位置项则不再往下走
    /// （那一族是 ⚪ `D889` 的 `braces around scalar initializer`，不是本座的判据）。
    /// 指定位走错的那一格，值那一侧仍要往下走，只是改用 `d879_fall` 算出的那一格（实测 `F29`/`F34`）。
    fn d879_walk(&mut self, ty: &Type, inits: &[InitItem]) {
        let elem = match ty {
            Type::Array(inner, _) => Some(inner.base.clone()),
            _ => None,
        };
        // 两本名册：`members` = **顶层**（无设计符的初值列按它走，匿名联合整体算一步）；
        // `fields` + `top_of` = 摊平表（指定位查名子用它，查到的位置再换算回顶层游标）。
        let (members, fields, top_of): (Vec<(String, Type)>, Vec<(String, Type)>, Vec<usize>) =
            match self.d879_fields(ty) {
                Some(raw) => {
                    let (f, m) = Self::d879_flatten_mapped(raw);
                    let top = raw.iter().map(|x| (x.name.clone(), x.ty.clone())).collect();
                    (top, f, m)
                },
                None => (vec![], vec![], vec![]),
            };
        let is_record = matches!(ty, Type::Struct(..) | Type::Union(..));
        let mut tpos = 0usize;
        for item in inits {
            match item {
                InitItem::Expr(v) => {
                    let (next, fam_name) = if is_record {
                        match members.get(tpos) {
                            Some((n, t)) => {
                                (Some(t.clone()), if n.is_empty() { None } else { Some(n.clone()) })
                            },
                            None => (None, None),
                        }
                    } else {
                        (elem.clone(), None)
                    };
                    tpos += 1;
                    if let Some(next) = next {
                        if is_zero_sized_array(&next)
                            && fam_name.is_some_and(|n| self.d867_true_fam_fields.contains(&n))
                        {
                            self.d867_fam = Some(Self::d879_expr_span(v));
                        }
                        self.d879_check_value(&next, v);
                    }
                },
                InitItem::Designated { designator, value } => {
                    if let Some(idx) = Self::d879_field_index(designator, &fields) {
                        if is_zero_sized_array(&fields[idx].1)
                            && self.d867_true_fam_fields.contains(&fields[idx].0)
                        {
                            self.d867_fam = Some(Self::d879_first_token(designator));
                        }
                        tpos = top_of.get(idx).map(|i| i + 1).unwrap_or(tpos);
                    }
                    // 整枚指定位的起手 token（名子那一句一次就落在这里，链上的步不许各落各的）
                    let top = Self::d879_chain_start(designator);
                    match self.d879_chain(ty.clone(), designator, &top) {
                        D879Slot::Slot(next) | D879Slot::Fall(next) => {
                            self.d879_check_value(&next, value)
                        },
                        D879Slot::Halt => {},
                    }
                },
            }
        }
    }

    /// 值那一侧只有再套一枚初值列才继续走（复合字面量那一枚由它自己的读者答）。
    fn d879_check_value(&mut self, ty: &Type, value: &Expr) {
        if let Expr::InitList { inits, .. } = value {
            self.d879_walk(ty, inits)
        }
    }

    /// 名册读者（与 🟢 `D865` 同一位回填规矩）：交出名子到类型的表，匿名成员按 C11 6.7.2.1 提升摊平。
    /// 无名册（只有 tag）⇒ `None`，那一族归 🔴 `D872`。
    fn d879_roster(&self, ty: &Type) -> Option<(&'static str, String, Vec<(String, Type)>)> {
        let (kind, nm, own) = match ty {
            Type::Struct(nm, f, _, _, _) => ("struct", nm, f),
            Type::Union(nm, f, _, _, _) => ("union", nm, f),
            _ => return None,
        };
        let list = if !own.is_empty() {
            Self::d879_flatten(own)
        } else {
            match self.struct_defs.get(nm.as_str()) {
                Some((defs, _, _, _, _)) => Self::d879_flatten(defs),
                None => return None,
            }
        };
        Some((kind, Self::bitfield_name(nm), list))
    }

    /// 整枚指定位的起手 token = 链上第一枚成分的**首 token 往前退一格**（`Field` 退到 `.`、
    /// 下标退到 `[`）。走错的步在链上第几枚与此无关（`F19` 错在 `.x`，落点仍是那枚 `[`）。
    /// 退格只做一次：早先在本函数里递归调用自己，起手 token 就被退了两格（实测名子那一句全体
    /// 比 gcc 偏左一格，`F9` 1:36 对 1:37、`F19` 1:18 对 1:19）。
    fn d879_chain_start(designator: &Designator) -> Span {
        let sp = Self::d879_first_token(designator);
        Span {
            line: sp.line,
            col: sp.col.saturating_sub(1),
            ..sp
        }
    }

    /// 链上第一枚成分自己的首 token：名子那一枚、下标（或范围左端点）那一枚的表达式。
    /// 解析器把整条链摊平在一层里（`parse_designator` 一路 `push`），`Chain` 套 `Chain` 只作递归保险。
    fn d879_first_token(designator: &Designator) -> Span {
        match designator {
            Designator::Field(id) => id.span.clone(),
            Designator::Index(e) | Designator::Range(e, _) => Self::d879_expr_span(e),
            Designator::Chain(items) => Self::d879_first_token(items.first().unwrap()),
        }
    }

    /// 🔴 `D883` 与 🔴 `D884` 两句的唯一住处。**两句落点不同、各按实测**：下标那一句落在
    /// **出错那一步的下标表达式自己**那一枚 token 上（`F1` `[0]`⇒1:38 是 `0`、`F25` `.a[0]`⇒1:40、
    /// `F24` `[0 ... 1]`⇒1:38 是范围左端点、`F3`/`F29` 逐枚各落自己那一步）；名子那一句落在
    /// **整枚指定位的起手 token** 上（`F9` `.a.b`⇒1:37 是第一个 `.`、`F11` `.s.a.b`⇒1:63、
    /// `F19` `[0].x`⇒1:19 是那枚 `[`、`F10` 里侧那一枚⇒1:44 是里侧的 `.`）。
    /// 一枚指定位只一句：链上第一步错就停（`F8` `[0].a` 只交 index 那一句）。
    fn d879_emit_step_mismatch(&mut self, which: u8, sp: &Span) {
        if !self.d879_remember(sp) {
            return;
        }
        let (code, msg) = match which {
            0 => ("E1162", "array index in non-array initializer"),
            _ => ("E1163", "field name not in record or union initializer"),
        };
        self.diags
            .push(Diagnostic::err(code, msg.to_string(), sp.clone()));
    }

    /// 同一枚落点只记一次名（🟢 `D865` 的缺成员句与 🔴 `D883`/🔴 `D884` 的两句共用这一位记名）。
    fn d879_remember(&mut self, sp: &Span) -> bool {
        let at = (sp.line, sp.col);
        if !self.d879_asked.contains(&at) {
            self.d879_asked.push(at);
            return true;
        }
        false
    }

    /// 表达式自己的 span（指定位下标那一格要往回退一枚 `[` ⇒ 只需要**首 token** 那一枚 span）。
    /// 与 `src/ir.rs` 的 `expr_span` 同一张表：枚举措掉任何一臂都会在这里编译不过，正好当作漂移警报。
    fn d879_expr_span(expr: &Expr) -> Span {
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

    /// 沿一枚 designator 链走下去，交出叶子那一格（`D879Slot`）：缺成员/走错那一问在链上就地答、
    /// 答完即停（实测 `E17` 两枚指定位各一句 ⇒ 每枚链一句；`F8` `[0].a` 只交第一问；`E4` `.s.b`
    /// 只问最后那一枚名子）。`top` = **本枚初值项**整条指定位的起手 token，名子那一句落它。
    fn d879_chain(&mut self, start: Type, designator: &Designator, top: &Span) -> D879Slot {
        match designator {
            Designator::Field(id) => {
                if !matches!(start, Type::Struct(..) | Type::Union(..)) {
                    // 🔴 `D884`：那一格根本不是记录（标量/指针/数组/函数都算）⇒ 起手 token 一句、链停
                    self.d879_emit_step_mismatch(1, top);
                    return self.d879_fall(&start);
                }
                let (kind, subject, fields) = match self.d879_roster(&start) {
                    Some(r) => r,
                    None => return D879Slot::Halt,
                };
                match fields.iter().find(|(n, _)| **n == *id.name) {
                    Some((_, fty)) => D879Slot::Slot(fty.clone()),
                    None => {
                        if self.d879_remember(&id.span) {
                            self.d865_emit_missing_member(kind, &subject, &id.name, &id.span);
                        }
                        self.d879_fall(&start)
                    },
                }
            },
            Designator::Index(e) | Designator::Range(e, _) => match start {
                Type::Array(inner, _) => D879Slot::Slot(inner.base.clone()),
                // 🔴 `D883`：下标指定位打在**非数组**上（记录、标量、指针都是；实测 `F1`/`F14`/`F21`/`F5`），
                // 落点是这一步自己的下标表达式（`F25` `.a[0]` ⇒ 1:40，不是整条指定位的起手）
                other => {
                    let at = Self::d879_expr_span(e);
                    self.d879_emit_step_mismatch(0, &at);
                    self.d879_fall(&other)
                },
            },
            Designator::Chain(items) => {
                let mut cur = start;
                for step in items {
                    cur = match self.d879_chain(cur, step, top) {
                        D879Slot::Slot(t) => t,
                        D879Slot::Fall(t) => return D879Slot::Fall(t),
                        D879Slot::Halt => return D879Slot::Halt,
                    };
                }
                D879Slot::Slot(cur)
            },
        }
    }

    /// 走错一步之后，值那一侧改用哪一格继续走：那一格是记录 ⇒ 用它的**第一枚成员**（实测 `F37`/`F41`/
    /// `F42`：gcc 那句 `note: (near initialization for …)` 的正主就是 `s.t.n` 这一枚，里侧的 `.y`
    /// 恰是第一枚成员的真成员时**不问**）；名册是空的（只有 tag）⇒ 不走，交 `Halt`（实测 `F39`）；
    /// 那一格不是记录 ⇒ 用它自己（实测 `F32` `.a.b` 错在 `int` 上，里侧 `{ [0] = 1 }` 照问）。
    fn d879_fall(&mut self, start: &Type) -> D879Slot {
        if let Type::Struct(..) | Type::Union(..) = start {
            return match self
                .d879_roster(start)
                .and_then(|(_, _, f)| f.first().map(|(_, t)| t.clone()))
            {
                Some(first_field) => D879Slot::Fall(first_field),
                None => D879Slot::Halt,
            };
        }
        D879Slot::Fall(start.clone())
    }

    /// 名册摊平：具名字段直接入表；匿名记录成员（C11 6.7.2.1）把自己提升进去 ⇒ `.a` 指定位在
    /// `struct S { struct { int a; }; }` 上合法（实测 `E24` 两侧同 `rc=0` 落产物）。
    fn d879_flatten(fields: &[Field]) -> Vec<(String, Type)> {
        Self::d879_flatten_mapped(fields).0
    }

    /// 摊平的同时交出**每一项来自哪一枚顶层成员**（`map[i]` = 摊平表第 `i` 项的顶层下标）。
    /// 无设计符的初值列要按**顶层**成员走（一枚匿名联合整体算一步），只有指定位才按摊平表查名子；
    /// 两者混用时游标必须能换算，否则 `{ .p = 1, { .name = "x" }, .q = 3 }` 会把内层花括号
    /// 摊到 `name`（`char *`）上而假报 `E1163`（内核 `trace_event_call` 一族，见
    /// docs/design/alloc-arena-interning-plan.md §8.10）。
    fn d879_flatten_mapped(fields: &[Field]) -> (Vec<(String, Type)>, Vec<usize>) {
        fn go(
            fields: &[Field],
            base: Option<usize>,
            out: &mut Vec<(String, Type)>,
            map: &mut Vec<usize>,
        ) {
            for (i, f) in fields.iter().enumerate() {
                let top = base.unwrap_or(i);
                if !f.name.is_empty() {
                    out.push((f.name.clone(), f.ty.clone()));
                    map.push(top);
                    continue;
                }
                if let Type::Struct(_, inner, _, _, _) | Type::Union(_, inner, _, _, _) = &f.ty {
                    go(inner, Some(top), out, map);
                }
            }
        }
        let mut out = vec![];
        let mut map = vec![];
        go(fields, None, &mut out, &mut map);
        (out, map)
    }

    /// 不求值的**类型形**操作数（`sizeof (T)` / `_Alignof (T)` / `__alignof__ (T)`）里那一次
    /// `parse_type()` 会把声明状态置脏（`decl_storage`/`decl_attrs`/`spec_quals`/`decl_quals`/
    /// `spec_addr_space`/`decl_auto_type`），而外层声明随后读的正是这几个字段 ⇒ 进出都要快照/回写。
    /// 不隔离的现量：`const int v __attribute__((aligned(_Alignof(struct S)))) = 1;` 假报
    /// `E1172 conflicting type qualifiers`（内核 `fair_sched_class` 那一形，见
    /// docs/design/alloc-arena-interning-plan.md §8.10）。
    fn parse_type_operand_isolated(&mut self) -> Option<Type> {
        let saved_storage = self.decl_storage;
        let saved_attrs = self.decl_attrs.clone();
        let saved_spec_quals = self.spec_quals;
        let saved_decl_quals = self.decl_quals;
        let saved_addr_space = self.spec_addr_space;
        let saved_auto_type = self.decl_auto_type;
        let ty = self.parse_type();
        self.decl_storage = saved_storage;
        self.decl_attrs = saved_attrs;
        self.spec_quals = saved_spec_quals;
        self.decl_quals = saved_decl_quals;
        self.spec_addr_space = saved_addr_space;
        self.decl_auto_type = saved_auto_type;
        ty
    }

    /// 记录的**顶层**成员（不摊平；匿名成员的名字是空串）。与 [`Self::d879_roster`] 选同一本账：
    /// 自己有字段就用自己的，否则回 `struct_defs` 那本（只有 tag 的两处都没有 ⇒ `None`）。
    fn d879_fields<'b>(&'b self, ty: &'b Type) -> Option<&'b [Field]> {
        match ty {
            Type::Struct(nm, f, _, _, _) | Type::Union(nm, f, _, _, _) => {
                if !f.is_empty() {
                    Some(f.as_slice())
                } else {
                    self.struct_defs.get(nm.as_str()).map(|d| d.0.as_slice())
                }
            },
            _ => None,
        }
    }

    /// 链的**第一枚**字段位（位置初值的续位要从它之后开始，实测 `E13` `{ 1, .b = 2 }` 之后没有第三位）。
    fn d879_field_index(designator: &Designator, fields: &[(String, Type)]) -> Option<usize> {
        match designator {
            Designator::Field(id) => fields.iter().position(|(n, _)| **n == *id.name),
            Designator::Chain(items) => items
                .first()
                .and_then(|s| Self::d879_field_index(s, fields)),
            _ => None,
        }
    }

    /// `D753` 的那一侧：`->` 的左侧**既不是指针、也不衰减成指针** ⇒ gcc 在**运算符位**答
    /// `invalid type argument of ‘->’ (have ‘T’)`，`T` 是那一枚的相容/提升后底层打印名
    /// （实测 `.work_tmp/st_d753/b/d1.sh` 40 枚形）。
    fn d753_arrow_on_non_pointer(&mut self, ty: &Type, op_sp: &Span) {
        let Some(name) = Self::d753_promoted_print_name(ty) else {
            return;
        };
        self.diags.push(Diagnostic::err(
            "E1142",
            format!("invalid type argument of ‘->’ (have ‘{name}’)"),
            op_sp.clone(),
        ));
    }

    /// `D753` 的「类型 → gcc 打印名」那一格：**拿不出可核印名的形状交 `None` = 本站不问**，
    /// 每一枚 `None` 都按实测登记（typedef 名要带 `{aka …}`、`Named`、向量、定点/虚数、
    /// 已给底层类型的枚举、只有 tag 的记录/枚举、`void` 对象另有第三句）。
    fn d753_promoted_print_name(ty: &Type) -> Option<String> {
        let name = match ty {
            // 提升族：`char`/`signed char`/`unsigned char`/`short`/`unsigned short`/`_Bool`
            // 一律打印 `int`（实测 T2/T7/T8/T10/T11/T12）
            Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Short
            | Type::UShort
            | Type::Int => "int".to_string(),
            Type::UInt => "unsigned int".to_string(),
            Type::Long => "long int".to_string(),
            Type::ULong => "long unsigned int".to_string(),
            Type::LongLong => "long long int".to_string(),
            Type::ULongLong => "long long unsigned int".to_string(),
            Type::Int128 => "__int128".to_string(),
            Type::UInt128 => "__int128 unsigned".to_string(),
            Type::BitInt { bits, unsigned } => {
                if *unsigned {
                    format!("unsigned _BitInt({bits})")
                } else {
                    format!("_BitInt({bits})")
                }
            },
            Type::Float => "float".to_string(),
            Type::Double => "double".to_string(),
            Type::LongDouble => "long double".to_string(),
            // `_Atomic(int)` 打印内型（实测 T24）；复数打印 `complex <内型>`（实测 T22，`_` 不吃）
            Type::Atomic(inner) => Self::d753_promoted_print_name(&inner.base)?,
            Type::Complex(inner) => {
                format!("complex {}", Self::d753_promoted_print_name(&inner.base)?)
            },
            Type::Enum(_, values, None) => Self::d753_enum_compat_name(values)?,
            // 只有 tag 的那一枚（`fields.is_empty()`）另有 ⚪ `D754` 那一句 ⇒ 本站不问
            Type::Struct(nm, fields, _, _, _) if !fields.is_empty() => {
                format!("struct {}", Self::bitfield_name(nm))
            },
            Type::Union(nm, fields, _, _, _) if !fields.is_empty() => {
                format!("union {}", Self::bitfield_name(nm))
            },
            Type::Char16
            | Type::Char32
            | Type::Fract
            | Type::Accum
            | Type::Imaginary(_)
            | Type::Enum(..)
            | Type::Vector(..)
            | Type::Named(_)
            | Type::Struct(..)
            | Type::Union(..)
            | Type::Void
            | Type::Ptr(_)
            | Type::Array(_, _)
            | Type::Func(..)
            | Type::Float128 => return None,
        };
        Some(name)
    }

    /// `D753`：枚举行为那格 —— 枚举的相容类型 = 装得下所有取值的**最小那一枚**，全非负走无符号族、
    /// 出现负数走有符号族（实测 T16 `{E1}` ⇒ `unsigned int`、T17 巨值 ⇒ `long unsigned int`、
    /// T18 `{Gm=-1}` ⇒ `int`）。
    fn d753_enum_compat_name(values: &[(String, i64)]) -> Option<String> {
        let min = values.iter().map(|(_, v)| *v).min()?;
        let max = values.iter().map(|(_, v)| *v).max()?;
        Some(
            if min < 0 {
                if min >= i32::MIN as i64 && max <= i32::MAX as i64 {
                    "int"
                } else {
                    "long int"
                }
            } else if max <= u32::MAX as i64 {
                "unsigned int"
            } else {
                "long unsigned int"
            }
            .to_string(),
        )
    }

    /// `D745` 的那一侧：整数族/浮点/字符/定点/复数/枚举/指针/数组/向量/函数 —— 全是**明确不是记录**。
    fn d745_definitely_not_record(ty: &Type) -> bool {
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
                | Type::Int128
                | Type::UInt128
                | Type::Float
                | Type::Double
                | Type::LongDouble
                | Type::Fract
                | Type::Accum
                | Type::Complex(_)
                | Type::Imaginary(_)
                | Type::Enum(_, _, _)
                | Type::Ptr(_)
                | Type::Array(_, _)
                | Type::Vector(_, _)
                | Type::Func(_, _)
        )
    }

    fn d730_unwrap_direct_compound_lit(init: Expr, obj: &Type, deduced: bool) -> Expr {
        // D740: 初值列**元素位**。D730/D735 的三臂读者只挂在「声明符的初值」上,
        // 而 `int *a[2] = {(int[]){1,2}, (int[]){3,4}}` 里两枚数组字面量被
        // `InitList` 裹着, 判据没下钻 ⇒ 静态初值写成裸字面量, 一跑就段错误
        // (gcc 发 `__compound_literal.N` + `.quad` 重定位)。这里按数组元素类型
        // 下钻每个元素, 复用 [`Self::d730_fold_one_compound_lit`] 那一枚判据。
        if let Expr::InitList { inits, span, ty } = init {
            // 元素位的目标类型: 数组按元素同型, struct/union 按位置取字段类型。
            // 取不齐 (union 多元素 / 字段数少于初值数等复杂形状) 就整表原样交回,
            // 不猜 —— 宁可走旧路也不静默改坏别的聚合初始化。
            let elem_types: Vec<Type> = match obj {
                Type::Array(inner, _) => vec![inner.base.clone(); inits.len()],
                Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => (0..inits
                    .len())
                    .map(|i| fields.get(i).map(|f| f.ty.clone()))
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if !inits.is_empty() && elem_types.len() == inits.len() {
                let inits = inits
                    .into_iter()
                    .zip(elem_types)
                    .map(|(item, default_ty)| {
                        // 指定符 `.field = ...`: 按字段名取字段类型, 不能按位置。
                        // 实测 `union U { int i; int *p; } u = {.p = (int[]){9,10}};`
                        // 按位置会取到 `int i` ⇒ 衰减判据不触发 ⇒ 段错误。
                        let elem_ty = match (&item, obj) {
                            (
                                InitItem::Designated { designator, .. },
                                Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _),
                            ) if matches!(designator.as_ref(), Designator::Field(_)) => {
                                let Designator::Field(f) = &**designator else {
                                    unreachable!()
                                };
                                fields
                                    .iter()
                                    .find(|fld| fld.name.as_str() == f.name.as_str())
                                    .map(|fld| fld.ty.clone())
                                    .unwrap_or(default_ty)
                            },
                            _ => default_ty,
                        };
                        match item {
                            InitItem::Expr(e) => {
                                InitItem::Expr(Self::d730_fold_one_compound_lit(e, &elem_ty, false))
                            },
                            InitItem::Designated { designator, value } => InitItem::Designated {
                                designator,
                                value: Self::d730_fold_one_compound_lit(value, &elem_ty, false),
                            },
                        }
                    })
                    .collect();
                return Expr::InitList { inits, span, ty };
            }
            return Expr::InitList { inits, span, ty };
        }
        Self::d730_fold_one_compound_lit(init, obj, deduced)
    }

    /// D730/D735 那一枚「同型 ⇒ 折初值列 / 指针吃数组 ⇒ 取自己地址」判据的唯一
    /// 住处; D740 元素位下钻也复用它, 不另起第二问。
    fn d730_fold_one_compound_lit(init: Expr, obj: &Type, deduced: bool) -> Expr {
        let Expr::CompoundLit {
            ty: cl,
            inits,
            span,
        } = init
        else {
            return init;
        };
        if inits.is_empty() {
            return Expr::CompoundLit {
                ty: cl,
                inits,
                span,
            };
        }
        // 同一枚类型 ⇒ 折成它带的那一枚初始化列（`D730` 本体）。
        if deduced || cl == *obj {
            return Expr::InitList {
                inits,
                span,
                ty: cl,
            };
        }
        // `D735`：对象是**指针**而那一枚字面量是**数组** ⇒ C 的衰减就是「取它自己的地址」，
        // 交给已有的 `&(T){…}` 那一臂（gcc 发 `__compound_literal.N` + `.quad` 重定位）。
        // `ty` 直接用声明上的指针类型 ⇒ 限定符与「指向数组的指针」都不用再推一遍。
        if matches!(obj, Type::Ptr(_)) && matches!(cl, Type::Array(_, _)) {
            return Expr::AddrOf {
                e: Box::new(Expr::CompoundLit {
                    ty: cl,
                    inits,
                    span: span.clone(),
                }),
                ty: obj.clone(),
                span,
            };
        }
        Expr::CompoundLit {
            ty: cl,
            inits,
            span,
        }
    }

    /// `D718` 那三句措辞的唯一住处（三份字面、一句一抄本）。
    fn auto_needs_plain_declarator_msg(tok: &str, std_auto: bool) -> String {
        if std_auto {
            format!(
                "‘{}’ requires a plain identifier, possibly with attributes, as declarator",
                tok
            )
        } else {
            format!("‘{}’ requires a plain identifier as declarator", tok)
        }
    }

    fn auto_needs_initializer_msg(tok: &str) -> String {
        format!("‘{}’ requires an initialized data declaration", tok)
    }

    fn auto_single_declarator_msg(tok: &str) -> String {
        format!("‘{}’ may only be used with a single declarator", tok)
    }

    /// `D685` 那一枚码只留**一份字面**：成员位与变量位（`D692`）两位读者加末尾那一本账的
    /// 复查都从这里取，那一枚码的字面只许出现一次（同 `D706` 那一课的「单一绑定」）。
    fn incomplete_tag_code() -> &'static str {
        "E0037"
    }

    fn incomplete_tag_type(&self, ty: &Type) -> Option<String> {
        match ty {
            Type::Struct(nm, fields, align, _, _) | Type::Union(nm, fields, align, _, _)
                if !nm.is_empty() && fields.is_empty() && *align == 0 =>
            {
                let kind = if matches!(ty, Type::Union(..)) {
                    "union"
                } else {
                    "struct"
                };
                Some(format!("{} {}", kind, nm))
            },
            Type::Enum(nm, vals, _) if !nm.is_empty() => {
                if vals.is_empty() && !self.enum_defs.contains_key(nm.as_str()) {
                    Some(format!("enum {}", nm))
                } else {
                    None
                }
            },
            _ => None,
        }
    }

    /// D685 数组元素那一格的探针：C11 6.7.2.1/2 要「元素类型完整」，而**指针自己永远完整**
    /// （实测 `b/c2.sh`：A1 `struct S x[3];` 拒、A4 `struct S *x[3];` 收）⇒ 只钻
    /// `Array` 与 `Ptr` 两层的组合：`struct S (*p)[3];` 是「指针**后面**跟着数组」，
    /// 数组那一格照样撞那一句（实测 `b/c3.sh` 的 W5）；`struct S x[2][3];` 要钻两层
    /// 才撞上（实测 A2）。
    fn incomplete_array_element(&self, ty: &Type) -> Option<String> {
        match ty {
            Type::Array(inner, _sz) => match self.incomplete_tag_type(&inner.base) {
                Some(tag) => Some(tag),
                None => self.incomplete_array_element(&inner.base),
            },
            Type::Ptr(inner) => self.incomplete_array_element(&inner.base),
            _ => None,
        }
    }

    /// D685 那两句措辞的**唯一住处**（逐字同 `gcc -std=gnu11 -Wall -c`，引号是 U+2018/U+2019）：
    /// 字段那一格点**字段名**（实测 K1/K2/K3/K4/E5/F1/A6/W3/W9 —— 一枚类里两枚不完整字段
    /// 各交一句、按写下顺序，见 `b/c2.sh` 的 A6），数组元素那一格点 **tag 带种类**
    /// （实测 `b/c3.sh` 的 W1/W2）。
    fn incomplete_field_msg(name: &str) -> String {
        format!("field ‘{}’ has incomplete type", name)
    }

    /// D685 数组元素那一句（同一问、换位置换句子 —— 与 `D680` 那两格同一形状）。
    /// 已知措辞面差一格：写在元素位的那一枚若是 typedef 名，gcc 交
    /// `… element type ‘ST’ {aka ‘struct S’}`（实测 `b/c3.sh` 的 W10）而本站交折出来的
    /// tag ⇒ 那一格登记在 `D685` 条里，不在这里猜。
    fn incomplete_element_msg(tag: &str) -> String {
        format!("array type has incomplete element type ‘{}’", tag)
    }

    /// D690 唯一一座：「此刻这一枚 `enum` 的定义体里一枚枚举数都没有吗？」
    /// 判据按实测划成「`{` 之后紧跟 `}`」，不是「折出来的列表为空」：`enum E { , };` 那一形
    /// gcc 交的是另一问（`expected identifier before ‘,’ token`，实测 `b/c1.sh` 的 S1/S3/S7）
    /// ⇒ 拿「列表空」当分界就替它答了一句。匿名那一枚同样问（`enum {};`，E3/E4），
    /// tag 有无、`static`/`typedef` 前缀、写在类体里还是块里都不改答案（E5/E6/E8/P4）。
    fn enum_body_is_empty(&self) -> bool {
        self.cur.kind == TokKind::RBrace
    }

    /// D690 那一句（逐字同 `gcc -std=gnu11 -Wall -c`；四档方言同句、`-fpermissive` 也不降级，
    /// 实测 `b/c1.sh` 的 E11..E13）。gcc 的指针落在定义体那一枚 `}` 上（`enum E {};` ⇒ `1:9`）。
    fn empty_enum_msg() -> &'static str {
        "empty enum is invalid"
    }

    /// D693 唯一一座：「这一枚字段是不是 C99 的**柔性数组**？」
    /// 分界按实测划成「AST 是零长数组 **且** 这一枚声明符写下过空括号」：
    /// `int x[]` 拒（实测 `b/c1.sh` 的 A1）、GNU 的 `int x[0]` 与 `typedef int Z[0]` 都收（B5/B6/C?），
    /// 两枚在 `Type::Array(_, ArraySize::Const(0))` 里同形 ⇒ 只能靠写下的那一枚分。
    /// 多维 `int x[][3];` 算（最外那一层是空括号，实测 A?/K2）。
    fn flexible_array_field(&self, ty: &Type) -> bool {
        self.array_suffix_written_unsized && is_zero_sized_array(ty)
    }

    /// D690/D693 同一族里本站那一句（逐字同 `gcc -std=gnu11 -Wall -c`，四档方言同句，
    /// 实测 `b/c1.sh` 的 D1..D3）。gcc 的指针落在**柔性那一枚的声明符**上，不是后面那枚字段。
    fn flexible_not_at_end_msg() -> &'static str {
        "flexible array member not at end of struct"
    }

    /// D691 唯一一座：「这一枚位域的**类型**属于哪一族、精度几 bit？」
    /// 逐条照 `gcc/c/c-decl.cc` 的 `check_bitfield_type_and_width`（那一格从 6600 起）：
    /// 只认 `INTEGER`/`BOOLEAN`/`ENUMERAL`/`BITINT` 四族，其余交 `has invalid type` 并把类型
    /// 换成 `unsigned int`（精度 32）**继续问宽度**（实测 `b/c2.sh` 的 O3：`float a : 33;` 两句）。
    /// `_Atomic` 在 gcc 那里是**限定符**，不参与这一问（实测 `b/c1.sh` 的 A1 交的是原子那一句，
    /// 不是 invalid type）⇒ `Type::Atomic` 那一形剥掉再问，前缀那一形由读者把旗递进来。
    /// 精度表按实测划：`_Bool` 1（`b/c1.sh` 的 C5 收 / W6 拒）、`char` 8（C4 收 / W1 拒）、
    /// `short` 16、`int` 32（C1 收 / W3 拒）、`long` 随 lp64（W4 `long : 65` 在 x86-64 拒）、
    /// `__int128` 128（`b/c1.sh` 的 C7 收 / `b/c2.sh` 的 V4 `129` 拒）、枚举取**底层类型**
    /// （`b/c2.sh` 的 R4：packed 那一枚 gcc 交 `width of ‘e’ exceeds its type` ⇒ 底层 8 bit；
    /// R1/R3 的 `: 17`/`: 9` 都收 ⇒ 没写底层就是 `int`，不按枚举**取值范围**收窄）。
    /// 两格已知残差：`_BitInt(N)` 的 N 在 `Type` 里没位置（`_BitInt` 那一臂把它折成最近的基础
    /// 类型）⇒ 只能取折出来的那一枚；`Type::Named`（没折开的名字，`typeof` 那一臂）猜不出族
    /// ⇒ `Undecided`，两句都不交，同 `D685` 那一格的 stance。
    fn bitfield_type_face(&self, ty: &Type) -> BitfieldTypeFace {
        let long_bits = if self.opts.is_lp64 { 64 } else { 32 };
        match ty {
            Type::Bool => BitfieldTypeFace::Prec(1),
            Type::Char | Type::SChar | Type::UChar | Type::Char8 => BitfieldTypeFace::Prec(8),
            Type::Char16 => BitfieldTypeFace::Prec(16),
            Type::Char32 => BitfieldTypeFace::Prec(32),
            Type::Short | Type::UShort => BitfieldTypeFace::Prec(16),
            Type::Int | Type::UInt => BitfieldTypeFace::Prec(32),
            Type::Long | Type::ULong => BitfieldTypeFace::Prec(long_bits),
            Type::LongLong | Type::ULongLong => BitfieldTypeFace::Prec(64),
            Type::Int128 | Type::UInt128 => BitfieldTypeFace::Prec(128),
            Type::Enum(_, _, Some(under)) => self.bitfield_type_face(&under.base),
            Type::Enum(..) => BitfieldTypeFace::Prec(32),
            // gcc 的 `BITINT_TYPE` 也在四族里，精度就是 `TYPE_PRECISION` = N：
            // `_BitInt(22) a : 7` 合法（bitint-34），`_BitInt(8) a : 9` 超宽。
            Type::BitInt { bits, .. } => BitfieldTypeFace::Prec(*bits),
            Type::Atomic(inner) => self.bitfield_type_face(&inner.base),
            Type::Named(_) => BitfieldTypeFace::Undecided,
            _ => BitfieldTypeFace::Invalid,
        }
    }

    /// D691 那六句的**点名位**：匿名那一枚 gcc 拿 `<anonymous>` 进引号（实测 `b/c2.sh` 的
    /// M1/M3/M4；它的位置落在外层 tag 上，本站落在声明符起点 —— 位置残差登记在台账）。
    fn bitfield_name(nm: &str) -> String {
        if nm.is_empty() {
            "<anonymous>".to_string()
        } else {
            nm.to_string()
        }
    }

    /// D691 那六句的**唯一住处**（逐字同 `gcc -std=gnu11 -Wall -c`，引号 U+2018/U+2019）。
    /// 句子按 `check_bitfield_type_and_width` 里的**写下顺序**问：宽度三格 → 类型族 → 精度 →
    /// 原子（实测 `b/c2.sh` 的 O1/O2/O3、`b/g1.sh` 的 G8/G13：一形撞几条就交几条）。
    /// 原子那一格在 `gcc/c/c-decl.cc:7836`，问的是 `%qE` 而不是 `%qs` ⇒ 匿名时整句换了
    /// （实测 `b/c2.sh` 的 M5 交 `bit-field has atomic type`，命名那一枚交带名那一句）。
    fn bitfield_not_const_msg(name: &str) -> String {
        format!("bit-field ‘{}’ width not an integer constant", name)
    }

    fn bitfield_negative_width_msg(name: &str) -> String {
        format!("negative width in bit-field ‘{}’", name)
    }

    fn bitfield_zero_width_msg(name: &str) -> String {
        format!("zero width for bit-field ‘{}’", name)
    }

    fn bitfield_invalid_type_msg(name: &str) -> String {
        format!("bit-field ‘{}’ has invalid type", name)
    }

    fn bitfield_width_exceeds_msg(name: &str) -> String {
        format!("width of ‘{}’ exceeds its type", name)
    }

    fn bitfield_atomic_msg(nm: &str) -> String {
        if nm.is_empty() {
            "bit-field has atomic type".to_string()
        } else {
            format!("bit-field ‘{}’ has atomic type", nm)
        }
    }

    /// D698 唯一一座：「文法在等的那一枚 token，写的到底是什么？」—— 只答 gcc 把那一枚 token
    /// **写进句子里**的形状。实测（`.work_tmp/st_d698/b/c2.sh` 的 P1..P15、Q1..Q8）分四档：
    /// 数字常量（`1`/`1u`/`0x1`/`1.5` 全同一档）= `numeric constant`、字符串 = `string constant`
    /// —— 这两档**不带引号也不带 ` token`**；字符常量打的是它的**原拼写**（`'a'`，dcc 的
    /// CharLit 文本本身就带直引号）；剩下的按「拼写以字母或 `_` 开头」分两档：关键字与
    /// identifier 打弯引号的拼写（`‘sizeof’`、`‘B’`），标点/运算符/`...` 还要补一枚 ` token`
    /// （`‘,’ token`、`‘&&’ token`、`‘...’ token`）。
    /// 分界按**拼写**划而不是按变体名猜：dcc 的 `Kw*` 变体带的就是原拼写，字母开头那一档正好是
    /// 「关键字 + identifier」两枚合起来的形状。EOF 不在这一格（`None` ⇒ 句尾换成 `at end of input`）。
    fn gcc_token_descriptor(&self) -> Option<String> {
        let t = self.cur.text;
        match self.cur.kind {
            TokKind::Eof => None,
            TokKind::Number | TokKind::FloatLit => Some("numeric constant".to_string()),
            TokKind::StringLit => Some("string constant".to_string()),
            TokKind::CharLit | TokKind::WideCharLit => Some(t.to_string()),
            _ => {
                let word = t
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_');
                Some(if word {
                    format!("‘{}’", t)
                } else {
                    format!("‘{}’ token", t)
                })
            },
        }
    }

    /// D698 那两句的**唯一住处**（逐字同 `gcc -std=gnu11 -Wall -c`）：主干按文法停的那一位换
    /// （[`EnumSlip`]），`before` 后面接座里那一枚 descriptor；EOF 那一格 gcc 不换 descriptor
    /// 而换句尾（实测 `enum E {` ⇒ `expected identifier at end of input`、
    /// `enum E { A` ⇒ `expected ‘,’ or ‘}’ at end of input`）。
    fn enum_slip_msg(slip: EnumSlip, desc: Option<&str>) -> String {
        let what = match slip {
            EnumSlip::Identifier => "expected identifier",
            EnumSlip::CommaOrBrace => "expected ‘,’ or ‘}’",
        };
        Self::gcc_expected_msg(what, desc)
    }

    /// gcc 那一句「expected … （before X / at end of input）」的**唯一措辞处**：🟢 `D698` 的两条文法滑句、
    /// 🟢 `D877` 的「少一枚逗号」与 🔴 `D809` 的「`_Alignas` 缺括号」同形 ⇒
    /// 主干交给调用者，`before`/句尾这一截只一份抄本。
    fn gcc_expected_msg(what: &str, desc: Option<&str>) -> String {
        match desc {
            Some(d) => format!("{} before {}", what, d),
            None => format!("{} at end of input", what),
        }
    }

    /// D698 的发射器：一枚枚举体里**只交第一句**文法滑句（实测 `b/c2.sh`：`{ , , }`、
    /// `{ A ; B ; }`、`{ 1 2 , 3 4 }`、`{ A B C }` 各只交一句，而两枚**分开的**枚举体各交一句
    /// ⇒ 账记在体上，不记在文件上）。
    fn report_enum_slip(&mut self, latched: &mut bool, slip: EnumSlip) {
        if *latched {
            return;
        }
        let desc = self.gcc_token_descriptor();
        let sp = self.cur.span.clone();
        self.diags
            .push(Diagnostic::err("E0041", Self::enum_slip_msg(slip, desc.as_deref()), sp));
        *latched = true;
    }

    /// D680 唯一一座：「写在**这一位**的那一枚 storage class，这一位收不收？」
    /// 答 `(原拼写, 那一枚 token 的位置)`；`None` = 这一位不归这一问（类型名、限定符、
    /// `inline`、任何不在下面实测表里的拼写全在 `None` 那一侧 —— 白名单按 `.work_tmp/st_d680/b/`
    /// 量，没量过的拼写不造分支，同 `D678` 那一课）。
    /// 两位的集合差在 `register`：形参位**收**（C99 6.7.1/2 那一枚例外，实测 `void f(register int x)`
    /// gcc `rc=0`），成员位**拒**（实测 `struct S { register int a; };` 撞 specifier-qualifier-list
    /// 那一句）。`typedef` 在标准里不算 storage class，但 gcc 在这两位交的是**同一句**
    /// （实测 `void f(typedef int x)` / `struct S { typedef int a; }`）⇒ 跟着这一座走。
    /// C23 的 `auto` 形参那一档也不开例外：`-std=gnu2x` 下 `void f(auto x)` gcc 仍交
    /// `storage class specified for parameter ‘x’`（`b/msg.sh` 的 A1/A2）⇒ 不读 `opts.is_c23`。
    fn storage_class_rejected_here(&self, site: StorageSpecSite) -> Option<(String, Span)> {
        let spelling: &str = match self.cur.kind {
            TokKind::KwStatic => "static",
            TokKind::KwExtern => "extern",
            TokKind::KwAuto => "auto",
            TokKind::KwTypedef => "typedef",
            TokKind::KwRegister if site == StorageSpecSite::Field => "register",
            TokKind::Ident if matches!(self.cur.text.as_str(), "_Thread_local" | "__thread") => {
                self.cur.text.as_str()
            },
            _ => return None,
        };
        Some((spelling.to_string(), self.cur.span.clone()))
    }

    /// D680 形参位那句拒辞的**唯一措辞处**（有名点名列在引号里，无名那一句 gcc 换成
    /// `unnamed parameter` —— 实测 `void f(static int);`）。那对引号是 gcc 自己的 U+2018/U+2019。
    fn param_storage_class_msg(name: Option<&str>) -> String {
        match name {
            Some(n) => format!("storage class specified for parameter ‘{}’", n),
            None => "storage class specified for unnamed parameter".to_string(),
        }
    }

    /// 🔴 `D976` 成员位「声明符读完之后跟着一枚裸名字」那句拒辞的**唯一措辞处**（宿主按原拼写点名；
    /// 实测 `asm`/`__asm__` 在成员位也算裸名字 —— ZN11/ZN12 两句与 ZN1 同句同列 ⇒ 不为其造例外）。
    fn member_after_declarator_msg(spelling: &str) -> String {
        format!(
            "expected \u{2018}:\u{2019}, \u{2018},\u{2019}, \u{2018};\u{2019}, \u{2018}}}\u{2019} or \u{2018}__attribute__\u{2019} before \u{2018}{}\u{2019}",
            spelling
        )
    }

    /// D680 成员位那句拒辞的**唯一措辞处**：C 的 `specifier-qualifier-list` 里没有这一类，
    /// 于是 gcc 交的是**语法错**并按原拼写点名（实测 `static`/`register`/`extern`/`auto`/
    /// `_Thread_local`/`__thread`/`typedef` 七枚同句，只差引号里那个词）。
    fn field_specifier_list_msg(spelling: &str) -> String {
        format!("expected specifier-qualifier-list before ‘{}’", spelling)
    }

    /// D680 + 🔴 `D958` 成员位那一问的**唯一收口**：位置决定句子（串首 = 文法在等
    /// specifier-qualifier-list ⇒ 那一句；说明符之后 = 文法在等声明符 ⇒ 另一句），两枚 error 码
    /// 与「拒完跳到本条 `;`/`}` 再读后面的成员」的排水**只在这里分配一次**。
    /// 读者两枚：`D680` 那一圈按 `scan_storage_class_in_specifier_run` 找到的 storage class 报名，
    /// 🔴 `D958` 那一圈按 C23 的 `constexpr` 报名（实测 `AC9 struct S { constexpr int m; };`
    /// = 宿主那句 `expected specifier-qualifier-list before ‘constexpr’`，落点在那枚 token `1:12`）。
    fn reject_member_specifier_word(&mut self, spelling: &str, at_head: bool, sp: Span) {
        let (code, msg) = if at_head {
            ("E0034", Self::field_specifier_list_msg(spelling))
        } else {
            ("E0035", Self::field_declarator_msg(spelling))
        };
        self.diags.push(Diagnostic::err(code, msg, sp));
        self.drain_member_decl_to_semi();
    }

    /// 🔴 `D975` 成员位那一问的**扫描腿**：走一遍本条成员的说符串，找出第一枚 `constexpr`，
    /// 答 `(那一格的 span, 那一格是不是串首)`；探完还原位置（与 🟢 `D680` 那座同一做法）。
    /// 走法只读 `is_declaration_specifier` 那张**唯一**的表 ⇒ 不在这里另列一份拼写表
    /// （🟢 `D680` 形状件钉的正是「两份表漂移 = `W5` 那一形的成因」）。
    /// 串首 = 文法在等 specifier-qualifier-list（🟢 `D958` 收的那一格）；
    /// 串中 = 文法在等声明符（本枚收的那一格）⇒ 两句都归 🟢 `D680` 那一处收口。
    fn scan_member_constexpr_in_specifier_run(&mut self) -> Option<(Span, bool)> {
        let sv = self.save_parse_state();
        let mut found: Option<(Span, bool)> = None;
        let mut steps = 0usize;
        loop {
            if self.d958_member_constexpr_ahead() {
                if found.is_none() {
                    found = Some((self.cur.span.clone(), steps == 0));
                }
                self.advance();
                steps += 1;
                continue;
            }
            if !self.is_declaration_specifier() {
                break; // 声明符、`,`、`}` ⇒ 这一串的尾巴
            }
            self.advance();
            steps += 1;
        }
        self.restore_parse_state(&sv);
        found
    }

    /// 🔴 `D958` 成员位那一臂的入圈判据：C23 的 `specifier-qualifier-list` 里没有 `constexpr`
    /// （`constexpr` 在这一档才是关键字 ⇒ 这一臂**要**读方言旗，与 `D680` 那张 storage class 表「不读旗」同行不冲突）。
    fn d958_member_constexpr_ahead(&self) -> bool {
        self.opts.is_c23 && self.cur.kind == TokKind::Ident && self.cur.text == "constexpr"
    }

    /// 成员位撞禁之后的恢复走法（实测那一族只交第一句、后面的成员照旧在册）：跳到本条的 `;` 并吃下它。
    fn drain_member_decl_to_semi(&mut self) {
        while self.cur.kind != TokKind::Semi
            && self.cur.kind != TokKind::RBrace
            && self.cur.kind != TokKind::Eof
        {
            self.advance();
        }
        if self.cur.kind == TokKind::Semi {
            self.advance();
        }
    }

    /// D680 那两圈「走一遍说明符串」的探针（扫描找那一枚、前瞻取那个名）共用的**唯一谓词**：
    /// 这一格算不算声明说明符？storage class 那一族借 `D680` 那座问一次
    /// （`Field` 那一档 = 一枚都不收的**全集**，正好当「这是不是一枚 storage class」来问），
    /// 类型关键字与限定符逐枚列 —— 同一张表不留两份（`W5` 那一形实测就是两份表漂移：
    /// 前瞻不认识 `_Thread_local`，于是把它当成了形参名印进报文）。
    fn is_declaration_specifier(&self) -> bool {
        if self
            .storage_class_rejected_here(StorageSpecSite::Field)
            .is_some()
        {
            return true;
        }
        matches!(
            self.cur.kind,
            TokKind::KwInline
                | TokKind::KwConst
                | TokKind::KwVolatile
                | TokKind::KwRestrict
                | TokKind::KwAtomic
                | TokKind::KwSigned
                | TokKind::KwUnsigned
                | TokKind::KwInt
                | TokKind::KwChar
                | TokKind::KwShort
                | TokKind::KwLong
                | TokKind::KwFloat
                | TokKind::KwDouble
                | TokKind::KwVoid
                | TokKind::KwBool
                | TokKind::KwComplex
                | TokKind::KwStruct
                | TokKind::KwUnion
                | TokKind::KwEnum
        ) || matches!(self.cur.kind, TokKind::Ident
            if self.typedefs.contains_key(self.cur.text.as_str()))
    }

    /// D680 那句报文要点名那一枚形参，而名字住在**声明符**那一头 ⇒ 探一遍
    /// （走 token 再 `restore_parse_state`，位置不动）。走法只问共用的那张说明符表，
    /// 因此那一枚撞禁的 token 在串首还是串中都能跨过（`void f (const static int x)` 点得出 `x`）。
    /// 落空（抽象声明符 `void f (static int)`）⇒ `None` ⇒ 换 `unnamed parameter` 那一句。
    fn param_declarator_name_ahead(&mut self) -> Option<(String, Span)> {
        let sv = self.save_parse_state();
        loop {
            if self.is_declaration_specifier() {
                self.advance();
                continue;
            }
            // 函数指针形参的名字在 `(*name` 里头：星与左括号跨过，右括号不跨（跨出去就出了这一枚形参）
            if matches!(self.cur.kind, TokKind::Star | TokKind::LParen) {
                self.advance();
                continue;
            }
            break;
        }
        let found = if let TokKind::Ident = self.cur.kind {
            Some((self.cur.text.to_string(), self.cur.span.clone()))
        } else {
            None
        };
        self.restore_parse_state(&sv);
        found
    }

    /// D680 那句**声明符那一格**的拒辞（实测 `struct S { const static int a; };` 与
    /// `struct S { volatile extern int a; };` gcc 交的是这一句而不是 specifier-qualifier-list 那句
    /// —— 说明符串已经吃过，文法在那里等的是声明符 ⇒ **同一问、第二句**，位置决定句子）。
    fn field_declarator_msg(spelling: &str) -> String {
        format!("expected identifier or ‘(’ before ‘{}’", spelling)
    }

    /// D680 形参位那一问的**扫描腿**：说明符串里**任何一格**写了一枚被禁的 storage class 都算
    /// （实测 `void f (const static int x)` / `void f (volatile auto int x)` /
    /// `void f (int a, const static int b)` 都撞 parameter 那一句 —— 头一版只查头上那一枚，
    /// 这三形就静默收下了）。
    /// 答 `(拼写, 那一格的 span, 从头走到那一格要消费几枚 token, 那一格是不是串首)`；
    /// 探完还原位置（与 `D678` 那座同一做法）。串尾之外的 token（声明符、`,`、`)`）一律停。
    fn scan_storage_class_in_specifier_run(
        &mut self,
        site: StorageSpecSite,
    ) -> Option<(String, Span, usize, bool)> {
        let sv = self.save_parse_state();
        let mut found: Option<(String, Span, usize, bool)> = None;
        let mut steps = 0usize;
        loop {
            if let Some((spelling, sp)) = self.storage_class_rejected_here(site) {
                if found.is_none() {
                    found = Some((spelling, sp, steps + 1, steps == 0));
                }
                self.advance();
                steps += 1;
                continue;
            }
            if !self.is_declaration_specifier() {
                break; // 声明符、`,`、`)` ⇒ 这一串的尾巴
            }
            self.advance();
            steps += 1;
        }
        self.restore_parse_state(&sv);
        found
    }

    /// D680 形参位那一问的**唯一收口**：问 → 探名字 → 交 gcc 那句 → 把串首到那一枚为止消费掉，
    /// 剩下的部分留给原路当合法形参声明解析（gcc 的恢复同此）。
    /// `true` = 本站答过了（已记账），调用处因此不必再为那一枚 token 造第二份判据。
    fn eat_rejected_param_storage_class(&mut self) -> bool {
        let Some((spelling, spec_span, steps, _at_head)) =
            self.scan_storage_class_in_specifier_run(StorageSpecSite::Param)
        else {
            return false;
        };
        let _ = &spelling; // 形参位那一句不点名 storage class（gcc 点的是**形参**）
        let named = self.param_declarator_name_ahead();
        let (msg, sp) = match &named {
            Some((nm, nsp)) => (Self::param_storage_class_msg(Some(nm)), nsp.clone()),
            None => (Self::param_storage_class_msg(None), spec_span),
        };
        // D679 读者②（整串回放）：gcc 在这一位**先**答相容表、**后**答上面那一句 ⇒ 顺序钉死。
        self.replay_storage_class_run();
        self.diags.push(Diagnostic::err("E0033", msg, sp));
        for _ in 0..steps {
            self.advance(); // 串首到那一枚为止：`const static` 两格都要走掉
        }
        true
    }

    /// D668 唯一答案处：「写在说明符序列里的那一枚 `restrict`，它那一枚类型说明符是不是指针？」
    /// `Type::Named`（依赖名 / 还没折出来的名字）⇒ 语法层答不了，**不收**（不许猜一个）。
    fn restrict_specifier_is_pointer(ty: &Type) -> bool {
        matches!(ty, Type::Ptr(_))
    }

    /// D668 那句拒辞的**唯一措辞处**（与 gcc 的 C 侧同句 `invalid use of 'restrict'`，
    /// C++ 侧那句是不同的报文，见 `D665`）。
    fn invalid_use_of_restrict_msg() -> String {
        "invalid use of 'restrict' \
         (C99 6.7.3/8: restrict 只能落在自己就是指针的那一枚类型说明符上)"
            .to_string()
    }

    fn finish_type(&mut self, ty: Type, specifiers_only: bool) -> Type {
        let ty = if self.decl_attrs.may_alias {
            ty.mark_may_alias()
        } else {
            ty
        };
        // D668 [C99 6.7.3/8 + GCC 实测]: `restrict` 写在**声明说明符序列**里时，
        // 它那一枚类型说明符自己必须是指针类型 —— 指针层属于声明符、不属于说明符，
        // 所以 `__restrict int *p` 拒（虽然声明出来的对象确实是指针），
        // 而 `typedef int *ip; __restrict ip x;` 收（那一枚说明符自己就是指针）；
        // `typedef int arr[3]; __restrict arr *ap;` 同样拒（`arr` 折出来是数组）。
        // 与 C++ 侧那座 [`crate::cpp::parser::CppParser::non_pointer_type_specifier_at`] 同判据
        // 而**不同座**：C 侧的说明符集合、回退圈与 typedef 表都不同，而且 C 必须查 typedef
        // （gcc 在 C 里就是按 typedef 所指的类型判的），语法层答不了的那一格才不许猜。
        if let Some(sp) = self.spec_restrict_span.take() {
            if !Self::restrict_specifier_is_pointer(&ty) {
                self.diags
                    .push(Diagnostic::err("E0031", Self::invalid_use_of_restrict_msg(), sp));
            }
        }
        // 应用 parse_type_mode 中通过 parse_attributes 存储的 vector_size,
        // 处理 __attribute__((vector_size(N))) 出现在类型之前的场景
        let ty = if let Some(vsize) = self.decl_attrs.vector_size.take() {
            let elem_size = ty.size().max(1);
            let count = vsize / elem_size;
            Type::Vector(TyBox::new(ty.into()), count)
        } else {
            ty
        };
        let ty = self.try_parse_vector_attr(ty);
        if specifiers_only {
            return ty;
        }
        // 限定符可在基类型与 * 之间 (C 声明符语法); 也可出现地址空间限定符
        // `T const *p`: const 在 * 之前, 应属于 pointed-to 类型
        // `T * const p`: const 在 * 之后, 应属于指针变量
        // 先保存 decl_quals, 如果没有 * 则恢复
        let saved_decl_quals = self.decl_quals;
        self.skip_ptr_qualifiers();
        let has_ptr = self.cur.kind == TokKind::Star;
        if !has_ptr {
            // 没有 *, 限定符属于变量而非 pointed-to 类型, 恢复
            self.decl_quals = saved_decl_quals;
        } else {
            // 有 *: 限定符属于 pointed-to 类型
            // 将 skip_ptr_qualifiers 收集的限定符应用到内部类型
            // spec_quals 包含基类型前的限定符 (如 const char *)
            // decl_quals 包含基类型后、* 前的限定符 (如 char const *)
            let inner_quals = self.spec_quals | self.decl_quals;
            self.spec_quals = QualifierFlags::NONE;
            self.d899_typeof_quals = QualifierFlags::NONE;
            self.decl_quals = QualifierFlags::NONE;
            let ty = self.parse_ptr_suffix_with_quals(ty, inner_quals);
            // 抽象函数指针声明符
            let ty = self.try_parse_abstract_func_ptr(ty);
            return self.parse_array_suffix(ty);
        }
        let ty = self.parse_ptr_suffix(ty);
        // 抽象函数指针声明符: `(*)(params)` 形式 (无变量名的函数指针类型)
        // 例如: void (*)(struct pt_regs *) 在 __builtin_types_compatible_p 中
        let ty = self.try_parse_abstract_func_ptr(ty);
        // 数组后缀: `int [N]`, `int []` (C99 柔性数组), `(int)[N]`
        self.parse_array_suffix(ty)
    }

    /// 尝试解析抽象函数指针声明符: `(*)(params)`
    /// 匹配模式: 当前 token 为 `(`, peek 为 `*`, 再后面为 `)` 或限定符后跟 `)`
    /// 仅匹配无名形式 (抽象声明符), 不匹配 `(*name)(params)` 形式
    fn try_parse_abstract_func_ptr(&mut self, mut ty: Type) -> Type {
        if self.cur.kind != TokKind::LParen || self.peek.kind != TokKind::Star {
            return ty;
        }
        // 保存解析器状态, 以便在不是抽象函数指针时恢复
        let saved_cur = self.cur.clone();
        let saved_peek = self.peek.clone();
        let saved_pos = self.lex.pos;
        let saved_line = self.lex.line;
        let saved_col = self.lex.col;

        self.advance(); // (
        self.advance(); // *
                        // 跳过可能的 const/volatile/restrict 限定符与段寄存器限定符
                        // (__seg_fs/__seg_gs 等): 与 parse_ptr_suffix / parse_func_ptr_inner
                        // 同步, 避免抽象函数指针类型 (如 typeof 中的 `int (*)(...)`)
                        // 报告意外 token.
        self.skip_ptr_qualifiers();
        // 跳过可能的地址空间属性 __attribute__((...))
        if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
            self.skip_attributes();
        }
        // 如果有标识符, 说明是命名声明符如 (*func), 不是抽象函数指针类型
        // 恢复解析器状态并返回
        if self.cur.kind == TokKind::Ident {
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        if self.cur.kind != TokKind::RParen {
            // 不是抽象函数指针, 恢复状态
            self.cur = saved_cur;
            self.peek = saved_peek;
            self.lex.pos = saved_pos;
            self.lex.line = saved_line;
            self.lex.col = saved_col;
            return ty;
        }
        self.advance(); // )
                        // 现在期望 `(params)` 形式的函数参数列表
        if self.cur.kind != TokKind::LParen {
            // 不是函数指针。但如果 `(*)` 后面跟的是数组后缀（`int (*)[4]`），必须
            // **先**把后缀作用于基类型、**再**包指针 —— 与 parse_params / typedef 那两处
            // 同一个结合顺序：`int (*)[4]` 是「指向 4 个 int 的数组的指针」（8 字节），
            // 不是「4 个 int* 的数组」（32 字节）。旧代码在这里只包一层 `Ptr` 就返回，
            // 剩下的 `[4]` 由调用方的 `parse_array_suffix` 套在指针上，实测
            // `sizeof((int(*)[4])0)` 返 32 而 gcc 返 8。在这里消掉后缀之后，调用方
            // `parse_array_suffix` 就看不到 `[` 了，不会重复包裹。
            if self.cur.kind == TokKind::LBracket {
                let arr_ty = self.parse_array_suffix(ty);
                return Type::Ptr(TyBox::new(arr_ty.into()));
            }
            // 可能只是指针抽象 `(*)`
            ty = Type::Ptr(TyBox::new(ty.into()));
            return ty;
        }
        self.advance(); // (
        let params = self.parse_params().unwrap_or_default();
        if self.cur.kind == TokKind::RParen {
            self.advance();
        }
        // 🔴 `D1027`：抽象形参 `T (*)()` 的 `()` 归途旗记到本枚。
        self.d1027_last_unproto = params.is_empty() && self.d896_params_unspecified;
        let func_ty =
            Type::Func(TyBox::new(ty.into()), params.iter().map(|p| p.ty.clone().into()).collect());
        ty = Type::Ptr(TyBox::new(func_ty.into()));
        // 可能后面还有函数指针后缀
        self.try_parse_abstract_func_ptr(ty)
    }

    /// 解析类型后的数组后缀: `int`, `int [N]`, `int [N][M]`, `int []`.
    /// 出现在 cast / sizeof / 变量声明等多种上下文. 空括号 `[]` 用 ArraySize::Const(0)
    /// 表示柔性数组, 后续 codegen 阶段会处理为指针语义.
    fn parse_array_suffix(&mut self, mut ty: Type) -> Type {
        // 多维数组从内向外结合 (C11 6.7.6.2p4): `int [2][8]` 是
        // "2 个 int[8]", 收集维度后反转包裹, 与函数指针数组一致.
        let mut arr_sizes = Vec::new();
        while self.cur.kind == TokKind::LBracket {
            let la = self.cur.span.clone();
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
                    let e = self.parse_expr().unwrap_or(Expr::Int {
                        v: 0,
                        span: la.clone(),
                        ty: Type::Int,
                    });
                    self.fold_array_dim(e)
                }
            } else {
                // D693: `[` 之后紧跟 `]` = 写下的柔性数组（与 `[0]` 在 AST 里同形，见那座）
                self.array_suffix_written_unsized = true;
                // 🔴 `D869`：同一格按**圈**再记一笔（这一圈不经 `d861_written_unsized_size`）
                self.d869_dim_written.push(true);
                ArraySize::Const(0)
            };
            let _ = self.expect(TokKind::RBracket, "']'");
            arr_sizes.push(arr_size);
        }
        // 🔴 `D869` 判据（类型名那一支：`typeof(int[2][])`、cast、抽象声明符）：这一支手上没有
        // declarator 名字 ⇒ 只记「元素写下成 `[]`」那一格，句子由后面读到本串的那位读者补
        //（实测 `typeof(int[2][]) x;` 两句落 1:11 = `x`、伴句里**没有**名子）。
        let d869_flags = self.d869_take_dim_flags(arr_sizes.len());
        // （**无名**那一旗：类型名这一支的 declarator 手上没有名字 ⇒ 伴句走没有名子那一臂）
        self.d869_note_unsized_element(&ty, &arr_sizes, &d869_flags, false);
        for sz in arr_sizes.into_iter().rev() {
            ty = Type::Array(TyBox::new(ty.into()), sz);
        }
        ty
    }

    fn parse_type_mode(&mut self, specifiers_only: bool) -> Option<Type> {
        let mut is_unsigned = false;
        // 源里有没有显式写 `signed` —— 只用来把 plain `char` 与 `signed char` 分开
        // （见 [`Self::resolve_base`] 的理由）。
        let _is_signed = false;
        let mut is_long = 0u8;
        let mut is_short = false;
        let mut base: Option<Type> = None;
        // `_BitInt(N)` 的语义精度：不能直接折成基础类型，否则 `_Generic`/`wb`
        // 字面量的精度信息会丢（`0wb + 1wb` 的 `_BitInt(2)` 会被折成 `int`）。
        // 符号性仍由 is_unsigned/pre_unsigned 决定。
        let mut bitint_width: Option<u32> = None;
        // unsigned/signed 在第一个 loop 中被跳过时标记,
        // 传递给第二个 loop 处理. 这样 `unsigned const char`
        // 和单独的 `unsigned` 都能正确解析.
        let mut pre_unsigned = false;
        let mut pre_signed = false;
        // 重置当前声明说明符的限定符和地址空间 (每次新的类型解析开始时清空)
        self.spec_quals = QualifierFlags::NONE;
        self.d899_typeof_quals = QualifierFlags::NONE;
        self.decl_quals = QualifierFlags::NONE;
        self.spec_addr_space = AddrSpace::None;
        self.spec_restrict_span = None;
        // D691: 同理，`_Atomic` 那一枚旗只在**本条**声明说明符里有效
        // （不清就会把上一条声明写过的 `_Atomic` 递给下一条 —— 而 `_Atomic int g;`
        // 后面紧跟一枚普通位域是常见写法）。
        self.atomic_spec_written = false;
        // 跳过存储类/const/volatile/_Atomic/__extension__/__attribute__
        loop {
            // C23 [[attributes]]: 在类型限定符之间出现，在 match 之前检查
            if self.cur.kind == TokKind::LBracket && self.peek.kind == TokKind::LBracket {
                self.parse_std_attributes();
                continue;
            }
            // 段寄存器地址空间限定符可出现在声明说明符序列的任意位置
            if self.try_consume_seg_qualifier() {
                continue;
            }
            match self.cur.kind {
                // D679 读者①（逐枚记账）：这四臂各是那张相容表的一枚输入，问句全在座里答。
                TokKind::KwStatic => {
                    let sp = self.cur.span.clone();
                    self.note_storage_class("static", &sp);
                    self.decl_storage.is_static = true;
                    self.advance();
                },
                TokKind::KwExtern => {
                    let sp = self.cur.span.clone();
                    self.note_storage_class("extern", &sp);
                    self.decl_storage.is_extern = true;
                    self.advance();
                },
                TokKind::KwRegister => {
                    let sp = self.cur.span.clone();
                    self.note_storage_class("register", &sp);
                    self.decl_storage.is_register = true;
                    self.advance();
                },
                TokKind::KwTypedef => {
                    // D679: `typedef` 也能出现在这一串的中段（实测 `static typedef int T;`
                    // 撞 `multiple`），而 `parse_decl` 那一臂只管串首那一枚 ⇒ 这一臂补上串中。
                    // 🔴 `D937`：这一臂从前只记账不吃旗 ⇒ 串中的 `typedef` 折不出 typedef。
                    let sp = self.cur.span.clone();
                    self.note_storage_class("typedef", &sp);
                    self.decl_storage.is_typedef = true;
                    self.advance();
                },
                TokKind::KwConst => {
                    self.spec_quals |= QualifierFlags::CONST;
                    self.advance();
                },
                TokKind::KwVolatile => {
                    self.spec_quals |= QualifierFlags::VOLATILE;
                    self.advance();
                },
                TokKind::KwRestrict => {
                    self.spec_quals |= QualifierFlags::RESTRICT;
                    // D668: 记下「restrict 写在说明符序列里」这一格 —— 问句在
                    // `finish_type` 里问一次，本站不在这里判（这里还不知道那一枚说明符折成什么类型）。
                    // D676: 后面没有声明符时这一格不是限定符，是**空声明**的尾巴 ⇒ 不许问
                    // （`int restrict;` gcc 收 + warn，修前本站把它拦成了拒）。
                    if self.declarator_can_follow() {
                        self.spec_restrict_span = Some(self.cur.span.clone());
                    }
                    self.advance();
                },
                TokKind::KwInline => {
                    self.decl_attrs.is_inline = true;
                    self.advance();
                },
                // constexpr: C23 编译期常量声明.
                // 变量: 隐含 const, 必须以常量表达式初始化
                // 函数: 等价 inline + always_inline
                TokKind::Ident if self.opts.is_c23 && self.cur.text == "constexpr" => {
                    self.d958_take_constexpr();
                },
                // auto: C89 存储类 或 C23 类型推导
                TokKind::KwAuto => {
                    // 检查下一个 token 是否是类型说明符
                    // 如果是, auto 是 C89 存储类 (等价于跳过)
                    // 否则是 C23 类型推导 (auto x = expr;)
                    let next_is_type = matches!(
                        self.peek.kind,
                        TokKind::KwChar
                            | TokKind::KwInt
                            | TokKind::KwShort
                            | TokKind::KwLong
                            | TokKind::KwFloat
                            | TokKind::KwDouble
                            | TokKind::KwSigned
                            | TokKind::KwUnsigned
                            | TokKind::KwVoid
                            | TokKind::KwBool
                            | TokKind::KwStruct
                            | TokKind::KwUnion
                            | TokKind::KwEnum
                            | TokKind::KwConst
                            | TokKind::KwVolatile
                            | TokKind::KwStatic
                            | TokKind::KwExtern
                            | TokKind::KwRegister
                            | TokKind::KwComplex
                            | TokKind::KwAtomic
                            | TokKind::KwAuto
                            | TokKind::KwInline
                    );
                    if !self.opts.is_c23 {
                        // D679: 非 C23 那一档里 `auto` **总是**一枚 storage class —— gcc 的门
                        // 是方言旗（`declspecs_add_scspec` 的 RID_AUTO 臂：`flag_isoc23 &&
                        // 还没吃过类型说明符`才留给推导），而旧写法按「下一枚是不是类型」猜 ⇒
                        // 猜测表里没有 thread 那两枚拼写，于是 `auto _Thread_local int x;`
                        // （-std=gnu11）把 auto 当成了推导、答不出
                        // `‘_Thread_local’ used with ‘auto’`（实测 `b/c3.sh` 的 T13）。
                        let sp = self.cur.span.clone();
                        self.d688_auto_written = true;
                        self.note_storage_class("auto", &sp);
                        self.advance();
                    } else if next_is_type
                        || base.is_some()
                        || is_unsigned
                        || pre_unsigned
                        || pre_signed
                        || is_long > 0
                        || is_short
                    {
                        // D718（按实测补的一格）：这一串说明符里**已经吃过类型**时，那一枚 `auto`
                        // 不再是推导位而是 storage class（实测 `unsigned auto x;` ⇒ gcc 问的是
                        // `D688` 那一句在 `1:15`，不是「要有初值」；`c_parser_declspecs` 的
                        // `any_auto_type_p` 在类型到达后就被撤掉）。
                        // C89 存储类: 记账后跳过 (auto 是默认存储类)
                        let sp = self.cur.span.clone();
                        // D688：C23 那一档里这一枚 `auto` 只有**那一格还空着**才折成 storage class
                        //（gcc 等到类型到达才折，[`gcc/c/c-decl.cc:12063`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L12063)：
                        // 已记过别的 storage class / thread / constexpr 三者都不写 `csc_auto`）。
                        // 本站按下一枚猜 ⇒ 猜测表里那三枚 storage class 拼写也要留给推导位。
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
                        self.note_storage_class("auto", &sp);
                        self.advance();
                    } else {
                        // C23 类型推导
                        // D679: 这一支也吃掉了那一枚 `auto` 那一个 token ⇒ 同样记账。
                        // 实测 `auto auto x = 1;`（-std=gnu2x）首错是 `duplicate ‘auto’`，
                        // 而那一枚写在推导位上的 auto 就是走这一支。
                        let sp = self.cur.span.clone();
                        // D688：这一臂**不写** `d688_auto_written` ⇒ 座里那一格自然读不到。
                        self.note_storage_class("auto", &sp);
                        self.advance();
                        self.decl_auto_type = true;
                        self.d718_deduced = Some(DeducedAutoKind::Std);
                        return Some(self.finish_type(Type::Int, specifiers_only));
                    }
                },
                // C23 bool 关键字 —— 🔴 `D943`：按档识别，非 C23 那一档里它是**普通标识符**
                // （实测 `bool b;` 在 c89…gnu17 ⇒ gcc `1:1 unknown type name ‘bool’`、`rc=1` 不落产物）。
                // 从前「始终识别」的理由（C++ lowered 输出 / glibc 头文件广泛用 bool）实测不成立：
                // legacy 文本后端已删（`cpp_legacy_backend_removed`），语料里裸写 `bool` 的夹具全按 gnu23/gnu2x 编。
                TokKind::Ident if self.opts.is_c23 && self.cur.text == "bool" => {
                    base = Some(Type::Bool);
                    self.advance();
                },
                // C23 thread_local (仅 C23 模式; C11 拼写为 _Thread_local)
                TokKind::Ident if self.cur.text == "thread_local" && self.opts.is_c23 => {
                    // D679: 这一枚与 `_Thread_local` 同格（实测 `thread_local` 写两遍撞座里那句
                    // thread 专用的 duplicate、两枚拼写互不点名；而 `thread_local register`
                    // 报文里点名的是 `_Thread_local` 而非写下的那一枚）⇒ 原拼写交给座去折。
                    // 🔴 `D937`：与上一臂同座 ⇒ 交同一枚读者，`is_thread_local` 不在这里另写一遍。
                    self.d937_take_scspec_after_type();
                },
                // C23 alignas(N) / alignas(type); _Alignas 为 C11 拼写 (无条件)
                // `D783`：这一臂的实体抽成 `d783_take_alignas` —— typedef 名之后那一圈也读同一座。
                TokKind::Ident if self.d783_alignas_ahead() => {
                    self.d783_take_alignas();
                },
                // _Noreturn: C11 函数限定符, 标记函数不返回
                // codegen 在函数末尾插入 trap 指令 (ud2 / brk)
                // 防止执行流落入后续代码
                TokKind::Ident if self.cur.text == "_Noreturn" => {
                    self.decl_attrs.is_noreturn = true;
                    self.d777_noreturn_spec_written = true;
                    self.advance();
                },
                // _Thread_local / __thread：线程局部存储
                // 🔴 `D937`：这一臂与「类型之后」那一枚共用同一座读者（见
                // [`Parser::d937_take_scspec_after_type`]）⇒ `tls_named_thread` 那一枚拼写位全文件只
                // 有一处写（🟢 `D778` 的书按这条钉）。判据不变：原拼写交给 🟢 `D679` 那座表折。
                TokKind::Ident
                    if self.cur.text == "_Thread_local" || self.cur.text == "__thread" =>
                {
                    self.d937_take_scspec_after_type();
                },
                TokKind::KwAtomic => {
                    self.advance();
                    // _Atomic(type) 形式: 解析内部类型并包装为 Atomic
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        let inner = self.parse_type();
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                        let ty = Type::Atomic(TyBox::new(inner?.into()));
                        self.d942_drain_auto_type_after_eaten(
                            true,
                            is_unsigned || pre_unsigned,
                            pre_signed,
                            is_long,
                            is_short,
                        );
                        return Some(self.finish_type(ty, specifiers_only));
                    }
                    // _Atomic 作为类型限定符：那一枚形（`_Atomic int a`）按实码只做两件事
                    // —— 消费掉 token、把拼写记在唯一的旗 `atomic_spec_written` 上。
                    // **不**设 `is_atomic`、**不**做类型包装、**不**并进 `spec_quals`
                    //（`Type` 里那一格没有归宿；`_Atomic(type)` 那一形才有 `Type::Atomic` 包装）。
                    // 写在 base 类型之后的那一形（`int _Atomic a`）走不到这一臂 —— 说明符循环
                    // 在 base 类型那里就交出去了，那一枚 token 由 `parse_ptr_suffix` 消费，
                    // 旗在那里补写（`D702`）。
                    self.atomic_spec_written = true;
                },
                // unsigned/signed: 在第一个 loop 中跳过并标记,
                // 不设 is_unsigned 以避免提前返回.
                // const/volatile 等可在其后出现 (如 `unsigned const char`).
                TokKind::KwUnsigned => {
                    pre_unsigned = true;
                    self.advance();
                },
                TokKind::KwSigned => {
                    pre_signed = true;
                    self.advance();
                },
                // __extension__: GNU 扩展, 抑制警告, 直接跳过
                TokKind::Ident if self.cur.text == "__extension__" => {
                    self.advance();
                },
                // __attribute__: 在类型限定符之间出现, 跳过
                TokKind::Ident if self.cur.text == "__attribute__" => {
                    let attrs = self.parse_attributes();
                    self.decl_attrs.merge(attrs);
                },
                // __asm__("label"): 在类型限定符之间出现, 跳过
                TokKind::Ident if self.cur.text == "__asm__" || self.cur.text == "__asm" => {
                    self.skip_asm_label();
                },
                // __auto_type: GNU 扩展，类型由 = 后表达式推导
                TokKind::Ident if self.cur.text == "__auto_type" => {
                    // 🔴 `D942`：这一串说明符里**已经吃过类型**（一枚真类型词或只剩尺寸/符号词）时，
                    // `__auto_type` 不是推导位 —— gcc 当场一句硬错、`rc=1` 不落产物（实测九形
                    // `int/char/void/函数/数组/块作用域/unsigned/unsigned long/…` 两档同读）。
                    // 交完句**不**进推导位（`decl_auto_type` 与 `d718_deduced` 都不写）⇒ 🟢 `D718`
                    // 那三臂不再跟着问（实测 `unsigned __auto_type x;` 与 `… u = 1, v = 2;` gcc 只本句一句）。
                    let d942_sp = self.cur.span.clone();
                    if base.is_some()
                        || is_unsigned
                        || pre_unsigned
                        || pre_signed
                        || is_long > 0
                        || is_short
                    {
                        self.d942_ask_auto_type_after_type(
                            base.is_some(),
                            is_unsigned || pre_unsigned,
                            pre_signed,
                            is_long,
                            is_short,
                            &d942_sp,
                        );
                        self.advance();
                    } else {
                        self.advance();
                        self.decl_auto_type = true;
                        self.d718_deduced = Some(DeducedAutoKind::Gnu);
                        return Some(self.finish_type(Type::Int, specifiers_only));
                    }
                },
                // typeof(expr/type): GNU 扩展, 推导类型
                // typeof_unqual: C23 关键字 (仅 C23 模式); dcc 类型系统不保留
                // 限定符, 故与 typeof 等价
                TokKind::Ident
                    if self.cur.text == "typeof"
                        || self.cur.text == "__typeof__"
                        || self.cur.text == "__typeof"
                        || (self.cur.text == "typeof_unqual" && self.opts.is_c23) =>
                {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        // typeof 的操作数是**表达式/类型**上下文，里面可以嵌块级声明
                        // （内核 `max()` 的 `__compiletime_assert` 就是 `extern void f(void);`）。
                        // 那类内层声明会把 `decl_storage`/`decl_attrs`/`spec_quals` 置脏，
                        // 而外层 `typeof(...) name;` 随后读的正是这几个字段 ⇒ 变量被误判成
                        // extern 纯声明（`hoist_block_extern` 把名字提到文件作用域当全局引用，
                        // 遍历器也按“不占帧槽”跳过它，发射期再懒注册就撞 E1133）。
                        // 所以操作数前后必须快照/回写声明状态，与 `parse_declaration` 的
                        // 入口复位同一个口径。
                        let saved_storage = self.decl_storage;
                        let saved_attrs = self.decl_attrs.clone();
                        let saved_spec_quals = self.spec_quals;
                        let saved_decl_quals = self.decl_quals;
                        let saved_addr_space = self.spec_addr_space;
                        let saved_auto_type = self.decl_auto_type;
                        // 两侧分支都各自 `return`（本地 D899/D942 路径），没有需要接住的值：
                        // 上游那套 `let operand = if …` 的取值结构留在这里只会造一枚
                        // 永不写出的变量，还让 `}` 后面缺一个分号。直接当语句用。
                        if self.typeof_operand_is_type_form() {
                            self.allow_named_type = true;
                            let ty = self.parse_type()?;
                            self.allow_named_type = false;
                            self.decl_storage = saved_storage;
                            self.decl_attrs = saved_attrs;
                            self.spec_quals = saved_spec_quals;
                            self.decl_quals = saved_decl_quals;
                            self.spec_addr_space = saved_addr_space;
                            self.decl_auto_type = saved_auto_type;
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                            self.d942_drain_auto_type_after_eaten(
                                true,
                                is_unsigned || pre_unsigned,
                                pre_signed,
                                is_long,
                                is_short,
                            );
                            return Some(self.finish_type(ty, specifiers_only));
                        } else {
                            // 🔴 `D899`：操作数是光一枚名子时，那枚名子名下的顶层限定符跟着类型一起带来
                            // （实测 `T1`/`T2`/`T3`/`T5` 四形两档 gcc 静默，光比「写下的」会过拒真程序）。
                            let mut inherited = crate::ast::QualifierFlags::NONE;
                            if self.cur.kind == TokKind::Ident && self.peek.kind == TokKind::RParen {
                                inherited = self.d899_effective_quals(&self.cur.text.clone());
                            }
                            self.d899_typeof_quals = inherited;
                            // 🔴 `D1018`/`D872`：`typeof` 的操作数也不吃值（与 `sizeof`/
                            // `_Alignof` 同一道屏障）。少了这一格，`typeof(*(&runqueues))`
                            // （`runqueues` 是只有前置声明的 `struct rq`）会假报
                            // `invalid use of undefined type`——内核 `this_cpu_*` 一族全靠它，
                            // 见 docs/design/alloc-arena-interning-plan.md §8.10。
                            let d1018_saved = std::mem::replace(&mut self.d1018_complain, false);
                            let d1018_operand = self.parse_expr();
                            self.d1018_complain = d1018_saved;
                            let e = d1018_operand?;
                            self.decl_storage = saved_storage;
                            self.decl_attrs = saved_attrs;
                            self.spec_quals = saved_spec_quals;
                            self.decl_quals = saved_decl_quals;
                            self.spec_addr_space = saved_addr_space;
                            self.decl_auto_type = saved_auto_type;
                            if self.cur.kind == TokKind::RParen {
                                self.advance();
                            }
                            self.d942_drain_auto_type_after_eaten(
                                true,
                                is_unsigned || pre_unsigned,
                                pre_signed,
                                is_long,
                                is_short,
                            );
                            return Some(self.finish_type(e.ty(), specifiers_only));
                        }
                    }
                },
                // __const__/__volatile__/__restrict__/__restrict: GNU 扩展拼写, 同 const/volatile/restrict
                TokKind::Ident
                    if self.cur.text == "__const__"
                        || self.cur.text == "__const"
                        || self.cur.text == "__volatile__"
                        || self.cur.text == "__volatile"
                        || self.cur.text == "__restrict__"
                        || self.cur.text == "__restrict" =>
                {
                    self.advance();
                },
                // __seg_fs / __seg_gs / __seg_cs / __seg_ds / __seg_es / __seg_ss:
                // x86 段寄存器地址空间限定符 (per-cpu 变量访问需要)。
                // 已由循环顶部的 `try_consume_seg_qualifier` 统一处理（两个分词循环共用
                // 同一个入口），此处不再单独一条 arm。
                // CUDA/HIP 函数限定符: __global__ / __device__ / __host__
                // 仅 -fcuda / -fhip 时解析为限定符 (否则是普通标识符,
                // 由后续语义阶段报 undeclared, 位置精确到标识符)
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "__global__" | "__device__" | "__host__"
                    ) && (self.opts.cuda || self.opts.hip) =>
                {
                    match self.cur.text.as_str() {
                        "__global__" => self.decl_attrs.is_global = true,
                        "__device__" => self.decl_attrs.is_device = true,
                        _ => self.decl_attrs.is_host = true,
                    }
                    self.advance();
                },
                // MSVC 扩展 _ms_restrict: 视为 restrict 同义
                TokKind::Ident if self.cur.text == "_ms_restrict" => {
                    self.advance();
                },
                // MSVC 扩展 __declspec: 解析参数并转化为等价 GCC 属性
                // 形式: __declspec(align(8)) / __declspec(noreturn) / __declspec(thread)
                //       __declspec(dllimport) / __declspec(dllexport)
                TokKind::Ident if self.cur.text == "__declspec" => {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        // 解析 __declspec 的内容, 逐个 ident 应用等价属性
                        while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                            if self.cur.kind == TokKind::Ident {
                                let kw = self.cur.text;
                                self.advance();
                                if kw == "thread" {
                                    // __declspec(thread) ≡ __thread (TLS 变量)
                                    self.decl_storage.is_thread_local = true;
                                } else if kw == "noreturn" || kw == "_Noreturn" {
                                    // __declspec(noreturn) 标记函数不返回:
                                    // 加 cold + noinline 提示, 同时设 is_noreturn
                                    // 让 codegen 在函数末尾插入 trap 指令
                                    // 同时接受 _Noreturn (预处理器展开 stdnoreturn.h 的 noreturn 宏后)
                                    self.decl_attrs.is_cold = true;
                                    self.decl_attrs.is_noinline = true;
                                    self.decl_attrs.is_noreturn = true;
                                } else if kw == "align" {
                                    // __declspec(align(N)): 设置对齐
                                    if self.cur.kind == TokKind::LParen {
                                        self.advance();
                                        if self.cur.kind == TokKind::Number {
                                            if let Ok(n) = self.cur.text.parse::<usize>() {
                                                // 已有 alignment 则取较大者
                                                let cur = self.decl_attrs.alignment.unwrap_or(0);
                                                self.decl_attrs.alignment = Some(cur.max(n));
                                            }
                                            self.advance();
                                        }
                                        if self.cur.kind == TokKind::RParen {
                                            self.advance();
                                        }
                                    }
                                }
                                // dllimport / dllexport / 其他: 接受但无 codegen 差异
                            } else if self.cur.kind == TokKind::Number {
                                self.advance();
                            } else if self.cur.kind == TokKind::LParen {
                                // 跳过一个带参数的子句 (例如 align(N))
                                self.advance();
                                let mut depth = 1i32;
                                while depth > 0 && self.cur.kind != TokKind::Eof {
                                    if self.cur.kind == TokKind::LParen {
                                        depth += 1;
                                    } else if self.cur.kind == TokKind::RParen {
                                        depth -= 1;
                                    }
                                    if depth > 0 {
                                        self.advance();
                                    }
                                }
                                if self.cur.kind == TokKind::RParen {
                                    self.advance();
                                }
                            } else {
                                self.advance();
                            }
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                    }
                },
                // MSVC 扩展 __pragma: 跳过参数
                TokKind::Ident if self.cur.text == "__pragma" => {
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
                },
                // _Pragma("..."): C99 操作符
                TokKind::Ident if self.cur.text == "_Pragma" => {
                    self.advance();
                    if self.cur.kind == TokKind::LParen {
                        self.advance();
                        // 提取字符串字面量; 实际应用在 preproc 阶段已经完成
                        // (preproc 把 _Pragma(...) 整体收集到 pending_pragmas 后批量执行).
                        // 此处仅做语法消费, 不再额外处理.
                        if self.cur.kind == TokKind::StringLit {
                            self.advance();
                        }
                        while self.cur.kind != TokKind::RParen && self.cur.kind != TokKind::Eof {
                            self.advance();
                        }
                        if self.cur.kind == TokKind::RParen {
                            self.advance();
                        }
                    }
                },
                // SysV AMD64 va_list: 结构体名 / 四个字段 / 偏移的唯一真源是
                // `src/cpp/va_list_abi_contract.rs` (D3: 原先这里手抄一份
                // 与 C++ 内置符号表并存的形状)。C ABI 中它是单元素数组 —— 数组类型
                // 使其在函数传参时自动退化为指针, `va_start` 时又是 24 字节对象。
                TokKind::Ident
                    if self.cur.text == crate::cpp::va_list_abi_contract::VA_LIST_TYPE_NAME =>
                {
                    self.advance();
                    let shape = crate::cpp::va_list_abi_contract::canonical();
                    let fields: Vec<Field> = shape
                        .fields
                        .iter()
                        .map(|f| Field {
                            name: f.name.into(),
                            ty: f.ty.to_c(),
                            offset: f.offset,
                            bit_width: None,
                            bit_offset: 0,
                            quals: QualifierFlags::NONE,
                            ptr_quals: vec![],
                            field_align: None,
                            field_packed: false,
                        })
                        .collect();
                    let va_struct = Type::Struct(
                        shape.struct_name.into(),
                        Arc::new(fields),
                        shape.align,
                        false,
                        false,
                    );
                    base = Some(Type::Array(
                        TyBox::new(va_struct.into()),
                        ArraySize::Const(shape.array_len),
                    ));
                },
                // constexpr: C23 编译期常量声明.
                // 变量: 隐含 const, 必须以常量表达式初始化
                // 函数: 等价 inline + always_inline
                TokKind::Ident if self.opts.is_c23 && self.cur.text == "constexpr" => {
                    self.d958_take_constexpr();
                },
                // ISO/IEC TS 18661 / C23 扩展浮点类型 _FloatN / _FloatNx.
                // x86-64 上的格式等价 (glibc <bits/floatn-common.h>):
                //   _Float16 = binary16  → float 退化表示 (sizeof 4, 已知限制)
                //   _Float32 = binary32  → float
                //   _Float32x = binary64 → double
                //   _Float64 = binary64  → double
                //   _Float64x = binary80 → long double (16B)
                //   _Float128 / _Float128x = binary128 → long double (16B)
                // 🔴 `D978`：`__bf16` 是 gcc 在 x86 上的 bfloat16 拼写（实测两档 `rc=0` 落产物），
                // 与 `_Float16` 同一枚退化表示（`sizeof` 那一面是 ⚪ 的旧账，见上面那行注释）。
                // 🔴 `D981`：**本目标不在位**的 `_Float*` 拼写先在下面那一臂拒掉 —— 句子照宿主的模板
                //（`‘X’ is not supported on this target`）、`rc=1` 不落产物（产物由 `has_errors` 闸拦下）。
                // `__float128` 不进这一臂：它在别的目标上**根本不算内置类型名**（后端从不注册那枚名字），
                // 走 `unknown type or typedef` 那条旧路 —— 那是 🟢 `D980` 的判据，两问不并格；
                // `_Decimal*` 也不进这一臂：它的句子另有那一格。名册 `is_type_specifier_ident`
                // 里这些位因此**不许跟着摘**（🟢 `D979` 的同一枚道理）。
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "_Float16" | "_Float64x" | "_Float128" | "_Float128x"
                    ) && !Self::d980_spelling_in_scope(self.cur.text.as_str(), self.opts.arch) =>
                {
                    self.d981_refuse_floatn();
                    base = Some(if self.cur.text == "_Float16" {
                        Type::Float
                    } else {
                        Type::LongDouble
                    });
                    self.advance();
                },
                TokKind::Ident
                    if matches!(self.cur.text.as_str(), "_Float16" | "_Float32" | "__bf16") => {
                    base = Some(Type::Float);
                    self.advance();
                },
                TokKind::Ident if self.cur.text == "_Float32x" => {
                    base = Some(Type::Double);
                    self.advance();
                },
                TokKind::Ident if self.cur.text == "_Float64" => {
                    base = Some(Type::Double);
                    self.advance();
                },
                TokKind::Ident
                    // 🔴 `D978`：`__float128` = binary128，与 `_Float128` 同一枚格式等价
                    //（glibc `bits/floatn.h` 的 typedef 就用这枚拼写 ⇒ 不认就是过拒真程序）。
                    // 🔴 `D979`：`_Float128x` 从前和这三位同生同死，宿主却把它们分成两组 ——
                    // 本轮实量三枚宿主（本机 x86-64 = gcc 15.3.0；aarch64/riscv64 = Ubuntu 15.2.0 交叉宿主 ⇒ 版本非真值；判据的 15.3.0 源码位点见台账 🟢 D980 行的改钉），两档同读：
                    // `_Float64x` / `_Float128` / `__float128` 都 `rc=0` 落产物，唯 `_Float128x`
                    // 三目标两档都只交一句 `is not supported on this target` ⇒ 拆出去单问。
                    // 🔴 `D980`：剩下的四位里 `__float128` 又随目标消失（实测只在 x86-64 在位，
                    // aarch64/riscv64 宿主对它交 `unknown type name`、`rc=1` 不落产物）⇒ 先问支持表；
                    // 不落在本目标时这一臂整体不进 ⇒ 走名册之外那条 `unknown type or typedef` 的旧路。
                    if matches!(
                        self.cur.text.as_str(),
                        "_Float64x" | "_Float128" | "__float128"
                    ) && Self::d980_spelling_in_scope(self.cur.text.as_str(), self.opts.arch) =>
                {
                    // `_Float128` / `__float128` 是**同一枚 binary128 类型**
                    // （gcc `_Float128` 就是 `__float128` 的别名），dcc 有完整的
                    // `Type::Float128` 软浮点通道；早先这三枚拼写统一折叠成
                    // `Type::LongDouble`，于是 `4.5f128` 字面量（Float128）赋给
                    // `_Float128`（LongDouble）走了不存在的跨通道转换 ——
                    // C23 扩展浮点夹具与 isinf 全宽度夹具都读到垃圾。只有
                    // `_Float64x` 在 x86-64 上真的是 80-bit（TF==XF），留 LongDouble。
                    base = Some(if self.cur.text == "_Float64x" {
                        Type::LongDouble
                    } else {
                        Type::Float128
                    });
                    self.advance();
                },
                // 🔴 `D981` 改钉留痕：🟢 `D979` 那一枚 `_Float128x` 专属臂已并到上面那臂
                //（同一枚句子模板、同一道 `has_errors` 闸），因为按目标不在位的 `_Float*` 如今是一族：
                // `_Float16`/`_Float64x`/`_Float128` 在 arm 整行不在位。🟢 `D979` 的读数与判据不变
                //（`_Float128x` 在支持表里恒为「不在位」），变的只有座位 ⇒ 其形状本按新座位重钉。
                // _BitInt(N): C23 定宽整数类型
                // 用 base 类型 + 标志位, 让 resolve_base 统一处理 signed/unsigned
                TokKind::Ident if self.cur.text == "_BitInt" => {
                    self.advance();
                    let width = self.parse_bitint_width();
                    // 保留语义精度；符号性与后面第一个 loop 的 signed/unsigned 合并。
                    bitint_width = Some(width.max(1));
                    base = None;
                    is_short = false;
                    is_long = 0;
                },
                // 🟢 `D951`：这一位从前有一圈「`__` 前缀 + 后面像声明符 ⇒ 直接丢掉」的内核属性宏
                // eater —— gcc 没有那张表，未定义的 `__X` 是一枚普通标识符，必须落到名字查找
                // 那一问（🟢 `D849` 的 `unknown type or typedef` / 🟢 `D721` 的 implicit-int 按档分）。
                _ => break,
            }
        }
        // 如果已从 _BitInt(typeof 等确定了 base 类型,立即解析避免后续 ident 误判
        // 注意: 必须放在 struct/union/enum/ident 检查之前
        // _Complex 不在此触发早退: 它可与 _Atomic/限定符任意顺序组合,
        // 且必须配 float/double/long double 基类型, 留到第二个 loop 统一处理.
        // pre_unsigned: 第一个 loop 中看到了 unsigned, 若后面不是类型关键字
        // (如 `unsigned x`), 则 unsigned 是完整类型, 立即返回.
        // 若后面是类型关键字 (如 `unsigned const char`), 不返回, 让第二个 loop 处理.
        if pre_unsigned && !self.is_peek_type_start_after_unsigned() {
            is_unsigned = true;
        }
        // pre_signed: 第一个 loop 中看到了 signed, 若后面不是类型关键字
        // (如 `signed x`), 则 signed 等价于 int, 立即返回.
        //
        // `base.is_none()`: 第一个 loop 已经从类型关键字本身确定过基类型时
        // （`signed _BitInt(1)` 的 `_BitInt` 臂把 base 设成 `Char`），signed 并不是
        // “单独出现”，不能把基类型改写成 int。漏了这个判据的实测现场是
        // `torture/bitint-96.c`：形参 `signed _BitInt(1) b[21]` 的元素类型变成
        // 4 字节 int（步长 4、`movsxd` 4 字节装载），而 `_BitInt(1)` / `const
        // _BitInt(1)` 是 1 字节 `Char`，同一个数组的三种拼写走出两种布局，bar()
        // 结果全错。C23 里 `signed _BitInt(N)` 与 `_BitInt(N)` 是同一个类型。
        if pre_signed
            && bitint_width.is_none()
            && base.is_none()
            && !self.is_peek_type_start_after_unsigned()
        {
            base = Some(Type::Int); // signed alone = signed int
        }
        if let Some(bits) = bitint_width {
            let ty = Type::BitInt {
                bits,
                unsigned: is_unsigned || pre_unsigned,
            };
            return Some(self.finish_type(ty, specifiers_only));
        }
        if base.is_some() || is_unsigned || is_long > 0 || is_short {
            let ty = self.resolve_base(base, is_unsigned, is_long, is_short);
            let ty = Self::d904_keep_signed_spelling(ty, pre_signed);
            return Some(self.finish_type(ty, specifiers_only));
        }
        // 隐式 int + 指针声明: `*var;` 等价于 `int *var;`
        // gnu89/gnu11 模式下允许，当前 token 是 * 且尚未解析到基类型
        if base.is_none()
            && self.cur.kind == TokKind::Star
            && specifiers_only
            && (self.opts.allow_implicit_int || self.opts.permissive)
        {
            // `D721`：这一形 gcc 落的是 `*` 之后那一枚声明符名（实测 `* p;` ⇒ `1:3`、点名、error 档）。
            if self.peek.kind == TokKind::Ident {
                let (nm, sp) = (self.peek.text, self.peek.span.clone());
                self.d721_emit_implicit_int(Some(&nm), &sp);
            } else {
                // `*` 之后不是 Ident（`** p;`、`* const p;` 那一族）⇒ 名字还没出现 ⇒ 交同一句的不点名那一档。
                // 本站只量过 `* p;` 一形的点名落点 ⇒ 这一臂是保守面（台账记格）。
                let sp = self.cur.span.clone();
                self.d721_emit_implicit_int(None, &sp);
            }
            return Some(self.finish_type(Type::Int, specifiers_only));
        }
        // struct/union/enum
        if self.cur.kind == TokKind::KwStruct || self.cur.kind == TokKind::KwUnion {
            let is_u = self.cur.kind == TokKind::KwUnion;
            // struct 关键字所在行, 用于查询 #pragma pack
            let struct_line = self.cur.span.line;
            self.advance();
            // struct __attribute__((packed/aligned/may_alias)) name
            let mut pack = false;
            let mut align_n: Option<usize> = None;
            let mut may_alias = self.decl_attrs.may_alias;
            let mut sso_order: Option<String> = None;
            // 🔴 `D1034`：属性在这一枚 union 的**类型**上留痕（三个贴位都算：关键字后、体后、`}` 后）
            let mut transparent_union = false;
            while self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                let pre_attrs = self.parse_attributes();
                if pre_attrs.is_packed {
                    pack = true;
                }
                if pre_attrs.alignment.is_some() {
                    align_n = pre_attrs.alignment;
                }
                if pre_attrs.may_alias {
                    may_alias = true;
                }
                if pre_attrs.scalar_storage_order.is_some() {
                    sso_order = pre_attrs.scalar_storage_order.clone();
                }
                if pre_attrs.transparent_union {
                    transparent_union = true;
                }
                self.decl_attrs.merge(pre_attrs);
            }
            let mut nm_sp: Option<Span> = None;
            let nm = if self.cur.kind == TokKind::Ident && !self.d806_c23_reserved_name() {
                let n = self.cur.text;
                nm_sp = Some(self.cur.span.clone());
                self.advance();
                n
            } else {
                String::new().into()
            };
            // If the "name" is __attribute__, it's a post-body type attribute,
            // not a variable name.  Parse it to extract packed/aligned, then
            // continue looking for the struct body '{'.
            // e.g.: struct page { ... } __attribute__((__aligned__(N)));
            // Here the attribute is actually after '}', but since there is no
            // explicit struct name token, the parser encounters __attribute__
            // in the name position.
            let nm = if nm == "__attribute__" {
                // Parse post-body __attribute__((...)) blocks
                let post_attrs = self.parse_attributes();
                if post_attrs.is_packed {
                    pack = true;
                }
                if post_attrs.alignment.is_some() {
                    align_n = post_attrs.alignment;
                }
                if post_attrs.may_alias {
                    may_alias = true;
                }
                if post_attrs.scalar_storage_order.is_some() {
                    sso_order = post_attrs.scalar_storage_order.clone();
                }
                if post_attrs.transparent_union {
                    transparent_union = true;
                }
                self.decl_attrs.merge(post_attrs);
                // After attributes, check for actual struct name
                if self.cur.kind == TokKind::Ident && self.cur.text != "__attribute__" {
                    let n = self.cur.text;
                    nm_sp = Some(self.cur.span.clone());
                    self.advance();
                    n
                } else {
                    String::new().into()
                }
            } else {
                nm
            };
            // 🔴 `D929`：种类换了那一问的一位读者 —— 定义/前向/使用位都从这一格过。
            if let Some(nsp) = nm_sp.clone() {
                self.d929_ask_wrong_kind(if is_u { 'u' } else { 's' }, &nm, &nsp);
            }
            if self.cur.kind == TokKind::LBrace {
                self.advance();
                // 🔴 `D899`：定义体里的成员说明符串与外层共用同一组「当前说明符」槽，成员那一圈
                // 会把外层写下的顶层限定符清成 0（实测 `Q7` `const struct S { int a; } v;`
                // 第一枚 `const` 因此没进 `var_quals` ⇒ 第二枚声明假收落产物）。进定义体前
                // 快照、出来即复原 ⇒ 外层这一枚声明符照自己写下的 qual 入账。
                let d899_outer = (self.spec_quals, self.decl_quals, self.atomic_spec_written);
                // `D787`：外层声明的 `_Alignas(N)` 是**对象级**对齐。字段那一圈用
                // `decl_attrs.alignment.take()` 把它当字段级 aligned 吃进 `max_field`
                // ⇒ 记录类型的 align/size 被撑大（实测 `_Alignas(16) struct S{int a;} s;`
                // gcc `sizeof(struct S)=4`、修前 16）。进定义体前 take 走，出体后原样
                // 还回去给对象用；字段自己写的 `_Alignas` 仍由那一圈的 take 消耗。
                let d787_outer_alignment = self.decl_attrs.alignment.take();
                let fields = self.parse_fields(is_u);
                self.spec_quals = d899_outer.0;
                self.decl_quals = d899_outer.1;
                self.atomic_spec_written = d899_outer.2;
                self.decl_attrs.alignment = d787_outer_alignment;
                if !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                let mut fields = fields;
                // C99 6.7.2.1「柔性数组必须是末位成员」那一问的读者在 `parse_fields`（D693），
                // 交的是 gcc 那句 `flexible array member not at end of struct`。
                // 实测（`.work_tmp/st_d693/b/c1.sh`）gcc 对「FAM 在 struct 中间」是**响亮拒**（rc=1），
                // 当年这段按「GCC 扩展允许 ⇒ 静默接受」的前提留了一圈空转，前提不成立 ⇒ 撤掉。
                // 「仅含 FAM」「union 里的 FAM」两类 gcc 确实收，那一半由那座的分界挡（末位不问、union 不问）。
                // union 中零长数组：GCC 扩展，静默接受
                // 检查 struct 后的 __attribute__((packed/aligned(N)/may_alias/...))
                if self.cur.kind == TokKind::Ident && self.cur.text == "__attribute__" {
                    let post_attrs = self.parse_attributes();
                    if post_attrs.is_packed {
                        pack = true;
                    }
                    if post_attrs.alignment.is_some() {
                        align_n = post_attrs.alignment;
                    }
                    if post_attrs.may_alias {
                        may_alias = true;
                    }
                    if post_attrs.scalar_storage_order.is_some() {
                        sso_order = post_attrs.scalar_storage_order.clone();
                    }
                    if post_attrs.transparent_union {
                        transparent_union = true;
                    }
                    // 非类型属性存入 decl_attrs 供后续声明使用
                    self.decl_attrs.merge(post_attrs);
                }
                if pack {
                    Type::layout_struct_packed(&mut fields, is_u);
                    // Packed union: 添加零宽度哨兵字段, 使 aggregate_align_from_offsets
                    // 能检测到该 union 是 packed 的 (对齐为 1 而非自然对齐).
                    // 哨兵 bit_width=Some(0) 不影响 size() 计算 (union size = max field size).
                    if is_u {
                        fields.push(Field {
                            name: "\0__packed__".into(),
                            ty: Type::UChar,
                            offset: 0,
                            bit_width: Some(0),
                            bit_offset: 0,
                            quals: QualifierFlags::NONE,
                            ptr_quals: vec![],
                            field_align: None,
                            field_packed: false,
                        });
                    }
                } else {
                    // 优先级: __attribute__((packed)) > 当前 #pragma pack(n) > 自然对齐
                    let max_align = self.pack_at_line(struct_line);
                    if std::env::var_os("DCC_DEBUG_PACK").is_some() {
                        eprintln!("[pack] struct {} line {} -> {:?}", nm, struct_line, max_align);
                    }
                    Type::layout_struct_with_pack(&mut fields, is_u, max_align);
                }
                // __attribute__((aligned(n))) only raises the struct's
                // overall alignment requirement; it does NOT realign each
                // field. The size() method already rounds up the final size
                // to the struct alignment.
                // 计算并存储结构体对齐值
                let struct_align = if pack {
                    1
                } else {
                    let pragma_pack = self.pack_at_line(struct_line);
                    // 考虑字段级 aligned 属性: max(field_align 或 natural alignment)
                    let max_field = fields
                        .iter()
                        .map(|f| match f.field_align {
                            Some(a) => a,
                            None => f.ty.align(),
                        })
                        .max()
                        .unwrap_or(1)
                        .max(1);
                    match pragma_pack {
                        Some(n) if n < max_field => n,
                        _ => max_field,
                    }
                };
                // __attribute__((aligned(n))) 可提升对齐
                let struct_align = if let Some(a) = align_n {
                    struct_align.max(a)
                } else {
                    struct_align
                };
                // 完成定义时合并前向声明上已经保存的 may_alias。
                let may_alias = may_alias
                    || (!nm.is_empty()
                        && self
                            .struct_defs
                            .get(nm.as_str())
                            .is_some_and(|defined| defined.4));
                // 记录 may_alias 类型属性供后续使用
                if may_alias {
                    self.decl_attrs.may_alias = true;
                }
                // struct_level scalar_storage_order: 决定是否反转所有标量的字节序
                let host_be = cfg!(target_endian = "big");
                let reverse_sso = match sso_order.as_deref() {
                    Some("big-endian") => !host_be,
                    Some("little-endian") => host_be,
                    _ => false,
                };
                // SSO 大端: 位域在存储单元内**从最高位向下**分配, 而
                // `layout_struct*` 按小端（自低位向高位）算出 bit_offset。
                // 二者差一次容器内的镜像:
                //     bit_offset_be = unit_bits - bit_offset_le - width
                // 运行期读写容器时再按大端解释（bswap）, 与 GCC 一致。
                // 实测对齐 (gcc 14, sso4.c): `unsigned a:3; unsigned b:5;
                // unsigned c:24;` 的 a 在 byte0 bit5..7、b 在 byte0 bit0..4、
                // c 在 byte1..3 大端。
                if reverse_sso {
                    // 同一存储单元的字段共享容器宽度（混装时取最大声明类型:
                    // `uint64_t x:47; unsigned y:15` 的 y 在 8 字节单元内）。
                    let mut unit_bits_of = std::collections::HashMap::new();
                    for f in fields.iter() {
                        if f.bit_width.is_some() {
                            let b = (f.ty.size() * 8) as u32;
                            let e = unit_bits_of.entry(f.offset).or_insert(b);
                            *e = (*e).max(b);
                        }
                    }
                    for f in fields.iter_mut() {
                        if let Some(bw) = f.bit_width {
                            if bw > 0 {
                                let unit_bits = *unit_bits_of
                                    .get(&f.offset)
                                    .unwrap_or(&((f.ty.size() * 8) as u32));
                                f.bit_offset = unit_bits - f.bit_offset - bw;
                            }
                        }
                    }
                }
                let fields_rc = Arc::new(fields);
                // 🔴 `D1034` 写手：属性在这一枚 union 的字段表上留痕（键随类型克隆不换）。
                // 必须在 SSO 调整**之后**只建一枚 `Arc`：合并时这里出现过第二枚
                // `Arc::new(fields)`，名册记的是前一枚 ⇒ `union U` 自己的实例在调用
                // 检查里认不出来（T19）。
                if is_u && transparent_union {
                    self.d1034_transparent_unions
                        .insert(Arc::as_ptr(&fields_rc) as usize);
                }
                self.d902_note_tag_def(is_u, &nm, &fields_rc, nm_sp);
                // 匿名 struct/union 不进 struct_defs：它没有可供引用的 tag 名，
                // 以空串为键登记只会污染 `typedef struct {} X;` 这类空类型的回查。
                if !nm.is_empty() {
                    self.struct_defs.insert(
                        nm.to_string(),
                        (Arc::clone(&fields_rc), is_u, struct_align, reverse_sso, may_alias),
                    );
                }
                let nm_sym = crate::symbol::Sym::intern(&nm);
                let ty = if is_u {
                    Type::Union(nm_sym, fields_rc, struct_align, reverse_sso, may_alias)
                } else {
                    Type::Struct(nm_sym, fields_rc, struct_align, reverse_sso, may_alias)
                };
                return Some(self.finish_type(ty, specifiers_only));
            } else if !nm.is_empty() {
                if let Some((f, _, a, reverse_sso, defined_may_alias)) =
                    self.struct_defs.get(nm.as_str())
                {
                    let f = Arc::clone(f);
                    let a = *a;
                    let reverse_sso = *reverse_sso;
                    let defined_may_alias = *defined_may_alias;
                    let may_alias = may_alias || defined_may_alias;
                    if may_alias != defined_may_alias {
                        self.struct_defs.insert(
                            nm.to_string(),
                            (Arc::clone(&f), is_u, a, reverse_sso, may_alias),
                        );
                    }
                    let nm_sym = Sym::intern(&nm);
                    let ty = if is_u {
                        Type::Union(nm_sym, f, a, reverse_sso, may_alias)
                    } else {
                        Type::Struct(nm_sym, f, a, reverse_sso, may_alias)
                    };
                    return Some(self.finish_type(ty, specifiers_only));
                }
                // 不完整类型: 登记占位，待后续定义补全字段
                let empty = Arc::new(vec![]);
                self.struct_defs
                    .insert(nm.to_string(), (Arc::clone(&empty), is_u, 0, false, may_alias));
                let nm_sym = Sym::intern(&nm);
                let ty = if is_u {
                    Type::Union(nm_sym, empty, 0, false, may_alias)
                } else {
                    Type::Struct(nm_sym, empty, 0, false, may_alias)
                };
                return Some(self.finish_type(ty, specifiers_only));
            }
            self.err_here(
                "E0003",
                "expected struct name or '{'",
                Some("struct/union definition needs a name or body: struct Name { ... }"),
            );
            return None;
        }
        if self.cur.kind == TokKind::KwEnum {
            self.advance();
            // 检测 enum 名前的属性: `enum __attribute__((packed)) E`
            let pre_enum_attrs = self.parse_attributes();
            let mut enum_packed = pre_enum_attrs.is_packed;
            // 非类型属性 (section, used 等) 存入 decl_attrs 供后续声明使用
            self.decl_attrs.merge(pre_enum_attrs);
            let mut nm_sp: Option<Span> = None;
            let nm = if self.cur.kind == TokKind::Ident && !self.d806_c23_reserved_name() {
                let n = self.cur.text;
                nm_sp = Some(self.cur.span.clone());
                self.advance();
                n
            } else {
                String::new().into()
            };
            // 🔴 `D929`：与 struct/union 同一位读者、同一句抄本。
            if let Some(nsp) = nm_sp.clone() {
                self.d929_ask_wrong_kind('e', &nm, &nsp);
            }
            // C23 底层类型: enum E : unsigned char { ... }
            // 仅允许整数类型说明符; packed 属性后续编码为 Some(SChar)
            let mut under_ty: Option<TyBox> = None;
            if self.cur.kind == TokKind::Colon {
                self.advance();
                let mut uns = false;
                let mut d904_signed = false;
                let mut lng = 0u8;
                let mut shrt = false;
                let mut b: Option<Type> = None;
                let mut bitint_w: Option<u32> = None;
                loop {
                    match self.cur.kind {
                        TokKind::KwSigned => {
                            d904_signed = true;
                            self.advance();
                        },
                        TokKind::KwUnsigned => {
                            uns = true;
                            self.advance();
                        },
                        TokKind::KwInt => {
                            b = Some(Type::Int);
                            self.advance();
                        },
                        TokKind::KwChar => {
                            b = Some(Type::Char);
                            self.advance();
                        },
                        TokKind::KwShort => {
                            shrt = true;
                            self.advance();
                        },
                        TokKind::KwLong => {
                            lng += 1;
                            self.advance();
                        },
                        TokKind::KwBool => {
                            b = Some(Type::Bool);
                            self.advance();
                        },
                        // 🔴 `D943`：与上面那一臂同一枚按档判据，这里不许再留第二份「始终识别」。
                        TokKind::Ident if self.opts.is_c23 && self.cur.text == "bool" => {
                            b = Some(Type::Bool);
                            self.advance();
                        },
                        TokKind::Ident if self.cur.text == "_BitInt" => {
                            self.advance();
                            bitint_w = Some(self.parse_bitint_width().max(1));
                            b = None;
                            shrt = false;
                            lng = 0;
                        },
                        _ => break,
                    }
                }
                if let Some(bits) = bitint_w {
                    under_ty = Some(TyBox::new(
                        Type::BitInt {
                            bits,
                            unsigned: uns,
                        }
                        .into(),
                    ));
                } else if b.is_some() || uns || lng > 0 || shrt {
                    under_ty = Some(TyBox::new(
                        Self::d904_keep_signed_spelling(
                            self.resolve_base(b, uns, lng, shrt),
                            d904_signed,
                        )
                        .into(),
                    ));
                }
            }
            if self.cur.kind == TokKind::LBrace {
                self.advance();
                // D690 读者：定义体**这一刻**问一次。`}` 是 gcc 的指针落点 ⇒ 位置在
                // `expect` 吃掉它之前拿。问在两处之一都不对：问在 `vs` 折完之后会把
                // `enum E { , };` 那一形（另一问）答成这一句；问在类型完成之后就拿不到
                // 那一枚 `}` 的位置。
                let d690_empty = self.enum_body_is_empty();
                let d690_sp = self.cur.span.clone();
                let vs = self.parse_enum_body();
                // D698: 体停在 EOF 上时，文法那一问已经交了 `… at end of input` 那一句，
                // gcc 不再补「缺 `}`」那一句（实测 `b/c2.sh` 的 R5 与 `enum E { A`）⇒ 这一格不重复问。
                if self.cur.kind != TokKind::Eof && !self.expect(TokKind::RBrace, "'}'") {
                    return None;
                }
                // 🔴 `D921` 座位一·开体：C17 及以前那句 `redeclaration of ‘enum E’` 要**先于**空体
                // 那一枚 `empty enum is invalid` 交（实测 `K1`/`K3` 的先后），所以这一半坐在 E0038
                // 之前；C23 那一句反过来坐在本体的枚常量句之后（`K1` 的 `gnu23` 读数）⇒ 收体那一半。
                // 体号在这里取一格：枚常量名册靠它分「同一体内」与「已完成的 enum」（`Z1` 与 `V1` 读法相反）。
                self.d921_body_seq += 1;
                let d921_seq = self.d921_body_seq;
                let mut d921_prev_tag = None;
                let mut d921_tag_sp: Option<Span> = None;
                if let Some(tsp) = nm_sp.clone() {
                    d921_tag_sp = Some(tsp.clone());
                    d921_prev_tag = self.d921_enum_tag_open(&nm, &tsp);
                }
                if d690_empty {
                    self.diags
                        .push(Diagnostic::err("E0038", Self::empty_enum_msg(), d690_sp));
                }
                let vals: Vec<(String, i64)> = vs
                    .iter()
                    .map(|(id, v)| (id.name.to_string(), v.unwrap_or(0)))
                    .collect();
                let vals_rc = Arc::new(vals);
                // 检查 enum 体后的 __attribute__((packed/used/section/...))
                let post_enum_attrs = self.parse_attributes();
                enum_packed |= post_enum_attrs.is_packed;
                // 非类型属性存入 decl_attrs 供后续变量声明使用
                self.decl_attrs.merge(post_enum_attrs);
                // packed 属性优先: 编码为 1 字节有符号 (与旧行为一致)
                let under = if enum_packed {
                    Some(TyBox::new(Type::SChar.into()))
                } else {
                    under_ty.clone()
                };
                self.enum_defs
                    .insert(nm.to_string(), (Arc::clone(&vals_rc), under.clone()));
                let mut d921_sig: Vec<(String, i64)> = Vec::new();
                let mut d921_last_sp: Option<Span> = None;
                let mut d921_asked = HashSet::new();
                // C23: 枚举常量类型 = 枚举底层类型 (packed 为 GNU 扩展, 保持 int)
                let mut nv = 0i64;
                for (id, v) in &vs {
                    let val = v.unwrap_or(nv);
                    let cty = if enum_packed {
                        Type::Int
                    } else {
                        under_ty
                            .as_deref()
                            .map(|q| q.base.clone())
                            .unwrap_or(Type::Int)
                    };
                    self.enum_consts.insert(id.name.to_string(), (val, cty));
                    // 🔴 `D921` 座位二的读者（同 ⚪ `D910`：这一座也接管体内重名那一格）。
                    self.d921_ask_enumerator(
                        d921_seq,
                        &nm,
                        &id.name,
                        &id.span,
                        val,
                        &mut d921_asked,
                    );
                    d921_sig.push((id.name.to_string(), val));
                    d921_last_sp = Some(id.span.clone());
                    // 🔴 `D895` 那一格的账：枚常量是**定义**（实测 `E9`/`G5` 伴句交
                    // `previous definition of ‘A’ with type ‘enum E’`），拼法交 🟢 `D861` 那座（不另立）。
                    {
                        let d895_ty = Type::Enum(
                            crate::symbol::Sym::intern(&nm),
                            std::sync::Arc::new(Vec::new()),
                            None,
                        );
                        let d895_spell = self.d861_base_spelling(&d895_ty);
                        self.d895_ask_cross_kind(
                            &id.name,
                            D895Kind::EnumConst,
                            d895_spell,
                            true,
                            &id.span,
                            d895_ty,
                            false,
                            self.decl_storage.is_static,
                            self.decl_storage.is_extern,
                        );
                    }
                    // 最后一个成员取 i64::MAX 时 +1 溢出; 该游标此后不再使用,
                    // 隐式成员越界已由 parse_enum_body 诊断。
                    nv = val.saturating_add(1);
                }
                // 🔴 `D921` 座位一·收体：C23 的 `conflicting redefinition of enum ‘enum E’` 在
                // 本体的枚常量那句**之后**交（`Q3`/`Q4`/`Y1` 实测先后），落点是本体内最后一枚名子。
                if let Some(tsp) = d921_tag_sp.clone() {
                    self.d921_enum_tag_close(
                        &nm,
                        &tsp,
                        d921_prev_tag,
                        (under_ty.is_some() || enum_packed, d921_sig),
                        d921_last_sp,
                    );
                }
                return Some(
                    self.finish_type(Type::Enum(Sym::intern(&nm), vals_rc, under), specifiers_only),
                );
            } else if !nm.is_empty() {
                if let Some((v, under)) = self.enum_defs.get(nm.as_str()) {
                    return Some(self.finish_type(
                        Type::Enum(Sym::intern(&nm), Arc::clone(v), under.clone()),
                        specifiers_only,
                    ));
                }
                // 前向声明带底层类型: 登记占位 (C23: enum E : unsigned char;)
                if let Some(u) = under_ty {
                    self.enum_defs
                        .insert(nm.to_string(), (Arc::new(vec![]), Some(u.clone())));
                    return Some(self.finish_type(
                        Type::Enum(Sym::intern(&nm), Arc::new(vec![]), Some(u)),
                        specifiers_only,
                    ));
                }
                return Some(self.finish_type(
                    Type::Enum(Sym::intern(&nm), Arc::new(vec![]), None),
                    specifiers_only,
                ));
            }
        }
        // typedef 引用
        if self.cur.kind == TokKind::Ident {
            if let Some(ty) = self.typedefs.get(self.cur.text.as_str()).cloned() {
                let d1012_td_name = self.cur.text;
                // 🔴 `D984` 读者（说明符那一臂）：别名自己那一层的顶层 qual 折进 `spec_quals` ⇒
                // 对象账（🟢 `D899`）、返回账（🟡 `D919` 的按档折）、声明合并的比较（🟢 `D896`）与
                // 只读那一问（🟢 `D987`）读的都是同一层。实测 `Z1`/`Z9`/`Z11`/`Z12` 反方向是假收、
                // `Z4`/`Z15` 反方向是过拒 ⇒ 两个方向都靠这一折。
                let d984_q = self.d984_typedef_quals.get(self.cur.text.as_str()).copied();
                // `D790`：别名声明时写下的 aligned(N) 要在 advance 之前按名字取。
                let d790_align = self.typedef_alignments.get(self.cur.text.as_str()).copied();
                // 🔴 `D869` 写者（说明符那一臂）：这一枚 typedef 自己是不是**写下的 `[]`**
                //（名册是 🟢 `D861` 那一本：`typedef int T[]` 在册、`typedef int Z[0]` 不在）⇒
                // `T t[3];` 宿主问、`Z z[3];` 宿主不问（实测），而折叠处只剩同形的 `Const(0)`。
                self.d869_spec_written_unsized =
                    self.d861_written_unsized.contains(self.cur.text.as_str());
                self.advance();
                if let Some(q) = d984_q {
                    self.spec_quals |= q;
                }
                // `D790`：把别名自己的对齐喂进声明载体，让 `VarDecl.alignment` 与
                // `d785` 的 `unwrap_or` 原样给出它（属性能降低，不许取 `max`）。
                // 对象上另写的属性还没解析到，此后 `parse_attributes` 的 merge
                // 会自然覆盖这一枚。
                if let Some(a) = d790_align {
                    if self.decl_attrs.alignment.is_none() {
                        self.decl_attrs.alignment = Some(a);
                    }
                }
                let ty = self.resolve_type_latest(&ty);
                // `d896_params_unspecified` 会是上一枚 parse_params 的残值（`pr100241-1.c`
                if matches!(Self::d1012_proto_of(&ty), Type::Func(..)) {
                    self.d896_params_unspecified =
                        self.unspec_func_typedefs.contains(d1012_td_name.as_str());
                }
                // typedef 名后的 __attribute__: 如 asmlinkage = __attribute__((aligned(4)))
                // 解析并存入 decl_attrs 供后续声明使用
                let td_attrs = self.parse_attributes();
                self.decl_attrs.merge(td_attrs);
                // `D783`：typedef 名之后仍可继续吃 `_Alignas(...)` —— gcc 的说明符序列允许交错。
                // 实测 `typedef int T; T _Alignas(4) v;` 在 gnu11/gnu17/gnu2x/gnu23 四档都 `rc=0` 落产物；
                // 旧形在这里直接 return ⇒ `_Alignas` 掉进声明符解析 ⇒ 三句语法连锁 = 过拒真程序。
                while self.d783_alignas_ahead() {
                    self.d783_take_alignas();
                }
                // 存储类/限定符可出现在 typedef 名**之后**（GNU old-style-declaration
                // 扩展，C11 6.7.1 也允许 declaration-specifiers 任意顺序）。
                // 内核 `libeth/xdp.h` 的 LIBETH_XDP_DEFINE_START 用
                // `__diag_ignore(GCC, 8, "-Wold-style-declaration")` 显式豁免，
                // 宏展开就是 `u32 static f(...)`；不在 typedef 分支消费它们，
                // 声明符解析会在 `static` 上报 E0004（idpf/xsk.c）。
                // 基本类型走第二个 loop 的 KwStatic/KwExtern/... 分支，
                // 而 typedef 名在此提前 return，故需补一遍同样的消费。
                loop {
                    match self.cur.kind {
                        TokKind::KwStatic => {
                            self.decl_storage.is_static = true;
                            self.advance();
                        },
                        TokKind::KwExtern => {
                            self.decl_storage.is_extern = true;
                            self.advance();
                        },
                        TokKind::KwRegister => {
                            self.decl_storage.is_register = true;
                            self.advance();
                        },
                        TokKind::KwInline => {
                            self.decl_attrs.is_inline = true;
                            self.advance();
                        },
                        TokKind::KwConst => {
                            self.spec_quals |= QualifierFlags::CONST;
                            self.advance();
                        },
                        TokKind::KwVolatile => {
                            self.spec_quals |= QualifierFlags::VOLATILE;
                            self.advance();
                        },
                        TokKind::KwRestrict => {
                            self.spec_quals |= QualifierFlags::RESTRICT;
                            self.advance();
                        },
                        _ => break,
                    }
                }
                return Some(self.finish_type(ty, specifiers_only));
            }
            if self.allow_named_type {
                let name = self.cur.text;
                self.advance();
                return Some(self.finish_type(Type::Named(Sym::intern(&name)), specifiers_only));
            }
            if base.is_none()
                && (self.d966_qualifier_only()
                    || (specifiers_only
                        && self.peek_decl_context()
                        && (self.has_storage_without_base(&base)
                            || self.opts.permissive
                            || self.opts.allow_implicit_int
                            // 🔴 `D968` 的第二座：严格档 `-std=c89` 的 `x;`（零说明符）从前被
                            // `allow_implicit_int`（只在 GNU 档为真）挡在臂外 ⇒ 落 `unknown type or typedef`，
                            // 宿主 `rc=0` 落产物 ⇒ 同一枚档界、同一臂，按 `c89_mode` 补进来。
                            || self.opts.c89_mode)))
            {
                let (d721_nm, d721_sp) = (self.cur.text, self.cur.span.clone());
                self.d721_emit_implicit_int(Some(&d721_nm), &d721_sp);
                base = Some(Type::Int);
            } else {
                let name = self.cur.text;
                // 🔴 `D846`：`-fpermissive` **不许**降这一枚。实测 gcc 15.3.0 加 `-fpermissive` 之后
                // `int f(int a, b) {…}`、`undef_t x;`、`typedef int T; int f(T a, b) {…}` 三形仍
                // `error: unknown type name …`、`rc=1` 不落产物（`.work_tmp/st_d846/ruler.py` K1/K2/K10）；
                // 那根旗只降 **permerror** 那一族（🟢 `D721` 的 implicit-int、🟢 `D838`/`D842`/`D845` 那三句
                // —— 同尺 K6/K7/K8 三形逐位同档）。修前本站交一枚 `W0002` 把类型换成 `int` 继续编 ⇒
                // 收下 gcc 拒的程序并落产物。
                self.d849_emit_unknown_type(&name, &self.cur.span.clone());
                self.advance();
                return None;
            }
        }
        // 基本类型
        let mut is_complex = false;
        let mut is_imaginary = false;
        // 携带第一个 loop 中看到的 unsigned 标志
        if pre_unsigned {
            is_unsigned = true;
        }
        loop {
            // 🔴 `D806`：说明符串里那一枚 C23 保留字（后面紧跟 `;`）不许被第二圈
            // 的说明符臂吃掉，留 token 给 declarator 位既有硬拒。
            if self.d806_c23_reserved_name() && self.peek.kind == TokKind::Semi {
                break;
            }
            // 注意: 浮点类 (float / double / long double / decimal) 与 _Complex
            // 复合 (例 `double _Complex z`), 故其 arm 不带 `break`, 让第二 loop
            // 继续消费后续修饰符. 整数类 (int / char / short / long / int128)
            // 与 _Bool / void / _Atomic 不与 _Complex 组合, 加 `break` 防止吞掉
            // 后续 declarator ident (例 `typedef _Bool _Bool;`).
            //
            // 段地址空间限定符：基类型**之后**的那个位置（`int __seg_gs *p`）只有这个
            // 循环能看到，所以它也必须走同一个入口。
            if self.try_consume_seg_qualifier() {
                continue;
            }
            // 🔴 `D937` 住址①：类型说明符**之后**的存储类那一圈，一枚读者吃一整枚
            // （`inline`/`static`/`extern`/`register`/`typedef`/`auto`/三枚 thread 拼写）。
            if self.d937_take_scspec_after_type() {
                continue;
            }
            match self.cur.kind {
                TokKind::KwComplex => {
                    is_complex = true;
                    self.advance();
                },
                TokKind::KwImaginary => {
                    is_imaginary = true;
                    self.advance();
                },
                // ISO/IEC TS 18661 / C23 扩展浮点类型 (`_FloatN` / `_FloatNx`)。
                // 第一个 loop 只覆盖 `_FloatN` 出现在**最前**的写法 (`_Float32x x`);
                // 当源码写成 `_Complex _Float32x` (`_Complex` 在前) 时, 第一个 loop
                // 已 break, 这里必须再认一遍 —— 否则基类型停在 None 且 `_Float32x`
                // 未被消费, declarator 解析会把它当成变量名而报
                // `expected ';', '=', '(', got Ident` (gcc-dg torture/float32x-complex.c)。
                // 退化映射与第一个 loop 逐字一致 (x86-64: f16/f32→float,
                // f32x/f64→double, f64x→long double, f128/f128x→binary128)。
                // 旧写法把 f128/f128x 也归到 long double, 于是 `_Complex _Float128`
                // inner 变成 x87 80-bit: 全局初始化写出 80-bit 位型、分量读写
                // 走 fld/fstp —— float128-complex.c 静默错值 (re=3 真值被读成 -5e-308)。
                // 不 break: 之后可能还有 `_Complex`/指针/declarator。
                TokKind::Ident
                    if matches!(
                        self.cur.text.as_str(),
                        "_Float16"
                            | "_Float32"
                            | "_Float32x"
                            | "_Float64"
                            | "_Float64x"
                            | "_Float128"
                            | "_Float128x"
                    ) =>
                {
                    base = Some(match self.cur.text.as_str() {
                        "_Float16" | "_Float32" => Type::Float,
                        "_Float32x" | "_Float64" => Type::Double,
                        "_Float64x" => Type::LongDouble,
                        _ => Type::Float128,
                    });
                    self.advance();
                },
                TokKind::KwInt => {
                    base = Some(Type::Int);
                    self.advance();
                },
                TokKind::KwChar => {
                    // 🔴 `D812`：同一座判据（合法组合如 `long double` / `unsigned char` 不拦）。
                    if self.d812_prefix_conflicts(
                        is_unsigned,
                        pre_unsigned,
                        pre_signed,
                        is_long,
                        is_short,
                        self.cur.kind,
                    ) {
                        break;
                    }
                    base = Some(Type::Char);
                    self.advance();
                },
                TokKind::KwShort => {
                    is_short = true;
                    self.advance();
                },
                TokKind::KwLong => {
                    is_long += 1;
                    self.advance();
                },
                TokKind::KwVoid => {
                    base = Some(Type::Void);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwBool => {
                    base = Some(Type::Bool);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwChar8 => {
                    // 🔴 `D812`：修饰符在前 ⇒ 不吃这枚 token，交 declarator 位硬拒（与
                    // `unsigned char8_t x;` 那一格同一条拒位，gcc 四档都 `rc=1`）。
                    if self.d812_prefix_conflicts(
                        is_unsigned,
                        pre_unsigned,
                        pre_signed,
                        is_long,
                        is_short,
                        self.cur.kind,
                    ) {
                        break;
                    }
                    base = Some(Type::Char8);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwChar16 => {
                    // 🔴 `D812`：修饰符在前 ⇒ 不吃这枚 token，交 declarator 位硬拒（与
                    // `unsigned char8_t x;` 那一格同一条拒位，gcc 四档都 `rc=1`）。
                    if self.d812_prefix_conflicts(
                        is_unsigned,
                        pre_unsigned,
                        pre_signed,
                        is_long,
                        is_short,
                        self.cur.kind,
                    ) {
                        break;
                    }
                    base = Some(Type::Char16);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwChar32 => {
                    // 🔴 `D812`：修饰符在前 ⇒ 不吃这枚 token，交 declarator 位硬拒（与
                    // `unsigned char8_t x;` 那一格同一条拒位，gcc 四档都 `rc=1`）。
                    if self.d812_prefix_conflicts(
                        is_unsigned,
                        pre_unsigned,
                        pre_signed,
                        is_long,
                        is_short,
                        self.cur.kind,
                    ) {
                        break;
                    }
                    base = Some(Type::Char32);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwFloat => {
                    // 🔴 `D812`：同一座判据（合法组合如 `long double` / `unsigned char` 不拦）。
                    if self.d812_prefix_conflicts(
                        is_unsigned,
                        pre_unsigned,
                        pre_signed,
                        is_long,
                        is_short,
                        self.cur.kind,
                    ) {
                        break;
                    }
                    base = Some(Type::Float);
                    self.advance();
                },
                TokKind::KwDouble => {
                    // 🔴 `D812`：同一座判据（合法组合如 `long double` / `unsigned char` 不拦）。
                    if self.d812_prefix_conflicts(
                        is_unsigned,
                        pre_unsigned,
                        pre_signed,
                        is_long,
                        is_short,
                        self.cur.kind,
                    ) {
                        break;
                    }
                    base = Some(Type::Double);
                    self.advance();
                },
                TokKind::KwDecimal32 => {
                    self.d980_refuse_decimal_if_out_of_scope("_Decimal32");
                    base = Some(Type::Float);
                    self.advance();
                },
                TokKind::KwDecimal64 => {
                    self.d980_refuse_decimal_if_out_of_scope("_Decimal64");
                    base = Some(Type::Double);
                    self.advance();
                },
                TokKind::KwDecimal128 => {
                    self.d980_refuse_decimal_if_out_of_scope("_Decimal128");
                    base = Some(Type::LongDouble);
                    self.advance();
                },
                TokKind::KwInt128 => {
                    base = Some(Type::Int128);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwUInt128 => {
                    base = Some(Type::UInt128);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwFract => {
                    base = Some(Type::Fract);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwAccum => {
                    base = Some(Type::Accum);
                    self.advance();
                    if !self.post_type_specifier_follows() {
                        break;
                    }
                },
                TokKind::KwSigned => {
                    pre_signed = true;
                    self.advance();
                },
                TokKind::KwUnsigned => {
                    is_unsigned = true;
                    self.advance();
                },
                // const/volatile/restrict 可在类型关键字之后出现
                // (如 `unsigned const char`), 在此消费
                TokKind::KwConst => {
                    self.spec_quals |= QualifierFlags::CONST;
                    self.advance();
                },
                TokKind::KwVolatile => {
                    self.spec_quals |= QualifierFlags::VOLATILE;
                    self.advance();
                },
                TokKind::KwRestrict => {
                    self.spec_quals |= QualifierFlags::RESTRICT;
                    // D668: 记下「restrict 写在说明符序列里」这一格 —— 问句在
                    // `finish_type` 里问一次，本站不在这里判（这里还不知道那一枚说明符折成什么类型）。
                    // D676: 后面没有声明符时这一格不是限定符，是**空声明**的尾巴 ⇒ 不许问
                    // （`int restrict;` gcc 收 + warn，修前本站把它拦成了拒）。
                    if self.declarator_can_follow() {
                        self.spec_restrict_span = Some(self.cur.span.clone());
                    }
                    self.advance();
                },
                // _BitInt(N): C23 定宽整数类型 (也在第一个 loop 中处理,但 unsigned 在第二个 loop)
                TokKind::Ident if self.cur.text == "_BitInt" => {
                    self.advance();
                    bitint_width = Some(self.parse_bitint_width().max(1));
                    base = None;
                    is_short = false;
                    is_long = 0;
                },
                // constexpr: C23 编译期常量声明.
                // 变量: 隐含 const, 必须以常量表达式初始化
                // 函数: 等价 inline + always_inline
                TokKind::Ident if self.opts.is_c23 && self.cur.text == "constexpr" => {
                    self.d958_take_constexpr();
                },
                // 函数说明符/存储类可出现在类型之后: `int inline`、`int static`、
                // 🔴 `D937`：`int typedef`、`int auto`、`int _Thread_local` 那一族从前这一圈没有臂 ⇒
                // token 留在流上落到声明符位（实测 `int typedef g;` 本站首错 `expected identifier, got KwTypedef`，
                // 而 gcc 六档全 `rc=0` 落产物）。那六枚臂合进同一枚读者 [`Parser::d937_take_scspec_after_type`]
                // （循环顶那一臂），记账仍走 D679 那座表（`int static static x;` 照撞 `duplicate ‘static’`）。
                // `D783`：与第一圈、typedef 名之后那一圈共用同一座实体。
                TokKind::Ident if self.d783_alignas_ahead() => {
                    self.d783_take_alignas();
                },
                // __attribute__: 在类型关键字后面出现, 解析并合并到 decl_attrs
                // 例如: int __attribute__((vector_size(16))) v;
                TokKind::Ident if self.cur.text == "__attribute__" => {
                    let attrs = self.parse_attributes();
                    self.decl_attrs.merge(attrs);
                },
                // __asm__("label"): 在类型后面出现, 跳过
                TokKind::Ident if self.cur.text == "__asm__" || self.cur.text == "__asm" => {
                    self.skip_asm_label();
                },
                // __extension__: GNU 扩展, 抑制警告, 直接跳过
                TokKind::Ident if self.cur.text == "__extension__" => {
                    self.advance();
                },
                // _Noreturn: 函数说明符, 可出现在基类型之后 (`void _Noreturn f()`)
                TokKind::Ident if self.cur.text == "_Noreturn" => {
                    self.decl_attrs.is_noreturn = true;
                    self.d777_noreturn_spec_written = true;
                    self.advance();
                },
                // _Thread_local / __thread: 存储类, 可出现在类型之后
                TokKind::Ident
                    if self.cur.text == "_Thread_local" || self.cur.text == "__thread" =>
                {
                    self.decl_storage.is_thread_local = true;
                    self.advance();
                },
                _ => break,
            }
        }
        // 🔴 `D942`：`__auto_type` **不是**「可以丢掉的属性宏」—— 这一串里已经吃过类型时它是
        // 一句硬错（实测 `int __auto_type x = 1;` ⇒ `1:5 two or more data types in declaration
        // specifiers`、`unsigned long __auto_type w = 1;` ⇒ `1:15 both ‘long’ and ‘__auto_type’ …`，
        // 两档九形同读；修前那一臂把它静静吃掉 ⇒ `rc=0` **落产物** = 假收非法程序）。
        // 必须排在下面那一圈 `__` 宏之前，且下面那一圈也要把它排除，否则又一枚「碰巧同档」。
        self.d942_drain_auto_type_after_eaten(
            base.is_some() || is_imaginary,
            is_unsigned || pre_unsigned,
            pre_signed,
            is_long,
            is_short,
        );
        // 🟢 `D951`：类型吃过之后这一位同样从前按 `__` 前缀吃掉不认识的宏名（`unsigned __visible
        // w = 1;` 就这样变成静默收下）。`__seg_*` 仍走 `try_consume_seg_qualifier` 那唯一入口，
        // `__attribute__`/`__asm*`/`__extension__`/typedef 名各在自己那一臂，都不需要这张假表。
        if base.is_some() || is_unsigned || is_long > 0 || is_short || is_complex || is_imaginary {
            // C99 6.7.2: `_Complex` alone (no base type, no unsigned/long/short)
            // defaults to `_Complex double`. `_Imaginary` alone defaults to
            // `_Imaginary double`. But `_Complex unsigned`, `_Complex long`,
            // `_Complex short` must NOT default to double — they need an
            // integer base. resolve_base already handles the implicit int
            // rule for those cases.
            let base = if base.is_none()
                && (is_complex || is_imaginary)
                && !is_unsigned
                && is_long == 0
                && !is_short
            {
                Some(Type::Double)
            } else {
                base
            };
            let ty = if let Some(bits) = bitint_width {
                Type::BitInt {
                    bits,
                    unsigned: is_unsigned || pre_unsigned,
                }
            } else {
                let ty = self.resolve_base(base, is_unsigned, is_long, is_short);
                Self::d904_keep_signed_spelling(ty, pre_signed)
            };
            // __attribute__((mode(...))): 在 vector_size 之前应用到基类型
            // 例如: int __attribute__((mode(DI))) __attribute__((vector_size(16)))
            // 先将 int 覆盖为 DI (8 bytes), 然后 vector_size(16) 计算 count=2
            let ty = if let Some(ref mode) = self.decl_attrs.mode_name {
                let is_uns = matches!(
                    ty,
                    Type::UInt | Type::ULong | Type::ULongLong | Type::UChar | Type::UShort
                );
                if let Some(mode_ty) = self.mode_to_type(mode, is_uns) {
                    mode_ty
                } else {
                    ty
                }
            } else {
                ty
            };
            let ty = if is_complex {
                Type::Complex(TyBox::new(ty.into()))
            } else if is_imaginary {
                // C99 6.2.5p11: _Imaginary 仅可与浮点类型组合
                if !matches!(ty, Type::Float | Type::Double | Type::LongDouble) {
                    self.err_here(
                        "E0003",
                        "_Imaginary requires a floating-point type".to_string(),
                        Some("use _Imaginary float, _Imaginary double, or _Imaginary long double"),
                    );
                }
                Type::Imaginary(TyBox::new(ty.into()))
            } else {
                ty
            };
            Some(self.finish_type(ty, specifiers_only))
        } else {
            self.err_here(
                "E0003",
                format!("expected type, got {:?}", self.cur.kind),
                Some("use a known type like int, void, or a typedef/struct/enum"),
            );
            None
        }
    }

    /// 🔴 `D904`：C 里 `char` / `signed char` / `unsigned char` 是**三枚**类型，而 `resolve_base` 只吃
    /// `(基类型, unsigned, long, short)` —— 「写下过 `signed`」这一枚词它看不见 ⇒ 必须在**调用处**折回来：
    /// 写过 `signed` 的 `char` 才是 `signed char`，没写过的才是 `char`（gcc 的伴句/`have` 也按这一枚拼名字）。
    fn d904_keep_signed_spelling(ty: Type, signed_spelled: bool) -> Type {
        if signed_spelled && matches!(ty, Type::Char) {
            Type::SChar
        } else {
            ty
        }
    }

    /// 🔴 `D812` 判据座（`long`/`short`/`unsigned`/`signed` 在前 + `char8_t`/`char16_t`/
    /// `char32_t` 在后）：`parse_type_mode` 的三枚基类型分支从前一律 `break` 并吃掉那枚
    /// token，`resolve_base` 的 `(Some(Type::CharN), ..)` 又把 `long`/`short` 两列吞掉 ⇒
    /// gcc 四档 `rc=1` 的非法组合被本站 `rc=0` 收下落产物（假收）。修饰符**在后**那一格
    /// 本来就把这枚 token 留给 declarator 位、交 `expected identifier, got …` 硬拒
    /// （实测 `unsigned char8_t x;` / `char8_t long x;` 两侧同 `rc=1`）⇒ 本座只让「在前」
    /// 那一格回到同一条拒位，不另抄句子、不新增码。三位读者 = 三枚 `CharN` 分支。
    fn d812_prefix_conflicts(
        &self,
        is_unsigned: bool,
        pre_unsigned: bool,
        pre_signed: bool,
        is_long: u8,
        is_short: bool,
        base_tok: TokKind,
    ) -> bool {
        let long_short = is_long > 0 || is_short;
        match base_tok {
            // 三枚 `charN_t`：修饰符在前/在后都只能交 declarator 位硬拒（实测
            // `unsigned char8_t` / `char8_t long` 两侧同 `rc=1`）。
            TokKind::KwChar8 | TokKind::KwChar16 | TokKind::KwChar32 => {
                long_short || is_unsigned || pre_unsigned || pre_signed
            },
            // `long char` / `long float` / `short char`：gcc 交 `both ‘long’ and ‘char’ …`。
            TokKind::KwChar | TokKind::KwFloat => long_short,
            // `long double` 合法；`short double` 与 `long long double` 都不合法。
            TokKind::KwDouble => is_short || is_long > 1,
            _ => false,
        }
    }
}
