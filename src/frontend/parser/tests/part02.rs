/// `D691` 行为件：位域那一枚的「类型族」与「宽度」，逐条照 `gcc/c/c-decl.cc` 的
/// `check_bitfield_type_and_width`。本站一次交付**六句**，而且 gcc 是**逐条问、逐条报**
/// —— 一形撞几条就交几条，按写下的顺序（`.work_tmp/st_d691/b/c2.sh` 的 O1..O9 各钉一条）。
/// 修前 45 形电池里 **25 形是红线**（gcc `rc=1` 而 dcc `rc=0` 且落产物），其余各撞一句泛句
/// 或停在语法层。六句的点名位：命名那一枚点字段名，匿名那一枚点 `<anonymous>`
/// （实测 `b/c2.sh` 的 M1..M4），只有原子那一句整句换了（M5，gcc 在那里用 `%qE`）。
#[test]
fn d691_bitfield_type_and_width_answer_gcc_table() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.code == "E0040")
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：类型族那一问（`INTEGER`/`BOOLEAN`/`ENUMERAL`/`BITINT` 之外一律一句）
    for (src, name) in [
        ("struct S { float f : 3; };", "f"),
        ("struct S { double d : 3; };", "d"),
        ("struct S { long double q : 3; };", "q"),
        ("struct S { _Complex float cf : 3; };", "cf"),
        ("struct S { _Complex int c : 3; };", "c"),
        ("struct S { int *p : 3; };", "p"),
        ("struct S { void *v : 3; };", "v"),
        ("struct S { void a : 3; };", "a"),
        ("struct S { int arr[2] : 3; };", "arr"),
        ("struct S; struct T { struct S b : 3; };", "b"),
        ("struct S { int x; }; struct T { struct S b : 3; };", "b"),
        ("union U { int a; }; struct T { union U b : 3; };", "b"),
        ("typedef const char *s_ptr; struct T { s_ptr s : 3; };", "s"),
        ("union U { float f : 3; };", "f"),
        ("struct S { struct { float f : 3; }; };", "f"),
        ("struct S { void (*fp)(void) : 3; };", "fp"),
        ("typedef float myf; struct S { myf f : 3; };", "f"),
        ("typedef struct SS { int x; } SS; struct T { SS b : 3; };", "b"),
        ("struct S { int __attribute__((vector_size(8))) v : 3; };", "v"),
    ] {
        assert_eq!(
            errs(src),
            vec![format!("bit-field ‘{name}’ has invalid type")],
            "D691: 类型族那一问要响亮拒且逐字同 gcc: {src}"
        );
    }
    // 二本：精度那一问（每一族各量一枚越界，边界那一枚在下一本）
    for (src, name) in [
        ("struct S { char c : 9; };", "c"),
        ("struct S { short s : 17; };", "s"),
        ("struct S { int i : 33; };", "i"),
        ("struct S { long l : 65; };", "l"),
        ("struct S { long long ll : 65; };", "ll"),
        ("struct S { _Bool b : 2; };", "b"),
        ("enum E { E1 }; struct S { enum E e : 33; };", "e"),
        ("typedef char mychar; struct S { mychar c : 9; };", "c"),
        ("struct S { unsigned int a : 33; };", "a"),
        ("struct S { signed int s : 33; };", "s"),
        ("struct S { unsigned __int128 w : 129; };", "w"),
        ("struct S { int a : 1000000; };", "a"),
        ("typedef int myint; struct S { myint a : 33; };", "a"),
        ("typedef unsigned char u8; struct S { u8 c : 9; };", "c"),
        ("typedef enum { A, B } ET; struct S { ET e : 33; };", "e"),
        ("union U { int a; }; struct T { int b : 65; };", "b"),
        ("enum E { E1 } __attribute__((packed)); struct S { enum E e : 9; };", "e"),
    ] {
        assert_eq!(
            errs(src),
            vec![format!("width of ‘{name}’ exceeds its type")],
            "D691: 精度那一问要响亮拒且逐字同 gcc: {src}"
        );
    }
    // 三本：宽度的另外三格（匿名 padding 那一枚不收，实测 `b/c1.sh` 的 C11/M6）
    assert_eq!(
        errs("struct S { int a : 0; };"),
        vec!["zero width for bit-field ‘a’"],
        "D691: 命名那一枚的零宽要拒（C11 6.7.2.1/4）"
    );
    assert_eq!(
        errs("struct S { signed int a : 0; int b; };"),
        vec!["zero width for bit-field ‘a’"],
        "D691: 后面还有成员时同一句"
    );
    assert_eq!(
        errs("struct S { int a : -1; };"),
        vec!["negative width in bit-field ‘a’"],
        "D691: 负宽那一句按 gcc 的拼写（原来是本站自造的一句）"
    );
    assert_eq!(
        errs("int g; struct S { int a : g; };"),
        vec!["bit-field ‘a’ width not an integer constant"],
        "D691: 宽度不是整型常量那一格（修前静默收下并写出 .o）"
    );
    assert_eq!(
        errs("struct S { int a : 1.5; };"),
        vec!["bit-field ‘a’ width not an integer constant"],
        "D691: 浮点宽度不许截断成整数（gcc 的条件是 INTEGRAL_TYPE_P）"
    );
    // 四本：逐条问、逐条报，顺序 = 宽度 → 类型族 → 精度 → 原子
    for (src, want) in [
        (
            "struct S { float a : 0; };",
            vec![
                "zero width for bit-field ‘a’",
                "bit-field ‘a’ has invalid type",
            ],
        ),
        (
            "struct S { float a : -1; };",
            vec![
                "negative width in bit-field ‘a’",
                "bit-field ‘a’ has invalid type",
            ],
        ),
        (
            "struct S { long double q : 0; };",
            vec![
                "zero width for bit-field ‘q’",
                "bit-field ‘q’ has invalid type",
            ],
        ),
        (
            "struct S { float a : 33; };",
            vec![
                "bit-field ‘a’ has invalid type",
                "width of ‘a’ exceeds its type",
            ],
        ),
        (
            "struct S; struct T { struct S b : 33; };",
            vec![
                "bit-field ‘b’ has invalid type",
                "width of ‘b’ exceeds its type",
            ],
        ),
        (
            "struct S { _Atomic int a : 33; };",
            vec![
                "width of ‘a’ exceeds its type",
                "bit-field ‘a’ has atomic type",
            ],
        ),
        (
            "struct S { _Atomic float a : 3; };",
            vec![
                "bit-field ‘a’ has invalid type",
                "bit-field ‘a’ has atomic type",
            ],
        ),
        (
            "struct S { _Atomic int a : 0; };",
            vec![
                "zero width for bit-field ‘a’",
                "bit-field ‘a’ has atomic type",
            ],
        ),
        (
            "struct S { char c : 9; float f : 3; int i : 33; };",
            vec![
                "width of ‘c’ exceeds its type",
                "bit-field ‘f’ has invalid type",
                "width of ‘i’ exceeds its type",
            ],
        ),
        (
            "struct S { float f : 3; double d : 3; };",
            vec![
                "bit-field ‘f’ has invalid type",
                "bit-field ‘d’ has invalid type",
            ],
        ),
        (
            "struct S { int a : 33, b : 33; };",
            vec![
                "width of ‘a’ exceeds its type",
                "width of ‘b’ exceeds its type",
            ],
        ),
        ("struct S { char c : 9, d; };", vec!["width of ‘c’ exceeds its type"]),
        (
            "struct S { int a : 0, b : 0; };",
            vec![
                "zero width for bit-field ‘a’",
                "zero width for bit-field ‘b’",
            ],
        ),
    ] {
        let want: Vec<String> = want.into_iter().map(|s| s.to_string()).collect();
        assert_eq!(errs(src), want, "D691: 一形撞几条就交几条，按写下顺序: {src}");
    }
    // 五本：匿名那一枚的点名位 + 原子那一句的匿名变体
    assert_eq!(
        errs("struct S { float : 3; };"),
        vec!["bit-field ‘<anonymous>’ has invalid type"],
        "D691: 匿名那一枚 gcc 拿 <anonymous> 进引号"
    );
    assert_eq!(
        errs("struct S { int : -1; };"),
        vec!["negative width in bit-field ‘<anonymous>’"],
        "D691: 负宽那一句同样点名"
    );
    assert_eq!(
        errs("struct S { unsigned long : 65; };"),
        vec!["width of ‘<anonymous>’ exceeds its type"],
        "D691: 精度那一句点名 <anonymous>，匿名零宽那一枚照旧不收"
    );
    assert_eq!(
        errs("struct S { _Atomic int : 3; };"),
        vec!["bit-field has atomic type"],
        "D691: 原子那一句 gcc 用 %qE —— 匿名时整句换了，不是换个名字"
    );
    // 六本：精度表按族划，不按取值范围收窄（R1/R3 收、R2 拒）
    for src in [
        "enum E { A=200, B=300 }; struct S { enum E e : 17; };",
        "enum E { A=0, B=1 }; struct S { enum E e : 9; };",
        "enum E { A = 300 }; struct S { enum E e : 32; };",
    ] {
        assert!(errs(src).is_empty(), "D691: 枚举精度取 int，不取值域: {src}");
    }
    // 六本b：`long` 那一格跟目标位宽走（实测 gcc x86-64 那一档：`: 64` 收、`: 65` 拒）。
    // 默认 ParseOptions 不带 lp64 ⇒ 两档各钉一枚，别让那一格含糊。
    {
        let lp64_errs = |src: &str| -> Vec<String> {
            let mut opts = super::ParseOptions::default();
            opts.is_lp64 = true;
            let (_, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
            diags
                .iter()
                .filter(|d| d.code == "E0040")
                .map(|d| d.msg.clone())
                .collect()
        };
        assert!(
            lp64_errs("struct S { long l : 64; };").is_empty(),
            "D691: lp64 那一档 long 是 64 bit（实测 `b/c1.sh` 的 C6 收）"
        );
        assert_eq!(
            lp64_errs("struct S { long l : 65; };"),
            vec!["width of ‘l’ exceeds its type"],
            "D691: lp64 那一档越界那一枚要拒（实测 `b/c1.sh` 的 W4）"
        );
        assert_eq!(
            errs("struct S { long l : 64; };"),
            vec!["width of ‘l’ exceeds its type"],
            "D691: 不带 lp64 的那一档 long 是 32 bit（同一格换一个答案）"
        );
    }
    // 七本：该收的一半一枚都不许多拒（修前后每一枚都要照旧写出产物）
    for src in [
            "struct S { int a : 3; };",
            "struct S { signed char c : 3; };",
            "struct S { char c : 8; };",
            "struct S { _Bool b : 1; };",
            "struct S { unsigned __int128 w : 128; };",
            "enum E { E1 }; struct S { enum E e : 32; };",
            "typedef int myint; struct S { myint a : 3; };",
            "struct S { int a : 1+2; int b : (1<<3); };",
            "struct S { int : 3; int : 0; int x; };",
            "struct S { const int a : 3; };",
            "struct S { int a : 2 > 1 ? 3 : 4; };",
            "struct S { char c; int a : sizeof(int)*8; };",
            "struct S { int a : 3, b : 4; unsigned c : 2; };",
            "struct S { unsigned int a : 32; int x; };",
            "struct S { long long l : 63; };",
            "struct S { unsigned char c : 8; signed char d : 8; };",
            "struct S { _Bool b : 1; _Bool c : 1; };",
            "struct S { const volatile int a : 3; };",
            "struct S { int a : 3; } __attribute__((packed));",
            "struct S { char c : 8; }; struct T { int a : 1, b : 2, c : 29; };",
            "struct S { unsigned int flags : 3; unsigned int : 0; unsigned int x : 5; };",
            "struct S { unsigned char a:1,b:2; signed short c:3; int d:1,e:31; unsigned f:17; long g:1; };",
            "struct S { int a : 3; int b : 4; }; struct T { struct S s; int c : 3; };",
            "_Atomic int g; struct S { int a : 3; };",
            "struct S { int a[2]; int b : 3; };",
            "struct S { int a : 3; }; struct S t;",
        ] {
            assert!(
                errs(src).is_empty(),
                "D691: 这一形那座答「不归我问」（过拒 = 真程序被杀）: {src}"
            );
        }
    // 落点那一格：指针落在字段名上（实测 gcc 的 caret 同位）
    {
        let (_, diags) = super::parse(b"struct S { char c : 9; };", "t.c");
        let d = diags
            .iter()
            .find(|d| d.code == "E0040")
            .expect("D691: 那一枚报文要交得出");
        assert_eq!(
            (d.span.line, d.span.col),
            (1, 17),
            "D691: 指针要落在字段名 c 上（17），与 gcc 同位"
        );
    }
    // 接口格：与 D685 / D693 各撞一枚时两句都要在，且顺序按写下（实测 `b/c3.sh` 的 I1/I4）
    {
        let (_, diags) =
            super::parse(b"struct S; struct T { struct S a; struct S b : 3; };", "t.c");
        let codes: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert_eq!(
            codes,
            vec!["E0037", "E0040"],
            "D691: 不完整字段那一句在前，位域那一句在后（同一枚类里两问各答各的）"
        );
    }
    {
        let (_, diags) = super::parse(b"struct S { int a[]; int b : 33; };", "t.c");
        let codes: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert_eq!(
            codes,
            vec!["E0040", "E0039"],
            "D691: 位域那一问排在柔性数组那一问之前（实测 I4 两句同序）"
        );
    }
    // 已知残差两格，按实测钉住（不许悄悄改掉，也不许拿猜出来的值填）
    //（原第四格 `int f(void) : 3;` 由 `D694` 站收掉 —— 声明符读成之后类型族那一问就答得出；
    //  原第三格 `int _Atomic a : 3;` 由 `D702` 站收掉 ⇒ 两格都改钉「已收，不许退回静默」）
    //（原第一格 `struct S { _BitInt(7) b : 8; };` 由位域类型族补上 `Type::BitInt`
    //  之后收掉：精度 N 就是那一族的 `Prec`，8 > 7 与 gcc 同答 ⇒ 也改钉「已收」。）
    let src = "struct S { _BitInt(7) b : 8; };";
    assert_eq!(
        errs(src),
        vec!["width of ‘b’ exceeds its type".to_string()],
        "D691: `_BitInt` 位域越界已收（原「gcc 拒而本站不收」那一格关掉，不许退回静默）: {src}"
    );
    assert_eq!(
        errs("struct S { int _Atomic a : 3; };"),
        vec!["bit-field ‘a’ has atomic type".to_string()],
        "D691: 旗的那位写者已补上（`D702`）⇒ 后缀拼写那一形不许再退回静默"
    );
    assert_eq!(
        errs("struct S { int f(void) : 3; };"),
        vec!["bit-field ‘f’ has invalid type".to_string()],
        "D694: 声明符读成之后类型族那一问答得出 ⇒ 那一形不许退回「四句语法错、一句位域都没问」"
    );
}

/// `D691` 形状件：一座（三格答案）、六句、一位读者、一枚新码只许六处分配。
/// 钉的实测事：① 座只报「族 + 精度」，句子全在读者（gcc 在一个函数里逐条问，本站不许拆成
/// 六座）；② `Invalid` 那一格要**继续问精度**且拿 gcc 换出来的 32（`float a : 33;` 两句）；
/// ③ `Undecided`（没折开的名字）两句都不交；④ `_Atomic` 不参与族那一问、它自己那一问排最后，
/// 匿名时整句换了；⑤ 冒号要问在**数组后缀读完之后**（`int arr[2] : 3;` 的冒号写在后缀之后）；
/// ⑥ 宽度只认折成整常量那一枚，不许走把浮点截断的旧 API。
#[test]
fn d691_bitfield_type_and_width_has_one_seat_six_wordings_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let slice_fn = |head: &str| -> String {
        let start = code_only
            .find(head)
            .unwrap_or_else(|| panic!("D691: 找不到 `{head}`"));
        let rest = &code_only[start..];
        let end = rest[1..]
            .find("\n    fn ")
            .map(|n| n + 1)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    };
    assert_eq!(
        code_only.matches("fn bitfield_type_face(").count(),
        1,
        "D691: 「这一枚位域的类型属于哪一族、精度几 bit」只许有一座"
    );
    let seat = slice_fn("fn bitfield_type_face(");
    assert_eq!(
        seat.matches("self.bitfield_type_face(").count(),
        2,
        "D691: 座里只许出现两枚自召（枚举的底层类型、`_Atomic` 那一形剥壳）"
    );
    assert_eq!(
        code_only.matches("self.bitfield_type_face(&ty)").count(),
        1,
        "D691: 读者只一枚（字段落盘那一圈）"
    );
    assert_eq!(
        seat.matches("BitfieldTypeFace::Prec(long_bits)").count(),
        1,
        "D691: `long` 那一格要跟目标位宽走"
    );
    assert_eq!(
        seat.matches("self.opts.is_lp64").count(),
        1,
        "D691: 那座只许读 `is_lp64` 这一枚旗，方言旗一枚都不读"
    );
    for absent in ["self.opts.std", "is_c23", "pedantic", "resolve_type_latest"] {
        assert!(!seat.contains(absent), "D691: 那座不许读方言旗、不许折名字: {absent}");
    }
    // 三格答案：`Undecided` 与 `Invalid` 是两个不同的决定，不许并成一格
    for face in [
        "BitfieldTypeFace::Prec",
        "BitfieldTypeFace::Invalid",
        "BitfieldTypeFace::Undecided",
    ] {
        assert!(seat.contains(face), "D691: 那座要交得出这一格: {face}");
    }
    assert_eq!(
        code_only
            .matches("BitfieldTypeFace::Undecided => None,")
            .count(),
        1,
        "D691: 猜不出族那一格在精度那一步要跟着退（不拿猜出来的精度问人）"
    );
    // 六句各住一处，句子只有一份抄本
    for head in [
        "fn bitfield_not_const_msg(",
        "fn bitfield_negative_width_msg(",
        "fn bitfield_zero_width_msg(",
        "fn bitfield_invalid_type_msg(",
        "fn bitfield_width_exceeds_msg(",
        "fn bitfield_atomic_msg(",
        "fn bitfield_name(",
    ] {
        assert_eq!(code_only.matches(head).count(), 1, "D691: 措辞只许住一处: {head}");
    }
    for text in [
        "\"bit-field ‘{}’ width not an integer constant\"",
        "\"negative width in bit-field ‘{}’\"",
        "\"zero width for bit-field ‘{}’\"",
        "\"bit-field ‘{}’ has invalid type\"",
        "\"width of ‘{}’ exceeds its type\"",
    ] {
        assert_eq!(code_only.matches(text).count(), 1, "D691: gcc 那句只有一份抄本: {text}");
    }
    assert_eq!(
        code_only
            .matches("\"bit-field ‘{}’ has atomic type\"")
            .count(),
        1,
        "D691: 命名那一枚的原子句只有一份抄本"
    );
    assert_eq!(
        code_only.matches("\"bit-field has atomic type\"").count(),
        1,
        "D691: 匿名那一枚的原子句只有一份抄本"
    );
    assert_eq!(
        code_only.matches("\"<anonymous>\"").count(),
        1,
        "D691: 点名位只有一处把匿名折成 <anonymous>"
    );
    assert_eq!(
        code_only.matches("\"E0040\"").count(),
        6,
        "D691: 一枚新码、六句各分配一次，别处不许另起一码"
    );
    // 读者的形状：冒号问在数组后缀之后、字段落盘之前；宽度只认整常量；零宽只问命名那一枚
    let fields = slice_fn("fn parse_fields(&mut self, in_union: bool) -> Vec<Field> {");
    let reader = fields
        .split("let bw = if self.cur.kind != TokKind::Colon {")
        .nth(1)
        .expect("D691: 位域那一位读者要在字段那一圈")
        .split("ty = {")
        .next()
        .unwrap_or("");
    assert!(
        reader.contains("ConstValue::Int(v)"),
        "D691: 宽度只认折成整常量那一枚（旧的 eval API 会把浮点截断成整数）"
    );
    assert!(!reader.contains("const_eval::eval(&e)"), "D691: 不许再走那枚会截断浮点的旧 API");
    assert!(
        reader.contains("Some(0) if !nm.is_empty()"),
        "D691: 零宽只问命名那一枚（匿名那一枚是 C11 的 padding，实测收）"
    );
    assert!(
        reader.contains("d702_atomic_now || matches!(ty, Type::Atomic(_))"),
        "D691: `_Atomic` 两种拼写都要拿得到（前缀那一形只能靠旗）"
    );
    // 顺序三格：数组后缀的记号 → 冒号那一位 → 字段落盘（挪回去就量不出 `int arr[2] : 3;`）
    let suffix_at = fields
        .find("self.array_suffix_written_unsized = true;")
        .expect("D691: 字段那一圈的数组后缀");
    let colon_at = fields
        .find("let bw = if self.cur.kind != TokKind::Colon {")
        .expect("D691: 位域那一位读者");
    let add_at = fields
        .find("let should_add = match &ty {")
        .expect("D691: 字段落盘那一格");
    assert!(
        suffix_at < colon_at && colon_at < add_at,
        "D691: 冒号要问在数组后缀读完之后、字段落盘之前（`int arr[2] : 3;` 的冒号写在后缀之后）"
    );
    // `_Atomic` 那枚旗：**两处写**（`D702` 之后）、两处清
    //（进入新的说明符串 + 字段读者取走即清）
    assert_eq!(
            code_only.matches("self.atomic_spec_written = true;").count(),
            2,
            "D702: 旗的两写者 = 说明符循环的 `KwAtomic` 那一臂（前缀拼写）+ `parse_ptr_suffix`（写在 base 类型之后那一形）；第三处写就是有人另立了第二枚旗"
        );
    assert_eq!(
            code_only
                .matches("if self.cur.kind != TokKind::Star\n                && !d702_qual_before.is_atomic()")
                .count()
                + code_only
                    .matches("!d702_qual_before.is_atomic() && self.cur.kind != TokKind::Star")
                    .count(),
            1,
            "D702: 补写那一格必须带「后面不跟 `*`」那一门 —— 跟 `*` 时那一位属于所指，实测 gcc 对 `int _Atomic *p : 3;` 只交类型族那一句"
        );
    assert_eq!(
        code_only
            .matches("self.atomic_spec_written = false;")
            .count(),
        1,
        "D691: 每条例的说明符串清一次账（不清会把上一条的 _Atomic 递下来）"
    );
    assert_eq!(
        code_only.matches("atomic_spec_written: false,").count(),
        1,
        "D691: 那一枚旗在 Parser 的开局只登记一次"
    );
    assert_eq!(
        code_only
            .matches("std::mem::take(&mut self.atomic_spec_written)")
            .count(),
        1,
        "D691: 读者取走即清，只住一处"
    );
    // 旧的两句（自造措辞 + GNU 浮点截断）必须真被撤掉
    assert!(
        !code_only.contains("negative bit-field width"),
        "D691: 原来那句自造的负宽报文必须换成 gcc 那一句"
    );
}

/// `D698` 行为件：枚数列表的文法。gcc 在那一串上停在两位（等一枚 identifier，或等 `,`/`}`），
/// 句子主干跟着换，`before` 后面接的是**那一枚 token 的写法**（四档，座里唯一一处），
/// EOF 时不换 descriptor 而换句尾（`… at end of input`）。
/// 修前两族全是**红线**：`enum E { , };` 那一族因为顶层逗号被整枚跳过、
/// `enum E { A B };` 那一族因为「没有逗号」被当成下一枚枚数 ⇒ 两侧同收时 gcc `rc=1` 而
/// dcc `rc=0` 且写出 `.o`（枚举集合里凭空少一枚 / 凭空多一枚）。
/// 一位一枚枚举体**只交第一句**（实测 `{ , , }`、`{ A ; B ; }`、`{ 1 2 , 3 4 }` 各一句，
/// 而两枚分开的体各交一句）⇒ 全列尺量句数。
#[test]
fn d698_enumerator_list_syntax_rejects_what_gcc_rejects() {
    let slips = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.code == "E0041")
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：名字位（等一枚 identifier）
    for (src, desc) in [
        ("enum E { , };", "‘,’ token"),
        ("enum E { A, , };", "‘,’ token"),
        ("enum E { , } x;", "‘,’ token"),
        ("enum E { , A };", "‘,’ token"),
        ("enum E { A, , , B };", "‘,’ token"),
        ("typedef enum { , } T;", "‘,’ token"),
        ("struct S { enum E { , } x; };", "‘,’ token"),
        ("enum E { A, 1 };", "numeric constant"),
        ("enum E { ; }", "‘;’ token"),
        ("enum E { * };", "‘*’ token"),
    ] {
        assert_eq!(
            slips(src),
            vec![format!("expected identifier before {}", desc)],
            "D698: 名字位要响亮拒且逐字同 gcc: {src}"
        );
    }
    // 二本：descriptor 的四档写法（数字/字符串不带引号、字符常量带直引号、
    //      关键字与 identifier 带弯引号、标点再补 ` token`）
    for (src, desc) in [
        ("enum E { 1 };", "numeric constant"),
        ("enum E { 1u };", "numeric constant"),
        ("enum E { 0x1 };", "numeric constant"),
        ("enum E { 1.5 };", "numeric constant"),
        ("enum E { \"s\" };", "string constant"),
        ("enum E { 'a' };", "'a'"),
        ("enum E { sizeof };", "‘sizeof’"),
        ("enum E { struct };", "‘struct’"),
        ("enum E { typedef };", "‘typedef’"),
        ("enum E { _Atomic };", "‘_Atomic’"),
        ("enum E { int };", "‘int’"),
        ("enum E { enum };", "‘enum’"),
        ("enum E { void };", "‘void’"),
        ("enum E { + };", "‘+’ token"),
        ("enum E { && };", "‘&&’ token"),
        ("enum E { ... };", "‘...’ token"),
        ("enum E { = 1 };", "‘=’ token"),
        ("enum E { ) };", "‘)’ token"),
    ] {
        assert_eq!(
            slips(src),
            vec![format!("expected identifier before {}", desc)],
            "D698: descriptor 那一档要逐字同 gcc: {src}"
        );
    }
    // 三本：第二步（一枚枚数之后等的是 `,` 或 `}`）
    for (src, desc) in [
        ("enum E { A B };", "‘B’"),
        ("enum E { A = 1 B = 2 };", "‘B’"),
        ("enum E { A B C };", "‘B’"),
        ("enum E { A; };", "‘;’ token"),
        ("enum E { A : 3 };", "‘:’ token"),
        ("enum E { A..B };", "‘.’ token"),
        ("enum E { A = 1 2 };", "numeric constant"),
    ] {
        assert_eq!(
            slips(src),
            vec![format!("expected ‘,’ or ‘}}’ before {}", desc)],
            "D698: 第二步要响亮拒且逐字同 gcc: {src}"
        );
    }
    // 四本：EOF 那一格换的是句尾，而且**文法这一问只交一句**
    //（本站在这三形上还多交一句声明层的 `expected identifier, got Eof` —— gcc 不交，
    //  归既有登记 `D697`「先错之后不再交句」那一族，界外；整串钉住不许有人把它当成本站的句子）
    for (src, want) in [
        ("enum E {", "expected identifier at end of input"),
        ("enum E { A,", "expected identifier at end of input"),
        ("enum E { A", "expected ‘,’ or ‘}’ at end of input"),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let all: Vec<(String, String)> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.code.to_string(), d.msg.clone()))
            .collect();
        assert_eq!(
            all,
            vec![
                ("E0041".to_string(), want.to_string()),
                ("E0004".to_string(), "expected identifier, got Eof".to_string()),
            ],
            "D698: EOF 那一格只交句尾那一句（第二句是声明层的旧账，界外 D697）: {src}"
        );
    }
    // 五本：句数 = 一位一枚枚举体一句（全列尺）
    for (src, want) in [
        ("enum E { , };", 1usize),
        ("enum E { , , };", 1),
        ("enum E { A ; B ; };", 1),
        ("enum E { 1 2 , 3 4 };", 1),
        ("enum E { , } x; enum F { , };", 2),
        ("enum E { , }; enum F { A };", 1),
        ("enum E { A B }; enum F { C D };", 2),
    ] {
        let n = slips(src).len();
        assert_eq!(n, want, "D698: 账记在枚举体上，不记在文件上: {src}");
    }
    // 六本：接口 —— 空枚举归 `D690`（本站一句都不许多交）
    for src in ["enum E { };", "enum E {};", "enum {};"] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let codes: Vec<&str> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.code)
            .collect();
        assert_eq!(
            codes,
            vec!["E0038"],
            "D698: 空枚举那一形仍只归 D690 那一句（拿「列表为空」当分界就抢答了）: {src}"
        );
    }
    // 七本：该收的一半一枚都不许多拒
    for src in [
        "enum E { A };",
        "enum E { A, B };",
        "enum E { A = 1, B = A + 1 };",
        "enum E { A, };",
        "enum E { A = -1 };",
        "enum E { A = (int) 65 };",
        "typedef enum { A, B } T; T t;",
        "enum E { A = 1, B = 2, C };",
        "enum { A };",
        "enum E { A } e = A; int f (void) { return (int) e; }",
        "enum { IPPROTO_IP = 0, IPPROTO_ICMP = 1, };",
        "enum E { A, B, C = 100, D };",
        "enum E { A = 0x10, B = 1u, C = 7 % 3 };",
        "enum E { A } arr[2];",
        "enum { _ };",
        "enum { __ };",
        "enum { A1 };",
        "enum E { A = 1, };",
        "enum size_e { SIZ = sizeof(int) };",
        "struct S { enum E { A, B } x; };",
        "enum E { A, B }; int f (void) { return A + B; }",
    ] {
        assert!(
            slips(src).is_empty(),
            "D698: 这一形那座答「不归我问」（过拒 = 合法程序被杀）: {src}"
        );
    }
    // 落点那一格：指针落在**那一枚 offending token** 上（实测 gcc 同位）
    {
        let (_, diags) = super::parse(b"enum E { A, , B };", "t.c");
        let d = diags
            .iter()
            .find(|d| d.code == "E0041")
            .expect("D698: 那一枚报文要交得出");
        assert_eq!(
            (d.span.line, d.span.col),
            (1, 13),
            "D698: 指针要落在第二枚逗号上（13），不是枚数名也不是前一枚逗号"
        );
    }
    // 已知残差四格，按实测钉住（不许悄悄改掉，也不许拿猜出来的句子填）
    for src in [
        // 枚数的**值**不是整型常量（界外 D706，红线方向）
        "enum E { A = \"s\" };",
        "int gv; enum E { A = gv };",
        // 表达式位的 descriptor 与重复名那一问（界外 D707，措辞面）
        "enum E { A = , };",
        "enum E { A = };",
    ] {
        assert!(
            slips(src).is_empty(),
            "D698: 已知残差 —— 那一形不归本站这一问（界外另有其主）: {src}"
        );
    }
    // 重复名那一问仍在（换措辞不许把判据弄丢）：🔴 `D921`/⚪ `D910` 站把它挪到枚常量名册那一座，
    // 句面与落点按 gcc 实量（`R1`：`1:13` 那一句 + 伴句 `1:10` 拼 `int`），界外 D707 只欠措辞。
    {
        let (_, diags) = super::parse(b"enum E { A, A };", "t.c");
        let got: Vec<(String, u32, u32, String)> = diags
            .iter()
            .filter(|d| d.sev != crate::diagnostics::Severity::Warning)
            .map(|d| (d.code.to_string(), d.span.line, d.span.col, d.msg.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("E1181".to_string(), 1u32, 13u32, "redeclaration of enumerator ‘A’".to_string()),
                (
                    "E1167".to_string(),
                    1u32,
                    10u32,
                    "previous definition of ‘A’ with type ‘int’".to_string()
                ),
            ],
            "D698: 重复枚数那一问改由枚常量名册那一座答，句面/落点/伴句都要逐枚钉"
        );
    }
}

/// `D698` 形状件：一座（descriptor）+ 两句（一条 descriptor + 一条 EOF 句尾）+
/// 两位读者 + 一枚新码只许一处分配 + 一位一枚枚举体的 latch 只住一处。
/// 钉的实测事：① 顶层逗号不再被静默跳过（那是修前的红线）；② 「没有逗号」那一格
/// 要交第二步那句，而不是把下一枚 token 当新枚数；③ EOF 时调用方不许再补「缺 `}`」；
/// ④ descriptor 按 token 的**形状**分四档，不是按 dcc 的变体名猜。
#[test]
fn d698_enumerator_list_has_one_descriptor_two_sentences_two_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for head in [
        "fn gcc_token_descriptor(",
        "fn enum_slip_msg(",
        "fn report_enum_slip(",
    ] {
        assert_eq!(code_only.matches(head).count(), 1, "D698: 那一格只许住一处: {head}");
    }
    assert_eq!(
        code_only.matches("self.report_enum_slip(").count(),
        3,
        "D698: 两位读者 —— 名字位两枚（非 identifier + EOF），第二步一枚"
    );
    assert_eq!(
        code_only.matches("EnumSlip::Identifier);").count(),
        2,
        "D698: 名字位那一位只许两枚读者（EOF 也算停在名字位）"
    );
    assert_eq!(
        code_only.matches("EnumSlip::CommaOrBrace);").count(),
        1,
        "D698: 第二步那一位只许一枚读者"
    );
    assert_eq!(code_only.matches("\"E0041\"").count(), 1, "D698: 一枚新码只许一处分配");
    // 两句的主干 + 两种句尾各一份抄本
    for text in [
        "\"expected identifier\"",
        "\"expected ‘,’ or ‘}’\"",
        "before {}",
        "at end of input",
        "\"numeric constant\"",
        "\"string constant\"",
    ] {
        assert_eq!(
                code_only.matches(text).count(),
                1,
                "D698: gcc 那一格只有一份抄本: {text}（🟢 D877 的少逗号那一句走的是同一座 `gcc_expected_msg` ⇒ 不另立）"
            );
    }
    let seat = code_only
        .split("fn gcc_token_descriptor(")
        .nth(1)
        .expect("D698: 找不到座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    assert_eq!(
        seat.matches("‘{}’ token").count(),
        1,
        "D698: 标点那一档的 ` token` 后缀只在一处拼"
    );
    assert!(
        !seat.contains("\"token\""),
        "D698: 不许拿变体名或字符串去凑 descriptor，按拼写分档"
    );
    // latch：一位一枚枚举体一句，且只住发射器
    assert_eq!(code_only.matches("if *latched {").count(), 1, "D698: 「交过就不交」只许住一处");
    assert_eq!(code_only.matches("*latched = true;").count(), 1, "D698: 记账只许一处");
    // 读者的形状：旧的静默跳过必须没了；EOF 那一格调用方不补第二句
    let body = code_only
        .split("fn parse_enum_body(&mut self) -> Vec<(Ident, Option<i64>)> {")
        .nth(1)
        .expect("D698: 找不到枚数列表那一圈")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    assert!(
            !body.contains("if self.cur.kind == TokKind::Comma {\n                self.advance();\n                continue;"),
            "D698: 顶层逗号被静默跳过就是修前那一族红线"
        );
    assert!(
        body.contains("if self.cur.kind != TokKind::Ident {"),
        "D698: 名字位要问过 identifier 才交给 `parse_ident`"
    );
    assert_eq!(
        code_only
            .matches("self.cur.kind != TokKind::Eof && !self.expect(TokKind::RBrace")
            .count(),
        1,
        "D698: 体停在 EOF 上时调用方不补「缺右花括号」那一句（实测只一句）"
    );
    // 与 D690 的接口：那一座与那一句都不许多交
    assert_eq!(
        code_only.matches("fn enum_body_is_empty(").count(),
        1,
        "D698: 空枚举那一问仍归 D690，本站不许另起一句"
    );
}

/// `D712` 行为件：文件作用域 `void` 对象那两句。
/// 一本 = 两句各自的分界（有没有初值、限定算不算、`extern` 那一臂）；
/// 二本 = 延迟与合账那两格（本枚 TU 里有别的错就不交；同一枚名只一笔、落点取最后一枚）；
/// 三本 = 过拒检查；四本 = 恢复面（交完句要把这一枚声明符读完）；末格 = 落点。
#[test]
fn d712_void_object_at_file_scope_asks_the_storage_size_question_instead() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：两句按「有没有初值」分，限定不算豁免，每一枚声明符各一笔
    for (src, want) in [
        ("void v;", vec!["storage size of ‘v’ isn’t known"]),
        (
            "void v, w;",
            vec![
                "storage size of ‘v’ isn’t known",
                "storage size of ‘w’ isn’t known",
            ],
        ),
        (
            "void v; void w;",
            vec![
                "storage size of ‘v’ isn’t known",
                "storage size of ‘w’ isn’t known",
            ],
        ),
        ("const void cv;", vec!["storage size of ‘cv’ isn’t known"]),
        ("volatile void vv;", vec!["storage size of ‘vv’ isn’t known"]),
        ("void v __attribute__((aligned(8)));", vec!["storage size of ‘v’ isn’t known"]),
        ("void v __asm__(\"sym\");", vec!["storage size of ‘v’ isn’t known"]),
        ("void vi = 0;", vec!["variable ‘vi’ has initializer but incomplete type"]),
        ("const void cx = 3;", vec!["variable ‘cx’ has initializer but incomplete type"]),
        (
            "void va = 0, vb = 1;",
            vec![
                "variable ‘va’ has initializer but incomplete type",
                "variable ‘vb’ has initializer but incomplete type",
            ],
        ),
    ] {
        assert_eq!(errs(src), want, "D712 [那两句]: 这一形要交 gcc 那一句、且只交那一句: {src}");
    }

    // 二本：合账那一格（同一枚名的两枚暂定定义在 gcc 那里是一枚 decl）
    for (src, want, why) in [
        (
            "void v; void v; void w;",
            vec![
                "storage size of ‘v’ isn’t known",
                "storage size of ‘w’ isn’t known",
            ],
            "一枚名只一笔，另一枚名照旧",
        ),
        (
            "void w; void v; void v;",
            vec![
                "storage size of ‘w’ isn’t known",
                "storage size of ‘v’ isn’t known",
            ],
            "合账不换序（先出现的先交）",
        ),
        (
            "void v; extern void v; void w;",
            vec![
                "storage size of ‘v’ isn’t known",
                "storage size of ‘w’ isn’t known",
            ],
            "extern 那一臂不记账，但这一名仍只一笔",
        ),
    ] {
        assert_eq!(errs(src), want, "D712 [合账]: {why}: {src}");
    }

    // 二本另半：延迟那一格 —— 本枚 TU 里已有别的错就整格不问（实测五形）
    for (src, want, why) in [
        (
            "static void sv; void v;",
            vec!["variable or field ‘sv’ declared void"],
            "`D710` 那一问先交了句 ⇒ 「大小不知」整格不问",
        ),
        (
            "void v; static void sw;",
            vec!["variable or field ‘sw’ declared void"],
            "顺序反过来也一样（那一格看的是整枚 TU）",
        ),
        (
            "int main(void){ void z; return 0; } void v;",
            vec!["variable or field ‘z’ declared void"],
            "块作用域那一臂的句也算「已经有别的错」",
        ),
        (
            "void v; int main(void){ void z; return 0; }",
            vec!["variable or field ‘z’ declared void"],
            "后面的错也吞前面的账",
        ),
        (
            "void vi = 0; void v;",
            vec!["variable ‘vi’ has initializer but incomplete type"],
            "带初值那一句当场就问 ⇒ 后面那笔「大小不知」被吞",
        ),
        (
            "void vi = 0, vj;",
            vec!["variable ‘vi’ has initializer but incomplete type"],
            "同一条声明里也是「有别的错就不交」",
        ),
    ] {
        assert_eq!(errs(src), want, "D712 [延迟那一格]: {why}: {src}");
    }

    // 三本（过拒检查）：gcc 收的形一枚不许新拒
    let d712_ok: [(&str, Vec<&str>); 8] = [
        ("extern void ev;", vec![]),
        ("void gf(void);", vec![]),
        ("void (*gp)(void);", vec![]),
        ("void *p;", vec![]),
        ("struct S { int a; } s;", vec![]),
        ("int gvar;", vec![]),
        ("void v; struct S { int a; };", vec!["storage size of ‘v’ isn’t known"]),
        ("int main(void){ return 0; }", vec![]),
    ];
    for (src, want) in d712_ok {
        assert_eq!(errs(src), want, "D712: 这一形的答案不许换: {src}");
    }

    // 四本（恢复面）：交完句不许把 `= 0`/`__asm__(...)` 吐回说明符圈
    //（修前实测 V2/V5/V10/V11 各多两三句 `expected type, got …`）
    for src in [
        "void vi = 0;",
        "void vi = 0, vj;",
        "void va = 0, vb = 1;",
        "void v __asm__(\"sym\");",
        "void v = {0};",
    ] {
        let got = errs(src);
        assert!(
            !got.iter().any(|m| m.starts_with("expected type")),
            "D712: 声明符要读完，不许留散架的 token: {src} ⇒ {got:?}"
        );
    }

    // 落点：那两句落在**两位**上（「大小不知」指名字、带初值指声明起点）
    for (src, code, cols) in [
        ("void v;", "E0045", vec![6u32]),
        ("void v, w;", "E0045", vec![6u32, 9u32]),
        ("void v; void v; void w;", "E0045", vec![14u32, 22u32]),
        ("void w; void v; void v;", "E0045", vec![6u32, 22u32]),
        ("void vi = 0;", "E0046", vec![1u32]),
        ("void va = 0, vb = 1;", "E0046", vec![1u32, 1u32]),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let got: Vec<u32> = diags
            .iter()
            .filter(|d| d.code == code)
            .map(|d| d.span.col)
            .collect();
        assert_eq!(got, cols, "D712: {code} 的落点要按 gcc 同位: {src}");
    }

    // 已知残差两格（界外各另有其主，按实测钉住、不许读成「已收」）：
    // · `void v = {0};` gcc 在那一句之后还交 `invalid initializer` ⇒ 界外 `D715`
    assert_eq!(
        errs("void v = {0};"),
        vec!["variable ‘v’ has initializer but incomplete type".to_string()],
        "D715: gcc 还多交 `invalid initializer`（初始化器那一族）⇒ 界外残差仍在"
    );
    // · 不完整**类**对象那一族（红线：gcc `rc=1`、曾 `rc=0` 且落产物）已归 `D692`
    //   —— 两本账分坐两处，但同一句抄本；这一枚不许退回静默。
    assert_eq!(
        errs("struct S; struct S x;"),
        vec!["storage size of ‘x’ isn’t known".to_string()],
        "D692: 变量位上的不完整类型已有人问 ⇒ 不许退回 `rc=0` 落产物"
    );
    // · `extern void ar[];` 的 `declaration of ‘ar’ as array of voids` 归 🔴 `D343`
    assert!(errs("extern void ar[];").is_empty(), "D343: array of voids 那一问仍没人答");
}

/// `D712` 形状件：两句各一份抄本、一座一位读者，且「大小不知」那一句**不许多位交**
/// —— 它住在 `program` 末尾那一格，判据是「本枚 TU 里没有别的错」。
/// 腿 Y1 = 把延迟那一格写成当场交 ⇒ 二本后六形各多一句；
/// 腿 Y2 = 合账那一格改成追加 ⇒ 二本前三形多一句且落点错；
/// 腿 Y3 = 带初值那一臂不读初值 ⇒ 四本散架（多 `expected type` 句）。
#[test]
fn d712_two_sentences_two_landing_sites_and_the_deferred_one_is_asked_once() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only
            .matches("storage size of ‘{}’ isn’t known")
            .count(),
        1,
        "D712: 「大小不知」那份抄本只许一处"
    );
    assert_eq!(
        code_only
            .matches("variable ‘{}’ has initializer but incomplete type")
            .count(),
        1,
        "D712: 「带初值的 incomplete type」那份抄本只许一处"
    );
    assert_eq!(
        code_only.matches("Self::storage_size_unknown_msg(").count(),
        1,
        "D712: 那一句的抄本只许一处（交句统一走 `push_storage_size_diag`，`D692` 那本账同走一座）"
    );
    assert_eq!(
        code_only.matches("Self::init_incomplete_msg(").count(),
        1,
        "D712: 另一句也只许一位读者（声明符那一圈）"
    );
    assert_eq!(code_only.matches("\"E0045\"").count(), 1, "D712: 一枚码一处分配");
    assert_eq!(code_only.matches("\"E0046\"").count(), 1, "D712: 另一枚码也一处分配");
    // 旧的自造句不许留下来（一句都不许多交）
    assert_eq!(
        code_only
            .matches("variable declared with void type")
            .count(),
        0,
        "D712: 自造那一句已撤 —— gcc 不说这一句"
    );
    // 延迟那一格的判据：整枚 TU 没有别的错才交
    assert_eq!(
        code_only
            .matches("fn has_error_diag(&self) -> bool {")
            .count(),
        1,
        "D712: 「有别的错就不交」那道门只许一座"
    );
    assert_eq!(
        code_only.matches("if !self.has_error_diag() {").count(),
        1,
        "D712: 那一座只许一位读者（`program` 末尾那一格）"
    );
    // 合账那一格：换落点不换顺序（find + 覆盖，不是 push）
    let compact = compact_source(&code_only);
    let seat = compact
        .find("fnpush_storage_size_pending")
        .expect("D712: 合账那一座");
    let body = &compact[seat..seat + 600];
    assert!(
        body.contains("matchself.d712_storage_pending.iter_mut().find(|(n,_)|*n==name){"),
        "D712: 同一枚名必须先在账里查一遍（实测 R1/R2 只一句）"
    );
    assert!(body.contains("Some(old)=>old.1=sp,"), "D712: 已记过名就把落点换成**最后一枚**");
    // 住处那一格：带初值那一句在声明符那一圈**当场交**，「大小不知」那一句只在
    // 记账处留一笔、由 `program` 在**解析循环之后**才交。
    assert_eq!(
        code_only.matches("self.push_storage_size_pending(").count(),
        1,
        "D712: 记账只许一处（声明符那一圈），那一格不许当场交句"
    );
    let prog = code_only
        .split("pub fn program(&mut self) -> (Program, Vec<Diagnostic>) {")
        .nth(1)
        .expect("D712: 交句那一格住在 `program`")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    let loop_at = prog
        .find("match self.parse_decl()")
        .expect("D712: 解析循环（先跑完）");
    let flush_at = prog
        .find("let d712_pending = std::mem::take(&mut self.d712_storage_pending);")
        .expect("D712: 延迟交句那一格（后交）");
    assert!(loop_at < flush_at, "D712: 「大小不知」必须排在整枚 TU 解析完之后才交");
    assert!(
        flush_at
            < prog
                .find("if !self.has_error_diag() {")
                .expect("D712: 那一格就在 take 之后"),
        "D712: 那道门管的是 D712 自己的账（`D692` 那本账另有一道、不带这一格）"
    );
}

/// `D692` 行为件：变量位上的「大小折不出来」。
/// gcc 把这一问分在**两趟**里：数组那一格在声明符圈当场问（元素句，与成员位 `D706` 同座），
/// 标量那一格在 `finish_decl`
///（[gcc/c/c-decl.cc:5971](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L5971)）—— 块作用域当场，
/// 文件作用域挂在 `incomplete_record_decls` 上推到本枚 TU 末尾
///（[gcc/c/c-parser.cc:2016](file:///root/gcc-15.3.0/gcc/c/c-parser.cc#L2016)），
///「后面补得上 tag 就当没问」那一格才成立。
/// 实测 `.work_tmp/st_d692/b/c1.sh`（全列尺 + `rc` + 是否落产物，同一把尺在两棵树上各跑一遍）：
/// 修前 **23 形红线**（gcc `rc=1` 而本站 `rc=0` 且写出 `.o`）+ 6 形同侧不同问
/// ⇒ 修后 **43 SAME**。判据六格按实测划：①标量臂每一枚声明符各一笔；②带初值那两句的
/// 次序（当场句在前、大小句排末尾）；③延迟那一格（补得上就当没问，`static` 也一样）；
/// ④数组那一格**只交元素句**、不交大小句；⑤与 `D712` 分两本账（各一道门：`D712` 那本带
///「有别的错就不交」，`D692` 那本不带）；⑥`extern` 无初值不问、带初值就变成定义 ⇒ 照问。
#[test]
fn d692_incomplete_class_object_asks_the_storage_size_question_in_gcc_s_two_passes() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：标量那一臂（struct/union/enum/typedef 各一，`static` 与块作用域都在射程内）
    for (src, want) in [
        ("struct S; struct S x;", vec!["storage size of ‘x’ isn’t known"]),
        ("union U; union U v;", vec!["storage size of ‘v’ isn’t known"]),
        ("enum E; enum E e;", vec!["storage size of ‘e’ isn’t known"]),
        ("typedef struct T TT; TT t;", vec!["storage size of ‘t’ isn’t known"]),
        ("struct S; struct S *p, q;", vec!["storage size of ‘q’ isn’t known"]),
        ("static struct S sx;", vec!["storage size of ‘sx’ isn’t known"]),
        (
            "int main(void){ struct S x; return 0; }",
            vec!["storage size of ‘x’ isn’t known"],
        ),
        (
            "int main(void){ static struct S x; return 0; }",
            vec!["storage size of ‘x’ isn’t known"],
        ),
        (
            "struct S x, y;",
            vec![
                "storage size of ‘x’ isn’t known",
                "storage size of ‘y’ isn’t known",
            ],
        ),
        (
            "struct S x; struct T y;",
            vec![
                "storage size of ‘x’ isn’t known",
                "storage size of ‘y’ isn’t known",
            ],
        ),
    ] {
        assert_eq!(errs(src), want, "D692 [标量那一臂]: {src}");
    }

    // 二本：带初值那两句 —— 当场那句在前、大小那句排末尾（实测 P9/P10/P11/P13）
    for (src, want) in [
        (
            "struct S; struct S x = { 0 };",
            vec![
                "variable ‘x’ has initializer but incomplete type",
                "storage size of ‘x’ isn’t known",
            ],
        ),
        (
            "struct S; static struct S sx = { 0 };",
            vec![
                "variable ‘sx’ has initializer but incomplete type",
                "storage size of ‘sx’ isn’t known",
            ],
        ),
        (
            "struct S; int main(void){ struct S x = {0}; return 0; }",
            vec![
                "variable ‘x’ has initializer but incomplete type",
                "storage size of ‘x’ isn’t known",
            ],
        ),
        (
            "struct S; extern struct S ex2 = {0};",
            vec![
                "variable ‘ex2’ has initializer but incomplete type",
                "storage size of ‘ex2’ isn’t known",
            ],
        ),
        // 六本另半：`extern` 且**无初值**那一臂不问（声明不是定义，没有大小要折）
        ("struct S; extern struct S ex;", vec![]),
    ] {
        assert_eq!(errs(src), want, "D692 [带初值那两句]: {src}");
    }

    // 三本：延迟那一格 —— 后面补得上 tag 就当没问（实测 R1..R5，两侧同收）
    for src in [
        "struct S x; struct S { int a; };",
        "enum E e; enum E { A };",
        "union U u; union U { int a; };",
        "static struct S sx; struct S { int a; };",
        "struct S; struct S s2; struct S { int a; };",
    ] {
        assert!(errs(src).is_empty(), "D692 [延迟那一格]: 补得上就当没问: {src}");
    }

    // 四本：数组那一格只交**元素句**（大小句与带初值那句都不交，实测 A1..A6 + T7）
    for (src, want) in [
        (
            "struct S; struct S a[2];",
            vec!["array type has incomplete element type ‘struct S’"],
        ),
        (
            "struct S; struct S ar[2], *p;",
            vec!["array type has incomplete element type ‘struct S’"],
        ),
        (
            "union U; union U arr[3];",
            vec!["array type has incomplete element type ‘union U’"],
        ),
        ("enum E; enum E ev[2];", vec!["array type has incomplete element type ‘enum E’"]),
        (
            "struct S; struct S (*fp)[3];",
            vec!["array type has incomplete element type ‘struct S’"],
        ),
        (
            "struct S; struct S a[2] = {0};",
            vec!["array type has incomplete element type ‘struct S’"],
        ),
        // 指针的数组那一格两枚都不问（数组的元素是指针，指针有大小）
        ("struct S; struct S *ap[2];", vec![]),
    ] {
        assert_eq!(errs(src), want, "D692 [数组那一格]: {src}");
    }

    // 五本：句序与两本账分账（实测 T1/T2/T6 + X1/X2/T5）
    for (src, want) in [
        (
            "void vi = 0; struct S x;",
            vec![
                "variable ‘vi’ has initializer but incomplete type",
                "storage size of ‘x’ isn’t known",
            ],
        ),
        (
            "int main(void){ struct S x; void z; return 0; }",
            vec![
                "storage size of ‘x’ isn’t known",
                "variable or field ‘z’ declared void",
            ],
        ),
        (
            "struct S; struct S x[1]; struct T y;",
            vec![
                "array type has incomplete element type ‘struct S’",
                "storage size of ‘y’ isn’t known",
            ],
        ),
        // 两本账同场：gcc 只交类对象那一枚 ⇒ `D712` 那本被「有别的错就不交」挡掉；
        // 反过来 `void` 在前也一样（修前这两枚点错了对象：交的是 ‘v’ 不是 ‘x’）
        ("void v; struct S x;", vec!["storage size of ‘x’ isn’t known"]),
        ("struct S x; void v;", vec!["storage size of ‘x’ isn’t known"]),
    ] {
        assert_eq!(errs(src), want, "D692 [句序 / 两本账]: {src}");
    }

    // 六本（过拒检查）：gcc 收的形一枚不许新拒
    for src in [
        "struct S; struct S *p;",
        "struct S f(void);",
        "struct S { int a; } s;",
        "int main(void){ struct S { int a; } x; return 0; }",
        "struct S; void f(struct S *p);",
        "int arr[2];",
        "struct S; struct S *link(struct S *a);",
        "struct S; struct S { int a; } s;",
    ] {
        assert!(errs(src).is_empty(), "D692: 这一形的答案不许换: {src}");
    }

    // 末格：落点。大小那一句指**声明符名**（与 gcc 同位），元素那一句指类型起点。
    for (src, code, cols) in [
        ("struct S; struct S x;", "E0045", vec![20u32]),
        ("struct S; struct S *p, q;", "E0045", vec![24u32]),
        ("static struct S sx;", "E0045", vec![17u32]),
        ("struct S x; struct T y;", "E0045", vec![10u32, 22u32]),
        ("struct S; struct S x = { 0 };", "E0045", vec![20u32]),
        ("struct S; struct S x[1]; struct T y;", "E0045", vec![35u32]),
        ("struct S; struct S a[2];", "E0037", vec![20u32]),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let got: Vec<u32> = diags
            .iter()
            .filter(|d| d.code == code)
            .map(|d| d.span.col)
            .collect();
        assert_eq!(got, cols, "D692: {code} 的落点要按 gcc 同位: {src}");
    }

    // 已知残差：带初值那一句在**带 tag 的声明**上 gcc 指 tag 名（实测 `1:18`），
    // 本站仍指声明起点（`1:11`）⇒ 界外 `D716`，按实测钉住、不许读成「已收」。
    let (_, diags) = super::parse(b"struct S; struct S x = { 0 };", "t.c");
    let init_col = diags
        .iter()
        .find(|d| d.code == "E0046")
        .map(|d| d.span.col)
        .unwrap_or(0);
    assert_eq!(
        init_col, 11,
        "D716: 「带初值的 incomplete type」那一句的落点归 tag 名（gcc 1:18），本站还在 1:11"
    );
}

/// `D692` 形状件：那一问只许**一座**读者、声明符的三臂各一笔；两句都复用已有的那座
///（元素句走成员位 `D706` 那一座、大小句走 `D712` 那一座）⇒ 一枚码一份抄本不许有第二份。
/// 腿按实测读（`.work_tmp/st_d692/b/leg_K*.log`）：
/// 腿 K1 = 撤座内「元素那句交完就回」那一枚 `return;` ⇒ **只咬形状件**（大小那一问的判据本来
/// 不钻 `Array` ⇒ 行为上是冗余的；形状件把它钉成结构格，防的是判据以后学着钻数组）；
/// 腿 K2 = 撤掉延迟挂账、改成当场交 ⇒ 两件都咬（三本五形各多一句、五本的句序也错）；
/// 腿 K3 = 回问前不重新折类型 ⇒ 两件都咬（R1..R5 由收变拒）；
/// 腿 K4 = 撤掉座内元素那一问 ⇒ 咬四件（本站两件 + `D685`/`D706` 的读者计数格）。
#[test]
fn d692_one_seat_three_reader_arms_and_both_sentences_reuse_existing_shops() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    // 一座 + 三臂（普通臂、数组臂、括号声明符臂）
    assert_eq!(
        code_only.matches("fn ask_object_storage_size(").count(),
        1,
        "D692: 那一问只许一座"
    );
    assert_eq!(
        code_only.matches("self.ask_object_storage_size(").count(),
        3,
        "D692: 声明符的三臂各一笔，第四臂（void 那一臂）不归这一问"
    );
    // 两句各复用已有的那座 ⇒ 抄本与码都不许多一份
    assert_eq!(
        code_only
            .matches("storage size of ‘{}’ isn’t known")
            .count(),
        1,
        "D692: 大小那句的抄本只许一处（`D712` 与本座共用）"
    );
    assert_eq!(
        code_only
            .matches("array type has incomplete element type ‘{}’")
            .count(),
        1,
        "D692: 元素那句的抄本只许一处（成员位 `D706` 与本座共用）"
    );
    assert_eq!(code_only.matches("\"E0045\"").count(), 1, "D692: 一枚码一处分配");
    assert_eq!(
            code_only.matches("self.push_storage_size_diag(").count(),
            4,
            "D692: 块作用域当场一笔 + 两本账各一笔 + 🟢 `D866` 的 `static` 那一面（同一座、同一枚码，不另立抄本）"
        );
    // 🟢 `D869` 站改钉（改钉留痕）：本句的读者多了 🟢 `D869` 的发射座 `d869_flush_ask` 那一枚
    //（**复用同一座、同一份抄本、同一枚码** ⇒ 抄本与码两处仍各一枚）。数字从机器尺现算
    //（`.work_tmp/st_d869/diag/counts.py`，剥注释 + 只取 `#[cfg(test)]` 之前），凭据
    // `.work_tmp/st_d869/gate_d869_run.log` 第 2 步（修前 5 钉 / 现量 6）。
    assert_eq!(
        code_only
            .matches("self.push_incomplete_element_diag(")
            .count(),
        6,
        "D692: 元素那一句六位读者（成员位 + 变量位 + 🔴 `D861` 的 `sizeof (struct Q [2])`\
            + 🔴 `D880` 站的形参两臂：退化之前那一臂与形参表那臂，实测 `struct S a[2]` 退化后与\
            `struct S *a` 同形 ⇒ 只在退化之后问会漏（`.work_tmp/st_d880/gcc3_gnu23.log` 五形）；\
            该形 gcc 只交这一句、不叠尺寸句 ⇒ 复用同一座，抄本与码都不许多一份；\
            🟢 `D869` 站那第六位读者是本座在 `d869_flush_ask` 里那一枚（多维空括号那一族的主句））"
    );
    // 座内的三格：元素那一问在前且**问完就回**（数组那一格只交元素句）
    let seat = code_only
        .split("fn ask_object_storage_size(")
        .nth(1)
        .expect("D692: 那一问的一座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    let elem_at = seat
        .find("self.incomplete_array_element(ty)")
        .expect("D692: 元素那一问在座内");
    let size_at = seat
        .find("self.incomplete_tag_type(ty)")
        .expect("D692: 大小那一问在座内");
    assert!(
        elem_at < size_at,
        "D692: 数组那一格按 gcc 只交元素句 ⇒ 元素问在前、问到就回，不再折大小"
    );
    let between = &seat[elem_at..size_at];
    assert!(between.contains("return;"), "D692: 元素那句交完就回（不许同场再交大小句）");
    for absent in ["d712_storage_pending", "has_error_diag"] {
        assert!(!seat.contains(absent), "D692: 这一本账不归 `D712` 那本、也不带那道门: {absent}");
    }
    // 文件作用域那一臂挂账、块作用域那一臂当场（两臂分开是那一格「补得上就当没问」的前提）
    let compact_seat = compact_source(seat);
    assert!(
        seat.contains("if self.in_function {")
            && compact_seat.contains("self.d692_storage_pending.push("),
        "D692: 块作用域当场、文件作用域挂账"
    );
    // 回问那一格：先按登记表重新折类型，再问大小；且排在 `D712` 的 take 之前、
    // 不带 `has_error_diag` 那道门。
    let prog = code_only
        .split("pub fn program(&mut self) -> (Program, Vec<Diagnostic>) {")
        .nth(1)
        .expect("D692: 回问那一格住在 `program`")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    let d692_at = prog
        .find("let d692_pending = std::mem::take(&mut self.d692_storage_pending);")
        .expect("D692: 末尾那一本账");
    let re_at = prog
        .find("let latest = self.resolve_type_latest(&ty);")
        .expect("D692: 回问前重新折类型");
    let d712_at = prog
        .find("let d712_pending = std::mem::take(&mut self.d712_storage_pending);")
        .expect("D712: 另一本账");
    assert!(
        d692_at < re_at && re_at < d712_at,
        "D692: 回问那一格排在 `D712` 之前、且必须重新折类型（否则 R1..R5 由收变拒）"
    );
}

/// `D709` 行为件：成员位那两句（元素句与字段完整性句）的**落点**。
/// 修前两句统一落在「这一枚成员的开头」⇒ 同一说明符带两枚声明符时**同码同列同文**，
/// 被发射器 `dedup_diags`（按 码/文件/行/列/长/文本 去重）合掉一句。
/// 实测 `.work_tmp/st_d709/b/c1.sh`（**带落点的那把尺**：`(行:列, 报文)` 序列逐位对齐）：
/// 修前 **9 形被合掉一句**（`A1`/`A2`/`A4`/`A5`/`A6`/`A7`/`A8`/`B1`/`B4` ⇒ 两句同码同列同文）
/// + **6 形句子齐但整族异位**（`A3`/`B2`/`B3`/`C1`/`C2`/`C3`）+ 17 形逐位同
/// ⇒ 修后 **32 形逐位同（0 缺句 / 0 异位 / 0 红线）**。
/// 判据五格：①每一枚声明符各交一句、落点各指**本枚声明符的名字**；
/// ②字段完整性那一句同一条路（`D685` 那一族曾经整体异位，因为它的尺不比列）；
/// ③同场别的问不许被挪位的句子挤掉或换序（元素句仍坐位域句之前）；
/// ④已经按名字落点的那几族（`D711`/`D691`/`D694`/`D710`/`D693`/`D692`）一枚不许退；
/// ⑤无名那一枚走保底（整条例起点）—— 那一枚在 gcc 那里先撞语法错，本站不越界去问。
#[test]
fn d709_member_sentences_land_on_their_own_declarator() {
    let hits = |src: &str, code: &str| -> Vec<(u32, u32, String)> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.code == code)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    // 一本：元素句 —— 一枚声明符一句、落点各指自己的名字（`E0037` 那一枚码）
    for (src, cols) in [
        ("struct S; struct T { struct S a[2], b[2]; };", vec![(1u32, 31u32), (1, 37)]),
        (
            "struct S; struct T { struct S a[2], b[2], c[3]; };",
            vec![(1, 31), (1, 37), (1, 43)],
        ),
        ("struct S; struct T { struct S a[2]; };", vec![(1, 31)]),
        ("union U; struct T { union U x[2], y[2]; };", vec![(1, 29), (1, 35)]),
        ("enum E; struct T { enum E p[2], q[2]; };", vec![(1, 27), (1, 33)]),
        ("struct S; union T { struct S a[2], b[2]; };", vec![(1, 30), (1, 36)]),
        (
            // 括号声明符那一臂（`(*f)[2]`）：名字在括号里，落点也必须在括号里
            "struct S; struct T { struct S (*f)[2], (*g)[3]; };",
            vec![(1, 33), (1, 42)],
        ),
        ("struct S; struct T { struct S a[2], b[2]; int k; };", vec![(1, 31), (1, 37)]),
        (
            // 两条声明各带自己的声明符 ⇒ 三句，落点跨条
            "struct S; struct T { struct S a[2], b[2]; struct S c[2]; };",
            vec![(1, 31), (1, 37), (1, 52)],
        ),
    ] {
        let got: Vec<(u32, u32)> = hits(src, "E0037")
            .into_iter()
            .map(|(l, c, _)| (l, c))
            .collect();
        assert_eq!(got, cols, "D709 [元素句一枚一笔]: {src}");
    }
    // 二本：字段完整性那一句走同一条路（`D685` 那一族修前整族异位，尺不比列读不出来）
    for (src, cols) in [
        ("struct S; struct T { struct S x; };", vec![(1u32, 31u32)]),
        ("struct S; struct T { struct S x, y; };", vec![(1, 31), (1, 34)]),
        ("enum E; struct T { enum E a, b; };", vec![(1, 27), (1, 30)]),
        (
            // 同一说明符里两枚**不同**的问各归各的一笔
            "struct S; struct T { struct S a[2], b; };",
            vec![(1, 31), (1, 37)],
        ),
    ] {
        let got: Vec<(u32, u32)> = hits(src, "E0037")
            .into_iter()
            .map(|(l, c, _)| (l, c))
            .collect();
        assert_eq!(got, cols, "D709 [字段完整性那一族]: {src}");
    }
    // 三本：同场别的问 —— 挪位不许挤掉句子，也不许换序（元素句仍坐位域句之前）
    for (src, code, want) in [
        (
            "struct S; struct T { struct S a[2] : 3, b[2] : 3; };",
            "E0037",
            vec![(1u32, 31u32), (1, 41)],
        ),
        (
            "struct S; struct T { struct S a[2] : 3, b[2] : 3; };",
            "E0040",
            vec![(1, 31), (1, 41)],
        ),
    ] {
        let got: Vec<(u32, u32)> = hits(src, code)
            .into_iter()
            .map(|(l, c, _)| (l, c))
            .collect();
        assert_eq!(got, want, "D709 [同场问序]: {src} {code}");
    }
    // 四本：已经按名字落点的那几族一枚不许退（实测逐位抄自 `b/c1.sh` 的 D/E/G/H/I 四本）
    for (src, code, want) in [
        ("struct T { int a; int a; };", "E0044", vec![(1u32, 23u32)]),
        ("struct T { int a, a; };", "E0044", vec![(1, 19)]),
        ("struct T { int a; int a; int a; };", "E0044", vec![(1, 23), (1, 30)]),
        ("struct T { float f : 3, g : 3; };", "E0040", vec![(1, 18), (1, 25)]),
        ("struct T { void v : 3, w : 3; };", "E0040", vec![(1, 17), (1, 24)]),
        ("struct T { int a[]; int b; };", "E0039", vec![(1u32, 16u32)]),
        ("struct T { void f(void), k(void); };", "E0042", vec![(1, 17), (1, 26)]),
        ("struct T { void v, w; };", "E0043", vec![(1, 17), (1, 20)]),
    ] {
        let got: Vec<(u32, u32)> = hits(src, code)
            .into_iter()
            .map(|(l, c, _)| (l, c))
            .collect();
        assert_eq!(got, want, "D709: 那一族的落点不许被本站挪: {src} {code}");
    }
    // 变量位那一族（`D692`）本就来自主声明符圈，一并钉住不许漂
    for (src, code, want) in [
        ("struct S; struct S a[2], b[2];", "E0037", vec![(1u32, 20u32), (1, 26)]),
        ("struct S; struct S x, y;", "E0045", vec![(1, 20), (1, 23)]),
        ("struct S; struct S *p, q;", "E0045", vec![(1, 24)]),
    ] {
        let got: Vec<(u32, u32)> = hits(src, code)
            .into_iter()
            .map(|(l, c, _)| (l, c))
            .collect();
        assert_eq!(got, want, "D709: 变量位那一族的落点不许被本站挪: {src} {code}");
    }
    // 五本（过拒控制）：gcc 收的形一枚不许新拒
    for src in [
        "struct T { int a[2], b[2]; };",
        "struct S; struct T { struct S *p, *q; };",
        "struct T { int a : 3, b : 4; float f; };",
        "struct S; struct T { struct S *link, *next; };",
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let errs: Vec<String> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect();
        assert!(errs.is_empty(), "D709: 这一形两侧同收: {src} ⇒ {errs:?}");
    }
    // 末格：句子文本本身不许改（只动落点）—— 元素句点 tag、字段句点声明符名
    let one = hits("struct S; struct T { struct S a[2], b[2]; };", "E0037");
    assert_eq!(
        one.iter().map(|(_, _, m)| m.as_str()).collect::<Vec<_>>(),
        vec![
            "array type has incomplete element type ‘struct S’",
            "array type has incomplete element type ‘struct S’"
        ],
        "D709: 两枚声明符各一句、文本逐字同（合掉才是 bug）"
    );
}

/// `D709` 形状件：成员位那两句的落点只许取**本枚声明符的名字**，整条例那一枚只剩保底。
/// 腿 L1 = 落点退回整条例起点 ⇒ 一本前七形少句（同码同列同文被合）、`D685`/`D700` 的落点格退；
/// 腿 L2 = 撤掉括号声明符那一臂的名字登记 ⇒ `A7` 一形少一句；
/// 腿 L3 = 把字段完整性那一句改回 `member_sp` ⇒ 二本四形异位（`D685` 的 span 牙咬）。
#[test]
fn d709_member_landing_is_the_declarator_name_with_only_one_fallback() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    // 那一枚 span 只有一座取法，且保底只剩一处
    assert_eq!(
        code_only.matches("let d709_sp = self").count(),
        1,
        "D709: 成员位的落点只许一处取法"
    );
    assert_eq!(
        code_only
            .matches(".unwrap_or_else(|| member_sp.clone())")
            .count(),
        1,
        "D709: 整条例起点只剩保底那一格"
    );
    // 🟢 `D869` 站改钉（改钉留痕）：成员位那一族多读了一次 `d709_sp` —— 🟢 `D869` 的伴句发射
    //（`self.d869_flush_ask(&nm, &d709_sp)`）**照本座已经取好的落点**，没有另取 span（本行第一钉
    // `let d709_sp = self` 仍恰一枚 ⇒ 落点取法一座未动）。数字从机器尺现算（同上），现量 3。
    assert_eq!(
            code_only.matches("&d709_sp").count() + code_only.matches("d709_sp.clone()").count(),
            3,
            "D709: 两句（元素 + 字段完整性）各读一次，第三句不许顺路改；🟢 `D869` 的伴句读同一枚 span ⇒ 按实数重落"
        );
    // 名字登记那一格：三臂都要登记（普通臂、函数那一臂、括号里的名字）
    assert_eq!(
        code_only
            .matches("self.field_name_span = Some(self.cur.span.clone());")
            .count(),
        3,
        "D709: 声明符名字的落点三臂各登记一次（漏一臂 ⇒ 那一臂的句子退回整条例起点）"
    );
    // 取 span 必须排在声明符折完之后（折之前读不到名字），且在元素句读它之前
    let decl_at = code_only
        .find("self.parse_field_declarator(spec.clone())")
        .expect("D709: 声明符那一圈");
    let sp_at = code_only
        .find("let d709_sp = self")
        .expect("D709: 取落点那一格");
    let elem_at = code_only
        .find("self.push_incomplete_element_diag(&tag, &d709_sp);")
        .expect("D709: 元素句读这一枚 span");
    assert!(
        decl_at < sp_at && sp_at < elem_at,
        "D709: 落点在声明符折完之后取、元素句在读它之前定"
    );
    // 发射器那一座不许当修法：去重键里加声明符只会掩盖落点错 ⇒ 键保持原样
    let diag = include_str!("../../../common/diagnostics.rs");
    assert!(
        diag.contains("d.span.len,") && diag.contains("d.msg.as_str()"),
        "D709: `dedup_diags` 的键逐字未动（合句的根因由落点那一格解）"
    );
}

/// `D688` 行为件：文件作用域那条声明写了 `auto` 那一问（C23 6.7.1/9）。
/// gcc 的判据在 [`gcc/c/c-decl.cc:7166`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7166)：
/// `current_scope == file_scope` 且 `storage_class == csc_auto` ⇒
/// `error_at (loc, "file-scope declaration of %qE specifies %<auto%>", name)`，
/// `%qE` 是**这一枚声明符** ⇒ 一枚声明符各一句、落点指名字。
/// 实测 `.work_tmp/st_d688/b/c3.sh`（**带落点的那把尺** + `rc` + 是否落产物，**72 形**，
/// 其中撞车那一族 15 形 × 两档方言）：修前 **16 形红线**（gcc `rc=1` 不落产物，
/// 本站 `rc=0` 且写出 `.o`）⇒ 修后 **35 形逐位同**，余下 37 形全部数得出归属
/// （相容表那两句的落点 `D720` 二十四枚、`register` 那一问 `D719` 六枚、
/// C23 那一臂读不下 `D722` 三枚、implicit-int `D721` 两枚、
/// 「有初值」那一句的落点 `D717` 一枚、C23 推导臂缺初值 `D718` 一枚）。
/// 判据七格：①每一枚声明符各一笔且指名字；②**推导位那一格不问**（C23 `auto y = 1;` 两侧同收）；
/// ③**函数定义那一格不问**（gcc 在那一臂交的是 warning `function definition declared ‘auto’`）；
/// ④**块作用域不问**；⑤问的是**幸存的那枚 storage class**（`gnu11` 撞过仍问、`gnu2x` 的推导位
/// 被占住就不问、`auto auto` 那枚重复照问 ⇒ 不是「撞没撞」）；⑥三档方言同一句同位；
/// ⑦`void` 那一臂问得到，而那一臂的大小那一问由 `D712` 自己的门挡（腿 M6 量过：多抄一层门
/// 行为不变 ⇒ 不许两把门挡同一问）。
#[test]
fn d688_file_scope_auto_asks_once_per_declarator_on_the_name() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    let auto_of = |src: &str| -> Vec<String> {
        errs(src)
            .into_iter()
            .filter(|m| m.starts_with("file-scope declaration of"))
            .collect()
    };
    let auto_at = |src: &str| -> Vec<u32> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.code == "E0047")
            .map(|d| d.span.col)
            .collect()
    };
    // 一本：那一问本身 —— 一枚声明符一句，句尾点的是**这一枚**的名字
    for (src, want) in [
        ("auto int y;", vec!["file-scope declaration of ‘y’ specifies ‘auto’"]),
        (
            "auto int y, z;",
            vec![
                "file-scope declaration of ‘y’ specifies ‘auto’",
                "file-scope declaration of ‘z’ specifies ‘auto’",
            ],
        ),
        ("auto int arr[2];", vec!["file-scope declaration of ‘arr’ specifies ‘auto’"]),
        ("auto void f(void);", vec!["file-scope declaration of ‘f’ specifies ‘auto’"]),
        ("auto int (*fp)(void);", vec!["file-scope declaration of ‘fp’ specifies ‘auto’"]),
        ("const auto int c;", vec!["file-scope declaration of ‘c’ specifies ‘auto’"]),
        ("auto unsigned long v;", vec!["file-scope declaration of ‘v’ specifies ‘auto’"]),
        (
            "auto struct S { int a; } s;",
            vec!["file-scope declaration of ‘s’ specifies ‘auto’"],
        ),
    ] {
        assert_eq!(errs(src), want, "D688 [那一问本身]: {src}");
    }
    // 二本：推导那一格不问 —— C23 的 `auto` 后面没吃类型 ⇒ gcc 那一臂不是 csc_auto
    let c23 = super::ParseOptions {
        is_c23: true,
        ..Default::default()
    };
    for (src, want) in [
        ("auto y = 1;", vec![]),
        ("auto s = \"x\";", vec![]),
        ("auto int q = 1;", vec!["file-scope declaration of ‘q’ specifies ‘auto’"]),
    ] {
        let (_, diags) = super::parse_with_opts(src.as_bytes(), "t.c", c23.clone());
        let got: Vec<String> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect();
        assert_eq!(
            got,
            want.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            "D688 [推导那一格]: {src}"
        );
    }
    // 三本：函数定义那一格不问 —— gcc 在 `start_function` 交的是 warning（`rc=0`）
    for src in ["auto int f(void){ return 1; }", "auto void f(void) { }"] {
        assert!(
            errs(src).is_empty(),
            "D688 [定义那一格]: gcc 交 warning ⇒ 本站一句都不许多交: {src}"
        );
    }
    // 四本：块作用域不问 —— C23 6.7.1/9 只管文件作用域
    for src in [
        "int main(void){ auto int q = 1; return q; }",
        "int main(void){ auto int q; return q; }",
        "static int buf[4]; int main(void){ auto int *b = buf; return *b; }",
        "void f(void){ auto int x = 1; (void)x; }",
    ] {
        assert!(auto_of(src).is_empty(), "D688 [块作用域那一臂]: 一句都不许多交: {src}");
    }
    // 五本：撞车那一族 —— 判据是**幸存的那枚 storage class**，不是「撞没撞」。
    // gcc 在两枚不同从不覆盖已记下那一枚（`c-decl.cc:13178` 那一格没有写回），
    // 而 C23 那一档里先写的 `auto` 还站在**推导位**（`c-decl.cc:12063`：类型到达时
    // 已占那一格的 storage class / thread / constexpr 三种都不折成 `csc_auto`）
    // ⇒ 同一形在两档方言里的答案可以相反（实测 `.work_tmp/st_d688/b/c3.sh` 的 K 本 30 形）。
    let auto_of_opts = |src: &str, opts: super::ParseOptions| -> Vec<String> {
        let (_, diags) = super::parse_with_opts(src.as_bytes(), "t.c", opts);
        diags
            .iter()
            .filter(|d| d.code == "E0047")
            .map(|d| d.msg.clone())
            .collect()
    };
    let ask1 = |n: &str| -> Vec<String> {
        vec![format!(
            "file-scope declaration of ‘{}’ specifies ‘auto’",
            n
        )]
    };
    for (src, g11, g2x) in [
        // 先写 auto ⇒ 那一枚幸存 ⇒ 照问（后写的那枚被 gcc 撤掉，不问的是反方向）
        ("auto extern int x;", ask1("x"), vec![]),
        ("auto register int r;", ask1("r"), vec![]),
        ("auto static int x;", ask1("x"), vec![]),
        ("auto typedef int T;", ask1("T"), vec![]),
        ("auto _Thread_local int x;", ask1("x"), vec![]),
        ("auto __thread int x;", ask1("x"), vec![]),
        // 先写别的 ⇒ 那一枚不空 ⇒ 不问（两档同）
        ("extern auto int w;", vec![], vec![]),
        ("static auto int z;", vec![], vec![]),
        ("register auto int y;", vec![], vec![]),
        ("typedef auto int T2;", vec![], vec![]),
        // thread 不占 storage class 的名额 ⇒ C23 那一档才看得出它是推导位
        ("_Thread_local auto int x;", ask1("x"), vec![]),
        // 不占那一格的几枚 ⇒ 两档都照问
        ("auto auto int d;", ask1("d"), ask1("d")),
        ("auto inline void f(void);", ask1("f"), ask1("f")),
        ("auto _Complex double x;", ask1("x"), ask1("x")),
        ("auto _Atomic int x;", ask1("x"), ask1("x")),
    ] {
        assert_eq!(
            auto_of_opts(src, super::ParseOptions::default()),
            g11,
            "D688 [幸存那一格] gnu11: {src}"
        );
        assert_eq!(
            auto_of_opts(
                src,
                super::ParseOptions {
                    is_c23: true,
                    ..Default::default()
                }
            ),
            g2x,
            "D688 [幸存那一格] gnu2x: {src}"
        );
    }
    assert_eq!(
        errs("auto static inline void k(void);"),
        vec![
            "multiple storage classes in declaration specifiers",
            "file-scope declaration of ‘k’ specifies ‘auto’",
        ],
        "D688 [幸存那一格]: 先写的 auto 幸存 ⇒ 相容表那一句之外照交本句（gcc 同两句）"
    );
    assert_eq!(
        errs("auto auto int d;"),
        vec![
            "duplicate ‘auto’",
            "file-scope declaration of ‘d’ specifies ‘auto’",
        ],
        "D688 [重复仍问]: gcc 交 `duplicate ‘auto’` 之后照交本句"
    );
    // 六本：`void` 那一臂 —— 问得到，且本句一交，`D712` 那本账的「大小」那一格自己就不交了
    //（那一格的门是「本枚 diags 里有没有错」，实测腿 N6 撤掉再多一层也不许多交一句）
    assert_eq!(
        errs("auto void v;"),
        vec!["file-scope declaration of ‘v’ specifies ‘auto’"],
        "D688 [void 那一臂]: gcc 只交本句 ⇒ 大小那一句（`D712` 的账）被它自己的门挡下"
    );
    assert_eq!(
        errs("auto void v, w;"),
        vec![
            "file-scope declaration of ‘v’ specifies ‘auto’",
            "file-scope declaration of ‘w’ specifies ‘auto’",
        ],
        "D688 [void 两枚声明符]: 两句本句、零句大小"
    );
    assert_eq!(
        errs("auto void v = 1;"),
        vec![
            "file-scope declaration of ‘v’ specifies ‘auto’",
            "variable ‘v’ has initializer but incomplete type",
        ],
        "D688 [void 带初值]: 挡的是大小那一问, 「有初值」那一句照交"
    );
    assert_eq!(
        errs("static auto void v;"),
        vec![
            "multiple storage classes in declaration specifiers",
            "variable or field ‘v’ declared void",
        ],
        "D688 [撞过 + void]: 本句不问 ⇒ 那一臂的 `declared void` 照交（`D710` 的账）"
    );
    // 七本：句序与同场问 —— 本句在声明符那一圈当场交，大小那一问排 TU 末尾
    assert_eq!(
        errs("struct S; auto struct S x;"),
        vec![
            "file-scope declaration of ‘x’ specifies ‘auto’",
            "storage size of ‘x’ isn’t known",
        ],
        "D688 [与 D692 同场]: 本句在前（声明符圈）、大小句在末（`D692` 那本账）"
    );
    assert_eq!(
        errs("struct S; auto struct S arr[2];"),
        vec![
            "file-scope declaration of ‘arr’ specifies ‘auto’",
            "array type has incomplete element type ‘struct S’",
        ],
        "D688 [与 D685 同场]: 数组那一臂只多本句一句"
    );
    // 八本（过拒控制）：gcc 收的形一枚不许新拒
    for src in [
        "int y;",
        "static int s; int main(void){ auto int q = 1; return q + s; }",
        "auto int f(void){ return 1; }",
        "int main(void){ return 0; }",
        "static void g(void); void g(void){}",
        "void g(auto int n);",
    ] {
        assert!(auto_of(src).is_empty(), "D688: 这一形不许交本句: {src}");
    }
    // 九本：三档方言同一问（gcc c89/gnu17/gnu23 三档逐字同位同）
    for src in ["auto int y;", "auto int y, z;"] {
        assert!(!auto_of(src).is_empty(), "D688: 方言不换这一问: {src}");
    }
    // 末格：落点指**本枚声明符的名字**（含括号里那一枚），与 gcc 逐位同
    for (src, cols) in [
        ("auto int y;", vec![10u32]),
        ("auto int y, z;", vec![10u32, 13u32]),
        ("auto int arr[2];", vec![10u32]),
        ("auto int q = 1;", vec![10u32]),
        ("auto void f(void);", vec![11u32]),
        ("auto int (*fp)(void);", vec![12u32]),
        ("const auto int c;", vec![16u32]),
        ("auto unsigned long v;", vec![20u32]),
        ("auto struct S { int a; } s;", vec![26u32]),
        ("auto auto int d;", vec![15u32]),
        ("auto void v;", vec![11u32]),
        ("auto void v, w;", vec![11u32, 14u32]),
    ] {
        assert_eq!(auto_at(src), cols, "D688: E0047 的落点要按 gcc 同位: {src}");
    }
    // 已知残差三格（界外各另有其主，按实测钉住、不许读成「已收」）：
    // · C23 推导臂缺初值 ⇒ gcc 交 `‘auto’ requires an initialized data declaration` ⇒ 🟢 `D718`
    //（本站登记这一格时是静默 + 落产物；`D718` 站落地后这一格改向钉成「由推导位那座答、且只那一句」，
    //  读数见 `.work_tmp/st_d718/b/post3_c1.log`。非 C23 那一档 `auto x;` 交的仍是本句，见上面那一本）
    let (_, d718_diags) = super::parse_with_opts(
        b"auto x;",
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    let d718_errs: Vec<String> = d718_diags
        .iter()
        .filter(|d| d.sev == crate::diagnostics::Severity::Error)
        .map(|d| d.msg.clone())
        .collect();
    assert_eq!(
        d718_errs,
        vec!["‘auto’ requires an initialized data declaration".to_string()],
        "D718: C23 那一臂的「要有初值」已由推导位那座答（本站不许再抢、也不许多交一句）"
    );
    assert_eq!(
        d718_diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect::<Vec<(u32, u32)>>(),
        vec![(1, 1)],
        "D718: 那一问的落点是整串说明符的起点，不是本枚声明符的名字"
    );
    // · 文件作用域 `register` ⇒ gcc 交 `register name not specified for ‘r’` ⇒ **已由 `D719` 站收**
    //（本站登记这一格时是静默 + 落产物，那一站的读数见 `.work_tmp/st_d719/b/pre_c2.log`）
    assert_eq!(
        errs("register int r;"),
        vec!["register name not specified for ‘r’".to_string()],
        "D719: register 那一问现在由 `D719` 那座答（本站不许把它吞回静默）"
    );
    // · C23 档里 `auto` 后面吃 thread 拼写 ⇒ 本站交的是**别家**那一句 ⇒ ⚪ `D722`
    //（`D718` 站之前的读数是「连读都读不下」E0002；那一枚 `auto` 站在推导位之后，本族的猜测表
    //  仍没答「类型到达」那一格 ⇒ 抢位的那一句换成了 `D718` 那一句。同一形在 `gnu11` 本站照问，
    //  见五本。两侧 `rc=1` 不落产物 ⇒ 同侧不同句、非红线）
    let (_, d722_diags) = super::parse_with_opts(
        b"auto _Thread_local int x;",
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    let d722_errs: Vec<String> = d722_diags
        .iter()
        .filter(|d| d.sev == crate::diagnostics::Severity::Error)
        .map(|d| d.msg.clone())
        .collect();
    assert_eq!(
            d722_errs,
            vec!["‘auto’ requires an initialized data declaration".to_string()],
            "D722: 那一形仍没人答「`_Thread_local` 与 `auto` 同串」这一问（实测 `target/release/dcc` ⇒ 交的是 `D718` 那一句在 1:1，gcc 交 `‘_Thread_local’ used with ‘auto’` 在同一位）"
        );
}

/// `D688` 形状件：那一问只许一座读者、八臂各一笔（对象三臂 + `void` 一臂 + 函数四臂），
/// 一枚码一份抄本，且**门的全部条件都住在座里**（调用方只交名字与落点）。
/// 腿 N1 = 撤座里「`written` 那一格」⇒ 二本前两形由收变拒 + 五本 gnu2x 三形多一句；
/// 腿 N2 = 撤座里「幸存的那枚必须是 auto」⇒ 五本那四形「先写别的」各多一句（过拒真程序）；
/// 腿 N3 = 撤 C23 那一臂的 `sc_follows`（只留 `slot_taken`）⇒ 五本 gnu2x 那三形多一句；
/// 腿 N4 = 撤函数四臂的读者 ⇒ `auto void f(void);` 一形退回静默；
/// 腿 N5 = 撤 `void` 那一臂的读者 ⇒ 六本三形退回「大小句」而少本句；
/// 腿 N6 = 撤座里 `is_func_body` 那一格 ⇒ 三本两形各多一句（gcc 在那里只交 warning）。
#[test]
fn d688_one_seat_eight_reader_arms_and_every_gate_lives_in_the_seat() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("fn ask_file_scope_auto(").count(), 1, "D688: 那一问只许一座");
    // 改钉留痕（🔴 `D1007` 第二臂收口那一轮）：函数定义收尾多一臂 ⇒ 八枚改九枚。
    // 那一枚是 `d1007_finish_group_def`（组参数表 + `{` 的函数定义），真读**同一座**
    // `ask_file_scope_auto`，没另立一问。
    assert_eq!(
        code_only.matches("self.ask_file_scope_auto(").count(),
        9,
        "D688: 对象三臂 + void 一臂 + 函数四臂 + 🔴 `D1007` 组定义一臂各一笔（少一臂就有一形静默）"
    );
    assert_eq!(code_only.matches("\"E0047\"").count(), 1, "D688: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("file-scope declaration of ‘{}’ specifies ‘auto’")
            .count(),
        1,
        "D688: 那份措辞只许一处抄本"
    );
    // 一枚旗：只有「这一枚 `auto` 折成了 storage class」写 true；推导位那一臂**什么都不写**
    //（一枚判据一枚旗 ⇒ 第二枚 `d688_auto_deduced` 按实测从不独立起作用，腿 N2 量过）
    assert_eq!(
            code_only.matches("self.d688_auto_written = true;").count(),
            3,
            "D688: `auto` 折成 storage class 的三臂（非 C23 / C23 且那一格还空着 / 🔴 `D937` 之后那一圈走同一判据）"
        );
    assert_eq!(
        code_only.matches("d688_auto_deduced").count(),
        0,
        "D688: 不许留第二枚同判据的旗（`!written` 那一格已覆盖推导位两臂）"
    );
    // C23 那一臂的两格按 gcc 的「类型到达才折」划：后随的 storage class 与已记下的占位
    let c23 = code_only
        .split("let sc_follows = matches!(")
        .nth(1)
        .expect("D688: C23 那一臂的推导位那一格")
        .split("self.note_storage_class(\"auto\", &sp);")
        .next()
        .unwrap_or("");
    for needle in [
        "TokKind::KwStatic | TokKind::KwExtern | TokKind::KwRegister",
        "self.spec_storage_run.seen != Some(SpecStorageClass::Auto)",
        "self.spec_storage_run.thread.is_some()",
        "if !(sc_follows || slot_taken) {",
    ] {
        assert!(c23.contains(needle), "D688: C23 那一臂少了这一格: {needle}");
    }
    // 座里的门：作用域 / 定义 / written / 推导位 / 幸存的那枚必须是 auto
    let seat = code_only
        .split("fn ask_file_scope_auto(")
        .nth(1)
        .expect("D688: 那一问的一座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    for needle in [
        "self.in_function",
        "is_func_body",
        "!self.d688_auto_written",
        "self.spec_storage_run.seen != Some(SpecStorageClass::Auto)",
    ] {
        assert!(seat.contains(needle), "D688: 座里少了这一格判据: {needle}");
    }
    // 「撞过就不问」那一枚旗不许留下来：判据只有一枚（幸存的那枚）
    assert_eq!(
        code_only.matches("conflicted").count(),
        0,
        "D688: 不许留第二把门（实测 `gnu11` 的 `auto _Thread_local int x;` 撞过仍问）"
    );
    // void 那一臂只交句子：挡大小那一问的门住在 `D712` 自己的交句那一格里，不许再抄一层
    assert_eq!(
        code_only.matches("d688_void_asked").count(),
        0,
        "D688: 大小那一问的挡只许有一把（腿 N6 量过：多写一层行为不变 ⇒ 纯冗余）"
    );
    // 函数四臂里只有「原型」两臂读 `body.is_some()`，定义两臂写死 true
    // 🔴 `D817` 站改钉（留痕）：`2 → 4` —— 🟢 `D817` 在同样那两臂上各加了一枚读者
    // （`d817_ask_nested_fn`，形状本钉它两处），它的实参串与本钉同形 ⇒ 本钉按实数宽到四枚；
    // 本枚判据未动：`D688` 自己那一问仍只有**原型两臂**读 `body`（另两臂写死 `true`）。
    assert_eq!(
        code_only
            .matches("&name_for_decl.name, &sp, body.is_some()")
            .count(),
        4,
        "D688: 那两臂的初/次原型按 body 判（另两枚是 🟢 `D817` 的读者）"
    );
    // 改钉留痕（🔴 `D1007` 第二臂收口那一轮）：`d1007_finish_group_def` 也走函数定义
    // 那一臂 ⇒ 二枚改三枚（同一座 `ask_file_scope_auto`，没另立一问）。
    assert_eq!(
        code_only.matches("&name.name, &sp, true").count(),
        3,
        "D688: 定义那三臂写死不问（gcc 的 `start_function` 不调 `check_auto_storage_class`）"
    );
}

/// `D719` 行为件：文件作用域那条声明写了 `register` 那三问（C23 6.7.1/6）。
/// 三句住三处，本站按同一分档（实测 `.work_tmp/st_d719/b/c2.sh`，**带落点的尺** + `rc`
/// + 是否落产物，44 形）：
/// ①**对象位**那一句 `register name not specified for ‘x’` 出自**输出期**
///（[`gcc/varasm.cc:1515`](file:///root/gcc-15.3.0/gcc/varasm.cc#L1515)）⇒ 本站挂 TU 末尾、
/// 排在 `D692`/`D712` 两本之后，一枚声明符一句、落点指名字；
/// ②**函数原型**那一句 `invalid storage class for function ‘f’`
///（[`…/c-decl.cc:8133`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L8133)）、
/// ③**函数定义**那一句 `function definition declared ‘register’`（`…:7098`，**不点名**）。
/// 判据六格：①**块作用域不问**；②**本枚声明符带 `register asm` 绑定就豁免**（`D710`
/// 的 `declared void` 那一臂也豁免得动，且豁免是**逐枚声明符**、不整条）；
/// ③门读的是**幸存的那枚** storage class（与 `D688` 同一格：`register static` 幸存 register
/// ⇒ 两句齐，`static register` 不幸存 ⇒ 只交相容表那一句；`register register` 是重复 ⇒ 照问）；
/// ④函数位**不读** asm 绑定（实测 `register int f(void) __asm__("rax");` 仍交本句）；
/// ⑤三档方言同一句同位；⑥不许过拒（gcc 收的 `register` 块作用域形一枚都不许多交）。
/// 修前 **15 形红线**（gcc `rc=1` 不落产物、本站 `rc=0` 且写出 `.o`）⇒ 修后 **37 形逐位同**，
/// 余下 7 形数得出归属：`D720` 四枚异位（相容表那一句）、`D723` 两枚同侧不同句
///（`invalid register name` 的措辞）、`D722` 一枚（C23 推导位那一格读不到幸存）。
#[test]
fn d719_file_scope_register_asks_three_sentences_per_declarator() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    let at = |src: &str| -> Vec<u32> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.code == "E0048")
            .map(|d| d.span.col)
            .collect()
    };
    let reg = |n: &str| -> String { format!("register name not specified for ‘{}’", n) };
    let bad_fn = |n: &str| -> String { format!("invalid storage class for function ‘{}’", n) };
    // 一本：对象位那一问 —— 一枚声明符各一句、点自己的名字
    for (src, want) in [
        ("register int r;", vec![reg("r")]),
        ("register int r, s;", vec![reg("r"), reg("s")]),
        ("register char *p;", vec![reg("p")]),
        ("register int r = 1;", vec![reg("r")]),
        ("register struct S { int a; } s;", vec![reg("s")]),
        ("register int arr[2];", vec![reg("arr")]),
        ("register int (*fp)(void);", vec![reg("fp")]),
        // 拼写顺序不换这一问（`long register lr;` 与 `register long lr;` 同问）
        ("long register lr;", vec![reg("lr")]),
    ] {
        assert_eq!(errs(src), want, "D719 [对象位那一问]: {src}");
    }
    // 二本：函数位两句（原型点名、定义不点名）
    for (src, want) in [
        ("register int f(void);", vec![bad_fn("f")]),
        ("register void g(void);", vec![bad_fn("g")]),
        ("register inline void q(void);", vec![bad_fn("q")]),
        ("int main(void){ return 0; } register int f(void);", vec![bad_fn("f")]),
        (
            "register int f(void){ return 1; }",
            vec!["function definition declared ‘register’".to_string()],
        ),
        // 函数位**不读** asm 绑定那一格（实测 gcc 照交本句）
        ("register int f(void) __asm__(\"rax\");", vec![bad_fn("f")]),
        // 定义那两条另路（返回指针 / K&R）各读各的读者 —— 腿 P5 的牙
        (
            "register int (*fp(void))(void) { return 0; }",
            vec!["function definition declared ‘register’".to_string()],
        ),
        (
            "register int f(x) int x; { return x; }",
            vec!["function definition declared ‘register’".to_string()],
        ),
    ] {
        assert_eq!(errs(src), want, "D719 [函数位]: {src}");
    }
    // 三本：块作用域不问（`register` 在那里合法 ⇒ 一句都不许多交）
    for src in [
        "int main(void){ register int r = 1; return r; }",
        "void f(void){ register int r; (void)r; }",
        "int main(void){ register int r __asm__(\"rax\"); return r; }",
        "void f(void){ register int r; register int s; (void)r; (void)s; }",
    ] {
        assert!(errs(src).is_empty(), "D719 [块作用域那一臂]: {src}");
    }
    // 四本：`register asm` 绑定那一格 —— 豁免读的是**本枚声明符**，不整条
    assert!(
        errs("register int r __asm__(\"rax\");").is_empty(),
        "D719 [豁免]: 绑定上了就不问"
    );
    assert_eq!(
        errs("register int r, s __asm__(\"rax\");"),
        vec![reg("r")],
        "D719 [逐枚豁免]: 绑定在 `s` 那一枚 ⇒ 只问 `r`"
    );
    assert_eq!(
        errs("register int r __asm__(\"rax\"), s;"),
        vec![reg("s")],
        "D719 [逐枚豁免]: 绑定在 `r` 那一枚 ⇒ 只问 `s`"
    );
    assert_eq!(
        errs("register void v __asm__(\"rax\");"),
        vec!["variable or field ‘v’ declared void"],
        "D719 [豁免 + D710 同场]: `declared void` 那一臂也读同一格"
    );
    // 五本：同场两句与句序 —— 本句出自输出期 ⇒ 排在解析期那几本**之后**
    assert_eq!(
        errs("register void v;"),
        vec!["variable or field ‘v’ declared void".to_string(), reg("v"),],
        "D719 [与 D710 同场]: 两句同位、本句在后"
    );
    assert_eq!(
        errs("struct S; register struct S x;"),
        vec!["storage size of ‘x’ isn’t known".to_string(), reg("x"),],
        "D719 [与 D692 同场]: 大小那一句挂 TU 末尾在前，本句在后"
    );
    assert_eq!(
        errs("register int r; register int s;"),
        vec![reg("r"), reg("s")],
        "D719 [句序]: 两条声明各一句、按写下序"
    );
    assert_eq!(
        errs("struct S; register struct S x; register int r;"),
        vec![
            "storage size of ‘x’ isn’t known".to_string(),
            reg("x"),
            reg("r"),
        ],
        "D719 [句序]: 大小一句在前、本句两枚在后（输出期那一本）"
    );
    // 六本：门读**幸存的那枚** storage class（与 `D688` 同一格判据）
    assert_eq!(
        errs("register static int a;"),
        vec![
            "multiple storage classes in declaration specifiers".to_string(),
            reg("a"),
        ],
        "D719 [幸存]: 先写的 register 幸存 ⇒ 两句齐"
    );
    assert_eq!(
        errs("register extern int c;"),
        vec![
            "multiple storage classes in declaration specifiers".to_string(),
            reg("c"),
        ],
        "D719 [幸存]: 同上，`extern` 那一枚被撤"
    );
    assert_eq!(
        errs("register register int b;"),
        vec!["duplicate ‘register’".to_string(), reg("b")],
        "D719 [重复仍问]: `duplicate` 不撤幸存"
    );
    for src in ["static register int a;", "extern register int b;"] {
        assert_eq!(
            errs(src),
            vec!["multiple storage classes in declaration specifiers".to_string()],
            "D719 [不幸存就不问]: {src}"
        );
    }
    // 七本（过拒控制）：gcc 收的形一枚不许新拒
    for src in [
        "int r;",
        "static int s;",
        "void f(register int x);",
        "void f(register int x){ (void)x; }",
        "int main(void){ register int q = 3; return q; }",
        "static int plain __asm__(\"lbl\");",
    ] {
        assert!(
            errs(src).is_empty(),
            "D719: 这一形不许交任何错（本站曾因读**重置后**的账多交一句）: {src}"
        );
    }
    // 末格：落点指**本枚声明符的名字**（定义那一句除外 —— gcc 不点名也指名字）
    for (src, cols) in [
        ("register int r;", vec![14u32]),
        ("register int r, s;", vec![14u32, 17u32]),
        ("register char *p;", vec![16u32]),
        ("long register lr;", vec![15u32]),
        ("register struct S { int a; } s;", vec![30u32]),
        ("register int arr[2];", vec![14u32]),
        ("register int (*fp)(void);", vec![16u32]),
        ("register void v;", vec![15u32]),
        ("register int f(void);", vec![14u32]),
        ("register void g(void);", vec![15u32]),
        ("register int f(void){ return 1; }", vec![14u32]),
        ("register int (*fp(void))(void) { return 0; }", vec![16u32]),
        ("register int f(x) int x; { return x; }", vec![14u32]),
        ("struct S; register struct S x; register int r;", vec![29u32, 45u32]),
    ] {
        assert_eq!(at(src), cols, "D719: E0048 的落点要按 gcc 同位: {src}");
    }
    // 已知残差三格（界外各另有其主，按实测钉住、不许读成「已收」）：
    // · `register int r __asm__("r3");` ⇒ gcc `invalid register name for ‘r’`，本站同一句
    //   多一段 `: 'r3'` 且用直引号 ⇒ ⚪ `D723`（本站只借那一格做豁免，不动它的措辞）
    //   那一句出自 `src/codegen/shared/homes.rs` 那一座（语法层一句不交 ⇒ 本站只借它做豁免）
    assert!(
        errs("register int r __asm__(\"r3\");").is_empty(),
        "D723: 语法层那一句仍没有（管线那一句的措辞与 gcc 不同）"
    );
    // · C23 那一档 `auto register int r;` ⇒ 幸存应是 register（gcc 两句），本站把推导位那一枚
    //   `auto` 记成了幸存 ⇒ ⚪ `D722`
    assert!(
        !errs("auto register int r;").iter().any(|x| *x == reg("r")),
        "D722: 推导位那一格没让 register 幸存 ⇒ 本句仍交不出"
    );
}

/// `D719` 形状件：那一问只许一座读者、九臂各一笔（对象三臂 + `void` 两臂 + 函数四臂 ⇒ 九笔），
/// 一枚码三份字面，且**幸存的那一枚要读本条声明的快照**。
/// 腿 P1 = 撤座里「幸存的那枚必须是 register」⇒ **每一枚**文件作用域函数定义都凭空挨
/// 一句 `function definition declared ‘register’`（实测二本该形多一句）；
/// 腿 P2 = 撤「块作用域不问」⇒ 三本四形各多一句；
/// 腿 P3 = 撤豁免那一格 ⇒ 四本四形由收变拒；
/// 腿 P4 = 撤函数原型那两臂的读者 ⇒ 二本 `register int f(void);` 退回静默（红线）；
/// 腿 P5 = 撤函数定义那两臂（返回指针 / K&R）的读者 ⇒ 二本新补的两形退回静默（红线）；
/// 腿 P6 = 把挂 TU 末尾改成当场交 ⇒ 五本「与 D692 同场」那一形句序反过来；
/// 腿 P7 = 把读快照改回读 `spec_storage_run` ⇒ 三本 `int main(void){ register int r = 1; … }`
/// 凭空多一句（正是本站修前真实存在的那一枚过拒）。
#[test]
fn d719_one_seat_nine_readers_and_the_survivor_is_read_from_the_declaration_itself() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn ask_file_scope_register(").count(),
        1,
        "D719: 那一问只许一座"
    );
    // 改钉留痕（🔴 `D1007` 第二臂收口那一轮）：函数定义收尾多一臂 ⇒ 九枚改十枚。
    // 那一枚是 `d1007_finish_group_def`（组参数表 + `{` 的函数定义），真读**同一座**
    // `ask_file_scope_register`，没另立一问。
    assert_eq!(
            code_only.matches("self.ask_file_scope_register(").count(),
            10,
            "D719: 对象三臂 + `void` 两臂 + 函数四臂 + 🔴 `D1007` 组定义一臂各一笔（少一臂就有一形静默）"
        );
    // `D808` 站改判：TLS 那一圈贴函数时交的是**同一句** `invalid storage class for function`，
    // 因此共用 `E0048` 这枚码（一句一族，不许为同一句话再开一枚号）⇒ 三处分配变四处。
    // 🔴 `D927` 站再改判：块作用域里给函数写 `static`/`register` 交的还是**同一句** ⇒ 同一座位里的
    // 第四枚发射臂 ⇒ 四处变五处（句面仍只许一份：下面那三条字面各钉 1 处）。
    // 🔴 `D817` 站再改钉（留痕）：`5 → 6` —— 块作用域那一臂按实数分两枝（`register` + **定义**
    // 交 «function definition declared ‘register’»、其余交 «invalid storage class»），两枝共用
    // `E0048` ⇒ 分配处 +1。本枚判据未动：句面仍只许一份，且那一问仍只有一座。
    assert_eq!(
        code_only.matches("\"E0048\"").count(),
        6,
        "D719: 一枚码六处分配（函数两臂各一 + 块作用域那一臂的两枝 + 末尾那两本），句面只许一份"
    );
    for lit in [
        "register name not specified for ‘{}’",
        "invalid storage class for function ‘{}’",
        "function definition declared ‘register’",
    ] {
        assert_eq!(code_only.matches(lit).count(), 1, "D719: 那份措辞只许一处抄本: {lit}");
    }
    // 座读的是本条声明的快照，不是 self 上那本会被体内声明重置的账
    let seat = code_only
        .split("fn ask_file_scope_register(")
        .nth(1)
        .expect("D719: 那一问的一座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    for needle in [
        "storage.survivor != Some(SpecStorageClass::Register)",
        "self.in_function",
        "has_reg_asm",
        "self.d719_register_pending",
        "RegisterDeclSite::FuncProto",
        "RegisterDeclSite::FuncDef",
    ] {
        assert!(seat.contains(needle), "D719: 座里少了这一格判据: {needle}");
    }
    assert!(
        !seat.contains("self.spec_storage_run.seen"),
        "D719: 座不许直接读那本会被函数体内声明重置的账（实测过拒）"
    );
    // 快照只许在收口抄一次
    assert_eq!(
        code_only
            .matches("self.decl_storage.survivor = self.spec_storage_run.seen;")
            .count(),
        1,
        "D719: 幸存那一枚的快照只许在记账收口抄一次"
    );
    // 一本账：只许挂一次、只在 `D692`/`D712` 两本之后交
    assert_eq!(
        code_only.matches("self.d719_register_pending").count(),
        2,
        "D719: 挂账一处 + 末尾取账一处"
    );
    let flush = code_only
        .find("let d719_pending = std::mem::take(&mut self.d719_register_pending);")
        .expect("D719: 末尾那一本");
    let after_d692 = code_only
        .find("let d692_pending = std::mem::take(&mut self.d692_storage_pending);")
        .expect("D719: D692 那一本");
    let after_d712 = code_only
        .find("let d712_pending = std::mem::take(&mut self.d712_storage_pending);")
        .expect("D719: D712 那一本");
    assert!(
        flush > after_d692 && flush > after_d712,
        "D719: 本句出自输出期 ⇒ 必须排在解析期那两本之后（实测句序）"
    );
    // 豁免读的是本枚声明符：四臂各读各的那一枚
    for needle in [
        "d719_arr_asm",
        "d719_paren_asm",
        "d719_void_asm",
        "d719_void_asm2",
        "attrs.register_name.is_some(),",
    ] {
        assert!(code_only.contains(needle), "D719: 少了这一臂的 asm 绑定那一格: {needle}");
    }
    // 函数那四臂不许读 asm（实测 `register int f(void) __asm__("rax");` 照交本句）
    // 改钉留痕（🔴 `D1007` 第二臂收口那一轮）：`d1007_finish_group_def` 也走函数定义
    // 那一臂 ⇒ 二枚改三枚（同一座 `ask_file_scope_register`，没另立一问）。
    assert_eq!(
        count_source_tokens(&code_only, "RegisterDeclSite::FuncDef, false, storage"),
        3,
        "D719: 定义那三臂写死不豁免"
    );
}

/// `D711` 行为件：同名成员那一问的**射程**与**句序**。
/// 一本 = 那一问本身（struct/union/位域/函数/void/不完整/柔性/块作用域各形，句序按实测）；
/// 二本 = 名册那三格（撞过就抹名、匿名内层并账、光 tag 那一枚不在册）；
/// 三本 = 过拒检查；末格 = 落点（gcc 点**名字**那一枚，不是声明符起点）。
#[test]
fn d711_duplicate_member_is_asked_once_per_colliding_declarator() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    // 一本：那一问本身 + 它后面那句都不许挤掉前面的句子
    for (src, want) in [
        ("struct S { int a; int a; };", vec!["duplicate member ‘a’"]),
        ("struct S { int a, a; };", vec!["duplicate member ‘a’"]),
        (
            "struct S { int a; int a; int a; };",
            vec!["duplicate member ‘a’", "duplicate member ‘a’"],
        ),
        ("struct S { int a; char *a; };", vec!["duplicate member ‘a’"]),
        ("union U { int a; float a; };", vec!["duplicate member ‘a’"]),
        ("struct S { int a : 1; int a : 2; };", vec!["duplicate member ‘a’"]),
        // 位域那一族先问完（gcc 的 `check_bitfield_type_and_width` 在成员位），重复在体位
        (
            "struct S { int a : 33; int a : 33; };",
            vec![
                "width of ‘a’ exceeds its type",
                "width of ‘a’ exceeds its type",
                "duplicate member ‘a’",
            ],
        ),
        // 与 `D694`/`D710`/`D685` 同场：成员句全排在体句之前
        (
            "struct T { void f (void); void f (void); };",
            vec![
                "field ‘f’ declared as a function",
                "field ‘f’ declared as a function",
                "duplicate member ‘f’",
            ],
        ),
        (
            "struct T { void v; void v; };",
            vec![
                "variable or field ‘v’ declared void",
                "variable or field ‘v’ declared void",
                "duplicate member ‘v’",
            ],
        ),
        (
            "enum E; struct S { enum E a; enum E a; };",
            vec![
                "field ‘a’ has incomplete type",
                "field ‘a’ has incomplete type",
                "duplicate member ‘a’",
            ],
        ),
        (
            "struct S { int a; int b[]; int a; };",
            vec![
                "flexible array member not at end of struct",
                "duplicate member ‘a’",
            ],
        ),
        (
            "enum F; struct S { int a; enum F f; int a; };",
            vec!["field ‘f’ has incomplete type", "duplicate member ‘a’"],
        ),
        (
            "int main(void){ struct S { int a; int a; }; return 0; }",
            vec!["duplicate member ‘a’"],
        ),
    ] {
        assert_eq!(errs(src), want, "D711 [同名成员]: 这一形要交 gcc 那几句、按那一个次序: {src}");
    }

    // 二本：名册那三格。抹名（`DECL_NAME (x) = NULL_TREE`）与「光 tag 那一枚不在册」
    // 都是**句数**判据，不是收尾装饰 —— 少一格就替 gcc 多交一句。
    for (src, want, why) in [
        // 匿名内层并账：内层的名进外层同一本账
        (
            "struct S { union { int x; }; union { int x; }; };",
            vec!["duplicate member ‘x’"],
            "两枚匿名内层的同名并进同一本账",
        ),
        (
            "struct S { struct { int a; int a; }; int a; };",
            vec!["duplicate member ‘a’", "duplicate member ‘a’"],
            "内层那一句 + 外层并账后撞内层第一枚那一名",
        ),
        // 抹名那一格：内层问过并抹掉的那一枚不许被外层再撞一次
        (
            "struct S { union { int a; int a; }; };",
            vec!["duplicate member ‘a’"],
            "单枚匿名内层：只有内层那一句，外层不并问",
        ),
        (
            "struct S { union { int a; int a; }; int z; };",
            vec!["duplicate member ‘a’"],
            "内层第二枚已抹名 ⇒ 外层并账时只剩一名在册",
        ),
        // 光 tag 那一枚成员什么也没声明 ⇒ 不在 gcc 的 fieldlist 里 ⇒ 既不并账也不占名额
        (
            "struct S { struct Q { int a; int a; }; int a; };",
            vec!["duplicate member ‘a’"],
            "带 tag 的匿名成员不并账（实测 gcc 只交内层那一句）",
        ),
        (
            "struct Q { int a, a; }; struct S { struct Q; int a; };",
            vec!["duplicate member ‘a’"],
            "引用已有 tag 的那一枚同样不并账",
        ),
        (
            "struct S { union { struct { int d; int d; }; }; int d; };",
            vec!["duplicate member ‘d’", "duplicate member ‘d’"],
            "两层匿名内层照并（gcc 的递归没有层数门）",
        ),
        // 十来枚之后走的是 gcc 的 hash 那一支：两支答案必须逐字同
        (
            "struct S { int a1,a2,a3,a4,a5,a6,a7,a8,a9,a10,a1; };",
            vec!["duplicate member ‘a1’"],
            "十一枚成员（hash 那一支）",
        ),
        (
            "struct S { int a1,a2,a3,a4,a5,a6,a7,a8,a9,a10,a11,a11; };",
            vec!["duplicate member ‘a11’"],
            "十二枚成员（hash 那一支）",
        ),
    ] {
        assert_eq!(errs(src), want, "D711 [名册那三格]: {why}: {src}");
    }

    // 三本（过拒检查）：不同名域、单枚成员、合法同名异构，一枚都不许多问
    let d711_ok: [(&str, Vec<&str>); 9] = [
        ("struct S { int a; int b; };", vec![]),
        ("struct S { struct { int a; } s; int a; };", vec![]),
        ("struct a { int a; };", vec![]),
        ("struct S { struct S *S; };", vec![]),
        ("struct A { int a; }; struct B { int a; };", vec![]),
        ("typedef int a; struct S { int a; a b; };", vec![]),
        ("struct S { struct { int a; } *p, q; };", vec![]),
        // 匿名位域那两枚没有名字 ⇒ 不入册，也不许拿空名互撞
        ("struct S { int : 1; int : 2; };", vec![]),
        ("struct S { int a; int : 1; int : 2; };", vec![]),
    ];
    for (src, want) in d711_ok {
        assert_eq!(errs(src), want, "D711: 这一形 gcc 收（过拒 = 真程序被杀）: {src}");
    }

    // 落点那一格：gcc 的指针落在**撞名的那一枚名字**上，不是声明符起点
    //（`char *a` ⇒ 指 `a` 那一枚，实测 `1:25`；逗号声明符各指自己的名字，实测 `2:22`）
    for (src, code, cols) in [
        ("struct S { int a; char *a; };", "E0044", vec![25u32]),
        ("struct T { int a, b, a; };", "E0044", vec![22u32]),
        ("struct U { int a; int a; int a; };", "E0044", vec![23u32, 30u32]),
    ] {
        let (_, diags) = super::parse(src.as_bytes(), "t.c");
        let got: Vec<u32> = diags
            .iter()
            .filter(|d| d.code == code)
            .map(|d| d.span.col)
            .collect();
        assert_eq!(got, cols, "D711: 指针要落在自己的名字上（gcc 同位）: {src}");
    }
}

/// `D711` 形状件：一句措辞一份抄本、一座读者、一册三格各一处，且那一遍坐在**体末**。
/// 腿 P1 = 删「撞过就抹名」⇒ 二本第四/第五形各多一句（与 P2 打在不同形上）；
/// 腿 P2 = 删匿名内层并账 ⇒ 二本第一/第二形退回缺句；
/// 腿 P3 = 把光 tag 那一枚也并账 ⇒ 二本第四/第五形多一句；
/// 腿 P4 = 无名那一枚改记成 `Named(空名)` ⇒ 三本匿名位域两形过拒。
#[test]
fn d711_duplicate_member_has_one_wording_one_reader_and_three_ledger_cells() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let flat = code_only.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        code_only.matches("duplicate member ‘{}’").count(),
        1,
        "D711: 那句报文只许一份抄本"
    );
    assert_eq!(code_only.matches("fn duplicate_member_msg(").count(), 1, "D711: 措辞只许一座");
    assert_eq!(
        code_only.matches("Self::duplicate_member_msg(").count(),
        1,
        "D711: 只许一位读者（体末那一遍）"
    );
    assert_eq!(code_only.matches("\"E0044\"").count(), 1, "D711: 一枚新码只许一处分配");
    // 名册三格各一处：抹名、并账、无名不入册
    assert_eq!(
        flat.matches("*nm = String::new();").count(),
        1,
        "D711: 「撞过就抹名」只许一处（gcc 的 DECL_NAME (x) = NULL_TREE）"
    );
    assert_eq!(
        flat.matches("MemberNames::Anon(inner) => Self::member_names_walk(inner, htab, out)")
            .count(),
        1,
        "D711: 匿名内层并账只许一处"
    );
    assert_eq!(
        flat.matches("_ => Some(MemberNames::Nameless),").count(),
        1,
        "D711: 无名那一枚在**记账处**就折成 Nameless（匿名位域不许拿空名互撞）"
    );
    assert_eq!(
        flat.matches("MemberNames::Named(String::new(").count(),
        0,
        "D711: 不许有人拿空名入册 —— 册上的每一枚都必有名"
    );
    // 「光 tag 那一枚成员」那一格：既不并账也不占名额
    assert_eq!(
        flat.matches("Type::Struct(..) | Type::Union(..) => None,")
            .count(),
        1,
        "D711: 带 tag 的匿名成员不在 gcc 的 fieldlist 里 —— 只许这一处挡掉"
    );
    // 名册槽的账目纪律：每枚成员声明清一次、体末交出去一次、匿名那一枚取走一次
    assert_eq!(
        code_only.matches("self.member_names_slot = None;").count(),
        1,
        "D711: 名册槽每枚成员声明清一次（不许继承上一条）"
    );
    assert_eq!(
        code_only
            .matches("self.member_names_slot = Some(d711_names);")
            .count(),
        1,
        "D711: 本层名册只许在体末交出去一次"
    );
    assert_eq!(
        code_only.matches("self.member_names_slot.take()").count(),
        1,
        "D711: 取走名册只许「匿名 + 无 tag」那一处"
    );
    // 句序：体末那一遍排在成员圈（元素→位域族→void→函数→完整性→柔性）之后
    let dup_at = flat
        .find("if d711_names.len() >= 2 {")
        .expect("D711: 体末那一遍的门（gcc 的 early return）");
    for (needle, who) in [
        ("Self::incomplete_element_msg(", "D706 元素"),
        ("Self::declared_void_msg(&nm)", "D710 void"),
        ("self.field_fn_declarator.take()", "D694 函数"),
        ("let d685_hit = if should_add", "D685 完整性"),
        ("Self::flexible_not_at_end_msg()", "D693 柔性数组"),
    ] {
        let at = flat
            .find(needle)
            .unwrap_or_else(|| panic!("D711: 找不到 {who} 那一问"));
        assert!(at < dup_at, "D711: {who} 那一问必须排在体末那一遍之前");
    }
}

/// `D718` 行为件：推导位（C23 `auto` / GNU `__auto_type`）那三句。
/// gcc 的三臂同一判据 `any_auto_type_p`：声明符形状那一臂
/// [`gcc/c/c-parser.cc:2738`](file:///root/gcc-15.3.0/gcc/c/c-parser.cc#L2738)（`__auto_type`，不剥 attrs）
/// 与 `…:2746`（`auto`，剥 `cdk_attrs` 后仍须是 `cdk_id`）、没初值那一臂 `…:2946`/`…:3091`、
/// 逗号那一臂 `…:3046`。**落点是整串说明符的起点**（实测 `const auto x;` ⇒ `1:1`），
/// 与 `D688`/`D719` 的「指本枚声明符的名字」正好反向；三臂都 `return` ⇒ 判死本条声明。
/// 尺 = `.work_tmp/st_d718/b/c1..c4.sh`（带落点 + `rc` + 是否落产物，共 **108 形**）：
/// 修前 34 形那一本读 **16 红线**、44 形那一本读 **21 红线** ⇒ 修后四本合计
/// **81 逐位同 / 0 形属本站的红线**，余下 27 形全部数得出归属（⚪ `D689` 四枚、⚪ `D725`/`D726`
/// 各一枚、⚪ `D727` 六枚、⚪ `D722` 三枚、⚪ `D720`/`D721` 若干、⚪ `D723` 之外另计）。
#[test]
fn d718_deduced_auto_asks_three_sentences_at_the_specifier_start() {
    let errs = |src: &str| -> Vec<String> {
        let (_, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    let need_init = "‘auto’ requires an initialized data declaration";
    let one_decl = "‘auto’ may only be used with a single declarator";
    let plain = "‘auto’ requires a plain identifier, possibly with attributes, as declarator";
    let gnu_need_init = "‘__auto_type’ requires an initialized data declaration";
    // 一本：没初值那一臂（文件作用域与块作用域照问 —— 与 `D688` 那一问正好相反）
    for (src, want) in [
        ("auto x;", vec![need_init.to_string()]),
        ("auto x, y = 1;", vec![need_init.to_string()]),
        ("auto x __asm__(\"llx\");", vec![need_init.to_string()]),
        ("auto x __attribute__((aligned(16)));", vec![need_init.to_string()]),
        ("void f(void){ auto x; }", vec![need_init.to_string()]),
        (
            "void f(void){ auto x; auto y; }",
            vec![need_init.to_string(), need_init.to_string()],
        ),
        // 限定符**不吃**推导位（`const auto` 仍是推导位；`unsigned auto` 换问 ⇒ 见六本）
        ("const auto x;", vec![need_init.to_string()]),
        ("volatile auto x;", vec![need_init.to_string()]),
        ("_Atomic auto x;", vec![need_init.to_string()]),
        // 花括号简写那一格**不算**初值（gcc 查的是 `=` 那一枚 token，实测 `b/c5.sh` 的 L1..L4）
        ("auto x {5};", vec![need_init.to_string()]),
        ("__auto_type y {5};", vec![gnu_need_init.to_string()]),
        ("void f(void){ auto x {5}; }", vec![need_init.to_string()]),
    ] {
        assert_eq!(errs(src), want, "D718 [要有初值]: {src}");
    }
    // 二本：逗号那一臂（有初值再多跟一枚声明符 ⇒ 判死，且不看第三枚）
    for (src, want) in [
        ("auto a = 1, b = 2;", vec![one_decl.to_string()]),
        ("auto a = 1, b;", vec![one_decl.to_string()]),
        ("auto a = 1, *b = 2;", vec![one_decl.to_string()]),
        ("auto a = 1, b = 2, c = 3;", vec![one_decl.to_string()]),
        ("void f(void){ auto a = 1, b = 2; }", vec![one_decl.to_string()]),
    ] {
        assert_eq!(errs(src), want, "D718 [只能一枚声明符]: {src}");
    }
    // 三本：形状那一臂（有初值也照问 ⇒ 这一臂在初值之前）
    for (src, want) in [
        ("auto *p;", vec![plain.to_string()]),
        ("auto arr[2];", vec![plain.to_string()]),
        ("auto q[2] = {1, 2};", vec![plain.to_string()]),
        ("auto f(void);", vec![plain.to_string()]),
        ("auto (*fp)(void);", vec![plain.to_string()]),
        ("auto * volatile ptr = 0;", vec![plain.to_string()]),
        ("auto arr[] = {1, 2};", vec![plain.to_string()]),
    ] {
        assert_eq!(errs(src), want, "D718 [声明符要光名字]: {src}");
    }
    // 四本：`__auto_type` 那一族（同一座、两句换 token、形状那一臂**不认** attrs）
    let gnu_plain = "‘__auto_type’ requires a plain identifier as declarator";
    for (src, want) in [
        ("__auto_type x;", vec![gnu_need_init.to_string()]),
        (
            "__auto_type x = 1, y = 2;",
            vec!["‘__auto_type’ may only be used with a single declarator".to_string()],
        ),
        ("__auto_type f(void);", vec![gnu_plain.to_string()]),
        ("__auto_type (*q)[2];", vec![gnu_plain.to_string()]),
        ("__auto_type x __attribute__((aligned(16)));", vec![gnu_need_init.to_string()]),
    ] {
        assert_eq!(errs(src), want, "D718 [__auto_type 那一族]: {src}");
    }
    // 五本：判死之后其余问一句都不许多交 + 交完句要把本条声明**读完**
    //（少读一格就多一句 `expected type` —— 实测 `auto q[2] = {1, 2};` 只有一句）
    assert_eq!(
        errs("auto x;"),
        vec![need_init.to_string()],
        "D718 [判死就不许多问]: 大小/初值那几问都不许挤进来"
    );
    // 改钉留痕（🟢 `D863` 站）：这一形本腿原钉「零句」，钉的是 **D718 自家**那三句不许挤进来。
    // 🟢 `D863` 落地后多出的那一句不是 D718 的 —— 宿主 `gcc -std=gnu23` 在同一位正是
    // `error: ‘return’ with a value, in function returning void [-Wreturn-mismatch]`（实测 1:52 = 值 `x`）
    // ⇒ 本站这一句与宿主同档同位同文 ⇒ D718 那一问（推导位没被吃掉）照旧成立，本枚按实数改钉。
    assert_eq!(
        errs("void f(void){ auto x = ({ int y = 1; y; }); return x; }"),
        vec!["‘return’ with a value, in function returning void".to_string()],
        "D718 [语句表达式]: 体内的嵌套声明不许把外层的推导位吃掉（宿主那句归 🟢 `D863`）"
    );
    // 收口清旗那一格（「上一条的推导位递给下一条」）：推导位那一枚只按**这一串**记 ⇒
    // 下一条说明符里没 `auto` 时，形状那一臂一枚都不许问。数组/函数声明符是非推导位
    // 最常见的形状，正是缺清旗时会被本句吃掉的那一形。
    for src in [
        "auto x = 1; int arr[2] = {1, 2}; auto y = 2; char buf[4];",
        "__auto_type v = 1; int arr[2] = {1, 2}; int f(void);",
        "auto a = 1; struct S { int a; } s; int b[3];",
    ] {
        assert_eq!(
            errs(src),
            Vec::<String>::new(),
            "D718 [清旗]: 上一条的推导位不许递给下一条 {src}"
        );
    }
    assert_eq!(
        errs("auto x; int arr[2];"),
        vec![need_init.to_string()],
        "D718 [清旗]: 判死之后下一条照常，只交本条那一句"
    );
    // 六本：与它问同场 —— 类型说明符在前 ⇒ 换 `D688` 那一问（本站一句都不许多交）
    for (src, want) in [
        ("unsigned auto x;", vec!["file-scope declaration of ‘x’ specifies ‘auto’"]),
        ("unsigned auto x = 1;", vec!["file-scope declaration of ‘x’ specifies ‘auto’"]),
        ("signed auto x;", vec!["file-scope declaration of ‘x’ specifies ‘auto’"]),
    ] {
        assert_eq!(errs(src), want, "D718 [类型在前就换问]: {src}");
    }
    // 七本（过拒控制）：gcc 收的形一枚不许新拒
    for src in [
        "auto x = 1;",
        "auto s = \"txt\";",
        "auto __attribute__((aligned(16))) y = 1;",
        "auto x = 1; auto y = 2;",
        "void f(void){ auto a = 1; auto b = a; (void)b; }",
        "int main(void){ auto x = ({ auto y = 1; y; }); return x; }",
    ] {
        assert!(errs(src).is_empty(), "D718: 这一形不许交句: {src}");
    }
    // 末格：落点指**整串说明符的起点**（不是名字 ⇒ 与 `D688`/`D719` 反向）
    for (src, cols) in [
        ("auto x;", vec![1u32]),
        ("auto a = 1, b = 2;", vec![1u32]),
        ("auto *p;", vec![1u32]),
        ("const auto x;", vec![1u32]),
        ("__auto_type x;", vec![1u32]),
        ("void f(void){ auto x; }", vec![15u32]),
        ("void f(void){ auto a = 1, b = 2; }", vec![15u32]),
        ("int main(void){ auto s; return 0; }", vec![17u32]),
    ] {
        let (_, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        let got: Vec<u32> = diags
            .iter()
            .filter(|d| d.code == "E0049")
            .map(|d| d.span.col)
            .collect();
        assert_eq!(got, cols, "D718: E0049 的落点要按 gcc 同位: {src}");
    }
    // 已知残差六格（界外各另有其主，按实测钉住、不许读成「已收」）：
    // · `int auto x;`（storage class 写在类型之后那一臂）⇒ 这一格由 🔴 `D937` 的排水收下：
    //   实测两侧同交 `D688` 那一句在 `1:10`、只此一句、`rc=1` 不落产物
    //  （`.work_tmp/st_d937/now_forms_u_gnu23.txt`/`…_gnu89.txt` 的 `U11`，`long`/`short`/
    //   `struct`/`enum` 四形同值 ⇒ ⚪ `D727` 随之闭合）
    assert_eq!(
        errs("int auto x;"),
        vec!["file-scope declaration of ‘x’ specifies ‘auto’".to_string()],
        "D727: 类型之后那一枚 `auto` 由排水吃到 ⇒ 交 D688 那一句，gcc 同句同位"
    );
    // · `constexpr int c;` ⇒ gcc 同一句换成 ‘constexpr’（同一判据的另一半）。
    //   🔴 `D958` 站收掉那一问 ⇒ 按新现量重钉（`.work_tmp/st_d958/post_gnu23.jsonl` 的 `AC7` 同一座：
    //   一句 `‘constexpr’ requires an initialized data declaration` 落在本条声明串起点 `1:1`）。
    assert_eq!(
        errs("constexpr int c;"),
        vec!["‘constexpr’ requires an initialized data declaration".to_string()],
        "D958: 「要有初值」那一问已有人答 ⇒ 本册不许再记成空"
    );
    // · `auto x = {1};` ⇒ gcc `1:10 expected expression before ‘{’ token`、`rc=1` 不落产物 ⇒ 🟢 `D725`
    //（`D725` 站落地：那一格由推导位那一臂在 `=` 之后把 `{` 交给表达式那一圈去拒 ⇒ 本站三句之外，一句不许多交）
    assert_eq!(
        errs("auto x = {1};"),
        vec!["expected expression before ‘{’ token".to_string()],
        "D725: 推导位吃花括号初值那一格已由 `D725` 那座答"
    );
    // · `int j {5};` ⇒ gcc `expected ‘=’, ‘,’, ‘;’, ‘asm’ or ‘__attribute__’ before ‘{’ token`
    //   （本站自造了一格「C23 允许省略 `=` 的花括号简写」）⇒ ⚪ `D729`；本站在推导位那一臂
    //   已经不按那一格交句（上面补的 L1..L4），普通声明那一格仍留给它
    assert!(
        errs("int j {5};").is_empty(),
        "D729: 自造的花括号简写那一格仍没人答（普通声明位）"
    );
    // · `extern auto x = 1;` ⇒ gcc 收（推导位那一枚不进相容表），本站交 `multiple storage classes` ⇒ ⚪ `D726`
    assert!(
        errs("extern auto x = 1;")
            .iter()
            .any(|m| m == "multiple storage classes in declaration specifiers"),
        "D726: 推导位那一枚仍被记进 storage class 相容表（红线方向）"
    );
    // · `auto const x;` ⇒ gcc 问推导位那一句（限定符不吃推导位），本站的猜测表把 `const`
    //   当类型 ⇒ 那一枚 `auto` 走成 storage class ⇒ 本句交不出（另一问多交）⇒ ⚪ `D722`
    let (_, d722_diags) = super::parse_with_opts(
        "auto const x;".as_bytes(),
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    assert!(
        !d722_diags.iter().any(|d| d.code == "E0049"),
        "D722: 推导位那一臂的猜测表仍把限定符当类型 ⇒ 本句交不出"
    );
}

/// `D718` 形状件：那一问只许一座读者、四臂各一笔（形状一臂 + 初值一臂 + 逗号两臂），
/// 一枚码一份字面、三份措辞各一抄本，且**那一枚 token 是哪一族要写进旗里**。
/// 腿 Q1 = 撤形状那一臂的读者 ⇒ 三本七形退回静默（红线）；
/// 腿 Q2 = 撤初值那一臂的读者 ⇒ 一本多形退回静默（红线）；
/// 腿 Q3 = 撤逗号那一臂（两圈都撤）⇒ 二本五形退回静默（红线）；
/// 腿 Q4 = 撤「已经吃过类型」那一格 ⇒ `unsigned auto x;` 由「换问」变成交本句（过拒真程序）；
/// 腿 Q5 = 撤座里「没初值」那一格 ⇒ 一本退回静默；
/// 腿 Q6 = 交完句不读完本条声明 ⇒ `auto q[2] = {1, 2};` 多一句 `expected type`；
/// 腿 Q7 = 把 `__auto_type` 那一臂写成 `Std` ⇒ 四本那句措辞换成 ‘auto’；
/// 腿 Q8 = 撤收口清旗 ⇒ 上一条的推导位递给下一条（同一串的账不许继承）。
#[test]
fn d718_one_seat_four_arms_and_the_token_kind_is_read_from_the_flag() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code_only.matches("fn ask_auto_deduced(").count(), 1, "D718: 那一问只许一座");
    assert_eq!(
        code_only.matches("self.ask_auto_deduced(").count(),
        4,
        "D718: 形状一臂 + 初值一臂 + 逗号两臂各一笔（少一臂就有一形静默）"
    );
    assert_eq!(code_only.matches("\"E0049\"").count(), 1, "D718: 一枚码一处分配");
    for lit in [
        "‘{}’ requires an initialized data declaration",
        "‘{}’ may only be used with a single declarator",
        "‘{}’ requires a plain identifier, possibly with attributes, as declarator",
        "‘{}’ requires a plain identifier as declarator",
    ] {
        assert_eq!(code_only.matches(lit).count(), 1, "D718: 那份措辞只许一处抄本: {lit}");
    }
    // 两臂写旗：C23 那一枚写 Std、`__auto_type` 那一枚写 Gnu（两族不许合成一枚旗）
    assert_eq!(
        code_only
            .matches("self.d718_deduced = Some(DeducedAutoKind::Std);")
            .count(),
        1,
        "D718: C23 推导位那一臂只一笔"
    );
    assert_eq!(
        code_only
            .matches("self.d718_deduced = Some(DeducedAutoKind::Gnu);")
            .count(),
        1,
        "D718: `__auto_type` 那一臂只一笔"
    );
    assert_eq!(
        code_only.matches("self.d718_deduced = None;").count(),
        1,
        "D718: 清旗只许在收口一次（上一条的账不许递给下一条）"
    );
    // 座里的门：有没有那一枚 token / 三臂各读哪一格 / 落点读整串的起点
    let seat = code_only
        .split("fn ask_auto_deduced(")
        .nth(1)
        .expect("D718: 那一问的一座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    for needle in [
        "self.d718_deduced",
        "!plain_id",
        "!has_init",
        "more",
        "specifier_run_sp",
        "DeducedAutoKind::Std",
    ] {
        assert!(seat.contains(needle), "D718: 座里少了这一格判据: {needle}");
    }
    // 「已经吃过类型」那一格：五枚都要在（类型 / unsigned / signed / long / short）
    let routing = code_only
        .split("} else if next_is_type")
        .nth(1)
        .expect("D718: 那一臂的分岔")
        .split('{')
        .next()
        .unwrap_or("");
    for needle in [
        "base.is_some()",
        "is_unsigned",
        "pre_unsigned",
        "pre_signed",
        "is_long > 0",
        "is_short",
    ] {
        assert!(routing.contains(needle), "D718: 类型在前那一格少了这一枚: {needle}");
    }
    // 读完那一格：三臂都调用同一座 helper，且要带花括号层数（实测 `{1, 2}` 那一级不算块末）
    assert_eq!(
        code_only
            .matches("self.ask_auto_deduced(true, self.cur.kind == TokKind::Assign, false)")
            .count(),
        1,
        "D718: 初值那一臂只许读 `=` 那一枚 token（读上花括号就把本站自造的简写当初值）"
    );
    assert_eq!(
            code_only.matches("self.skip_deduced_decl_end();").count(),
            5,
            "D718: 四臂各读完一次（少一格就把残句吐回上一圈 ⇒ 实测多一句 `expected type`）；`D725` 站加第五臂 ⇒ 见本站形状件"
        );
    let skip = code_only
        .split("fn skip_deduced_decl_end(")
        .nth(1)
        .expect("D718: 读完那一座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    for needle in ["depth += 1", "depth -= 1", "TokKind::Semi", "TokKind::Eof"] {
        assert!(skip.contains(needle), "D718: 读完那一格少了这一格: {needle}");
    }
    // 逗号那一臂只许在两枚声明符圈各写一笔（少一圈就有一形静默）
    assert_eq!(
        code_only
            .matches("self.ask_auto_deduced(true, true, true)")
            .count(),
        2,
        "D718: 逗号那一臂在两枚声明符圈各写一笔（少一圈就有一形静默）"
    );
}

#[test]
fn d725_deduced_brace_initializer_asks_once_at_the_brace() {
    let at = |src: &str| -> Vec<(u32, u32, String)> {
        let (_, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let msgs =
        |src: &str| -> Vec<String> { at(src).into_iter().map(|(_, _, m)| m).collect::<Vec<_>>() };
    let brace = "expected expression before ‘{’ token";
    let need_init = "‘auto’ requires an initialized data declaration";
    let one_decl = "‘auto’ may only be used with a single declarator";
    let plain = "‘auto’ requires a plain identifier, possibly with attributes, as declarator";
    // 一本：本站那一问，落点是**那一枚 `{`**（不是说明符起点、也不是名字），且一条声明只交一句
    for (src, cols) in [
        ("auto x = {1};", vec![10u32]),
        ("auto x = {1, 2};", vec![10u32]),
        ("auto x = {};", vec![10u32]),
        ("auto x = {{1}};", vec![10u32]),
        ("const auto x = {1};", vec![16u32]),
        ("__auto_type y = {1};", vec![17u32]),
        ("__auto_type a = {1, 2, 3};", vec![17u32]),
        ("void f(void){ auto x = {1}; }", vec![24u32]),
        ("void f(void){ __auto_type x = {1}; }", vec![31u32]),
        ("auto x = {1}", vec![10u32]),
    ] {
        let want: Vec<(u32, u32, String)> =
            cols.iter().map(|c| (1u32, *c, brace.to_string())).collect();
        assert_eq!(at(src), want, "D725 [本站那一问]: {src}");
    }
    // 二本：连条声明各问一次（推导位那一枚按**这一串**记 ⇒ 第二条照常问）
    assert_eq!(
        at("auto x = {1}; auto y = {2};"),
        vec![
            (1u32, 10u32, brace.to_string()),
            (1u32, 24u32, brace.to_string())
        ],
        "D725 [连条]: 一条声明一句，两条两句"
    );
    assert_eq!(
        at("void f(void){ auto x = {1}; auto y = 2; }"),
        vec![(1u32, 24u32, brace.to_string())],
        "D725 [块作用域连条]: 判死那一格不许吃掉下一条"
    );
    // 三本：判死之后本条声明其余问一句都不许多交（少读一格就多两三句语法错）
    assert_eq!(
        at("auto x = {1};").len(),
        1,
        "D725 [判死就不许多问]: 大小/初值/类型那几问都不许挤进来"
    );
    assert_eq!(
        msgs("auto x = {1}"),
        vec![brace.to_string()],
        "D725 [少分号]: 读完那一格停在 Eof，不许再补一句 `expected ';'`"
    );
    // 四本：界外各另有其主，本站一句都不许抢
    assert_eq!(
        at("auto x {5};"),
        vec![(1u32, 1u32, need_init.to_string())],
        "D718 [省略 `=` 的简写]: 那一形归 `D718` 的「要有初值」，不是本站"
    );
    assert_eq!(
        at("auto a = 1, b = {2};"),
        vec![(1u32, 1u32, one_decl.to_string())],
        "D718 [逗号那一臂先]: 本站不许把那一句抢过来"
    );
    assert_eq!(
        at("auto *p = {1};"),
        vec![(1u32, 1u32, plain.to_string())],
        "D718 [形状那一臂先]: 声明符不光名字时那一问在前"
    );
    for (src, compat_col) in [
        ("static auto x = {1};", 8u32),
        ("extern auto x = {1};", 8u32),
    ] {
        assert_eq!(
                at(src),
                vec![
                    (1u32, compat_col, "multiple storage classes in declaration specifiers".to_string()),
                    (1u32, 17u32, brace.to_string())
                ],
                "D726 [相容表那一格先]: 本站那一句照样要交（gcc 只交这一句），多出的相容表一句归 `D726`"
            );
    }
    assert_eq!(
        at("int j {5};"),
        Vec::<(u32, u32, String)>::new(),
        "D729 [普通声明位的简写]: 那一形不是本站射程"
    );
    // 五本（过拒控制）：gcc 收的形一枚不许新拒 —— 分界在**推导位**，不在花括号本身
    for src in [
        "int i = {1};",
        "void f(void){ int i = {1}; }",
        "auto x = 1;",
        "auto x = (1);",
        "auto x = (int){1};",
        "__auto_type y = (int){1};",
        "auto a = (int[]){1};",
        "auto p = &(int){1};",
        "int main(void){ auto x = ({ int t = 1; t; }); return x; }",
        "struct S { int a; }; struct S s = {1};",
    ] {
        assert_eq!(at(src), Vec::<(u32, u32, String)>::new(), "D725: 这一形不许交句: {src}");
    }
    // 六本（🔴 `D828` 之后重钉）：gcc 判死后仍往下读整条语句，于是块作用域那一形多一句
    // `‘v’ undeclared (first use in this function)`（实测宿主 gcc 15.3.0 `1:26` + `1:38` 两句）。
    // 本站从前只交前一句（名字查找那一问整体没人答 ⇒ 假收）；🟢 `D828` 落地后两句齐了。
    assert_eq!(
        msgs("int main(void){ auto v = {0}; return v; }"),
        vec![
            brace.to_string(),
            "‘v’ undeclared (first use in this function)".to_string()
        ],
        "D725: gcc 那句 `undeclared` 现在由 🟢 D828 答 ⇒ 本站也得两句齐"
    );
}

#[test]
fn d725_one_gate_one_literal_and_the_read_is_the_deduced_flag() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    // 一座：判据只读**推导位那一枚旗**（不读 `ty`、不读 `attrs`、不看作用域）
    assert_eq!(
        code_only
            .matches("if self.d718_deduced.is_some() && self.cur.kind == TokKind::LBrace {")
            .count(),
        1,
        "D725: 那一问只许一座，且判据就是这两枚"
    );
    assert_eq!(code_only.matches("\"E0050\"").count(), 1, "D725: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("\"expected expression before ‘{’ token\"")
            .count(),
        1,
        "D725: 那句措辞只许一处抄本"
    );
    // 判死那一格：本站也要读完本条声明 ⇒ 读完 helper 的调用数从四臂变五臂
    assert_eq!(
        code_only.matches("self.skip_deduced_decl_end();").count(),
        5,
        "D725: `D718` 四臂 + 本站一臂各读完一次（少本站这一格就把 `= {{1}};` 吐回上一圈）"
    );
    // 与 `D718` 的分界：本站只管 `=` **之后**那一枚 `{`，初值那一臂仍只读 `=`
    assert_eq!(
        code_only
            .matches("self.ask_auto_deduced(true, self.cur.kind == TokKind::Assign, false)")
            .count(),
        1,
        "D718/D725 分界: 初值那一臂不许被本站改成读花括号"
    );
    // 本站那一臂必须在 `=` 被消费**之后**（否则落点会退到说明符起点或名字上）
    let seat = code_only
        .split("if self.d718_deduced.is_some() && self.cur.kind == TokKind::LBrace {")
        .next()
        .unwrap_or("")
        .lines()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        seat.contains("self.advance();") && seat.contains("TokKind::Assign"),
        "D725: 本站那一格读的是 `=` 之后的那一枚 token（读在 `=` 之前就把简写那一格抢了）"
    );
}

#[test]
fn d730_whole_compound_literal_initializer_folds_into_the_braced_arm() {
    // 页内形状件读的是**第一枚带初值的对象声明**（行内的 `struct S {…} s;` 那一形
    // 会先落一枚 tag 声明 ⇒ 逐枚找，不按位置取第一枚）
    let var_inits = |src: &str| -> Vec<crate::ast::VarDecl> {
        let (decls, _diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        decls
            .decls
            .into_iter()
            .filter_map(|d| match d {
                crate::ast::Decl::Var(v) => Some(*v),
                _ => None,
            })
            .collect()
    };
    // 形状按**节点计数**读（不认 `&` 折成了哪一枚变体）：本站只问「初值里那枚复合字面量
    // 有没有被换成初始化列」，而 `&` 取地址那一格必须**留着**那一枚复合字面量。
    let counts = |e: &crate::ast::Expr| -> (usize, usize) {
        let dbg = format!("{e:?}");
        (dbg.matches("CompoundLit {").count(), dbg.matches("InitList {").count())
    };
    let all_counts = |src: &str| -> (usize, usize) {
        var_inits(src).iter().fold((0usize, 0usize), |acc, v| {
            let c = v.init.as_ref().map(counts).unwrap_or((0, 0));
            (acc.0 + c.0, acc.1 + c.1)
        })
    };
    let first_init_counts = |src: &str| -> (usize, usize) {
        var_inits(src)
            .first()
            .and_then(|v| v.init.as_ref())
            .map(counts)
            .unwrap_or((0, 0))
    };
    // 一本：整枚初值是复合字面量、且类型与对象同一枚 ⇒ 换成初始化列
    //（四条声明符臂 + 标量臂 = 五格，逐臂量：普通 / 数组 / `static` / 浮点 / `char` / struct / 推导两族）
    for src in [
        "int x = (int){7};",
        "static int y = (int){9};",
        "double d = (double){1.5};",
        "long L = (long){1000000L};",
        "char c = (char){65};",
        "int g[2] = (int[2]){5, 6};",
        "struct S { int a; } s = (struct S){4};",
        "struct T { int a, b; } t = (struct T){1, 2};",
        "auto a = (int){8};",
        "auto ad = (double){1.5};",
        "auto ap = (int *){0};",
        "__auto_type b = (int){10};",
        "int (px) = (int){1};",
        "int *pn = (int *){0};",
        "int (*pa)[2] = (int (*)[2]){0};",
        "int (*fp)(void) = (int (*)(void)){0};",
    ] {
        assert_eq!(first_init_counts(src), (0, 1), "D730 [整枚折进对象]: {src}");
    }
    // 一本半：逗号后面的第二枚声明符也要有读者（两枚都折 ⇒ 零枚复合字面量留下）
    assert_eq!(
        all_counts("int x = (int){7}, y = (int){8};"),
        (0, 2),
        "D730 [两枚声明符各折一次]"
    );
    // 二本：本站**不许**碰的那三格 —— 类型不同一枚、指针吃数组（衰减）、`&` 取地址（身份语义）
    for src in [
        "int x = (long){7};",
        "int *q = (int[]){3, 4};",
        "const char *s = (char[]){\"abc\"};",
        "int *p = &(int){5};",
        "int z = (int){7} + 1;",
    ] {
        assert_eq!(first_init_counts(src).0, 1, "D730 [本站不许改形状]: {src}");
        assert_eq!(first_init_counts(src).1, 0, "D730 [不许换成初始化列]: {src}");
    }
    // 三本：折完之后**对象类型那一格不能换**（`arr_ty`/`decl_ty`/`ptr_ty` 各臂读的是自己那一枚）
    let arr_ty_is_array = var_inits("int g[2] = (int[2]){5, 6};")
        .first()
        .map(|v| matches!(v.ty, crate::ast::Type::Array(_, _)))
        .unwrap_or(false);
    assert!(arr_ty_is_array, "D730 [数组臂]: 折的是初值，对象类型仍必须是数组");
    // 四本（值面归相容本）：形状换了但发射没跟上 ⇒ 静默 0（`b/post_c1.log` 逐格跑值钉住）
    // 五本（过拒控制）：本站一枚都不许多交句子
    for src in [
        "int x = (int){7};",
        "int g[2] = (int[2]){5, 6};",
        "int *p = &(int){5};",
        "struct S { int a; } s = (struct S){4};",
        "auto a = (int){8};",
    ] {
        let (_, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        let errs: Vec<String> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect();
        assert_eq!(errs, Vec::<String>::new(), "D730: 这一形不许交句: {src}");
    }
}

#[test]
fn d730_one_seat_three_readers_and_no_second_fold() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only
            .matches("fn d730_unwrap_direct_compound_lit(")
            .count(),
        1,
        "D730: 那一问只许一座"
    );
    assert_eq!(
            code_only.matches("Self::d730_unwrap_direct_compound_lit(").count(),
            3,
            "D730: 标量臂 + 数组臂 + 括号臂各一笔（少一臂就有一形静默给 0）。两枚指针臂实测**无正例**（腿 D7/D8 只咬形状件 ⇒ 撤读者不留空臂）"
        );
    let fold = code_only
        .split("fn d730_fold_one_compound_lit(")
        .nth(1)
        .expect("D730: 折位一座")
        .split("\n    fn ")
        .next()
        .unwrap_or("");
    assert_eq!(
        count_source_tokens(fold, "Expr::InitList { inits, span, ty: cl, }"),
        1,
        "D730: 折形状那一格只许一处，并保留元素、落点与复合字面量类型"
    );
    assert!(
        code_only.contains("if deduced || cl == *obj {"),
        "D730: 判据少了「类型同一枚」或「推导位」那一格 ⇒ 会把衰减/取地址那一格一起吃掉"
    );
    assert_eq!(
        code_only
            .matches("if matches!(obj, Type::Ptr(_)) && matches!(cl, Type::Array(_, _)) {")
            .count(),
        1,
        "D735: 数组复合字面量衰减成取地址那一格只许一处（发射侧不留第二份物化副本）"
    );
}

#[test]
fn d735_pointer_init_from_array_compound_literal_decays_to_its_address() {
    let top = |src: &str| -> Vec<String> {
        let (prog, _diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        prog.decls
            .iter()
            .filter_map(|d| match d {
                crate::ast::Decl::Var(v) => Some(v),
                _ => None,
            })
            .map(|v| match &v.init {
                Some(crate::ast::Expr::AddrOf { e, .. }) => match **e {
                    crate::ast::Expr::CompoundLit { .. } => "addr-of-cl".to_string(),
                    _ => "addr-of-other".to_string(),
                },
                Some(crate::ast::Expr::CompoundLit { .. }) => "compound".to_string(),
                Some(crate::ast::Expr::InitList { .. }) => "braced".to_string(),
                Some(_) => "other".to_string(),
                None => "none".to_string(),
            })
            .collect()
    };
    let one = |src: &str| -> String {
        let mut t = top(src);
        t.retain(|x| x != "none");
        t.into_iter().next().unwrap_or_else(|| "no-var".to_string())
    };
    // 一本：指针位吃**数组**复合字面量 ⇒ 换成「取它自己的地址」（gcc 发匿名对象 + `.quad`）
    for src in [
        "int *q = (int[]){3, 4};",
        "int *t = (int[]){7};",
        "double *dp = (double[]){1.5, 2.5};",
        "int (*ap)[2] = (int[2][2]){{1, 2}, {3, 4}};",
        // 块作用域同一格（`int *p = (int[]){9,10};`）走的是同一条读者臂，
        // 值面由相容本 A5 那一格跑值钉住（本件读的是文件作用域的顶节点形状）。
    ] {
        assert_eq!(one(src), "addr-of-cl", "D735 [衰减成取地址]: {src}");
    }
    // 二本：标量那一枚**不许**被这一臂吃掉（`int *bad = (int){5};` 是类型相容那一格 ⇒ ⚪ `D737`）
    for src in [
        "int *bad = (int){5};",
        "struct S { int a; }; struct S *sp = (struct S){5};",
    ] {
        assert_eq!(one(src), "compound", "D735 [不许把标量也衰减]: {src}");
    }
    // 三本：`&` 写出来的那一格形状不变（本站只是把「没写 & 的衰减」接到同一条路）
    assert_eq!(one("int *p = &(int){5};"), "addr-of-cl", "D735 [明写 & 那一格]: 形状照旧");
    // 四本：同一枚类型仍走 `D730` 那一格（不许被衰减臂抢走）
    assert_eq!(
        one("int x = (int){7};"),
        "braced",
        "D730/D735 分界: 同一枚类型 ⇒ 折列，不取地址"
    );
    // 五本：本站一枚句子都不许多交（gcc 这些形全收）
    for src in ["int *q = (int[]){3, 4};", "int *t = (int[]){7};"] {
        let (_p, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        let errs: Vec<String> = diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect();
        assert_eq!(errs, Vec::<String>::new(), "D735: 这一形不许交句: {src}");
    }
}

/// `D739` 形状本：「省略边界的数组从初值推断出几枚元素」那一问只许**一座**，
/// 读者是声明符臂 + 复合字面量的三臂（cast 位、`sizeof` 位、普通位）。
#[test]
fn d739_incomplete_array_size_has_one_seat_and_four_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d739_array_len_from_inits(").count(),
        1,
        "D739: 那一问只许一座"
    );
    assert_eq!(
        code_only
            .matches("Self::d739_array_len_from_inits(")
            .count(),
        4,
        "D739: 声明符臂 + 三枚复合字面量臂各一笔（少一笔就有一形静默交 1）"
    );
    assert_eq!(
        code_only.matches("let count = inits.len();").count(),
        0,
        "D739: 旧形状「只数条目数」不许留在原地自算"
    );
}

#[test]
fn d744_file_scope_braced_group_gets_gccs_sentence_per_outermost_group() {
    // 尺 = gcc 15.3.0 `-std=gnu2x -Wall -c -O0` 的 (行:列, 报文) 序列
    // （`.work_tmp/st_d744/b/c1.sh` 一本 + `d1.sh` 三/四本；逐枚各一句、嵌套只报最外）
    const SENT: &str = "braced-group within expression allowed only inside a function";
    let errs = |src: &str| -> Vec<(u32, u32, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect()
    };
    let cases: &[(&str, &[(u32, u32)])] = &[
        ("int v = ({ 1; });", &[(1, 9)]),
        ("int v = ({ int t = 2; t; });", &[(1, 9)]),
        ("int g; int v = ({ g; });", &[(1, 16)]),
        ("int arr[2] = { ({ 1; }), 2 };", &[(1, 16)]),
        ("int v = 1 + ({ 2; });", &[(1, 13)]),
        ("int v = sizeof ({ 1; });", &[(1, 16)]),
        ("int v = ({ 1; }) + ({ 2; });", &[(1, 9), (1, 20)]),
        ("static int v = ({ 3; });", &[(1, 16)]),
        ("struct S { int a; }; struct S s = { ({ 1; }) };", &[(1, 37)]),
        // 三本：嵌套只报最外那一枚；数组边界、typedef、`__extension__` 前缀都要问
        ("int v = ({ ({ 1; }); });", &[(1, 9)]),
        ("int v = ({ ({ ({ 1; }); }); });", &[(1, 9)]),
        ("int v = ({ int x = ({ 1; }); x; });", &[(1, 9)]),
        ("int v = sizeof ({ ({ 1; }); });", &[(1, 16)]),
        ("int arr[({ 2; })];", &[(1, 9)]),
        ("int v = ({ 1; }) + ({ 2; }) + ({ 3; });", &[(1, 9), (1, 20), (1, 31)]),
        ("struct S { int a; }; struct S s = { ({ 1; }), ({ 2; }) };", &[(1, 37), (1, 47)]),
        ("int v = -({ 1; });", &[(1, 10)]),
        ("int v = (int){ ({ 1; }) };", &[(1, 16)]),
        ("typedef int T[({ 1; })];", &[(1, 15)]),
        ("__extension__ int v = ({ 1; });", &[(1, 23)]),
        // 四本：一句吃掉的常量问（`int v = (int){7} + ({ 1; });` 只交语法那一句）
        ("int f(void); int v = f() + ({ 1; });", &[(1, 28)]),
        ("extern int e; int v = ({ e; });", &[(1, 23)]),
        ("int v = ({ 1; }); static int w = ({ 2; });", &[(1, 9), (1, 34)]),
        ("int v = (int){7} + ({ 1; });", &[(1, 20)]),
    ];
    for (src, pos) in cases {
        let want: Vec<(u32, u32, String)> = pos
            .iter()
            .map(|(l, c)| (*l, *c, SENT.to_string()))
            .collect();
        assert_eq!(errs(src), want, "D744: 这一形的句子集不对: {src}");
    }
}

#[test]
fn d744_block_scope_braced_groups_stay_clean() {
    // 二本 + 五本：语句表达式的主用途在块作用域 ⇒ 本站不许一起拒
    let errs = |src: &str| -> Vec<String> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| d.msg.clone())
            .collect()
    };
    for src in [
        "int main(void){ int v = ({ 1; }); return v; }",
        "int main(void){ int v = ({ int t = 2; t + 1; }); return v; }",
        "int f(void); int main(void){ int v = ({ f(); }); return v; }",
        "int main(void){ int arr[2] = { ({ 1; }), 2 }; return arr[0]; }",
        "int main(void){ int v; if (1) { v = ({ 5; }); } return v; }",
        "int f(void){ return ({1;}); }",
        "int main(void){ int a = ({1;}); return a; }",
        "int main(void){ int a = ({ ({1;}); }); return a; }",
        "int main(void){ int a = ({ 1; }) + ({ 2; }); return a; }",
    ] {
        assert_eq!(errs(src), Vec::<String>::new(), "D744: 这一形不许交句: {src}");
    }
}

#[test]
fn d744_one_seat_one_code_and_no_second_copy_of_the_sentence() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d744_refuse_braced_group(").count(),
        1,
        "D744: 那一问只许一座"
    );
    assert_eq!(
        code_only.matches("self.d744_refuse_braced_group(").count(),
        1,
        "D744: 只许语句表达式那一臂一枚读者（少则漏臂，多则另算一句）"
    );
    assert_eq!(code_only.matches("\"E1139\"").count(), 1, "D744: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("braced-group within expression allowed only inside a function")
            .count(),
        1,
        "D744: gcc 那句只许一抄本"
    );
    // 压内层那一格必须「粘」：已拒之内层不再问，退出时按外层原值复原（不许裸置 false）
    assert_eq!(
        code_only
            .matches("self.d744_in_refused_braced_group = d744_outer || d744_refused;")
            .count(),
        1,
        "D744: 进入那一格必须是「或」（置 false 会放行第三层嵌套，实测 N13 多一句）"
    );
    assert_eq!(
        code_only
            .matches("self.d744_in_refused_braced_group = d744_outer;")
            .count(),
        1,
        "D744: 退出必须复原，且必须在 `expect(RBrace)` 的早退之前"
    );
}

#[test]
fn d745_member_on_non_record_gets_gccs_sentence() {
    // 尺 = gcc 15.3.0 `-std=gnu2x -Wall -c -O0`；落点是 `.`/`->` 那一枚**运算符 token**
    // （`.work_tmp/st_d745/b/c1.sh` 一本 + `b/d1.sh` 把界本 22 形也上同一把尺）
    let errs = |src: &str| -> Vec<(u32, u32, String, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.code.to_string(), d.msg.clone()))
            .collect()
    };
    let sent = |f: &str| format!("request for member ‘{f}’ in something not a structure or union");
    let cases: &[(&str, u32, &str)] = &[
        ("int v = (int){7}.a;", 17, "a"),
        ("int x = 7; int v = x.a;", 21, "a"),
        ("int v = 7 .a;", 11, "a"),
        ("int v = (7).a;", 12, "a"),
        ("double d = 1.0; int v = d.a;", 26, "a"),
        ("int f(void); int v = f().a;", 25, "a"),
        ("int a[2]; int v = a.b;", 20, "b"),
        ("int a[2]; int v = a->b;", 20, "b"),
        ("enum E { E1 }; enum E e; int v = e.a;", 35, "a"),
        ("int (*fp)(void); int v = fp.a;", 28, "a"),
        ("int (*fp)(void); int v = fp->a;", 28, "a"),
        ("char *s; int v = s->a;", 19, "a"),
        ("void *p; int v = p->a;", 19, "a"),
        ("int x; int v = x.a;", 17, "a"),
        ("double d; int v = d.a;", 20, "a"),
        ("int v = (1.0).a;", 14, "a"),
        ("struct S { int a; }; int v = ((int)1).a;", 38, "a"),
        ("int main(void){ int x = 7; return x.a; }", 36, "a"),
    ];
    for (src, col, field) in cases {
        let got = errs(src);
        assert_eq!(
            got[0],
            (1u32, *col, "E1140".to_string(), sent(field)),
            "D745: 这一形的句子/落点不对: {src}"
        );
        assert_eq!(
            got.iter().filter(|d| d.2 == "E1140").count(),
            1,
            "D745: 一句一落点，不许重复交: {src}"
        );
    }
}

#[test]
fn d745_record_and_unknown_side_stays_silent() {
    // 界：记录/union（含前向声明那一形，gcc 另有 `invalid use of undefined type`）、
    // typedef 名（`aMem->z` 那一路全靠 `Named`）、位段、块作用域的正常成员访问
    let cases: &[&str] = &[
        "struct S { int a; }; struct S s; int v = s.a;",
        "struct S { int a; } f(void); int v = f().a;",
        "struct S { int a; }; struct S ss[2]; int v = ss->a;",
        "struct S { int b : 1; }; struct S s; int v = s.b;",
        "union U { int a; }; union U u; int v = u.a;",
        "struct S { int a; }; typedef struct S T; T t; int v = t.a;",
        "typedef struct { int a; } T; T t; int v = t.a;",
        "struct S { struct { int b; } n; }; struct S s; int v = s.n.b;",
        "struct S; struct S *p; int v = p->a;",
        "struct S; struct S s; int v = s.a;",
        "int main(void){ struct S { int a; } s; return s.a; }",
        "int main(void){ struct S { int *p; } s; return *s.p; }",
    ];
    for src in cases {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        assert_eq!(
            diags.iter().filter(|d| d.code == "E1140").count(),
            0,
            "D745: 这一形不许交那一句: {src}"
        );
    }
}

#[test]
fn d745_one_code_two_readers_and_one_copy_of_the_sentence() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d745_member_on_non_record(").count(),
        1,
        "D745: 那一问只许一座"
    );
    assert_eq!(
        code_only
            .matches("self.d745_member_on_non_record(&e, &f.name, false, &d745_op);")
            .count(),
        1,
        "D745: `.` 那一臂一枚读者"
    );
    assert_eq!(
        code_only
            .matches("self.d745_member_on_non_record(&e, &f.name, true, &d745_op);")
            .count(),
        1,
        "D745: `->` 那一臂一枚读者"
    );
    assert_eq!(code_only.matches("\"E1140\"").count(), 1, "D745: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("request for member ‘{field}’ in something not a structure or union")
            .count(),
        1,
        "D745: gcc 那句只许一抄本（两臂共用同一座）"
    );
    assert_eq!(
        code_only.matches("fn d745_definitely_not_record(").count(),
        1,
        "D745: 那张表只许一处"
    );
}

#[test]
fn d746_file_scope_vla_bound_gets_gccs_sentence_at_the_declarator_name() {
    // 尺 = gcc 15.3.0 `-std=gnu2x -Wall -c -O0`（`.work_tmp/st_d746/b/c1.sh` 一本 + `d1.sh` 界本上尺）。
    // 落点是**声明符的名字**那一枚 token，不是边界表达式；**一枚维度问一次**（E22 两句同列）。
    let errs = |src: &str| -> Vec<(u32, u32, String, String)> {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        diags
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.code.to_string(), d.msg.clone()))
            .collect()
    };
    let sent = |n: &str| format!("variably modified ‘{n}’ at file scope");
    let cases: &[(&str, &[(u32, u32, &str)])] = &[
        ("int k; int arr[k];", &[(1, 12, "arr")]),           // E1
        ("int f(void); int arr[f()];", &[(1, 18, "arr")]),   // E2
        ("extern int e; int arr[e];", &[(1, 19, "arr")]),    // E3
        ("const int k = 2; int arr[k];", &[(1, 22, "arr")]), // E4
        ("int arr[(int){2}];", &[(1, 5, "arr")]),            // E5
        ("int g[2]; int arr[g[1]];", &[(1, 15, "arr")]),     // E6
        ("int k = 2; int arr[k] = {1, 2};", &[(1, 16, "arr")]), // E11
        ("int k = 2; int arr[1][k];", &[(1, 16, "arr")]),    // E12
        ("int k = 2; int (*q)[k];", &[(1, 18, "q")]),        // E13
        ("int k = 2; typedef int T[k];", &[(1, 24, "T")]),   // E14
        ("int k(void); int arr[k()];", &[(1, 18, "arr")]),   // E18
        ("int arr[0]; int k = 1; int arr2[k];", &[(1, 28, "arr2")]), // E19
        ("static const int c = 3; int arr[c];", &[(1, 29, "arr")]), // E20
        ("const int k = 1; int arr[k];", &[(1, 22, "arr")]), // V1
        ("const int k = 1; int arr[k] = {1};", &[(1, 22, "arr")]), // V2
        ("const int k = 1; int (*q)[k];", &[(1, 24, "q")]),  // V3
        ("const int k = 1; typedef int T[k];", &[(1, 30, "T")]), // V4
        ("const int k = 1; int arr[2][k];", &[(1, 22, "arr")]), // V5
        ("int k = 1; int arr[k];", &[(1, 16, "arr")]),       // V6
        ("const int k; int arr[k];", &[(1, 18, "arr")]),     // V7
        ("const int k = 1; int arr[k + 1];", &[(1, 22, "arr")]), // V10
        ("const int k = 1; int n = k; int arr[n];", &[(1, 33, "arr")]), // V11
        ("const int k = 1; int arr[2][k] = {{1,2}};", &[(1, 22, "arr")]), // V13
    ];
    assert!(cases.len() >= 20, "D746: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, want) in cases {
        let got: Vec<(u32, u32, String, String)> =
            errs(src).into_iter().filter(|d| d.2 == "E1141").collect();
        let want2: Vec<(u32, u32, String, String)> = want
            .iter()
            .map(|(l, c, n)| (*l, *c, "E1141".to_string(), sent(n)))
            .collect();
        assert_eq!(got, want2, "D746: 这一形的句子集/落点不对: {src}");
    }
}

/// `D746` 的「一枚维度问一次」那一格：gcc 对 `int arr[k][k];` 在同一枚 `1:16` 交**两句**
/// （实测 `b/c2.sh` E22）。本座在解析阶段交几枚就如实钉几枚；输出期的去重是另一枚格子。
#[test]
fn d746_two_dimensions_ask_twice_at_the_parse_stage() {
    let (_program, diags) = super::parse_with_opts(
        b"int k = 2; int arr[k][k];",
        "t.c",
        super::ParseOptions {
            is_c23: true,
            ..Default::default()
        },
    );
    let msg = String::from("variably modified ‘arr’ at file scope");
    let got: Vec<(u32, u32, String)> = diags
        .iter()
        .filter(|d| d.code == "E1141")
        .map(|d| (d.span.line, d.span.col, d.msg.clone()))
        .collect();
    assert_eq!(got, vec![(1, 16, msg.clone()), (1, 16, msg)], "D746: 两枚维度必须各问一次");
}

#[test]
fn d746_constant_bounds_stay_clean() {
    // 界本里 gcc 收的那一侧：sizeof/typeof 的结果、`?:`/`&&` 折得出常量的、枚举常量、
    // 省略边界、块作用域的一切（VLA 在块作用域是合法扩展）
    let ok: &[&str] = &[
        "struct S { int a; }; int arr[sizeof (struct S)];",
        "int arr[2 ? 3 : 4];",
        "int arr[2 && 3];",
        "enum E { N }; int arr[N];",
        "extern int arr[];",
        "int arr[0];",
        "int k = 2; void f(void){ int arr[k]; }",
        "int main(void){ int k = 3; int arr[k]; return arr[0]; }",
        "int k = 2; int arr[2];",
        "const int k = 2; int arr[2];",
        "typedef int T[4];",
        "int k = 2; typedef int T[3];",
    ];
    for src in ok {
        let (_program, diags) = super::parse_with_opts(
            src.as_bytes(),
            "t.c",
            super::ParseOptions {
                is_c23: true,
                ..Default::default()
            },
        );
        assert_eq!(
            diags.iter().filter(|d| d.code == "E1141").count(),
            0,
            "D746: 这一形不许交那一句: {src}"
        );
    }
}

#[test]
fn d746_one_seat_one_reader_and_one_copy_of_the_sentence() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d746_check_file_scope_vla(").count(),
        1,
        "D746: 那一问只许一座"
    );
    assert_eq!(
        code_only
            .matches("self.d746_check_file_scope_vla(item);")
            .count(),
        1,
        "D746: 只许 TU 主循环那一枚读者（文件作用域天然只从这里过 ⇒ 块作用域不许被问）"
    );
    assert_eq!(code_only.matches("fn d746_var_dim_count(").count(), 1, "D746: 那张表只许一处");
    assert_eq!(code_only.matches("\"E1141\"").count(), 1, "D746: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("variably modified ‘{name}’ at file scope")
            .count(),
        1,
        "D746: gcc 那句只许一抄本"
    );
}
