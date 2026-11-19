# dcc 编译 gcc-15.3.0 验证报告

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。
> 路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。
> 更新 2026-11-19 · HEAD `42659875` · 工作树干净。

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
| B xgcc driver（54 TU） | ⚠️ **48 通过 / 6 失败 / 6 错误族**（本轮从 42/12 推进） |
| C `xgcc --version` | ❌ 未达成 |

54 TU 清单以 `gcc/Makefile.in` 的 `GCC_OBJS` + `c/gccspec.o` + `OBJS-libcommon`
+ `OBJS-libcommon-target` + `errors.cc` 为准。

测试基线：`3850 passed / 29 failed / 2 ignored`（29 为既有基线）。

## 进展摘要

逐个攻坚，每修一个跑全量 54 TU 门禁、无回归即提交。累计 **42/12 → 48/6**。
本轮闭合的 TU：
- **ruler**：限定名属主查找；**widget**：`&BaseCast` 主基类取址。
- **diagnostic-format-json**：unique_ptr 转换 + range-for 元素类型 + static_cast 下转型。
- **diagnostic-show-locus**：惰性补全链（枚举名/函数重载/全局常量/拷贝构造字段去重）。

每步细节见 git log；只留未闭合债务于下。

## 剩余 6 TU 首错

| TU | 首错 |
|----|------|
| style | `'distance' not found in qualified name`（std::） |
| diagnostic-spec | `cannot convert 'symtab_node *' to 'machine_mode' in call argument` |
| diagnostic-format-sarif | `conversion from 'array *' to non-scalar type 'unique_ptr<json::object>'` |
| diagnostic-path | `invalid use of incomplete type 'per_source_line_info'` |
| json-parsing | `no matching function for call to 'string::string()' while initializing new-expression` |
| diagnostic-format-text | `whole-object assignment through a reference data member` |

## 未闭合债务

### B2 实例落位 / 惰性补全（diagnostic-path）

`path_label` 按值含嵌套类 `path_label_effects`；D20 第 0 遍提前构建它时，其方法体
`has_in_edge` 引用外层 `path_label::get_prev_event()`，但外层方法到第 2 遍才预声明
⇒ `member not found`（C++ 完整类上下文 [class.nest] 顺序问题）。

已排除：把第 2 遍整体上移到第 0 遍前 → **48→39 回归**（破坏 9 个 TU 的
`get_size()` 返回类型推导，第 2 遍依赖第 1 遍登记的字段类型），已回退。
候选方向：第 0 遍提前构建按值嵌套类时临时开 `defer_pending_bodies`，
方法体延到 TU 末尾 drain（此时外层已完整）。

锚点 cap 的老问题（实参定义位置作下界、+1 落位）仍是死路，勿重试。

### std 限定名查找（style）

`std::distance` 的函数模板只进 TemplateRegistry、不进命名空间 scope，
`sema.rs resolve_qualified_syms` 只查 `scope.lookup_local` ⇒ 限定查找落空。
其它 std:: 算法（find/sort）已被 native 改写，唯独 distance 这一支漏网。

### 其它

- **diagnostic-spec**：`default_hash_traits<symtab_node*>::empty_zero_p` 解析失败后，
  `get` 误选 `machine_mode` 重载。
- **sarif**：`set(const char*, unique_ptr<T>)` 模板实参推导与 `array*` 实参不合。
- **json-parsing**：`string::string()` 默认构造在 new-expression 初始化里没有候选。
- **format-text**：引用数据成员的整对象赋值（按字段聚合赋值未实现）。

## 红线 / 勿重做

- 顶层折不动的初值**拒绝静默零初始化**；聚合 `InitList` 运行期逐成员写入未实现。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver。
- 全局收紧成员身份键（`member_param_tys`）、全局比形参类型、全局加模板头位，
  均实测把 gcc/opts 打成 17/20 或制造 `vec_iterate` 未定义符号——例外必须锁到单个类名。
- `build_class_members` 的第 2 遍不能整体上移（见上，48→39）。
- `finalize_out` 的锚点/cap 不能全局调（见上）。
