//! 🔴 `D806`：C23 档里不能落在名字位的保留字表。
//!
//! 单独成模块的原因：`src/parser.rs` 的 🟢 `D796` 形状本钉死**生产半里**
//! `static_assert` 那一枚拼法只许一份（在 `d796_static_assert_ahead` 判据座里），
//! 保留字表不能在那份文件里再抄一遍。表只答「这枚拼写是不是保留字」，
//! 档门（`is_c23`）与 token 种类门都由调用方 `Parser::d806_c23_reserved_name` 把。

/// 按 `.work_tmp/st_d806/forms.tsv` 实测量定：这七枚拼法在 `gnu23` 档 gcc 一律
/// 不许作声明符/形参/tag/成员名字，非 C23 三档仍是普通标识符。
/// `thread_local` / `alignas` / `typeof` 等拼法在宿主或本站另有读法
/// （见 `forms_ext.tsv` 逐枚点名的别户），不并进本表。
pub fn is_reserved(text: &str) -> bool {
    matches!(
        text,
        "static_assert" | "true" | "false" | "nullptr" | "bool" | "constexpr" | "typeof_unqual"
    )
}
