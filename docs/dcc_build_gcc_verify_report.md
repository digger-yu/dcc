# dcc 编译 gcc-15.3.0 验证报告（dcc-only verify report）

> 口径：编译只调 dcc、链接只调 ld，`.o` 的 `.comment` 不得含 `GCC:`。最后更新 2026-11-16。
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
| B xgcc driver | ✅ **24/24 TU 编译成功**（11-15 打通 `spellcheck` 的 `undeclared tpl static access: result_type/get_precision` 缺口；11-16 在原 20 个之上补 `errors.cc`/`memory-block.cc`/`intl.cc` 三个，`--version` 运行期路径上的 `progname`/obstack chunkfun/`gcc_init_libintl` 才有定义。见「本轮修复（11-16）」节） |
| C `xgcc --version` | ❌ 仍未达成（链接成功，运行 rc=139）。但崩溃点已**逐层推进到只剩一处**：11-16 修掉 D1050（类外同名同元数 ctor 互相顶掉）、D1051（C++ 路径把界未知数组当指针变量）、D1052（类模板实例隐式析构实体未发射）+ 两处构建口径修正后，崩溃点从「全局初始化期 rip=0」推进到 `main` 里的 `diagnostic_initialize` ⇒ **当前唯一阻塞是 dcc 编 `gcc/diagnostic.cc` 无限递归爆栈**（见「当前唯一阻塞项」节） |

回归基线：`3838 passed / 29 failed / 2 ignored`（release 实测，本轮修复前后逐项一致；29 为既有基线，
与本轮改动无关）。新增回归夹具 `d627_nested_class_out_of_line_member_enclosing_static.cpp`
在 `cpp_abi_template` 组全绿。

## 回归修复（11-15）—— d42b14ad WIP 的 `member_param_tys` 回滚

**现象**：全量构建从旧记录的 20/20 掉到 17/20，`gcc.cc`（int→kv 转换）、`opts.cc`（wide_int 基类缺失）失败。

**定位**：借独立 worktree 逐文件二分 `36857fea..d42b14ad` 的 7 文件 606 行改动：
- `native.rs+template.rs`（HALF_A）→ gcc/opts 均 rc=0；
- 叠加 `lower_ir.rs` 或 `sema.rs` → 仍 rc=0；
- 叠加 **`parser.rs`** → 两者立即回归。锁定 `parser.rs` 的 36 行改动。

**根因**：`d42b14ad` WIP 里给 `member_identity`/`same_member_def` 加的 `member_param_tys` 比较（附带的 D(sp)/D(xgcc SIGSEGV 注释），把成员身份键从「kind+名+形参个数」收紧成「再比形参类型」。这是一枚**未经单独验证**的尝试性修复，实际让 GCC 源码里同元数的构造重载不再被判为同一成员，从而触发 kv 转换与 wide_int 基类缺失。

**修复**：完整回滚这 3 处（两处条件 + `member_param_tys` 辅助函数），回到 `36857fea` 的成员身份判定；**不碰**同文件里的嵌套类类外定义修复。

**验证**：`gcc`/`opts`/`vec` 均 rc=0（回到 `36857fea` 水平）；嵌套类修复未受影响（vec iterator U=0、定义=20）；cargo test `3838 passed / 29 failed`（基线一致）。`spellcheck` 的既存缺口在下一节单独修复。

## spellcheck 缺口修复（11-15）—— tpl static access: result_type / get_precision

**症状**：`spellcheck.cc` 停在 `undeclared tpl static access: result_type`（修掉后前移到 `get_precision`）。这是 `36857fea` 就存在的既存缺口。

**根因链**（用 `DCC_SEMA_TRACE` / `DCC_TPL_DEBUG` 实测锁定，两处独立缺口）：

1. **`result_type`**：`wi::binary_traits<T1,T2>::result_type` 的实例类以补齐默认实参后的 4 参数名登记
   (`__dcc_template_wi_binary_traits_…_n0_n0`，P1/P2 是带默认值的非类型枚举参数)，而使用点只写 2 个实参。
   `sema` 的 TplStaticAccess 分支直接拿未补齐的 2 实参查实例类 → `classes=` 空 → 静态 typedef 查找落空。
2. **`get_precision`**：`gcc/wide-int.h` 的 `wide_int_ref_storage` 有两个同元数单参构造 —— 非模板
   `(const wi::storage_ref&)`(:1067，体仅 `storage_ref(x)`) 与成员模板 `template<T>(const T&)`(:1070，体含
   `wi::get_precision(x)`)。parser 的成员身份键只认「kind+名+形参个数」，两者 identity 同为 `(1,"",1)`，
   D413「成员模板定义顶掉类内声明」于是把非模板构造声明顶掉；native 的 `non_template_ctor_exactly_matches`
   再也找不到它 → 物化模板构造 → 实例化 GCC 从不生成的 `int_traits<wi::storage_ref>::get_precision`。

**修复**（三处，均为精确限定、不动全局身份键）：
- `sema.rs`：`tail.is_empty()` 分支先用 `normalize_template_id` 补齐默认实参再查实例类符号（与 `tail` 非空分支同口径）。
- `parser.rs`：D413 顶掉分支对 `wide_int_ref_storage` 的「非模板构造声明 vs 成员模板构造定义」不顶掉
  （那对是不同重载）；其余类（如 `poly_int` 的 `(const poly_int<N,Ca>&)`）顶掉照旧——那些是实例发射所必需，
  跳过会让 `vec_iterate` 等符号丢失（已实测）。
- `template.rs`：`non_template_ctor_exactly_matches` 的「必须带体」判据保留，仅对 `wide_int_ref_storage`
  的纯声明构造放行（真实 C++ 选非模板，不能再物化模板构造）；hash_table/vec 等所有其它类逐字不变，
  保住 D(xgcc SIGSEGV) 的 `call 0` 防线。

**为何不误伤**：任何「全局比形参类型」(`member_param_tys`) 或「全局加模板头位」的尝试都实测把 gcc/opts
打成 17/20 或制造 `vec_iterate` 未定义符号；本修复把例外精确锁到 `wide_int_ref_storage` 一个类名，其余路径零改动。

**验证**：4 个敏感 TU（`spellcheck`/`gcc`/`opts`/`vec`）均 rc=0；全量 `build_gcc_with_dcc.sh` **20/20 TU 编译成功、
ld 链接 xgcc 成功**（`xgcc --version` 仍 SIGSEGV rc=139，属独立运行期缺口）；vec.o 未定义符号相对当前源码基线零新增；
cargo test `3838 passed / 29 failed`（基线一致）。

## 本轮修复（11-15，已落地并验证）—— 嵌套类类外定义 U 符号

**症状**：`vec.o` 中 `hash_table<…>::iterator::operator++`/`::slide` 四个符号全为 U（0 定义），
链接 `--unresolved-symbols=ignore-all` 留 0 ⇒ 全局初始化期 SIGSEGV（下节详述）。

**真正根因（推翻「value_type 找不到」旧判读）**：gcc 的这两枚函数是**类模板嵌套类的类外定义**
（`hash-table.h:1202/1219 template<…> void hash_table<…>::iterator::slide()`）。dcc 的
`parser.rs attach_out_of_class_template_members` 明确把「所属类 = 主模板的嵌套类」的多级限定
`A<T>::B::f` **留在顶层**（旧注释标为「D11 剩余缺口」），随后 `filter_template_decls` 把顶层
`CppDecl::Template` 全部剔除 ⇒ 定义永不单态化。对照实验：类内定义的同形成员全部发射为 W；
仅「类外 + 嵌套类」组合失败。

**两处修复**：
1. `parser.rs`：新增 `template_owner_qualifier_with_nested` 拆出 `written` + 嵌套路径；
   `PendingTemplateMember` 增 `nested` 字段；放置阶段沿路径把定义并回对应嵌套类体（注入名用最内层
   嵌套类短名）。单级 `A<T>::f` 行为逐字不变。
2. `sema.rs lookup_unqualified`：所有既有兜底之后追加最后一跳——沿 `nested_entity_owner` 注册表
   向上找外层实例类，从其类作用域挑唯一的 static 成员。修复 `slide` 体里裸用外层 `is_empty`/
   `is_deleted` 的 `undeclared identifier`（摊平后的嵌套类是顶层类，原词法链丢失外层作用域）。
   只接静态成员，普通类行为不变。

**验证（金标准）**：
- 最小复现 `tmp/nested_outofline_repro.cpp` / `nested_enclosing_name.cpp`：修复前 U / 编译报错，
  修复后链接运行 rc=0；类外定义符号由 U→W。
- `vec.cc` 真实 flags 单编：`rc=0`，`iterator::operator++/slide` U **4→0**，定义 **0→20**。
- 全量 `build_gcc_with_dcc.sh`：嵌套类修复落地后先回到 19/20（仅 `spellcheck` 失败）；
  随后回滚 `d42b14ad` WIP 的 `member_param_tys` 回归（见「回归修复」节）并修掉 spellcheck
  缺口（见「spellcheck 缺口修复」节），最终 **20/20 TU 编译成功、ld 链接 xgcc 成功**。
- 链接层 `xgcc-probe` 中四符号全为 W、U=0；gdb 显示崩溃点已前移到
  `hash_entry::ctor_complete` 内一条普通访存（非 U 重定位）——即原 SIGSEGV 根因已消除，
  剩余为下一层独立缺口。cargo test release：`3838 passed / 29 failed`（基线一致）。

## 本轮修复（11-16，已落地并验证）—— 阶段 C 的三枚 dcc 缺口 + 两处构建口径修正

11-15 收尾时 `xgcc --version` 仍 SIGSEGV（rc=139）。本轮把崩溃点**逐层往下推**，
最终定位到 3 枚 dcc 编译器缺口 + 2 处**构建口径**错误（不是编译器缺口，但同样致命）。

### 缺口 D1050：类模板「类外成员定义」按 (名, 元数) 建索引 ⇒ 同名同元数的重载互相顶掉

**症状**：崩溃在全局初始化期 `rip=0`（跳进未定义符号）。缺失符号是

```
__dcc_template_hash_table_<Descriptor>_n0_xcallocator_ctor_complete_mbbbEmem_alloc_origin
```

按 dcc 自己的命名规则（`lower_ir.rs` 的 `overload_signature`/`type_sig`）拆开即
`hash_table<Descriptor, /*Lazy=*/false, /*Allocator=*/xcallocator>::hash_table(size_t, bool, bool, bool, mem_alloc_origin)`
（`_m`=long(size_t)、`_b`×3=bool、`E…`=枚举）。**注意**：这枚缺的不是 `hash_entry` 的构造函数
（`hash_entry` 只是 Descriptor 这个模板实参的名字，旧判读在此处误读）；缺的是 **`hash_table` 自己的构造函数**。

**根因**：`gcc/hash-table.h` 里 `hash_table` 有**两个类外定义的构造函数，元数都是 5**：

```cpp
// gcc/hash-table.h:646
template<typename Descriptor, bool Lazy, template<typename Type> class Allocator>
hash_table<Descriptor, Lazy, Allocator>::hash_table (size_t size, bool ggc, …, mem_alloc_origin origin MEM_STAT_DECL)
  : m_n_elements (0), … { … }
// gcc/hash-table.h:680
template<typename Descriptor, bool Lazy, template<typename Type> class Allocator>
hash_table<Descriptor, Lazy, Allocator>::hash_table (const hash_table &, bool ggc, …, mem_alloc_origin origin MEM_STAT_DECL)
  : m_n_elements (0), … { … }
```

dcc 挂载类外成员定义时，索引键是 **(owner, 成员名, 形参元数)**，不含形参类型 ⇒ 上面两枚**同键**，
**后定义覆盖先定义** ⇒ 先定义那枚的函数体被丢弃 ⇒ 调用点（来自 `gcc/hash-map.h:138` `hash_map` 类内 ctor 的
mem-initializer `m_table (n, ggc, sanitize_eq_and_hash, gather_mem_stats, HASH_MAP_ORIGIN PASS_MEM_STAT)`）
照常引用，实体永不发射 ⇒ U ⇒ `ignore-all` 留 0 ⇒ SIGSEGV。

**最小复现（`tmp/` 下固化）**：类模板的两个**类外**重载 ctor 同元数 ⇒ 先定义那枚是 U；换成两个**类内** ctor、
或改成元数不同、或非模板类 ⇒ 全部正常（`out_of_class_ctor_overload_same_arity.cpp`）。
「后定义活 / 先定义死」两个方向都要验，只验一个方向会误判为已修好。

**修复**（`parser.rs`）：`same_member_def` 对**非模板构造函数**追加形参类型比较
（`member_param_tys`），把两枚区分开。
**作用域必须窄**：只对「非模板 ctor」放开；普通成员函数/成员模板那一族各有各的缺口
（普通重载方法：`vec::iterate (unsigned, T*)` 与 `vec::iterate (unsigned, T**)` 同元数；
成员模板：D413 的「类外成员模板定义顶掉类内纯声明」分支），两族均**不在**本轮范围内。

### 缺口 D1051：C++ 路径把「界未知的外层数组」当成**指针变量**

**症状**：`hash_table` 构造函数体内 `size = prime_tab[size_prime_index].prime;`（`gcc/hash-table.h:664`）段错误：

```
9791e6: mov 0x32bdb3(%rip),%rax   # ca4fa0 <prime_tab>   ← 取的是数组首元素的**值**
9791f2: imul $0x10,%rcx,%rcx                          ; index * sizeof(prime_ent)=16
9791fd: mov (%rax),%eax                               ← ★ 崩溃（rax = 首 8 字节的值 + index*16）
```

正确形态应是 `lea prime_tab(%rip),%rax`（**取地址**）。

**根因**：`prime_tab` 在 `gcc/hash-table.h:299` 的声明是 `extern struct prime_ent const prime_tab[];`
（**界未知**）。dcc 的 C++ native 路径把界未知数组折成了 `T*` 并按**指针变量**取符号的值，
而 C 路径（`src/` 的 C 前端）是对的（实测 C 路径发 `lea`）。只有界未知的数组错：
界已知的 `extern T a[4]`、文件作用域**已定义**的数组，C++ 路径本来就发 `lea`。

**修复**（`lower_ir.rs`）：C++ 路径的全局符号 lowering 里，`CxxType::Array` 一律用**取址**（`lower_sym_addr`），
不再走标量取值分支。修复范围**只限「符号本身是数组」**这一个判据，不要放宽到「所有数组」。

### 缺口 D1052：类模板实例的**隐式析构**实体未发射（合成时机与询问时机错配）

**症状**：`xgcc --version` 打印完版本后**退出期**段错误（退出码仍是 139）。
引用点是 `gcc/ggc.h:174-177`：

```cpp
template<typename T> inline void finalize (void *p) { static_cast<T *> (p)->~T (); }
```

`gcc/ggc.h:180-186` 的 `need_finalization_p<T>()` = `!__has_trivial_destructor(T)` 让 `finalize<T>` 被实例化，
其体里 `p->~T()` 照常发调用；而 `hash_map<…>` **没有用户声明的析构**，它的隐式析构实体从未发射 ⇒ U。

**根因**（`sema.rs` `class_needs_destruction_rec`）：`hash_map<…>` 的隐式析构在**包围实例**
（`mem_alloc_description<vec_usage>`）的成员处理收尾时被合成，那一问递归到成员
`hash_table<hash_entry>` 实例 —— 它的析构体是**类外定义**（`gcc/hash-table.h:728`），此刻尚未构建
（合成实例类的成员体按 D74 延到 TU 末尾 drain 才建）⇒ 答「不需要析构」⇒ `hash_map<…>` 的隐式析构**不合成**；
稍后 `finalize<hash_map<…>>` 实例化时同一问答「需要」⇒ 伪析构调用照发 ⇒ 调用侧引用一枚从未发射的
`<hash_map<…>>_dtor_complete` ⇒ 退出期 rip=0。

**修复**（`sema.rs`）：对**合成实例类**（类名以 `__dcc_template_` 起）+ **用户声明了析构**的情形，
直接答「需要析构」，不再拿「体在不在 `hir.functions` 里」当判据（那是**时机**问题不是**事实**问题）。
`[temp.inst]/8` + D303 的「析构一律构建」保证这一族一定会有实体。

### 构建口径修正 1：`ld --unresolved-symbols=ignore-all` **不会**从静态归档取符号

原脚本注释写「libiberty 已接上」，实测**根本没生效**：链接产物里 `xmalloc`/`xcalloc`/`xrealloc`/
`xstrdup`/`unlock_std_streams` **一枚都没有**（`nm xgcc` 查不到），于是
`driver_global_initializations()` 第一句 `unlock_std_streams()` 就 call 0。
改成 `--warn-unresolved-symbols` 后 ld 正常从归档里提取成员，未解析符号改为打 warning。
（副作用：链接日志里会有约 3200 条未解析 warning，正好当「还缺什么」的清单用。）

### 构建口径修正 2：driver TU 集合不足，`--version` 运行期路径还缺 3 个 TU

`xgcc --version` 从 `main` 走到打印版本，只需要很少几个符号，但每个都得有着落：

| TU | 提供的关键符号 | 不补的后果 |
|----|---------------|-----------|
| `gcc/errors.cc` | `progname`（`driver::set_progname` 第一句就写它） | `progname = p` 写地址 0 |
| `gcc/memory-block.cc` | `mempool_obstack_chunk_alloc` / `…_chunk_free`（obstack 的 chunkfun） | obstack 首次分块 call 0 |
| `gcc/intl.cc` | `gcc_init_libintl`（需 `-DLOCALEDIR='"/usr/share/locale"'`，否则 `LOCALEDIR` 未声明） | `driver_global_initializations` call 0 |
| `gcc/diagnostic.cc` | `global_dc` + `diagnostic_context::initialize` | `diagnostic_initialize` call 0 —— **本轮仍未补上，见下节** |

TU 集合因此从 20 扩到 **24**（20 + 上述 3 个；`gcc/diagnostic.cc` 因 dcc 爆栈未纳入）。

### 本轮验证

- 全量 `JOBS=4 bash scripts/build_gcc_with_dcc.sh`：**24/24 TU 编译成功**（含新增 3 个）、ld 链接 xgcc 成功。
- `xgcc --version` 的崩溃点逐层前移：
  `rip=0（hash_table ctor 未发射）` → `prime_tab 取址` → `progname` → `obstack chunkfun`
  → `gcc_init_libintl` → **`diagnostic_initialize`（当前）**。
- `vec.o` 的 dcc 内部 U 符号：11 → **5**（剩 `poly_coeff_traits<…>::poly_int<…>::ctor_complete` ×3、
  `std_pair<mem_location*, vec_usage*>::ctor_complete`、`vec<…>::vl_ptr::iterate`）。
- cargo test release：`3838 passed / 29 failed / 2 ignored`（基线一致）。

## 当前唯一阻塞项：dcc 编 `gcc/diagnostic.cc` 无限递归爆栈

```
thread '<unknown>' has overflowed its stack
fatal runtime error: stack overflow, aborting
```

实测结论：
- **是无限递归，不是栈不够**：`ulimit -s 65536` 无效；`RUST_MIN_STACK=64M/256M/1G` 三档全部照样爆。
- **发生在 TU 解析结束之后**：dcc 输出的最后一条诊断是 `diagnostic.cc:2424`（文件最后一行）的
  fallthrough warning ⇒ 整份文件已解析完 ⇒ 递归在末尾的 drain / 成员体构建阶段。
- **diagnostic.cc 自身没有 template、也没有顶层 class/struct** ⇒ 递归源不是本文件的模板实例化，
  而是头部类 `diagnostic_context`（`gcc/diagnostic.h`）的成员体在 diagnostic.cc 里被构建这一过程，
  或 drain 阶段的某个合成逻辑。本文件里 `diagnostic_context::` 的成员定义从 222 行起密集分布
  （`initialize` / `color_init` / `urls_init` / `finish` / `dump` / `add_sink` / `push_owned_urlifier` / `pop_urlifier` …）。
- **同目录其它文件都不爆栈**：`diagnostic-show-locus.cc` 编得出 `.o`；`attribs.cc` 报的是另一枚缺口
  （`unknown class type: simplified_diagnostic…`）；`diagnostic-format-sarif.cc` 报别的错。

影响：`diagnostic.cc` 提供 `global_dc` 与 `diagnostic_context::initialize`，缺它
`driver_global_initializations()` 必崩 ⇒ **这是阶段 C 的最后一道门**。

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

- **阶段 C SIGSEGV —— 已于 11-16 闭合（详见「本轮修复（11-16）」节）**。
  11-15 的定位结论是：`vec.o` 中一条 `R_X86_64_PLT32` 重定位的目标符号在全部 `.o` 中都是 `U`，
  被 `--unresolved-symbols=ignore-all` 留空成 0（`rip=0x0`）。
  当时的未定义符号是 `hash_table<Descriptor>::iterator::operator++` / `::slide`
  （`Descriptor = simple_hashmap_traits<default_hash_traits<mem_alloc_description<X>>,
  mem_alloc_description_X_mem_location_hash_p_X_hash_entry>`，X=mem_usage/vec_usage）
  —— **不是** ctor、**不是** `hash_entry::iterator`：`iterator` 就是 `hash_table<Descriptor>` 的直接嵌套类
  （旧判读把 value_type 类型名里的 `_hash_entry` 误当成了嵌套类分隔）。
  根因（D365/D449 同族的嵌套类作用域缺口）：`hash_table<Descriptor>::iterator` 的成员
  `value_type *m_slot` 引用 `value_type`，而 `value_type = Descriptor::value_type = hash_entry`
  （`hash_map<mem_location_hash, X*>` 的嵌套类）；dcc 实例化该嵌套类时 `hash_entry` 登记在 `hash_map<…>` 的
  **类作用域**里，而合成实例体的词法作用域是全局，两头都看不见 ⇒ 嵌套类定义整体不发射，引用却照常生成。
  **11-15 已修**（`parser.rs` 的 `template_owner_qualifier_with_nested` + `PendingTemplateMember.nested`
  + `sema.rs lookup_unqualified` 末跳 `nested_entity_owner`）。
  **11-16 继续往下推**，发现下一枚 U 是 `hash_table<…>::hash_table(size_t,bool,bool,bool,mem_alloc_origin)`
  —— 旧判读「缺的是 `hash_entry` 带 mem-initializer 的构造函数」**在此处被推翻**：
  `hash_entry` 只是 Descriptor 这个模板实参的名字，拥有该构造函数的是 `hash_table` 自己。
  该枚由 D1050（类外同名同元数重载互相顶掉）闭合。
  **验证手段**：`vec.cc` 单编 + `nm -u`（`hash_table_.*ctor_complete` 3→0）；
  独立复现用 `tmp/` 下固化的最小夹具（类外同名同元数重载 ctor），详见「本轮修复（11-16）」节。
- 最小复现骨架仍在 `tmp/hash_entry_nested_ctor.cpp`（类内定义嵌套 `hash_entry` 形状），但其简化链未触发
  上述深嵌套 owner 错位，仅作结构参考；`tmp/hash_entry_owner_repro.cpp` 是向深一层嵌套（`mem_location_hash`
  作 `hash_entry` 实参）靠拢的复现尝试，但会先触发 D449 完备性报错，待 D449 收紧后可复用。
  > 11-13「SIGSEGV 主因是缺失 TU 的未定义函数」归因**已被推翻**：当时记录 20/20 全编出而 SIGSEGV
  > 依旧，说明是另一枚未定义符号。该 20/20 记录本身未经受控 HEAD 复核（11-15 实测 `36857fea`
  > 上 `spellcheck` 即失败，为 19/20；`d42b14ad` 的 WIP 又一度把 gcc/opts 打成 17/20，均已修复）。
  > 11-15 末：spellcheck 缺口修复后全量构建**实测**达到 20/20（不再是未复核记录），ld 链接成功，
  > 但 `xgcc --version` 仍 SIGSEGV —— 确认崩溃是独立的运行期缺口，与 TU 完整性无关。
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
