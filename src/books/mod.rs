//! 回归册（`src/books/`）：按「被钉的生产座」分册，不再一 D 一文件。
//!
//! 命名规则
//! --------
//! * 文件名 = 被钉的生产子系统，不是问题编号；
//! * 测试函数名保留 `d<编号>_<形>`，编号仍是唯一可检索的凭据（`cargo test -- d922`）；
//! * 新增一格：先判断它钉的是哪个生产座，追加进对应册的最后一段，不新建文件。
//!
//! 索引
//! ----
//! | 册 | 覆盖的 D |
//! |---|---|
//! | `c_parser` | `_Alignas` / D777 / D789 / D806 / D809 / D812 / D867 / D872 / D899 / D922 / D1005 / D1007 |
//! | `c_preproc` | D801 |
//! | `cpp_parser` | D348 / D357 / D359 / D670 |
//! | `cpp_sema` | D141 / D183 / D350 / D356 / D543 / [conv.func] / D589 / D638 / D654 / D671 / D681 / D682 / D868 |
//! | `cpp_lower_ir` | D418 / D531 / D546 / D636 / D740 |
//! | `cpp_template` | D334 |
//! | `codegen_x86_64` | D142 / D148 |
//!
//! 各册内仍保留当时的 D 头注（修前行为、dcc vs gcc/g++ 逐值读数、残面登记），
//! 这里只做归属，不重述；逐字读数助手统一在 [`kit`]。
//!
//! 旧名 `src/d<编号>_books.rs`（含 `d543_cxx_books` / `alignas_books` / `conv_func_books`）
//! 已按上表并入本目录；`docs/reference/cpp_native_gcc_ledger_local.md` 里带日期的历史条目
//! 仍按当时的旧文件名叙述，属存档，不再回改。

mod c_parser;
mod c_preproc;
mod codegen_x86_64;
mod cpp_lower_ir;
mod cpp_parser;
mod cpp_sema;
mod cpp_template;
mod kit;
