// 🔴 `D670` 册（`src/d670_books.rs`）—— 同一 cv 限定符序列里重复同一限定符
// （`int * __restrict __restrict` / `int const const` / `int * const const`）dcc 旧版静默收下并
// 写出产物，g++ 交 `duplicate cv-qualifier` / `duplicate 'const'`。修复只在「说明符圈」与
// 「声明符层循环」两座里加重复检测，不增诊断码、不另立宽度表。

/// 形状本：两座判据（说明符前置圈 + `finish_type_layers` 层循环）都加了重复检测，且 `__restrict`
/// 用独立 `seen_restrict` / 同层 `pending` 跟踪、随每层 `*` 清零。
#[test]
fn d670_duplicate_cv_detected_in_both_seats() {
    let s = include_str!("cpp/parser.rs");
    // D670 三枚错误信息唯一存在（一套在说明符前置圈、一套在层循环）。
    assert!(s.contains("duplicate cv-qualifier"), "D670: 重复 __restrict 信息缺失");
    assert!(s.contains("duplicate 'const'"), "D670: 重复 const 信息缺失");
    assert!(s.contains("duplicate 'volatile'"), "D670: 重复 volatile 信息缺失");
    // 层循环里 const/volatile 同层重复靠 pending 的位检测（与 M30.2 同一 pending）。
    assert!(
        s.contains(
            "if (cv.is_const && pending.is_const) || (cv.is_volatile && pending.is_volatile)"
        ),
        "D670: finish_type_layers 里同层 const/volatile 重复检测缺失"
    );
    // __restrict 不占 CvBits，单独 seen_restrict 跟踪，且每层 `*` 清零（与 pending 同边界）。
    assert!(
        s.contains("seen_restrict = false; // 新的一层"),
        "D670: 每层清零 seen_restrict 缺失"
    );
    // 说明符前置圈也用 seen_cv 跟踪，保证 `const const int` 这类被拒。
    assert!(
        s.contains("seen_cv = seen_cv.union_with(CvBits::CONST)"),
        "D670: 前置圈 seen_cv 跟踪缺失"
    );
}

/// 上游绿座连坐本：D661 钉的「`const`/`volatile` 合进同一圈、`finish_type_layers` 一义两读者」
/// 不被本户破坏（那一条由 `d661_*_books` 自己钉，本户不重钉以免与测试模块内的字符串字面量冲突）；
/// D665 的「restrict 只限定指针」问句仍在两座里，既有 cv 合并逻辑 (`pending.union_with`) 保留。
#[test]
fn d670_upstream_green_seats_are_untouched() {
    let s = include_str!("cpp/parser.rs");
    // D665 问句在两座里都还在（非指针说明符上的 __restrict 仍交 invalid use）。
    assert!(
        s.contains("invalid use of '__restrict': 它限定的类型说明符"),
        "D665: restrict 落非指针的问句不许被本户摘掉"
    );
    // 既有 cv 合并逻辑保留：const/volatile 仍走 CvBits::union_with。
    assert!(
        s.contains("pending = pending.union_with(cv)"),
        "D670 不许摘掉 M30.2 的 cv 合并逻辑"
    );
    // 层循环里 __restrict 臂的 D665 非指针问句仍排在重复检测之后（先查重复、再查非指针）。
    assert!(
        s.contains("non_pointer_spec.as_deref().filter(|_| !pointer_layer_seen)"),
        "D665: 指针层上的非指针问句不许被本户摘掉"
    );
}

/// 残面本：局部声明 lookahead（`is_local_var_decl_start_impl`）的声明符形状判定也要跳过
/// `__restrict`，否则 `int * __restrict p` 会被判成「不是声明」而降级 OpaqueStmt——这是让本户
/// 在局部作用域能走到 `finish_type_layers` 检测的前提。原型 `int * __restrict gp`（全局）本就
/// 走通；此处只钉「局部 lookahead 也认得它」。
#[test]
fn d670_local_lookahead_also_skips_restrict() {
    let s = include_str!("cpp/parser.rs");
    let fn_start = s
        .find("fn is_local_var_decl_start_impl")
        .expect("D670: 局部声明 lookahead 函数缺失");
    let fn_end = s[fn_start..]
        .find("\n    #[test]")
        .map(|o| fn_start + o)
        .unwrap_or(s.len());
    let body = &s[fn_start..fn_end];
    // 声明符形状那一圈现在把 KwRestrict 也算进「可跳过」集合。
    assert!(
        body.contains("kind: TokKind::KwRestrict,"),
        "D670: 局部 lookahead 的声明符形状判定不许漏掉 __restrict"
    );
}
