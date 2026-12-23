# DCC 错误诊断码参考

> 最后更新：2026-12-02（补录第 7.5 节：源码中已存在但此前未成节的码）
> 实现：`src/diagnostics.rs` · 回归：`tests/targets/errors.rs` + `tests/fixtures/errors/`
> 一致性自检：`grep -rhoE 'Diagnostic::(err|warn)\("E0[0-9]{3}"' src/ | grep -oE 'E0[0-9]{3}' | sort -u`
> 与本文码表应无差集（注释里出现的码不计）。

本文档是 DCC **Diagnostic 错误/警告码**的权威说明。CLI 参数错误（`dcc: error: …`，无 `[Exxxx]`）不在编号体系内，见 [CLI 非编号错误](#cli-非编号错误)。

---

## 1. 输出格式

所有带编号的诊断采用 **GitHub 风格**四段式输出（终端带 ANSI 颜色，snapshot 测试剥离颜色）：

```text
error[E0006]: ../expected expression, got Semi
  --> main.c:3:13
   3 |     int x = ;
     |             ^
  hint: expected a value, variable, or expression here
```

| 字段 | 说明 |
|------|------|
| 严重性 | `error` / `warning` / `note` |
| 码 | 方括号内，如 `[E0006]`、`[W0001]` |
| 位置 | `file:line:col`（1-based） |
| 源码行 | gutter + `\|` + 原文 |
| 指针 | `^` 重复 `len` 次 |
| hint | 可选修复建议 |

### 1.1 颜色控制：`-fdiagnostics-color=<policy>`

| 取值 | 行为 |
|------|------|
| `always` | 始终输出 ANSI 转义序列（强制上色，便于 `tee` / `less -R` 配色） |
| `never` | 始终不输出（适合重定向到日志/文件/CI artifact） |
| `auto` | 仅当 stderr 是 TTY 时输出（**默认**；`std::io::IsTerminal`） |

非法值会以 `dcc: error: invalid -fdiagnostics-color value: …` 拒绝并退出码 2。  
覆盖所有错误路径（CLI 错误 / Driver 错误 / 模板树提示），保证 `tee`、`less -R`、CI artifact 行为一致。

### 1.2 输出格式：`-fdiagnostics-format=<style>`

| 取值 | 形态 | 典型首行 |
|------|------|----------|
| `github` | 默认 GitHub 四段式 | `error[E0006]: ../expected expression, got Semi` |
| `clang` | Clang 风格（去掉 `[E0006]` 括号） | `error: expected expression, got Semi` |
| `msvc` | MSVC 风格 | `main.c(3,13): error E0006: expected expression, got Semi` |
| `vi`    | 单行（无 caret / 无 hint） | `main.c:3:13: error[E0006]: ../expected expression, got Semi` |
| `sarif` | SARIF 2.1.0 JSON（写到 stderr） | `{"$schema": … "version": "2.1.0" …}` |

非法值会以 `dcc: error: invalid -fdiagnostics-format value: …` 拒绝并退出码 2。  
SARIF 输出经 `render_sarif` 统一序列化，消息体走 JSON 转义（`"` `\` 控制字符等）。

### 1.3 模板树：`-fdiagnostics-show-template-tree`

开启后，若诊断消息内含 `Foo<…, Bar<…>>` 形式的尖括号嵌套，将额外输出 `  template-tree:` 折叠视图（按层级缩进展开类型参数）。  
当前 C 前端**不会**构造带模板的诊断（占位实现），开关主要用于：

- 配合 `C++` 路径输出（`--target c++` 试验性）
- IDE 集成测试时验证开关被接受而不破坏现有诊断布局

`-fno-diagnostics-show-template-tree` 显式关闭（默认）。  
模板树解析为 O(N) 字符级扫描（`split_top_level_commas`），不依赖正则。

---

## 2. 编号规则

| 前缀 | 范围 | 子系统 | 源文件 |
|------|------|--------|--------|
| `E00xx` | 0001–0015 | Parser（语法/声明） | `src/frontend/parser/` |
| `W00xx` | 0001–0007 | Parser 警告 | `src/frontend/parser/`, `src/frontend/format_check.rs` |
| `E01xx` | 0100–0102 | Driver（I/O、汇编） | `src/session/driver/` |
| `E01xx` | 0103–0104 | C++20 Modules（ODR / 接口缺失） | `src/session/driver/`, `src/cpp/modules.rs` |
| `E02xx` | 0200–0209 | Preprocessor（`#` 指令） | `src/frontend/preproc/` |
| `W02xx` | 0200–0201 | Preprocessor 警告 | `src/frontend/preproc/` |
| `E03xx` | 0300–0312 | 目标/代码生成/链接 | `src/session/driver/`, `src/codegen/x86_64.rs`, `src/link/mod.rs` |
| `E10xx` | 1001–1010 | Typed IR（语义/降级） | `src/ir/mod.rs` |
| `W03xx` | 0301–0313 | 类型转换/OpenMP 警告 | `src/frontend/parser/`, `src/session/driver/` |
| `W04xx` | 0400–0403 | PCH 警告 | `src/frontend/preproc/` |
| `W10xx` | 1000–1015 | IR/Parser 降级警告 | `src/ir/mod.rs`, `src/frontend/parser/` |
| `E11xx`/`E12xx`/`W1211` | 1130–1212 | Parser 语义诊断（按宿主 gcc 实测逐条对齐） | `src/frontend/parser/` |

**严重性**：

- `E*`：硬错误，编译/链接中止（exit 1）
- `W*`：警告，默认不中止；Driver 在解析成功后仍会打印 warning（`-fsyntax-only` 亦如此）

---

## 3. Parser：`E0001`–`E0017`

语法分析、声明与表达式层面的错误。

| 码 | 消息（典型） | 含义 | 触发条件 | hint（如有） | Snapshot |
|----|--------------|------|----------|--------------|----------|
| **E0001** | `expected …, got …` | 期望特定 token | `expect()` 失败；asm 缺 `(`；`_Generic` 无匹配；`&&` 后非标签；`expected '(' after _Alignof` 这一抄本自 🟢 `D870` 起**只剩一面**：`_Alignof x`／`__alignof__ x` 不带括号 gcc 五档全收（旧读数把这一臂整臂硬拒 = 过拒真程序），只有裸写的 `alignof` 在非 C23 档仍交这一句（实测 gcc 在那四档交的是 `‘alignof’ undeclared` ⇒ 措辞差记 ⚪ `D893`） | `check the syntax near this position` 等 | 无（旧夹具 `e0001_alignof.c` 写的是 `int x = _Alignof int;`，🟢 `D870` 起那一形归 E0006 ⇒ 改名 `e0006_alignof_operand.c`） |
| **E0002** | `expected ';', '=', '(', got …` | 声明不完整 | 变量/声明符后遇到非法 token | `declaration must end with ';' or have an initializer` | `e0002.c` |
| **E0003** | `expected struct name or '{'` / `expected type, got …` | 类型说明符非法 | `struct;`、说明符后非法 token | struct/typedef 相关 hint | `e0003.c` |
| **E0004** | `expected identifier, got …` | 需要标识符 | `int 123;`、typedef 名非法。🟢 `D937` 站之前这一句还替**说明符序列**那一格答错：存储类写在类型说明符之后时（`int typedef g;`/`void typedef g;`/`int auto x;`/`int _Thread_local v;`）那一枚 token 从没被吃到，于是落到名字位报 `expected identifier, got KwTypedef`（⇒ 过拒真程序）。现在说明符串里的八枚拼写由一枚读者 `d937_take_scspec_after_type` 吃（住处：第二圈圈顶 + `parse_decl_specifiers` 的出口；推导位那一形关掉），本句只在**真正的**名字位缺名字时问（`typedef` 写在声明符之后那一形仍交本句，差文面归 ⚪ `D940`）；🟢 `D941` 站再补一条：限定符夹在类型与存储类之间（`void const typedef g;`）时也曾经落到本句，那一臂的 token 表**不含 `restrict`**（本站没有 `invalid use of ‘restrict’` 那座 ⇒ ⚪ `D944`） | `identifiers must start with a letter or '_'` | `e0004.c` + lib `d937_the_storage_class_after_the_type_faces_in_the_c23_mode`/`…_pre_c23_mode` + integration `d937_the_storage_class_after_the_type_faces_match_the_host_gcc_two_modes`（68 形 × 两档）与 `d937_the_storage_class_after_a_keyword_or_typedef_name_matches_the_host_gcc_two_modes`（33 形 × 两档） |
| **E0005** | ~~`duplicate enum member '…'`~~（**本站作废**） | 重复定义 | 🔴 `D921`/⚪ `D910` 站撤码：enum 体内重名改由枚常量名册那一座 `d921_ask_enumerator` 答 `redeclaration of enumerator ‘A’`（**`E1181`**，落点在第二枚名子）+ 伴句 `previous definition of ‘A’ with type ‘int’`（`E1167`，点第一枚；按实量伴句的类型拼 `int` 而不是 `enum E`）；同名 typedef 二次定义那一面自 🔴 `D896` 起本就改交 `E0007` + `E1167` ⇒ 本码不再答（形状本钉 0 处） | ~~`each enumerator name must be unique`~~（随码撤） | ~~`e0005.c`~~ ⇒ `e1181.c` |
| **E0006** | `expected expression, got …` | 期望表达式 | `int x = ;`、不完整表达式；🟢 `D870` 起还包括不带括号的对齐操作数写在**类型**上的那一面（`_Alignof int`／`__alignof__ int` 落在类型关键字起点，实测 gcc 同位同硬错、只差措辞 ⇒ ⚪ `D893`） | `expected a value, variable, or expression here` | `e0006.c`, `bad.c`, `e0006_alignof_operand.c` |
| **E0007** | `conflicting types for ‘x’; have ‘float’` | 同一枚名字**种类没换**而类型不相容 | 座位只在 `d896_ask_conflicting` 一处；三枚读者：`register_typedef`（typedef 那一臂）+ `parse_decl` 的**收口**（`d896_check_decl`，对象臂与函数臂）—— 从前它挂在标量声明符臂上，数组/指针/函数那几臂在写名册之前就 `return`（实测 `int v; int v[2];` 一句不交、`rc=0` 落产物）。判据只三格相容：`Type` 相等、同 tag 而任一方不完整（内核那形）、数组只有一边写下边界；**不**借 `types_compatible`（那座是 `_Generic` 的读法，会把 `char`/`signed char`、`int`/`unsigned`、`void *`/`char *` 折成相容，实测三对 gcc 都问）。`_Atomic` 那一格明确不问 ⇒ 🔴 `D899`。账读**两枚**：对象/函数比 `d896_main`、typedef 比 `d895_kind`；两本账自 🟢 `D936` 起**按名逐枚留档**（「合上才挪、冲突不挪」仍在：入账只在两名助手里发生 ⇒ 同一作用域读到的还是第一枚，块里那一枚不再顶掉外面那一位）。**入口那枚「同作用域」自 🟢 `D925` 起读共用判据 `d925_scope_splits`**：块作用域那枚原型递给文件作用域的定义时照问（`W1` `int f(void){ void g(void); } void g(int x) {}` ⇒ 1:35 + 伴句 1:19，两档同读；`Y10` 同形交存储类那两句），对象侧的遮蔽仍一律不问。残两面按现量各有户头：两枚**函数定义**而类型不合时 gcc 交本句而不是 `E1173` ⇒ ⚪ `D932`；问过一轮之后函数那一族的主账按实测**换新** ⇒ ⚪ `D933`。落点在新声明符的标识符，伴句 `E1167` 在先前那一枚名子。**🟢 `D904` 站补一句判据**：本句问的是**书写类型** ⇒ C 里 `char`/`signed char`/`unsigned char` 三枚各算一枚（本站从前在 `resolve_base` 把 `char` 折成 `SChar` ⇒ `char v; signed char v;` 一类七形根本不进本句 = 假收）；「写下过 `signed`」那一枚事实由 `d904_keep_signed_spelling` 在三处读者前折回来 ⇒ `have ‘…’` 与伴句点名的都是**源码里写的那一枚**。 | — | `e0007.c`（对象那一面）、`e0007_typedef.c`（typedef 那一面） ｜🟢 `D903` 站补**事实来源**（码与抄本不换）：比较时两侧类型的**所指那一层**现在带着 `const`/`volatile`（`parse_ptr_suffix` 的第一枚 `*` 折 `spec_quals`）⇒ `const int *p; int *p;` 与反序两句都交，伴句的 `'const int *'` 不再被印成 `'int *'`；顶层那一格仍归 🟢 `D899`／🟡 `D919` |
| **E0008** | `variable declared with void type` | void 不能作对象类型 | `void v;` | `use 'void *' for generic pointers` | `e0008.c` |
| **E0009** | `unknown type or typedef '…'` | 未知类型名 | 未声明的 typedef/类型 ident。🟢 `D937` 站把「登记到哪本账」补全：吃到 `typedef` 之后名字进 `typedefs` 那本而不是对象那两本（`locals`/`globals` 里刚写下的那一枚一并退回），于是 `int typedef g; g x;` 与 `char typedef c2; c2 x;` 后半句不再报本句；反向那一格（只改排水不改登记）实测会留下**多一枚符号的 `.o`** ⇒ 本站用 `nm` 验，不用 `rc`/产物那把尺（它看不见） | `declare the typedef before using it` | `e0009.c` |
| **E0010** | `_Static_assert` 消息字符串 | 静态断言失败 | `_Static_assert(0, "msg")` 条件为 0 | — | `e0010.c` |
| **E0011** | `division by zero…` / `not an integer constant expression` | 静态断言表达式非法 | `_Static_assert(1/0, …)` 等 | — | `e0011.c` |
| **E0012** | `expected string literal in _Static_assert` | 断言消息非字符串 | `_Static_assert(1, 123)` | `the second argument must be a diagnostic string` | `e0012.c` |
| **E0013** | `__builtin_choose_expr condition is not constant` | 选择表达式非常量 | 非常量条件传给 `__builtin_choose_expr` | — | `e0013.c` |
| **E0014** | `output operand N constraint '…' missing '=' or '+' prefix` | 输出约束缺前缀 | asm 输出操作数约束未以 `=` 或 `+` 开头 | `add '=' for write-only or '+' for read-write output` | `e0014.c` |
| **E0015** | — | 预留：旧 asm 操作数 hard error 已降级 | asm 模板缺失/越界操作数与 matching constraint 数字问题现在按 **W0008** warning 处理；P0-5: 未识别 mnemonic 产生 `E0311` hard error | — | — |
| **E0016** | — | 预留：旧重复 asm 操作数名 hard error 已降级 | 重复 `[name]` 现在按 **W0008** warning 处理；P0-5: 不合法操作数模式产生 `E0311` hard error | — | — |
| **E0017** | `implicit declaration of function '…'` | 严格标准下的隐式函数声明 | C99+ / GNU99+ 模式中调用未声明函数，且未关掉这一问（`-fpermissive` 降成 `W1000` 警告；`-Wno-implicit-function-declaration` 整句不问，与宿主 gcc 14/15 同判） | `declare the function before use, or pass -fpermissive / -Wno-implicit-function-declaration` | — |
| **E0035** | `expected identifier or ‘(’ before ‘X’` | 成员位的说明符串已吃过、文法在等**声明符**那一格撞禁 （🟢 `D680` 的 storage class + 🟢 `D975` 的 C23 `constexpr`） | 两句（串首 `E0034`／串中 `E0035`）共用 `reject_member_specifier_word` 一处收口 ⇒ 一枚码一处分配 | 🟢 `D975` 站 lib 两本 + integration 一枚腿 |

### Parser 警告：`W0001`、`W0005`、`W0007`、`W0008`

| 码 | 消息 | 含义 | 触发条件 | Snapshot |
|----|------|------|----------|----------|
| **W0001** | `type defaults to 'int' in declaration without a type specifier` | 隐式 int（GNU 兼容） | 仅有存储类：`static x;`（C99+ 默认档位按 GCC 14+ 交 `E1152`；`-fpermissive` 降回本码，`-Wno-implicit-int` 整句不问） | `w0001.c` |
| **W0005** | `impossible constraint: asm constraint '…' does not match expression type '…'` | 约束与类型不匹配 | asm 约束与操作数表达式类型不兼容（如浮点绑 `r`/`rm`、整数绑 `x`）且按 dcc 兼容策略仅告警不中断；GCC 通常报 `impossible constraint` error | `use an XMM/x87 constraint for floating-point operands or change the expression type` | — |
| **W0007** | `mixing named and unnamed asm operands` | 命名/位置混用 | asm 语句中部分操作数有 `[name]` 部分没有 | `name all operands or use positional references consistently` | — |
| **W0008** | `asm template references operand %N but only M operand(s) provided` / `asm template references unnamed operand '%[name]' which does not exist` / `duplicate asm operand name '…'` / `matching constraint references …` | mini-asm 非法操作数降级 | 模板占位符缺失/越界、matching constraint 数字无效、重复 `[name]` 等原先 hard error 的 asm 操作数问题 | `add the missing operand or fix the template index` 等 | — |

### IR/Parser 降级警告：`W1000`、`W1004`、`W1009`–`W1015`

| 码 | 消息 | 含义 | 触发条件 | 源文件 |
|----|------|------|----------|--------|
| **W1000** | `implicit declaration of '…' (assumed int)` | 宽松模式隐式函数声明 | C89/GNU89，或 `-fpermissive` 下调用未声明函数 | `parser.rs` |
| **W1004** | `dereference of non-pointer type (implicit declaration?)` | 非指针解引用降级 | 对非指针类型做 `*`；通常由隐式声明引起 | `ir.rs` |
| **W1009** | `unknown aggregate member '…' (incomplete struct?)` | 未知聚合成员降级 | 降级兜底（内核头里记录可能不完整）；**C 那一侧「记录完整而成员不在名册」已由解析器硬答**（`E1160`，🟢 `D865`）⇒ 这一枚不再替那一问答 | `ir.rs` |
| **W1010** | `member access on non-struct/union type (implicit declaration?)` | 非聚合成员访问降级 | 对非 struct/union 做 `.`/`->` | `ir.rs` |
| **W1012** | `variable-length array size not determinable at compile time` | VLA 大小非常量 | `ArraySize::Var` 且 `const_eval` 求值失败 | `ir.rs` |
| **W1013** | `unresolved type '…' in typed IR, assuming int` | 未解析类型降级 | `Type::Named` 在预扫描映射中未找到 | `ir.rs` |
| **W1014** | `unknown qualifier token '…' in pointer declarator` | 未知指针限定符 | `skip_ptr_qualifiers` 遇到非 const/volatile/atomic/restrict 的标识符 | `parser.rs` |
| **W1015** | `return type of '…' is not known; assuming int` | 未知 builtin 返回类型 | `__builtin_*` 不在已知列表中且无函数声明 | `parser.rs` |

---

## 4. Driver：`E0100`–`E0104`、`E0300`–`E0312`

驱动层：读源、写产物、调汇编器、目标选项、代码生成后端，以及 C++20 Modules 接口装载/ODR。

| 码 | 消息（典型） | 含义 | 触发条件 | Snapshot |
|----|--------------|------|----------|----------|
| **E0100** | `no input file` / `cannot read …` | 输入缺失或不可读 | 无参数（Diagnostic 形式为后者）；打开失败 | `e0100_*` 测试 |
| **E0101** | `cannot write …` | 写文件失败 | `.o`/`.s`/`.d`/dep 文件写入失败 | `e0101.stderr.snap` |
| **E0102** | `cannot invoke assembler` / `assembler failed` | 汇编器失败 | 调 `as` 失败或非零退出 | `e0102.stderr.snap` |
| **E0103** | `C++20 modules: ODR violations detected` | 多个模块接口对同一链接身份给出不同签名/布局 | `import` 集合（含本 TU 自有接口）里出现 同键不同实体 | `cpp_odr_conflict_rejected` |
| **E0104** | `import of module 'm' failed: no module interface file 'm.bmf' found` | 模块接口文件定位不到（不保留“忽略缺失”逃生门） | `import m;` / `import :part;` 在 `--emit-module-file` 父目录→源文件同目录→`.`→`-I` 均无对应 BMF | `cpp_module_import_not_found_diagnostic` |
| **E0300** | `floating-point code requires SSE…` | SSE 与浮点代码冲突 | `-mno-sse` 且 TU 含 float/double | `e0300.stderr.snap` |
| **E0301** | `dcc C backend failed for …` / `cannot write …` | 代码生成后端失败或写输出失败 | dcc C 后端非零退出；输出文件写入失败 | — |
| **E0310** | `a __global__ function '…' cannot also be __host__ or __device__` | CUDA 函数限定符冲突 | `__global__` 与 `__host__`/`__device__` 同时出现 | — |
| **E0311** | `unsupported inline asm instruction …` / `… cannot be encoded by dcc …` | mini-asm 编码失败：助记符不在表内，或操作数形态超出表能力 | `--asm-fallback=error`（默认）且内联汇编不可编码 | `asm_fallback_default_is_hard_error`、`mini_asm_*_is_hard_error` |
| **E0312** | `--asm-fallback=gas is unavailable for <arch> target` | 目标后端还不能把整个 TU 渲染成真 GAS 文本（`Feature::GasTextOutput`） | `--asm-fallback=gas` 用于不具备该能力的后端 | `asm_fallback_requires_gas_text_capability` |
| **E0321** | `inline asm output operands N and M are both bound to storage '…'` | 同一条 asm 的两个输出被绑到同一块存储（绑定错，不是编码器能力问题） | `codegen/x86_64/asm/opmap.rs` 的 fail-closed 闸门命中；不走 `E0311` 透传通道，因为 `--asm-fallback=gas` 的提示在这里是误导 | `e0321_asm_output_conflict`（另见 `tests/fixtures/opt/ssa_asm_output_slot_alignment.c` 的绿灯对照） |

**CLI 形式的 E0100**：无输入文件时，`cli.rs` 直接输出 `dcc: error: no input file`（无 `[E0100]`），exit 2。语义等价于 Diagnostic E0100。

**E0103/E0104 的 snapshot 形式**：两者只能由多 TU 模块场景触发（需先 `--emit-module-file` 产出 BMF），
因此不用 `tests/fixtures/errors/*.c` 单文件快照，而由 `tests/integration/main.rs` 里的
`cpp_module*` / `cpp_odr_*` 集成测试直接断言 stderr 文本与退出码。

---

## 5. Preprocessor：`E0200`–`E0209`、`W0200`–`W0201`、`W0400`–`W0403`

`#` 指令与翻译阶段 3 错误。  
**注意**：预处理错误在 Driver 中可能 **打印两次**（预处理阶段 + `main` 统一打印），snapshot 已锁定该行为。

| 码 | 消息（典型） | 含义 | 触发条件 | Snapshot |
|----|--------------|------|----------|----------|
| **E0200** | `#elif after #else` / `#elifdef after #else` / `#elifndef after #else` | 条件块结构错误 | `#else` 之后再次出现 `#elif*` | `e0200.c` |
| **E0201** | `duplicate #else` | 重复 `#else` | 同一 `#if` 链中两个 `#else` | `e0201.c` |
| **E0202** | `#endif without #if` | 无匹配 `#if` 的 `#endif` | 孤立的 `#endif` | `e0202.c` |
| **E0203** | `#error …` | `#error` 指令 | 源码中 `#error msg` | `e0203.c` |
| **E0204** | `expected "file" or <file>` | `#include` 语法错误 | `#include BOGUS` 等非法路径 token | `e0204.c` |
| **E0205** | `cannot read …: Permission denied` | 头文件存在但不可读 | `#include "secret.h"` 且文件权限拒绝 | `e0205.c`（Unix） |
| **E0206** | `include file not found: …` | 头文件未找到 | `#include "missing.h"` | `e0206.c` |
| **E0207** | `unterminated block comment` / `#embed` 语法 | 注释未闭合 / `#embed` 参数非法 | `/*` 未闭合；`#embed` 非文件路径 | `e0207.c` |
| **E0208** | `source is not valid UTF-8` / `embed file not found` | 源编码 / embed 文件 | 非法 UTF-8 字节；`#embed` 找不到文件 | `e0208_utf8`、`e0208_embed.c` |
| **E0209** | `cannot read forced include …` | 强制包含不可读 | `-include secret.h` 且读失败 | `e0209.c`（Unix） |

### Preprocessor 警告：`W0200`–`W0201`、`W0400`–`W0403`

| 码 | 消息 | 含义 | 触发条件 | Snapshot |
|----|------|------|----------|----------|
| **W0200** | `#warning …` | `#warning` 指令 | 源码中 `#warning msg` | — |
| **W0201** | `macro expansion depth limit (128) reached; expansion of '…' left unexpanded` | 宏嵌套展开深度超过 128 层上限 | 超长宏链或间接递归宏 (如 `#define A B` / `#define B A` 超过 128 层)；每 TU 仅警告一次 | — |
| **W0400** | `PCH … is incompatible with current macro state` | PCH 不兼容并回退 | 预编译头与当前宏状态冲突 | — |
| **W0401** | `failed to load PCH …` / `cannot read PCH file …` | PCH 加载失败并回退 | 预编译头文件损坏、版本不兼容或不可读 | — |
| **W0402** | `failed to write PCH …` | PCH 写入失败并回退 | 磁盘满、权限问题或目标目录不存在 | — |
| **W0403** | `PCH … not created due to preprocessing errors` | PCH 未创建 | 预处理阶段已有错误，跳过半状态 PCH 写出 | — |

---

## 6. Link（`-r`）：`E0301`–`E0305`

可重定位链接 / LTO 合并路径（`src/link/mod.rs`）。

| 码 | 消息（典型） | 含义 | 触发条件 |
|----|--------------|------|----------|
| **E0301** | `cannot read input bundle: …` | 输入束读取失败 | 链接输入文件解析失败 |
| **E0302** | `symbol resolution failed: …` | 符号解析错误 | 未定义符号或重复定义 |
| **E0303** | `layout failed: …` | 布局计算失败 | ELF 布局构建错误 |
| **E0304** | `relocation failed: …` | 重定位失败 | 应用重定位时出错 |
| **E0305** | `failed to parse vDSO '…': …` | vDSO 解析失败 | `--vdso=` 指定的 ELF 文件格式错误或不存在 |

**Legacy 链接器**（`src/link/legacy.rs`）仍使用 `E0200`–`E0203`：

| 码 | 消息（典型） | 含义 | 触发条件 |
|----|--------------|------|----------|
| **E0200** | `no input files for link` | 链接无输入 | `dcc -r` 无 `.o` 输入 |
| **E0201** | `cannot read …` / `cannot write …` | 读写失败 | 输入/输出文件操作失败 |
| **E0202** | `cannot invoke ld` / `ld -r failed` | `ld` 失败 | 未安装 binutils 或 `LD=` 路径无效 |
| **E0203** | `cannot write LTO temp` / `objcopy failed…` | LTO 节注入失败 | 写临时文件或 `objcopy --update-section` 失败 |

---

## 7. Typed IR：`E1001`–`E1010`

AST 降级到 Typed IR 及验证阶段的语义错误（通常需 `-c` 或完整编译，非 `-fsyntax-only`）。

`validate` 覆盖：二元/一元运算、赋值、条件表达式、向量聚合初值、向量/复数类型转换。

| 码 | 消息（典型） | 含义 | 触发条件 | Snapshot |
|----|--------------|------|----------|----------|
| **E1001** | — | 预留：旧未解析类型硬错误已降级 | `Type::Named` 未解析类型现在按 **W1013** warning 处理，不再中止编译 | — | — |
| **E1002** | `IR function has no name` | 函数名为空 | `int () { return 0; }` 无名函数定义 | `e1002.c` |
| **E1003** | `unsupported floating-point operation …` | 不支持的 float 运算/转换 | 如 `float` 的 `|`、一元 `!`/`~`、float↔pointer；支持 `+ - * / %`、比较与 `&& \|\|`、float↔float、int↔float cast | `e1003.c` |
| **E1004** | `cannot dereference a non-pointer expression` | 非法解引用 | `*x` 其中 `x` 非指针 | `e1004.c` |
| **E1005** | `va_arg currently requires a va_list object` | `va_arg` operand 非法 | 对非 `va_list` 对象做 `va_arg` | `e1005.c` |
| **E1006** | `global initializer for '…' is not a supported constant expression` | 全局初始化非常量 | `int g = main();`；支持整数/浮点字面量、`sizeof`/`offsetof`、cast、复合字面量、向量 `{1,2,3,4}` 等 | `e1006.c` |
| **E1007** | `unsupported vector operation …` / `vector assignment …` | 向量运算/赋值/转换不支持 | 向量支持标量逐元素 `+ - * /`（非 XMM SIMD），initializer cast，以及同尺寸 vector/scalar、vector/vector、complex→vector bitcast；一元运算和不同尺寸 cast 被拒绝 | `e1007.c`、`vector_binop_non_ident.c` |
| **E1008** | `unsupported complex operation …` | 复数运算/转换不支持 | `_Complex float` 的 `%`、复数 bitwise/shift、complex→unsigned，以及不同尺寸 complex/vector cast 等 | `e1008.c` |
| **E1009** | `unknown aggregate member '…'` | 未知成员（旧的 typed-IR 那一句） | **本站已不由这一枚答**：`struct S { int a; }; … s.b` 那一问按实测（gcc `rc=1` 不落产物、点在 `.` 上）由解析器的 `E1160` 答（🟢 `D865`）；夹具 `e1009.c` 走的是普通 error 路径 | `e1009.c`（快照已按 `E1160` 重钉） |
| **E1010** | `member access requires a struct or union` | 非聚合成员访问 | 对非 struct/union 做 `.` / `->` | `e1010.c` |
| **E1156** | `‘X’ undeclared (first use in this function)` / `‘X’ undeclared here (not in a function)` | 值位上的未声明标识符 | 名字查找那一问由解析器答（一座三名册：每函数每名一句、文件作用域报过即毒化全 TU、伴句 `N0001` 全 TU 只配第一枚函数体内的报句）；调用位不在这里答（归 `E0017` 隐式声明与 `E1155` called object） | `tests/fixtures/` 无，判据走 `d828_*` 五本 + integration `d828_undeclared_identifiers_match_the_host_gcc_three_modes` |
| **N0001** | `each undeclared identifier is reported only once for each function it appears in` | note 级别第一条 | `E1156` 在函数体位的第一句之后；抄本与宿主 gcc 逐字同 | 同上 |
| **E1157** | `‘for’ loop initial declarations are only allowed in C99 or C11 mode` | C89 档的 `for` init 声明 | 只看语言档位旗 `ParseOptions::c89_mode`（由 `-std=c89`/`-std=gnu89` 推，**不**掺 `-fpermissive`：实测 gcc `-std=gnu89 -fpermissive` 照拒 `rc=1`、`-std=gnu23 -fpermissive` 照收 `rc=0`）；逐枚 init 声明各一句（实测同一函数两枚 `for` ⇒ `1:15` 与 `1:46` 各一句）、落点是那一枚 `for` 自己的 token | `tests/fixtures/` 无，判据走 lib `d864_for_init_declaration_is_refused_only_in_c89_modes` + integration `d864_for_init_decl_c89_modes_match_the_host_gcc` |
| **N0002** | `use option ‘-std=c99’, ‘-std=gnu99’, ‘-std=c11’ or ‘-std=gnu11’ to compile your code` | note 级别第二条 | `E1157` 的第一句之后、**全 TU 只配一次**（实测同一函数两枚 `for`、两枚函数各一枚 `for` 都只交一次）；抄本与宿主 gcc 逐字同 | 同上 |
| **E1196** | `‘return’ with a value, in function returning void` / `‘return’ with no value, in function returning non-void` | `return` 带的值与本枚函数返回类型不般配（真源 `gcc/c/c-typeck.cc:12834` `c_finish_return` 两臂）；硬档 = `c99` 及以后且不带 `-fpermissive`；伴句 `N0003 declared here` 落 **declarator 名字位** | 判据一座 `d863_return_mismatch`（先问值的类型是不是 `void`、再问返回类型是不是 `void`）+ 发射一座 `d863_check_return`（主句 + 伴句成对）；在场账一本 `d863_ret`（三枚入口／四枚出口，与 `current_function` 同轨） | 🟢 `D863` 站 lib 四本（正面钉宿主「硬错句数 + 落点 + 伴句落点」、反面锚、档位本三张读数、形状本钉座位）+ integration 一枚腿 |
| **E1197** | `‘[*]’ not allowed in other than function prototype scope` / `‘static’ may not be used with an unspecified variable length array size` / `‘static’ may not be used without an array size` | 🟢 `D1009` 的三句（同一枚码） | 座位在 `Parser::d1009_emit` 一枚（两座判据 + `static` 两句都走它 ⇒ 一枚码一处分配）；`[*]` 那句两臂按射程分岔：原型外落**本圈的 `[`**、带体的函数定义落**声明起点**（宿主那两句都不带 loc）；`static` 两句落 `static` 自己，问完复位 `star_seen` ⇒ 不叠定义那一句 |
| **E1198** | `void value not ignored as it ought to be` / `invalid use of void expression` | 🔴 `D1003` 的两句（同一枚码、两枚抄本） | 座位在 `Parser::d1003_emit` 一枚（判据 `d1003_void_val` 只答一次「这枚值表达式的类型是不是 `void`」）；①族抄本 `d1003_say_ignored` 落**那枚 void 值自己**的起点（`STRIP_TYPE_NOPS` + `EXPR_LOC_OR_LOC` 的形制），②族抄本 `d1003_say_use` 落**要值的那一枚运算**（赋值符／一元符／cast／后缀符）；让位座 `d1003_mute`/`d1003_respan` 兑现宿主 `error_mark_node` 那一格 ⇒ 同一形只一句；🔴 `D1010` 起 ①族读者 `d1003_ask_ignored` 多一处调用位 = **成员运算符 `->` 吃一枚 void 值**（`g()->m` ⇒ 实测 1:35 落 void 值自己的起点，同一判据不立第二户） |
| **E1199** | `old-style parameter declarations in prototyped function definition` | 🔴 `D1006` 的一句 | 座位在 `Parser::d1006_emit` 一枚（一枚码一处分配）；判据 = 「K&R 类型表跟在**已写过类型**的参数表之后」，落点 = declarator 的**函数名**（实测 `int f(int x) int x; {…}` ⇒ 1:5）；四档同硬错、`rc=1` 不落产物 ⇒ 无软硬那一岔 |
| **E1200** | `‘X’ declared as function returning a function` | 🔴 `D1020`（🟢）的一句：**类型建完之后返回值位仍是函数** | 座位在 `Parser::d1020_emit` 一枚（一枚码一处分配；判据 `d1020_return_is_function` 只答一次），三处读者各交名字与落点：`parse_decl` 声明位、`parse_var_or_func` 名子后紧跟第二枚参数表、`parse_func_ptr_inner_inner` 组内名子后紧跟第二枚参数表；落点 = declarator 的**函数名** token（实测 `R2` 1:8、`R3`/`R4`/`R6` 1:5、`R5` 1:25）；问完由 `d1020_eat_paren_group` 吞掉多出来的那枚参数表 ⇒ 不拖自家 cascade；四档同硬错、`rc=1` 不落产物 ⇒ 无软硬那一岔 |
| **E1201** | `switch quantity not an integer` | 🔴 `D1011`（🟢）的一句：**`switch` 的量必须是整数** | 座位在 `Parser::d1011_emit` 一枚（一枚码一处分配）；判据 `d1011_switch_quantity_is_integer` 一枚，整数名册**复用** `Type::is_int()`（不立第二枚）、`Type::Enum` 按兼容 `int` 作答且 C23 底层类型穿一层；读者一枚 = `parse_stmt` 的 `TokKind::KwSwitch` 臂（量解析完之后现读）；落点 = **量自己**的起始 token（实测 `S1` 1:22、`S10` 1:31、`S14` 1:36、`S17` 1:32、`S2` 1:22、`S24` 1:22、`S26` 1:39、`S28` 1:29、`S6` 1:42、`S7` 1:22、`S9` 1:32、`W23` 1:36）；四档同硬错、`rc=1` 不落产物 ⇒ 无软硬那一岔 |
| **E1202** | `too many/too few arguments to function ‘X’; expected [at least] N, have M` | 🔴 `D1012`（🟢）的主句：**实参枚数配不上原型**（一枚码、两族句子只在发射座里分岔） | 座位在 `Parser::d1012_ask_arity` 一枚；判据 `d1012_arity_clash` 一枚；账本 `d1012_decls: HashMap<String, (Span, u8, bool)>` 一座三态（0 有原型／1 空括号 `()`／2 K&R 老式）、写手三处（声明臂、定义臂、对象臂各一）、读者一处（调用位）。伴句 «declared here» 复用 `N0003` 那枚共享抄本（`Parser::dcc_note_declared_here`，全树文字仍一枚），且只给函数设计符那一臂 |
| **E1205** | `incompatible type for argument N of ‘X’` / `passing argument N of ‘X’ makes integer from pointer without a cast [-Wint-conversion]` / `… makes pointer from integer without a cast [-Wint-conversion]` / `… from incompatible pointer type [-Wincompatible-pointer-types]` | 🔴 `D1024`（🟢）的主句：**逐枚实参的类型配不上原型里那一枚形参**（真源 `gcc/c/c-typeck.cc` 的 `convert_for_argument`/`ic_argpass`）。四族只在发射座里分岔；后三族是 `permerror_opt` ⇒ `gnu89`/`c89` 档降回 `W1002`，第一族四档同硬错 | 座位在 `Parser::d1024_ask_arg_types` 一枚；判据座五枚（`d1024_decay` 退化／`d1024_is_arith` 与 `d1024_is_scalar` 两本名册／`d1024_indirection_note` 那一问／`d1024_spell` 类型拼写）；读者一枚，排在 🟢 `D1012` 枚数那一问**之前**（实测 `C1`：宿主先交逐枚类型句）；「这枚声明规不规定参数」与 🟢 `D1012` **共用**助手 `d1012_proto_prescribes`（不立第二座）；落点 = 实参自己那枚表达式的起点；🔴 `D1034`（🟢）改的是**放行**那一格 —— 透明联合形参的实参判据改读名册（`d1034_transparent_unions`，键 = 字段表那枚 `Arc` 的地址），句子仍从本座出 ⇒ **码不加枚** |
| **W1002** | 同 `E1205` 的后三族 | `gnu89`/`c89` 档的指针↔整数那一族（`permerror_opt` 的老 C 默认）⇒ 同一座按 `opts.c89_mode` 岔开；«incompatible type for argument» 那一族**不降**（实测 `A1`/`A2`/`A17`/`A18`/`B5`/`B6`/`B17` 四档同 `rc=1`） | 与 `E1205` 同一座，一处岔开 | 🟢 `D1024` 腿逐档钉（实测 29 形两档异色，机读 `.work_tmp/st_d1024/q_post_gnu89.jsonl` 对 `q_post_c11.jsonl`）|
| **E1207** | `returning ‘X’ from a function with return type ‘Y’ makes integer from pointer without a cast [-Wint-conversion]` / `… makes pointer from integer without a cast [-Wint-conversion]` / `… from incompatible return type ‘Y’ [-Wincompatible-pointer-types]` / `incompatible types when returning type ‘X’ but ‘Y’ was expected` | 🟢 `D1005` 的四族（`ic_return`，真源 `gcc/c/c-typeck.cc` 的 `convert_for_assignment`） | 座位在 `Parser::d1005_ask_return` 一枚（一枚判据、一处分配）；前两族在 `gnu89`/`-fpermissive` 降 `W1207`，第三族四档全硬错；六格让位按宿主实测（`src/books/c_parser.rs` 的让位本钉住） |
| **W1207** | 同 `E1207` 的前三族 | `gnu89`/`c89` 档或 `-fpermissive` ⇒ 降回 warning（与 🟢 `D864` 的档位旗同一枚） | 与 `E1207` 同一座，只在同一处按 `opts.permissive || opts.c89_mode` 岔开 |
| **E1208** | `expected ‘(’ before ‘X’` / `expected ‘(’ before ‘;’ token` / `expected ‘(’ before numeric constant` / `expected ‘(’ at end of input` | 🔴 `D809`（🟢）的主句：`_Alignas`（C23 还可写 `alignas`）后面缺 `(` ⇒ 从前静默吞掉、`rc=0` 落产物 | 座位在 `Parser::d809_emit_expected_lparen` 一枚；读者一枚 = `d783_take_alignas` 缺括号那一格；三族措辞**复用** 🟢 `D698`/`D877` 的 `gcc_token_descriptor` + `gcc_expected_msg`（descriptor 读者数按实数 2 → 3）⇒ `before {}`/`numeric constant` 各仍只一份抄本；落点 = 缺括号那一枚 token（实测 `A1` 1:10）；`;`/数字由本座吃掉做 recovery（`A4` 四档 SAME）；词法/档位门复用 🟢 `D783` 的 `d783_alignas_ahead`；四档同硬错、`rc=1` 不落产物 ⇒ 无软硬那一岔 | 🟢 `D809` 册 4 本 + 腿 13 形 × 四档逐格钉（`.work_tmp/st_d809/a_post_*.jsonl`）|
| **W1003** | `dereferencing ‘void *’ pointer` | 🔴 `D1018` 的主句（真源 `gcc/c/c-typeck.cc` 的 `c_warn_void_pointee` 一路）：穿了一层 `void *` 就交 —— 一元 `*`、下标 `[]`、成员 `->` 三种运算符同一问同一句 ⇒ **四档逐枚同色**（实测 36 形：`gnu89` 与 `c99`+ 一字不差 ⇒ 这一问**不是** `permerror_opt`） | 座位在 `Parser::d1018_warn_void_pointee` 一枚（一句一抄本）；三处调用（`TokKind::Star`／后缀 `TokKind::LBracket`／`TokKind::Arrow`）；落点 = 运算符自己那枚 token（实测 `N6` 1:19、`N1` 1:28、`N35`/`M9` 1:37）；`sizeof`／`_Alignof` 的操作数**不吃值** ⇒ 让位旗 `d1018_complain`（实测 `N5`/`N32`/`N33` 宿主一字不交） | 🟢 `D1018` 的册按 `c23` 两档钉句子与行列，腿 144 枚格逐格钉 `rc`/产物/句数 |
| **N0005** | `expected ‘X’ but argument is of type ‘Y’` | `E1205`/`W1002` 主句之后配的伴句。落点按实测分两臂：**函数设计符调用**落形参声明（有名子落名子 = `C2` 1:12、无名子落类型 = `A1` 1:28、`B5` 1:47），**指针调用**落回实参自己（`A24` 1:43、`C6` 1:46） | 发射座内一处分配 ⇒ 一枚码一座；落点账 `d1024_params: HashMap<String, Vec<Span>>` 两座写手（声明臂 + 定义臂） | 🟢 `D1024` 册的正面本逐枚钉行列；typedef 那一半留 ⚪ `D1030`；🔴 `D1034` 名册放行之后，放行形本句一字不出（实测 `T1`/`T4`/`T5`/`T14`/`T17` 宿主零句、`rc=0` 落产物）|
| **N0006** | `possible fix: dereference with ‘*’` / `possible fix: take the address with ‘&’` | 只随指针↔整数那三族出口（真源 `c-family/c-common.cc:9902` 的 `maybe_emit_indirection_note`）：‛*’ 臂 = 实参是指针且所指与形参同型（实测 `A5`/`E5` 交、`A23`/`B1`/`B2` 不交）；‛&’ 臂 = 形参是指针且所指与实参同型、实参须 `lvalue`（实测 `A6`/`B3`/`B19` 交、`E4` 不交） | 与 `E1205` 同一座，一枚助手两臂 | 🟢 `D1024` 的 ⚪ `D1033` 记下 ‛&’ 臂只按整枚字面量划（没判 `lvalue_p`）|
| **W1196** | 同上两句 | `gnu89`/`c89` 档的**带值**那一臂，或任一档带 `-fpermissive` ⇒ 降回 warning（**无值**那一臂在 `gnu89` 档宿主零句 ⇒ 本站也一句不发） | 与 `E1196` 同一座，只在同一处按 `opts.permissive \| opts.c89_mode` 岔开 | 同上（档位本单独钉硬档／`gnu89`／`-fpermissive` 三张读数）|
| **N0003** | `declared here` | `E1196`/`W1196` 主句**真发出去**时补一句，落本枚函数 declarator 的**名字** token（实测 `R1` 1:6、`R5` 1:19（`typedef void V; V f(void)` ⇒ 穿别名）、`R17` 1:20（`static inline`）、`R23` 1:20（嵌套函数）、`R30` 1:26） | 发射座 `d863_check_return` 内一处分配 ⇒ 一枚码一座 | 🟢 `D863` 站正面本把伴句落点单独钉成一格 |
| **N0004** | `declaration of ‘x’ as multidimensional array must have bounds for all dimensions except the first` / `declaration of multidimensional array must have bounds for all dimensions except the first` | 🟢 `D869` 主句 «array type has incomplete element type ‘int[]’»（`E0037`）的伴句 | 座位在 `Parser::d869_flush_ask` 一枚（判据在 `d869_note_unsized_element`）；两臂按 declarator 有无名字分岔（实测 `typeof(int[2][]) x;` ⇒ 伴句**没有**名子），落点与主句同位 = declarator 的名字位；只在主句真发出去时发（宿主 `auto_diagnostic_group` 同一格） |
| **E1158** | `invalid application of ‘sizeof’/‘__alignof__’ to incomplete type ‘X’` | 尺寸位吃不完整类型 | 一座判据（tag 没定义／数组写下的是空括号 `[]`，**不是** GNU 的 `[0]`／写成 typedef 名时点那一名），三位读者：`sizeof` 的类型臂、`sizeof` 的表达式臂、`_Alignof` 的**类型**臂（实测 `_Alignof (q)` 与 `__alignof__ q` gcc 都收 ⇒ 对齐那一臂不吃完整性）；抄本一份、`op` 只递一个词 | `tests/fixtures/` 无，判据走 lib `d861_sizeof_and_alignof_ask_incomplete_types_like_the_host_gcc` + `d861_one_seat_one_code_and_the_written_flag_recorded_everywhere` + integration `d861_sizeof_incomplete_types_match_the_host_gcc_two_modes`（66 形 × 两档） |
| **E1159** | `expected expression before ‘X’` | 类型名／`asm` 写在表达式位 | 值位（含 `sizeof T`、`&T`、`T[0]`、以及紧跟 `(` 的调用位）上写下的是**一枚 typedef 名** ⇒ 本站的名字查找那一句（`E1156`）不许替它答，因为那一枚问「没声明过的名字」；两枚豁免按实测划：块作用域同名对象/形参的遮蔽、以及 `_Generic` 的**控制表达式位**（gcc 在那里按「类型或表达式」解析，一枚 typedef 名合法）；🔴 `D1017` 的第二枚读者：`X` 也可以是 `asm`／`__asm__`／`__asm` —— C 那一侧 `asm` **从来不是表达式**（GNU 的内联汇编在**语句位**：实测 `G9`–`G11`/`G22`/`G23`/`G27` 宿主零句、`rc=0` 落产物 ⇒ 反面锚），写在表达式位就吃这一句、落 `asm` 自己那枚 token、`rc=1` 不落产物 ⇒ **抄本与 🟢 `D862` 同一枚座** `d1017_say_expected_expr`（一句一抄本、不立第二户）。两枚旗各守一格：`d1017_asm_stmt`（语句开头的 `asm` 让位，旗只吃一枚 token ⇒ `G21` 语句 asm 之后那一枚、`G28` asm 操作数里那一枚都照问）、`d1017_mute`（表达式位那一路把构造吃干净但不答 `validate_asm_semantics` 那一问 ⇒ 宿主实测就一句；实测被摘掉时 `G28` 多一句 «impossible constraint: … does not match expression type ‘void’»）。严格档（`c11`/`c99`）里裸 `asm` 不是关键字 ⇒ 宿主按标识符读，那一格归 ⚪ `D1041` | `tests/fixtures/` 无，判据走 lib `d862_typedef_name_in_a_value_position_asks_the_expression_question` + `d862_one_seat_one_code_and_the_generic_boundary_flag` + integration `d862_typedef_name_in_value_position_matches_the_host_gcc_two_modes`（28 形 × 两档） + lib `d1017_asm_in_expression_position_matches_gcc_reading`（18 形）／`d1017_asm_statement_at_head_of_statement_is_never_asked`（6 形）／`d1017_residual_landings_are_pinned_as_measured`（4 形）／`d1017_one_seat_two_callers_and_statement_flag_pair` + integration `d1017_asm_in_expression_position_matches_gcc_side_by_side`（28 形 × 四档） |
| **E1140** | `request for member ‘X’ in something not a structure or union` | 🟢 `D745` 的那一句（**一枚抄本、一枚码**）：`.`／`->` 吃的那一格**明确不是记录** （标量／数组／函数／复数／枚举／`_Bool`／指针用点） | 座位 `Parser::d745_member_on_non_record` 一枚，两位读者（`TokKind::Dot`／`TokKind::Arrow` 各一次），落点 = 运算符自己那枚 token；🔴 `D1010` 把**基数是一枚 `void` 值**那一格从「不问」挪进「问」（`void_via_ptr || d1010_void_value || Self::d745_definitely_not_record(&agg)`，实测 `M1` 1:59／`M23` 1:46 与宿主同句同位）；`->` 那一臂**不答本句** —— 宿主先要值 ⇒ 改走 `E1198` |
| **E1160** | `‘struct S’/‘union U’/‘struct <anonymous>’ has no member named ‘X’` | 完整聚合体里没有那一枚成员 | **两位读者、一处发射位**：表达式位（`.`/`->`，成员名之前那枚运算符）与初值**指定位**（`{ .b = 1 }`，点在名子上）各答一次，句子与码都由 `d865_emit_missing_member` 这一处发（🔴 `D879`）。表达式位那一问：**记录完整**（含从 `struct_defs` 回填的那一形）而 `find_field` 查不到 ⇒ 硬错、`rc=1`、不落产物。修前这一问只由 `src/ir/mod.rs` 的降级警告（`W1009`）答 ⇒ 假收非法程序 + 读不存在的字段按偏移 0 算。落点是**运算符 token**（`.` 退一格、`->` 退两格，实测 `A1` 1:49 / `A3` 1:50 / `A17` 1:58），不是成员名。不答的两侧：类型明确不是记录 ⇒ `E1140`/`E1142`（🟢 `D745`/🟢 `D753`）；成员在名册上 ⇒ 一句不交（过拒那一面 30 形量过） | `tests/fixtures/errors/e1009.c`（旧「降级成警告」那一格按实测撤掉）+ lib `d865_missing_member_of_a_complete_record_is_a_hard_error_at_the_operator` / `d865_record_side_and_neighbors_do_not_ask_this_question` / `d865_one_seat_one_code_and_one_copy_of_the_sentence` + integration `d865_missing_member_of_a_complete_record_matches_the_host_gcc_two_modes`（70 形 × 两档：35 问 / 6 邻居 / 29 反面） |
| （同一枚 `E1160` 的第二位读者）| 初值指定位那一问：座位在**声明完成之后**（`parse_decl` 一枚外壳读者 + 复合字面量两臂各一枚），按目标类型把 designator 链走下去 ⇒ 记录有名册而名子不在其上 ⇒ 硬错、点在**名子**上（实测 `E1` 1:38、`E4` 1:66、`E31` 1:48）。匿名成员逐层摊平（`E24`/`E32` 收）、`[n] = { … }` 照走、链只问最后一枚、同一枚名子去重。不答的两侧：名册查不了（只有 tag）⇒ 🔴 `D872` | lib `d879_missing_member_at_a_designated_initializer_is_a_hard_error_at_the_name`（14 形）/ `d879_legit_designators_and_neighbor_questions_do_not_ask_this_question`（14 形本座零句）/ `d879_one_seat_one_emitter_and_the_roster_is_read_from_the_declaration_itself` + integration `d879_missing_member_at_a_designator_matches_the_host_gcc_two_modes`（18 形 × 两档） |
| **E1162** | `array index in non-array initializer` | 下标指定位（`[n]`/`[a ... b]`）打在**不是数组**的那一格上（记录、union、标量、指针都是） | 与 🟢 `D879`/🔴 `D884` 同一座位（初值指定位那一条走查）、**另一枚判据、另一枚码、另一句抄本**。落点是**出错那一步的下标表达式自己**那一枚 token（实测 `F1` `[0]`⇒1:38 是 `0` 而非那枚 `[` 的 1:37、`F24` `[0 ... 1]`⇒1:38 是左端点、`F25` `.a[0]`⇒1:40 不是整枚指定位起手的 `.`）；一枚初值项只一句、逐枚各一句（`F22` 1:38 + 1:47）；链第一步错即停（`F8` `[0].a` 只交这一句）。走错之后值那一侧的花括号照旧走，改用 `d879_fall` 那一格（实测 `F29`/`F34`）。伴句 `(near initialization for …)`（⚪ `D856`）与 `excess elements`（⚪ `D776`）不在本座 | lib `d883_array_index_designator_on_a_non_array_slot_asks_at_the_index_expression`（16 形整串钉）/ `d883_d884_the_fall_walks_the_value_side_and_legit_designators_stay_silent`（正七形 + 反十形按码零句 + `F44` 按码两句）/ `d883_d884_one_emitter_two_codes_and_the_fall_has_one_reader_per_arm` + integration `d883_d884_designator_mismatch_sentences_match_the_host_gcc_two_modes`（50 形 × 两档） |
| **E1163** | `field name not in record or union initializer` | 名子指定位（`.x`）一路点下去吃的那一格**不是记录** | 同一座位第三问：与 🟢 `D745`（表达式位 `request for member ‘b’ in something not a structure or union`）**同判据不同位**，与 🟢 `D879`（名册里没有那一枚）也不同句。落点是**整枚指定位的起手 token**（`F9` `.a.b`⇒1:37 第一个 `.`、`F11` `.s.a.b`⇒1:63、`F19` `[0].x`⇒1:19 是那枚 `[`、里侧花括号那一枚落在里侧自己的 `.`：`F10`⇒1:44）⇒ 起手 = 链上第一枚成分的首 token 往前退**一**格（退两格就全体偏左，实测过）。走错之后同样按 `d879_fall` 往值那一侧走（`F32`/`F38`/`F42`）；名册是空的（只有 tag）⇒ 不走（`F39` 的里侧 `[0]` 不问，那一族是 ⚪ `D889` 的 `extra brace group`） | 与 `E1162` 同一本 `d884_field_designator_on_a_non_record_slot_asks_at_the_designator_start`（九形整串钉）+ 同上一条的正反面两本 + integration 同一百次比对 |
| **E1209** | `break statement not within loop or switch` | `break` 落在循环与 `switch` 之外（C11 6.8.6.3 只有这两处可跳出） | 座位在 `parse_stmt` 的 `KwBreak` 臂一枚；判据只有 `in_loop_depth + in_switch_depth` 两个计数器（`while`/`do`/`for` 的体各自加一减一），落点 = `break` 自己那枚 token；四档同硬错 | 修前该语句完全不判 ⇒ `int main(void){ break; }` 静默落产物 |
| **E1210** | `continue statement not within a loop` | `continue` 落在循环外（`switch` 不算循环） | 与 `E1209` 同一臂形，判据只看 `in_loop_depth`；四档同硬错 | 同上，`continue` 此前同样静默 |
| **W1211** | `assignment to ‘X’ from ‘Y’ makes integer from pointer without a cast [-Wint-conversion]` / `initialization of ‘X’ from ‘Y’ …` | `ic_assign`/`ic_init` 两臂的指针↔整数族（真源 `convert_for_assignment`）；实参（`E1205`）与 `return`（`E1207`）两座之外的**赋值与初始化器**此前一条判据都没有 | 座位 `Parser::d1005_ask_assign` 一枚，两位读者（`Expr::Assign` 那一臂、`parse_var_or_func` 的初始化器）；**恒为 warning**：宿主实测 `-Wint-conversion` 在赋值/初始化上 gnu89/gnu17/gnu2x 三档同判、rc=0，升成 error 的只有实参/`return` 两座（升档会误拒 `static int h = f2;` 这类宿主收下的写法）；静默臂与 `d1005_ask_return` 同判据（算术对算术、`_Bool` 目标、`void *`、空指针常量、退化后兼容、只差限定符） | 修前 `int i; int *p; i = p;` / `p = i;` 静默落产物 |
| **E1212** | `incompatible types when assigning to type ‘X’ from type ‘Y’` / `incompatible types when initializing type ‘X’ using type ‘Y’` | 赋值/初始化器的 `ic_assign`/`ic_init` 里**非**指针↔整数的那一族（聚合↔标量、不同 struct、vector 等） | 与 `W1211` 同一座位另一岔；四档同硬错（与 `E1207` 的第三族同档位线）；指针↔指针的不兼容**不在赋值侧开户**（那一族在 `E1205`/`E1207` 已覆盖调用点，赋值侧误伤面最大） | 修前 `struct S s; int i = s;`、`struct A a; struct B b; a = b;` 静默落产物（gcc 硬错） |
| **E1164** | `array size missing in ‘a’` | 块作用域写下空括号 `[]` 又没有初值的数组 | 判据四条让位（实测 `.work_tmp/st_d866/`，两档同读）：块作用域、这一枚声明符没有初值、不是 `extern`、**只认写下的那枚空括号**（`[]` 与 GNU 的 `int a[0]` 折出来同形 `ArraySize::Const(0)`，只看形状会把 gcc 收的零长数组硬拒）。落点是**声明符自己的标识符**（`A8` 1:18 / `A20` 1:27 / `B4` 1:20 / `B12` 1:44 / `C2` 1:19）；一枚声明符一句（`B8` 两枚各一句）。`static` 那一面换 🟢 `D712` 的 `storage size of ‘a’ isn’t known`（复用 `push_storage_size_diag`，本站不另立抄本）。不答的两侧：文件作用域那一族是试探定义（只伴 ⚪ `D891` 的 warning）、`extern`/形参/有初值都收。多句那一半归 ⚪ `D857`、与 🟢 `D778` 的先后归那一格追加 | lib `d866_block_scope_array_written_without_a_bound_and_without_an_init_is_a_hard_error`（22 形整串钉）/ `d866_bounds_from_a_real_bound_an_init_extern_a_parameter_and_file_scope_stay_clean`（16 形 + 零长数组）/ `d866_one_seat_two_readers_and_the_static_face_reuses_the_existing_copy` + integration `d866_block_scope_array_without_a_bound_matches_the_host_gcc_two_modes`（四十形 × 两档） |
| **E1165** | `expected ‘,’ before ‘+’ token` / `expected ‘,’ before numeric constant` / `expected ‘,’ at end of input` | `_Generic` 的**控制位**读成了一枚类型，后面却不紧跟 `,` | 座位在解析器 `_Generic` 那一臂：控制位按「**类型或表达式**」分流（实测 typedef 名／关键字类型／tag／带 `*`、`[]`、参数表的抽象声明符都算类型那一臂，`_Generic(int, …)`、`_Generic(struct S, …)` 两侧同收）⇒ 走类型臂之后眼前不是 `,` 就硬拒。落点是**类型尾端紧挨着的那一格**（实测隔着几枚空格就往左退几格：`C1` 零枚不退、`C2` 两枚退两格；tab 那一形按制表位展开 ⇒ ⚪ `D894`）。token 的拼法与 EOF 那一句都走 🟢 `D698` 已有的共享座（`gcc_token_descriptor` + `gcc_expected_msg`，本站不另立第二份抄本）。一枚 `_Generic` 只一句：问完把 `(...)` 的尾巴吃掉（实测 gcc 也不补句）。不答的两侧：控制位走**表达式**臂时 typedef 名照旧由 🟢 `D862` 的 `E1159` 答（`_Generic(-T, …)`、`_Generic(sizeof T, …)` 实测同句同列，本站从前那一枚「控制位豁免」的旗已随本座撤掉）；`_Generic(T int, …)` 那一问 gcc 由说明符串答（⚪ `D894`） | lib `d877_a_type_in_the_generic_control_slot_asks_the_missing_comma_at_the_type_tail`（37 形整串钉 + 37 形零句）/ `d877_the_expression_arm_of_the_control_slot_still_asks_the_typedef_at_a_value_position` / `d877_one_seat_one_code_and_the_shared_token_descriptor_has_two_readers` + integration `d877_generic_control_slot_type_or_expression_matches_the_host_gcc_two_modes`（76 形 × 两档：69 形整串同、7 形只对齐 `rc`/产物） |
| **E1166** | `‘T’ redeclared as different kind of symbol` | 一枚名子在**同一作用域**里换了种类重声明（typedef ↔ 对象 ↔ 函数 ↔ 枚举常量） | 座位两处：`register_typedef` 问「这枚名子已经是对象/函数/枚常量」那一侧，`parse_decl` 的**收口**读者（`d895_check_decl`，覆盖对象与函数两族的全部声明符臂——实测 `G7` 的数组对象与 `G9`/`G10` 的原型/定义都不在声明符那一条臂上落笔）问另一侧。种类那张账 `d895_kind` 只有一个变更点、一个读者位；**作用域按三元组算**（在不在函数里 + 哪一枚函数 + **块身份** `ScopeChain::cur_id()`）：只看深度会把 `typedef int T; int f(void){ int T = 1; }` 的遮蔽当冲突（实测遮蔽合法、gcc `rc=0` 落产物，而函数体的第一层声明深度与文件作用域同格）；🔴 `D896` 站按实测把深度换成块身份 —— 两枚**兄弟** `for` 的 init 块同深度，拿深度当身份会把 `struct sd s` 与 `struct sid s` 误报成冲突（过拒真程序）。🟢 `D925` 站再把「作用域不同就不比」那一格并进**唯一**一枚共用判据 `d925_scope_splits`（本座与 `E0007` 那座各读一次入口、不另立第三本账）：**让路的只有「块作用域里的函数声明」**（`int g; int f(void){ void g(void); }` 与反序都照问），且**对面必须是对象或函数**（typedef／枚常量不接：`W1`～`W4`/`AA9` 五形 gcc 全 `rc=0` 落产物，而同一格里照问）；块作用域里的函数**定义**是 GNU 的嵌套函数（一枚新实体）⇒ 两面都不接（`W5`/`W6`/`W8`/`W11`/`X9`/`AA7` 六形）。四本同名册（种类／主账／顶层 qual／存储类）自 🟢 `D936` 起改成**一枚名子逐枚留档**（`d936_pick` 三面取名：同作用域最新 → 文件作用域 → 最新；`d936_push` 两名入账：同一枚实体就地换、新实体追加），先前只按名存一枚 ⇒ 块作用域的一枚声明把文件作用域那一位抹掉 ⇒ 九形假收 + 落产物。同一条路径另修掉本站自家两格：`ScopeChain::snapshot`/`restore` 现在带**块号**（先前按「另一次读法」重发 ⇒ 同一枚块里两枚被折开，`W7`/`W12`/`AA3`/`AA4` 四形假收 + 落产物），嵌套那一支再退回外层 `current_function`。**同种类不问**（那一族是 🔴 `D896` 的 `conflicting types for`），tag／记录成员／label 那些名词空间也不问。落点在**这一枚新声明符的标识符**上（实测 `E1` 1:20、`F3` 1:21、`G11` 1:30）；一枚声明换一次种类各一句（`E18`/`E19` 两轮各两句） | lib `d895_a_name_redeclared_in_a_different_kind_asks_gccs_two_sentences`（29 形两句整串钉）+ `d895_shadowing_same_kind_and_other_namespaces_do_not_ask_this_question`（十一形零句）+ `d895_one_seat_two_codes_and_the_kind_roster_has_four_readers` + integration `d895_cross_kind_redeclaration_matches_the_host_gcc_two_modes`（四十三形 × 两档：四十形含伴句整串同）＋ 🟢 `D925` 站三本：lib `d925_the_declaration_scope_faces_in_the_c23_mode`／`d925_the_declaration_scope_faces_in_the_pre_c23_mode`（82 形 × 两档逐枚钉）+ `d925_one_shared_judgment_two_entry_guards` + integration `d925_the_declaration_scope_faces_match_the_host_gcc_two_modes`（八十九形 × 两档：exact 82／parity 5／red 2） |
| **E1167** | `previous declaration of ‘T’ with type ‘T’ {aka ‘int’}` / `previous definition of ‘f’ with type ‘void(void)’` | 上一枚的伴句：那句硬错要说清「先前那一枚是什么」 | 与 `E1166` 同一座位、成对发射（实测 gcc 每次硬错都跟这一句）。落点在**先前那一枚名子**上（`E1` 1:13、`G2` 1:6）。两格按现量分：①`declaration` ↔ `definition` —— 先前带初值的对象、有函数体的函数、枚常量是 **definition**（`G1`/`G2`/`G10`/`G5`），试探声明与原型是 **declaration**（`E2`/`G7`/`G9`/`G3`）；②类型拼法 —— 先前是 typedef ⇒ `‘T’ {aka ‘int’}`（别名 + 底层，`F6` `{aka ‘long int’}`、`F11` `{aka ‘int[]’}`），先前是对象/函数 ⇒ 直接拼（`int`／`int[2]`／`struct S`／`enum E`／`int(void)`），底座复用 🟢 `D861` 那座 `d861_size_spelling`（本站不留两份拼法表）。座位自 🔴 `D896` 起有**六位**读者（🟢 `D921` 站再加一位：枚常量重名那一句 `d921_push_enumerator` —— 抄本自该站起挪进 `d895_previous_note_at`，七位读者共用那一份、码仍一处分配；`d895_ask_cross_kind` 跨种类一枚、`d911_note_label_def` duplicate label 一枚、`d896_ask_conflicting` 里四枚 —— 同种类冲突 `E0007`、🟢 `D899` 的顶层限定符 `E1172`、🟢 `D900` 的两枚定义 `E1173`、🟢 `D901` 的存储类 `E1176`/`E1177`——各配自己的硬错），抄本仍只一份（`d895_previous_note` ⇒ 形状本把这一位钉成 5 + 1 处调用）。前五位点**名册里那一枚**（🟢 `D936` 起「那一名」按三面取名 ⇒ 块作用域的一枚声明不再把外面那一位顶掉：实测 `R1`/`S7`/`S14`/`S16` 伴句点文件作用域 1:5、`S3` 点同块 1:18、`N1`/`Y12` 点块里那一枚 1:33）；存储类那一枚点**上一枚声明自己**（实测 `S15` `static int v; int v; static int v;` 第二问的伴句落 1:19 而非 1:12 ⇒ 那一臂另配一份 `prev` 的副本、只换座位不换抄本）。不答的两侧：`void f();` 那枚**空括号**在 gnu89 档 gcc 拼 `void()`、C23 档拼 `void(void)` ⇒ ⚪ `D898`（本站的 `Type::Func` 没留下「写的是 `(void)` 还是 `()`」那一枚事实，硬造就错）；`‘X’ redeclared as different kind of symbol` 之后的同种类那一问归 🔴 `D896` | 同一本 `d895_a_name_redeclared_in_a_different_kind_asks_gccs_two_sentences`（伴句逐枚同列同字）+ integration 同一百次比对 |
| **E1168** | `duplicate label ‘a’` | 同一枚函数里两枚同名 label | 座位一处：`d911_note_label_def`（label 臂定义当时登记）。名册**按函数**不按块（实测两枚兄弟块同名 `a:` 也算 duplicate ⇒ `D2`；两枚函数同名互不见 ⇒ `D3`/`D6`），且 `({...})` 语句表达式里的 label 算外层函数那一本（`L1`/`L2`）。落点在**第二枚名子**（实测 1:20），伴句复用 `E1167` 那一份抄本、类型那一格印 `void`（label 自己占名词空间的另一格，实测 `V2` 4:3 + 2:3）| lib `d860_the_label_roster_asks_the_measured_sentences`（`D1`/`D2`/`D4`/`D5` 四形两句整串钉）+ `d860_the_label_roster_asks_nothing_for_legal_labels` + `d860_one_roster_three_seats_and_four_codes` + integration `d860_d911_d912_label_roster_matches_the_host_gcc_two_modes`（二十四形 × 两档） |
| **E1169** | `label ‘lab2’ used but not defined` | `goto X` 或 `&&X` 用到一枚名册里没有的 label | 两枚登记位（`goto` 与 `&&` 记在**同一格**，实测 `U4` 的 `return (int)&&lab2;` gcc 硬错、`U5` 定义在后就收）+ 一枚结算位 `d911_finish_label_frame`（函数体读末）。**逐枚各一句**、顺序是**使用顺序的倒序**（实测 `U2` 先 `lab2` 后 `lab3`；从前本站把两枚并成一句、还发在发射期落 `0:0` ⇒ 🔴 `D860` 的那枚自家句自本码起不再出现在 parse 侧）。落点是**那一枚用到它的位置**（多行形 `V1` 2:3）；同一行的用到 gcc 折回函数起点 ⇒ ⚪ `D915`；与体内其它诊断的先后 ⇒ ⚪ `D916` | 同两本 lib + integration 同一条腿（`U1`/`U2`/`U4`/`U6` 四形） |
| **E1170** | `‘default’ label not within a switch statement` | 语句位的 `default:` 而此刻不在 switch 里 | 座位一处：`parse_stmt` 的 `TokKind::KwDefault` 臂（从前这一臂把出格的 `default:` 当空语句咽掉 ⇒ 一句不交、`rc=0` 落产物）。判据按实测只一枚 `in_switch_depth == 0`；switch **体内**的 `case`/`default` 走 `parse_cases`，不到这一臂（腿 N5 因此无牙，见 `## D860/D911/D918 站`）。落点在关键字自己（`S1` 1:16、`S5` 1:22、`S7` 1:28、`V3` 3:5）。残差一形：`switch (式) label: case … default:` 本站答成 `E1171` 且落点退到 `case` ⇒ 🔴 `D912` | lib 正面本（`S1`/`S5`/`S7`）+ integration 同一条腿 |
| **E1171** | `case label not within a switch statement` | 语句位的 `case …:` 而此刻不在 switch 里（与 `E1170` **两句两码**，实测 `S1` 与 `S2` 各一句） | 座位一处：`parse_stmt` 的 `TokKind::KwCase` 臂，判据同上（`in_switch_depth == 0`）。落点在 `case` 自己（`S2` 1:16、`V4` 4:3）。范围收窄自 🔴 `D912`：那一行原先把四形与 `A11` 一形记在一起，四形自本码收（🟢 `D918`），`A11` 那一形留作红 | lib 正面本（`S2`）+ integration 同一条腿 |
| **E1172** | `conflicting type qualifiers for ‘v’` | 种类没换、类型也**相容**，只差**顶层限定符**（`const int v; int v;`） | 座位一处：`d896_ask_conflicting` 里「类型合上」之后的那一臂 —— 与 `E0007` 分岔：gcc 在这一格交的是**另一句**，**没有** `; have ‘…’` 那一截（实测 `Q1`-`Q3`/`Q8`/`Q15`/`Q19`/`Q20`/`Q22` 八形两档同读）。落点在**新声明符的标识符**（`Q1` 1:18、`Q19` 1:22、`Q22` 1:49），伴句复用 `E1167` 那份抄本（该抄本自 🟢 `D900` 起有五位读者）。那张账是**另立的名册** `d899_main_quals`（🟢 `D936` 起同样按名逐枚留档 ⇒ 实测 `S5` `const int v = 1; int f(void){ const int v = 2; } int v = 3;` 的伴句点文件作用域 1:11 而不是块里那一枚），与 `d896_main` 同一个改动点写、一枚声明符一次；qual 从 `var_quals` 读（标量取 spec\|decl、指针只取 decl ⇒ 🟢 `D896` 站立的读法）。伴句两面按实测分：先前是**标量**折掉顶层 qual（`Q1` 印 `int`）、先前是**带 tag 的记录**留着（`Q22` 印 `const struct S`）⇒ `d899_note_keeps_qual`/`d899_qual_pre` 各一枚；先前那枚带初值 ⇒ 伴句那一格是 `definition`（`Q19`）。不答的三面：同 qual 重声明（`Q5`/`Q6`/`Q18` 两侧都收）。残两形：`_Atomic` 写在前一枚（`Q4`）与顶层 qual 写在**带内联定义的说明符**上（`Q7`）⇒ 本站 `var_quals` 那两支无账、两句都不交；函数位那一格 gcc 从不用本句答（返回的顶层 qual 按 C99/C11 分档 ⇒ 🔴 `D919`）⇒ 门 `matches!(kind, D895Kind::Object)` 钉在此 | lib `d899_top_level_qualifier_conflict_asks_the_two_sentences`（8 形两句整串钉）/ `d899_same_qualifiers_and_the_function_slots_ask_nothing`（5 形零句）/ `d899_one_code_one_copy_and_one_change_point` + integration `d899_top_level_qualifier_conflict_matches_the_host_gcc_two_modes`（22 形 × 两档） **🟢 `D904` 站照出的一面（未修 ⇒ ⚪ `D962`）**：类型与顶层 qual **同时**不相容时（`char v; const signed char v;`）gcc 仍交本句，而本站那一格被 `if !conflicting` 挡着 ⇒ 换成 `E0007`。 ｜🟢 `D984` 站补来路（码与抄本不换）：顶层 qual 现在按**三种来路相加** —— 显式说明符、别名自己那一层（`d984_alias_top_quals` 一处写、说明符 typedef 臂一处读）、别名指数组时 strip 数组后取元素；指针那一层的 qual 属于内层，不进这一问（内层那一问已由 🟢 `D903` 站收下）⇒ `typedef const int T; T v; int v;` 与 `typedef const int T; T v; const int v;` 两个方向都齐 ｜🟢 `D903` 站补**岔句边界**（码不换）：类型本身不相容时**不许**走本码 —— `const int *const p; int *p;`（一侧顶层 `* const`）宿主走本码（`conflicting type qualifiers`）而本站修后走 `E0007`«conflicting types for ‘p’; have ‘int *’; previous declaration of ‘p’ with type ‘const int *’»（修前走本码、伴句仍丢顶层 `const`）⇒ 两读都是差文，未升未降；本码的读者仍只在「类型合上、只差顶层 qual」那一臂，顶层拼法归 🔴 `D899` |
| **E1173** | `redefinition of ‘v’` | 同名**两枚都是定义**（对象有初值、函数有体） | 座位一处：`d896_ask_conflicting` 里那一臂，**三问按实测排先后** —— 顶层 qual 那一问（`E1172`）→ 本问 → 类型那一问（`E0007`）（实测 `const int v = 1; int v = 2;` 答 `E1172`、`const int v = 1; const int v = 2;` 答本句、`char s[] = "ab"; char s[] = "abcd";` 类型也不相容时本句仍抢先）。落点在**新声明符的标识符**（`R1` 1:16、`R2` 1:22、`R8` 1:30、`R13` 1:50），伴句仍复用 `E1167` 那一份抄本（该抄本现有五位读者）、那一格说 **definition**。「这一枚是不是定义」不另造账：读 🟢 `D895` 站立的 `v.init.is_some()`／`f.body.is_some()` 那一格（🟢 `D925` 站把同一枚旗再交给共用判据读一次 ⇒ 该旗现有三名读者；形状本随实数改成钉**本句入口一处** `if prev.3 && new_is_def && matches!(`，不数旗 —— 见 `## D925 站` 操作账 3）。**排序那三条例据全按对象侧「书写类型合上」的形量**；两面反面读数都现量在案：函数侧 `X5`/`W7`、对象侧 `S1`/`S2`/`R9`（`int v = 1; long v = 2;` ⇒ gcc 交 `conflicting types`）⇒ 两面同一户头 ⚪ `D932`，本行不改序。不答的四面（实测两侧都收）：定义 ↔ 试探声明/原型（`int v = 1; int v;`、`int v; int v = 1;`、`int f(void); int f(void) {}`、`int f(void) {} int f(void);`）；第三枚定义仍点**第一枚**（合上才挪、冲突不挪）；C++ 侧另有一座 `redefinition of 'X'`（ASCII 引号，`src/cpp/sema.rs`）⇒ 两句两份抄本、两枚码 | lib `d900_two_definitions_ask_gccs_redefinition_and_the_note`（10 形两句整串 + 落点逐枚钉）/ `d900_a_definition_beside_a_declaration_asks_nothing`（9 形零句）/ `d900_one_code_one_copy_and_the_arm_sits_in_the_same_seat` + integration `d900_two_definitions_of_the_same_name_match_the_host_gcc_two_modes`（15 形 × 两档） |
| **E1174** | `redefinition of ‘struct S’` | 同一作用域里同一枚 tag **定义**第二遍 | 座位一处：`d902_note_tag_def`（挂在记录定义写 `struct_defs` 那一格）。两句按实测落点：硬错在**第二枚 tag 的名子**（`G1` 1:29、`G4` 1:31、`G5` 1:47）、伴句 `E1175` 在**第一枚**（`G1` 1:8）。**名册每次问也每次挪**（实测 `G18` 三枚定义连问两句、第二轮的伴句点第二枚 1:29）⇒ 与 🟢 `D896` 主账的「合上才挪、冲突不挪」相反，两张账各自成账。键三格：作用域（🟢 `D896` 的块身份，实测 `G10` 两枚函数体同名 tag 互不见 ⇒ 腿 L2 摘掉这一格就过拒）、种类（`struct`/`union` 分家，同名跨种类是 ⚪ `D907` 的另一问）、tag 名。**档位**实测落在 C17 ↔ C23：C17 及以前成员一字不差也照问本句，C23 只问成员不同那一面且换一句 `redefinition of struct or union ‘struct S’`（`G6`/`G14`）⇒ 两句一份抄本、按 `is_c23` 分岔（腿 L3 摘掉分岔 ⇒ `gnu23` 十一形过拒）。不答的三面：C23 的冗余重定义（九形，反面本钉）、匿名 tag（无名子不问）、`struct S {…}; struct S *p;`（引用不是定义）。enum 那一族另是一问（`redeclaration of ‘enum E’` + enumerator 那对）⇒ 🔴 `D921`；重定义之后同名对象的类型同一性 ⇒ 🔴 `D922` | lib `d902_tag_defined_twice_in_one_scope_asks_the_measured_sentences`（13 形两句整串 + 落点逐枚钉、含 `G18` 那四句）/ `d902_redundant_tag_and_other_scopes_ask_nothing`（13 形零句）/ `d902_two_codes_one_seat_and_the_note_moves` + integration `d902_tag_defined_twice_in_one_scope_matches_the_host_gcc_two_modes`（18 形 × 两档） |
| **E1175** | `originally defined here` | tag 第一次定义在何处（🟢 `D902` 的 struct/union 伴句 + 🟢 `D921` 的 enum 伴句） | 抄本与码**只住一处**：`d902_note_originally_here`（🔴 `D921` 站把两座的伴句并进来 ⇒ 形状本仍钉 1 处，`E1175` 也仍是一枚码一处分配）。落点在**第一枚 tag 的名子**（`G1` 1:8、`G8` 1:18、`G14` 1:19；enum 那一面 `P1` 1:6）。实测伴句**跟着名册挪**（第三枚的伴句点第二枚：struct 面 `G18`、enum 面 `P8`/`X1`，腿各一枚） | lib 正面本（`G18` 四句逐枚同列同字；`d921_the_enum_faces_in_the_pre_c23_mode` 的 `P8`/`X1`/`Y17`）+ integration 两条腿 |
| **E1176** | `non-static declaration of ‘v’ follows static declaration` | 同一作用域里**先前那一枚写的是 `static`**、新写的一枚不吃 `static` 也不是 `extern` | 座位一处：`d896_ask_conflicting` 的**最末一臂** —— 四问按实测排先后：顶层 qual（`E1172`）→ 两枚都是定义（`E1173`）→ 类型不相容（`E0007`）→ 本问（`static int v; char v;` 交 `E0007`、`static const int v; int v;` 交 `E1172`、`static void f(void){} void f(void){}` 交 `E1173`，三形两档同读）。判据只看一枚事实：本枚**声明自己的** `is_static`（读 `VarDecl`/`FuncDecl` 那一格，不读解析器当下的 `decl_storage`）↔ 名册 `d901_main_static` 那一位（🟢 `D936` 起该册也按名逐枚留档、同一枚实体才就地换 ⇒ 实测 `R4` `static int v = 1; int f(void){ static int v = 2; } int v = 3;` 的伴句点 1:12 那枚文件作用域定义），两侧不同才问。🔴 `D924`：名册里那一格**不许被一枚没写 `static` 的声明抹掉**——对象侧只有一枚光写 `extern` 的沿用先前那一位（`X1` `static int v; extern int v; int v;` 由此在 1:33 照问、伴句点那枚 `extern` 1:26；`X9` 三枚连写由此**不问**，旧写法在这里过拒真程序），一枚不带 `extern` 的 `int v;` 才把格子换成 `false`（`S15` 的第二问按实测要问）。三面按实测不答：①**作用域要同**（`S11` `void f(void){ static int v; } int v;` 与 `S12` 反序两句都不问 ⇒ 摘掉这一格就过拒真程序，腿 T3 有牙；🟢 `D925` 站按实测只把**函数**那一面递出块，对象侧这一格原样不动 —— `Z8`/`Z19`/`Z20` 三形两面同钉）；②**新写的一边只是 `extern` 就不问**（`S3` `static int v; extern int v;` 两侧都收 ⇒ 腿 T2 摘掉这一格 `S3` 立刻过拒）；③**只答对象侧**（函数的两枚定义归 `E1173`，`S7`/`S8`/`S16` 实测）；实测 `void f(void); static void f(void);` gcc 交本族那一句（1:27 + 伴句）而 `static void f(void); void f(void);` 不收 ⇒ 函数原型那一面**单向**，本站整臂不看 `Func`，新登记见 `## D901 站`。落点在**本枚声明符的标识符**（`S1` 1:19、`S9` 1:19、`S15` 第一问 1:19）；伴句复用 `E1167` 那份抄本、座位按**最近那一枚声明**（`S15` 两问两句的伴句分别落 1:12 与 1:19 ⇒ 名册在每一枚声明处都挪，与 🟢 `D899`/`D900` 那两臂「合上才挪」不同判据，腿 T3 钉这一格） | lib `d901_storage_class_conflict_asks_gccs_two_sentences`（`S1`/`S2`/`S9`/`S10`/`S15` 八句逐枚同列同字）/ `d901_same_storage_extern_and_shadowing_ask_nothing`（`S3`/`S5`/`S6`/`S11`/`S12`/`S13` 六形零错误）/ `d901_two_codes_one_change_point_and_the_roster_always_moves` + integration `d901_storage_class_conflict_matches_the_host_gcc_two_modes`（十六形 × 两档） |
| **E1177** | `static declaration of ‘v’ follows non-static declaration` | 反序：先前那一枚**不是 `static`**、新写的这一枚是 | 与 `E1176` 同一臂、同一落点规则，只差方向 ⇒ 两句两码、一枚码一处分配（实测 `S1` 与 `S2` 各一句、`S15` 里两句同现且各带自己的伴句）。`extern` 那一格在这一侧不挡（`S4` `extern int v; static int v;` ⇒ 本句 1:26）⇒ 名册里 `is_extern` 只作账、不作本侧判据。伴句同上（`S2` 1:5、`S4` 1:12、`S10` 1:5）。**函数那一面按实测是单向的**（🟢 `D923`）：只有新写的一边是 `static` 才问（`Y1` 1:27、`Y4` 1:27、`Y8` 1:26、`Z7` 1:41、`Z8` 1:34），反方向五面（`Y2`/`Y3`/`Z6`/`Z9`/`Z10`）gcc 全收 ⇒ 本臂对 `Func` 只走「新 static 而名册不 static」那一格，且**不看作用域**（🟢 `D925` 收：块作用域那枚原型递给文件作用域的 `static` 定义 ⇒ `Y10` 两句照问、伴句点在块里那一枚；那条腿的哨兵按设计红过一次，已搬进 `exact`）；名册里 `static` 那一格对函数**一枚非 static 都不抹**（`Z6` 三枚连写也不问），对象侧只有一枚光写 `extern` 的抹不掉（🔴 `D924`）。两句都改读**声明自己的** `is_static`/`is_extern`（`VarDecl`/`FuncDecl` 那两枚事实）—— 函数**定义**的注册排在体读完之后，读解析器当下的 `decl_storage` 会把体里一枚 `static int c;` 漏到外层那枚函数上（实测旧写法让 `d712_void_object_storage_*` 那枚夹具当场过拒 ⇒ 腿 T4 钉这一格） | 同一本正面本（`S2`/`S4`/`S10`/`S15` 第二问）+ 反面本同臂的 `S5`（`static` 之后又 `static` 不问）+ integration 同一条腿 |
| **E1178** | `‘S’ defined as wrong kind of tag` | 同一作用域里一枚 tag 名**换了种类**（`struct`/`union`/`enum` 三家）被再声明或再定义 | 座位一处：`d929_ask_wrong_kind`（`struct`/`union` 臂与 `enum` 臂各一次调用、共用唯一那份字面 `defined_as_wrong_kind_of_tag_msg` ⇒ 一句一抄本）。判据一枚：名册 `d929_tag_kind` 按（作用域, 名）记**上一枚出现的种类**，种类不同才问，且**每次出现都挪**（实测 `V1` `struct S; union S; enum S { A };` 问两句 1:17/1:25；`V3` `union → struct → union` 连回头那一枚也照问 1:28/1:37 ⇒ 比的不是「第一枚」）。**一次出现算一位**：定义（`T1`～`T4`）、前向声明（`T5` 1:17、`U1` 1:28、`U4`）与**使用位**（`T11`/`V5` 的 `enum S e;`、`V2` 的 `sizeof (union S)` 1:44）都问 ⇒ 不问「这一枚是不是定义」。三面按实测不问，反面本钉死：同种类（`T6`/`U2`/`U3`）、**分作用域**（`T16`/`U6`/`U7`/`U8`：块作用域里同名另一种两档全收 ⇒ 摘掉分格的腿 L3 当场过拒）、匿名 tag（名子空的那一格）。与 🟢 `D902`（同种类重写那两句）同段、另一问；与 ⚪ `D907` 是**同一判据的两面**（那一枚量「gcc 三句、本站少这一句」的差文面，本枚量「gcc 只此一句」的假收面）⇒ 两枚各按现量落自己的档、同一个座位。残面一处：种类换了本站仍按**名**合 `struct_defs` ⇒ `union S` 被当成已完整的 `struct S`，`V2` 那句 `invalid application of ‘sizeof’ to incomplete type ‘union S’` 交不出 ⇒ 🔴 `D922`；`T13` 在 `gnu89` 档还少 `redeclaration of ‘enum E’` 那两对 ⇒ 🔴 `D921` | lib `d929_a_tag_defined_with_another_kind_asks_the_measured_sentence`（二十二形句面 + 落点逐枚钉，含各问两句的两形）/ `d929_the_same_kind_and_a_different_scope_ask_nothing`（八形零句）/ 形状本 `d929_one_seat_two_readers_and_one_copy_of_the_sentence` + integration `d929_a_tag_defined_with_another_kind_matches_the_host_gcc_two_modes`（二十九形 × 两档：27 形整串同、2 形只对齐 `rc`·产物） |
| **E1179** | `redeclaration of ‘enum E’` | 同一作用域里同一枚具名 enum tag **定义**第二遍（C17 及以前那一档） | 座位在 `d921_enum_tag_open`（一枚读者，挂在 enum 臂的**开体**处）。判据按实测三格：①**不看成员** —— `{A}`↔`{B}`（`Q1`）与 `{A}`↔`{A}`（`P1`）同问，与 🟢 `D902` 的 struct/union 那一问不同（那一枚 C23 还换抄本，本枚 C23 整档不问 ⇒ 换 `E1180`）；②**每枚定义都挪** —— `P8`/`X1` 三枚连写问两句、第二句的伴句点第二枚（腿 L2 实测「只与第一枚比」⇒ 两档各丢两句）；③**空体不算一枚定义** —— `K2 { }; { A };` 与 `P5 { }; { };` 一句不问。硬错落点在新 tag 名子（`P1` 1:20）、伴句 `originally defined here`（`E1175`，复用 🟢 `D902` 那一份抄本）落在上一枚 tag 名子（1:6）。先后：这一档的两句**先于**本体的枚常量句与 `empty enum is invalid`（`K1`/`K3`）⇒ 腿 L3 摘掉档位那一格 ⇒ C23 合法的重复定义全体退过拒（不齐 0 → 26） | lib `d921_the_enum_faces_in_the_pre_c23_mode`（一百一十六形逐枚句面 + 落点）+ integration `d921_the_enum_redefinition_faces_match_the_host_gcc_two_modes` + `e1179.c` |
| **E1180** | `conflicting redefinition of enum ‘enum E’` | 同一枚 enum tag 的第二遍定义**成员或底层类型换了**（C23 那一档） | 座位在 `d921_enum_tag_close`（收体那一半，一枚读者）。签名 =（有没有写 `: 底层类型` + 逐枚（名, 值）），一字不差 ⇒ 整句不问（`P1`/`P2`/`W16`/`V7` 实测 C23 全收）；换了才问这一句、**没有伴句**。**落点是本体内最后一枚枚常量的名子**（按实量：`Q1` 1:24 那枚是新的 `B`、`Q5` 1:27 那枚是**多出来的** `B`、`Q3` 1:30、`Y1` 1:38、`Z16` 1:30）⇒ 不是 tag 名子；空体没枚常量可站 ⇒ 退回 tag 名子（`K1` 1:20）。先后：这一档排在本体的枚常量句**之后**（`K1`/`Q3`）⇒ 与 `E1179` 分两处坐。值按 gcc 那样**连着递增**（重复的那一枚也占一号：`{ A = 5, A }` 的第二枚 = 6 ⇒ `V3 { A=5, A }; { A=6 };` 只问本句、不问枚常量） | 同 `E1179` 那一本册子 + `e1180.c` |
| **E1181** | `redeclaration of enumerator ‘A’` | 一枚枚常量的名子在本作用域里**已经有用过** | 座位一处 `d921_ask_enumerator`（enum 臂的逐枚循环里一枚读者，同 ⚪ `D910` 撤下来的 `E0005` 那一格）。三面按实测分：①**同一体内重名** ⇒ 伴句的类型拼 `int`（`Z1 { A, A, A }` 两句 1:13/1:10 与 1:16/1:13 ⇒ 体内每一枚都算一位、名册逐枚挪）；②**跨家 tag／匿名** ⇒ 伴句拼 `enum E`／`enum <anonymous>`（拼法走 🟢 `D861` 那座，本站不留第二份），**两档同读、不看值**（`R2`/`R6`/`Y12`/`U10`）；③**同一枚 tag 的上一枚定义**在 C17 及以前照问本句（`W14` 值相同也问），C23 换 `E1182`。另两格让路：本体内某一名已打在「已完成的 enum」上问过 ⇒ 本体内该名不再问、**名册照样挪**（`V1`/`Z4`/`W2`/`W9`）；这名子在 🟢 `D895` 的种类账里**已不是枚常量**（`U2`/`U3`）⇒ 整问不问。分作用域：`Y8`/`Y9`/`Z18` 三形两档全收 ⇒ 摘掉分格的读法会过拒。伴句复用 🟢 `D895`/`D900` 那一份 `previous … with type …` 抄本与那一枚码 `E1167` | lib `d921_the_enum_faces_in_the_c23_mode`／`..._pre_c23_mode`（两档各逐枚钉）+ `d921_two_seats_four_codes_and_shared_note_copies` + integration 同一枚腿 + `e1181.c` |
| **E1182** | `conflicting redeclaration of enumerator ‘A’` | C23 那一档：同一枚 tag 的重定义里**同名而值不同**的枚常量 | 与 `E1181` 同一座（`d921_ask_enumerator` 的 `conflicting` 那一臂）：只在 `is_c23` 且上一枚出现的**主人就是本体的 tag** 且**值不同**时换本句（`Q4 {A=1}`↔`{A=2}` 1:28、`W3`/`V4`/`V8` 1:31 问；`V3` 的 `{ A=6 }` 与 `Q5` 的 `{ A }` 不问）。伴句同 `E1167` 那一份抄本、点上一枚定义的名子（`Q4` 1:10）⇒ 与 `E1181` 的两面各按实测分档，不并格 | lib 两本正面册 + `e1182.c` |
| **E1183** | `typedef ‘x’ is initialized (use ‘__typeof__’ instead)` | 本条声明的说明符串里**写过** `typedef`（🟢 `D937` 的 `StorageClass.is_typedef`）而这一枚声明符**带了初值** | 🟢 `D939` 站立：措辞一份（`d939_typedef_init_msg`）+ 交句座一座（`d939_ask_typedef_init`，**两位读者** = 漏斗 `d937_take_typedefs` 与 `void` 那一臂）；落点读 `specifier_run_sp`（**声明起点**，与 🟢 `D712` 的「有初值」那一句同一味药）、**逐枚声明符各一句**；`void typedef v = 1;` 一面本句优先、🟢 `D712` 的 `variable ‘v’ has initializer but incomplete type` 让位（同一枚声明只交一句）；说明符串自己已交过 `multiple storage classes` ⇒ 本句不问（`StorageClass.scspec_in_error`）；交完句**仍登记成类型**（实测 `int typedef x = 1; x y;` 后半句收下）。tag 那一族与同一行前面的声明两面的落点 ⇒ ⚪ `D945`／⚪ `D946`；`typedef` 写在串首那一族的语法句 ⇒ ⚪ `D947` | lib 七本（正面 18／界外十／残面四 + 形状本）+ integration 一枚腿（38 形 × 两档）+ `e1183.c` |
| **E1184** | `two or more data types in declaration specifiers` | 本条声明的说明符串**已经吃过一枚真类型词**（`int`/`char`/`void`/`float`/`long double`/`_Bool`，`typeof(...)`/`_Atomic(type)` 也算吃过）之后又站着一枚 `__auto_type` | 🔴 `D942` 站立：一句一码，与 `E1185` 共用一座读者 `d942_ask_auto_type_after_type`（座两处被读 = 说明符那一圈里 `__auto_type` 那一臂 + 排干者 `d942_drain_auto_type_after_eaten`；排干者四处被叫 = `typeof(type)`／`typeof(expr)`／`_Atomic(type)` 三处提前 `return` 之前 + 圈后「类型已吃过」那一圈，`P2`：那三臂从前直接交还 ⇒ 圈后那一圈接不到），措辞各一份（`d942_two_data_types_msg`／`d942_both_words_msg`）。落点是 `__auto_type` **那一枚 token**（实测 `1:5`/`1:6`/`1:10`/`1:15`、块作用域 `1:19`、`typeof(int) …` `1:13`）⇒ 与 🟢 `D718` 的「整串起点」正好反向；两枚 `__auto_type` 连写 ⇒ 逐枚各一句（`1:5` + `1:17`）。交完句**不**进推导位（`decl_auto_type`/`d718_deduced` 都不写）⇒ 🟢 `D718` 那三臂不跟着问（实测 `unsigned __auto_type x;` 与 `… u = 1, v = 2;` 只本句一句）。`void`／函数／数组／块作用域各面同一判据、同一座（实测九形两档同读 `rc=1` 不落产物）。残面按现量另五户 ⇒ ⚪ `D948`（反序：`__auto_type` 写在串首）／⚪ `D949`（tag 定义·tag 引用·typedef 名之后）／⚪ `D950`（`__auto_type f(void) {…}` 自家多一句）／⚪ `D952`（`_Imaginary` 站在串里 ⇒ gcc 在它之前就拒）／⚪ `D953`（`auto __auto_type x = 1;`）；`bool __auto_type` 只在 `gnu23` 同读 ⇒ 🔴 `D943` 家另一面；`typeof(int *) __auto_type x = 1;` 的第一句已同、gcc 多的初值位那一句 ⇒ ⚪ `D833` | lib 七本（正面 83／界外 11／残面 18 × 两档 + 形状本 `d942_two_codes_one_seat_two_readers_and_the_kernel_attr_run_excludes_it`）+ integration 一枚腿（112 形 × 两档：exact 94／parity 18）+ `e1184.c` |
| **E1185** | `both ‘unsigned’ and ‘__auto_type’ in declaration specifiers` | 串里**只剩尺寸/符号/复数修饰词**（没吃过真类型词）时站着 `__auto_type` | 与 `E1184` 同一座、同一落点尺（`__auto_type` 那一枚 token）。点名的那一枚按实测折出优先序 `long`（`is_long > 0`）→ `short` → `signed`（`signed && !unsigned`）→ `unsigned` → `complex`（兜底）：`unsigned short __auto_type` 点 `short`、`long unsigned __auto_type` 点 `long`、`long long __auto_type` 点 `long`、`signed __auto_type` 点 `signed`、`_Complex`/`__complex`/`__complex__` 单写点 `complex`、`long _Complex`/`short _Complex`/`signed _Complex`/`_Complex unsigned` 各点尺寸/符号词 —— `_Complex` 只算修饰词，`double _Complex`/`float _Complex` 有真基类型站着故走 `E1184`。**两圈都要记下 `signed` 那一枚事实**（`pre_signed = true` 恰两处；第二圈从前只 `advance()` ⇒ `_Complex signed __auto_type` 会点成 `complex`）。该优先序只许写在 `d942_ask_auto_type_after_type` 一座里，别处不许抄第二份（形状本钉死）。`restrict` 与其四种拼写**不吃**（本站没有 `invalid use of ‘restrict’` 那座 ⇒ 吃进来就把差文变成假收）⇒ ⚪ `D944`；`_Imaginary` **不走这一臂**（gcc 在它之前就拒）⇒ ⚪ `D952` | lib 正面本内逐枚钉（`unsigned`/`signed`/`short`/`long`/`long long`/`long unsigned`/`unsigned short`/`_Complex` 五枚点名族各形两档）+ `e1185.c` |
| **E1161** | `parameter N (‘x’) has incomplete type` / `parameter N has incomplete type` | 函数**定义**里的形参吃不完整类型 | 座位在解析器的函数 declarator 那一位、与 `E1153`/`E1154`（🟢 `D838` 那几句）同一段先后，共用同一枚既有事实「`{` 就在眼前」（实测**只有定义**问：`void f(struct S s);` 收、`int f(struct S s){…}` 拒）。落点：有名点在**形参自己的标识符**上（实测 `G1` 1:26 / `G6` 1:33 / `H19` 1:45）、无名点在**形参起点**上（`G5` 1:17 / `H11` 1:18）⇒ 抄本同时少掉 ` (‘x’)` 那半截；编号按形参表位序、每枚函数各自从 1 起（`G20`）。数组形参换的是 `E0037` 那一句 `array type has incomplete element type ‘…’`（🟢 `D685` 那一座、**原型也问** ⇒ 那一臂不看 `defines`，且必须在 `Type::Array → Type::Ptr` 退化**之前**问；一枚声明符只一句 ⇒ 多维形参由退化位答、本座让位）。不答的两侧：指针形参、嵌套 declarator 里的形参（那是内层函数的原型） | lib `d880_incomplete_parameter_in_a_definition_asks_gccs_sentence_at_the_declarator`（24 形整串钉）/ `d885_incomplete_array_element_of_a_parameter_is_asked_before_the_decay`（21 形）/ `d880_prototype_nested_and_complete_parameters_do_not_ask_this_question`（14 形零错误）/ `d880_one_seat_one_code_and_one_copy_of_each_sentence` + integration `d880_incomplete_parameters_match_the_host_gcc_two_modes`（56 形 × 两档） |
---

## 7.5 其他已实现的编号码（补录）

下表是源码里已在用、但前面各节未单独成段的码。措辞以源码为准（此处只记归属与触发条件），
新增/改名时请同步本表并跑上面的自检命令。

| 码 | 来源 | 触发条件 |
|----|------|----------|
| `E0018` | x86_64 codegen | 未知 `__builtin_*`（x86_64 codegen 侧硬错） |
| `E0031` / `E0032` | parser | `restrict` 限定符出现在非法位置 / 参数声明用法错误 |
| `E0033` / `E0036` | parser | 存储类说明符重复或次序错误 / 存储类组合非法 |
| `E0038` | parser | 空 `enum` 定义 |
| `E0039` | parser | 柔性数组成员不在结构体末尾 |
| `E0040` | parser | 位域宽度不是整数常量表达式 |
| `E0041` | parser | `enum` 定义笔误（逗号/分号滑落） |
| `E0042` | parser | 结构体/联合体字段被声明成函数 |
| `E0043` | parser | 声明为 `void` 的对象 |
| `E0044` | parser | 重复的结构体/联合体成员 |
| `E0046` | parser | 对不完整类型做初始化 |
| `E0047` | parser | 文件作用域的 `auto` |
| `E0048` | parser | `register` 未指定寄存器名 |
| `E0049` | parser | `auto` / `__auto_type` 声明形式错误（非单声明符、缺初始化等） |
| `E0050` | parser | `{` 之前缺表达式 |
| `E0210` | preprocessor | 使用被 poison 的标识符 |
| `E0211` | preprocessor | 宏实参个数不匹配 |
| `E0313` | aarch64 codegen | 不支持的 AST 表达式 |
| `E0314` | riscv64 codegen | 不支持的浮点 IR 表达式 |
| `E0315` | riscv64 codegen | 不支持的 complex IR 表达式 |
| `E0316` / `E0317` / `E0318` | x86_64 inline asm | 寄存器名非法 / 缺 asm guard / 使用保留寄存器 |
| `E0319` | driver | `-m32` 的 C 输入没有后端（`-m16` 已由 `src/codegen/x86_16/` 覆盖） |
| `E0320` | link | `--whole-archive` 处理失败 |
| `E0322` | riscv64 codegen | 后端尚不支持的语言特性（目前：`__int128`，缺 128 位寄存器对表示） |
| `E0360` | x86-16 codegen | x86-16 后端尚未支持的形状（位域成员访问等） |
| `E0361` | x86-16 inline asm | 模板无法编码（不透传 GAS） |
| `E0362` | x86-16 codegen | 不支持的 `va_list` 形式 |
| `E0363` | x86-16 backend | `-m16` 不支持 `-S` 文本输出 |
| `E0399` | codegen | 该目标没有 codegen 后端（如 `riscv32`） |
| `E0500` | diagnostics | `Diagnostic::new` 的默认码：无专属编号的通用诊断 |
| `E0505` | driver | C++ legacy 后端已移除（改用 `--cxx-native=auto/on`） |

## 8. 警告码汇总

### Parser 警告：`W0001`–`W0008`

| 码 | 消息 | 含义 | 触发条件 | Snapshot |
|----|------|------|----------|----------|
| **W0001** | `type defaults to 'int' in declaration without a type specifier` | 隐式 int（GNU 兼容） | 仅有存储类：`static x;`（C99+ 默认档位按 GCC 14+ 交 `E1152`；`-fpermissive` 降回本码，`-Wno-implicit-int` 整句不问） | `w0001.c` |
| **W0002** | `unknown type '…' treated as 'int' (-fpermissive)` | 未知类型降级为 int | `-fpermissive` 且遇到未声明 typedef | — |
| **W0003** | `format attribute on '…' expects format string at argument …` 等 | printf/scanf 格式检查 | `__attribute__((format(printf,...)))` 参数不匹配 | — |
| **W0004** | `asm goto references label '…' which is not in the label list` / `asm goto references label index … which is out of range` | asm 模板引用的标签不在 goto label 列表中，或 `%lN` 标签索引越界 | `asm goto("jmp %l[missing]" : : : : real)` / `asm goto("jmp %l2" : : : : only)` | `w0004.c` |
| **W0005** | `impossible constraint: asm constraint '…' does not match expression type '…'` | 约束与类型不匹配 | asm 约束与操作数表达式类型不兼容（如浮点绑 `r`/`rm`、整数绑 `x`），dcc 仅告警不中断；GCC 通常报 `impossible constraint` error | — |
| **W0007** | `mixing named and unnamed asm operands` | 命名/位置混用 | asm 语句中部分操作数有 `[name]` 部分没有 | — |
| **W0008** | `…` | mini-asm 非法操作数降级 | 模板操作数缺失/越界、matching constraint 数字无效、重复 asm 操作数名等 | — |

IR/Parser 降级警告 `W1000`–`W1015` 详见 第 3 节 末尾表格。

### 类型转换警告：`W0301`–`W0302`

| 码 | 消息 | 含义 | 触发条件 |
|----|------|------|----------|
| **W0301** | `integer conversion from … to … bits may lose information` | 整数转换可能丢失信息 | 大类型赋值给小类型（如 `long` → `int`） |
| **W0302** | `implicit conversion from … (use an explicit cast if intended)` | 隐式类型转换 | 需要显式 cast 的隐式转换 |

### OpenMP 警告：`W0311`–`W0313`

| 码 | 消息 | 含义 | 触发条件 |
|----|------|------|----------|
| **W0311** | `-fopenmp: '#pragma omp …' outside any function body; ignored` | 函数体外 OpenMP 指令 | `#pragma omp` 出现在全局作用域 |
| **W0312** | `-fopenmp: unsupported OpenMP construct '#pragma omp …' in function` | 函数内不支持的 OpenMP | 函数体内遇到不支持的 OpenMP 构造 |
| **W0313** | `-fopenmp: unsupported OpenMP construct '#pragma omp …'; ignored` | 不支持的 OpenMP 指令 | 一般性不支持的 OpenMP 构造 |

---

## 9. CLI 非编号错误

`src/session/cli/` 中 `CliError`，格式固定为：

```text
dcc: error: <message>
```

常见消息：

| 消息 | 原因 |
|------|------|
| `no input file` | 非 `-E` 模式且无输入文件 |
| `unknown flag: …` | 无法识别的命令行选项 |
| `missing arg after …` | 选项缺少参数（`-o`、`-I`、`-include` 等） |
| `link mode (-r) cannot combine with …` | `-r` 与 `-S`/`-E`/`-fsyntax-only` 冲突 |
| `multiple source files cannot produce a single executable…` | 多 `.c` 直链 `a.out`；须 `-c` 后用 gcc 或 `dcc -r` |
| `multiple input files require -r link mode…` | 多输入既非全 `.c` 也非 `-r` 合并 `.o` |
| `relocatable link (-r) requires object (.o) inputs…` | `-r` 误用于 `.c` 源文件 |
| `unsupported -x language: …` | 不支持的语言 |
| `unsupported preprocessor option in -Wp: …` | `-Wp,*` 包含非白名单子选项 |
| `unsupported sanitizer: …` | `-fsanitize=` 包含未支持的 sanitizer 名称 |

退出码：**2**（与 Diagnostic 错误的 exit 1 区分）。

---

## 10. Snapshot 回归

| 项目 | 说明 |
|------|------|
| 测试入口 | `cargo test --test errors --release` |
| Fixture | `tests/fixtures/errors/<name>.c` |
| 黄金文件 | `tests/fixtures/errors/<name>.stderr.snap` |
| 路径归一化 | 绝对路径 → `<file>`；`secret.h` → `<secret.h>` |
| 更新命令 | `DCC_UPDATE_SNAPSHOTS=1 cargo test --test errors --release` |
| 脚本 | `bash scripts/fixtures/update_error_snapshots.sh`（Linux） |
| CI | `.github/workflows/ci.yml` 中 `cargo test --release` |

**平台限制**：

- `e0205` / `e0209`：依赖 Unix 文件权限（`chmod 000`），Windows 上跳过
- `e0208_utf8`：运行时写入含 `0xFF` 的临时源文件

**当前覆盖**：37 个 `.stderr.snap`（含 `diagnostic_format`、`w0001`、`e0208_utf8`、`e0205`、`e0209`、`e1009`、`e1010` 等）；未覆盖码见上表「Snapshot」列为 — 的条目。  
**新增覆盖**（2026-07-21）：`e0101.stderr.snap`、`e0102.stderr.snap`、`e0300.stderr.snap`、`e0205.stderr.snap`、`e0209.stderr.snap`。

**诊断选项回归**（与上述 snapshot 互补，验证 `-fdiagnostics-*` CLI 行为）：

| 测试 | 覆盖点 |
|------|--------|
| `diag_color_never_strips_ansi` | `-fdiagnostics-color=never` 不输出 `\x1b[` |
| `diag_color_always_emits_ansi`  | `-fdiagnostics-color=always` 必输出 `\x1b[` |
| `diag_color_rejects_unknown_value` | 非法 color 取值 → `dcc: error:` + 退出码 2 |
| `diag_format_clang_strips_brackets` | clang 模式首行 `error: …`，无 `[Exxxx]` |
| `diag_format_msvc_uses_file_line_col` | msvc 模式 `file(line,col): error Exxxx: …` |
| `diag_format_vi_is_single_line` | vi 模式只输出 1 行 |
| `diag_format_sarif_emits_json` | sarif 模式输出 `version: 2.1.0` + `name: dcc` + `ruleId` |
| `diag_format_rejects_unknown_value` | 非法 format 取值 → `dcc: error:` + 退出码 2 |
| `diag_template_tree_runs_without_panic` | `-fdiagnostics-show-template-tree` 不破坏现有诊断 |

**格式锁定**：

| 项目 | 说明 |
|------|------|
| 版本常量 | `tests/targets/errors.rs` 中 `DIAGNOSTIC_FORMAT_VERSION`（当前 **1**） |
| 结构校验 | `validate_diagnostic_snapshot()`：首行码、` --> <file>:`、gutter、caret |
| 黄金样例 | `diagnostic_format.stderr.snap`（E0004 canonical 格式） |
| **E1186** | `duplicate ‘constexpr’` | 本条声明说明符串里 `constexpr` 写了两遍 | 🟢 `D958` 站立：落点是**本条声明串的起点**（🟢 `D712` 那枚 `specifier_run_sp`，宿主 `AC4` 实测 `1:1`）；串首一圈 + 说明符串三圈共用 `d958_take_constexpr` 一座（份数由形状册钉）。反面锚 `AC29`（两条各带一枚）两侧都 `rc=0`。 | 🟢 `D958` 站 lib 两本（正面 13 枚 + 反面 7 枚）+ integration 一枚腿（13 拒 + 7 反面） |
| **E1188** | `‘constexpr’ may only be used with a single declarator` | 本条串里已经不是第一枚声明符 | 🟢 `D958` 站立（`d958_ask_decls` 的 `not_first` 那一臂，两处声明符圈都走）：交完就回 ⇒ 与 `E1189` **不叠**（宿主 `AC33 constexpr int x = 1, y;` 只交这一句）。 | 🟢 `D958` 站 lib 两本（正面 13 枚 + 反面 7 枚）+ integration 一枚腿（13 拒 + 7 反面） |
| **E1189** | `‘constexpr’ requires an initialized data declaration` | 对象那枚 `init` 为空，或那一形是函数（原型与定义都算） | 🟢 `D958` 站立：标量 `AC7`／数组 `AC28`／原型 `AC30`／定义 `AC31`／块作用域 `AC32` 宿主**同一句**；落点 `1:1`（块作用域那一条在它自己的起点 `1:17`，实测逐位同）。同轮重钉 🟢 `D718` 册里那一格（从前钉成「没人答」）。 | 🟢 `D958` 站 lib 两本（正面 13 枚 + 反面 7 枚）+ integration 一枚腿（13 拒 + 7 反面） |
| **E1190** | `‘constexpr’ used with ‘extern’` | 本条声明串的存储类快照里活着 `extern` | 🟢 `D958` 站立：`storage.is_extern` 是本条串的事实（🟢 `D679` 那座 `note_storage_class` 记的账）。宿主 `AC34` 另带一句 `1:22 warning: ‘x’ initialized and declared ‘extern’` ⇒ 本站少那一句 ⇒ ⚪ `D974`。 | 🟢 `D958` 站 lib 两本（正面 13 枚 + 反面 7 枚）+ integration 一枚腿（13 拒 + 7 反面） |
| **E1187** | ‘constexpr’ used with ‘typedef’ | 本条声明串里 `constexpr` 与 `typedef` 同时活着（两序同句同落点 `1:1`） | 🟢 `D958` 站立：发射处唯一 `d958_ask_typedef_pair`，读者两枚 = typedef 分支入口 + `d958_take_constexpr`（谁先到谁问 ⇒ 各只交一句）。宿主 `AC8 constexpr typedef int CI;`／`AC27 typedef constexpr int CI;` 实测同一句。 | 🟢 `D958` 站 lib 两本（正面 13 枚 + 反面 7 枚）+ integration 一枚腿（13 拒 + 7 反面） |
| **E1191** | `expected ‘:’, ‘,’, ‘;’, ‘}’ or ‘__attribute__’ before ‘X’` | 成员声明符读完之后跟着**一枚裸名字或又一枚声明说明符**（`asm`/`__asm__` 也算：成员位不收 asm 标签，实测宿主同句） | 🟢 `D976` 站立：一处分配、措辞唯一 `member_after_declarator_msg`；落点在**那一枚 token 自己**（不是本条声明起点）；排水借 🟢 `D680`/🟢 `D975` 那份唯一走法 | 🟢 `D976` 站 lib 两本（正面八枚 × 两档 + 反面四枚 × 两档）+ integration 一枚腿 |
| **E1192** | `‘X’ is not supported on this target`（`X` = 那枚 `_Float*` 拼写自己） | 说明符那一臂读到本目标不在位的 `_Float16`/`_Float64x`/`_Float128`/`_Float128x` （四枚宿主 × 两档现量：`_Float128x` 处处不在位；其余三枚只 in arm 不在位） | 🟢 `D981` 站改生产者（码不换）：措辞真源 `d981_floatn_unsupported_msg` 照宿主的模板 `%<_Float%d%s%> is not supported on this target`（`gcc/c/c-decl.cc`），按拼写生 ⇒ 🟢 `D979` 那枚 `d979_float128x_msg` 与专属臂一并并进来；表仍只一座 `d980_spelling_in_scope`，读者三处（先拒那一臂 + 格式等价那一臂 + DFP 那一格） | 🟢 `D981` 站 lib 三本（目标本 7×4、反面锚 9×4、形状本八条钉）+ integration 一枚腿（16 形 × 4 目标 × 2 档） |
| **E1193** | `decimal floating-point not supported for this target` | 说明符那一臂读到 `_Decimal32`/`_Decimal64`/`_Decimal128` 而本目标不在支持表里（实测宿主：riscv64 拒；arm 15.2.0 也拒 ⇒ 见 🔴 `D981`） | 🟢 `D980` 站立：措辞唯一真源 `d980_decimal_unsupported_msg`、码只分配一次 `d980_refuse_decimal_if_out_of_scope`；目标这一维由 `ParseOptions::arch`（driver 递）进那张 `d980_spelling_in_scope`，说明符臂里不现取 `cfg` | 🟢 `D980` 站 lib 三本（目标本 4×3、反面锚 12×3、形状本七条钉）+ integration 一枚腿（16 形 × 3 目标 × 2 档 + 12 枚宿主哨兵） |
| **E1194** | `assignment of read-only location ‘*p’` / `increment of read-only location ‘arr[0]’` / `decrement of read-only variable ‘g’` / `assignment of member ‘a’ in read-only object` / `assignment of read-only variable ‘q’` / `assignment of read-only member ‘m’` / `increment of read-only member ‘m’` / `assignment of read-only parameter ‘p’` / `increment of read-only parameter ‘p’` | 写一个**按层判为只读**的左值（所指带 `const`／数组元素带 `const`／成员之基带 `const`／对象自己带 `const`／**成员自己带 `const`** = 🔴 `D990` 加的那一枝，位域除外／**整枚写入一枚成员带 `const` 的记录** = 🟢 `D997` 多问的那一格／**名子是带 `const` 的形参** = 🟢 `D999` 那一本新账，句子换成 «… of read-only parameter»)，四个写入位点：普通赋值、复合赋值、后置 `++--`、前置 `++--` | 座位一处：`d988_check_write`（🟢 `D988` 站立，动词与层各一维 ⇒ 一份措辞、一处生成）；码只在本座分配，`W1194` 是其 `-fpermissive` 那一臂；**变量 + assignment 那一格仍走 `E0030`**（🟢 `D987` 的在册抄本，码与措辞一字不动） | 🟢 `D988` 站 lib 三本（正面 17 形钉宿主「句数 + 落点」、反面锚 7 形钉零句、形状本 5 条钉）+ integration 一枚腿（25 形 × 3 档 = 72 枚格 + 3 枚 `W25` 哨兵）|
| **E1195** | `nested function ‘f’ declared but never defined` | **块作用域**里以 `auto` 贴函数 declarator **声明**了一枚函数、到本层块关闭仍没给定义（真源 `gcc/c/c-decl.cc:1339` 的 `finish_scope`：`!TREE_PUBLIC && !DECL_INITIAL && !b->nested` 且层不是 file/external）；同一层里随后给了定义就撤销（`duplicate_decls`），换了层不撤销 | 判据一座 `d817_ask_nested_fn`（读者两处：函数声明／函数定义那两臂，定义那一臂只做撤销、不发射）+ 发射一座 `d817_flush_nested`（`parse_block` 出口，按本层声明的**倒序**）+ 措辞一座 `nested_function_never_defined_msg`；`W1195` 留空（宿主这一问没有 `-fpermissive` 那一臂）| 🟢 `D817` 站 lib 三本（正面 12 形钉宿主「句数 + 落点 + 整串」、反面锚 19 形、形状本 9 条钉）+ integration 两条腿（37 形 × 3 档 = 93 枚正面格 + 18 枚已标户的残面哨兵；跑值腿 6 枚程序 × 3 档）|
| 全量 schema | `all_snapshots_match_locked_schema` 扫描全部 `.snap` |

---

## 11. 添加新错误码 checklist

1. 在对应子系统 `src/*.rs` 中使用 `Diagnostic::err` / `warn` 或 `err_here` / `warn_here`
2. 选用未占用编号（参见 第 2 节 号段表，注意 Legacy Link 仍用 `E02xx`）
3. 在 `tests/fixtures/errors/` 添加最小触发 `.c` + 运行 snapshot 更新
4. **更新本文档**对应表格行
5. 若用户可见频率高，在 `docs/architecture/architecture.md` 保留一行链接即可

---

## 相关文档

- [architecture.md](../architecture/architecture.md) — 诊断架构与 M9 里程碑
- [ci_guide.md](../guides/ci_guide.md) — CI 中 snapshot 失败处理
- [roadmap.md](roadmap.md) — M9 精准错误诊断路线
