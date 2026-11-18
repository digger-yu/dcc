# dcc 编译 gcc-15.3.0 验证报告

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。
> 路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。
> 更新 2026-11-18 · HEAD `cd663abd` · 工作树干净。

## 验证

```bash
cargo build --release -j8
bash scripts/gcc_blockers_gate.sh --no-gcc
OUT=$PWD/target/gccdcc_1102 JOBS=8 bash scripts/cpp_tu_error_table.sh --compile
```

## 状态

| 阶段 | 结果 |
|------|------|
| A 版本阶段 | ✅ 全绿 |
| B xgcc driver（54 TU） | ⚠️ **44 通过 / 10 失败 / 9 错误族**（本轮从 42/12 推进） |
| C `xgcc --version` | ❌ 未达成 |

54 TU 清单以 `gcc/Makefile.in` 的 `GCC_OBJS` + `c/gccspec.o` + `OBJS-libcommon`
+ `OBJS-libcommon-target` + `errors.cc` 为准。

测试基线：`3850 passed / 29 failed / 2 ignored`（29 为既有基线）。

## 最新进展（11-18）

逐个攻坚，每修一个跑全量 54 TU 门禁、无回归即提交。共 9 个提交，
**从 42/12 推进到 44/10、错误族 11→9**。

### 已彻底修复的 TU（2）

- **ruler**：类外 `operator<` 的属主查找只用 `lookup_unqualified`，认不了
  `x_ruler::label` 这种限定名。补 `resolve_class_path` 优先（与 ctor / 成员 fn 同口径）。
- **widget**：`&BaseCast(obj, Derived, Base)` 落到取址兜底硬错。主基类（offset 0）
  恒等放行，非主基类仍保守报错。

### 已推进首错但未闭合的 TU（5）

- **json-parsing**：建了匿名 namespace scope 却没挂隐式 using-directive，导致外层写的
  `lexer::lexer` 查不到匿名 ns 内的类。补 [namespace.unnamed]/1 后首错推进到 OpaqueStmt。
- **diagnostic-format-json**：`unique_ptr` 缺隐式 `T*` 转换（json.h 模板 `set` 体内
  转发到非模板 `set(value*)`）；补 `operator T*()` 后推进，range-for `auto&&` 元素
  类型推导又推进一层，现停在引用绑定错误。
- **diagnostic-spec**：Deferred 数组边界只放行裸 `sizeof(T)`，补上乘除组合；
  三元公共类型只处理 then 侧空指针，补上 else 侧与引用到指针的一支。现停在
  `symtab_node* → machine_mode`。
- 命名空间内 enum 未纳入惰性拉前索引（diagnostic-show-locus 的 `column_unit`），
  补索引后 `layout_range` 拉前链从 2 层推进到 6 层，现卡在 `text_art::color::kind`。

### 未修：B2 实例落位 cap

`vec<layout_range>` 的 `top=2771` 却被 `diagnostic_info` 的 `cap=2493` 沿依赖边压回。
E0 实测（`DCC_LAZY_DEBUG`）显示锚点问题之外还有一条独立链：拉前匿名 namespace 时
因 `layout_range` 体内 `text_art::ascii_theme` → `styled_unichar` → `color::kind`
的类内嵌套枚举解析失败而中断。已确认的死路：

1. 实参定义位置作锚点下界 → 42→4 回归（破坏命名空间下沉与 `class_deps` 让位）。
2. 坐标系错位：anchor/cap 用 `filter_template_decls` 后的下标，非 `rewritten` raw。
3. 落位 +1 的三种范围非此即彼：目标 TU 仍错，或 42→4 / 42→41。

> 不要建常驻的 class 位置表：D468 曾刻意删除 `class_tops`。

### 未修：std 限定名查找

`std::move`（table）/`std::distance`（style）的函数模板未进命名空间 scope。table 的
前置缺口（range-for `auto&&` 变量无类型）已部分修复：`begin()` 返回类型现在会覆盖
仍为 Auto 的循环变量，但 `other.m_placements` 的 begin() 仍推不出，`placement.m_content`
实参推导依然失败。

## 剩余 10 TU 首错

| TU | 首错 |
|----|------|
| diagnostic-show-locus | `invalid use of incomplete type 'layout_range'` |
| diagnostic-path | `invalid use of incomplete type 'per_source_line_info'` |
| style | `'distance' not found in qualified name`（std::） |
| table | `'move' not found in qualified name`（std::） |
| diagnostic-format-json | `reference binding ... not a base class` |
| diagnostic-format-sarif | `conversion from 'array *' to 'unique_ptr<json::object>'` |
| diagnostic-format-text | `unknown type name: hash_set<location_t, …>` |
| json | `unknown class type: iterator`（`~object`） |
| json-parsing | `unsupported statement kind: OpaqueStmt` |
| diagnostic-spec | `cannot convert 'symtab_node *' to 'machine_mode'` |

## 未闭合债务

| 项 | 说明 |
|----|------|
| D176 | C++14 门禁仅剩 `11__test_variadic_templates` |
| D179 | `base class 'storage' not found` |
| D181 | glibc `__asm("strchr")` 别名未落回 C 符号 |
| D182 | 替身头缺 `inline`（shared_ptr/memory 密集区） |
| D369 | 模板实例类静态数据成员无存储实体 |
| D1106-B2 | 实例落位 cap（见上） |
| D1106-std | std 函数模板限定查找（见上） |
| D1106-lower | 非主基类 `BaseCast` 取址仍需指针偏移 |
| D1106-json | `unique_ptr`/裸指针重载决议、成员 typedef `map_t::iterator`、OpaqueStmt |

`gcc/diagnostic.cc` 编译爆栈仍未闭合；它提供 `global_dc` 与
`diagnostic_context::initialize`，是阶段 C 必须补进的 TU。

## 红线 / 勿重做

- 顶层折不动的初值**拒绝静默零初始化**；聚合 `InitList` 运行期逐成员写入未实现。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver。
- 全局收紧成员身份键（`member_param_tys`）、全局比形参类型、全局加模板头位，
  均实测把 gcc/opts 打成 17/20 或制造 `vec_iterate` 未定义符号——例外必须锁到单个类名。
