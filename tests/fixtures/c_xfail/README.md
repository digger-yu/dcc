# 已知失败用例（跨领域）

`va_arg_xfail/` 只放变参相关，这里放**不属于任何既有子领域**的已定位未修缺陷。

## `flag_clobber_frame.c` —— ✅ 已修复，已迁移

原缺陷：局部 `int ok` 的赋值 `ok = 0;` 确实执行，但函数末尾 `if (!ok)
return 1;` 没有触发（rc=0 假绿）。

- **根因**：`pre_register_vars`（`src/codegen/x86_64/emit/func_setup.rs`）
  按名字去重共享栈槽，但槽容量按**首次声明**定容。夹具里 4 个 block 都叫
  `s`：先 16B 的 `struct with_vec s`（槽 `-0x50(%r13)`，2 槽），后 32B 的
  `struct vec_int s` 沿用同一槽，其字段 `s.i`（偏移 +16 → `-0x40(%r13)`）
  正是相邻局部 `ok` 的槽——`s.i = 7` 把刚写下的 `ok = 0` 覆盖回 7。
- **修复**：预注册先全树收集每个名字的最大分配需求（含嵌套 block 与
  switch case），按最大值定容；分配口径收敛到单一真源
  `Codegen::var_alloc_slots`，`register_var` 同步复用。
- **此前的"触发条件是 frame 布局依赖、需 T1+T2 一起"二分结论是假象**：
  那轮二分用的是 `!= 10.0`（已能 PASS）的 T3，FAIL 分支根本没执行，
  所以看似不触发。把 T3 判据改成 `!= 99.0` 后，仅 T3+T8 即可稳定复现。

本文件现位于 `../c/flag_clobber_frame.c`（绿灯夹具），并注册为
`tests/integration/c_asm.rs::flag_clobber_frame`，断言 stdout 含 `FAIL:`
（自证 `ok = 0` 执行过）且 **rc == 1**。夹具中的 `!= 99.0` 仍是**故意的
触发器**，不要"修回" `10.0`，否则 FAIL 分支不执行、测试失去意义。

## `char8_t_sizeof.c` —— ✅ 已修复，两行断言已迁回 `c/c23_char8_t.c`（🟢 `D800`）

原缺陷：`sizeof(char8_t)` 与 `_Alignof(char8_t)` 答 **4**。`Type::Char8` 在 `src/ast.rs:1305`（尺寸）
与 `:1386`（对齐）都是 **1**，但 `char8_t` 这一枚 C23 关键字在 `src/parser.rs` 的 `resolve_base`
（ specifier 组合表）里**少一枚臂** ⇒ 掉进表底的 `=> Type::Int`，于是「同一棵树对同一枚类型有两份答案」。

- **住址改判**：本节原先写的「`src/ir.rs:368` 的 `type_size_align` 没有 `Char8` 那一臂」是**误诊** ——
  那里委托 `Type::size()`，而 `Type::size()` 一直有 `Char8 => 1`。🟢 `D802` 站起手时重跑同一枚探针才发现。
- **现状（2026-11-03 实测，`.work_tmp/st_d800/post_v1.log`）**：`sizeof(char8_t)`=1、`_Alignof`=1、
  `sizeof(char8_t[4])`=4、`sizeof(struct S8{char8_t a,b;})`=2、`offsetof(...,b)`=1、位段那一枚=1；
  邻居（`char`/`char16_t`/`char32_t`/`short`/`int`/`long`/`unsigned char`/两枚 struct）读数一字未变。
- **处置**：摘回的两枚断言连同新钉的数组/结构/偏移/位段/邻居共 15 枚断言一起回归
  `tests/fixtures/c/c23_char8_t.c`（`c23_char8_t_type` 现在既要求 `rc=0`，也要求写错的读数被硬拒）。
  夹具 `char8_t_sizeof.c` 随之下架。

**另一面仍未修（同一枚类型，别以为一并好了）**：gcc 15.3.0 在 `-std=gnu11/gnu17/gnu2x/gnu23` **都不认**
`char8_t` 这一枚 C 拼法（`‘char8_t’ undeclared … did you mean ‘char’?`、`rc=1`），本站四档一律 `rc=0` 收下
⇒ 「尺寸读哪张表」已修（🟢 `D800`），「这一枚拼法该不该收」另立 🔴 `D811`（与 🔴 `D796` 同族、另一枚 token）。

## `ld_global_read.c` —— ✅ 已修复，已迁移到 `c/`

原缺陷：`long double` **全局量**的读侧仍发 `movsd`（只取 80-bit 对象的低 8 字节当 f64），
读回 `-nan`；发射侧当时已修（`.data` 与 gcc 逐字节一致）。判据 `r` 当时 =14（缺 bit0）、rc=1。

- **现状（2026-09-28 实测）**：读侧已改回 x87 `fldt`，`dcc -std=gnu23` 编译链接运行得
  `r=15 want=15`、`gh=1.000000000000000000000000000`、无 `-nan`、**rc=0** —— 四项判据全真。
- **处置**：按本 README 已有的 `flag_clobber_frame.c` 先例，夹具 `git mv` 回 `tests/fixtures/c/ld_global_read.c`，
  用例从「断言失败」改为「钉住修好后的具体值」的不得回退门（同时管住两侧：`.data` 里必须是真 80-bit
  位型；`<main>` 与链接产物里读 `<gh>` 必须是 `fldt` 而不是 `movsd`），落点
  `tests/integration/c_lang.rs::ld_global_read_long_double_uses_80bit_load_and_exact_data`（主体：x87 80-bit
  数据布局与装载，属通用 C 语义簇）。
- **历史根因与两侧反汇编对照**见 `docs/longdouble_80bit_migration.md`。

本目录当前已无 xfail 用例（§7.1 的 `c_xfail/` = 已知预期失败）；保留目录与本文档作为
后续跨领域已定位未修缺陷的存放约定。

## `complex_inner_widening.c` —— ✅ D340 修转换族、D346 修重复交付，夹具已迁移到 `c/`

`_Complex` 内型转换那一族（三种浮点内型 × 声明初值 / 赋值 / 显式 cast / 按值传参 /
返回，外加整型内型目标）。**修前**只有同内型的格子是对的，只要内型参与值表示就错；
`long double` 参与的最坏（`-nan` / `0.0 -0.0` / 邻槽垃圾）。逐格读数与四档复跑口径
写在夹具的头注释里。

- **D340 站之后**：`-O0` 与 `-O1` 的 24 行全绿，`-O2` / `-O3` 各残 4 行
  （`DECL D 8.00000 8.00000` / `DECL L -nan …`），当时登记为 **D339**「同一个复数
  lvalue 被交付两次」，夹具留在本目录作档。
- **D346 站复测否掉了那条定性**：残的 4 行不是后端重复交付，而是 **-O2 值编号把窄交付
  之后的目的变量当成了源值的住址** —— `show_*` 里第一次交付（换成 `_Complex float`）
  被登记成「`cd0` 的值现在住在 `cf`」，第二次交付于是按 16 字节 `double` stride 去读
  那对 `float`。判据是「值身份必须带上结果表示这一轴」，AST 层与 SSA 层各一份；同站
  还照出并修掉两条相邻的值身份缺陷（别名链只解一层、`Add(SymAddr(g),0)` 这种「读静态
  对象」被当纯运算跨写复用），四条根与逐形实测记在
  `tests/fixtures/c/gvn_narrowing_copy.c` 的头注释里。
- **现状**：四档逐行与 gcc 全等。夹具 `git mv` 到 `tests/fixtures/c/complex_inner_widening.c`，
  注册为 `tests/integration/opt_ssa_gate.rs::c_complex_inner_widening_matches_gcc_at_all_levels`。
- **不是**「拓宽坏了、收窄好了」：登记的描述方向要反过来读 —— 声明初值这一形里
  `double ← long double`（收窄）与 `long double ← double`（拓宽）**都**错，只有同内型对。
- **上一站试过并回退**（把 `aggregate.rs` 的 `int_cx_src` 分量臂一般化），当时照出的两条
  根由正是 D340 站的两条修点：①「源那对分量的地址」有 lvalue / 复数结果带两种互不相容
  的约定；②`emit_scalar_to_xmm0_if_needed_ty(LongDouble, *)` 在分量粒度上不换轨。
  注意②那条的实际形态是**静默返回**（把「值已在 `xmm0`」当成真），不是发 `fstpt`；
  `fstpt` 是它的调用方在错的通道上落槽的结果。
- 另有一条**独立轴**不在本夹具里，记为 **D344**，而它的登记形状后来被复测否掉：
  「源是 `_Complex int` 的初值形当场段错误」在 12 个变体 × 四档下全部与 gcc 同值，
  真正的崩形是**显式 scalar → `_Complex`**（`(__complex__ T) x`）这条没有臂的门，以及它的
  反向 `int x = (__complex__ int)3;`。教训写在台账 D344 行里：一次 `rc=139` 混在多个
  初始化同处的探针文件里，不足以登记成一条形状。
