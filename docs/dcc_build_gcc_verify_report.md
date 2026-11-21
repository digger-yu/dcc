# dcc 编译 gcc-15.3.0 验证报告

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。
> 路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。
> 更新 2026-11-21 · HEAD `7f379367` · 工作树干净。

## 验证

```bash
cargo build --release -j8
bash scripts/gcc_blockers_gate.sh --no-gcc
OUT=$PWD/target/gccdcc_1102 JOBS=8 bash scripts/cpp_tu_error_table.sh --compile

# 用 dcc 编出的 xgcc 编译 C 程序（driver 本体是 dcc 产物；cc1 暂用宿主构建树）
OUT=/root/gcc-15.3.0/build-dcc-only
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ hello.c -o hello && ./hello
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ -O2 -Wall calc.c -o calc && ./calc
```

## 状态

| 阶段 | 结果 |
|------|------|
| A 版本阶段 | ✅ 全绿 |
| B xgcc driver（54 TU） | ✅ **54 通过 / 0 失败 / 0 错误族**；xgcc 链接成功 |
| C `xgcc --version` | ✅ **达成**：退出码 0，首行 `xgcc (GCC) 15.3.0` |
| D 用 xgcc 编译 C 程序 | ✅ **达成**：`hello` / `calc`（`-O2 -Wall`）编译运行正常，输出与宿主 gcc 逐字一致（需 `-B` 指到宿主 cc1，见「未闭合债务 1」） |

54 TU 清单以 `gcc/Makefile.in` 的 `GCC_OBJS` + `c/gccspec.o` + `OBJS-libcommon`
+ `OBJS-libcommon-target` + `errors.cc` 为准。

`gcc_blockers_gate.sh` 四段读数：编译 OK；cargo test 无新增失败；替身头
自包含 53/53 + 全头集单 TU + 相链全过；54 TU 54/54 且 xgcc 链接成功
（链接行补 `-lm`，`json-parsing.o` 的 `__issignalingf` 由 libm 提供）；
`xgcc --version` 退出码 0，输出 `xgcc (GCC) 15.3.0`。剩余 6798 条未解析符号
不在 `--version` 与成功编译路径上（多为尚未纳入 54 TU 的 gcc 库对象）。

## 基线与进展

报告原先记录的 `53/1`（HEAD `fd070cbe`）在当前 HEAD `d466cb99` 上**不能复现**：
本轮开跑前同口径全量重跑为 **49/5**，失败 TU 为 `diagnostic-format-sarif`、
`diagnostic-path`、`pretty-print`、`styled-string`、`table`。

本轮修复后同口径全量重跑：**54/0**。累计：
**42/12 → 51/3 → 52/2 →（旧报 53/1）→ 49/5（当前 HEAD 基线）→ 52/2 → 53/1 → 54/0（本轮收尾）**。

## 剩余 TU

无。54 个 driver TU 全部编过；`diagnostic-format-sarif` 与 `diagnostic-path`
的最后两层分别由 D1178（函数内局部类提升）与 D1186（按值嵌套类的成员体延后）
闭合。阶段 C 也已收尾：`xgcc --version` 退出码 0、首行 `xgcc (GCC) 15.3.0`；
此前挡路的 `vec<T>::iterate` 两版类外定义见「本轮已闭合债务」第 6 条。
阶段 D（用 xgcc 编译 C 程序）同样实测通过，见第 9 条。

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

### 5. D1186：按值嵌套类的**成员体**延后到外层类闭合之后（diagnostic-path）

`build_class_members` 第 0 遍会把「被外层非静态数据成员按值引用」的嵌套类
提前构建（外层字段要它完整），但 `build_class_member` 连同它的成员函数体一起建。
那一刻外层类**后声明**的成员还没登记，而类体是完整查找域
（[class.member.lookup]/1）—— `diagnostic-path.cc` 的 `path_label` 里，嵌套类
`path_label_effects` 的 `has_in_edge` 调 `path_label::get_prev_event`（后者写在
嵌套类之后）直接报 `member 'get_prev_event' not found`。

修法：第 0 遍提升期间置 `defer_pending_bodies`，嵌套类的成员体改走既有
`deferred_instance_members` 池，在 `build_hir_from_decls` 末尾（全部顶层声明
登记完之后）按「本 TU 用得到」的判据重放。布局与声明仍在第 0 遍完成，第 1 遍
的按值完整性与第 3 遍的 complete-class context 都不受影响。

副作用是本轮 `diagnostic-path` 的 `per_source_line_info` 不完整也一并消失：
修前第 0 遍那个提前构建的嵌套类体里发出的实例请求，把 `hash_map<…>` 的
首请求 cap 钉在了 `event_range` 之前；体延后后该请求不再参与首次落位，
实例按声明使用点正常落在类之后。全量 54/54 通过，`gcc`/`vec`/`table`/
`styled-string` 等敏感 TU 均无回归。

### 6. D(xgcc SIGSEGV)：`vec::iterate` 两版同元数类外定义 + 只实例化被调用的成员体

阶段 C 的 `--version` 崩在 `putenv_COLLECT_AS_OPTIONS` 的 `call 0`，病灶是两处叠加：

* **parser**：`same_member_def` 的身份键只看 (种类, 名, 元数)，于是
  `vec<T>::iterate (unsigned, T *)` 与 `iterate (unsigned, T **)` 被认成同一条，
  并回时丢掉先写的那枚。`do_spec_1` 的 `FOR_EACH_VEC_ELT (vec<char_p>, …)` 恰好
  只用 `T *` 版 ⇒ `gcc.o` 里只剩一条未解析引用。修法：两枚都带体的普通成员函数
  按 `member_param_tys` 区分（例外只覆盖带体的那一对，声明/定义两半不受影响）。
* **sema**：`odr_used_sym_of` 过去把 `MethodRef` 也记成「使用」—— 而它铸在名字
  查找处，带的是重载集的**第一枚**。于是未被调用、且对结构体实参非法的
  `T *` 版成员体（`*ptr = 0`）被实例化，正是「两枚都留」会掉到 45/54 的原因。
  修法：`MethodRef` 不再登记；选中的那一枚由外层 `Call`
  (`HirCallee::Direct/Virtual`) 在同一座漏斗里登记，未调用的体不再实例化
  ([temp.inst]/8)。

验证：`/tmp/dccbug/vecit{5,6,7,8}.cpp` 只发射被引用的重载；`gcc.o` 里
`vec<char_p>::iterate` 的 `T*`/`T**` 两枚均为 `W`；全量 54/54、`xgcc --version`
退出码 0。

### 7. D(xgcc hang)：switch 臂不得把 switch 之后的续体内联进 case 体

`xgcc` 带任何**输入文件**即死循环（`--version` 不带输入文件，所以测不出来）。
根因在 SSA→AST 结构化重建：`gcc.cc::process_command` 的

```c
for (...) { switch (...) { case OPT_c: have_c = 1; break; } if (have_c) break; }
```

被重建成 case 体里的 `if (have_c) break;` —— 这条 `break` 词法上绑到了 switch，
循环永不退出。修法：`RebuildCtx` 增加 `hard_stop`（循环体内也生效，与只在直线区
生效的 `stop_at` 分开）；switch 各臂以「switch 的汇聚块（后支配者）」为硬停止点，
续体由本层在 `Stmt::Switch` 之后发一次。夹具 `/tmp/dcctest/brk.cpp` 修前死循环、
修后跳 loop_end，运行时与 g++ 一致。

### 8. D(xgcc double-free)：类类型 copy-init 就地构造 + 成员析构用链接名

驱动在 `driver::detect_jobserver` 里 `free(): double free detected in tcache 2`：

* **sema**：`T x = e;` 的 copy-initialization 旧路径先造一枚 T 临时量、再按字节
  把它拷进 x。`std::string` 这种自己拥有堆缓冲的类于是同一指针释放两次。改为
  `plan_ctor_args` + `ctor_init_expr` 就地构造（[dcl.init]/17.6.2 +
  [class.copy.elision]/1）。
* **lower_ir**：成员/基类/虚基析构的调用名用了**源名** (`class_sym.name`)，而
  `std::string` 的 `name=string` / `linkage_name=std_string` 不同 ⇒ 拼出的
  `string_dtor_base` 从未发射（链接期 undefined、运行期 `call 0`）。改为与定义侧
  同一真源 `symbol_name`。

夹具：`/tmp/dcctest/str1.cpp`（含 `std::string` 成员的结构体，隐式析构）与
`str3.cpp`（`std::string x = "";`）。

### 9. 用 dcc 编出的 xgcc 编译 C 程序（已实测通过）

`cc1`/`cc1plus` 尚未由 dcc 编译，`-B` 指到宿主构建树的 cc1/as/collect2 即可走完
驱动的整条流水线（driver 本体全部是 dcc 产物）：

```bash
OUT=/root/gcc-15.3.0/build-dcc-only
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ hello.c -o hello   # rc=0
./hello        # hello from dcc-built gcc: 42
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ -O2 -Wall calc.c -o calc
./calc         # fib(10)=55 min=-8 max=99（与宿主 gcc 输出逐字一致）
```

## 未闭合债务

### 1. `cc1` / `cc1plus` 尚未由 dcc 编译

不带 `-B` 时驱动找不到 `cc1`，走进 `fatal_error`；而已编译的 54 TU 之外仍有
约 6798 条未解析符号（多为尚未纳入的 gcc 库对象：`build1`、`bitmap_clear`、
libcpp/libbacktrace 等）。对成功路径没有影响，但对错误路径/诊断输出有影响，见下条。

### 2. `diagnostic_context` 的类布局在 54 个 TU 之间不一致

同一枚 `diagnostic_context` 的成员偏移在各 TU 的 weak 构造里不同：
`m_output_sinks` 在多数 TU 是 `0x138`，`diagnostic-macro-unwinding.o` /
`gcc-urlifier.o` 是 `0x178`，`diagnostic.o` 是 `0x238`。链接器挑中的 weak ctor
与使用点错位 ⇒ `xgcc -v`、`load_specs` 里的 `fnotice` 在
`supports_fnotice_on_stderr_p` 上读到垃圾 sink 指针并 `call 0`（无 `cc1` 时的
`fatal_error` 同源）。这是下一步要闭合的布局一致性问题，与编译成功路径无关。

## 反向判据记录（本轮试过、未采用）

`diagnostic-path` 起初的首错是 `invalid use of incomplete type
'per_source_line_info'`。本轮在找到 D1186 之前试过两条全局方案，均实测回归并
整体回退，记录以免重做：

1. **收窄 D307 反向边**（只给「请求名含包围实例名」的体请求挂边）：cap 污染链
   消失，但 `std::swap<env_manager::kv>` 等实例失去落位约束。
2. **把「实参含本类嵌套类型」的实例抬到类之后**：`diagnostic-path` 推进到
   `get_prev_event`，`gcc.cc` 的 `env_manager`（成员 `vec<kv> m_keys;` 同形）
   撞隐式默认构造完整性。真正的解是 D1186 —— 把嵌套类的体延后，而不是把
   外层成员所依赖的实例挪到类之后。

## 红线 / 勿重做

- 顶层折不动的初值**拒绝静默零初始化**；聚合 `InitList` 运行期逐成员写入未实现。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver。
- 全局收紧成员身份键（`member_param_tys`）本身不是病根：先前实测把 gcc/opts 打成
  17/20、制造 `vec_iterate` 未定义符号，根源是 `MethodRef` 在名字查找处把重载集
  第一枚记成 odr-used（见「本轮已闭合债务」第 6 条）。那一侧修好后，允许
  「两枚都带体的同元数普通成员函数」按形参类型并存；但仍须限定在**带体**的那一对，
  声明/定义两半与成员模板构造的宽松身份键不能动（D413 依赖它）。
- `build_class_members` 第 2 遍不能整体上移（见上，48→39）。
- `finalize_out` 的锚点/cap 不能全局调；只抬高单个类实例也会把它的消费者
  留在前面（本轮实测），必须与依赖边一起处理。
- 在自由函数模板落位处按「名字带 `::`」回交成员需求会误伤 `std::forward`
  等真自由模板（实测 pretty-print/table 回归），属主判据必须走基类链。
- D307 的 `after` 反向边与「抬实例锚点到类之后」这两种改法都实测破坏了
  `env_manager` 形状（成员 `vec<kv>`）的落位/隐式构造约束，见「反向判据记录」；
  同一目标改用 D1186（延后嵌套类成员体）后 54/54 通过。
- 若将来仍要让「实参含本类嵌套类型」的实例落到类之后，必须同时处理隐式默认
  构造/成员初始化的完整性重查时机（`env_manager` 形状），否则 `D449` 的延迟
  只覆盖布局、覆盖不到构造候选。
