// [conv.func]/1 册（`src/conv_func_books.rs`，2026-11-08）—— Step 8 队列 ②
// `libcpp/errors.cc:365` 的无捕获 lambda → 函数指针。该格在台账里「不占编号」，
// 故册以语义命名，不新立 D 号。本户只有一座判据、一处出口、一处 thunk 铸造。

/// 形状本：`conv_func_thunk` 唯一一座判据；`udc_convert` 唯一一处出口；
/// `build_lambda_closure` 只在「无捕获且非泛型」分支铸 thunk 并登记。
/// 零第二份类型判据、零新错误码。
#[test]
fn conv_func_one_judge_one_exit_one_thunk() {
    let s = include_str!("cpp/sema.rs");
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let code = compact(s);
    let pins: &[(&str, usize)] = &[
        ("    captureless_lambda_thunks: HashMap<usize, SymbolId>,", 1),
        ("            captureless_lambda_thunks: HashMap::new(),", 1),
        ("    fn conv_func_thunk(&self, src: HirExprId, target: &CxxType) -> Option<SymbolId> {", 1),
        ("        if let Some(thunk_sym) = self.conv_func_thunk(src, target) {", 1),
        ("                crate::cpp::hir::HirExprKind::Global(thunk_sym),", 1),
        ("                let thunk_name = format!(\"__dcc_lambda_thunk_{}\", self.lambda_counter - 1);", 1),
        ("                self.hir.top_level.push(HirTopLevelDecl::Function(thunk_sym));", 1),
        ("                self.captureless_lambda_thunks.insert(class_id.0, thunk_sym);", 1),
        ("                let thunk_ret = match self.get_symbol(op_sym).map(|s| s.ty.clone()) {", 1),
        (
            "if fields.is_empty() { let thunk_ret = match self.get_symbol(op_sym).map(|s| s.ty.clone()) {",
            1,
        ),
    ];
    for (seat, want) in pins {
        let needle = compact(seat);
        assert_eq!(code.matches(needle.as_str()).count(), *want, "conv.func 座位计数不齐: {seat}");
    }
    // 真正的用户定义转换必须先于本户开口（[over.match.conv] 的优先级）。
    let try_udc = s
        .find("if let Some(conv) = self.try_user_defined_conversion(")
        .unwrap();
    let our_exit = s
        .find("if let Some(thunk_sym) = self.conv_func_thunk(")
        .unwrap();
    assert!(try_udc < our_exit, "conv.func 出口不许越过 operator FP() 那一圈");
}

/// 残面本：D561 的命名空间作用域 lambda 硬拒、泛型 lambda 的 pending 表、
/// 有捕获闭包的构造路径、`coerce_scalar_dest_refusing` 的既有判据一枚不摘；
/// `lower_ir` 的间接调用窄门控也不许放宽。
#[test]
fn conv_func_residual_and_upstream_are_pinned() {
    let s = include_str!("cpp/sema.rs");
    let li = include_str!("cpp/lower_ir.rs");
    assert!(
        s.contains("lambda expression at namespace scope is not supported (D561 wall)"),
        "D561 wall 不许摘"
    );
    assert!(s.contains("pending_generic_lambdas.insert("), "泛型 lambda 待实例化表仍在");
    assert!(s.contains("fn coerce_scalar_dest_refusing("), "既有标量交付尾仍在");
    assert!(s.contains("fn class_is_lambda_closure("), "合成闭包类判据仍在");
    assert!(li.contains("无捕获 lambda 的闭包对象"), "lower_ir 的间接调用窄门控不许放宽");
    assert!(s.contains("CxxLinkage::Internal"), "thunk 与闭包同链接性");
}
