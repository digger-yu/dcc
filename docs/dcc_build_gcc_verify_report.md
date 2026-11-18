# dcc 编译 gcc-15.3.0 验证报告

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。
> 路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。
> 更新 2026-11-18 · HEAD `fca67daf` · 工作树另有 `native.rs` 的 D1106 未提交改动。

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
| B xgcc driver（54 TU） | ⚠️ **42 通过 / 12 失败 / 11 错误族** |
| C `xgcc --version` | ❌ 未达成 |

54 TU 清单以 `gcc/Makefile.in` 的 `GCC_OBJS` + `c/gccspec.o` + `OBJS-libcommon`
+ `OBJS-libcommon-target` + `errors.cc` 为准。

测试基线：`3850 passed / 29 failed / 2 ignored`（29 为既有基线）。

## 最新进展（11-18）

### 已修：D1106 推导通道的 cv 重载覆盖

`TplEnv::class_mfns` 是「类名 → 方法名 → 返回类型」单值表，表达不了 cv 重载；
替身头 vector 的 `T* begin()` 被后写的 `const T* begin() const` 覆盖，使推导通道把
`std::sort(v.begin(), v.end())` 的 `It` 推成 `const T*`，写 `*j` 报 read-only。

修复：`index_class` 登记 `MemberFn` 时让**非 const 版胜出**。sema 的真实重载决议另走
`refine_method_overload`，不受影响。ruler / style 首错已推进到下一层，42 个 TU 无回归。
夹具 `d1106_non_const_member_wins_in_deduction_table` 在撤销修复时如实失败。

### 未修：B2 实例落位 cap

`vec<layout_range>` 的 `top=2771`（已在类定义之后），却被无关消费者 `diagnostic_info`
的 `cap=2493` 沿依赖边压回，实例体只见前向声明。cap 源头是伪实例
`__dcc_template_std_is_trivially_copyable_T`（身份实参是未代入的形参 `T`）。

已确认的四条死路：

1. **实参定义位置作锚点下界**——一律 42→4 回归。锚点是 `merge_instantiated` 的落位坐标，
   改动会同时破坏命名空间下沉闸门 `is_named_namespace_at` 与 `class_deps` 让位规则。
2. **坐标系错位**：anchor/cap 用 `filter_template_decls` **之后**的下标，不是
   `self.rewritten` 的 raw 下标（大 TU 差几百）。用 `live` 计数折算、并递归下钻
   `CppDecl::Namespace`（`layout_range` 在匿名 namespace 内）后，能精确摘掉伪 cap 边、
   把 anchor 恢复到 2771 且零回归——但仍卡在下一步。
3. **落位 +1**：`merge_instantiated` 把锚点 `a` 插在顶层下标 `a` 那条声明**之前**
   （`a <= i`），而匿名 namespace 正在 2771。三种 +1 范围（全体 / 仅解 cap 边 /
   按自然落位）非此即彼：目标 TU 仍报 incomplete，或 42→4 / 42→41。
4. **结论**：调锚点是死路。真解要改 `merge_instantiated` 插入语义，或引入实例前向声明
   孪生体（声明留 cap 点、定义放到实参之后）。

> 修复时不要在 `finalize_out` 外建常驻的 class 位置表：D468 曾刻意删除过 `class_tops`，
> 只能局部计算且必须用过滤后坐标。

### 未修：std 限定名查找

`std::move`（table）与 `std::distance`（style）的函数模板未进命名空间 scope，
`lookup_qualified(std_scope, name)` 落空。table 另有前置缺口：range-for 的
`auto&& placement` 在推导通道无类型，使 `std::move(placement.m_content)` 实参推导失败。

## 剩余 12 TU 首错

| TU | 首错 |
|----|------|
| diagnostic-show-locus | `invalid use of incomplete type 'layout_range'` |
| diagnostic-path | `invalid use of incomplete type 'per_source_line_info'` |
| style | `'distance' not found in qualified name`（std::） |
| table | `'move' not found in qualified name`（std::） |
| ruler | `operator class 'x_ruler::label' not found` |
| widget | `address of non-addressable object` |
| diagnostic-format-json | `cannot convert 'unique_ptr<json::object>' to 'value *'` |
| diagnostic-format-sarif | `conversion from 'array *' to 'unique_ptr<json::object>'` |
| diagnostic-format-text | `unknown type name: hash_set<location_t, …>` |
| json | `unknown class type: iterator`（`~object`） |
| json-parsing | `out-of-line constructor: unknown class 'lexer'` |
| diagnostic-spec | `array bound 'sizeof (T) * N' is not an integer constant expression` |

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
| D1106-lower | `lower_ir.rs:7709` 取址兜底缺 cast 臂；D599 物化只认裸 `Call` |
| D1106-deferred | `sizeof(T)` 未按实参代入（diagnostic-spec，与落位无关） |

`gcc/diagnostic.cc` 编译爆栈仍未闭合；它提供 `global_dc` 与
`diagnostic_context::initialize`，是阶段 C 必须补进的 TU。

## 红线 / 勿重做

- 顶层折不动的初值**拒绝静默零初始化**；聚合 `InitList` 运行期逐成员写入未实现。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver。
- 全局收紧成员身份键（`member_param_tys`）、全局比形参类型、全局加模板头位，
  均实测把 gcc/opts 打成 17/20 或制造 `vec_iterate` 未定义符号——例外必须锁到单个类名。
