# dcc 编译 gcc-15.3.0 验证报告

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。
> 路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。
> 更新 2026-11-20 · HEAD `fd070cbe` · 工作树干净。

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
| B xgcc driver（54 TU） | ✅ **53 通过 / 1 失败 / 1 错误族**（本轮 52/2 → 53/1） |
| C `xgcc --version` | ❌ 未达成 |

54 TU 清单以 `gcc/Makefile.in` 的 `GCC_OBJS` + `c/gccspec.o` + `OBJS-libcommon`
+ `OBJS-libcommon-target` + `errors.cc` 为准。

测试基线：`3850 passed / 29 failed / 2 ignored`（29 为既有基线）。

## 进展

逐个攻坚，每修一个跑全量 54 TU 门禁、无回归即提交。累计 **42/12 → 51/3 → 52/2 → 53/1**。
细节见 git log；下面只列未闭合债务。

## 剩余 1 TU 首错

| TU | 首错 |
|----|------|
| diagnostic-path | `invalid use of incomplete type 'per_source_line_info'` |

注：`diagnostic-format-sarif` 和 `diagnostic-format-json` 已过。sarif 在 D1170+D1172 后首错前推至 `unknown class type: __dcc_template_std_map_ulong_p_sarif_location`（模板实例注册问题，新一层）。

## 已闭合债务（本轮）

### diagnostic-spec — 两层修复，lazy 机制 + enum 折叠（commit `6fc899b0` + `3abb0c91`）

**第 1 层**：`undeclared tpl static access: test`（commit `6fc899b0`）
- 根因：`is_a_helper<cgraph_node*>::test` 是裸 MemberFn（类模板特化的类外成员定义），排在 inst 合成函数之后。inst 函数体里的 `Tpl<Args>::member` 查不到成员 → 主循环 `?` 提前退出 → 后面的裸 MemberFn 永远得不到处理。
- 首次尝试 native 层排序所有 `class.contains('<')` MemberFn → **50→4 大回归**（它们自身有依赖），立即 revert。
- 最终修法：**扩展既有的 lazy 机制**（`build_decl_lazy`）——加 `tpl_static_access_member_from_err` 错误解析器 + `class.contains('<')` 的顶层裸 MemberFn 索引到 `fn_decl_index` + lazy 链尾部 `or_else` 拉前对应 MemberFn。零回归。

**第 2 层**：`case label must be an integer constant expression`（commit `3abb0c91`）
- 根因：`constexpr opt_code no_warning = opt_code()`（GCC tree.h:7009）。`opt_code()` 是 enum 值初始化（C++11 [dcl.init]/6 零初始化 → 0），cpp_const_eval 不认这种语法糖 → `static_const_values` 表没这项 → case label 折不出。
- 修法：GlobalVar 整型/枚举初值折叠处加 fallback——`fold_int_const` 失败且 `var_ty` 是 Enum 且 init 是空 Call → 返回 0。

### diagnostic-format-json / sarif — unique_ptr 过滤 + 模板体不再插回宿主类（commit `fd070cbe`）

**两个 TU 同源**：json namespace 里 `object` 排在 `array` 之前，native 层把 `set<array>` 等模板特化实例**插回到了 object 类的 members 里**（作为额外 MemberFn，有函数体）。sema 处理 object 时，那些特化函数体需要 `array` 完整 → `build_class_members` 返回 Err → Namespace 循环 `?` 终止 → array 永远得不到注册。同时模板候选和非模板候选一起 viability，`array*` 被误判为可隐式转为 `unique_ptr<array>`（shim 缺 `explicit`）→ 决议选中模板特化 → `coerce_to` 硬拒。

两次修复配合：
- **D1170**（sema.rs `candidate_cv_viable`）：裸指针实参 → `unique_ptr<T>` 类形参一律剔除候选（C++ 标准里 `unique_ptr` 的指针构造是 `explicit`）。
- **D1172**（native.rs `inject_member_fn_into_class`）：函数体形态的成员模板特化实例不再插回宿主类 members——native 已在顶层 decls 里生成 `__dcc_tplfn_*` 形式的特化。

修后 json TU 通过，sarif 首错前推到 `unknown class type: __dcc_template_std_map_ulong_p_sarif_location`（模板实例注册问题）。零回归（diagnostic-spec/spellcheck/vec 等关键 TU 验证过）。

## 未闭合债务

### diagnostic-format-sarif — std::map 模板实例注册

D1170+D1172 修完 array 问题后，sarif 首错前推：

```
error[E0500]: unknown class type: __dcc_template_std_map_ulong_p_sarif_location
```

`sarif_location.h:466` 有 `std::map<unsigned long, sarif_location *> m_artifact_location_map;`。dcc 找不到 `__dcc_template_std_map_ulong_p_sarif_location` 这个合成的类类型——模板实例注册链里断了一环。

方向：查 native 层 `std::map` 特化展开后 `register_class` 有没有走到 `update_class_bases`，以及模板实例的锚点排序是否正确。

### diagnostic-path — per_source_line_info 嵌套类排序（高风险）

`event_range` struct 有嵌套类 `per_source_line_info`（dcc 解析为 Class decl），
成员 `hash_map<int_hash<...>, per_source_line_info> m_source_line_info_map`
要求完整类型。

native 层合成的 `hash_map<..., per_source_line_info>` 实例排在真实 event_range 类体
**之前** → 实例化时嵌套类还是空壳 → lazy 链拉整个 namespace（而非单独 event_range）
→ depth 到 d10 仍在拉依赖。

方向：查 `native.rs` 模板实例锚点排序逻辑 —— 合成的依赖嵌套类的实例应让锚点落在
外层类类体之后。对比已经修通的 `is_a_helper<cgraph_node*>` 实例（anchor=0 能被
sema lazy 拉前），这次是「锚点太靠前」而非「太靠后」。

## 红线 / 勿重做

- 顶层折不动的初值**拒绝静默零初始化**；聚合 `InitList` 运行期逐成员写入未实现。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver。
- 全局收紧成员身份键（`member_param_tys`）、全局比形参类型、全局加模板头位，
  均实测把 gcc/opts 打成 17/20 或制造 `vec_iterate` 未定义符号——例外必须锁到单个类名。
- `build_class_members` 第 2 遍不能整体上移（见上，48→39）。
- `finalize_out` 的锚点/cap 不能全局调。
