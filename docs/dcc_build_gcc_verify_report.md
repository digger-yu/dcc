# dcc 编译 gcc-15.3.0 验证报告（dcc-only verify report）

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。最后更新 2026-11-15。
> 版本路径 `/root/gcc-15.3.0`，install `/root/gcc-install`。

## 入口与命令

```bash
cargo build --release -j8
JOBS=4 bash scripts/build_gcc_with_dcc.sh        # 一键 dcc-only 构建
# 报告：/root/gcc-15.3.0/build-dcc-only/{report.txt,tu_results.tsv}
# 还原真实 configure 路径：
cd /root/gcc-15.3.0 && rm -rf build-dcc && mkdir build-dcc && cd build-dcc
../configure --prefix=/root/gcc-install --disable-bootstrap --disable-multilib \
  --enable-languages=c --disable-libsanitizer --disable-libstdcxx \
  --disable-libquadmath --disable-libvtv --disable-plugin --without-isl --without-zstd
```

## 当前状态（A/B/C）

| 阶段 | 结果 |
|------|------|
| A 版本阶段 | ✅ 全绿（`genversion_dcc` 由 dcc 编译，`version.h` 逐字节一致） |
| B xgcc driver | ✅ **20/20 TU 编译成功**（`opts-diagnostic.cc`、`spellcheck.cc` 已打通） |
| C `xgcc --version` | ❌ 未达成（链接成功，运行 SIGSEGV rc=139；根因已定位，见下节） |

回归基线：`3838 passed / 29 failed / 2 ignored`（11-15 用受控 HEAD 对比实测，29 为既有基线，
与本轮改动无关；release 口径未跑）。

## 关键债务（未闭合）

| 债务 | 一句话 | 影响 |
|------|--------|------|
| D176 | C++14 门禁仅剩 `11__test_variadic_templates` 一块 | 不过 configure 直接红，进不了 make |
| D179 | `base class 'storage' not found` | generator 24/26 + gcc-cp 41/41 共同首错 |
| D181 | glibc 重载 `__asm("strchr")` 别名被吞，没落回 C 符号 | strchr/strcpy/memcpy 等未定义引用 |
| D182 | 替身头缺 `inline`（shared_ptr/memory 密集区） | 替身头同名符号重定义 |
| D270 | 类外定义无实体 static 仍须如实失败（红线） | 约束，非缺口 |
| D369 | 模板实例类静态数据成员无存储实体 | 运行时未定义符号 |

## 已知根因（未修，最新进展）

- **阶段 C SIGSEGV（11-15 gdb 定位，最新）**：崩溃在 `main` 之前的全局初始化阶段，
  `vec.o` 中一条 `R_X86_64_PLT32` 重定位的目标符号在**全部 20 个 `.o` 中都是 `U`（未定义）**，
  `--unresolved-symbols=ignore-all` 把它留空成 0（`rip=0x0`）。该符号是
  `hash_table<…>::hash_entry`（**嵌套类**）带 mem-initializer 的构造函数
  （`mbbb` 后缀 + `E mem_alloc_origin` 成员初始化）从未被单态化发射，而调用点已引用。
  属 **D204/D413 同族**：嵌套类成员构造的实例化请求未被满足。
  **已用 `vec.cc` 单编 + `nm -u` 精确核对（推翻旧判读）**：
  - 未定义符号是 `hash_table<Descriptor>::iterator::operator++` 与 `::slide`（`Descriptor =
    simple_hashmap_traits<default_hash_traits<mem_alloc_description<X>>,
    mem_alloc_description_X_mem_location_hash_p_X_hash_entry>`，X=mem_usage/vec_usage），
    **不是** ctor、**不是** `hash_entry::iterator` —— `iterator` 就是 `hash_table<Descriptor>` 的
    直接嵌套类（旧判读把 value_type 类型名里的 `_hash_entry` 误当成了嵌套类分隔）。
  - `nm` 确认：上述 `hash_table<Descriptor>::iterator::*` **全 0 个定义**（grep 不到），即该嵌套
    `iterator` 类**从未被单态化定义**，而引用点已引用 ⇒ U ⇒ `ignore-all` 留 0 ⇒ SIGSEGV。
  - 根因（D365/D449 同族的嵌套类作用域缺口）：`hash_table<Descriptor>` 的嵌套 `iterator` 类成员
    `value_type *m_slot` 引用 `value_type`，而 `value_type = Descriptor::value_type = hash_entry`
    （`hash_map<mem_location_hash, X*>` 的嵌套类）。dcc 实例化 `hash_table<Descriptor>::iterator`
    时，`hash_entry` 登记在 `hash_map<…>` 的**类作用域**里，而合成实例体的词法作用域是全局，逐段查找
    两头都看不见它 ⇒ `iterator` 类体无法解析 `hash_entry` ⇒ **定义整体不发射**。引用却照常生成 ⇒ U。
- **修复方向**：让 `hash_table<Descriptor>::iterator` 体内的 `value_type`（经 `Descriptor::value_type`
  这条 typedef 链落到 `hash_map<…>::hash_entry`）能解析到真 owner `hash_map<…>`，从而把嵌套 `iterator`
  类定义发射出来。落点在 D365 修复点（`sema.rs` 类成员/限定名解析，约 11207/11254 的 `convert_type`
  裸/限定名分支）与 `template.rs:5001 fold_member_typedef_args`（当前只折「直接 owner」的成员，需同时
  处理非直接包围实例的成员，例如作为 `hash_entry` 实参出现的 `mem_alloc_description<X>::mem_location_hash`）。
- **验证手段**：单编 `vec.cc` 看 `nm -u` 的 `hash_table<…>::iterator::operator++/slide` 是否消失；
  独立复现极难（简化夹具会先撞 D449 完备性 / OpaqueStmt），故以真实 gcc 构建为金标准。
- 最小复现骨架仍在 `tmp/hash_entry_nested_ctor.cpp`（类内定义嵌套 `hash_entry` 形状），但其简化链未触发
  上述深嵌套 owner 错位，仅作结构参考；`tmp/hash_entry_owner_repro.cpp` 是向深一层嵌套（`mem_location_hash`
  作 `hash_entry` 实参）靠拢的复现尝试，但会先触发 D449 完备性报错，待 D449 收紧后可复用。
  > 11-13「SIGSEGV 主因是缺失 TU 的未定义函数」归因**已被推翻**：现在 20/20 全编出，SIGSEGV 依旧，
  > 说明是另一枚未定义符号。
- **D176 末块**：namespace 下沉路径下，即时实例化的类符号建了，但 `value` 静态成员常量没注册进
  实例类自身作用域（`merge_instantiated`/`InstPoint`）。最小复现 `ns::s2<3>::value`
  （全局通过，ns 内失败）。
- **wide-int 实例类与标量的二元运算**：`generic_wide_int<…>` 的二元/移位运算符在 GCC 侧全是
  **自由函数模板**（`wide-int.h:3842-3860`），dcc 里 `CppDecl::Template` 不建符号 ⇒ 运算符决议
  看不到候选。实验夹具 `tmp/sp_refconv6.cpp`（`wide_int + int`）仍报
  `cannot convert … to int in built-in operator operand`。彻底修需「函数模板运算符建符号」，独立成站。
- 上述各项均波及 d612/d669/d288/d603/d618/d619/d499/d423/ambiguous 这 8 个 name-flattening 回归门禁
  —— 任何名字解析改动前先跑回归建基线。

## 红线约束

- 顶层/全局「折不动的初值」**拒绝静默零初始化**（设计姿态）；聚合 `InitList` 运行期逐成员写入未实现，
  仅钉住复现 `/tmp/agg3.cpp`。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是版本检查器输出，非 gcc driver，不得冒充阶段 C。

## 勿重做（历史回滚教训）

- 限定类型名保留完整作用域链解同名类撞裸名：破坏 d612/d669/d288/d603/d618/d619/d499/d423/ambiguous，已回退。
- `-D__cpp_inline_variables=201606L`：对 spellcheck 无净收益，未启用。

## 仪器脚本

```bash
# C++14 门禁复跑（真值须 18/18，当前 dcc 17/18）
env JOBS=2 WORK_DIR=$PWD/.work_tmp/cxx14-oracle nice -n 19 \
    bash scripts/configure_cxx14_probe.sh --compiler=g++
env JOBS=2 DCC_BIN=$PWD/target/release/dcc WORK_DIR=$PWD/.work_tmp/cxx14-dcc \
    nice -n 19 bash scripts/configure_cxx14_probe.sh

# 链接判据（0=多TU链接可用, 2=逐段打印未闭合债务）
env DCC_BIN=$PWD/target/release/dcc WORK_DIR=$PWD/.work_tmp/link-gate \
    nice -n 19 bash scripts/dcc_link_gate.sh
```
