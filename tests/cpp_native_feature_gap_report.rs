//! Step 0 缺口报告脚本 (`scripts/cpp_native_feature_gap_report.sh`) 的行为测试。
//!
//! 覆盖方案 §3 Step 0「测试」栏的两条硬要求：
//! 1. 脚本自身 `bash -n` 干净 + 一次 dry-run 成功；
//! 2. 「源码比二进制新」时确实触发重编 / 报错 —— 这是本步骤的核心防呆
//!    （方案 §0.1 说明二：曾拿旧二进制验新源码，得出过错误结论）。
//!
//! 全部用例只跑 `--dry-run`：不启动 cargo、不跑 probe，因此
//! - 不会与其他人的并行构建抢 cargo 锁；
//! - 断言对象是"将要执行的命令"，正好锁住限流默认值 (`-j2` / `nice -n 10` / `JOBS=2`)。
//!
//! `DCC_BIN` 用临时文件伪造，并用 `touch -d @epoch` 把它推到未来 / 过去，
//! 避免"测试期间有人改了 src"造成偶发失败。

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SCRIPT: &str = "scripts/cpp_native_feature_gap_report.sh";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn work_dir(tag: &str) -> PathBuf {
    // 每个用例一个独立目录: cargo test 默认多线程跑, 共用目录会让用例之间互相
    // 覆盖报告文件 (脚本是 `mv` 落地的), 断言就会读到别人的结果。
    let dir = std::env::temp_dir().join(format!("dcc-cpp-gap-report-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("创建临时目录失败");
    dir
}

/// 伪造一个 dcc 二进制, mtime 设为 now + offset_secs。
fn fake_bin_with_mtime(dir: &Path, name: &str, offset_secs: i64) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, "#!/bin/sh\nexit 0\n").expect("写伪造二进制失败");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于 epoch")
        .as_secs() as i64
        + offset_secs;
    let status = Command::new("touch")
        .args(["-d", &format!("@{stamp}")])
        .arg(&p)
        .status()
        .expect("touch 不可用");
    assert!(status.success(), "用 touch 设置伪造二进制 mtime 失败");
    p
}

/// 以 dry-run 跑脚本: 不构建、不探测、不碰 cargo 锁。
/// 返回的 `stdout` 是终端输出, `stderr` 是落地报告正文 (两者分开便于分别断言)。
/// `env_extra` 覆盖默认环境变量 (例如 `SKIP_BUILD=0` 才会打印出构建命令)。
fn run(dir: &Path, dcc_bin: &Path, env_extra: &[(&str, &str)], extra: &[&str]) -> Output {
    let report = dir.join(format!("report-{}.txt", extra.join("_").replace('=', "-")));
    // 注意: 必须 `bash <脚本> <参数>` 而不是 `bash -c <脚本> <参数>` —— 后者会把
    // 参数当成 -c shell 的位置参数, 脚本本身收不到任何 argv。
    let mut cmd = Command::new("bash");
    cmd.arg(SCRIPT)
        .current_dir(repo())
        .env("DCC_BIN", dcc_bin)
        .env("REPORT_OUT", &report)
        // 矩阵与探测产物也指向临时目录, 保证不读也不写仓库里的 .work_tmp
        .env("MATRIX_OUT", dir.join("feature_matrix_report.txt"))
        .env("WORK_DIR", dir.join("probe"))
        .env("SKIP_BUILD", "1")
        .arg("--dry-run")
        .args(extra);
    for (k, v) in env_extra {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("启动脚本失败");
    let mut combined = out.stdout.clone();
    combined.extend_from_slice(&out.stderr);
    let report_text = fs::read_to_string(&report).unwrap_or_default();
    Output {
        status: out.status,
        stdout: combined,
        stderr: report_text.into_bytes(),
    }
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn report_text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

#[test]
fn script_passes_bash_n() {
    let out = Command::new("bash")
        .arg("-n")
        .arg(repo().join(SCRIPT))
        .output()
        .expect("bash -n 执行失败");
    assert!(out.status.success(), "bash -n 报错:\n{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn dry_run_succeeds_and_limits_everything() {
    let dir = work_dir("dry-run");
    // mtime 推到未来 => 二进制"比所有源码新", 新鲜度校验必然通过
    let bin = fake_bin_with_mtime(&dir, "dcc-future", 86400);
    // SKIP_BUILD=0 才会打印"将要执行的构建命令" (dry-run 本身仍然不跑 cargo)
    let o = run(&dir, &bin, &[("SKIP_BUILD", "0")], &[]);
    assert!(
        o.status.success(),
        "dry-run 应成功, 实际 {:?}\n输出:\n{}",
        o.status.code(),
        text(&o)
    );
    let t = text(&o);
    let rep = report_text(&o);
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

#[test]
fn stale_binary_with_skip_build_hard_errors() {
    let dir = work_dir("stale");
    // mtime 推到过去 => src 里一定有更新的 .rs, 触发"陈旧二进制"硬错
    let bin = fake_bin_with_mtime(&dir, "dcc-past", -86400);
    let o = run(&dir, &bin, &[], &["--components=libcpp"]);
    assert_eq!(
        o.status.code(),
        Some(3),
        "源码比二进制新 + SKIP_BUILD=1 必须硬错退出 (3), 输出:\n{}",
        text(&o)
    );
    let t = text(&o);
    assert!(t.contains("SKIP_BUILD=1 但二进制陈旧"), "报错未说明是陈旧二进制:\n{t}");
    // 必须点名到底哪个源码更新, 否则人无法判断该不该重编
    assert!(t.contains("比源码 /"), "未指出较新的源码文件:\n{t}");
    assert!(
        report_text(&o).contains("硬错退出"),
        "硬错退出时报告未落地或缺少说明:\n{}",
        report_text(&o)
    );
    // 陈旧时不允许继续探测: 报告里不能出现任何组件的探测计划
    assert!(
        !report_text(&o).contains("--component="),
        "硬错退出后仍计划了探测:\n{}",
        report_text(&o)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fresh_binary_with_skip_build_does_not_error() {
    // 与上一个用例成对: 证明"硬错"来自陈旧判定而不是 SKIP_BUILD 本身。
    let dir = work_dir("fresh");
    let bin = fake_bin_with_mtime(&dir, "dcc-future", 86400);
    let o = run(&dir, &bin, &[], &["--components=libcpp"]);
    assert!(o.status.success(), "输出:\n{}", text(&o));
    assert!(
        report_text(&o).contains("新鲜度校验通过"),
        "缺少新鲜度通过说明:\n{}",
        report_text(&o)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn components_can_be_narrowed() {
    let dir = work_dir("narrow");
    let bin = fake_bin_with_mtime(&dir, "dcc-future", 86400);
    let o = run(&dir, &bin, &[], &["--components=libcpp"]);
    assert!(o.status.success(), "输出:\n{}", text(&o));
    let rep = report_text(&o);
    assert!(rep.contains("--component=libcpp"), "缺少 libcpp 计划:\n{rep}");
    assert!(
        !rep.contains("--component=gcc-cp"),
        "--components=libcpp 仍计划了其他组件:\n{rep}"
    );
    let _ = fs::remove_dir_all(&dir);
}
