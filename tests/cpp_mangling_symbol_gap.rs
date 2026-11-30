//! D5 符号名差距的**持续度量**（方案 Step 7 的交叉验证口径之一）。
//!
//! 为什么单独一个文件: `tests/cpp_abi_gcc_cross_check.rs` 的判据是 stdout + 退出码,
//! 它看不见链接名。而方案 Step 7 的交叉验证明确要求「不只比 stdout, 还要比符号集合」——
//! 与 libstdc++/g++ 产物能否互链, 完全由这张表决定。
//!
//! 本用例是 **report-only**（打印差距, 不 assert）: 主路径现在按设计**不做** Itanium
//! mangling（见方案 §0.3 D5 的实测清单）, 若此时写成断言就会是一个恒红的测试, 而恒红的
//! 测试等于没有测试。Step 7 把 `symbol_link_name` 切到真 Itanium 之后, 把
//! `report_only` 改成断言即可 —— 差距清单会直接变成验收判据。
//!
//! 夹具目录刻意用 `cpp_mangling/` 而不是 `cpp_abi_mangling/`: 后者会被
//! `cpp_abi_groups_are_all_covered` 要求登记成交叉验证分组, 而这里测的不是 stdout。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn dcc_bin() -> PathBuf {
    // 与 scripts/cpp_abi_gcc_cross_check.sh 不同: 这里测的是 C++ 产物, debug 构建里
    // native 后端同样可用, 但 release 更接近真实使用, 所以优先 release。
    let rel = repo_root().join("target/release/dcc");
    if rel.exists() {
        return rel;
    }
    repo_root().join("target/debug/dcc")
}

fn fixtures() -> Vec<PathBuf> {
    let dir = repo_root().join("tests/fixtures/cpp_mangling");
    let mut out: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "cpp").unwrap_or(false))
            .collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}

/// 编译一个夹具并返回它**定义**的外部符号集合（不解译, 因为要比的正是编码本身）。
fn defined_symbols(compile: &mut Command, obj: &Path) -> Option<BTreeSet<String>> {
    let status = compile.output().ok()?;
    if !status.status.success() {
        return None;
    }
    let nm = Command::new("nm")
        .args(["--defined-only", "-g"])
        .arg(obj)
        .output()
        .ok()?;
    let mut set = BTreeSet::new();
    for line in String::from_utf8_lossy(&nm.stdout).lines() {
        // 形如 `0000000000000000 T _Z4gfooi` / `                 W _Z...`
        let mut it = line.split_whitespace();
        let (Some(_addr), Some(_kind), Some(name)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        // 跳过编译器自身的辅助符号, 它们不属于 ABI 契约面
        if name.starts_with(".") || name.starts_with("_ZTI") || name.starts_with("_ZTS") {
            continue;
        }
        set.insert(name.to_string());
    }
    Some(set)
}

/// 显式列出目录里的夹具名: Tier 0 门禁 (`scripts/check_fixtures.sh`) 只认**带 fixtures
/// 路径字面量的 `.join(...)` 引用**, 按目录扫描的写法会被判成 UNREFERENCED, 从而让夹具
/// 悄悄脱离测试面。新增夹具时必须同时加进这个列表, 否则门禁直接报红。
#[test]
fn cpp_mangling_fixtures_are_referenced() {
    let base = repo_root();
    {
        let path = "tests/fixtures/cpp_mangling/link_names.cpp";
        assert!(base.join(path).exists(), "夹具 {path} 缺失");
    }
}

#[test]
fn cpp_mangling_symbol_gap_is_reported() {
    if Command::new("g++").arg("--version").output().is_err() {
        eprintln!("主机无 g++, 跳过符号集合度量");
        return;
    }
    let fs = fixtures();
    assert!(!fs.is_empty(), "tests/fixtures/cpp_mangling/ 里必须有夹具");
    let work = repo_root().join(".work_tmp/mangling-gap");
    let _ = std::fs::create_dir_all(&work);
    let mut total_missing = 0usize;

    for f in &fs {
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        let gxx_obj = work.join(format!("{stem}.gxx.o"));
        let dcc_obj = work.join(format!("{stem}.dcc.o"));

        let gxx = defined_symbols(
            Command::new("g++")
                .args(["-std=c++17", "-O0", "-c"])
                .arg(f)
                .arg("-o")
                .arg(&gxx_obj),
            &gxx_obj,
        );
        let dcc = defined_symbols(
            Command::new(dcc_bin())
                .arg("-c")
                .arg(f)
                .arg("-o")
                .arg(&dcc_obj),
            &dcc_obj,
        );
        let (Some(gxx), Some(dcc)) = (gxx, dcc) else {
            println!("{stem}: 有一侧编译失败, 跳过 (dcc 侧失败请优先看 probe/夹具日志)");
            continue;
        };

        // 只看「两侧都声称是同一实体」的配对成本太高(需要解译), 因此直接报两个差集:
        // gxx_only = dcc 缺失的真 Itanium 名; dcc_only = dcc 自创的非标准名。
        let gxx_only: Vec<&String> = gxx.difference(&dcc).collect();
        let dcc_only: Vec<&String> = dcc.difference(&gxx).collect();
        total_missing += gxx_only.len() + dcc_only.len();
        println!("=== {stem} ===");
        println!("  g++ 侧定义 {} 个符号, dcc 侧定义 {} 个", gxx.len(), dcc.len());
        for s in &gxx_only {
            println!("  ✗ g++ 有而 dcc 无 (dcc 未产出该 Itanium 名): {s}");
        }
        for s in &dcc_only {
            println!("  ✗ dcc 有而 g++ 无 (dcc 自创名): {s}");
        }
    }
    // report-only: 差距是 D5 的内容, 由 Step 7 消化; 这里只保证「度量能跑、清单被打印」。
    println!("D5 符号差距总计 {total_missing} 项 (report-only; Step 7 切真 Itanium 后应降为 0)");
}
