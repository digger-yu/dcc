# dcc 编译 gcc-15.3.0 验证报告

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。
> 路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。
> 更新 2026-11-19 · HEAD `0e89e94c` · 工作树干净。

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
| B xgcc driver（54 TU） | ⚠️ **51 通过 / 3 失败 / 3 错误族**（本轮 42/12 → 51/3） |
| C `xgcc --version` | ❌ 未达成 |

54 TU 清单以 `gcc/Makefile.in` 的 `GCC_OBJS` + `c/gccspec.o` + `OBJS-libcommon`
+ `OBJS-libcommon-target` + `errors.cc` 为准。

测试基线：`3850 passed / 29 failed / 2 ignored`（29 为既有基线）。

## 进展

逐个攻坚，每修一个跑全量 54 TU 门禁、无回归即提交。累计 **42/12 → 51/3**。
细节见 git log；下面只列未闭合债务。

## 剩余 3 TU 首错

| TU | 首错 |
|----|------|
| diagnostic-spec | `cannot convert 'symtab_node *' to 'machine_mode' in call argument`（使用点 `get`） |
| diagnostic-format-sarif | `conversion from 'array *' to non-scalar type 'unique_ptr<json::object>'`（使用点 `set`） |
| diagnostic-path | `invalid use of incomplete type 'per_source_line_info'` |

## 未闭合债务

### diagnostic-spec — 限定静态成员调用返回类型推不出

`cgraph.h:1347` 的 `dyn_cast<cgraph_node *>(symtab_node::get (decl))` 误选
`machmode.h` 的 `dyn_cast<T>(machine_mode)`（先登记）而非 `is-a.h` 的指针版。
实参 `symtab_node::get(decl)` 的返回类型在 native 推导里落空 —— `native.rs`
的 `Call + QualifiedAccess` 臂只按短名查 `env.fn_ret`，没按限定属主查静态成员
函数返回类型；实参记为 `None` 后候选可行性判据放行错误重载。

已验证第 1 层：`QualifiedAccess` 臂补查 `class_mfns[属主][名]` 后，重载误选消失，
首错前推到下一层（下面）。该改动**不能单独提交**（TU 仍不成），已回退。
第 2 层根因：`dyn_cast` 选对指针版后，其体 `is_a_helper<cgraph_node*>::test (p)`
查不到符号。trace 确认三点：① 实例类 `__dcc_template_is_a_helper_p_cgraph_node`
的类作用域 `cands=[]`（`test` 是成员模板，sema 不为 `CppDecl::Template` 建符号，
台账 #44）；② `test` 的实体来自 `cgraph.h:2154` 的双层 `template<> template<>`
类外全特化定义，D269 已识别并 push_ref 但**未兑现进实例类作用域**；
③ sema 的 `build_out_of_line_member_fn` 从未收到这条定义（dbg-ool 无命中）。
属 D269 惰性兑现 + 成员模板符号化深层缺口，与 path 同级高风险，需专门攻坚而非
低风险路线夹带。

### diagnostic-format-sarif — set 成员模板候选误选

`json.h` 同时有 `set(const char*, value*)` 与
`template<typename T> set(const char*, unique_ptr<T>)`。`v.release()` 交回
`array*`，应选非模板 `value*` 版，dcc 却选了 `set<json::object>` 模板版。
与 spec 同源：实参类型推导不足 + 候选可行性判据不足。
勿再放宽 `unique_ptr` shim（`unique_ptr(T*)` / `operator T*()` 已过宽，
放宽会回归已修的 diagnostic-format-json）。

### diagnostic-path — 完整类上下文（高风险）

`path_label` 按值含嵌套类 `path_label_effects`；D20 第 0 遍提前构建它时，
其方法体 `has_in_edge` 引用外层 `path_label::get_prev_event()`，但外层方法
到第 2 遍才预声明 ⇒ `member not found`（[class.nest] 顺序问题）。
方向：第 0 遍提前构建按值嵌套类时临时开 `defer_pending_bodies`，方法体延到
TU 末尾 drain（此时外层已完整）。锚点 cap 老问题（实参定义位置作下界、
+1 落位）是死路，勿重试。

## 红线 / 勿重做

- 顶层折不动的初值**拒绝静默零初始化**；聚合 `InitList` 运行期逐成员写入未实现。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver。
- 全局收紧成员身份键（`member_param_tys`）、全局比形参类型、全局加模板头位，
  均实测把 gcc/opts 打成 17/20 或制造 `vec_iterate` 未定义符号——例外必须锁到单个类名。
- `build_class_members` 第 2 遍不能整体上移（见上，48→39）。
- `finalize_out` 的锚点/cap 不能全局调。
