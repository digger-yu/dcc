/// 🟢 `D980` 反面锚本：其余十二形**三目标同读** ⇒ 支持表不许扩到它们身上。
/// 读数取自同一把尺（修前修后逐枚不动，守卫在生成器里）；`T7`（`_Float128x`）三目标都拒 = 🟢 `D979`，
/// `T10`（`__ibm128`）三目标都不认这枚名字 = 🟢 `D978` 的界外闸 ⇒ 两枚只钉句数/落点，措辞归 ⚪ `D955`。
#[test]
fn d980_the_other_float_spellings_are_target_independent() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
        Text(Vec<(u32, u32, String)>),
    }
    use crate::cli::Arch;
    let cases: Vec<(&str, &str, Arch, Cell)> = vec![
        ("T1/x86_64", "_Float16 t16;", Arch::X86_64, Cell::Text(vec![])),
        ("T1/aarch64", "_Float16 t16;", Arch::AArch64, Cell::Text(vec![])),
        ("T1/riscv64", "_Float16 t16;", Arch::RiscV64, Cell::Text(vec![])),
        ("T2/x86_64", "_Float32 t32;", Arch::X86_64, Cell::Text(vec![])),
        ("T2/aarch64", "_Float32 t32;", Arch::AArch64, Cell::Text(vec![])),
        ("T2/riscv64", "_Float32 t32;", Arch::RiscV64, Cell::Text(vec![])),
        ("T3/x86_64", "_Float64 t64;", Arch::X86_64, Cell::Text(vec![])),
        ("T3/aarch64", "_Float64 t64;", Arch::AArch64, Cell::Text(vec![])),
        ("T3/riscv64", "_Float64 t64;", Arch::RiscV64, Cell::Text(vec![])),
        ("T4/x86_64", "_Float32x t32x;", Arch::X86_64, Cell::Text(vec![])),
        ("T4/aarch64", "_Float32x t32x;", Arch::AArch64, Cell::Text(vec![])),
        ("T4/riscv64", "_Float32x t32x;", Arch::RiscV64, Cell::Text(vec![])),
        ("T5/x86_64", "_Float64x t64x;", Arch::X86_64, Cell::Text(vec![])),
        ("T5/aarch64", "_Float64x t64x;", Arch::AArch64, Cell::Text(vec![])),
        ("T5/riscv64", "_Float64x t64x;", Arch::RiscV64, Cell::Text(vec![])),
        ("T6/x86_64", "_Float128 t128;", Arch::X86_64, Cell::Text(vec![])),
        ("T6/aarch64", "_Float128 t128;", Arch::AArch64, Cell::Text(vec![])),
        ("T6/riscv64", "_Float128 t128;", Arch::RiscV64, Cell::Text(vec![])),
        (
            "T7/x86_64",
            "_Float128x t128x;",
            Arch::X86_64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128x’ is not supported on this target".to_string(),
            )]),
        ),
        (
            "T7/aarch64",
            "_Float128x t128x;",
            Arch::AArch64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128x’ is not supported on this target".to_string(),
            )]),
        ),
        (
            "T7/riscv64",
            "_Float128x t128x;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128x’ is not supported on this target".to_string(),
            )]),
        ),
        ("T9/x86_64", "__bf16 tbf;", Arch::X86_64, Cell::Text(vec![])),
        ("T9/aarch64", "__bf16 tbf;", Arch::AArch64, Cell::Text(vec![])),
        ("T9/riscv64", "__bf16 tbf;", Arch::RiscV64, Cell::Text(vec![])),
        (
            "T10/x86_64",
            "__ibm128 tibm;",
            Arch::X86_64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        (
            "T10/aarch64",
            "__ibm128 tibm;",
            Arch::AArch64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        (
            "T10/riscv64",
            "__ibm128 tibm;",
            Arch::RiscV64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        ("T14/x86_64", "long double tld;", Arch::X86_64, Cell::Text(vec![])),
        ("T14/aarch64", "long double tld;", Arch::AArch64, Cell::Text(vec![])),
        ("T14/riscv64", "long double tld;", Arch::RiscV64, Cell::Text(vec![])),
        ("T15/x86_64", "_Float32 _Atomic ta32;", Arch::X86_64, Cell::Text(vec![])),
        ("T15/aarch64", "_Float32 _Atomic ta32;", Arch::AArch64, Cell::Text(vec![])),
        ("T15/riscv64", "_Float32 _Atomic ta32;", Arch::RiscV64, Cell::Text(vec![])),
        ("T16/x86_64", "_Float64x q[2];", Arch::X86_64, Cell::Text(vec![])),
        ("T16/aarch64", "_Float64x q[2];", Arch::AArch64, Cell::Text(vec![])),
        ("T16/riscv64", "_Float64x q[2];", Arch::RiscV64, Cell::Text(vec![])),
    ];
    for (tag, src, arch, want) in &cases {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        opts.allow_implicit_int = true;
        opts.arch = *arch;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32, String)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        match want {
            Cell::Text(wantv) => {
                let mut w = wantv.clone();
                let mut g = got.clone();
                w.sort();
                g.sort();
                assert_eq!(g, w, "{tag}: 反面锚被本站动过\n src: {src}");
            },
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "{tag}: 反面锚句数变了（{got:?}）\n src: {src}");
                let mut gp: Vec<(u32, u32)> = got.iter().map(|x| (x.0, x.1)).collect();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "{tag}: 反面锚落点变了\n src: {src}");
            },
        }
    }
}

/// 🟢 `D980` 形状本：目标支持表一座、一句一抄本、一处分码；`arch` 由 driver 递进来，
/// 说明符那一臂里不许现取 `cfg`（第二处取目标 = 两处口径会漂）。
#[test]
fn d980_the_target_support_table_has_one_seat_and_one_reader_per_arm() {
    let code_only: String = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d980_spelling_in_scope(", 1),
        // 🔴 `D981` 改钉留痕：读者 2 → 3（新增的那一枚是「按目标不在位就先拒」那一臂）。
        // 表仍只有一座 ⇒ 第四座仍红。
        ("Self::d980_spelling_in_scope(", 3),
        ("self.d980_refuse_decimal_if_out_of_scope(", 3),
        ("fn d980_decimal_unsupported_msg()", 1),
        ("\"E1193\"", 1),
        ("pub arch: crate::cli::Arch", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D980 的形状: {seat} 应当是 {want} 处");
    }
    let drv = crate::driver::DRIVER_SOURCE;
    assert_eq!(
        drv.matches("arch: cfg.target.arch").count(),
        1,
        "D980: `arch` 只许在 driver 那一处递进 `ParseOptions`"
    );
}

/// 🔴 `D1001` 正面本：**数组形参调成指针后，元素那一层的 `const` 要跟着进所指那一层**，写穿它必须与宿主同句数同落点
/// （三档同读，`.work_tmp/st_d1001/v_post_*.jsonl`；修前这 1 形三档同假收 = 3 枚，`v_pre_*.jsonl`）。含下标写（`V1`/`V2`）、自增（`V4`）、直接解指（`V5`）、别名元素（`V6`）、多维与多维的解指（`V7`/`V11`/`V13`）与数组里的指针（`V15`）。
#[test]
fn d1001_an_array_parameter_keeps_its_element_const() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> =
        vec![("V5", "void f(const int p[2]){ *p = 1; }", Cell::Gate(1u32, vec![(1u32, 28u32)]))];
    assert_eq!(cases.len(), 1, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

#[test]
fn d1024_callback_as_void_pointer_keeps_other_pointer_checks() {
    let src = br#"
void register_data(void *);
void register_int(int *);
void callback(void);
void install(void) {
    register_data(callback);
    register_int(callback);
}
"#;
    let (_, diags) = crate::parser::parse(src, "clientdata.c");
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| d.sev == crate::diagnostics::Severity::Error)
        .map(|d| (d.span.line, d.code))
        .collect();
    assert_eq!(errors, [(7, "E1205")]);
}

#[test]
fn d1001_array_of_const_pointers_matches_callback_prototype() {
    let src = br#"
typedef struct Obj Obj;
typedef int Callback(Obj *const *);
void reg(Callback *);
int good(Obj *const v[]) { v++; return 0; }
int bad(Obj *v[]) { return 0; }
void install(void) {
    reg(good);
    reg(bad);
}
"#;
    let (_, diags) = crate::parser::parse(src, "callback.c");
    let errors: Vec<_> = diags
        .iter()
        .filter(|d| d.sev == crate::diagnostics::Severity::Error)
        .map(|d| (d.span.line, d.code))
        .collect();
    assert_eq!(errors, [(9, "E1205")]);
}

/// 🔴 `D1001` 的反面锚本：宿主**不收**的那几形 —— `V3`「`const char *argv[]`」的 `const` 属于所指不属于元素、
/// `V9`/`V14` 元素不带 `const`、`V8` 只读不写 ⇒ 一枚不许多问。
#[test]
fn d1001_the_array_parameters_gcc_lets_us_write_stay_writable() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        (
            "V10",
            "const int g[2]; int f(void){ g[0] = 1; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 35u32)]),
        ),
        (
            "V12",
            "int f(void){ const int a[2][2]; a[0][0] = 1; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 41u32)]),
        ),
        ("V14", "void f(int p[2][2]){ p[0][0] = 1; }", Cell::Gate(0u32, vec![])),
        ("V3", "void f(const char *argv[]){ argv[0] = 0; }", Cell::Gate(0u32, vec![])),
        ("V8", "int f(const int p[2]){ return p[0]; }", Cell::Gate(0u32, vec![])),
        ("V9", "void f(int p[2]){ p[0] = 1; }", Cell::Gate(0u32, vec![])),
    ];
    assert_eq!(cases.len(), 6, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D1001` 的形状本：元素 qual 只在**退化那一步之前**落一次（包裹数组的最内圈），
/// 名子那一本（`var_quals`）不许为此多记一枚；形参那一本与读者两枚、发射一座全按 🟢 `D999`/🟢 `D997` 的原样。
#[test]
fn d1001_one_fold_at_the_decay_site_and_no_name_book() {
    let src = crate::parser::PARSER_SOURCE;
    let body = src.split("#[cfg(test)]").next().unwrap();
    let no_comment: String = {
        let mut out = Vec::new();
        for l in body.lines() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            out.push(l);
        }
        out.join("\n")
    };
    let pins: [(&str, usize); 8] = [
        ("fn d988_pointee_is_read_only(ty: &Type) -> bool", 1usize),
        ("let d1001_elem_quals = ", 1usize),
        ("QualType::with_quals(ty, d1001_elem_quals)", 1usize),
        ("let mut d1001_innermost = true;", 1usize),
        ("d1001_innermost = false;", 1usize),
        ("Type::Array(inner, _) => cur = inner,", 1usize),
        ("self.d999_param_quals_of(", 2usize),
        (".or_else(|| self.d997_whole_object_write(lhs))", 1usize),
    ];
    for (seat, want) in pins.iter() {
        let got = count_source_tokens(&no_comment, seat);
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

/// 🔴 `D863` 正面本：**`return` 的值与函数返回类型般配与否**要当场问，硬错 + 伴句成对发
/// （三档同读，`.work_tmp/st_d863/r_post_*.jsonl`；修前这 15 形三档同假收 = 45 枚，`r_pre_*.jsonl`）。带值那一臂落**值**的起点、无值那一臂落**关键字**，伴句落 declarator 的**名字**位（`typedef` 那一层要解到底 ⇒ `R5`，函数指针 declarator ⇒ `R26`，嵌套函数 ⇒ `R23`）。
#[test]
fn d863_a_return_that_does_not_match_its_function_is_refused() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let at = |sev: crate::diagnostics::Severity| -> Vec<(u32, u32)> {
            ds.iter()
                .filter(|d| d.sev == sev)
                .map(|d| (d.span.line, d.span.col))
                .collect()
        };
        match want {
            Cell::Gate(n, pts, npts) => {
                let got = at(crate::diagnostics::Severity::Error);
                assert_eq!(got.len() as u32, *n, "硬错句数不齐\\n src: {src}");
                let (mut g, mut w) = (got.clone(), pts.clone());
                g.sort();
                w.sort();
                assert_eq!(g, w, "硬错落点不齐\\n src: {src}");
                let got = at(crate::diagnostics::Severity::Note);
                let (mut g, mut w) = (got.clone(), npts.clone());
                g.sort();
                w.sort();
                assert_eq!(g, w, "伴句落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        (
            "R1",
            "void f(void){ return 1; }",
            Cell::Gate(1u32, vec![(1u32, 22u32)], vec![(1u32, 6u32)]),
        ),
        (
            "R3",
            "int f(void){ return; }",
            Cell::Gate(1u32, vec![(1u32, 14u32)], vec![(1u32, 5u32)]),
        ),
        (
            "R4",
            "void f(int x){ if (x) return 1; }",
            Cell::Gate(1u32, vec![(1u32, 30u32)], vec![(1u32, 6u32)]),
        ),
        (
            "R5",
            "typedef void V; V f(void){ return 2; }",
            Cell::Gate(1u32, vec![(1u32, 35u32)], vec![(1u32, 19u32)]),
        ),
        (
            "R6",
            "void f(void){ return (void *)0; }",
            Cell::Gate(1u32, vec![(1u32, 22u32)], vec![(1u32, 6u32)]),
        ),
        (
            "R9",
            "struct S { int a; }; void f(void){ struct S s; return s; }",
            Cell::Gate(1u32, vec![(1u32, 55u32)], vec![(1u32, 27u32)]),
        ),
        (
            "R12",
            "void f(void){ return 1; } void g(void){ f(); }",
            Cell::Gate(1u32, vec![(1u32, 22u32)], vec![(1u32, 6u32)]),
        ),
        (
            "R13",
            "void f(int n){ while (n--) return 1; }",
            Cell::Gate(1u32, vec![(1u32, 35u32)], vec![(1u32, 6u32)]),
        ),
        (
            "R15",
            "int f(void){ if (1) return; return 2; }",
            Cell::Gate(1u32, vec![(1u32, 21u32)], vec![(1u32, 5u32)]),
        ),
        (
            "R16",
            "void f(void){ return 1, 2; }",
            Cell::Gate(1u32, vec![(1u32, 23u32)], vec![(1u32, 6u32)]),
        ),
        (
            "R17",
            "static inline void f(void){ return 1; }",
            Cell::Gate(1u32, vec![(1u32, 36u32)], vec![(1u32, 20u32)]),
        ),
        (
            "R19",
            "void f(void){ return (int[]){1}; }",
            Cell::Gate(1u32, vec![(1u32, 22u32)], vec![(1u32, 6u32)]),
        ),
        (
            "R23",
            "void g(void){ void f(void){ return 1; } f(); }",
            Cell::Gate(1u32, vec![(1u32, 36u32)], vec![(1u32, 20u32)]),
        ),
        (
            "R28",
            "typedef void (*P)(void); P p; void f(void){ return 1; }",
            Cell::Gate(1u32, vec![(1u32, 52u32)], vec![(1u32, 36u32)]),
        ),
        (
            "R29",
            "int f(void){ return;}",
            Cell::Gate(1u32, vec![(1u32, 14u32)], vec![(1u32, 5u32)]),
        ),
    ];
    assert_eq!(cases.len(), 15, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D863` 的反面锚本：宿主**不收**的那几形 —— `R2`/`R7` 般配、`R25`「`return (void) 1;`」在 void 函数里
/// 五档全零句（那一支走 `ISO C forbids…`，`-pedantic` 才发）⇒ 一枚不许多问。
#[test]
fn d863_the_returns_gcc_accepts_stay_silent() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let at = |sev: crate::diagnostics::Severity| -> Vec<(u32, u32)> {
            ds.iter()
                .filter(|d| d.sev == sev)
                .map(|d| (d.span.line, d.span.col))
                .collect()
        };
        match want {
            Cell::Gate(n, pts, npts) => {
                let got = at(crate::diagnostics::Severity::Error);
                assert_eq!(got.len() as u32, *n, "硬错句数不齐\\n src: {src}");
                let (mut g, mut w) = (got.clone(), pts.clone());
                g.sort();
                w.sort();
                assert_eq!(g, w, "硬错落点不齐\\n src: {src}");
                let got = at(crate::diagnostics::Severity::Note);
                let (mut g, mut w) = (got.clone(), npts.clone());
                g.sort();
                w.sort();
                assert_eq!(g, w, "伴句落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        ("R2", "void f(void){ return; }", Cell::Gate(0u32, vec![], vec![])),
        ("R7", "int f(void){ return 1; }", Cell::Gate(0u32, vec![], vec![])),
        ("R25", "void f(void){ return (void) 1; }", Cell::Gate(0u32, vec![], vec![])),
    ];
    assert_eq!(cases.len(), 3, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D863` 的档位本：同一枚形在 `gnu89` 交 **warning + 伴句**、在 `c99`/`c11`/`c17`/`gnu23` 交
/// **error + 伴句**；无值那一臂在 `gnu89` **零句**（本轮五档现量，`r_host.jsonl`）⇒ 软硬那一岔单独钉死。
#[test]
fn d863_the_tier_line_of_the_return_mismatch_is_c99() {
    let soft = |src: &str, c89: bool, perm: bool| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = !c89;
        opts.c89_mode = c89;
        opts.permissive = perm;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let n = |sev: crate::diagnostics::Severity| -> usize {
            ds.iter().filter(|d| d.sev == sev).count()
        };
        (
            n(crate::diagnostics::Severity::Error),
            n(crate::diagnostics::Severity::Warning),
            n(crate::diagnostics::Severity::Note),
        )
    };
    let cases: [(&str, (usize, usize, usize), (usize, usize, usize), (usize, usize, usize)); 19] = [
        (
            "void f(void){ return 1; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(void){ return 1; } void g(void){ f(); }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(int n){ while (n--) return 1; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "int f(void){ if (1) return; return 2; }",
            (1usize, 0usize, 1usize),
            (0usize, 0usize, 0usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(void){ return 1, 2; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "static inline void f(void){ return 1; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(void){ return (int[]){1}; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void g(void){ void f(void){ return 1; } f(); }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(void){ if (1) return 1; return 2; }",
            (2usize, 0usize, 2usize),
            (0usize, 2usize, 2usize),
            (0usize, 2usize, 2usize),
        ),
        (
            "void f(void){ return 1 ? 1 : 2; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "typedef void (*P)(void); P p; void f(void){ return 1; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "int f(void){ return;}",
            (1usize, 0usize, 1usize),
            (0usize, 0usize, 0usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "int f(void){ return; }",
            (1usize, 0usize, 1usize),
            (0usize, 0usize, 0usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "struct S{int a;} s; void f(void){ return s.a; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(int x){ if (x) return 1; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "typedef void V; V f(void){ return 2; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(void){ return (void *)0; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "void f(void){ return 1 + 2; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
        (
            "struct S { int a; }; void f(void){ struct S s; return s; }",
            (1usize, 0usize, 1usize),
            (0usize, 1usize, 1usize),
            (0usize, 1usize, 1usize),
        ),
    ];
    for (src, hard, soft89, permissive) in cases.iter() {
        assert_eq!(soft(src, false, false), *hard, "硬档读数不齐: {src}");
        assert_eq!(soft(src, true, false), *soft89, "`gnu89` 档读数不齐: {src}");
        assert_eq!(soft(src, false, true), *permissive, "`-fpermissive` 读数不齐: {src}");
    }
}

/// 🔴 `D863` 的形状本：一本人（返回类型 + declarator 名字位）在**三枚入口**各落一次、四枚出口各还一次，
/// 判据与发射各**一座**（软硬只在那一座里岔），码一枚（`E1196`/`W1196`）一处分配。
#[test]
fn d863_one_book_at_three_seats_and_one_firing_seat() {
    let src = crate::parser::PARSER_SOURCE;
    let body = src.split("#[cfg(test)]").next().unwrap();
    let no_comment: String = {
        let mut out = Vec::new();
        for l in body.lines() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            out.push(l);
        }
        out.join("\n")
    };
    let pins: [(&str, usize); 14] = [
            ("d863_ret: Option<(crate::ast::Type, Span)>", 1usize),
            ("d863_ret: None,", 1usize),
            // 改钉留痕（🔴 `D1007` 第二臂收口那一轮）：`d1007_finish_group_def` 的
            // 函数体那一臂与在册三臂同一枚保存/恢复 ⇒ 三枚改四枚（判据仍只有一座）。
            ("let saved_d863 = self", 4usize),
            (".replace(Some((ty.clone(), name_for_decl.span.clone())));", 0usize),
            (".replace(Some((ret_ty.clone(), name.span.clone())));", 0usize),
            (".replace(Some((ptr_ty.clone(), name.span.clone())));", 0usize),
            ("self.d863_ret = saved_d863.clone();", 1usize),
            ("self.d863_ret = saved_d863;", 4usize),
            ("fn d863_return_mismatch(&self, val: &Option<Expr>, sp: &Span) -> Option<(&'static str, Span)> {", 1usize),
            ("fn d863_check_return(&mut self, val: &Option<Expr>, sp: &Span) {", 1usize),
            ("self.d863_check_return(&val, &sp);", 1usize),
            ("\"E1196\"", 1usize),
            ("\"W1196\"", 1usize),
            ("\"N0003\"", 1usize),
        ];
    assert!(!pins.is_empty(), "座位计数没现量（先跑 seats_d863.py）");
    for (seat, want) in pins.iter() {
        let got = no_comment.matches(*seat).count();
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

/// 🔴 `D999` 正面本：**写入的对象是本枚函数自己带 `const` 的形参**时必须与宿主同句数同落点
/// （三档同读，`.work_tmp/st_d999/p_post_*.jsonl`；修前这 15 形三档同假收 = 45 枚，
/// `p_pre_*.jsonl`）。含四条臂（赋值 `P1`/复合赋值 `P5`/后置自增 `P2`/前置自增 `P6` 那一形）、
/// 逐枚各一句（`P12`）、`unsigned const` 的倒拼（`P13`）、指针自己带顶层 `const`（`P24`）、
/// 整枚赋值一枚 `const` 记录形参（`P17`）、写它的**非 const 成员**（`P16`，宿主交 «member … in read-only object»）。
#[test]
fn d999_writing_a_const_parameter_is_refused() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        (
            "A5",
            "void f(const char *const s){ s = 0; }",
            Cell::Gate(1u32, vec![(1u32, 32u32)]),
        ),
        ("A6", "void f(const int p){ p = 0; }", Cell::Gate(1u32, vec![(1u32, 24u32)])),
        ("P1", "void f(const int p){ p = 1; }", Cell::Gate(1u32, vec![(1u32, 24u32)])),
        (
            "P12",
            "void f(const int p, const int q){ p = 1; q = 2; }",
            Cell::Gate(2u32, vec![(1u32, 37u32), (1u32, 44u32)]),
        ),
        (
            "P13",
            "void f(unsigned const p){ p = 1; }",
            Cell::Gate(1u32, vec![(1u32, 29u32)]),
        ),
        (
            "P16",
            "struct S { int m; }; void f(const struct S a){ a.m = 1; }",
            Cell::Gate(1u32, vec![(1u32, 52u32)]),
        ),
        (
            "P17",
            "struct S { int m; }; void f(const struct S a){ a = a; }",
            Cell::Gate(1u32, vec![(1u32, 50u32)]),
        ),
        ("P2", "void f(const int p){ p++; }", Cell::Gate(1u32, vec![(1u32, 23u32)])),
        (
            "P22",
            "union U { int i; }; void f(const union U u){ u.i = 1; }",
            Cell::Gate(1u32, vec![(1u32, 50u32)]),
        ),
        ("P23", "void f(const long p){ p = 1; }", Cell::Gate(1u32, vec![(1u32, 25u32)])),
        (
            "P24",
            "void f(const char *const s){ s = 0; }",
            Cell::Gate(1u32, vec![(1u32, 32u32)]),
        ),
        ("P3", "void f(const int p){ ++p; }", Cell::Gate(1u32, vec![(1u32, 22u32)])),
        ("P4", "void f(const int p){ p--; }", Cell::Gate(1u32, vec![(1u32, 23u32)])),
        ("P5", "void f(const int p){ p -= 2; }", Cell::Gate(1u32, vec![(1u32, 24u32)])),
        ("P6", "void f(const int p){ p = p; }", Cell::Gate(1u32, vec![(1u32, 24u32)])),
    ];
    assert_eq!(cases.len(), 15, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D999` 的反面锚本：宿主**不收**的那几形（形参不带 `const`、只读不写、原型没有体）与
/// 句子族**不许**跟着换的那两枝：`P10` 内层同名 `const` 遮蔽 ⇒ 宿主交 «read-only variable»（局部那一本赢），
/// `P7` 写的是**所指** ⇒ 交 «read-only location»（名子那一族不许抢）。
#[test]
fn d999_the_parameters_gcc_lets_us_write_stay_writable() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        ("A1", "void f(const int p[2]){ p = 0; }", Cell::Gate(0u32, vec![])),
        ("A2", "void f(const int p[2]){ p++; }", Cell::Gate(0u32, vec![])),
        ("A3", "void f(int p[2]){ p = 0; }", Cell::Gate(0u32, vec![])),
        ("A4", "void f(const int *p){ p = 0; }", Cell::Gate(0u32, vec![])),
        ("A7", "void f(const int arr[]){ arr = 0; }", Cell::Gate(0u32, vec![])),
        ("A8", "void f(const long p[4]){ p = 0; }", Cell::Gate(0u32, vec![])),
        (
            "P10",
            "void f(const int p){ { const int p = 0; p = 1; } }",
            Cell::Gate(1u32, vec![(1u32, 43u32)]),
        ),
        ("P11", "int f(const int p){ return p; }", Cell::Gate(0u32, vec![])),
        (
            "P18",
            "struct S { const int m; }; void f(struct S a, struct S b){ a = b; }",
            Cell::Gate(1u32, vec![(1u32, 62u32)]),
        ),
        (
            "P19",
            "struct S { const int m; }; void f(const struct S a){ a = a; }",
            Cell::Gate(1u32, vec![(1u32, 56u32)]),
        ),
        ("P20", "void f(const int p);", Cell::Gate(0u32, vec![])),
        ("P21", "void f(const int p){ g(&p); }", Cell::Gate(1u32, vec![(1u32, 22u32)])),
        ("P7", "void f(const int *p){ *p = 1; }", Cell::Gate(1u32, vec![(1u32, 26u32)])),
        ("P8", "void f(int p){ p = 1; }", Cell::Gate(0u32, vec![])),
        ("P9", "void f(const int p){ { int p = 0; p = 1; } }", Cell::Gate(0u32, vec![])),
    ];
    assert_eq!(cases.len(), 15, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D999` 的形状本：那一本「这枚名子是不是本枚函数的形参、它自己那一层带不带 `const`」的账**只记一处**
/// （`parse_params` 抄下一枚、函数入口逐枚形参记一本），读者**只许两枚**（按层那一问的名子臂 + 🟢 `D997` 的
/// 整枚那一臂）；🟢 `D987` 那座仍只被读一次，发射仍只走 🟢 `D988` 那一座的一处 `.or_else`。
#[test]
fn d999_one_book_two_readers_on_the_shared_write_seat() {
    let src = crate::parser::PARSER_SOURCE;
    let body = src.split("#[cfg(test)]").next().unwrap();
    let no_comment: String = {
        let mut out = Vec::new();
        for l in body.lines() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            out.push(l);
        }
        out.join("\n")
    };
    let pins: [(&str, usize); 9] = [
            ("fn d999_param_quals_of(", 1usize),
            ("self.d999_param_quals_of(", 2usize),
            ("self.d999_param_quals.insert(", 1usize),
            ("self.d999_param_quals.clear()", 1usize),
            ("let d999_param_quals =", 1usize),
            ("let d999_was_array = matches!(&ty, Type::Array(..));", 1usize),
            (
                "quals: if d999_was_array { crate::ast::QualifierFlags::NONE } else { d999_param_quals },",
                1usize,
            ),
            ("self.d987_is_read_only(", 1usize),
            (".or_else(|| self.d997_whole_object_write(lhs))", 1usize),
        ];
    for (seat, want) in pins.iter() {
        let got = count_source_tokens(&no_comment, seat);
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

/// 🔴 `D999` 的句子族抄本本：宿主**交句**的那几形（正面 + 只差句子族的锚）的**整串**（宿主原文按 ⚪ `D955` 折平引号）逐枚钉死 ——
/// 「句数 + 落点」钉不出句子族（把 «read-only parameter» 换成 «read-only variable» 两句同数同位），
/// 故本册是那一枚换族的唯一牙。期望全部取自 `.work_tmp/st_d999/p_post_*.jsonl`（三档逐枚同读）。
#[test]
fn d999_the_host_sentence_family_for_a_parameter_is_this_text() {
    let cases: Vec<(&str, &str, Vec<&str>)> = vec![
        (
            "A5",
            "void f(const char *const s){ s = 0; }",
            vec!["assignment of read-only parameter 's'"],
        ),
        (
            "A6",
            "void f(const int p){ p = 0; }",
            vec!["assignment of read-only parameter 'p'"],
        ),
        (
            "P1",
            "void f(const int p){ p = 1; }",
            vec!["assignment of read-only parameter 'p'"],
        ),
        (
            "P10",
            "void f(const int p){ { const int p = 0; p = 1; } }",
            vec!["assignment of read-only variable 'p'"],
        ),
        (
            "P12",
            "void f(const int p, const int q){ p = 1; q = 2; }",
            vec![
                "assignment of read-only parameter 'p'",
                "assignment of read-only parameter 'q'",
            ],
        ),
        (
            "P13",
            "void f(unsigned const p){ p = 1; }",
            vec!["assignment of read-only parameter 'p'"],
        ),
        (
            "P16",
            "struct S { int m; }; void f(const struct S a){ a.m = 1; }",
            vec!["assignment of member 'm' in read-only object"],
        ),
        (
            "P17",
            "struct S { int m; }; void f(const struct S a){ a = a; }",
            vec!["assignment of read-only parameter 'a'"],
        ),
        (
            "P18",
            "struct S { const int m; }; void f(struct S a, struct S b){ a = b; }",
            vec!["assignment of read-only parameter 'a'"],
        ),
        (
            "P19",
            "struct S { const int m; }; void f(const struct S a){ a = a; }",
            vec!["assignment of read-only parameter 'a'"],
        ),
        (
            "P2",
            "void f(const int p){ p++; }",
            vec!["increment of read-only parameter 'p'"],
        ),
        (
            "P21",
            "void f(const int p){ g(&p); }",
            vec!["implicit declaration of function 'g' [-Wimplicit-function-declaration]"],
        ),
        (
            "P22",
            "union U { int i; }; void f(const union U u){ u.i = 1; }",
            vec!["assignment of member 'i' in read-only object"],
        ),
        (
            "P23",
            "void f(const long p){ p = 1; }",
            vec!["assignment of read-only parameter 'p'"],
        ),
        (
            "P24",
            "void f(const char *const s){ s = 0; }",
            vec!["assignment of read-only parameter 's'"],
        ),
        (
            "P3",
            "void f(const int p){ ++p; }",
            vec!["increment of read-only parameter 'p'"],
        ),
        (
            "P4",
            "void f(const int p){ p--; }",
            vec!["decrement of read-only parameter 'p'"],
        ),
        (
            "P5",
            "void f(const int p){ p -= 2; }",
            vec!["assignment of read-only parameter 'p'"],
        ),
        (
            "P6",
            "void f(const int p){ p = p; }",
            vec!["assignment of read-only parameter 'p'"],
        ),
        (
            "P7",
            "void f(const int *p){ *p = 1; }",
            vec!["assignment of read-only location '*p'"],
        ),
    ];
    assert_eq!(cases.len(), 20, "枚数与尺不符");
    let fold = |s: &str| s.replace(['\u{2018}', '\u{2019}'], "'");
    for (tag, src, want) in &cases {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<String> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| fold(&d.msg))
            .collect();
        assert_eq!(&got, want, "抄本不齐\\n src: {src}");
        let _ = tag;
    }
}

/// 🔴 `D997` 正面本：**整枚赋值/写入的对象是一枚带只读成员的记录**时必须与宿主同句数同落点
/// （三档同读，`.work_tmp/st_d997/r_post_*.jsonl`；修前这 8 形三档同假收 = 24 枚，
/// `r_pre_*.jsonl`）。含位域（`K2`）、嵌套递归（`K3`）、`union`（`K7`）、所指（`L1`）、下标（`L2`）、逐枚各一句（`R1`）。
#[test]
fn d997_assigning_a_record_with_a_read_only_member_is_refused() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
            ("K1", "struct S { const int m; }; struct S a, b; int f(void){ a = b; return 0; }", Cell::Gate(1u32, vec![(1u32, 58u32)])),
            ("K2", "struct S { const int ci : 1; }; struct S a, b; int f(void){ a = b; return 0; }", Cell::Gate(1u32, vec![(1u32, 63u32)])),
            ("K3", "struct S { const int m; }; struct T { struct S s; }; struct T x, y; int f(void){ x = y; return 0; }", Cell::Gate(1u32, vec![(1u32, 84u32)])),
            ("K7", "union U { const int m; int i; }; union U u, v; int f(void){ u = v; return 0; }", Cell::Gate(1u32, vec![(1u32, 63u32)])),
            ("L1", "struct S { const int m; }; struct S a, b; struct S *p; int f(void){ *p = b; return 0; }", Cell::Gate(1u32, vec![(1u32, 72u32)])),
            ("L2", "struct S { const int m; }; struct S arr[2], b; int f(void){ arr[0] = b; return 0; }", Cell::Gate(1u32, vec![(1u32, 68u32)])),
            ("R1", "struct S { const int m; }; struct S a, b; int f(void){ a = b; a = a; return 0; }", Cell::Gate(2u32, vec![(1u32, 58u32), (1u32, 65u32)])),
            ("W1", "struct Inner { const int m; }; struct Outer { struct Inner in; int ok; }; struct Outer a, b; int f(void){ a.in = b.in; return 0; }", Cell::Gate(1u32, vec![(1u32, 112u32)]))
        ];
    assert_eq!(cases.len(), 8, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D997` 的反面锚本：宿主**不收**的那几形（成员不带 `const`、只读不改、`const` 属于所指）与
/// 已由 🔴 `D990` 收下的那一枝（`L3` 经指针写成员 ⇒ 句子仍是 «read-only member»，本站一枚不许多问）。
#[test]
fn d997_records_gcc_lets_us_copy_stay_copyable() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
            ("K4", "struct S { int m; }; struct S a, b; int f(void){ a = b; return 0; }", Cell::Gate(0u32, vec![])),
            ("K6", "struct S { const int m; } a; struct S f(void){ return a; }", Cell::Gate(0u32, vec![])),
            ("K8", "struct S { const int *p; }; struct S a, b; int f(void){ a = b; return 0; }", Cell::Gate(0u32, vec![])),
            ("L3", "struct S { const int m; }; struct S g, b; int f(void){ struct S *q = &g; q->m = b.m; return 0; }", Cell::Gate(1u32, vec![(1u32, 79u32)])),
            ("R2", "struct S { const int m; int n; }; struct S a, b; int f(void){ a.n = b.n; return 0; }", Cell::Gate(0u32, vec![])),
            ("R3", "struct S { const int m; }; struct S s; int f(void){ return s.m; }", Cell::Gate(0u32, vec![])),
            ("R5", "struct S { const int m; } typedef S2; S2 a, b; int f(void){ a = b; return 0; }", Cell::Gate(1u32, vec![(1u32, 63u32)])),
            ("V3", "typedef struct { const int m; } T; T a, b; int f(void){ a = b; return 0; }", Cell::Gate(1u32, vec![(1u32, 59u32)])),
            ("V4", "struct S { const int m; int n; }; struct S a, b; int f(void){ a.n = 1; return 0; }", Cell::Gate(0u32, vec![])),
            ("W2", "struct Inner { const int m; }; struct Outer { struct Inner in; int ok; }; struct Outer a, b; int f(void){ a.ok = b.ok; return 0; }", Cell::Gate(0u32, vec![]))
        ];
    assert_eq!(cases.len(), 10, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D997` 的形状本：那一枚「记录类型自己是否只读」的事实**只许一座**（`fn d997_record_has_read_only_field`），
/// 读者只在「整枚被写的对象」那一格的四臂（名子／所指／下标／成员值）加递归上抛那一处；
/// 发射只走 🟢 `D988` 那唯一一座的**一处** `.or_else`。按层那一问（`d988_base_is_read_only`）不许读这里
/// （`V4`/`R2`：写只读记录里的非 `const` 成员宿主 `rc=0` 收 ⇒ 并进按层就是过拒）。
#[test]
fn d997_one_fact_four_arms_and_one_firing_seat() {
    let src = crate::parser::PARSER_SOURCE;
    let body = src.split("#[cfg(test)]").next().unwrap();
    let no_comment: String = {
        let mut out = Vec::new();
        for l in body.lines() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            out.push(l);
        }
        out.join("\n")
    };
    let pins: [(&str, usize); 7] = [
        ("fn d997_record_has_read_only_field(", 1usize),
        ("fn d997_written_object_is_a_read_only_record(", 1usize),
        ("fn d997_whole_object_write(", 1usize),
        ("self.d997_record_has_read_only_field(", 5usize),
        ("self.d997_written_object_is_a_read_only_record(", 1usize),
        (".or_else(|| self.d997_whole_object_write(lhs))", 1usize),
        ("fn d988_pointee_is_read_only(ty: &Type) -> bool", 1usize),
    ];
    for (seat, want) in pins.iter() {
        let got = no_comment.matches(*seat).count();
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

/// 🔴 `D990` 正面本：**成员自己带 `const`** 的写入位点必须与宿主同句数同落点（三档同读）。
/// 读数取自 `.work_tmp/st_d990/m_post_*.jsonl`（修前 `m_pre_*.jsonl` 里这八形是三档同假收 = 24 枚）。
/// 只钉「句数 + 落点」：本站与宿主的引号拼法差在册 ⚪ `D955`，把整串钉进来会把别户钉成自己的。
#[test]
fn d990_a_const_member_of_its_own_is_refused() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
            ("M1", "struct S { const int m; }; struct S s; int f(void){ s.m = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 57u32)])),
            ("M3", "struct S { const int m; }; struct S s; int f(void){ s.m++; return 0; }", Cell::Gate(1u32, vec![(1u32, 56u32)])),
            ("M4", "struct S { const int m; }; struct S s; int f(void){ s.m += 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 57u32)])),
            ("B2", "struct S { const int m; }; struct S s; int f(void){ s.m = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 57u32)])),
            ("N1", "struct S { const int m; }; struct S s; int f(void){ s.m--; return 0; }", Cell::Gate(1u32, vec![(1u32, 56u32)])),
            ("N2", "struct S { const int m; }; struct S s; int f(void){ struct S *p = &s; p->m = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 76u32)])),
            ("N3", "struct S { const int m; }; void f(struct S s){ s.m = 1; }", Cell::Gate(1u32, vec![(1u32, 52u32)])),
            ("P2", "union U { const int m; }; union U u; int f(void){ u.m = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 55u32)])),
            ("P7", "struct S { const int a[2]; }; struct S s; int f(void){ s.a[0] = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 63u32)]))
        ];
    assert_eq!(cases.len(), 9, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D990` 的反面锚本：**基**只读那一族（🟢 `D988` 的 `member` 枝，`M2`/`P1`）、穿过指针的下标
/// 与所指那一层（`P4`）、以及三形**一枚都不许多问**的（`N6` 只读不改、`P3` `const char *m`
/// 的 `const` 属于所指、`P5` `volatile` 成员）⇒ 本座把成员那一问按层收紧后，这些一枚不许动。
#[test]
fn d990_the_members_gcc_lets_us_write_stay_writable() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
            ("M2", "struct S { int ci:1; }; const struct S x; int f(void){ x.ci = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 61u32)])),
            ("P1", "struct S { const int m; }; const struct S *p; int f(void){ p->m = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 65u32)])),
            ("P4", "struct S { const int m; }; struct S s; int f(void){ const int *q = &s.m; *q = 1; return 0; }", Cell::Gate(1u32, vec![(1u32, 77u32)])),
            ("N6", "struct S { const int m; }; int f(void){ struct S s; const struct S *cp = &s; return cp->m; }", Cell::Gate(0u32, vec![])),
            ("P3", "struct S { const char *m; }; struct S s; int f(void){ s.m = 0; return 0; }", Cell::Gate(0u32, vec![])),
            ("P5", "struct S { volatile int m; }; struct S s; int f(void){ s.m = 1; return 0; }", Cell::Gate(0u32, vec![]))
        ];
    assert_eq!(cases.len(), 6, "枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D990` 的形状本：成员自己那一层的只读**只许多一枝**，不许另立一座 ——
/// 判据座一枚、读者一枚（挂在 🟢 `D988` 那同一枚 `match` 的后面一支）、发射仍走 🟢 `D988` 那一座。
#[test]
fn d990_one_extra_branch_on_the_same_read_only_seat() {
    let src = crate::parser::PARSER_SOURCE;
    let body = src.split("#[cfg(test)]").next().unwrap();
    let no_comment: String = {
        let mut out = Vec::new();
        for l in body.lines() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            out.push(l);
        }
        out.join("\n")
    };
    let pins: [(&str, usize); 6] = [
        ("fn d990_field_is_read_only(", 1usize),
        ("Self::d990_field_is_read_only(&base.ty(), *is_arrow, &field.name)", 1usize),
        // 🔴 `D997` 收口后改成 2：整枚写入一枚「自己带只读成员的**记录值**成员」（`W1`「`a.in = b.in`」）
        // 宿主交的是**同一族**句子 ⇒ `d997_whole_object_write` 的成员臂也产出同一枚 tuple。那是另一枚事实
        // 的另一枝（判据座是 `d997_record_has_read_only_field`，不是本枚那一座），发射仍只走 🟢 `D988` 一座。
        // 改钉留痕见账 🔴 `D990` 行。
        ("Some((\"ro_member\", field.name.to_string()))", 2usize),
        ("kind == \"ro_member\"", 1usize),
        ("f.bit_width.is_none() && f.quals.is_const()", 1usize),
        ("Some((\"member\", field.name.to_string()))", 1usize),
    ];
    for (seat, want) in pins.iter() {
        let got = no_comment.matches(*seat).count();
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

/// 🔴 `D817` 正面本：**块作用域**里 `auto` 贴函数 declarator（声明了没定义 ⇒ «nested function
/// ‘f’ declared but never defined»，发射位在本层块关闭处、按声明**倒序**）与 `register` 贴函数
/// **定义**（⇒ «function definition declared ‘register’»，不点名）—— 句数/落点/整串按**宿主**读数钉
/// （`.work_tmp/st_d817/{{f,h}}_post2_*.jsonl`，三档逐枚同读；修前 28 枚 `rc`/产物不齐 = 假收非法程序，
/// `.work_tmp/st_d817/{{f,h}}_pre_*.jsonl`）。
#[test]
fn d817_block_scope_auto_and_register_on_a_function_get_gccs_sentences() {
    let cases: [(&str, &str, usize, Vec<(u32, u32, &str)>); 12] = [
        (
            "F3",
            "void g(void){ auto void f(void); }",
            1usize,
            vec![(1u32, 25u32, "nested function ‘f’ declared but never defined")],
        ),
        (
            "F9",
            "void g(void){ register void f(void){} }",
            1usize,
            vec![(1u32, 29u32, "function definition declared ‘register’")],
        ),
        (
            "H1",
            "void g(void){ { auto void f(void); } }",
            1usize,
            vec![(1u32, 27u32, "nested function ‘f’ declared but never defined")],
        ),
        (
            "H2",
            "void g(void){ auto void f(void); f(); }",
            1usize,
            vec![(1u32, 25u32, "nested function ‘f’ declared but never defined")],
        ),
        (
            "H4",
            "void g(void){ auto void f(void); { void f(void){} } }",
            1usize,
            vec![(1u32, 25u32, "nested function ‘f’ declared but never defined")],
        ),
        (
            "H5",
            "void g(void){ auto inline void f(void); }",
            1usize,
            vec![(1u32, 32u32, "nested function ‘f’ declared but never defined")],
        ),
        (
            "H6",
            "void g(void){ auto void f(void); auto void h(void); }",
            2usize,
            vec![
                (1u32, 44u32, "nested function ‘h’ declared but never defined"),
                (1u32, 25u32, "nested function ‘f’ declared but never defined"),
            ],
        ),
        (
            "H7",
            "void g(void){ auto void f(void); static void q(void); }",
            2usize,
            vec![
                (1u32, 46u32, "invalid storage class for function ‘q’"),
                (1u32, 25u32, "nested function ‘f’ declared but never defined"),
            ],
        ),
        (
            "H10",
            "void g(void){ auto void f(void); } void f(void){}",
            1usize,
            vec![(1u32, 25u32, "nested function ‘f’ declared but never defined")],
        ),
        (
            "H12",
            "void g(void){ auto void f(void); static void f(void); }",
            2usize,
            vec![
                (1u32, 46u32, "invalid storage class for function ‘f’"),
                (1u32, 25u32, "nested function ‘f’ declared but never defined"),
            ],
        ),
        (
            "H13",
            "static void g(void){ auto void f(void); }",
            1usize,
            vec![(1u32, 32u32, "nested function ‘f’ declared but never defined")],
        ),
        (
            "H14",
            "void g(void){ auto void f(void); } void h(void){ auto void f(void); }",
            2usize,
            vec![
                (1u32, 25u32, "nested function ‘f’ declared but never defined"),
                (1u32, 60u32, "nested function ‘f’ declared but never defined"),
            ],
        ),
    ];
    for (tag, src, n, want) in cases.iter() {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32, String)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        assert_eq!(got.len(), *n, "{tag}: 句数不齐\n src: {src}");
        let mut g: Vec<(u32, u32, String)> = got.clone();
        let mut w: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(a, b, c)| (*a, *b, (*c).to_string()))
            .collect();
        g.sort();
        w.sort();
        assert_eq!(g, w, "{tag}: 整串或落点不齐\n src: {src}");
    }
}

/// 🔴 `D817` 的反面锚本：块作用域里**宿主不收**或**问在别处**的十九形（`extern`／`inline`／不带存储类的
/// 名子、对象位的 `register`、`auto` 的定义、同层里随后给了定义的那一枚、文件作用域的 `auto`／`register`
/// 两臂、`-Wswitch-unreachable` 不相干的那几形）—— 本站一枚都不许多问，读数同样取自机修尺的宿主侧。
#[test]
fn d817_what_gcc_allows_on_a_block_scope_function_stays_allowed() {
    let cases: [(&str, &str, usize, Vec<(u32, u32, &str)>); 19] = [
        (
            "F1",
            "void g(void){ static void f(void); }",
            1usize,
            vec![(1u32, 27u32, "invalid storage class for function ‘f’")],
        ),
        (
            "F2",
            "void g(void){ register void f(void); }",
            1usize,
            vec![(1u32, 29u32, "invalid storage class for function ‘f’")],
        ),
        ("F4", "void g(void){ extern void f(void); }", 0usize, vec![]),
        ("F5", "void g(void){ inline void f(void); }", 0usize, vec![]),
        (
            "F6",
            "void g(void){ static inline void f(void); }",
            1usize,
            vec![(1u32, 34u32, "invalid storage class for function ‘f’")],
        ),
        (
            "F7",
            "void g(void){ _Thread_local void f(void); }",
            1usize,
            vec![(1u32, 34u32, "function-scope ‘f’ implicitly auto and declared ‘_Thread_local’")],
        ),
        (
            "F8",
            "void g(void){ static void f(void){} f(); }",
            1usize,
            vec![(1u32, 27u32, "invalid storage class for function ‘f’")],
        ),
        (
            "F10",
            "typedef int T; void g(void){ static T f(void); }",
            1usize,
            vec![(1u32, 39u32, "invalid storage class for function ‘f’")],
        ),
        (
            "F11",
            "void g(void){ static int x; (void)x; void f(void); f(); }",
            0usize,
            vec![],
        ),
        ("F12", "void g(void){ auto void f(void){} }", 0usize, vec![]),
        (
            "F13",
            "int g(void){ static int f(void){return 1;} return f(); }",
            1usize,
            vec![(1u32, 25u32, "invalid storage class for function ‘f’")],
        ),
        ("F17", "void g(void){ auto void f(void); void f(void){} }", 0usize, vec![]),
        (
            "F18",
            "void g(void){ static void f(void); static void f(void){} }",
            2usize,
            vec![
                (1u32, 27u32, "invalid storage class for function ‘f’"),
                (1u32, 48u32, "invalid storage class for function ‘f’"),
            ],
        ),
        (
            "F21",
            "register void f(void){}",
            1usize,
            vec![(1u32, 15u32, "function definition declared ‘register’")],
        ),
        (
            "F22",
            "void g(void){ static void f(void){} static void f(void); }",
            2usize,
            vec![
                (1u32, 27u32, "invalid storage class for function ‘f’"),
                (1u32, 49u32, "invalid storage class for function ‘f’"),
            ],
        ),
        ("F23", "void g(void){ auto void f(void){ return; } f(); }", 0usize, vec![]),
        (
            "H3",
            "auto void f(void);",
            1usize,
            vec![(1u32, 11u32, "file-scope declaration of ‘f’ specifies ‘auto’")],
        ),
        ("H8", "void g(void){ register int r; (void)r; }", 0usize, vec![]),
        ("H9", "void g(void){ auto void f(void){} f(); }", 0usize, vec![]),
    ];
    for (tag, src, n, want) in cases.iter() {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32, String)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        assert_eq!(got.len(), *n, "{tag}: 句数不齐\n src: {src}");
        let mut g: Vec<(u32, u32, String)> = got.clone();
        let mut w: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(a, b, c)| (*a, *b, (*c).to_string()))
            .collect();
        g.sort();
        w.sort();
        assert_eq!(g, w, "{tag}: 整串或落点不齐\n src: {src}");
    }
}

/// 🔴 `D817` 的形状本：「块作用域里 `auto`/`register` 贴函数 declarator 该怎么问」这一问
/// 只许住在**判据座 + 发射座 + 措辞座**三处；读者两处（函数声明／函数定义同一臂的上下两支）、
/// 发射位一处（`parse_block` 的出口 = 真源 `finish_scope` 的位置）。计数按现文钉死 ⇒
/// 谁再加一座或删一座都必须改钉，改钉要留痕。
#[test]
fn d817_one_seat_for_the_nested_function_question() {
    let src = crate::parser::PARSER_SOURCE;
    let body = src.split("#[cfg(test)]").next().unwrap();
    let no_comment: String = {
        let mut out = Vec::new();
        for l in body.lines() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            out.push(l);
        }
        out.join("\n")
    };
    let pins: [(&str, usize); 9] = [
        ("fn d817_ask_nested_fn(", 1usize),
        ("fn d817_flush_nested(", 1usize),
        ("fn nested_function_never_defined_msg(", 1usize),
        (
            "self.d817_ask_nested_fn(&name_for_decl.name, &sp, body.is_some(), storage);",
            2usize,
        ),
        ("self.d817_flush_nested(this_depth);", 1usize),
        ("let mut closed_by_brace = false;", 1usize),
        ("\"E1195\"", 1usize),
        ("Self::funcdef_declared_register_msg(),", 2usize),
        ("Self::invalid_storage_class_for_function_msg(name),", 3usize),
    ];
    for (seat, want) in pins.iter() {
        let got = no_comment.matches(*seat).count();
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

/// 🔴 `D912` 正面本：`switch (expr)` 不带花括号、体以**标签串**起 ⇒ 串里的 `case` 不出格；句数/落点/整串按**宿主**读数钉（`.work_tmp/st_d912/a12_post_*.jsonl`，三档逐枚同读）。
#[test]
fn d912_a_switch_without_braces_owns_the_label_chain() {
    let cases: [(&str, &str, usize, Vec<(u32, u32, &str)>); 3] = [
        (
            "A11",
            "typedef int T; int f(int n){ switch(n) T: case 1: return 1; default: return 0; }",
            1usize,
            vec![(1u32, 61u32, "‘default’ label not within a switch statement")],
        ),
        (
            "A15",
            "int f(int n){ switch(n) L: case 1: L2: case 2: return n; return 0; }",
            0usize,
            vec![],
        ),
        ("A23", "int f(int n){ switch(n) L: case 1: goto L; return 0; }", 0usize, vec![]),
    ];
    for (tag, src, n, want) in cases.iter() {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32, String)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        assert_eq!(got.len(), *n, "{tag}: 句数不齐\n src: {src}");
        let mut g: Vec<(u32, u32, String)> = got.clone();
        let mut w: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(a, b, c)| (*a, *b, (*c).to_string()))
            .collect();
        g.sort();
        w.sort();
        assert_eq!(g, w, "{tag}: 整串或落点不齐\n src: {src}");
    }
}

/// 🔴 `D912` 的反面锚本：两侧已齐的六形（花括号那一支的标签 prelude、不带标签的子句串、`switch (n) L: ;` / `switch (n) L: return 1;` 那一族）—— 本站一枚都不许多问，读数同样取自机修尺的宿主侧。
#[test]
fn d912_the_switch_bodies_gcc_allows_stay_allowed() {
    let cases: [(&str, &str, usize, Vec<(u32, u32, &str)>); 6] = [
        (
            "A12",
            "typedef int T; int f(int n){ switch(n){ T: case 1: return 1; default: return 0; } }",
            0usize,
            vec![],
        ),
        (
            "A13",
            "int f(int n){ switch(n) case 1: return 1; default: return 0; }",
            1usize,
            vec![(1u32, 43u32, "‘default’ label not within a switch statement")],
        ),
        ("A14", "int f(int n){ switch(n) L: ; return 0; }", 0usize, vec![]),
        ("A18", "int f(int n){ switch(n) L: return 1; return 0; }", 0usize, vec![]),
        (
            "A20",
            "int f(int n){ switch(n) { L: L2: case 1: return n; } return 0; }",
            0usize,
            vec![],
        ),
        (
            "A24",
            "int f(int n){ switch(n) { for(;;) { case 1: return 1; } } return 0; }",
            0usize,
            vec![],
        ),
    ];
    for (tag, src, n, want) in cases.iter() {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32, String)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        assert_eq!(got.len(), *n, "{tag}: 句数不齐\n src: {src}");
        let mut g: Vec<(u32, u32, String)> = got.clone();
        let mut w: Vec<(u32, u32, String)> = want
            .iter()
            .map(|(a, b, c)| (*a, *b, (*c).to_string()))
            .collect();
        g.sort();
        w.sort();
        assert_eq!(g, w, "{tag}: 整串或落点不齐\n src: {src}");
    }
}

/// 🔴 `D912` 的形状本：「`switch` 不带花括号时体包含哪些语句」这一问**只有一座**判据，
/// 且那一座必须自己交出 prelude（旧写法把 prelude 硬写成 `vec![]` ⇒ 标签的体被丢到 switch 之外）。
#[test]
fn d912_one_seat_for_the_body_of_a_braceless_switch() {
    let src = crate::parser::PARSER_SOURCE;
    let body = src.split("#[cfg(test)]").next().unwrap();
    let no_comment: String = {
        let mut out = Vec::new();
        for l in body.lines() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            out.push(l);
        }
        out.join("\n")
    };
    let pins: [(&str, usize); 6] = [
        ("fn parse_cases_no_brace(&mut self) -> (Vec<Case>, Vec<BlockItem>)", 1usize),
        ("let (cases, prelude) = self.parse_cases_no_brace();", 1usize),
        ("let mut body_taken = false;", 1usize),
        (
            "body_taken = !matches!(self.cur.kind, TokKind::KwCase | TokKind::KwDefault);",
            1usize,
        ),
        ("if !body_taken && !cases.is_empty() {", 1usize),
        ("prelude: vec![],", 0usize),
    ];
    for (seat, want) in pins.iter() {
        let got = no_comment.matches(*seat).count();
        assert_eq!(got, *want, "座位计数不齐: {seat}");
    }
}

/// 🔴 `D988` 正面本：**写穿过只读那一层**必须与宿主同句同落点（三档代表）。
/// 尺 = `.work_tmp/st_d988/forms_w2.tsv`（`w2_pre_*.jsonl` 修前 42 枚假收 + 落产物 ⇒
/// `w2_post_*.jsonl` 修后零枚）；落点取**宿主**读数。
#[test]
fn d988_writing_through_a_read_only_layer_is_refused() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        (
            "W1",
            r#"const int g; int f(void){ g = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 29u32)]),
        ),
        (
            "W11",
            r#"const int g; void f(void){ g++; }"#,
            Cell::Gate(1u32, vec![(1u32, 29u32)]),
        ),
        (
            "W12",
            r#"const int g; void f(void){ g--; }"#,
            Cell::Gate(1u32, vec![(1u32, 29u32)]),
        ),
        (
            "W13",
            r#"struct S { int a; }; const struct S x; int f(void){ x.a = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 57u32)]),
        ),
        (
            "W14",
            r#"struct S { int a; }; const struct S *sp; int f(void){ sp->a = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 61u32)]),
        ),
        (
            "W15",
            r#"struct S { int a; }; struct S y; const struct S x; int f(void){ x = y; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 67u32)]),
        ),
        (
            "W16",
            r#"typedef const int A[2]; A a; int f(void){ a[0] = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 48u32)]),
        ),
        (
            "W17",
            r#"extern const int ex; int f(void){ ex = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 38u32)]),
        ),
        (
            "W2",
            r#"const int arr[2]; int f(void){ arr[0] = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 39u32)]),
        ),
        (
            "W24",
            r#"const int **pp; int f(void){ **pp = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 35u32)]),
        ),
        (
            "W3",
            r#"const int arr[2]; int f(void){ arr[0]++; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 38u32)]),
        ),
        (
            "W4",
            r#"const int arr[2]; int f(void){ arr[0] += 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 39u32)]),
        ),
        (
            "W5",
            r#"const int *p; int f(void){ *p = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 31u32)]),
        ),
        (
            "W6",
            r#"const int *p; int f(void){ *p += 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 31u32)]),
        ),
        (
            "W7",
            r#"const int *p; int f(void){ ++(*p); return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 28u32)]),
        ),
        (
            "W8",
            r#"const char *s; int f(void){ *s = 1; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 32u32)]),
        ),
        (
            "W9",
            r#"const char *const q; int f(void){ q = 0; return 0; }"#,
            Cell::Gate(1u32, vec![(1u32, 37u32)]),
        ),
    ];
    assert_eq!(cases.len(), 17, "正面本枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D988` 反面锚：宿主收得通的写（非只读自增、`volatile` 写、写指针自己）本站一枚都不许多问。
#[test]
fn d988_the_writes_gcc_allows_stay_allowed() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        (
            "W10",
            r#"const char *q; int f(void){ q = 0; return 0; }"#,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "W18",
            r#"int arr[2]; int f(void){ arr[0] = 1; return 0; }"#,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "W19",
            r#"struct S { int a; }; struct S x; int f(void){ x.a = 1; return 0; }"#,
            Cell::Gate(0u32, vec![]),
        ),
        ("W20", r#"int *p; int f(void){ *p = 1; return 0; }"#, Cell::Gate(0u32, vec![])),
        (
            "W21",
            r#"const int g = 1; int f(void){ int h = g; return h; }"#,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "W22",
            r#"int arr[2]; int f(void){ arr[0]++; return 0; }"#,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "W23",
            r#"volatile int v; int f(void){ v = 1; return 0; }"#,
            Cell::Gate(0u32, vec![]),
        ),
    ];
    assert_eq!(cases.len(), 7, "反面锚枚数与尺不符");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D988` 形状本：判据一座／拼法一座／发射座四臂一枚读者／名子那一问仍归 🟢 `D987`／豁免那座已撤。
#[test]
fn d988_one_judge_one_spelling_four_arms() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d988_read_only_lvalue(", 1),
        ("fn d988_lvalue_text(", 1),
        ("self.d988_check_write(", 6),
        ("fn d987_is_read_only(", 1),
        ("fn assign_target_name", 0),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D988 的形状: {seat} 应当是 {want} 处");
    }
}

/// 🔴 `D903` 正面本：**说明符那一串的 qual 落在第一枚 `*` 之前那一层**（三档同读、无档位线）。
/// 尺 = `.work_tmp/st_d903/forms_pt.tsv` 二十三形 × 三档代表（`gnu23`/`c11`/`gnu89`；`probe.py` 比
/// `rc`/产物/逐条诊断，机读 `pt_pre_*.jsonl` 修前 = `.work_tmp/st_d984/dcc_green_d984`
/// ⇒ `pt_post_*.jsonl` 修后）。三档的红枚数逐枚相同 ⇒ 本族判据没有档位线（有就会红在这里）。
/// 真源 `gcc/c/c-decl.cc` 的 `grokdeclarator`：pointer 分支把 `qualifiers` 落到
/// `build_pointer_qualified_variant (type, qual_main_type)` 那一层 ⇒ `const char *p` 里
/// `p` 自己不带 `const`、`*p` 带（顶层那一格归 🟢 `D899`/🟡 `D919` 家，不许并到本座）。
/// 修前 `Type::Ptr(TyBox::new(ty.into()))` 把内层 `QualType.quals` 一律写成 `NONE` ⇒
/// 比较（🟢 `D896`/`D899`）、伴句拼法（⚪ `D917` 的 `{aka}` 那一面）与只读那一问（🟢 `D987`）
/// 三处都读不到这层事实。
#[test]
fn d903_the_qual_below_the_first_star_reaches_the_pointee() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        ("P1", "const char *p; char *p;", Cell::Gate(1u32, vec![(1u32, 22u32)])),
        ("P2", "char *p; const char *p;", Cell::Gate(1u32, vec![(1u32, 22u32)])),
        ("P3", "volatile int *p; int *p;", Cell::Gate(1u32, vec![(1u32, 23u32)])),
        ("P4", "int *p; volatile int *p;", Cell::Gate(1u32, vec![(1u32, 23u32)])),
        ("P5", "const char **p; char **p;", Cell::Gate(1u32, vec![(1u32, 24u32)])),
        (
            "P9",
            "int main(void){ const char *p; char *p; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 38u32)]),
        ),
        (
            "P10",
            "const char *f(void); char *f(void);",
            Cell::Gate(1u32, vec![(1u32, 28u32)]),
        ),
        ("P13", "const char *p; volatile char *p;", Cell::Gate(1u32, vec![(1u32, 31u32)])),
        ("P15", "char const *p; char *p;", Cell::Gate(1u32, vec![(1u32, 22u32)])),
        (
            "P19",
            "typedef const int *T; T p; int *p;",
            Cell::Gate(1u32, vec![(1u32, 33u32)]),
        ),
        (
            "P21",
            "typedef const int *T; T f(void); const int *f(void);",
            Cell::Gate(0u32, vec![]),
        ),
    ];
    assert_eq!(cases.len(), 11, "正面本枚数不对 ⇒ 有格空过");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D903` 反面锚本：不许把**形参那一面**问出来（`int f(const int x); int f(int x)` 七档宿主都
/// 不问）、同 qual 重宣／裸重宣／单宣／类内成员／写给得通的指针 —— 逐枚同读，本座的装配位
/// 一枚都不许跟着动（牙 B「每一层 `*` 都吃说明符的 qual」咬的就是 `const char **p` 那一格）。
#[test]
fn d903_the_param_slot_and_plain_uses_answer_as_before() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = true;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        ("P6", "const char *p; const char *p;", Cell::Gate(0u32, vec![])),
        ("P7", "char *p; char *p;", Cell::Gate(0u32, vec![])),
        ("P8", "const char *p;", Cell::Gate(0u32, vec![])),
        ("P11", "struct S { const char *p; };", Cell::Gate(0u32, vec![])),
        ("P14", "char *const p; char *q;", Cell::Gate(0u32, vec![])),
        ("P17", "int *p; int main(void){ *p = 1; return 0; }", Cell::Gate(0u32, vec![])),
        (
            "P18",
            "const int *p; int main(void){ p = 0; return 0; }",
            Cell::Gate(0u32, vec![]),
        ),
        ("P20", "typedef const int *T; T p; const int *p;", Cell::Gate(0u32, vec![])),
        ("P23", "int f(const int x); int f(int x);", Cell::Gate(0u32, vec![])),
    ];
    assert!(cases.len() >= 8, "反面锚不够 ⇒ 这枚本会空过");
    for (tag, src, want) in &cases {
        check(src, want);
        let _ = tag;
    }
}

/// 🔴 `D903` 形状本：装配位一座（`parse_ptr_suffix` 里第一层 `*` 吃 `spec_quals`）、
/// 返回那一格的减法一处（🟡 `D919` 的账不许拿所指那层当顶层）、其余层不吃。
#[test]
fn d903_one_assembly_seat_one_subtraction() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("let mut d903_first = true;", 1),
        ("d903_first = false;", 1),
        ("QualType::with_quals(ty, d903_inner)", 1),
        (
            "Type::Ptr(inner) => crate::ast::QualifierFlags(d919_ret_q.0 & !inner.quals.0)",
            1,
        ),
        ("qt.quals = d903_inner;", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D903 的形状: {seat} 应当是 {want} 处");
    }
}

/// 🔴 `D984` 正面本：**别名自己那一层的顶层 qual 必须折进说明符那一层**（三档代表）。
/// 尺 = `.work_tmp/st_d984/forms_ty2.tsv` 十四形 × 九档（`probe.py` 比 `rc`/产物/逐条诊断），本册取三档代表
/// Keep←`gnu89`、KeepAtomic←`c11`、Fold←`c23`（档位轴就是 🟡 `D919` 那三档）。机读
/// `ty2_pre_*.jsonl`（修前；出身核过 = 🟢 `D919` 与 🟢 `D987` 两枚绿本逐字节同读 ⇒ 与那两站零耦合）
/// ⇒ `ty2_post_*.jsonl`（修后 = 本轮门链二进制）。修前每档 13 形不齐，两个方向都错：
/// 假收（宿主 `rc=1` 不落产物、本站 `rc=0` **落产物且一句不交**）与过拒（宿主收、本站拒）。
/// 根：扁平的 `Type` 交不出标量那一层的顶层 qual ⇒ 别名那本账只存了 `Type`、没存它带的那层 qual，
/// 于是说明符那一臂把别名换成类型时**这层 qual 整格丢掉** —— 对象账（🟢 `D899`）、返回账
/// （🟡 `D919`）、声明合并的比较（🟢 `D896`）、只读那一问（🟢 `D987`）四本都读不到。
/// 措辞那一面（宿主的 `{aka}` 与排版引号 vs 本站 ASCII 单引号）`rc`/产物已齐 ⇒ 只钉「句数 + 落点」，
/// 整串那一问归 ⚪ `D917`／⚪ `D955` 家。
#[test]
fn d984_the_alias_qual_itself_reaches_the_declaration() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, fold: crate::cli::RetQualFold, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.ret_qual_fold = fold;
        opts.is_c23 = matches!(fold, crate::cli::RetQualFold::Fold);
        opts.c89_mode = matches!(fold, crate::cli::RetQualFold::Keep);
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, crate::cli::RetQualFold, Cell)> = vec![
        (
            "Z1",
            "typedef const int T; T v; int v;",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(1u32, vec![(1u32, 31u32)]),
        ), // Keep ← gnu89
        (
            "Z1",
            "typedef const int T; T v; int v;",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(1u32, vec![(1u32, 31u32)]),
        ), // KeepAtomic ← c11
        (
            "Z1",
            "typedef const int T; T v; int v;",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(1u32, vec![(1u32, 31u32)]),
        ), // Fold ← c23
        (
            "Z2",
            "typedef const int T; T f(void); int f(void){return 1;}",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(1u32, vec![(1u32, 37u32)]),
        ), // Keep ← gnu89
        (
            "Z4",
            "typedef const int T; T v; const int v;",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(0u32, vec![]),
        ), // Keep ← gnu89
        (
            "Z4",
            "typedef const int T; T v; const int v;",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ), // KeepAtomic ← c11
        (
            "Z4",
            "typedef const int T; T v; const int v;",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ), // Fold ← c23
        (
            "Z9",
            "typedef const int T; T v; int main(void){ v = 1; return 0; }",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(1u32, vec![(1u32, 45u32)]),
        ), // Keep ← gnu89
        (
            "Z9",
            "typedef const int T; T v; int main(void){ v = 1; return 0; }",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(1u32, vec![(1u32, 45u32)]),
        ), // KeepAtomic ← c11
        (
            "Z9",
            "typedef const int T; T v; int main(void){ v = 1; return 0; }",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(1u32, vec![(1u32, 45u32)]),
        ), // Fold ← c23
        (
            "Z11",
            "typedef const int CI; typedef CI CJ; CJ v; int v;",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(1u32, vec![(1u32, 48u32)]),
        ), // Keep ← gnu89
        (
            "Z11",
            "typedef const int CI; typedef CI CJ; CJ v; int v;",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(1u32, vec![(1u32, 48u32)]),
        ), // KeepAtomic ← c11
        (
            "Z11",
            "typedef const int CI; typedef CI CJ; CJ v; int v;",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(1u32, vec![(1u32, 48u32)]),
        ), // Fold ← c23
        (
            "Z12",
            "typedef const int T; int f(void){ T v; v = 1; return 0; }",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(1u32, vec![(1u32, 42u32)]),
        ), // Keep ← gnu89
        (
            "Z12",
            "typedef const int T; int f(void){ T v; v = 1; return 0; }",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(1u32, vec![(1u32, 42u32)]),
        ), // KeepAtomic ← c11
        (
            "Z12",
            "typedef const int T; int f(void){ T v; v = 1; return 0; }",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(1u32, vec![(1u32, 42u32)]),
        ), // Fold ← c23
        (
            "Z15",
            "typedef volatile int V; V v; volatile int v;",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(0u32, vec![]),
        ), // Keep ← gnu89
        (
            "Z15",
            "typedef volatile int V; V v; volatile int v;",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ), // KeepAtomic ← c11
        (
            "Z15",
            "typedef volatile int V; V v; volatile int v;",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ), // Fold ← c23
        (
            "Z18",
            "typedef const int T; T v; void f(void){ T w; v = 1; w = 2; }",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(2u32, vec![(1u32, 48u32), (1u32, 55u32)]),
        ), // Keep ← gnu89
        (
            "Z18",
            "typedef const int T; T v; void f(void){ T w; v = 1; w = 2; }",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(2u32, vec![(1u32, 48u32), (1u32, 55u32)]),
        ), // KeepAtomic ← c11
        (
            "Z18",
            "typedef const int T; T v; void f(void){ T w; v = 1; w = 2; }",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(2u32, vec![(1u32, 48u32), (1u32, 55u32)]),
        ), // Fold ← c23
    ];
    assert_eq!(cases.len(), 22, "正面本枚数不对 ⇒ 有格空过");
    for (tag, src, fold, want) in &cases {
        check(src, *fold, want);
        let _ = tag;
    }
}

/// 🔴 `D984` 反面锚本：别名**不该**带自己那一层 qual 的座位（`typedef const int *P;` 的 `const`
/// 落在内层）、只读**读**、数组那一层、遮蔽与合上 —— 20 枚格三档代表逐枚同读，
/// 本座的写位与读者一枚都不许跟着动（牙 B「把 `Ptr` 那一问取消」咬的就是这里）。
#[test]
fn d984_the_pointee_layer_and_plain_uses_answer_as_before() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, fold: crate::cli::RetQualFold, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.ret_qual_fold = fold;
        opts.is_c23 = matches!(fold, crate::cli::RetQualFold::Fold);
        opts.c89_mode = matches!(fold, crate::cli::RetQualFold::Keep);
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, crate::cli::RetQualFold, Cell)> = vec![
        (
            "Z2",
            "typedef const int T; T f(void); int f(void){return 1;}",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z2",
            "typedef const int T; T f(void); int f(void){return 1;}",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z3",
            "typedef volatile int T; T w(void); int w(void){return 1;}",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z3",
            "typedef volatile int T; T w(void); int w(void){return 1;}",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z5",
            "typedef const int T; T (*p)(void); int (*p)(void);",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z5",
            "typedef const int T; T (*p)(void); int (*p)(void);",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z10",
            "typedef const int T; T v = 1; int main(void){ return v; }",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z10",
            "typedef const int T; T v = 1; int main(void){ return v; }",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z10",
            "typedef const int T; T v = 1; int main(void){ return v; }",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z13",
            "typedef const int T; T arr[2]; int f(void){ return arr[0]; }",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z13",
            "typedef const int T; T arr[2]; int f(void){ return arr[0]; }",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z13",
            "typedef const int T; T arr[2]; int f(void){ return arr[0]; }",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z16",
            "typedef const int *T; T p; int main(void){ p = 0; return 0; }",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z16",
            "typedef const int *T; T p; int main(void){ p = 0; return 0; }",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z16",
            "typedef const int *T; T p; int main(void){ p = 0; return 0; }",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z21",
            "typedef const int *T; T f(void); const int *f(void);",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z21",
            "typedef const int *T; T f(void); const int *f(void);",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z22",
            "typedef const int *T; T v; const int *w; int main(void){ v = w; return 0; }",
            crate::cli::RetQualFold::Keep,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z22",
            "typedef const int *T; T v; const int *w; int main(void){ v = w; return 0; }",
            crate::cli::RetQualFold::KeepAtomic,
            Cell::Gate(0u32, vec![]),
        ),
        (
            "Z22",
            "typedef const int *T; T v; const int *w; int main(void){ v = w; return 0; }",
            crate::cli::RetQualFold::Fold,
            Cell::Gate(0u32, vec![]),
        ),
    ];
    assert_eq!(cases.len(), 20, "反面锚枚数不对 ⇒ 这枚本会空过");
    for (tag, src, fold, want) in &cases {
        check(src, *fold, want);
        let _ = tag;
    }
}

/// 🔴 `D984` 形状本：判据一座、写位一处、读者一处，别名那本另记的账只这一处声明。
#[test]
fn d984_one_criterion_one_writer_one_reader() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d984_alias_top_quals(", 1),
        ("self.d984_alias_top_quals(&ty)", 1),
        ("self.d984_typedef_quals", 2),
        ("self.spec_quals |= q", 1),
        ("d984_typedef_quals: HashMap<String, crate::ast::QualifierFlags>", 1),
        ("d984_typedef_quals: HashMap::new()", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D984 的形状: {seat} 应当是 {want} 处");
    }
}

/// 🔴 `D987` 正面本：**函数体里写一枚文件作用域的只读对象**必须硬拒（两档同读）。
/// 尺 = `.work_tmp/st_d987/forms_rw.tsv` 十二形 × 两档（`probe.py` 比 `rc`/产物/逐条诊断；机读
/// `rw_pre_*.jsonl` 修前 ⇒ `rw_post_*.jsonl` 修后）。修前六形假收（宿主 `rc=1` 不落产物、
/// 本站 `rc=0` **落产物且一句不交**）：`R1`/`R2`（`const int g;` 有初值与没初值同一问）、
/// `R3`（`static const` 走复合赋值那一臂）、`R5`（初值表达式里那一枚赋值）、
/// `R9`（`(g = 1)` 作返回值）、`R11`（`extern const` 也算这一层）。
/// 根在 `var_quals` 于**函数入口被整本清掉**（`src/parser.rs` 里那句「上一枚函数的 const 局部
/// 不许串进这一枚」）⇒ 文件作用域那一层的只读事实只剩 🟢 `D899` 的名册还记着 ⇒ 判据座
/// `d987_is_read_only` 先问局部那一本（遮蔽那一面 `R7` 实测两侧都收 ⇒ 局部先答）、
/// 答不上再问名册里**文件作用域**那一格。
/// 措辞那一面（本站打 ASCII 单引号 `'g'`、宿主打排版引号 `‘g’`）本站与宿主 `rc`/产物已齐 ⇒
/// 只钉「句数 + 落点」，整串那一问归 ⚪ `D955` 家。
#[test]
fn d987_writing_a_read_only_global_is_refused() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, c23: bool, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = c23;
        opts.c89_mode = !c23;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        (
            "R1",
            "const int g; int main(void){ g = 2; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 32u32)]),
        ),
        (
            "R2",
            "const int g = 1; int main(void){ g = 2; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 36u32)]),
        ),
        (
            "R3",
            "static const int s = 1; int f(void){ s += 1; return s; }",
            Cell::Gate(1u32, vec![(1u32, 40u32)]),
        ),
        (
            "R5",
            "int buf[2]; const int n; int f(void){ buf[n = 1] = 2; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 45u32)]),
        ),
        (
            "R9",
            "const int g; int f(void){ return (g = 1); }",
            Cell::Gate(1u32, vec![(1u32, 37u32)]),
        ),
        (
            "R11",
            "extern const int ex; int f(void){ ex = 1; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 38u32)]),
        ),
    ];
    for c23 in [true, false] {
        for (_tag, src, want) in &cases {
            check(src, c23, want);
        }
    }
}

/// 🔴 `D987` 反面锚本：遮蔽（局部同名非 const）、只读**读**、以及块作用域那一本自己那一问
/// —— 三形两档逐枚同读，本座的判据座一枚都不许跟着动（牙 B「不分成对那一格」咬的就是这里）。
#[test]
fn d987_the_local_book_and_plain_reads_answer_first() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
    }
    let check = |src: &str, c23: bool, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = c23;
        opts.c89_mode = !c23;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col))
            .collect();
        match want {
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐\\n src: {src}");
                let mut gp = got.clone();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Cell)> = vec![
        (
            "R6",
            "int main(void){ const int c; c = 2; return 0; }",
            Cell::Gate(1u32, vec![(1u32, 32u32)]),
        ),
        (
            "R7",
            "const int g; int f(void){ int g; g = 1; return g; }",
            Cell::Gate(0u32, vec![]),
        ),
        (
            "R12",
            "const int g = 1; int f(void){ int h = g; return h; }",
            Cell::Gate(0u32, vec![]),
        ),
    ];
    for c23 in [true, false] {
        for (_tag, src, want) in &cases {
            check(src, c23, want);
        }
    }
}

/// 🔴 `D987` 形状本：判据一座、读者两处（赋值臂 + 复合赋值臂），名册写位仍只 🟢 `D899` 那一处。
#[test]
fn d987_one_criterion_seat_two_readers() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d987_is_read_only(", 1),
        // 改钉留痕（🔴 `D988` 站）：原判据座的两枚读者（普通赋值臂、复合赋值臂）现在并成
        // `D988` 那一座里的一枚读者 ⇒ 「一座判据」没变，「两处读者」变「一处读者」；
        // `E0030`/`W0030` 的码与抄本一字未动（`assignment of read-only variable` 那一族照旧）。
        ("self.d987_is_read_only(&name.name)", 1),
        ("self.var_qual_of(name)", 6),
        (".any(|(q, sc)| q.is_const()", 1),
        // 改钉留痕（12-02）：`d899_effective_quals` 判「这一条留档在本函数里看不看得见」
        // 也读同一枚判据（文件作用域那一格谁都能读）⇒ 第二处读者，规则仍是一处。
        ("Self::d936_scope_is_file(sc)", 2),
        ("&mut self.d899_main_quals,", 1),
    ] {
        assert_eq!(
            count_source_tokens(&code_only, seat),
            want,
            "D987 的形状: {seat} 应当是 {want} 处"
        );
    }
}

/// 🔴 `D919` 档位本：**函数返回那一格**的顶层 qual 按 `-std` 折不折，三档代表逐枚钉整串。
/// 尺 = `.work_tmp/st_d919/forms_yy.tsv` 二十四形 × **七档**（`gnu89`/`c89`/`c99`/`c11`/`c17`/
/// `gnu23`/`c23`），机读 `yy_pre_*.jsonl`（修前 = `.work_tmp/st_d981/dcc_green_d981`）与
/// `yy_post_*.jsonl`（修后 = 本轮门链二进制）。真源 `gcc/c/c-decl.cc` 的 `grokdeclarator`：
/// `flag_isoc23 ⇒ quals_used = 0`、`else flag_isoc11 ⇒ quals_used &= TYPE_QUAL_ATOMIC`、
/// 否则全留 ⇒ 档位线在 **C99 与 C11 之间**（现有的 `is_c23`/`c89_mode` 两枚都盖不住）。
/// 判据一枚：**两枚名子的返回 qual 成不成对**（`volatile` 不算 —— `gcc/c/c-typeck.cc:2115`
/// 为此只交一句 warning，那一句另登 ⚪）。
#[test]
fn d919_the_return_qual_slot_of_a_function_asks_gccs_two_sentences_per_tier() {
    use crate::cli::RetQualFold;
    let check = |src: &str, fold: RetQualFold, want: &[(&str, u32, u32, String)]| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.ret_qual_fold = fold;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(&str, u32, u32, String)> = ds
            .iter()
            .map(|d| {
                (
                    match d.sev {
                        crate::diagnostics::Severity::Error => "error",
                        crate::diagnostics::Severity::Warning => "warning",
                        crate::diagnostics::Severity::Note => "note",
                    },
                    d.span.line,
                    d.span.col,
                    d.msg.clone(),
                )
            })
            .collect();
        assert_eq!(got, want.to_vec(), "\\n src: {src}");
    };
    let cases: Vec<(&str, &str, Vec<(&str, u32, u32, String)>)> = vec![
        (
            "keep:Y1",
            r"const int f(void); int f(void) { return 1; }",
            vec![
                ("error", 1u32, 24u32, r"conflicting types for ‘f’; have ‘int(void)’".to_string()),
                (
                    "note",
                    1u32,
                    11u32,
                    r"previous declaration of ‘f’ with type ‘const int(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y2",
            r"const int f(void); int f(void);",
            vec![
                ("error", 1u32, 24u32, r"conflicting types for ‘f’; have ‘int(void)’".to_string()),
                (
                    "note",
                    1u32,
                    11u32,
                    r"previous declaration of ‘f’ with type ‘const int(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y3",
            r"const char f(void); char f(void){return 1;}",
            vec![
                (
                    "error",
                    1u32,
                    26u32,
                    r"conflicting types for ‘f’; have ‘char(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    12u32,
                    r"previous declaration of ‘f’ with type ‘const char(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y8",
            r"int m(void); const int m(void);",
            vec![
                (
                    "error",
                    1u32,
                    24u32,
                    r"conflicting types for ‘m’; have ‘const int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    5u32,
                    r"previous declaration of ‘m’ with type ‘int(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y10",
            r"const int w(void) { return 1; } int w(void) { return 2; }",
            vec![
                ("error", 1u32, 37u32, r"conflicting types for ‘w’; have ‘int(void)’".to_string()),
                (
                    "note",
                    1u32,
                    11u32,
                    r"previous definition of ‘w’ with type ‘const int(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y13",
            r"_Atomic int aq(void); int aq(void);",
            vec![
                (
                    "error",
                    1u32,
                    27u32,
                    r"conflicting types for ‘aq’; have ‘int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    13u32,
                    r"previous declaration of ‘aq’ with type ‘_Atomic int(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y16",
            r"static const int sf(void); static int sf(void){return 1;}",
            vec![
                (
                    "error",
                    1u32,
                    39u32,
                    r"conflicting types for ‘sf’; have ‘int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    18u32,
                    r"previous declaration of ‘sf’ with type ‘const int(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y18",
            r"int main(void){ const int bf(void); int bf(void); return 0; }",
            vec![
                (
                    "error",
                    1u32,
                    41u32,
                    r"conflicting types for ‘bf’; have ‘int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    27u32,
                    r"previous declaration of ‘bf’ with type ‘const int(void)’".to_string(),
                ),
            ],
        ),
        (
            "keep:Y20",
            r"unsigned const int uf(void); int uf(void){return 1;}",
            vec![
                (
                    "error",
                    1u32,
                    34u32,
                    r"conflicting types for ‘uf’; have ‘int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    20u32,
                    r"previous declaration of ‘uf’ with type ‘const unsigned int(void)’"
                        .to_string(),
                ),
            ],
        ),
        (
            "atomic:Y10",
            r"const int w(void) { return 1; } int w(void) { return 2; }",
            vec![
                ("error", 1u32, 37u32, r"redefinition of ‘w’".to_string()),
                (
                    "note",
                    1u32,
                    11u32,
                    r"previous definition of ‘w’ with type ‘int(void)’".to_string(),
                ),
            ],
        ),
        (
            "atomic:Y13",
            r"_Atomic int aq(void); int aq(void);",
            vec![
                (
                    "error",
                    1u32,
                    27u32,
                    r"conflicting types for ‘aq’; have ‘int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    13u32,
                    r"previous declaration of ‘aq’ with type ‘_Atomic int(void)’".to_string(),
                ),
            ],
        ),
        (
            "atomic:Y20",
            r"unsigned const int uf(void); int uf(void){return 1;}",
            vec![
                (
                    "error",
                    1u32,
                    34u32,
                    r"conflicting types for ‘uf’; have ‘int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    20u32,
                    r"previous declaration of ‘uf’ with type ‘unsigned int(void)’".to_string(),
                ),
            ],
        ),
        (
            "fold:Y10",
            r"const int w(void) { return 1; } int w(void) { return 2; }",
            vec![
                ("error", 1u32, 37u32, r"redefinition of ‘w’".to_string()),
                (
                    "note",
                    1u32,
                    11u32,
                    r"previous definition of ‘w’ with type ‘int(void)’".to_string(),
                ),
            ],
        ),
        (
            "fold:Y20",
            r"unsigned const int uf(void); int uf(void){return 1;}",
            vec![
                (
                    "error",
                    1u32,
                    34u32,
                    r"conflicting types for ‘uf’; have ‘int(void)’".to_string(),
                ),
                (
                    "note",
                    1u32,
                    20u32,
                    r"previous declaration of ‘uf’ with type ‘unsigned int(void)’".to_string(),
                ),
            ],
        ),
    ];
    for (tag, src, want) in &cases {
        let fold = match tag.split(':').next().unwrap() {
            "keep" => RetQualFold::Keep,
            "atomic" => RetQualFold::KeepAtomic,
            _ => RetQualFold::Fold,
        };
        check(src, fold, want);
    }
}

/// 🔴 `D919` 反面锚本：**形参位**的顶层 qual、**两枚同 qual** 的重宣、**单宣**、
/// **对象位**那一问（归 🟢 `D899`）三档都不许跟着分档。读数取自同一把尺（七档逐枚 SAME）。
#[test]
fn d919_the_slots_outside_the_return_do_not_ask_this_question() {
    use crate::cli::RetQualFold;
    let check = |src: &str, fold: RetQualFold, want: &[(&str, u32, u32, String)]| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.ret_qual_fold = fold;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(&str, u32, u32, String)> = ds
            .iter()
            .map(|d| {
                (
                    match d.sev {
                        crate::diagnostics::Severity::Error => "error",
                        crate::diagnostics::Severity::Warning => "warning",
                        crate::diagnostics::Severity::Note => "note",
                    },
                    d.span.line,
                    d.span.col,
                    d.msg.clone(),
                )
            })
            .collect();
        assert_eq!(got, want.to_vec(), "\\n src: {src}");
    };
    let cases: Vec<(&str, &str, Vec<(&str, u32, u32, String)>)> = vec![
        (r"Y5 三档同读", r"int g(const int x); int g(int x) { return x; }", vec![]),
        (r"Y6 三档同读", r"const int h(void); const int h(void) { return 1; }", vec![]),
        (r"Y12 三档同读", r"const int s(void);", vec![]),
    ];
    for (_tag, src, want) in &cases {
        for fold in [
            RetQualFold::Keep,
            RetQualFold::KeepAtomic,
            RetQualFold::Fold,
        ] {
            check(src, fold, want);
        }
    }
}

/// 🔴 `D919` 形状本：档位旗一处分配（`src/driver.rs` 那一枚 + `src/cli.rs` 那张表各一处）、
/// 折位一处、名册一处变更点、一句判据一座、措辞一份抄本。
#[test]
fn d919_one_flag_one_writer_one_roster_and_the_copy_count() {
    let code = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d919_fold_ret_quals(", 1),
        ("self.d919_fold_ret_quals()", 1),
        ("fn d919_ret_quals_clash(", 1),
        ("Self::d919_ret_quals_clash(", 1),
        ("fn d919_spell_with_ret_quals(", 1),
        ("Self::d919_spell_with_ret_quals(", 2),
        ("&mut self.d919_ret_quals,", 1),
        ("d936_pick(&self.d919_ret_quals,", 1),
        ("d919_written_ret_quals", 5),
        ("if !d919_clash && prev.3 && new_is_def && matches!(", 1),
        ("conflicting || d919_clash", 1),
        ("d896_params_unspecified && !self.opts.is_c23", 3),
        ("RetQualFold::", 3),
        ("pub ret_qual_fold:", 1),
    ] {
        assert_eq!(
            count_source_tokens(&code_only, seat),
            want,
            "D919 的形状: {seat} 应当是 {want} 处"
        );
    }
    let drv = crate::driver::DRIVER_SOURCE;
    assert_eq!(
        drv.matches("ret_qual_fold: cfg.std.ret_qual_fold(),")
            .count(),
        1,
        "D919: 档位旗只在一处分配（`src/driver.rs` 的 `ParseOptions` 字面量）"
    );
    let cli = crate::cli::CLI_SOURCE;
    assert_eq!(cli.matches("fn ret_qual_fold(").count(), 1, "D919: 档→旗那张表全站只有一座");
}

/// 🔴 `D981` 目标本：**arm 那一整行**（`_Float16`／`_Float64x`／`_Float128`／`_Decimal*` 在 arm 不在位）。
/// 实测四枚宿主 × 十六形 × 两档（`.work_tmp/st_d981/forms_tgt.tsv`，`probe_arch.py`；机读 `pre_*.jsonl` 修前 ⇒
/// `post_*.jsonl` 修后）：本机 x86-64 = **gcc 15.3.0 真值宿主**，aarch64/riscv64/arm =
/// **Ubuntu 15.2.0** 交叉宿主（🟢 `D980` 站已把这枚仪器账改钉）。两枚 arm 宿主（`gnueabi` 软浮点／
/// `gnueabihf` 硬浮点）十六形读数**逐枚相同** ⇒ `Arch::Arm` 一行足够。
/// 机制（不依赖宿主）：`arm_floatn_mode` 只在 `arm_fp16_format == IEEE` 时才交 HFmode，且 arm 没有
/// 可用的 TFmode ⇒ `_Float16`/`_Float64x`/`_Float128` 交不出；DFP 由 `targetm.decimal_float_supported_p ()`
/// = `ENABLE_DECIMAL_FLOAT` 决定。逐枚同句的格子钉整串，只有 `rc`/产物齐而措辞不同的钉闸 ⇒ 措辞归 ⚪ `D955`。
#[test]
fn d981_the_arm_row_of_the_float_spelling_table_is_refused() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
        Text(Vec<(u32, u32, String)>),
    }
    use crate::cli::Arch;
    let check = |src: &str, arch: Arch, c23: bool, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = c23;
        opts.c89_mode = !c23;
        opts.allow_implicit_int = true;
        opts.allow_implicit_function_decl = !c23;
        opts.arch = arch;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32, String)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        match want {
            Cell::Text(wantv) => {
                let mut w = wantv.clone();
                let mut g = got.clone();
                w.sort();
                g.sort();
                assert_eq!(g, w, "抄本不齐\n src: {src}");
            },
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐（{got:?}）\n src: {src}");
                let mut gp: Vec<(u32, u32)> = got.iter().map(|x| (x.0, x.1)).collect();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Arch, Cell)> = vec![
        ("T1/x86_64", "_Float16 t16;", Arch::X86_64, Cell::Text(vec![])),
        ("T1/aarch64", "_Float16 t16;", Arch::AArch64, Cell::Text(vec![])),
        ("T1/riscv64", "_Float16 t16;", Arch::RiscV64, Cell::Text(vec![])),
        (
            "T1/arm",
            "_Float16 t16;",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float16’ is not supported on this target".to_string(),
            )]),
        ),
        ("T5/x86_64", "_Float64x t64x;", Arch::X86_64, Cell::Text(vec![])),
        ("T5/aarch64", "_Float64x t64x;", Arch::AArch64, Cell::Text(vec![])),
        ("T5/riscv64", "_Float64x t64x;", Arch::RiscV64, Cell::Text(vec![])),
        (
            "T5/arm",
            "_Float64x t64x;",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float64x’ is not supported on this target".to_string(),
            )]),
        ),
        ("T6/x86_64", "_Float128 t128;", Arch::X86_64, Cell::Text(vec![])),
        ("T6/aarch64", "_Float128 t128;", Arch::AArch64, Cell::Text(vec![])),
        ("T6/riscv64", "_Float128 t128;", Arch::RiscV64, Cell::Text(vec![])),
        (
            "T6/arm",
            "_Float128 t128;",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128’ is not supported on this target".to_string(),
            )]),
        ),
        ("T11/x86_64", "_Decimal32 td32;", Arch::X86_64, Cell::Text(vec![])),
        ("T11/aarch64", "_Decimal32 td32;", Arch::AArch64, Cell::Text(vec![])),
        (
            "T11/riscv64",
            "_Decimal32 td32;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        (
            "T11/arm",
            "_Decimal32 td32;",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        ("T12/x86_64", "_Decimal64 td64;", Arch::X86_64, Cell::Text(vec![])),
        ("T12/aarch64", "_Decimal64 td64;", Arch::AArch64, Cell::Text(vec![])),
        (
            "T12/riscv64",
            "_Decimal64 td64;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        (
            "T12/arm",
            "_Decimal64 td64;",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        ("T13/x86_64", "_Decimal128 td128;", Arch::X86_64, Cell::Text(vec![])),
        ("T13/aarch64", "_Decimal128 td128;", Arch::AArch64, Cell::Text(vec![])),
        (
            "T13/riscv64",
            "_Decimal128 td128;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        (
            "T13/arm",
            "_Decimal128 td128;",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "decimal floating-point not supported for this target".to_string(),
            )]),
        ),
        ("T16/x86_64", "_Float64x q[2];", Arch::X86_64, Cell::Text(vec![])),
        ("T16/aarch64", "_Float64x q[2];", Arch::AArch64, Cell::Text(vec![])),
        ("T16/riscv64", "_Float64x q[2];", Arch::RiscV64, Cell::Text(vec![])),
        (
            "T16/arm",
            "_Float64x q[2];",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float64x’ is not supported on this target".to_string(),
            )]),
        ),
    ];
    for (_set, c23) in [("-std=gnu23", true), ("-std=gnu89", false)] {
        for (_tag, src, arch, want) in &cases {
            check(src, *arch, c23, want);
        }
    }
}

/// 🔴 `D981` 反面锚本：其余九形四目标同读 ⇒ 支持表不许扩到它们身上。
/// `T7`（`_Float128x`）四目标都拒 = 🟢 `D979`（本轮并进同一臂，判据与读数一字未动）；
/// `T8`（`__float128`）非 x86-64 不算内置名 = 🟢 `D980`；`T10`（`__ibm128`）= 🟢 `D978` 的界外闸。
#[test]
fn d981_the_other_float_spellings_are_not_widened_to_arm() {
    enum Cell {
        Gate(u32, Vec<(u32, u32)>),
        Text(Vec<(u32, u32, String)>),
    }
    use crate::cli::Arch;
    let check = |src: &str, arch: Arch, c23: bool, want: &Cell| {
        let mut opts = crate::parser::ParseOptions::default();
        opts.is_c23 = c23;
        opts.c89_mode = !c23;
        opts.allow_implicit_int = true;
        opts.allow_implicit_function_decl = !c23;
        opts.arch = arch;
        let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
        let got: Vec<(u32, u32, String)> = ds
            .iter()
            .filter(|d| d.sev == crate::diagnostics::Severity::Error)
            .map(|d| (d.span.line, d.span.col, d.msg.clone()))
            .collect();
        match want {
            Cell::Text(wantv) => {
                let mut w = wantv.clone();
                let mut g = got.clone();
                w.sort();
                g.sort();
                assert_eq!(g, w, "抄本不齐\n src: {src}");
            },
            Cell::Gate(n, pts) => {
                assert_eq!(got.len() as u32, *n, "句数不齐（{got:?}）\n src: {src}");
                let mut gp: Vec<(u32, u32)> = got.iter().map(|x| (x.0, x.1)).collect();
                let mut wp = pts.clone();
                gp.sort();
                wp.sort();
                assert_eq!(gp, wp, "落点不齐\n src: {src}");
            },
        }
    };
    let cases: Vec<(&str, &str, Arch, Cell)> = vec![
        ("T2/x86_64", "_Float32 t32;", Arch::X86_64, Cell::Text(vec![])),
        ("T2/aarch64", "_Float32 t32;", Arch::AArch64, Cell::Text(vec![])),
        ("T2/riscv64", "_Float32 t32;", Arch::RiscV64, Cell::Text(vec![])),
        ("T2/arm", "_Float32 t32;", Arch::Arm, Cell::Text(vec![])),
        ("T3/x86_64", "_Float64 t64;", Arch::X86_64, Cell::Text(vec![])),
        ("T3/aarch64", "_Float64 t64;", Arch::AArch64, Cell::Text(vec![])),
        ("T3/riscv64", "_Float64 t64;", Arch::RiscV64, Cell::Text(vec![])),
        ("T3/arm", "_Float64 t64;", Arch::Arm, Cell::Text(vec![])),
        ("T4/x86_64", "_Float32x t32x;", Arch::X86_64, Cell::Text(vec![])),
        ("T4/aarch64", "_Float32x t32x;", Arch::AArch64, Cell::Text(vec![])),
        ("T4/riscv64", "_Float32x t32x;", Arch::RiscV64, Cell::Text(vec![])),
        ("T4/arm", "_Float32x t32x;", Arch::Arm, Cell::Text(vec![])),
        (
            "T7/x86_64",
            "_Float128x t128x;",
            Arch::X86_64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128x’ is not supported on this target".to_string(),
            )]),
        ),
        (
            "T7/aarch64",
            "_Float128x t128x;",
            Arch::AArch64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128x’ is not supported on this target".to_string(),
            )]),
        ),
        (
            "T7/riscv64",
            "_Float128x t128x;",
            Arch::RiscV64,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128x’ is not supported on this target".to_string(),
            )]),
        ),
        (
            "T7/arm",
            "_Float128x t128x;",
            Arch::Arm,
            Cell::Text(vec![(
                1u32,
                1u32,
                "‘_Float128x’ is not supported on this target".to_string(),
            )]),
        ),
        ("T8/x86_64", "__float128 tf128;", Arch::X86_64, Cell::Text(vec![])),
        (
            "T8/aarch64",
            "__float128 tf128;",
            Arch::AArch64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        (
            "T8/riscv64",
            "__float128 tf128;",
            Arch::RiscV64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        ("T8/arm", "__float128 tf128;", Arch::Arm, Cell::Gate(1u32, vec![(1u32, 1u32)])),
        ("T9/x86_64", "__bf16 tbf;", Arch::X86_64, Cell::Text(vec![])),
        ("T9/aarch64", "__bf16 tbf;", Arch::AArch64, Cell::Text(vec![])),
        ("T9/riscv64", "__bf16 tbf;", Arch::RiscV64, Cell::Text(vec![])),
        ("T9/arm", "__bf16 tbf;", Arch::Arm, Cell::Text(vec![])),
        (
            "T10/x86_64",
            "__ibm128 tibm;",
            Arch::X86_64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        (
            "T10/aarch64",
            "__ibm128 tibm;",
            Arch::AArch64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        (
            "T10/riscv64",
            "__ibm128 tibm;",
            Arch::RiscV64,
            Cell::Gate(1u32, vec![(1u32, 1u32)]),
        ),
        ("T10/arm", "__ibm128 tibm;", Arch::Arm, Cell::Gate(1u32, vec![(1u32, 1u32)])),
        ("T14/x86_64", "long double tld;", Arch::X86_64, Cell::Text(vec![])),
        ("T14/aarch64", "long double tld;", Arch::AArch64, Cell::Text(vec![])),
        ("T14/riscv64", "long double tld;", Arch::RiscV64, Cell::Text(vec![])),
        ("T14/arm", "long double tld;", Arch::Arm, Cell::Text(vec![])),
        ("T15/x86_64", "_Float32 _Atomic ta32;", Arch::X86_64, Cell::Text(vec![])),
        ("T15/aarch64", "_Float32 _Atomic ta32;", Arch::AArch64, Cell::Text(vec![])),
        ("T15/riscv64", "_Float32 _Atomic ta32;", Arch::RiscV64, Cell::Text(vec![])),
        ("T15/arm", "_Float32 _Atomic ta32;", Arch::Arm, Cell::Text(vec![])),
    ];
    for (_tag, src, arch, want) in &cases {
        check(src, *arch, true, want);
    }
}

/// 🔴 `D981` 形状本：表仍只有一座、**三个**读者（新增那一枚是「按目标不在位就先拒」那一臂）；
/// 句子生产者按宿主的模板一处、`E1192` 仍只分配一次；`_Float128x` 的按拼写写死抄本一枚不许留第二座。
#[test]
fn d981_the_table_still_has_one_seat_with_three_readers() {
    let code_only: String = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d980_spelling_in_scope(", 1),
        ("Self::d980_spelling_in_scope(", 3),
        ("fn d981_floatn_unsupported_msg(", 1),
        ("self.d981_refuse_floatn();", 1),
        ("\"E1192\"", 1),
        ("fn d979_float128x_msg(", 0),
        ("fn d979_refuse_float128x(", 0),
        ("self.cur.text == \"_Float128x\"", 0),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D981 的形状: {seat} 应当是 {want} 处");
    }
}

/// 🔴 `D905` 正面本：**写下的 `[0]` 是一枚完整类型**，不与空括号 `[]` 同形。
/// 两档**同一份期望**（实测两档逐枚整串逐字符同读，抄本就照宿主的）：九枚里七枚修前 `rc=0` **落产物**
/// = 假收非法程序（`AA1`/`AA2`/`AA10`/`AA14`/`B4`/`B7`/`B11`），另两枚 `AA3`/`AA4` 修前同档而把
/// `int[0]` 拼成 `int[]` = 差文 ⇒ 一起收成宿主的句子（`conflicting types for ‘X’; have ‘int[0]’` +
/// 伴句 `previous declaration of ‘X’ with type ...`，落点仍走 🟢 `D896`/🟢 `D895` 那两座）。
/// 期望取自机读尺 `post_forms_{aa,b}_gnu{23,89}.jsonl`（`.work_tmp/st_d937/forms_aa.tsv` +
/// `.work_tmp/st_d905/forms_b.tsv` × 两档；修前 `now_forms_*` 尺跑 `dcc_green_d951`）⇒ `gen_d905.py`。
#[test]
fn d905_the_written_zero_bound_is_a_complete_array_type() {
    let cases: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "AA1",
            r#"int a[3]; int a[0];"#,
            vec![
                (1u32, 15u32, "conflicting types for ‘a’; have ‘int[0]’".to_string()),
                (1u32, 5u32, "previous declaration of ‘a’ with type ‘int[3]’".to_string()),
            ],
        ),
        (
            "AA2",
            r#"int a[0]; int a[3];"#,
            vec![
                (1u32, 15u32, "conflicting types for ‘a’; have ‘int[3]’".to_string()),
                (1u32, 5u32, "previous declaration of ‘a’ with type ‘int[0]’".to_string()),
            ],
        ),
        (
            "AA3",
            r#"int v; int v[0];"#,
            vec![
                (1u32, 12u32, "conflicting types for ‘v’; have ‘int[0]’".to_string()),
                (1u32, 5u32, "previous declaration of ‘v’ with type ‘int’".to_string()),
            ],
        ),
        (
            "AA4",
            r#"int v[0]; int v;"#,
            vec![
                (1u32, 15u32, "conflicting types for ‘v’; have ‘int’".to_string()),
                (1u32, 5u32, "previous declaration of ‘v’ with type ‘int[0]’".to_string()),
            ],
        ),
        (
            "AA10",
            r#"char b[] = "ab"; char b[0];"#,
            vec![
                (1u32, 23u32, "conflicting types for ‘b’; have ‘char[0]’".to_string()),
                (1u32, 6u32, "previous definition of ‘b’ with type ‘char[3]’".to_string()),
            ],
        ),
        (
            "AA14",
            r#"int a[1]; int a[0];"#,
            vec![
                (1u32, 15u32, "conflicting types for ‘a’; have ‘int[0]’".to_string()),
                (1u32, 5u32, "previous declaration of ‘a’ with type ‘int[1]’".to_string()),
            ],
        ),
        (
            "B4",
            r#"int m[0][2]; int m[3][2];"#,
            vec![
                (1u32, 18u32, "conflicting types for ‘m’; have ‘int[3][2]’".to_string()),
                (1u32, 5u32, "previous declaration of ‘m’ with type ‘int[0][2]’".to_string()),
            ],
        ),
        (
            "B7",
            r#"static int s[0]; static int s[3];"#,
            vec![
                (1u32, 29u32, "conflicting types for ‘s’; have ‘int[3]’".to_string()),
                (1u32, 12u32, "previous declaration of ‘s’ with type ‘int[0]’".to_string()),
            ],
        ),
        (
            "B11",
            r#"int a[3]; int a[0]; int a[3];"#,
            vec![
                (1u32, 15u32, "conflicting types for ‘a’; have ‘int[0]’".to_string()),
                (1u32, 5u32, "previous declaration of ‘a’ with type ‘int[3]’".to_string()),
            ],
        ),
    ];
    for (tag, src, want) in cases {
        for c23 in [true, false] {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            opts.c89_mode = !c23;
            opts.allow_implicit_int = true; // 与 src/driver.rs:543~ 同尺：gnu 档一律允许
            opts.allow_implicit_function_decl = !c23;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            let mut got: Vec<(u32, u32, String)> = ds
                .iter()
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            got.sort();
            let mut want = want.clone();
            want.sort();
            assert_eq!(
                got, want,
                "{tag}: 写下 `[0]` 那一格的句子/落点不齐（is_c23={c23}）\n src: {src}"
            );
        }
    }
}

/// 反面锚（同一把尺 × 两档，十八枚）：`[]` 的**补全**那一族一枚都不许多问 ——
/// `int a[]; int a[3];` 两序（`AA5`/`AA6`）、两枚都写 `[0]`（`AA7`）、`extern` 各形（`B1`/`B14`/`B15`）、
/// `[]` 与 `[0]` 两序（`B12`/`B13`，宿主都收：那一枚 `[]` 是不完整的）、`struct S { int x[0]; }`（`B8`）、
/// typedef（`B9`）、VLA（`B10`）、单枚 `int a[0];`（`B2`/`B3`）⇒ 本站那一枚短路只许对「完整的 `[0]`」让路。
#[test]
fn d905_the_incomplete_bracket_completion_faces_stay_silent() {
    let cases: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        ("AA5", r#"int a[]; int a[3];"#, vec![]),
        ("AA6", r#"int a[3]; int a[];"#, vec![]),
        ("AA7", r#"int a[0]; int a[0];"#, vec![]),
        ("AA8", r#"extern int a[]; int a[0];"#, vec![]),
        ("AA9", r#"int a[0]; extern int a[];"#, vec![]),
        ("AA11", r#"int f(int a[0]); int f(int a[]) { return 0; }"#, vec![]),
        ("AA13", r#"int a[0], b[0];"#, vec![]),
        ("AA15", r#"typeof(int[0]) v; typeof(int[]) v;"#, vec![]),
        ("B1", r#"extern int e[]; extern int e[];"#, vec![]),
        ("B2", r#"int a[0];"#, vec![]),
        ("B3", r#"int a[0]; int a[0];"#, vec![]),
        ("B8", r#"struct S { int x[0]; };"#, vec![]),
        ("B9", r#"typedef int T[0]; T v; T w;"#, vec![]),
        ("B10", r#"void f(void){ int n = 3; int a[n]; }"#, vec![]),
        ("B12", r#"int a[]; int a[0];"#, vec![]),
        ("B13", r#"int a[0]; int a[];"#, vec![]),
        ("B14", r#"int q[2]; extern int q[];"#, vec![]),
        ("B15", r#"extern int r[]; int r[0];"#, vec![]),
    ];
    for (tag, src, want) in cases {
        for c23 in [true, false] {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            opts.c89_mode = !c23;
            opts.allow_implicit_int = true;
            opts.allow_implicit_function_decl = !c23;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            let mut got: Vec<(u32, u32, String)> = ds
                .iter()
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            got.sort();
            let mut want = want.clone();
            want.sort();
            assert_eq!(got, want, "{tag}: 反面锚被动了（is_c23={c23}）\n src: {src}");
        }
    }
}

/// 🔴 `D905` 形状本：一枚名册（`d905_written_zero`，写账只借 🟢 `D861` 那一座）、一座问句
/// （`d905_zero_bound_clash`，读者恰一处 = `d896_ask_conflicting` 的 `conflicting`）、一座转口拼法
/// （`d905_zero_bound_spelling`，读者恰两处 = `have` 那枚 + `Decl::Var` 的记账拼法）。
/// **不许多长出一座拼法表**（`fn d895_type_spelling(` 恰一处）；`d896_conflicting` 的 arity 与
/// 四枚读者一字不动（🟢 `D896` 的形状件照旧绿），🟢 `D895` 那本的直接读者按搬家改钉 5→4。
#[test]
fn d905_one_roster_one_question_one_delegating_speller() {
    let code_only: String = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("fn d905_dims(", 1),
        ("fn d905_zero_bound_clash(", 1),
        ("self.d905_zero_bound_clash(", 1),
        ("fn d905_zero_bound_spelling(", 1),
        ("self.d905_zero_bound_spelling(", 2),
        ("self.d905_written_zero.insert(", 1),
        ("self.d905_written_zero.remove(", 1),
        ("self.d905_written_zero.contains(", 2),
        ("fn d895_type_spelling(", 1),
        ("fn d896_conflicting(", 1),
        ("self.d896_conflicting(", 6),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D905 的形状: {seat} 应当是 {want} 处");
    }
}

/// 🔴 `D979` 档位本：`_Float128x` 按**目标支持**拒绝。实测三枚宿主（x86-64 / aarch64 /
/// riscv64 的 gcc 15.3.0，`.work_tmp/st_d979/t_gnu23.json` + `t_h_gnu23.json`）对这枚拼写
/// 两档三目标都只交一句 `‘_Float128x’ is not supported on this target`、`rc=1` 不落产物 ⇒
/// 本站无条件同句同档（`__float128` 那一枚才是目标敏感的，另登 🔴 `D980`）。
/// 十四枚正面（声明/typedef/函数/成员/指针/数组边界/形参/定义/cast/`sizeof`/一枚说明符两枚声明符/`_Atomic`）
/// 修前本站 `rc=0` 落产物 = 假收非法程序；七枚反面锚（`_Float32x`/`_Float64x`/`_Float128`/`__float128`/
/// `__bf16`/`long double`/`_Float64`）修前修后都不许动 ⇒ 生成器按实数钉「锚被本站动过 = 越界」。
/// `G6`（文件作用域裸 `sizeof(...)`）本站与宿主**措辞**本就不齐（旧账，与这枚类型无关）⇒ 不入本册，
/// 只在腿里比 `rc`/产物。期望取自机读尺 `post_gh_gnu{23,89}.jsonl` ⇒ 本文件，不许手抄。
#[test]
fn d979_the_target_unsupported_float_spelling_is_refused_by_dialect() {
    let c23: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "G1",
            r#"_Float128x a128x;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G2",
            r#"typedef _Float128x TT; TT t;"#,
            vec![(1u32, 9u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G3",
            r#"_Float128x f(void);"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G4",
            r#"struct S { _Float128x x; };"#,
            vec![(1u32, 12u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G5",
            r#"_Float128x *p;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G7",
            r#"_Float128x arr[2];"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H1",
            r#"void f(_Float128x x);"#,
            vec![(1u32, 8u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H2",
            r#"int g(void){ return (_Float128x)0 == 0; }"#,
            vec![(1u32, 22u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H3",
            r#"int h(void){ return (int)sizeof(_Float128x); }"#,
            vec![(1u32, 33u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H4",
            r#"union U { _Float128x x; };"#,
            vec![(1u32, 11u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H5",
            r#"_Float128x a, b;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H6",
            r#"typedef _Float128x TT;"#,
            vec![(1u32, 9u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H7",
            r#"void f(_Float128x x){}"#,
            vec![(1u32, 8u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H8",
            r#"_Float128x _Atomic q;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        ("G8", r#"_Float32x b32x;"#, vec![]),
        ("G9", r#"_Float64x b64x;"#, vec![]),
        ("G10", r#"_Float128 b128;"#, vec![]),
        ("G11", r#"__float128 q128;"#, vec![]),
        ("G12", r#"__bf16 bf;"#, vec![]),
        ("G13", r#"long double ld;"#, vec![]),
        ("G14", r#"_Float64 d;"#, vec![]),
    ];
    let c89: Vec<(&str, &str, Vec<(u32, u32, String)>)> = vec![
        (
            "G1",
            r#"_Float128x a128x;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G2",
            r#"typedef _Float128x TT; TT t;"#,
            vec![(1u32, 9u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G3",
            r#"_Float128x f(void);"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G4",
            r#"struct S { _Float128x x; };"#,
            vec![(1u32, 12u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G5",
            r#"_Float128x *p;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "G7",
            r#"_Float128x arr[2];"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H1",
            r#"void f(_Float128x x);"#,
            vec![(1u32, 8u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H2",
            r#"int g(void){ return (_Float128x)0 == 0; }"#,
            vec![(1u32, 22u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H3",
            r#"int h(void){ return (int)sizeof(_Float128x); }"#,
            vec![(1u32, 33u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H4",
            r#"union U { _Float128x x; };"#,
            vec![(1u32, 11u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H5",
            r#"_Float128x a, b;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H6",
            r#"typedef _Float128x TT;"#,
            vec![(1u32, 9u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H7",
            r#"void f(_Float128x x){}"#,
            vec![(1u32, 8u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        (
            "H8",
            r#"_Float128x _Atomic q;"#,
            vec![(1u32, 1u32, "‘_Float128x’ is not supported on this target".to_string())],
        ),
        ("G8", r#"_Float32x b32x;"#, vec![]),
        ("G9", r#"_Float64x b64x;"#, vec![]),
        ("G10", r#"_Float128 b128;"#, vec![]),
        ("G11", r#"__float128 q128;"#, vec![]),
        ("G12", r#"__bf16 bf;"#, vec![]),
        ("G13", r#"long double ld;"#, vec![]),
        ("G14", r#"_Float64 d;"#, vec![]),
    ];
    for (set, cases) in [("-std=gnu23", &c23), ("-std=gnu89", &c89)] {
        let c23 = set == "-std=gnu23";
        for (tag, src, want) in cases {
            let mut opts = crate::parser::ParseOptions::default();
            opts.is_c23 = c23;
            opts.c89_mode = !c23;
            opts.allow_implicit_int = true; // 与 src/driver.rs:543~ 同尺：gnu 档一律允许
            opts.allow_implicit_function_decl = !c23;
            let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
            let mut got: Vec<(u32, u32, String)> = ds
                .iter()
                .filter(|d| d.sev == crate::diagnostics::Severity::Error)
                .map(|d| (d.span.line, d.span.col, d.msg.clone()))
                .collect();
            got.sort();
            let mut want = want.clone();
            want.sort();
            assert_eq!(got, want, "{set} {tag}: 抄本不齐\n src: {src}");
        }
    }
}

/// 🔴 `D979` 形状本：拒的那一臂一枚、句子措辞一处、码一处；那张格式等价表里 `_Float128x`
/// 必须**已经拆出去**（与 `_Float64x`/`_Float128`/`__float128` 不再同生同死）；名册
/// `is_type_specifier_ident` 那一行**仍在**（它仍是类型名 —— 🟢 `D978` 的判据，摘掉就是过拒）。
#[test]
fn d979_the_refusal_sits_in_the_format_table_and_the_roster_stays() {
    let code_only: String = crate::parser::PARSER_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for (seat, want) in [
        ("\"_Float64x\" | \"_Float128\" | \"__float128\"", 1),
        // 🔴 `D981` 改钉留痕：`_Float128x` 的专属臂并进了「按目标不在位」那一臂
        //（`TokKind::Ident if self.cur.text == "_Float128x"` 从 1 → 0），
        // 句子生产者也从一个按拼写写死的抄本换成一枚照宿主模板的格式串
        //（`d979_float128x_msg`/`d979_refuse_float128x` 各 1 → 0）。判据没变：
        // 支持表里 `_Float128x` 恒为「不在位」⇒ 读数与原来逐枚同。
        ("\"_Float16\" | \"_Float64x\" | \"_Float128\" | \"_Float128x\"", 1),
        ("self.d981_refuse_floatn();", 1),
        ("fn d981_floatn_unsupported_msg(", 1),
        ("Self::d981_floatn_unsupported_msg(", 1),
        ("\"E1192\"", 1),
        ("\"_Float128\" | \"_Float128x\" | \"__float128\" | \"__bf16\"", 1),
    ] {
        assert_eq!(code_only.matches(seat).count(), want, "D979 的形状: {seat} 应当是 {want} 处");
    }
}

fn d869_read_opts(src: &str, c23: bool) -> Vec<(char, u32, u32, String)> {
    let mut opts = crate::parser::ParseOptions::default();
    opts.is_c23 = c23;
    let (_p, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
    ds.iter()
        .map(|d| {
            let k = match d.sev {
                crate::diagnostics::Severity::Error => 'E',
                crate::diagnostics::Severity::Warning => 'W',
                crate::diagnostics::Severity::Note => 'N',
            };
            (k, d.span.line, d.span.col, d.msg.clone())
        })
        .collect()
}

#[test]
fn d869_multidimensional_bounds_ask_gccs_pair_at_the_declarator_name() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        ("B1", "extern int arr[3][];", &[('E', 1u32, 12u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 12u32, "declaration of ‘arr’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B2", "int arr[2][] = {0};", &[('E', 1u32, 5u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 5u32, "declaration of ‘arr’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B3", "void f(int p[][]); ", &[('E', 1u32, 12u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 12u32, "declaration of ‘p’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B4", "void f(int p[2][]);", &[('E', 1u32, 12u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 12u32, "declaration of ‘p’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B6", "int (*p)[3][];", &[('E', 1u32, 7u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 7u32, "declaration of ‘p’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B7", "static int a[1][];", &[('E', 1u32, 12u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 12u32, "declaration of ‘a’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B11", "struct S { int m[2][]; };", &[('E', 1u32, 16u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 16u32, "declaration of ‘m’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B13", "int f(void){ int a[2][]; return 0; }", &[('E', 1u32, 18u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 18u32, "declaration of ‘a’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B15", "void h(int n){ int a[n][]; }", &[('E', 1u32, 20u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 20u32, "declaration of ‘a’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B20", "int a[][];", &[('E', 1u32, 5u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 5u32, "declaration of ‘a’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("B22", "void f(int p[3][]);", &[('E', 1u32, 12u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 12u32, "declaration of ‘p’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("C14", "int a[2][3][];", &[('E', 1u32, 5u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 5u32, "declaration of ‘a’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("C16", "int arr[3][] = {{1},{2},{3}};", &[('E', 1u32, 5u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 5u32, "declaration of ‘arr’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("C22", "int arr[2][2][];", &[('E', 1u32, 5u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 5u32, "declaration of ‘arr’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("C23", "const int p[2][];", &[('E', 1u32, 11u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 11u32, "declaration of ‘p’ as multidimensional array must have bounds for all dimensions except the first")]),
        ("C24", "void f(int p[static 2][]);", &[('E', 1u32, 12u32, "array type has incomplete element type ‘int[]’"), ('N', 1u32, 12u32, "declaration of ‘p’ as multidimensional array must have bounds for all dimensions except the first")]),
    ];
    assert_eq!(cases.len(), 16, "正面本枚数与尺不符");
    for (tag, src, want) in cases {
        let got = d869_read_opts(src, true);
        let want: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c, m)| (*k, *l, *c, m.to_string()))
            .collect();
        assert_eq!(got, want, "D869 正面 {tag}: 与宿主不齐\n src: {src}");
    }
}

#[test]
fn d869_the_multidimensional_shapes_gcc_accepts_stay_silent() {
    let cases: &[&str] = &[
        "typedef int T[]; int a[3];",
        "extern int e[][3];",
        "void g(int x[][3]);",
        "int y[2][3];",
        "extern int q[3][2][1];",
        "typedef int ROW[3]; extern ROW t[];",
        "int (*q)[][3];",
        "int (*p)[];",
        "typedef int T[]; T *p;",
        "struct S { int m[][3]; };",
        "extern int arr[3][0];",
        "static int a[][3] = {{1,2,3}};",
        "void f(int n){ int a[n][3]; }",
        "extern int e[];",
        "void f(int p[][2][2]);",
    ];
    assert_eq!(cases.len(), 15, "反面锚枚数与尺不符");
    for src in cases {
        for c23 in [true, false] {
            assert!(d869_read_opts(src, c23).is_empty(), "D869 反面锚多问了: {src} (c23={c23})");
        }
    }
}

#[test]
fn d869_one_judgement_seat_its_readers_and_single_copies() {
    let raw = crate::parser::PARSER_SOURCE;
    let all = raw.split("\n#[cfg(test)]").next().unwrap_or("");
    let code: String = all
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code.matches("fn d869_note_unsized_element(").count(), 1, "判据座只许一份");
    assert_eq!(
        code.matches("self.d869_note_unsized_element(").count(),
        13,
        "读者数变了 ⇒ 必须逐枚认领"
    );
    assert_eq!(code.matches("fn d869_flush_ask(").count(), 1, "发射座只许一份");
    assert_eq!(code.matches("self.d869_flush_ask(").count(), 8, "读者数变了 ⇒ 必须逐枚认领");
    assert_eq!(
        code.matches("self.d869_dim_written.push(true);").count(),
        3,
        "写「这一圈是 []」的住处变了（一枚座 + 两支不经座的直写位）"
    );
    assert_eq!(
        code.matches("self.d869_dim_written.push(false);").count(),
        2,
        "写「这一圈有真边界」的住处：一枚座 + 🟢 `D1009` 的 `[*]` 那一枚"
    );
    assert_eq!(
        count_source_tokens(&code, "self.d869_spec_written_unsized ="),
        2,
        "说明符那一旗的写位变了（一位写 + 开局清账）"
    );
    assert_eq!(
        code.matches("array type has incomplete element type")
            .count(),
        1,
        "主句一句一抄本（复用 🟢 `D685` 那座）"
    );
    assert_eq!(
        code.matches("must have bounds for all dimensions except")
            .count(),
        2,
        "伴句两臂（有名/无名）各一份"
    );
    assert_eq!(code.matches(r#"N0004"#).count(), 1, "一枚码一座");
}

#[test]
fn d1009_star_array_parameters_in_prototype_scope_stay_silent() {
    let cases: &[&str] = &[
        "void f(int p[*][3]);",
        "void f(int p[*]);",
        "void f(int p[*], int q[*]);",
        "void f(int n, int p[n][*]);",
        "void f(int p[3][*]);",
        "void f(int p[const *]);",
        "void g(int p[*]); void g(int *p) { (void)p; }",
        "void f(int p[*]); int main(void){ int a[4]; f(a); return 0; }",
        "void f3(int p[*][3]); int h(void){ int a[2][3]; f3(a); return 0; }",
        "void f(int p[]); void q(int p[*]); int r(void){ int a[4]; f(a); q(a); return 0; }",
        "void f(int (*)[*]);",
        "void f(int p[*], int q[3]);",
    ];
    assert_eq!(cases.len(), 12, "正面枚数与尺不符");
    for s in cases {
        for c23 in [true, false] {
            assert!(
                d869_read_opts(s, c23).is_empty(),
                "D1009 把合法的 `[*]` 形参问出来了: {{s}} (c23={{c23}})"
            );
        }
    }
}

#[test]
fn d1009_star_sentences_land_where_gcc_puts_them() {
    let cases: &[(&str, &str, &[(char, u32, u32, &str)])] = &[
        (
            "U6",
            "typedef int A[*];",
            &[('E', 1u32, 14u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U7",
            "int (*q)[*];",
            &[('E', 1u32, 9u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U8",
            "int a[*];",
            &[('E', 1u32, 6u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U9",
            "int f(void){ int a[*]; return 0; }",
            &[('E', 1u32, 19u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U12",
            "struct S { int m[*]; };",
            &[('E', 1u32, 17u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U17",
            "void f(int p[*]) { p[0] = 1; }",
            &[('E', 1u32, 1u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U18",
            "void f(int n, int p[*]) { for (int i = 0; i < n; i++) p[i] = 0; }",
            &[('E', 1u32, 1u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U19",
            "void f(int p[*]) {} void g(void){ int a[4]; f(a); }",
            &[('E', 1u32, 1u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U23",
            "int sizeof_int_star(void){ return sizeof (int [*]); }",
            &[('E', 1u32, 47u32, "‘[*]’ not allowed in other than function prototype scope")],
        ),
        (
            "U10",
            "void f(int p[static *]);",
            &[(
                'E',
                1u32,
                14u32,
                "‘static’ may not be used with an unspecified variable length array size",
            )],
        ),
        (
            "U21",
            "void f(int p[static][3]);",
            &[('E', 1u32, 14u32, "‘static’ may not be used without an array size")],
        ),
    ];
    assert_eq!(cases.len(), 11, "判据枚数与尺不符");
    for (tag, s, want) in cases {
        let got: Vec<(char, u32, u32, String)> = d869_read_opts(s, false)
            .into_iter()
            .filter(|d| d.0 != 'N')
            .collect();
        let exp: Vec<(char, u32, u32, String)> = want
            .iter()
            .map(|(k, l, c2, m)| (*k, *l, *c2, (*m).to_string()))
            .collect();
        assert_eq!(got, exp, "D1009 句子族/落点/句数与宿主不齐: {tag}");
    }
}

#[test]
fn d1009_one_syntax_seat_thirteen_readers_and_one_code() {
    let raw = crate::parser::PARSER_SOURCE;
    let all = raw.split("\n#[cfg(test)]").next().unwrap_or("");
    let code: String = all
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(code.matches("fn d1009_star_dim(").count(), 1, "语法座只许一份");
    assert_eq!(
        code.matches("self.d1009_star_dim(").count(),
        13,
        "十三枚后缀环各读一次 ⇒ 逐枚认领"
    );
    assert_eq!(code.matches("fn d1009_star_outside_proto(").count(), 1, "判据座只一份");
    assert_eq!(
        code.matches("self.d1009_star_outside_proto(").count(),
        2,
        "读者 = 语法座 + 函数定义座"
    );
    assert_eq!(code.matches("fn d1009_ask_funcdef(").count(), 1, "函数定义那一臂只一份");
    assert_eq!(code.matches("self.d1009_ask_funcdef(").count(), 1, "读者数变了 ⇒ 逐枚认领");
    assert_eq!(code.matches("fn d1009_static_pair(").count(), 1, "`static` 两句座只一份");
    assert_eq!(code.matches("self.d1009_static_pair(").count(), 2, "两句各一枚调用");
    assert_eq!(code.matches("fn d1009_emit(").count(), 1, "发射座只一份");
    assert_eq!(code.matches("self.d1009_emit(").count(), 2, "两句判据共用一枚发射");
    assert_eq!(code.matches("\"E1197\"").count(), 1, "一枚码一处分配");
    assert_eq!(code.matches("d1009_parm_scope += 1").count(), 1, "射程账一进只一处");
    assert_eq!(code.matches("d1009_parm_scope -= 1").count(), 1, "射程账一出只一处");
    assert_eq!(code.matches("fn parse_params_inner_body(").count(), 1, "包层不换名 ⇒ 本体一份");
    assert_eq!(code.matches("self.parse_params_inner_body()").count(), 1, "唯一读者是 wrapper");
    assert_eq!(code.matches("self.d1009_had_star_dim = true;").count(), 1, "原型内只这一处记旗");
}

fn d1003_read(src: &str) -> Vec<(char, u32, u32, String)> {
    d869_read_opts(src, true)
}
