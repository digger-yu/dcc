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
