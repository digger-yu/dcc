// included from tests/integration/main.rs — not a standalone cargo target
// Step 0 缺口报告脚本 (`scripts/cpp/native_feature_gap_report.sh`) 的行为测试。
//
// 覆盖该步骤「测试」栏的两条硬要求：
// 1. 脚本自身 `bash -n` 干净 + 一次 dry-run 成功；
// 2. 「源码比二进制新」时确实触发重编 / 报错 —— 这是本步骤的核心防呆
//    （曾拿旧二进制验新源码，得出过错误结论）。
//
// 全部用例只跑 `--dry-run`：不启动 cargo、不跑 probe，因此
// - 不会与其他人的并行构建抢 cargo 锁；
// - 断言对象是"将要执行的命令"，正好锁住限流默认值 (`-j2` / `nice -n 10` / `JOBS=2`)。
//
// `DCC_BIN` 用临时文件伪造，并用 `touch -d @epoch` 把它推到未来 / 过去，
// 避免"测试期间有人改了 src"造成偶发失败。

#[cfg(unix)]
#[test]
fn script_passes_bash_n() {
    let out = Command::new("bash")
        .arg("-n")
        .arg(tool_contract_repo().join(TOOL_CONTRACT_SCRIPT))
        .output()
        .expect("bash -n 执行失败");
    assert!(out.status.success(), "bash -n 报错:\n{}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(unix)]
#[test]
fn dry_run_succeeds_and_limits_everything() {
    let dir = tool_contract_work_dir("dry-run");
    // mtime 推到未来 => 二进制"比所有源码新", 新鲜度校验必然通过
    let bin = tool_contract_fake_bin_with_mtime(&dir, "dcc-future", 86400);
    // SKIP_BUILD=0 才会打印"将要执行的构建命令" (dry-run 本身仍然不跑 cargo)
    let o = tool_contract_run(&dir, &bin, &[("SKIP_BUILD", "0")], &[]);
    assert!(
        o.status.success(),
        "dry-run 应成功, 实际 {:?}\n输出:\n{}",
        o.status.code(),
        tool_contract_text(&o)
    );
    let t = tool_contract_text(&o);
    let rep = tool_contract_report_text(&o);
    for needle in [
        "-- [1] 构建与新鲜度校验 --",
        "-- [2] 能力矩阵",
        "-- [3] probe 探测",
        "(dry-run: 未构建)",
    ] {
        assert!(t.contains(needle), "终端缺少段落 {needle:?}, 实际:\n{t}");
    }
    // 默认必须先构建, 且构建限流
    assert!(
        t.contains("+ nice -n 10 cargo build --release -j2"),
        "未打印限流的构建命令:\n{t}"
    );
    // 五个 probe 组件都要被调度, 且每次都被强制限流 (probe 自身默认 nproc, 不限就跑满)
    for comp in ["libcpp", "generator", "gcc-cpp", "gcc-cp", "gcc-c"] {
        assert!(
            rep.contains(&format!("--component={comp} --top=")),
            "组件 {comp} 未进入探测计划:\n{rep}"
        );
        assert!(
            rep.contains(r#"JOBS="2" nice -n "10" bash"#),
            "probe 调用缺少 JOBS=2 / nice -n 10 限流:\n{rep}"
        );
    }
    // dry-run 绝不启动 cargo (否则与并行构建抢锁, 也不再是"dry")
    for forbidden in ["Compiling", "Blocking waiting for file lock"] {
        assert!(!t.contains(forbidden), "dry-run 出现了真实 cargo 活动痕迹 {forbidden:?}:\n{t}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn stale_binary_with_skip_build_hard_errors() {
    let dir = tool_contract_work_dir("stale");
    // mtime 推到过去 => src 里一定有更新的 .rs, 触发"陈旧二进制"硬错
    let bin = tool_contract_fake_bin_with_mtime(&dir, "dcc-past", -86400);
    let o = tool_contract_run(&dir, &bin, &[], &["--components=libcpp"]);
    assert_eq!(
        o.status.code(),
        Some(3),
        "源码比二进制新 + SKIP_BUILD=1 必须硬错退出 (3), 输出:\n{}",
        tool_contract_text(&o)
    );
    let t = tool_contract_text(&o);
    assert!(t.contains("SKIP_BUILD=1 但二进制陈旧"), "报错未说明是陈旧二进制:\n{t}");
    // 必须点名到底哪个源码更新, 否则人无法判断该不该重编
    assert!(t.contains("比源码 /"), "未指出较新的源码文件:\n{t}");
    assert!(
        tool_contract_report_text(&o).contains("硬错退出"),
        "硬错退出时报告未落地或缺少说明:\n{}",
        tool_contract_report_text(&o)
    );
    // 陈旧时不允许继续探测: 报告里不能出现任何组件的探测计划
    assert!(
        !tool_contract_report_text(&o).contains("--component="),
        "硬错退出后仍计划了探测:\n{}",
        tool_contract_report_text(&o)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn fresh_binary_with_skip_build_does_not_error() {
    // 与上一个用例成对: 证明"硬错"来自陈旧判定而不是 SKIP_BUILD 本身。
    let dir = tool_contract_work_dir("fresh");
    let bin = tool_contract_fake_bin_with_mtime(&dir, "dcc-future", 86400);
    let o = tool_contract_run(&dir, &bin, &[], &["--components=libcpp"]);
    assert!(o.status.success(), "输出:\n{}", tool_contract_text(&o));
    assert!(
        tool_contract_report_text(&o).contains("新鲜度校验通过"),
        "缺少新鲜度通过说明:\n{}",
        tool_contract_report_text(&o)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn components_can_be_narrowed() {
    let dir = tool_contract_work_dir("narrow");
    let bin = tool_contract_fake_bin_with_mtime(&dir, "dcc-future", 86400);
    let o = tool_contract_run(&dir, &bin, &[], &["--components=libcpp"]);
    assert!(o.status.success(), "输出:\n{}", tool_contract_text(&o));
    let rep = tool_contract_report_text(&o);
    assert!(rep.contains("--component=libcpp"), "缺少 libcpp 计划:\n{rep}");
    assert!(
        !rep.contains("--component=gcc-cp"),
        "--components=libcpp 仍计划了其他组件:\n{rep}"
    );
    let _ = fs::remove_dir_all(&dir);
}
