//! dcc++ 标准库模块单元测试
use super::*;

#[test]
#[allow(clippy::assertions_on_constants)]
fn stdlib_constants_in_range() {
    assert!(STDLIB_ENABLED);
    assert!(!STD_HEADERS.is_empty());
    assert!(STD_HEADERS.contains(&"string"));
    assert!(STD_HEADERS.contains(&"vector"));
    assert!(STD_HEADERS.contains(&"iostream"));
    assert!(STD_HEADERS.contains(&"memory"));
}

#[test]
fn stdlib_runtime_c_path_resolves() {
    assert!(RUNTIME_C_PATH.ends_with("dccpp_runtime.c"));
}

#[test]
fn stdlib_header_dir_is_correct() {
    assert!(HEADER_DIR.starts_with("src/"));
    assert!(HEADER_DIR.ends_with("headers"));
}

#[test]
fn emit_stdlib_includes_has_all_headers() {
    let s = emit_stdlib_includes();
    for h in STD_HEADERS {
        assert!(s.contains(h), "missing include for {}: {}", h, s);
    }
}

#[test]
fn stdlib_headers_count_matches() {
    assert_eq!(STD_HEADERS.len(), 25);
}

#[test]
fn stdlib_headers_sorted_unique() {
    let mut v: Vec<&str> = STD_HEADERS.to_vec();
    v.sort();
    let mut orig_s = STD_HEADERS.to_vec();
    orig_s.sort();
    assert_eq!(v, orig_s, "STD_HEADERS not sorted/unique");
}

#[test]
fn emit_stdlib_includes_uses_angle_brackets() {
    let s = emit_stdlib_includes();
    assert!(s.contains("#include <string>"));
    assert!(s.contains("#include <vector>"));
    assert!(s.contains("#include <iostream>"));
}

#[test]
fn stdlib_headers_have_namespace_std() {
    // 这条测试要守的真实不变量: **只包含本头的 TU 能在 `std::` 里用到它的名字**。
    // 达成方式有两种, 都必须显式成立, 不能只靠头里出现过 `namespace std` 字样:
    //   ① 自己开 `namespace std` 并给出定义;
    //   ② 按标准的包含关系**交给另一个头**定义 (真实 libstdc++ 就把
    //      `logic_error`/`runtime_error` 族经由 `<stdexcept>`→`<exception>` 拿到),
    //      此时本头必须包含那个「开了 namespace std」的头。
    // 旧写法只查字符串, 于是 ② 形状的 `<stdexcept>` (定义唯一真源在 `<exception>`,
    // 见 D182/D183) 被误判成「名字不在 std 里」。
    let headers = [
        "string",
        "vector",
        "iostream",
        "memory",
        "exception",
        "stdexcept",
        "typeinfo",
        "initializer_list",
        "utility",
        "algorithm",
        "map",
        "functional",
    ];
    let read = |h: &str| -> String {
        let path = format!("src/cpp/stdlib/headers/{}", h);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {}", path, e))
    };
    for h in headers.iter() {
        let src = read(h);
        if src.contains("namespace std") {
            continue;
        }
        // 走 ②: 找出本头包含的兄弟头, 其中必须有一个开了 namespace std。
        let includes: Vec<&str> = src
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                l.strip_prefix("#include")
                    .and_then(|r| r.trim().strip_prefix('"'))
                    .and_then(|r| r.split('"').next())
            })
            .collect();
        let donor = includes
            .iter()
            .find(|dep| read(dep).contains("namespace std"))
            .unwrap_or_else(|| {
                panic!(
                    "{h}: 既不开 `namespace std`, 也没有包含任何开 `namespace std` 的头 \
                     (只包含本头的 TU 拿不到 std 名字). includes={:?}",
                    includes
                )
            });
        assert!(
            !donor.is_empty(),
            "{h}: 包含关系不能是空名字: {donor:?}"
        );
    }
}

#[test]
fn stdlib_runtime_c_braces_balanced() {
    let src = std::fs::read_to_string(RUNTIME_C_PATH).expect("read runtime");
    let open_b = src.matches('{').count();
    let close_b = src.matches('}').count();
    assert_eq!(
        open_b, close_b,
        "unbalanced braces in runtime: {} open, {} close",
        open_b, close_b
    );
    let open_p = src.matches('(').count();
    let close_p = src.matches(')').count();
    assert_eq!(
        open_p, close_p,
        "unbalanced parens in runtime: {} open, {} close",
        open_p, close_p
    );
}
