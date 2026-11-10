//! D183-2 审计册：替身头自洽 (`#include "cstddef"` / `strcat` 返回 `char*`) 是
//! `src/cpp/stdlib/headers/cstring` 那一半；本册钉住另一半 —— 用户把已有函数
//! 重声明成「参数相同、返回类型不同」时，dcc 必须与 g++ 同侧报
//! `conflicts with a previous declaration`，不许静默收下另一个签名的实体。
//!
//! 判据只在一座：`Sema::add_symbol` 当场记下第一句（该方法没有 Result，
//! 不为它改全仓调用点），`build_hir_from_decls` 收口统一报错。

/// 冲突判据只有一份定义、一个记录点、一个收口点。
#[test]
fn d183_conflicting_redeclaration_has_one_seat() {
    let sema = include_str!("cpp/sema.rs");
    let code = sema
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(sema);
    assert_eq!(
        code.matches("conflicting_redecl: Option<String>").count(),
        1,
        "D183-2: 冲突记录字段只许声明一次"
    );
    assert_eq!(
        code.matches("self.conflicting_redecl = Some(").count(),
        1,
        "D183-2: 登记点只许有一处记冲突"
    );
    assert_eq!(
        code.matches("self.conflicting_redecl.take()").count(),
        1,
        "D183-2: 收口点只许有一处报错"
    );
    assert!(
        code.contains("prev_params == params && prev_ret != ret"),
        "D183-2: 判据必须是「同形参序列 + 异返回」，不许放宽成同名即拒"
    );
}

/// 绿座连坐：替身头三件自洽事实仍在，不许为修放大器把头改回去。
#[test]
fn d183_shim_header_stays_self_contained() {
    let h = include_str!("cpp/stdlib/headers/cstring");
    assert!(
        h.contains("#include \"cstddef\"")
            && h.contains("inline char*")
            && h.contains("strcat"),
        "D183-1: 替身头仍须自带 size_t 来源并给 strcat 正确的返回类型"
    );
    assert!(
        h.contains("inline size_t strlen(") && h.contains("inline char*"),
        "D182: std_* 一族仍须是 inline（双 TU 链接不得 multiple definition）"
    );
}
