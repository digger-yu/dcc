# dcc 编译 gcc-15.3.0 验证报告

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。
> 路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。
> 更新 2026-11-21 · HEAD `d466cb99` · 工作树含本轮未提交改动。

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
| B xgcc driver（54 TU） | ❌ **53 通过 / 1 失败 / 1 错误族** |
| C `xgcc --version` | ❌ 未达成 |

54 TU 清单以 `gcc/Makefile.in` 的 `GCC_OBJS` + `c/gccspec.o` + `OBJS-libcommon`
+ `OBJS-libcommon-target` + `errors.cc` 为准。

`gcc_blockers_gate.sh` 四段读数：编译 OK；cargo test 无新增失败；替身头
自包含 53/53 + 全头集单 TU + 相链全过；54 TU 53/54（`diagnostic-path` 仍是
`per_source_line_info` 不完整），xgcc 链接与 `--version` 仍未通。

> 读数口径注记：`diagnostic-spec` 单编实测 **3m55s 通过**；8 路并发时它与
> `opts`/`options` 争抢同一批慢核，会撞 900s 超时（`rc=124`，日志无 error）。
> 因此并发全量的失败清单里若出现 `diagnostic-spec`，需先按单编复核，不能算回归。

## 基线与进展

报告原先记录的 `53/1`（HEAD `fd070cbe`）在当前 HEAD `d466cb99` 上**不能复现**：
本轮开跑前同口径全量重跑为 **49/5**，失败 TU 为 `diagnostic-format-sarif`、
`diagnostic-path`、`pretty-print`、`styled-string`、`table`。

本轮修复后同口径全量重跑：**53/1**。累计：
**42/12 → 51/3 → 52/2 →（旧报 53/1）→ 49/5（当前 HEAD 基线）→ 52/2（本轮）→ 53/1（本轮收尾）**。

## 剩余 1 TU 首错

| TU | 首错 |
|----|------|
| diagnostic-path | `invalid use of incomplete type 'per_source_line_info'` |

`sarif` 已全绿：`std::map` 债务闭合后，首错推进到「函数体内局部类」，
由本轮 D1178（见下）把带基类的局部类提升到文件作用域，整只 TU 通过。
`diagnostic-path` 仍停在「类内成员 `hash_map<…, 嵌套类>` 的实例落位」这一层，
本轮两次全局方案都在验证中回归，已整体回退（见「未闭合债务」）。

## 本轮已闭合债务

### 1. `std::map` 替身头从普通类改为真模板（sarif）

旧 `src/cpp/stdlib/headers/map` 写的是非模板 `class map`，`std::map<K,V>` 永远进不了
`TemplateRegistry`，实例 `unknown class type: __dcc_template_std_map_...`。
改为 `template <typename Key, typename Value, typename Compare, typename Alloc> class map`，
存储用 `std::pair<K,V>[1024]`，迭代器为 `pair*`，实现 GCC sarif 实际用到的
`find/end/begin/insert(pair)/iter->second/operator[]/count/erase`。
修后原首错消失，暴露出下一层局部类问题。

### 2. D1172 回归：成员函数模板特化「类内声明、类外定义」（3 个 TU）

`fd070cbe` 的 D1172 把有体成员模板特化既不插回宿主类、也没补类外定义，
导致 `table` 的 `emplace_back`、`styled-string` 的 `insert<pair>`、
`pretty-print` 的 `push_back<...>` 在 sema 成员查找里直接 `member not found`。
本轮（D1174）改为：

- `inject_member_fn_into_class` 对有体特化只注入 `is_decl=true` 的声明；
- `materialize_member_specialization` 把带体那份以类外定义追加到声明流末尾
  （此时所有类已登记，不会撞 D1172 原本要规避的 `json::array` 后声明问题）；
- 按「宿主+名字+形参表+cv/static」去重，避免多个 `push_back<Subclass>` 折出
  同一 `void push_back()` 时撞 ODR。

三 TU 均恢复 rc=0，`json`/`diagnostic-format-json` 无回归。

### 3. D1175：隐式成员调用误抢非模板重载（table）

`record_member_demand` 只查模板候选，把 `std::vector<int>::insert(end, count, value)`
误配成 `insert<InputIt>`（`InputIt=int`，体内 `*i` 硬错）。加判据：宿主存在同名
同元数的非模板成员时不注入模板特化，交回 sema 普通重载决议；显式
template-id 走独立路径不受影响。

### 4. D1176：派生类里未限定成员模板调用（sarif）

`sarif_invocation` 继承 `json::object`，其构造函数里裸写 `set<json::array>(...)`；
继承来的成员模板不在 `class_member_names` 里，D107 守卫接不住，名字被补足成
`json::object::set` 后走自由函数模板路，产出的 FreeFn 丢掉 `this`，体内裸 `set`
报 `undeclared identifier`。修法：守卫用 `member_template_owner_via_bases`
上溯属主；显式成员模板登记失败时剥掉 `<实参>` 转成普通成员访问，避免
不可读的 `unsupported expression kind`。

## 未闭合债务

### diagnostic-path — per_source_line_info 嵌套类排序（高风险）

`event_range`（匿名命名空间内）的嵌套类 `per_source_line_info` 在
`hash_map<int_hash<int,-1,-2>, per_source_line_info>` 中被要求完整；合成的
`hash_map` 实例当前被首请求点的 cap 固定在 `event_range` 之前。

本轮把整条链用 `DCC_TPL_DEBUG`/`DCC_INCOMPLETE_DEBUG` 追到了底，两条全局方案
都实测回归后**整体回退**，结论如下（下轮直接从这两条判据出发，不要再从锚点试）：

1. **跨链 cap 污染**：D307 的「体里请求到的实例依赖包围类」反向边是**无条件**
   挂的。`pair<mem_location*,mem_usage*>` → `mem_alloc_description<mem_usage>` →
   `hash_table<…per_source_line_info…>` → `hash_map<…>` 四者互不相干，却因这条边
   串成一条依赖链，把 `mem_usage` 那一格的 cap(2119) 一路下传到 `hash_map`，
   实例被按回 `event_range` 之前。只把反向边收窄成「请求名含包围实例名」后该
   cap 消失，但 `gcc.cc` 的 `std::swap<env_manager::kv>` 等实例因此失去落位
   约束，报 `undeclared identifier: DEFAULT_TARGET_VERSION` ⇒ 回归，已回退。
2. **真正的排序矛盾**：即使去掉污染，`hash_map` 自己的首请求 cap 就是
   `event_range` 的顶层下标（2801），而它的实参要到该类闭合才完整。唯一正确
   落位是**类之后**；实测把下界抬到 2802 后 `diagnostic-path` 的首错推进到
   `member 'get_prev_event' not found`，`gcc.cc` 则在
   `env_manager`（成员 `vec<kv> m_keys;` 同一形状）上撞
   `no matching function for call to 'env_manager::env_manager()'` —— 隐式默认
   构造在类构建期就要求成员类型完整，而延迟字段完整性（D449）只覆盖布局。
   这两处说明下一步需要的是「把这类实例的下界与**隐式构造/成员初始化**的重查
   时机一起推迟」，或让实例沉进类体（`InstPoint` 增加类容器轴）；单独抬锚点
   或单独收窄依赖边都会各坏一半。

顺带记录本轮实测的第二个新首错（抬锚点后暴露，随回退一并消失）：
`path_label` 的嵌套类 `path_label_effects` 体内调用外层类**后声明**的
`get_prev_event`，`build_class_members` 第 3 遍按成员序构建时该成员尚未登记。
这与 [class.member.lookup]/1 的 complete-class context 不一致，属同一片债务。

## 红线 / 勿重做

- 顶层折不动的初值**拒绝静默零初始化**；聚合 `InitList` 运行期逐成员写入未实现。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver。
- 全局收紧成员身份键（`member_param_tys`）、全局比形参类型、全局加模板头位，
  均实测把 gcc/opts 打成 17/20 或制造 `vec_iterate` 未定义符号——例外必须锁到单个类名。
- `build_class_members` 第 2 遍不能整体上移（见上，48→39）。
- `finalize_out` 的锚点/cap 不能全局调；只抬高单个类实例也会把它的消费者
  留在前面（本轮实测），必须与依赖边一起处理。
- 在自由函数模板落位处按「名字带 `::`」回交成员需求会误伤 `std::forward`
  等真自由模板（实测 pretty-print/table 回归），属主判据必须走基类链。
- D307 的 `after` 反向边不能按「请求名含包围实例名」全局收窄（实测 `gcc.cc`
  `std::swap<env_manager::kv>` 失去落位约束 ⇒ `undeclared identifier:
  DEFAULT_TARGET_VERSION`）；要动只能连同这些实例的正向落位约束一起改。
- 单把「实参含本类嵌套类型」的实例抬到类之后会撞隐式默认构造/成员初始化的
  完整性要求（`env_manager` 形状），必须与构造重查时机一并处理。
