# RISC-V 后端补齐方案（指令集规范全量覆盖）

> **状态**：方案，尚未落地。本文只描述"要做什么、怎么验收"；文中"已实现/已有"一律指**当前源码实测**，凡是规划中的能力一律标 `待落地`。
> **证据基线**：2026-12-05 的工作树。所有 `文件:行` 以该基线为准，行号会随提交漂移，落地前需复核一次。
> **适用对象**：`src/codegen/riscv64/**`、`src/codegen/shared/**` 的 RISC-V 分支、`src/cli.rs`、`src/target.rs`、`src/link/relocate.rs`。
> **相关文档**：`backend_feature_matrix.md`（能力矩阵与探针口径）、`missing_features.md`（宿主后端口径）、`cross_compile.md`（交叉目标）、`adding_new_isa.md`（新增 ISA 清单）。
> **唯一交付物**：本文件。本次不新增代码、不改脚本、不动能力矩阵的 GENERATED 块。

---

## 0. 完成度定义：什么叫"不留缺口"

"完整支持 RISC-V 指令集规范"如果不定义判定方式，就只是口号。本方案把完备性定义为三条**可机器检查**的不变量，任何工作项必须能映射到其中一条。

### 0.1 三条不变量

| 编号 | 名称 | 内容 | 违反示例（现状） |
| --- | --- | --- | --- |
| **C1** | 完备性 | 规范内每条指令在唯一真源表 `isa.toml` 中恰有一行，行状态只允许 `encoded` / `gated` / `excluded` 三态之一 | B、Q、Zicond、Zicbo* 整族在表里根本没有行 |
| **C2** | 门控 | 发射前校验指令的 `required-ext ⊆ -march` 扩展集，否则硬错；任何代码路径不得产出超出目标 ISA 的字节（含 RVC、F、D、Q、V） | `-march=rv64i` 时仍发 `fadd.d`、`amoadd.d`、`c.*`，而 `.riscv.attributes` 自称 rv64i/soft-float |
| **C3** | 无静默 | 未实现/不支持必须走硬错诊断；禁止 NOP 占位、裸 `Insn::raw` 兜底、`li a0, 0` 占位 | `Aggregate`/`Opaque` 返回 0；函数指针调用 `jal unknown` |

### 0.2 三态判定（不存在第四态）

| 状态 | 含义 | 机器判据 | 产物指纹 |
| --- | --- | --- | --- |
| `encoded` | 有编码器且能进产物 | `--dump-isa-coverage` 报 `encoded`，且编码单测的字节 == `riscv64-linux-gnu-as` 产物 | `-c` 的 `.text` 反汇编含该助记符 |
| `gated` | 支持这一族，但目标 `-march` 缺该扩展时必须硬错 | 用最小 `-march` 编触发用例，期望非零退出 + 指定 `E03xx`；用完整 `-march` 期望成功 | stderr 含错误码，且无产物写出 |
| `excluded` | 明确不做，但必须硬错 | 同上，且错误码为 `E0398`（`excluded-by-design`） | stderr 含 `E0398` 与该扩展名 |

**第四态禁令**：`silent`（没实现、也没报错）不允许存在。CI 断言 `--dump-isa-coverage --assert-total` 的状态集合 ⊆ `{encoded, gated, excluded}`；任何 `unknown`/空值即判红。

### 0.3 为什么必须"表驱动"

现状是"指令散落在 191 处 `Insn::raw(0x...)` 里"（`grep -c 'Insn::raw' src/codegen/riscv64` = 191），编码、门控、文本渲染、反汇编四件事各自为政：

- 编码对不对，只能靠人肉看十六进制常量；
- 扩展门控无处挂载：`riscv_has_{m,a,f,d,c,v,b}` 全仓只在 `elf_attributes.rs:94-152` 被读过，codegen 一次都没用；
- `-S` 无法反渲染（`insn.rs:17-30` 只有 7 个 opcode，正文是裸 u32），只能发 stub（`codegen/output.rs:29-77`）；
- inline asm 的助记符表白名单另一套（`mini_asm.rs:672-772`、`asm_source.rs:395-408`，RISC-V 仅 12 条）。

所以 C1 的落地形态必须是**单一真源表 + 三个消费者**（详见 §4），否则每加一条指令要改四处，且"表里有没有"无从验证。

---

## 1. 判定口径与现状快照

### 1.1 三方对齐规则（沿用仓库既有硬规则）

能力声明只认**产物指纹**，且三方必须一致：

```
FeatureSet（src/codegen/shared/features.rs）
   == 探针实测（scripts/checks/backend_features.sh，读 ELF 节名/符号/UND/文本）
   == 文档（docs/reference/backend_feature_matrix.md 的 GENERATED 块）
```

CI 由 `consistency.yml:151-199` 强制：`--check docs/reference/backend_feature_matrix.md` 不一致即 `rc=1` 判红；`rc=3`（产物不可解析）由下一步单独判红。**本方案新增的每一项能力，都必须同时给出探针判据、`FeatureSet` 变更与矩阵行**，否则不予落地（否则就是把"计划"写成"已支持"）。

### 1.2 现状实测（riscv64）

| 维度 | 实测 | 证据 |
| --- | --- | --- |
| `emit_*` 入口总数 | 185（含发段/辅助，非纯指令） | `grep -rho 'fn emit_[a-z0-9_]*' src/codegen/riscv64 \| sort -u \| wc -l` = 185 |
| 指令编码方式 | **全部**裸 u32，无类型化表示 | `insn.rs:17-30` 仅 7 个 opcode；`Insn::raw` 出现 191 次 |
| inline asm 助记符 | 12 条：`nop/fence/fence.i/ebreak/ecall/ret/addi/add/sub/sfence.vma/wfi/pause` | `mini_asm.rs:672-772`；`asm_source.rs:395-408` 同一张表 |
| 数据段 | 只有 `.text` + `.rodata`；`data/bss/tls` 恒为空 | `backend.rs:79-86`（`data: vec![]`、`bss: 0`、`tls: default`）、`pipeline.rs:233-301` |
| 调试/异常节 | 无 `.eh_frame`、无任何 `.debug_*` | `grep -rn build_aux_sections src/codegen/riscv64` → 无 |
| 压缩指令 | 14 个 `emit_c_*`（add/addi/addiw/beqz/bnez/j/ld/li/lui/lw/mv/nop/sd/sw） | `riscv64` 内 `emit_c_*` 名单 |
| 整数乘除 | M 仅 5 个：`mul/div/divu/rem/remu` | 无 `mulh/mulhsu/mulhu`，无 `mulw/divw/divuw/remw/remuw` |
| 原子 | AMO 5 个（`amoswap/amoadd/amoand/amoor/amoxor`）+ `lr/sc`；**aq 位硬编码 1、rl 恒 0** | `special/atomic_amo.rs:6-140` |
| 浮点 | F/D 各约 20 个入口；**舍入模式硬编码 RNE** | `emit/expr/literal.rs:221-223`：`fadd.s` 的 rm 字段为 0，无 `dyn` |
| CSR | 6 个：`csrrw/csrrs/csrrc/csrrwi/csrrsi/csrrci` | 无特权 CSR 语义（PMP/mstatus/satp…） |
| 向量 | 40 个 `v*` 入口，但语义是**逐元素标量回退** | `expression_impl2.rs:211-278` `gen_vector_expr` |
| 无符号窄载入 | `lbu` 有编码器但 `emit_load_sz` 不用它 | `special/atomic_amo.rs:141-148` 只按 size 选 `lb/lh/lw/ld`；零扩展靠 `binary.rs:371-393` 的 `slli+srli` 对补齐 |
| 32 位目标 | 未注册 | `cli.rs:589-597` `has_backend`（RiscV32=false）、`registry.rs:181` |

### 1.3 结构性问题："能编译"为什么推不出"能运行"

1. **栈式求值、无寄存器分配**：每条表达式都在 a0/fa0 与栈槽之间往返，正确性完全依赖 psABI 传参/返回约定；而传参实现与 psABI 不一致（§2 P0-5），所以"编得出来"与"跑得对"之间没有必然联系。
2. **裸字节流**：191 处 `Insn::raw` 意味着没有操作数语义，压缩指令选择、重定位配对、文本反渲染都只能靠发射点的局部约定（例如 `auipc` 与它的 `addi/ld` 必须成对写重定位，现状是 LO12 写错了节，见 P0-3）。
3. **能力无门控**：`-march` 只影响 `.riscv.attributes` 与 `e_flags`，不影响发什么指令。结果是"产物自称 rv64i，正文含 F/D/A/C"，任何 ISA 一致性检查都会失败，而探针只看节名/符号，抓不到。
4. **覆盖粒度是"helper 存在"而不是"路径可达"**：`lbu` 有编码器却不在载入路径上，说明只统计 helper 会漏掉"有指令但走不到"的缺口。§4 的覆盖报告因此必须按 `(指令, 消费者)` 记录，而不是按函数名。

### 1.4 与仓库其它门禁、进行中工作的关系（实施纪律）

- **写冲突**：本方案落点在 `riscv64/**` 与 shared 的 RISC-V 分支；主 CI 与 sqlite 相关测试走 x86_64 写者（`build_elf_rel_x86_64`），不经 `build_elf_rel_generic`。**禁止改 `build_elf_rel_generic` 既有签名**（它同时服务 aarch64/mips64 的零漂移护栏），新增 data/tls 段一律走参数化新入口。
- **语义耦合**：riscv 后端消费 SSA rebuild 产出的 IR；其它窗口正在改 `src/ssa/{passes,rebuild}.rs`。新增 `ExprKind` 时，禁止在 riscv 侧落进 `_ =>` 兜底（`expression_impl.rs:427-439` 的 E0312 就是这种形状）。落地 PR 必须带"IR 形状契约"检查（§10 L2）。
- **运行期互斥**：`scripts/upstream/check_sqlite_suite.sh:97-105` 抢机器级锁 `/tmp/dcc-suite-gate.lock`，逐文件模式每档 +25 分钟、单文件 300s 超时、单 TU 峰值 RSS 2.7G（本机 7.6G）。§10 的 RISC-V 验证脚本必须复用同一把锁，且套件运行期间不得重编 `target/release/dcc`（`:187-189` 用 sha256 作"同一编译器"证据）。
- **门禁连坐**：riscv32 一旦 `has_backend()=true`，`consistency.yml:190-199`（"每个已注册后端产物可解析"）与 `registry_backend_list_is_consistent` 立刻要求 riscv32 达标。§9 的注册必须与探针、`ARCHES` 同批落地。

---

## 2. 前置 P0：九项运行时正确性缺陷

> 这一章不是 ISA 覆盖，而是**可信度前提**。P0 未修之前，§3–§9 里任何"已支持"都不可信：产物可能根本跑不起来，探针也抓不到。

### P0-1 可写数据没有归属：全局变量一律进 `.rodata`

- **现状证据**：`codegen/pipeline.rs:233-284` 的 `emit_globals/emit_global` 对每个全局都 `align_rodata` 后写进 `self.rodata`，符号的 `section` 硬编码为 `2`；`backend.rs:79-86` 里 `data: vec![]`、`bss: 0`、`tls: TlsImage::default()`；`shared/elf.rs:835-1100` 的 generic 写者只产 `.text/.rodata/.symtab/.strtab/.shstrtab/.rela.text/.rela.rodata`。
- **期望语义**（psABI / GNU 真值）：有初值的可写全局进 `.data`；零初值进 `.bss`（`SHT_NOBITS`，不占文件尺寸）；`__thread` 进 `.tdata/.tbss`；`st_shndx` 指向真实节索引；`const` 才进 `.rodata`。
- **改造点**：`pipeline.rs` 增加"全局分流"（按 `is_const`/有初值/TLS 三分）；generic ELF 写者新增**参数化入口**（入参为 `data`/`bss`/`tls` 段描述 + extra sections），既有 `build_elf_rel_generic` 签名不动；`build_image` 填 `data/bss/tls`。
- **验收判据**：`int g=1; int z; const int c=2;` 编出后 `readelf -S` 同时含 `.data/.bss/.rodata`，`readelf -s` 中 `g→.data`、`z→.bss`、`c→.rodata`；`objdump -h` 的 `.bss` 文件尺寸为 0；QEMU 跑 `g=7; assert(g==7)` 通过。
- **回归面**：aarch64/mips64 走 generic 写者 → 必须证明"新增入口零漂移"（对比开启前后 `-c` 产物 sha256）。

### P0-2 全局初始化只认整数/浮点字面量

- **现状证据**：`pipeline.rs:286-301` 的 `write_global_bytes` 只处理 `Some(Int)` 与 `Some(Float)`，其余 `_ => {}` 保持全零；没有为指针初值发 `.rela.rodata` 重定位。
- **期望语义**：`char *p="hi";`、`int a[3]={1,2,3};`、`struct S s={.x=1};`、`void *q=&g;` 必须按 C 语义写入初值字节；含地址的初值必须生成对应宽度的重定位（`.rela.data`/`.rela.rodata`），不能静默清零。
- **改造点**：初始化器求值复用前端已有的常量求值结果（含字符串字面量地址、`&global`、`&global+off`），产出 `(bytes, relocs)`；写者按目标节分配重定位表；无法静态求值的（如 VLA、非恒定地址）按 C 标准报错而不是清零。
- **验收判据**：`tests/fixtures` 增 `globals_init.c`，覆盖字符串指针/数组/嵌套结构体/取址初值；`readelf -r` 在 `.rela.data` 命中 `R_RISCV_64`；QEMU 运行比对预期输出。
- **回归面**：`.rodata` 现有布局与 `align_rodata` 的对齐口径；字符串字面量去重表（不得因拆分节而重复）。

### P0-3 全局取址的重定位写错了节，LO12 语义也不合 psABI

- **现状证据**：`emit/expr/unary.rs:9-38` 把 `auipc` 的 `R_RISCV_PCREL_HI20` 放进 `.rela.text`，却把 `ld` 的 `R_RISCV_PCREL_LO12_I` 放进 `rodata_relocations`（→ `.rela.rodata`）；同样的模式出现在 stack-protector canary 的 `emit/expr/binary2.rs:212-258`。
- **期望语义**：两条重定位都属于**代码**，必须同处 `.rela.text`；且 psABI 要求 `PCREL_LO12_*` 的符号是 `auipc` 所在处的**本地标签**（`.L0`），链接器据此配对 HI20/LO12。
- **改造点**：把 LO12 改投 `relocations`；在高位指令处补本地标签符号并让 LO12 指向它；`emit_global_addr`/stack-protector 两处共用同一个 `emit_pcrel_hi20_lo12` 辅助函数（不可复制粘贴两份）。
- **验收判据**：`readelf -r` 输出中 `.rela.text` 同时含 `PCREL_HI20` 与 `PCREL_LO12_I` 且符号成对（`sym` 与 `.L*`）；用 `riscv64-linux-gnu-ld` 链接后 `objdump -d` 的 `auipc+ld` 目标地址等于 `nm` 中该全局地址。**待实测项**：GNU ld 是否接受"LO12 直接指向目标符号"（若接受，可作为兼容路径保留，但默认必须走 `.L` 标签）。
- **回归面**：所有"取全局地址"的表达式（取址、数组退化、成员偏移、函数指针取址）共用这条路径；stack-protector 的 canary 加载。

### P0-4 间接调用未实现，且静默生成对 `unknown` 的 `jal`

- **现状证据**：`emit/expr/call.rs:1-14,193-275`：`callee` 不是 `ExprKind::Local` 时 `callee_final = "unknown"`，随后 `emit_jal_to("unknown")` 会造一个名为 `unknown` 的 UND 符号并 `jal` 过去；不报错、不诊断。
- **期望语义**：`(*fp)(a)`、`tbl[i](../x)`、结构体成员函数指针、`__attribute__((ifunc))` 之外的一切间接调用都应以 `jalr ra, rs, 0` 形式调用求值后的地址，不得产生符号引用。
- **改造点**：`gen_call` 分支化：`Local` → 直接调用（CALL_PLT）；其它 → 先求值到临时寄存器（a 系列 + 栈槽），再 `jalr`；返回值/参数传递路径不变。同时 `emit_jalr` 需要从"只有 `ret`"扩展成通用三操作数形式。
- **验收判据**：`tests/fixtures/probes/indirect_call.c`（函数指针、函数指针数组、结构体成员）编出后 `readelf -s` 不含 `unknown`；QEMU 运行输出正确；`objdump -d` 含 `jalr`。
- **回归面**：直接调用的重定位类型（§7 的 CALL vs CALL_PLT）；`sret` 函数经指针调用；变参函数经指针调用。

### P0-5 传参不符合 psABI：栈参数缺失、GP/FP 未独立计数

- **现状证据**：`codegen/functions.rs:358-388` 的 `emit_param_save` 只存 `a0..a7`/`fa0..fa7`（FP 用 `f(10+i)` 即 `fa0..fa7`），**完全不处理第 9 个起的栈参数**；GP 与 FP 共用同一个位置索引（`f(int,double)` 会让 double 去 `fa1`，psABI 要求 `fa0`）。调用侧 `emit/expr/call.rs:193-265` 的 `stack_arg_off = self.frame_bytes`，把栈参数写在自己帧上方（保存的 ra 之上），与 callee 期望的位置不一致；float 实参同样按位置索引。
- **期望语义**（psABI 2.2 参数传递）：整数/指针用 `a0..a7`、浮点用 `fa0..fa7`，**各自独立计数**；聚合 ≤2×XLEN 按寄存器（可跨 GP/FP 边界拆分），>2×XLEN 改为"调用方分配内存、传指针"；`long double`/128-bit 标量按 2×XLEN 传；varargs 有名参数照常、可变部分用 `gp_offset/fp_offset`；栈参数从 `sp+0` 起、按自然对齐放置，callee 用正偏移读取。
- **改造点**：`ParamLayout`（callee 与 caller 共用同一套计算：`reg_idx/gp/fp/stack_off/by_ref`），放在 `shared/abi.rs` 以便 x86/arm 复用；`emit_param_save` 增加栈参数读取；`gen_call` 按同一 layout 放置实参；`va_start` 的 128B 保存区与 offset 初始化按 psABI 重写。
- **验收判据**：`variadic_abi.c`（`printf("%d %f %d %f ...")` 混合 12 个实参）、`struct_by_value.c`（3×8B 结构体走引用）、`mixed_fp.c`（`f(int,double,int,double…)`）；与 `riscv64-linux-gnu-gcc` 交叉链接后 QEMU 运行结果一致（这是唯一能证明 ABI 的办法，见 §10 L4）。
- **回归面**：sret（返回值 >2×XLEN 的内存返回）、`__int128`、变参 `va_copy`、信号处理函数帧。

### P0-6 窄类型零扩展只在部分路径成立

- **现状证据**：`special/atomic_amo.rs:141-158` 的 `emit_load_sz` 只按 size 选 `lb/lh/lw/ld`（全为**符号**扩展），零扩展依赖 `emit/expr/binary.rs:371-393` 的 `gen_int_promote_ir`（`slli+srli` 对）；该函数只在 `Local`/`Cast` 路径被调用，`Dereference`/`Index`/`Member` 是否都补齐需逐一核对（**待实测项**）。
- **期望语义**：`unsigned char c=200; int x=c;` 必须得 200；`unsigned short s=65535;` 提升后为 65535；任何访问路径（变量、解引用、数组元素、成员、位域）语义一致。
- **改造点**：载入出口统一为 `load_with_type(rd, addr, ty)`：按 `ty.signed` 直接选 `lbu/lhu/lwu`，或对位域走"读字+移位+掩码"；`gen_int_promote_ir` 保留作为兜底但不再承担主路径；`b, h` 的非对齐路径（`-mno-unaligned-access`）也要同步。
- **验收判据**：`narrow_types.c`（4 种窄类型 × 5 种访问路径 × 有/无符号）与 gcc 输出逐值比对。
- **回归面**：位域读写、`char` 的 signedness 由 `-funsigned-char` 决定、`bool` 只有 0/1 的约定。

### P0-7 扩展从未被门控（C2 的根）—— **已落地，见 §13.13**

> 落地形态：`ext_gate::{available, required}` + 唯一发射出口 `emit_insn()` 解码记账，
> `AsmOutcomeSink::push_code` 覆盖内联汇编；`-march` 缺失扩展即 `E0316`。
> 顺带修掉"压缩指令从未受 `-march` 约束"（四个基础发射助手无条件压 RVC），
> `-march=rv64imafd` 因此从不可用变为可用。
> *以下为立项时的原始记录，保留以免丢失背景。*

- **现状证据**：全仓 `src/codegen/riscv64/` 内 `riscv_has_{m,a,f,d,c,v,b}` 仅出现在 `elf_attributes.rs:94-152`（写 `e_flags` 与 `.riscv.attributes` 串）；`insn.rs` 的发射接口不携带"需要哪个扩展"的信息；`target.rs:592-604` 的 `apply_march` 只认单字母扩展。
- **期望语义**：`-march=rv64i` 编出 `double` 运算必须硬错（`E0316`），而不是发 `fadd.d`；`-march=rv64gc` 才允许 `c.*`/`f*`/`d*`/`a*`/`m*`；向量必须 `v`。
- **改造点**：`ExtSet`（把 7 个 bool 换成集合，支持 `z*`/`s*` 多字母与版本号）；`isa.toml` 每行带 `required-ext`；发射器在 `debug_assert` 与 release 硬错两档都校验（release 走 `E0316`，不 panic）；`-march` 与 `-mabi` 互相校验（`lp64d` 需要 `d`）。
- **验收判据**：矩阵式编译 `-march ∈ {rv64i, rv64im, rv64gc, rv64gcv}` × 触发用例（浮点/原子/压缩/向量），期望"该过的过、该错的报 `E0316`"；`readelf -A` 的 arch 串与实际指令集合一致。
- **回归面**：`e_flags`/attributes 的一致性（§6.5）；探针的 `FeatureSet` 不得因为门控而"降级"（能力声明看的是 `rv64gc` 满配）。

### P0-8 `long double` 语义与 ABI 都不对

- **现状证据**：`expression_impl2.rs:190-208` 对 128-bit 浮点走 `E0314`；`codegen/functions.rs:373-376` 把 `LongDouble` 当 f64 存 8 字节。而 RISC-V LP64D 的 `long double` 是 **128-bit quad**（`Q` 扩展硬件或 `__addtf3` 等 libgcc 软实现），ABI 上按 16 字节/2×XLEN 传递。
- **期望语义**：`sizeof(long double)==16`、`_Alignof==16`；`%Lf` 输出正确；跨 TU 与 gcc 一致。
- **改造点**：分两阶段——先"软 quad"（编译器内部 128-bit 表示 + 调用 `__*tf3` libgcc 例程，覆盖加减乘除/比较/转换），再"硬 quad"（`-march` 含 `q` 时直发 `flq/fadd.q/fcvt.q.*`）；`ValueType` 增加 128-bit 浮点宽度（当前只有 32/64）。
- **验收判据**：`long_double_basic.c` 探针从 `text_nonempty` 升级为"运行输出比对"；`sizeof/`_Alignof`/传参/返回/varargs 五条用例；gcc 交叉比对。
- **回归面**：`va_arg` 的 128-bit 对齐、`printf` 变参、结构体内嵌 `long double` 的布局。

### P0-9 IR 形状缺口：E0312 兜底与"返回 0"占位

- **现状证据**：`expression_impl.rs:427-439` 是 `E0312`（unsupported IR）兜底；`ExprKind::SizeAlignOffset`、`ExprKind::ControlFlow` 没有任何 arm；`expression_impl.rs:414-426` 对 `Opaque`、`Aggregate` 直接 `li a0, 0` 占位（静默错码，占位比报错更危险）。
- **期望语义**：`sizeof(聚合)`/`offsetof`（`SizeAlignOffset`）在表达式位置可用；`ControlFlow`（`?:`、`&&`、`||`、逗号、条件跳转）能降级；聚合值（结构体赋值/传参/返回）走 `memcpy`/sret；`Opaque` 只有在语义确实不需要值时才能忽略。
- **改造点**：`SizeAlignOffset` → 常量折叠（编译期即得，无需指令）；`ControlFlow` → 标签+分支（复用 `emit_beq/blt`）；`Aggregate` → 按 `ty.size()` 走块拷贝或 sret 指针；`Opaque` → 显式判定"是否被使用"，被使用则 `E0317`。
- **验收判据**：`sizeof_struct.c`、`offsetof.c`、`ternary_chain.c`、`short_circuit.c`、`struct_assign.c` 全部零诊断 + 运行正确；`--dump-ir-coverage` 断言"每个 `ExprKind` 在每个后端都有显式归属"（§10 L2）。
- **回归面**：IR 侧新增变体时所有后端（x86_64/aarch64/mips/aarch64-be?/riscv）必须同步显式处理——这条也是与其它窗口并行修改 `src/ssa/**` 的隔离条款。

---

## 3. ISA 完备性矩阵（十三族）

**读法**：

- "已编码"只列 `src/codegen/riscv64` 内**实读到的** `emit_*`；"缺失"是要补的；两列都按助记符族给全，**不手抄总条数**——条数一律由 §4.7 的 `--dump-isa-coverage` 产出（避免本文数字与实现漂移）。
- 成本：`S` 单个函数级、`M` 一组指令 + 门控 + 测试、`L` 需要新子系统（如 RVV、软 quad）。
- **"缺失"不等于"语义不可达"**：部分语义由指令序列合成（如 32-bit 运算用 `add`+符号扩展对、无符号比较用 `sltu`+`beq`）。因此判据一律是"路径级覆盖"（§1.3 第 4 点），不是"助记符名单里有没有"。

### 3.1 RV32I / RV64I（含 RV32E/RV64E 子集）

| 指令组 | 已编码 | 缺失 |
| --- | --- | --- |
| 上立即数 | `lui`、`auipc`（含 `auipc_a0`） | — |
| 跳转 | `jal`、`jal→label`、`ret`（jalr x0,ra,0） | **通用 `jalr`**（仅 ret 一种形态） |
| 条件分支 | `beq`、`bne`、`blt`、`bge`（含 `beq_label/blt_label/bge_label`）、`bnez` | **`bltu`、`bgeu`**、`blez/bgez/bltz/bgtz` 语义 |
| 载入 | `lb`、`lbu`、`lh`、`lw`、`ld` | **`lhu`、`lwu`** |
| 存储 | `sb`、`sh`、`sw`、`sd` | — |
| 立即数运算 | `addi`、`andi`、`ori`、`xori`、`slli`、`srli`、`srai` | **`slti`、`sltiu`**、`slliw/srliw/sraiw` |
| 寄存器运算 | `add`、`sub`、`sll`、`slt`、`sltu`、`srl`、`sra`、`or`、`and`、`xor` | **`addw/subw/sllw/srlw/sraw`**、`addiw` |
| 系统/屏障 | `fence`、`fence_i`、`ecall`、`ebreak`、`wfi`、`mret` | `fence` 的 pred/succ 组合建模 |
| 计数（Zicntr） | — | `rdcycle/rdtime/rdinstret`（RV32 需 `*h` 高半协议） |

- **RV32E**：不是新指令，而是"只有 x0–x15"的寄存器子集约束。落地方式为 `-march=rv32e` 时禁止分配 x16–x31、`ilp32e` ABI 下栈对齐 4 字节、传参只用 a0–a5。`RV64E` 未进入已批准规范，`-march=rv64e` 一律 `E0398`（不要"支持一个不存在的东西"）。
- **判据**：`integer_semantics.c`（含无符号比较、`long`/`int` 混合、移位量 ≥64、`INT_MIN/-1`、除零）在 QEMU 上输出与 gcc 逐值一致；`objdump -d` 中断言 `bltu/bgeu/lhu/lwu` 至少各出现一次（证明路径可达，而不是"编译器用序列绕过"）。
- **成本**：M。

### 3.2 M（乘除法）

| 组 | 已编码 | 缺失 |
| --- | --- | --- |
| RV32 | `mul`、`div`、`divu`、`rem`、`remu` | `mulh`、`mulhsu`、`mulhu` |
| RV64 加宽 | — | `mulw`、`divw`、`divuw`、`remw`、`remuw` |

- **门控**：`required-ext = M`；`-march=rv64i` 遇到 `*`/`/`/`%` 必须走软件乘法例程（`__muldi3` 等）或硬错 `E0316`，二选一但必须显式，禁止直接发 `mul`。
- **判据**：`mul_matrix.c`（`long long`/`unsigned`/`int` × 正负/溢出边界）与 gcc 比对；`-march=rv64i` 用例断言"无 M 指令或报 E0316"。
- **成本**：S。

### 3.3 A（原子与内存序）

| 组 | 已编码 | 缺失 |
| --- | --- | --- |
| LR/SC | `lr`、`sc`（`.w/.d`，**aq=1 硬编码**） | `.rl`、`.aqrl`、Zalrsc 语义（重试循环、LLEN） |
| AMO | `amoswap`、`amoadd`、`amoand`、`amoor`、`amoxor` | **`amomin/amomax/amominu/amomaxu`**（`.w/.d`） |
| Zabha | — | `amo*.b/.h` |
| Zacas | — | `amocas.w/.d/.q` |
| Zawrs | — | `wrs.nto`、`wrs.sto` |

- **语义缺口**：`special/atomic_amo.rs:6-140` 五条 AMO 与 `lr/sc` 的 `aq` 位写死为 1、`rl` 恒 0。后果是 `memory_order_relaxed` 被迫升级成全屏障（性能损失），而 `memory_order_release` 无法精确表达。落地需要 `amo_order ∈ {none, aq, rl, aqrl}` 参数。
- **门控**：`A`；无 `A` 时要回退到 `lr/sc` 循环或 `__atomic_*` 库调用。
- **判据**：`atomic_order.c`（`_Atomic` 五种内存序 × 8/16/32/64 位）在 QEMU 上多线程压测；`objdump` 断言 `amoadd.w.aqrl` 等目标形态出现；`__atomic_compare_exchange` 走 `lr/sc` 路径。
- **成本**：M。

### 3.4 F / D（单/双精度）

| 组 | 已编码 | 缺失 |
| --- | --- | --- |
| 载入存储 | `flw`、`fsw`、`fld`、`fsd` | — |
| 算术 | `fadd`、`fsub`、`fmul`、`fdiv`、`fsqrt`（`.s/.d`） | **`fmadd/fmsub/fnmsub/fnmadd`（`.s/.d`，共 8 条）** |
| 符号注入 | `fsgnj`（`.s/.d`） | **`fsgnjn`、`fsgnjx`** |
| 取极值 | `fmin`、`fmax`（`.s/.d`） | — |
| 比较/分类 | `feq`、`flt`、`fle`、`fclass`（`.s/.d`） | — |
| 转换 | `fcvt.w.s`、`fcvt.wu.s`、`fcvt.w.d`、`fcvt.wu.d`、`fcvt.s.w`、`fcvt.s.wu`、`fcvt.d.w`、`fcvt.d.l`、`fcvt.l.d`、`fcvt.s.d`、`fcvt.d.s` | **`fcvt.l.s`、`fcvt.lu.s`、`fcvt.s.l`、`fcvt.s.lu`、`fcvt.lu.d`、`fcvt.d.lu`、`fcvt.d.wu`** |
| 位搬运 | `fmv.x.d`、`fmv.d.x` | **`fmv.x.w`、`fmv.w.x`** |

- **语义缺口（重要）**：`emit_fadd_s`（`emit/expr/literal.rs:221-223`）的 `rm` 字段恒为 `000`（RNE），`frm` CSR 完全不参与。于是 `fesetround()`（`special/builtins.rs` 里已实现 CSR 写）对算术无效，`#pragma STDC FENV_ACCESS ON` 语义不成立。必须支持 `rm=111`（dyn）或按 `fenv` 访问标志在发射点选择静态 rm。
- **NaN-boxing**：`.s` 结果写 `fd` 时高位全 1 由硬件保证；但**读取**（`fmv.x.w`/`fsw`）与 `c.flw` 需要保证不破坏 NaN-box 约定，`fsgnj.s` 也应保持。当前缺 `fmv.x.w` 意味着 single 与 int 之间的位级转换无法表达。
- **门控**：`F`/`D`；`lp64`（soft-float）下所有浮点必须走 libgcc 软实现。
- **判据**：`float_matrix.c`（NaN/Inf/-0/次正规/舍入模式/`long long` 边界）与 gcc 比对；`fenv_round.c`（`fesetround(FE_UPWARD)` 后 `0.1+0.2` 的方向）必须随 rm 变化；`objdump` 断言 `fmadd.s` 出现。
- **成本**：M。

### 3.5 Q 与 Zfh / Zfa / Zfinx / Zdinx

| 族 | 现状 | 目标 |
| --- | --- | --- |
| Q（128-bit 浮点） | 全缺；`long double` 走 E0314（`expression_impl2.rs:190-208`） | 先软 quad（`__addtf3/__multf3/__divtf3/__floatunditf` 等），`-march` 含 `q` 时直发 `flq/fadd.q/fcvt.q.*`；ABI 见 §6 |
| Zfh / Zfhmin（half） | 全缺 | `flh/fsh/fadd.h/...`；`_Float16` 类型；`Zfhmin` 只给载入存储与转换 |
| Zfa | 全缺 | `fli`、`fmv.x.f`/`fmv.f.x`、`fmvp`、`fli` 立即数表、`flround/fround/froundnx`、`fcvtmod.w.d`、`fleq/fltq` |
| Zfinx / Zdinx | 全缺 | FP 用整数寄存器（无 `f` 寄存器堆）；与 F/D **互斥**，`-march`/`-mabi` 必须校验 |

- **判据**：`long double` 五件套（`sizeof`/传参/返回/varargs/`printf("%Lf")`）；`_Float16` 与 gcc 比对；Zfinx 下 `objdump` 不得出现 `f` 寄存器。
- **成本**：Q = L（依赖 P0-8）；Zfh = M；Zfa = M；Zfinx/Zdinx = M（但会牵动 §6 的 ABI 分支）。

### 3.6 C（压缩指令）+ Zcb / Zcmp / Zcmt

| 组 | 已编码 | 缺失 |
| --- | --- | --- |
| CR | `c.mv`、`c.add`、`c.nop` | **`c.sub`、`c.subw`、`c.addw`、`c.and`、`c.or`、`c.xor`、`c.jr`、`c.jalr`、`c.ebreak`** |
| CI | `c.addi`、`c.addiw`、`c.li`、`c.lui` | **`c.addi16sp`、`c.addi4spn`、`c.slli`、`c.srli`、`c.srai`、`c.andi`** |
| CL/CS | `c.lw`、`c.ld`、`c.sw`、`c.sd` | **`c.flw`、`c.fld`、`c.fsw`、`c.fsd`** |
| 栈指针 | — | **`c.lwsp`、`c.ldsp`、`c.swsp`、`c.sdsp`、`c.flwsp`、`c.fldsp`、`c.fswsp`、`c.fsdsp`** |
| CB/CJ | `c.beqz`、`c.bnez`、`c.j` | `c.jal`（RV32） |
| Zcb | — | `c.lbu/c.lhu/c.lh/c.sb/c.sh/c.zext.b/h/w/c.sext.b/h/c.not/c.mul` |
| Zcmp | — | `cm.push/cm.pop/cm.popret/cm.popretz/cm.mva01s/cm.mvsa01` |
| Zcmt | — | `cm.jt/cm.jalt`（跳转表） |

- **必须与门控同批**：RVC 是 2 字节指令，`-march` 无 `c` 时一个字节都不能发；且压缩化会影响分支偏移与对齐，必须与 `R_RISCV_RVC_BRANCH/RVC_JUMP/RVC_LUI` 重定位（§7）一起验收。
- **选择策略**：保持现有"发射点内联决策"的单遍模式（§4.8），不引入二次扫描；新增 `c.*` 形态时同步扩展决策表，并断言"压缩后代码尺寸不增加"。
- **判据**：`rvc_size.c` 编出后 `.text` 尺寸比 `-mno-c` 小且语义一致；`-march=rv64i` 时 `objdump` 无 2 字节指令；`c.jalr` 间接调用用例。
- **成本**：C 补齐 = M；Zcb/Zcmp/Zcmt = M。

### 3.7 B（位操作）

| 子扩展 | 指令 |
| --- | --- |
| Zba | `sh1add`、`sh2add`、`sh3add`、`add.uw`、`slli.uw` |
| Zbb | `andn`、`orn`、`xnor`、`clz`、`ctz`、`cpop`、`max`、`maxu`、`min`、`minu`、`sext.b`、`sext.h`、`zext.h`、`rol`、`ror`、`rori`、`orc.b`、`rev8` |
| Zbc | `clmul`、`clmulh`、`clmulr` |
| Zbs | `bclr`、`bclri`、`bext`、`bexti`、`binv`、`binvi`、`bset`、`bseti` |
| Zbkb/Zbkc/Zbkx | `pack/packh/packw`、`brev8`、`zip/unzip`、`xperm.*`、`aes*`、`sm3/sm4`（密码学，通常只暴露内建） |

- **现状**：整族缺失（`emit_*` 名单中无任何 `andn/clz/rol/bset`）。
- **收益点**：`__builtin_clz/ctz/popcount/rotl/rotr/bswap/add_overflow` 与 `-O2` 的位运算强度削减都直接受益；`clmul` 支撑 CRC/GF 乘法。
- **门控**：按子扩展（`zba`/`zbb`/…）而非笼统 `b`；`-march=rv64gc` 不含 B，必须走软序列，即"有则用、无则降级"的**成本模型**（不是硬错）。
- **判据**：`bitops.c`（每个内建 × 边界）+ `objdump` 断言目标指令出现；`-march=rv64gc` 时同一文件仍可编、仅指令序列不同。
- **成本**：M。

### 3.8 Zicsr / Zifencei / Zicntr / Zihpm

| 族 | 现状 | 缺口 |
| --- | --- | --- |
| Zicsr | 6 条 CSR 指令已编码（`csrrw/csrrs/csrrc/csrrwi/csrrsi/csrrci`） | CSR **地址常量表**（mstatus/misa/mtvec/mepc/mcause/mtval/satp/sstatus/…）、只读/读写/特权级**权限模型**、未定义 CSR 的硬错 |
| Zifencei | `fence.i` ✓ | 与 `__builtin___clear_cache` 的映射 |
| Zicntr | — | `rdcycle/rdtime/rdinstret` + RV32 的 `*h` 高半读取协议 |
| Zihpm | — | `mhpmcounter3..31`、`mhpmevent3..31`、`hpmcounter*` |

- **门控**：CSR 指令本身需要 `zicsr`（G 隐含）；未声明的 CSR 在 `-march` 缺失对应扩展时必须 `E0316`。
- **判据**：`csr_access.c`（读写 `mstatus`/`cycle`、非法 CSR 报错）；`bench_rdcycle.c` 能读计时。
- **成本**：S（Zicsr 语义）/ S（Zicntr）。

### 3.9 Zicond / Zimop / Zcmop / Zihint\* / Ztso / Zawrs / Zicbo\*

| 族 | 现状 | 缺口与判据 |
| --- | --- | --- |
| Zicond | 缺 | `czero.eqz/czero.nez`；用于无分支 `select`，判据：`cond_select.c` 的 `objdump` 出现 `czero` |
| Zimop/Zcmop | 缺 | `mop.r.N/mop.rr.N` 是**预留编码**，编译器可以选择永不生成 → 标 `excluded` 合法（`E0398` 仅在用户显式请求时抛） |
| Zihintpause | `pause` ✓（编码 `0x0100000F` = `fence w,0`） | 与自旋锁退避路径接线 |
| Zihintntl | 缺 | `ntl.p1/ntl.pall/ntl.all`；判据：`objdump` 出现 `ntl.` |
| Ztso | 缺，且**编码错误** | 现把 `pause` 当 `fence.tso` 用；`fence.tso` 的正确编码是 `0x8330000F`，与 `pause` 不是同一条 → 必须分开 |
| Zawrs | 缺 | `wrs.nto/wrs.sto`（等待内存，WFE 语义）；判据：`objdump` |
| Zicbom | 缺 | `cbo.clean/flush/inval`；判据：`__builtin_riscv_cbo_*` |
| Zicboz | 缺 | `cbo.zero`（`memset(0)` 大块优化）；判据：`memset_bench.c` 序列 |
| Zicbop | 缺 | `prefetch.i/r/w`；判据：`__builtin_prefetch` 映射 |

- **成本**：合计 M（都是单指令 + 内建 + 门控）。

### 3.10 V（RVV 1.0 与 Zv\* 子集）

**现状**：`emit_*` 里有 40 个 `v*` 入口，但 `gen_vector_expr`（`expression_impl2.rs:211-278`）是**逐元素标量回退**：`vadd` 只是标量加，`vle8.v` 的语义由循环展开近似。也就是说"有向量指令编码器，没有向量语义"。

| 层 | 需要覆盖的内容 |
| --- | --- |
| 配置 | `vsetvli`/`vsetivli`/`vsetvl`、`vtype` 状态机（SEW/LMUL/TA/MA/vill）、`vstart`、`vl` 边界 |
| 整数 | `vadd/vsub/vrsub`（`.vv/.vx/.vi`）、`vand/vor/vxor`、`vsll/vsrl/vsra`（含 `.vi` 5-bit）、`vmul/vmulh/vmulhu/vmulhsu`、`vdiv/vdivu/vrem/vremu`、`vwmul*`（加宽）、`vmacc/vnmsac/vmadd/vnmsub`、`vsadd/vsaddu/vssub/vssubu`（饱和）、`vaadd/vaaddu/vasub/vasubu`（平均）、`vssrl/vssra`（缩放） |
| 定点 | `vnclip/vnclipu`、`vsmul`、`vssra` 的 `vxrm` 舍入 |
| 掩码 | `vmand/vmnand/vmandn/vmor/vmnor/vmorn/vmxnor`、`vcpop/vfirst`、`vmsbf/vmsif/vmsof`、`viota/vid`、`vmerge.vvm/vmv.v.*` |
| 归约 | `vredsum/vredmax/vredmin/vredand/vredor/vredxor`、`vredmaxu/vredminu`、`vwredsum/vwredsumu`、`vfredosum/vfredusum/vfredmax/vfredmin` |
| 置换 | `vslideup/vslidedown/vslide1up/vslide1down`、`vrgather/vrgatherei16`、`vcompress` |
| 内存 | `vle/vse`（`8/16/32/64`，`.v/.ff/.ei`）、`vlse/vsse`（跨步）、`vlxei/vsxei`（索引）、`vlseg/vsseg`（段）、`vsm.v/vsmc.v`（掩码存储） |
| 浮点 | `vfadd/vfsub/vfrsub/vfmul/vfdiv`、`vfmacc/vfnmacc/vfmsac/vfnmsac/vfmadd/vfnmadd/vfmsub/vfnmsub`、`vfmax/vfmin/vfsgnj{,n,x}`、`vfsqrt/vfrec7/vfrsqrt7`、`vfredosum/vfredusum/vfredmax/vfredmin`、`vfwadd/vfwmul/vfwmacc/vfnmacc…`、`vfclass/vfmv.f.s/vfmv.s.f/vfmerge.vfm` |
| Zv\* | `Zvfh`(half)、`Zvfhmin`、`Zvbb`(向量位操作)、`Zvbc`(向量 clmul)、`Zvkb`(向量密码学位操作)、`Zvamo`/`Zvlsseg` |

- **非指令层**：向量 ABI（`vtype` 由调用方设置、`v0`–`v7` 传参、`vl`/`vxsat` 状态）、`-mabi=lp64d` 下的向量聚合传参、`vsetvli` 的 `avl` 取 `-1`/`x0` 的约定、尾元素/掩码元素的 agnostic 语义（影响可重排性）。
- **门控**：`V`（含 `Zvl128b` 等最小 VLEN 声明）。
- **判据**：`vector_add.c`/`vector_memcpy.c`/`vector_float.c` 与 `gcc -march=rv64gcv` 输出比对；`objdump -d` 断言 `vsetvli` + 目标 `v*` 出现；`-march=rv64gc` 时同一源码走标量路径仍正确。
- **成本**：L。**建议单独一个里程碑**（§11 M5），不与其它族混在一个 PR。

### 3.11 特权与系统（M/S/U、CSR、trap、PMP、分页）与 H

| 项 | 现状 | 缺口 |
| --- | --- | --- |
| 特权级指令 | `mret`、`wfi`、`sfence.vma`、`ecall`、`ebreak` ✓ | `sret`、`uret`、`mnret`、`dret` |
| Trap 进入 | — | `mtvec` 直模式/向量模式入口序言、`mcause/mepc/mtval` 保存、`mstatus.MPP/MPIE` 处理 |
| 中断控制 | — | `mie/mip/mstatus.MIE`、`Sstc`（`stimecmp`）、`Smaia/Ssaia`（`aia`） |
| CSR 全表 | 6 条指令但无地址表 | 见 §3.8 |
| PMP | — | `pmpcfg*/pmpaddr*`、`Smepmp` 锁定语义 |
| 分页 | — | `satp` 模式选择、`Sv32/Sv39/Sv48`（页表遍历由硬件做，编译器侧只需 CSR 与页大小常量）、`Svpbmt`、`Svnapot`、`Svinval`（`sinval.vma/sfence.w.inval`） |
| 其它系统 | — | `Smstateen`、`Ssdbltrp`（双 trap）、`Zkr`（熵源 `seed` CSR） |
| H | 全缺 | `hlv/hsv`、`hfence.gvma/hinvvma`、`hstatus/hedeleg/hgatp/vsatp`、`H` 下 CSR 别名 |

- **定位**：这一族对"编译 Linux 用户态程序"不是必需，但对"完整支持架构规范"是必需。落地方式是 `gated`：只在 `-march` 显式声明（`s`/`h`/`smepmp`…）或用户写 `__builtin_riscv_*` / 内联汇编时生成；默认不进入普通 C 代码路径。
- **判据**：`baremetal_trap.c`（`mtvec` + `ecall` + `mret` 往返）、`pmp_config.c`、`satp_sv39.c` 在 QEMU `-bios none` 下运行；`H` 用 QEMU `-cpu rv64,h=true` 的最小范例。
- **成本**：M（指令与 CSR 表）/ L（分页与 H 的运行时验证环境）。

### 3.12 明确边界外（`excluded`，必须硬错）

| 范围 | 理由 | 落地形态 |
| --- | --- | --- |
| RV128 | 规范未定稿且无实用目标 | `-march=rv128*` → `E0398` |
| 厂商扩展 `X*`（如 `xthead*`、`xventana*`） | 无稳定规范，绑定具体核 | 未在 `isa.toml` 登记 → `E0398`（列出厂商名） |
| 草案/未批准扩展 | 语义可能变 | 同上；批准后再入表 |
| `Zimop/Zcmop` | 预留编码，编译器无需生成 | 标 `excluded`，除非用户内联汇编显式使用（走 §4.4 的 raw 白名单） |

### 3.13 总表：现状 → 目标 → 成本 → 工作项

| 族 | 现状 | 目标态 | 成本 | 工作项 | 阻塞 |
| --- | --- | --- | --- | --- | --- |
| I（RV64I） | 31/37（RV32I 基）+ 2/12（RV64 增量）；`jalr` 仅 `ret` 形态 | 全量 + 路径级可达 | M | R-ISA-1 | P0-4/5/6 |
| M | 5/13 | 13/13 + 软乘回退 | S | R-ISA-2 | P0-7 |
| A | 5 AMO + lr/sc，aq 写死 | 全 11 AMO + 序参数 + Zabha/Zacas/Zawrs | M | R-ISA-3 | P0-7 |
| F/D | 约 40 入口，rm 写死，缺 FMA/fsgnjn | 全量 + 动态 rm + NaN-box | M | R-ISA-4 | P0-5 |
| Q | 无（E0314） | soft-quad → 硬 Q | L | R-ISA-5 | P0-8 |
| Zfh/Zfa/Zfinx | 无 | 全量 | M | R-ISA-6 | R-ISA-4 |
| C | 14/约 40 | 全量 + RVC 重定位 | M | R-ISA-7 | P0-7、§7 |
| Zcb/Zcmp/Zcmt | 无 | 全量 | M | R-ISA-8 | R-ISA-7 |
| B | 无 | Zba/Zbb/Zbc/Zbs + 内建映射 | M | R-ISA-9 | — |
| Zicsr/Zifencei/Zicntr | 6 条指令 | CSR 表 + 权限模型 + 计数 | S | R-ISA-10 | R-ISA-1 |
| Zicond/Zihint\*/Ztso/Zawrs/Zicbo\* | 仅 pause（且 fence.tso 编码错） | 逐族补齐 | M | R-ISA-11 | — |
| V | 40 入口但标量回退 | RVV 1.0 全量 + 向量 ABI | L | R-ISA-12 | §6 向量 ABI |
| 特权/S/H | mret/wfi/sfence.vma | 全量（gated） | M~L | R-ISA-13 | §8 运行时 |
| 边界外 | 静默 | `E0398` | S | R-ISA-14 | — |

---

## 4. 指令层工程：让 C1/C2/C3 可机器验证

> §3 是"补什么"，本章是"怎么保证以后不再漏、不再静默"。**没有这一章，§3 补完一遍还会再漏一遍。**

### 4.1 唯一真源表：`src/codegen/shared/riscv/isa.toml`

字段设计（一行 = 一条**规范指令**，不是伪指令；伪指令单列，见 §4.4）：

```toml
[[insn]]
mnemonic   = "add"
format     = "R"                  # R/I/S/B/U/J/R4 + v* 自有格式
operands   = ["rd:gpr", "rs1:gpr", "rs2:gpr"]
required   = ["i"]                # 多扩展取"全部满足"；b 按子扩展 zba/zbb/...
opcode     = 0x33
funct3     = 0x0
funct7     = 0x00
encoder    = "emit_add"           # 或内联字段编码；二者其一
render     = "{rd}, {rs1}, {rs2}" # GAS 文本模板（§5）
status     = "encoded"            # encoded | gated | excluded
spec       = "RV unpriv 20191213 §2.4"
```

规则：

1. `status` 只允许三值；`--dump-isa-coverage --assert-total` 拒绝第四值（§0.2）。
2. `required` 是门控的唯一来源；发射器读它，不读散落的 `if riscv_has_x`。
3. `encoder` 与内联编码二选一，且必须有**单测**：编码结果 == `riscv64-linux-gnu-as` 的 `.word`（§10 L0）。
4. 别名（`jal x0, off` vs `j off`）用 `alias_of` 字段，不算第二行。
5. 规范来源 `spec` 必填，便于扩展版本升级时审计。

**oracle 取舍**（必须写进落地 PR 的说明）：

- 首选：以 `riscv-opcodes` 派生的清单为对照（数据文件入库，不引入构建依赖；**先做许可证核对**，仓库不得混入 GPL 文本）。
- 备选（许可证不清时）：手写 `isa.toml` + `scripts/riscv_isa_coverage.sh` 与 `riscv64-linux-gnu-gcc -march=... -Q --help=target`/`as --version` 的支持列表做差集审计。
- 两条路径都必须让"清单 → 编码器"是**总函数**：表里每一行都有归属状态。

### 4.2 一条数据流，三个消费者

```mermaid
flowchart LR
  A["规范清单 oracle"] --> B["isa.toml 真源表"]
  B --> C["编码器<br/>→ .text"]
  B --> D["GAS 文本渲染器<br/>→ -S"]
  B --> E["覆盖报告 / 反汇编对照"]
  C --> F["ELF -c"]
  D --> G["riscv as 回读"]
  E --> H["CI: probe / parity / qemu / 差分 gcc"]
  F --> H
  G --> H
```

关键点：**同一行数据同时喂编码与渲染**，所以"-S 说得出"与"-c 发得出"天然一致；`--dump-isa-coverage` 只是把这张表跑一遍并输出状态，不是第二套真相。

### 4.3 类型化指令表示（替换 191 处 `Insn::raw`）

```rust
enum Reg { X(u8), F(u8), V(u8) }
struct InsnRec { id: &'static IsaRow, rd: Reg, rs1: Reg, rs2: Reg, imm: i64, relocs: SmallVec<[Reloc; 1]> }
```

- `insn.rs:17-30` 的 7 个 opcode + `Insn::raw(u32)` 保留为"逃生口"，但**只允许出现在 `isa.toml` 未覆盖的测试/调试路径**，并用 CI 白名单（§4.6）锁死。
- 迁移分批，每批一个 PR：① 寄存器-立即数（`addi/andi/ori/xori/slli/srli/srai/slti/sltiu`）→ ② 载入存储 → ③ 分支跳转（含 `bltu/bgeu` 与 `jalr`）→ ④ 浮点（含 `rm` 参数）→ ⑤ 原子 → ⑥ 压缩 → ⑦ 向量。每批都跑 §10 L0/L1 门禁，任何一批不得让"未迁移路径"变成静默。
- **变长对齐**：压缩指令使 PC 不再恒定 +4，跳转偏移与重定位计算必须由 `InsnRec` 的位置 + 长度推导，不能沿用"每条 4 字节"的假设（这是现在 `jal` 偏移计算的隐含前提）。

### 4.4 伪指令全表（必须在文本层与内联汇编层一致）

| 伪指令 | 展开 | 备注 |
| --- | --- | --- |
| `nop` | `addi x0,x0,0` | 已有 |
| `li rd, imm` | `lui+addiw/addi` 或单条 | 立即数分段策略需单测覆盖 32/64 位 |
| `la rd, sym` | `auipc+addi`（medlow/medany） | 与 §7 的 `HI20/LO12` 配对 |
| `lla rd, sym` | 同上（本地） | |
| `mv rd, rs` | `addi rd,rs,0` | 已有 `c.mv` 形态 |
| `not rd, rs` | `xori rd,rs,-1` | |
| `neg rd, rs` | `sub rd,x0,rs` | 已有 |
| `seqz/snez/sltz/sgtz` | `sltiu/sltu/slt/slt` | `-O2` 常用 |
| `beqz/bnez/blez/bgez/bltz/bgtz` | 分支 + `x0` | 只有前两个有 `c.*` 形态 |
| `j off` | `jal x0,off` | |
| `jr rs` | `jalr x0,rs,0` | |
| `ret` | `jalr x0,ra,0` | 已有 |
| `call sym` / `tail sym` | `auipc+jalr`（CALL_PLT） | 见 §7 |
| `fence` 变体 / `fence.tso` | 原指令 | `fence.tso` 编码必须独立（§3.9） |
| `rdcycle/rdtime/rdinstret` | `csrrs` | RV32 的 `*h` 组合 |

**判据**：`tests/fixtures/asm/pseudo_*.c` 的 `-S` 输出经 `riscv64-linux-gnu-as` 汇编回读，字节与 `-c` 一致（§10 L1）；`asm_source.rs:395-408` 的 `known_mnemonics` 从该表生成，不再手写 12 条。

### 4.5 立即数修饰符与重定位配对

| 修饰符 | 重定位 | 配对规则 |
| --- | --- | --- |
| `%hi(sym)` / `%lo(sym)` | `HI20` / `LO12_I`+`LO12_S` | 绝对寻址（`medlow`） |
| `%pcrel_hi` / `%pcrel_lo(.L)` | `PCREL_HI20` / `PCREL_LO12_*` | LO12 必须指向 `auipc` 处 `.L` 标签（P0-3） |
| `%tprel_hi` / `%tprel_lo` / `%tprel_add` | `TPREL_HI20/LO12/ADD` | Local-Exec |
| `%tls_ie_pcrel_hi` | `TLS_IE_PCREL_HI20` | Initial-Exec |
| `%tls_gd_pcrel_hi` | `TLS_GD_PCREL_HI20` | Global-Dynamic |
| `%got_pcrel_hi` | `GOT_HI20` | PIC 数据访问 |

**判据**：每个修饰符至少一条 `-S` + `as` 往返用例；`readelf -r` 的节归属与类型逐条断言。

### 4.6 `RawU32` 收敛与 CI 白名单

- 目标：`RawU32` 只允许出现在 `isa.toml` 标注 `excluded` 的预留编码（`mop.*`/`cm.jt` 等）与测试代码里。
- 门禁：`grep -rn 'Insn::raw' src/codegen/riscv64 | wc -l` 必须 **单调下降** 并落在一个 `scripts/riscv_raw_allowlist.txt` 白名单里（白名单只允许删、不允许增；新增需 PR 说明）。当前基线 **191**。

### 4.7 覆盖报告：`--dump-isa-coverage`

```text
$ dcc --target riscv64-unknown-linux-gnu --dump-isa-coverage --march=rv64gc
mnemonic  ext      status    encoder        consumers          spec
add       i        encoded   emit_add       codegen,text       RV20191213§2.4
addw      i        encoded   emit_addw      codegen,text       ...
sh1add    zba      gated     emit_sh1add    codegen            ...
vadd.vv   v        gated     emit_vadd_vv   (text-only)        ...
mop.r.0   zimop    excluded  -              -                  ...
```

- 输出 TSV/JSON 两种；`docs/riscv-isa-coverage.generated.md` 由脚本生成（**禁止手改**，与 `backend_feature_matrix.md` 的 GENERATED 块同一纪律）。
- `consumers` 列区分 `codegen`（ISel 会生成）与 `text-only`（仅 `-S`/内联汇编可达）。§1.3 的"`lbu` 有编码器但路径不用"正是靠这一列暴露。
- CI 断言：所有 `required` 非空的扩展族在 `-march=rv64gc` 下 `encoded` 或 `gated`；`excluded` 必须带 `E0398`。

### 4.8 性能与回归判据（写进门禁）

1. **单遍发射**：RVC 选择仍在发射点内联决策，不引入"先发 4 字节再压缩"的二次扫描。
2. **查表 O(1)**：`isa.toml` 编译期生成为 `match`/静态 `phf` 风格表，运行期不做字符串解析（内联汇编解析除外，那是冷路径）。
3. **编译时间不退化**：`tests/fixtures/corpus` 的 `-c` 墙钟时间在 ±10% 内（对比基线记录）。
4. **字节零漂移**：未涉及目标（x86_64/aarch64/mips64）的 `-c` 产物 sha256 必须与改造前一致；由 `scripts/checks/reproducible_output.sh` 覆盖。

---

## 5. 汇编与文本层（`-S`、inline asm、parity）

### 5.1 现状

- `-S` 是**假的**：`codegen/output.rs:29-77` 的 `build_asm_output` 只发 `.globl f` + `f:` + 内联 asm 原文 + `# IR lowering, N bytes` + `ret`，与 `-c` 的真实字节无关。
- `scripts/checks/asm_text_parity.sh:53-57` 明确记录这一现状，并把默认 `ARCHES` 收窄为 x86_64 —— 也就是说 RISC-V 的"文本 == 字节"从来没被验证过。
- inline asm 只认 12 条助记符（`mini_asm.rs:672-772`、`asm_source.rs:395-408`），`mov %1,%0` 这类模板直接 `E0311`。

### 5.2 目标形态：`-S` 由 `InsnRec` 反渲染

```gas
        .text
        .section .rodata.str1.1,"aMS",@progbits,1
.L.str1: .asciz "hi %d\n"
        .globl  main
        .type   main,@function
        .p2align 2
main:
        .cfi_startproc
        addi    sp,sp,-16          # 帧
        .cfi_def_cfa_offset 16
        sd      ra,8(sp)
        .cfi_offset ra,-8
        auipc   a0,%pcrel_hi(.L.str1)
        addi    a0,a0,%pcrel_lo(.L.str1)   # LO12 指向 auipc 处的 .L 标签
        call    printf@plt
        li      a0,0
        ld      ra,8(sp)
        addi    sp,sp,16
        .cfi_def_cfa_offset 0
        ret
        .cfi_endproc
        .size   main, .-main
```

要求：

1. **PC 相关**：变长指令（RVC）下 `.p2align` 与 `.size` 必须由实际字节长度算出，不能按 4 字节/条推算。
2. **重定位修饰符**：`%pcrel_hi/%pcrel_lo/%tprel_*` 由 `InsnRec.relocs` 直接映射（§4.5），不允许文本层再猜。
3. **指令选择一致性**：`-S` 必须是 `-c` 的**同一份指令流**的文本化，不是"重新选一次指令"。因此 `-S` 走与 `-c` 完全相同的发射路径，只是末尾把 `InsnRec` 渲染成文本。
4. **注解保留**：源码级注释（`# 帧`、`# IR lowering`）只作行尾注释，不得改变语义。
5. **`--asm-fallback=gas`**：对交叉后端要**真调** `<triple>-as` 把文本汇成 `.o`，缺交叉 as 即门禁空跑（`consistency.yml:138-142` 的立场），脚本必须显式失败而不是跳过。

### 5.3 directive 覆盖清单

| 类别 | 必须有 |
| --- | --- |
| 段 | `.text`、`.data`、`.bss`、`.rodata`、`.section .rodata.str1.1,"aMS",@progbits,1`、`.tdata`、`.tbss` |
| 符号 | `.globl`、`.local`、`.type`、`.size`、`.weak`、`.hidden`、`.protected`、`.set` |
| 对齐 | `.align`、`.p2align`、`.balign` |
| 功能 | `.option push/pop`、`.option rvc/norvc`、`.option norelax`、`.option arch,+zbb`、`.attribute arch,"rv64gc"`、`.attribute stack_align,16` |
| 调试 | `.file`、`.loc`、`.cfi_*`（与 §8 的 unwinding 同步） |
| 其它 | `.variant_cc`（自定义调用约定，不实现则硬错）、`.insn`（预留编码逃生口，仅 raw 白名单） |

### 5.4 inline asm：从 12 条扩到全量

现状：`asm_engine.rs` + `asm_constraints.rs`（已有 `riscv64_reg_pool`）负责约束解析与寄存器分配，但助记符表是手写 12 条。目标：

- 编码走 §4.1 的 `isa.toml`（同一张表），解析失败才 `E0311`。
- 支持 `%[name]` 命名操作数、`%0` 位置操作数、`{...}` 修饰符（如 `%hi(%[sym])`）。
- clobber 列表与 `riscv64_reg_pool` 联动（不得分配被 clobber 的寄存器）。
- 支持 `.option push/pop` 与 `.option arch` 包裹的临时扩展（例如在 `-march=rv64gc` 里内联 `cbo.zero`）。
- 判据：`asm_partial.c`（`mov %1,%0`）、`asm_full.c`（多操作数 + 内存约束 + clobber）、`asm_ext.c`（`.option arch`）三档；`E0311` 只允许出现在"真不存在的助记符"上。

### 5.5 判据与门禁

| 层 | 判据 | 命令 |
| --- | --- | --- |
| L1a 文本往返 | `-S` → `riscv64-linux-gnu-as` → `.o` 与 `-c` 的 `.o` 在 `.text` 段**逐字节相等** | `scripts/checks/asm_text_parity.sh --arch riscv64` |
| L1b 反汇编对照 | `objdump -d` 两边一致（含伪指令展开） | 同上 |
| L1c directive | `.option arch` 增加扩展后 `readelf -A` 的 arch 串随之变化 | 同上 |
| L1d 失败即红 | 缺 `riscv64-linux-gnu-as` / 文本不可汇编 → 非零退出，不空跑 | 脚本内显式检查 |

**扩容要求**：`asm_text_parity.sh` 的 `ARCHES` 加入 `riscv64`（现状只跑 x86_64），并在 CI 里与 `consistency.yml` 的"交叉 binutils 必须装齐"保持一致。落地前该门禁允许标记 `xfail`，但必须在 §11 的里程碑里列出"解除 xfail 的判据"。

---

## 6. psABI 层：8 种 ABI × 6 个维度

> psABI 是"能运行"的根。P0-5 只修了最致命的传参错误；本章要求把 ABI 做成**参数化**的，而不是在 riscv64 里再写死一套。

### 6.1 ABI 矩阵

| ABI | XLEN | 浮点传参 | `long double` | 寄存器组 | 备注 |
| --- | --- | --- | --- | --- | --- |
| `ilp32` | 32 | 软浮点（无 fa） | 16B / align 16 | x0–x31 | 32 位整数/指针 |
| `ilp32f` | 32 | `float` 走 `fa0–fa7` | 16B | x + f | 只有 single 硬浮点 |
| `ilp32d` | 32 | `float`/`double` 走 `fa` | 16B | x + f | double 硬浮点 |
| `ilp32e` | 32 | 软浮点 | 16B（对齐受 4 字节栈对齐约束，待实测） | **x0–x15** | RVE 专用，栈 4 字节对齐 |
| `lp64` | 64 | 软浮点 | 16B（quad，软实现） | x | 默认 Linux 发行版之外的基线 |
| `lp64f` | 64 | `float` 走 `fa` | 16B | x + f | 少见但有定义 |
| `lp64d` | 64 | `float`/`double` 走 `fa` | 16B（quad） | x + f | **主目标**（riscv64-linux-gnu 默认） |
| `lp64q` | 64 | 含 128-bit 浮点走 `fa` | 16B（硬 quad） | x + f | 需要 `Q` |

`-mabi` 与 `-march` 的**双向校验**（违反即 `E0316`）：

- `ilp32f/lp64f` 需要 `f`；`ilp32d/lp64d` 需要 `d`；`lp64q` 需要 `q`。
- `ilp32e` 需要 `rv32e/rv32i`，且与任何 FP 传参组合都非法。
- 反向：`-march` 含 `d` 但 `-mabi=lp64` 是**合法**的（ABI 决定传参，march 决定可用指令），但浮点返回值必须走软浮点约定——这条最容易写错，必须有单测。

### 6.2 传参规则（caller 与 callee 共用同一份 layout）

| 情形 | 规则 |
| --- | --- |
| 标量 ≤ XLEN | 整数/指针 → `a0..a7`；浮点 → `fa0..fa7`（ABI 允许时）；各自**独立计数** |
| 2×XLEN 标量 | 2 个 GP（`a` 对）或 2 个 FP（`fa` 对，仅 D/Q ABI） |
| 聚合 ≤ 2×XLEN | 按字段拆分进寄存器；若字段混合 int/float，**按 2×XLEN 规则整体进 GP**（psABI：只有"纯浮点字段"才走 `fa`） |
| 聚合 > 2×XLEN | 调用方分配内存，传**指针**（不复制到栈上再传值） |
| 对齐 | 2×XLEN 对齐（`align 16` 的聚合即使 ≤2×XLEN 也不进寄存器） |
| 栈参数 | 从 `sp+0` 起按自然对齐放置，callee 用正偏移读；第 9 个起的整数/浮点都走栈 |
| varargs | 有名参数照常；可变部分按 `gp_offset/fp_offset` 取；`va_start` 保存全部 8+8 个寄存器到 128B 区（`special` 现已有 `va_save_area` 雏形，需按 psABI 校准） |
| `long double` | 16B、align 16；传参按 2×XLEN（软 quad 时 2 个 GP） |
| `__int128` | 2×XLEN，2 个 GP |
| 向量（RVV ABI） | `v0–v7` 传参、`v8–v23` 保留、`v24–v31` 临时；`vtype` 由 caller 设、callee 不假设；`vl`/`vxsat`/`vxrm` 按 ABI 保存 |

### 6.3 返回值

- 整数：`a0`（+`a1` 用于 2×XLEN）。
- 浮点：`fa0`（+`fa1`）。
- 聚合 ≤2×XLEN：`a0/a1`；**纯浮点字段**的聚合走 `fa0/fa1`。
- 聚合 >2×XLEN：`sret` —— 调用方传隐藏指针在 `a0`，callee 返回时 `a0` 仍为该指针。
- `long double`：软 quad 走 `a0/a1`，硬 Q 走 `fa0/fa1`。

### 6.4 栈帧与 CFI

- 16 字节对齐（`ilp32e` 为 4）；**无 red zone**（信号处理会踩）。
- 帧布局：`ra` 与 `s0` 在帧顶；`s0` 作 frame pointer（`-fno-omit-frame-pointer` 时）；动态 `alloca` 走 `s0` 相对寻址。
- CFI：`.cfi_startproc` / `.cfi_def_cfa sp,<帧长>` / `.cfi_offset ra,-8` / `.cfi_endproc`；与 §8 的 `.eh_frame` 生成共用同一份帧描述，**不允许两处各写一套**。
- `-fstack-protector`：canary 从 `tp` 相对偏移读（`__stack_chk_guard` 走 TLS），当前 canary 重定位也落错节（P0-3 同源）。

### 6.5 `e_flags` 与 `.riscv.attributes`

| 字段 | 位/值 | 现状 |
| --- | --- | --- |
| `EF_RISCV_RVC` | `0x0001` | 由 `-march` 含 `c` 决定（当前推导存在但与实际指令不符，见 P0-7） |
| `EF_RISCV_FLOAT_ABI` | `[3:2]`：0=soft、2=single、3=double、4=quad | 当前只由 f/d 推 0/2/3，**不分 `lp64q`、不分 ilp32/lp64** |
| `EF_RISCV_RVE` | `0x0008` | 未实现 |
| `EF_RISCV_TSO` | `0x0010` | 未实现 |

`.riscv.attributes` 必填 tag：`Tag_RISCV_stack_align(4)`、`Tag_RISCV_arch(5)`、`Tag_RISCV_unaligned_access(6)`、`Tag_RISCV_priv_spec(8)/priv_spec_minor(9)/priv_spec_revision(10)`、`Tag_RISCV_atomic_abi(11)`、`Tag_RISCV_x3_reg_usage(13)`。现状 `elf_attributes.rs:74-152` 只有 stack_align 与 arch 两个，且 `apply_march` 丢多字母扩展（`target.rs:592-604`），导致 arch 串不完整。

### 6.6 判据

| 用例 | 期望 |
| --- | --- |
| `abi_scalars.c` | 12 个 int + 12 个 double 混合传参，与 gcc 交叉链接后结果一致 |
| `abi_aggregates.c` | `{int,int}`（1×XLEN）、`{double,double}`（2×XLEN 纯浮点）、`{int,double}`（混合）、`{char[24]}`（>2×XLEN 走引用）、`align(16)` 聚合 |
| `abi_sret.c` | 返回 3×XLEN 结构体，断言用隐藏指针而非栈拷贝 |
| `abi_varargs.c` | `printf` 混合 20 个实参；`va_copy`；`long double` 变参 |
| `abi_ldouble.c` | `sizeof==16`、`_Alignof==16`、传参/返回/数组 |
| `abi_e_flags.sh` | 8 种 `-mabi` × `readelf -h` 的 `Flags` 与预期位逐一比对；`readelf -A` 的 arch 串与 `-march` 一致 |
| `abi_mismatch.sh` | `-mabi=lp64d -march=rv64i` 必须 `E0316` |

---

## 7. 重定位与链接层

### 7.1 现状

- **写者**：`build_elf_rel_riscv64`（`shared/elf.rs:812-832`）→ `build_elf_rel_generic`（`elf.rs:835-1100`）。只产 `.text/.rodata/.symtab/.strtab/.shstrtab/.rela.text/.rela.rodata` + extra + comdat + note；**没有** `.data/.bss/.tdata/.tbss`，因此也谈不上 `.rela.data/.rela.tdata`。
- **常量**：`elf.rs:234-275` 已把 `R_RISCV_{32,64,32_PCREL,JAL,BRANCH,CALL,CALL_PLT,PCREL_HI20,PCREL_LO12_I/S,HI20,LO12_I/S,TPREL*,TLS_*,TLSDESC_*,ALIGN,RELAX,SET/SUB*,RVC_*}` 定义齐了。
- **内置链接器**：`src/link/relocate.rs:53-59,775-1010` 已实现 RISC-V 大部分静态重定位；**缺** PLT/GOT、动态符号、`RELAX/ALIGN` 的实际松弛、`TLS_DESC`。
- **RELAX**：全仓未见 `R_RISCV_RELAX` 的发射或消费；也就是说产物里没有 relaxation 信息，链接期的 `auipc+addi → addi` 等优化不可用（功能不受损，但代码尺寸与 `-mrelax` 语义不成立）。

### 7.2 必须覆盖的 `R_RISCV_*`（按用途分组）

| 组 | 类型 | 触发来源 |
| --- | --- | --- |
| 绝对 | `R_RISCV_32`、`R_RISCV_64`、`R_RISCV_32_PCREL` | 数据段指针、`.eh_frame`、`.debug_*` |
| 高位/低位 | `HI20`、`LO12_I`、`LO12_S` | `%hi/%lo`（`medlow` 绝对寻址） |
| PC 相对 | `PCREL_HI20`、`PCREL_LO12_I`、`PCREL_LO12_S` | `%pcrel_hi/%pcrel_lo`（全局取址、canary） |
| 分支 | `BRANCH`、`JAL` | `beq/bne/blt/bge/bltu/bgeu`、`j` |
| 调用 | `CALL`、`CALL_PLT` | 跨 TU 调用（§7.3） |
| 压缩 | `RVC_BRANCH`、`RVC_JUMP`、`RVC_LUI` | `c.beqz/c.j/c.lui`（偏移/立即数截断） |
| TLS | `TPREL_HI20/LO12/ADD`、`TLS_IE_PCREL_HI20`、`TLS_GD_PCREL_HI20`、`TLS_DTPREL_*`、`TLS_TPREL*`、`TLSDESC_*` | 五种 TLS 模型（§7.5） |
| GOT/PLT | `GOT_HI20`（RISC-V 没有 `PLT32`；PLT 一律走 `CALL_PLT`） | PIC/PIE/shared |
| 松弛 | `RELAX`、`ALIGN` | `-mrelax` 与 `.option norelax` |
| 集合 | `SET6/8/16/32`、`SUB6/8/16/32` | 差分调试信息、`--gc-sections` 的边界 |
| 其它 | `R_RISCV_ADD*/SUB*` | DWARF 跨节引用 |

### 7.3 调用重定位：`CALL` vs `CALL_PLT`

- 现状 `emit_jal_to` 用 `R_RISCV_JAL`（`emit/expr/binary2.rs:147-165`）：只适合 ±1MB 内的同段跳转。
- 目标：函数调用一律 `auipc ra,%pcrel_hi(sym)` + `jalr ra,ra,%pcrel_lo(sym)`，重定位用 `R_RISCV_CALL_PLT`；`-fno-plt` 时才用 `CALL`（直接绑定）。
- 理由：`JAL` 的 ±1MB 范围在真实程序里经常不够；`CALL_PLT` 是 psABI 给"跨 TU/动态"的标准形态，且 `R_RISCV_RELAX` 可在最终链接时把它收缩成单条 `jal`。
- 判据：`readelf -r` 断言的 `CALL_PLT` 出现；`-mrelax` 链接后 `objdump` 里近调用被收缩为 `jal`；超 1MB 用例（`big_call.c`）链接不报 `relocation truncated`。

### 7.4 relaxation 与对齐

- `R_RISCV_RELAX` 挂在"可松弛对"的第二条上（`auipc+addi/ld/jalr` 成对）；`R_RISCV_ALIGN` 标记需要保持对齐的填充。
- **原子性**：`auipc` 与它的低位指令**必须相邻**，中间不得插入标签或压缩指令，否则链接器拒绝松弛（`riscv64-linux-gnu-ld` 会报 `dangerous relocation`）。
- **禁用**：`-mno-relax` 时不发 `RELAX`；`.option norelax` 区内不发。
- 判据：`-mrelax` 与 `-mno-relax` 产物尺寸差 ≥ 阈值；`readelf -r` 中 `RELAX` 成对出现；`.option norelax` 段内无 `RELAX`。

### 7.5 TLS 五种模型

| 模型 | 序列 | 适用 |
| --- | --- | --- |
| Local-Exec（LE） | `auipc/addi rd,%tprel_hi/lo(sym)` + `add rd,rd,tp` | 可执行文件内的 `__thread` |
| Initial-Exec（IE） | `auipc rd,%tls_ie_pcrel_hi(sym)` + `ld rd,%tls_ie_pcrel_lo` + `add rd,rd,tp` | 主程序 + 少量共享库 |
| Global-Dynamic（GD） | `auipc a0,%tls_gd_pcrel_hi` + `addi a0` + `call __tls_get_addr` | 共享库默认 |
| Local-Dynamic（LD） | 先 `__tls_get_addr(&tls_index)` 再按 `DTPREL` 偏移 | dlopen 的模块内变量 |
| TLSDESC | `auipc/addi` 取 desc + `ld` + `jalr` | 延迟绑定（可选） |

现状：`special/tls.rs:14-53` 有三套序列且 `emit/expr/unary.rs:11-13` 已接线，但**没有 `.tdata/.tbss` 节**、符号是 `STT_OBJECT` 指向 `.rodata`、LE 的小偏移分支 `addi a0,tp,imm` 未做符号扩展且判据不含负偏移。
判据：`__thread int x=1;` 在 `readelf -s` 中为 `TLS` 类型且 `st_value` 为节内偏移；`readelf -S` 含 `.tdata/.tbss`；QEMU 运行 `x` 可读可写；IE/GD/LD 三档各一条用例。

### 7.6 内置链接器缺口与对照

| 缺口 | 说明 | 判据 |
| --- | --- | --- |
| `.plt/.got` 生成 | RISC-V 的动态链接需要 `auipc+ld` 走 GOT，`call` 走 PLT；`relocate.rs` 目前只做静态 | `-shared` 产物被 `riscv64-linux-gnu-ld.so` 加载 |
| `RELAX/ALIGN` 消费 | 松弛逻辑未实现（不影响功能，影响尺寸与 `-mrelax` 语义） | `-mrelax` 后尺寸下降 |
| `TLS_DESC` | 未实现 | TLSDESC 用例 |
| `SET/SUB` | 未实现（影响 `--gc-sections` 与差分 DWARF） | `-ffunction-sections --gc-sections` |
| `.eh_frame` 的 `32_PCREL` | 依赖 §8 先产出该节 | `readelf -r .rela.eh_frame` |

对照口径：每个用例同时用**内置链接器**与 `riscv64-linux-gnu-ld` 链接，要求"内置链接器成功 ⇒ 两者产物在 QEMU 上行为一致"；内置链接器失败时**必须报错**而不是产出半成品（C3）。

---

## 8. 运行时与目标层

> "支持一个架构"在编译器侧的完整含义：产物能被目标运行时接住。以下按依赖顺序列。

### 8.1 启动代码与系统调用

- `_start`/`crt0`：`sp` 对齐、`argc/argv/envp` 解包、`__libc_start_main` 或裸机直通 `main`、`exit` 兜底。
- Linux syscall ABI：`a7` = EID、`a0–a5` = 参数、返回值 `a0`、错误在 `-4095..-1`。
- 裸机：`-nostdlib` 时提供最小 `_start`（`la sp, _stack_top`、`call main`、`ecall` 退出）。
- 判据：`hello_start.c` 在 QEMU user 与 `-bios none` 两种模式下都能跑。

### 8.2 TLS 初始化

- `__tls_get_addr` 调用约定、`tls_index` 结构、静态 TLS（可执行文件）与动态 TLS（DTV）两条路径。
- `__libc_setup_tls` 依赖的 `PT_TLS` 段必须由链接器从 `.tdata/.tbss` 生成（依赖 P0-1）。
- 判据：`tls_le.c`/`tls_ie.c`/`tls_gd.c` 三档；`readelf -l` 有 `TLS` 段。

### 8.3 init/fini array

- `.init_array/.fini_array/.preinit_array` 节的生成与排序（`__attribute__((constructor))`）。
- 判据：构造/析构函数按优先级（`constructor(101..65535)`）执行；`readelf -S` 有对应节。

### 8.4 异常/栈展开

- `.eh_frame`（`build_eh_frame_with_arch(&frames, ArchKind::RiscV64)`，`src/debug.rs` 已有该 arch 的测试）＋ `.rela.eh_frame`（`R_RISCV_32_PCREL`）。
- CFI 与 §6.4 的帧描述同源；`-fasynchronous-unwind-tables` 默认开。
- personality/`_Unwind_*`：C 侧只需 `__gcc_personality_v0` 的干净栈；C++ 异常另属 `cpp_abi_eh` 口径。
- 判据：`backtrace.c`（`_Unwind_Backtrace` 或 `backtrace(3)`）能打印 ≥3 帧；`readelf -S` 有 `.eh_frame`；`readelf -r` 的 `.rela.eh_frame` 为 `32_PCREL`。

### 8.5 sanitizer 与加固

| 特性 | 依赖 | 说明 |
| --- | --- | --- |
| `-fstack-protector*` | `ControlFlow`（P0-9）、TLS canary（P0-3/§7.5） | canary 从 `tp` 相对读 |
| `-fsanitize=address` | 影子内存布局（Sv39 → shadow offset）、`ControlFlow` 插桩 | RISC-V 的 ASAN 影子映射需与运行时库一致 |
| `-fsanitize=undefined` | `ControlFlow` | 溢出/移位/对齐检查 |
| `-fsanitize=memory/thread` | 更重的插桩 + 运行时 | 与 x86_64 口径对齐即可 |

判据：每条 sanitizer 一档 fixtures，期望"有缺陷用例报、干净用例不报"。

### 8.6 LTO / PGO / 覆盖率 / ftrace

- LTO：bitcode 嵌入与跨 TU 优化（`-flto`）——RISC-V 与宿主共用同一 IR，但需要确认 `target` 相关属性（`march`/`mabi`）参与 LTO 一致性校验，不一致即报错。
- PGO/覆盖率：`__llvm_profile_*` 等价运行时或 `gcov` 兼容（`-fprofile-arcs`）。
- ftrace/mcount：`-pg` 的 `mcount` 调用点与帧序言。
- 判据：`-flto` 两 TU 交叉内联后行为不变；`-fprofile-arcs` 产物可被 `gcov` 解析（或自家 tool 解析）；`-pg` 输出调用计数。

### 8.7 目标三元组与模式差异

| 目标 | 关键差异 |
| --- | --- |
| `riscv64-unknown-linux-gnu` | 动态链接、`lp64d`、`medany`、TLS GD |
| `riscv64-unknown-elf` | 裸机、`-nostdlib`、`medany`、无动态 |
| `riscv32-unknown-elf` | XLEN=32、`ilp32`、RVE 可选、`-mcmodel=medany` |
| 内核（`-ffreestanding -mcmodel=medany`） | 无 red zone、`-mstrict-align`、`-mno-relax`（早期引导）、`-mno-fpu` |

判据：每个 target 一条 smoke（编译 → 链接 → QEMU/裸机运行）。

---

## 9. riscv32 / riscv32e 后端

### 9.1 现状与注册点

| 位置 | 现状 |
| --- | --- |
| `cli.rs:589-597` | `has_backend()` 对 `RiscV32` 返回 `false` |
| `registry.rs:181` | `Arch::RiscV32 => None` |
| `expression_impl.rs` 等 | 走 `E0399`（"riscv32 未支持"） |
| `backend_features.sh` | `map_triple` 已含 `riscv32-unknown-elf`（探针侧已就绪） |
| `torture_test.sh:113-117` | 已有 riscv32 triple 映射 |
| `shared/elf.rs:2453` | `build_elf32_rel_generic` 已在 arm/mips32 使用，可复用 |
| `debug::debug_abs_reloc_type` | 已给 `R_RISCV_32` |

### 9.2 参数化而不是复制

把 `src/codegen/riscv64/` 参数化为 `src/codegen/riscv/`（目录改名 + 类型参数），新增：

```rust
enum Xlen { Rv32, Rv64 }
enum Abi  { Ilp32, Ilp32f, Ilp32d, Ilp32e, Lp64, Lp64f, Lp64d, Lp64q }
```

需要按 XLEN 分叉的点（逐一列出，避免遗漏）：

| 点 | RV32 | RV64 |
| --- | --- | --- |
| 栈槽/寄存器宽度 | 4 字节（`sw/lw`） | 8 字节（`sd/ld`） |
| 帧对齐 | 4（`ilp32e`）/8 | 16 |
| 64-bit 运算 | 成对 `add/adc`（`add+ sltu + add` 序列） | 原生 |
| `long`/指针 | 4 字节 | 8 字节 |
| varargs | `gp_offset` 为 4 字节单位、fp 区 4 字节 | 8 字节 |
| TLS | `tprel` 32 位 | 64 位 |
| 重定位 | `R_RISCV_32` 为主 | `R_RISCV_64` |
| 压缩 | `c.jal` 可用 | `c.addiw/c.ld/c.sd` 可用 |
| `fence.i`/CSR | 相同 | 相同 |

### 9.3 ELF32 写出

- 复用 `build_elf32_rel_generic`（`elf.rs:2453`），`EM_RISCV = 243`，`e_flags` 的 ABI 位与 §6.5 同一套推导。
- `.riscv.attributes` 的 `Tag_RISCV_arch` 串为 `rv32...`，`Tag_RISCV_stack_align` 为 16 或 4（`ilp32e`）。
- 判据：`readelf -h` 显示 `ELF32` + `Flags` 正确；`readelf -A` 的 arch 为 `rv32`；`file` 识别为 RISC-V 32-bit。

### 9.4 RV32E

- 寄存器只到 `x15`；`ilp32e` ABI 下传参只用 `a0–a5`、栈 4 字节对齐。
- 判据：`-march=rv32e -mabi=ilp32e` 编出的 `objdump` 不出现 `x16–x31`。

### 9.5 注册必须与探针/门禁同批

riscv32 一旦 `has_backend()=true`：

1. `consistency.yml:190-199` 会要求 riscv32 的 `-c` 产物可被宿主 binutils 解析；
2. `registry_backend_list_is_consistent` 要求 `backend_for(RiscV32)` 存在；
3. 探针脚本的 `map_triple` 与 `docs/reference/backend_feature_matrix.md` 的 riscv32 列必须同步；
4. `scripts/checks/reproducible_output.sh` 的 `ARCHES`、`torture_test.sh` 的 triple 映射酌情加入。

因此 §9 的 PR 必须是"注册 + 探针 + 矩阵 + ARCHES"四件套，不允许只开注册。

### 9.6 判据

- `make check-target TARGET=riscv32-unknown-elf` 通过（编译 → 链接 → QEMU）。
- 与 `riscv32-unknown-elf-gcc` 的差分用例（整数/结构体/varargs）一致。
- `-march=rv32i` 下无 `c.*`/`f*`/`a*`/`m*` 字节（C2 门控）。

---

## 10. 验证体系（分层，逐层可判红）

> 单层验证都能造假：只做 L0 会"编码对、语义错"；只做 L4 会"跑通一个用例就以为全对"。以下七层必须同时存在，且**下层红则上层结论作废**。

| 层 | 名称 | 做什么 | 判红条件 | 现状 |
| --- | --- | --- | --- | --- |
| **L0** | 编码冻结 | `isa.toml` 每行编码 → 与 `riscv64-linux-gnu-as` 的 `.word` 逐字节比对 | 任一不一致 | 无 |
| **L1** | 文本往返 | `-S` → `as` → `.o` 与 `-c` 的 `.text` 逐字节相等；`objdump -d` 一致 | 不一致或脚本空跑 | 仅 x86_64（`asm_text_parity.sh:53-57`） |
| **L2** | IR / 覆盖契约 | `--dump-isa-coverage --assert-total`（无第四态）；`--dump-ir-coverage`（每个 `ExprKind` 在每个后端显式归属） | 出现 `unknown`/空值/落 catch-all | 无 |
| **L3** | 产物结构 | `readelf -S/-r/-s/-A/-h` 断言节、重定位节归属、符号类型、`e_flags`、attributes | 任一不符 | 探针部分覆盖（节名/UND/文本） |
| **L4** | **运行**（关键） | QEMU user 模式：`qemu-riscv64 -L <sysroot> ./a.out`；裸机：`qemu-system-riscv64 -machine virt -bios none` | 退出码/输出不符 | **完全缺失** |
| **L5** | ISA 一致性 | 与 `riscv-arch-test`/`riscv-tests` 一类套件对齐（至少 I/M/A/F/D/C 的 `p` 与 `v` 测试） | 任一失败 | 无 |
| **L6** | 差分 / 压力 | 与 `riscv64-linux-gnu-gcc` 逐用例差分；`torture_test.sh` 跑 riscv；随机表达式 fuzz | 出现差异且非已知 UB | torture 有 triple 映射但未接 riscv |

### 10.1 L4 运行矩阵（最小集）

| 维度 | 取值 |
| --- | --- |
| XLEN | rv32、rv64 |
| 浮点 | soft（`lp64`/`ilp32`）、`f`、`d`、`q`（后两项随 §3.4/§3.5 落地） |
| 扩展 | `rv64i`、`rv64gc`、`rv64gcv`、`rv32i`、`rv32imc`、`rv32e` |
| 语言特性 | 整数/浮点/聚合/varargs/long double/TLS/原子/异常展开/向量 |
| 运行环境 | QEMU user（Linux ABI）＋ QEMU system（裸机最小） |

每个格子一条 smoke，用例来自 `tests/fixtures/` 的既有 C 用例，**不新造语料**（避免"验证自己写的玩具"）。

### 10.2 与现有门禁的接线

| 现有门禁 | 本方案的增量 |
| --- | --- |
| `scripts/checks/backend_features.sh` | 新能力必须加 fixture 与判据（`Tls→.tdata,.tbss`；`CfiUnwind→.eh_frame`；`Dwarf→.debug_*`；`CoreCall→UND`；`LongDouble→运行输出`，从 `text_nonempty` 升级） |
| `scripts/checks/asm_text_parity.sh` | `ARCHES` 加 `riscv64`（解除 `:53-57` 的收窄） |
| `scripts/checks/reproducible_output.sh` | 加入 rv64 的 `-c` 产物 sha256 基线；riscv32 注册后同步 |
| `scripts/upstream/torture_test.sh` | 接 riscv64/riscv32 的交叉链接 + QEMU 运行 |
| `docs/reference/backend_feature_matrix.md` | 新增/升级的能力行；GENERATED 块由脚本重生，**禁止手改** |
| `consistency.yml` | 交叉 binutils 装齐（`riscv64-linux-gnu-*`、`qemu-user`）；缺依赖即失败，不空跑 |

### 10.3 并发与资源纪律（必须写进脚本）

- **复用机器锁**：`/tmp/dcc-suite-gate.lock`（`check_sqlite_suite.sh:97-105`）与 lua 套件共用。RISC-V 的 QEMU 多档矩阵属重负载，必须 `flock` 同一把锁后再跑，否则会把 sqlite 的 wall-clock 敏感用例（`recoverfault/timeout/sortfault`）挤成 `HANG`/`INCOMPLETE`，制造假红。
- **不换二进制**：套件运行期间不得重编 `target/release/dcc`（`check_sqlite_suite.sh:187-189` 用 sha256 作证据）。
- **内存预算**：本机 7.6G，sqlite 单 TU 峰值 2.7G；QEMU 矩阵要限制并行度（默认 `-j2`），并提供 `QEMU_JOBS` 覆盖。

---

## 11. 里程碑、依赖与风险

### 11.1 里程碑

| 里程碑 | 范围 | 出口判据 | 规模 |
| --- | --- | --- | --- |
| **M0 地基** | P0-1/2/3/4（数据节、初始化、重定位节、间接调用） | L3 的节/重定位断言全绿；QEMU 能跑"全局可写 + 指针初值 + 函数指针"三条 | M |
| **M1 ABI** | P0-5/6/8 + §6 | L4 的 `abi_*.c` 与 gcc 一致；`variadic_abi.c` 通过 | L |
| **M2 指令层** | §4（`isa.toml`、类型化 `Insn`、伪指令、修饰符、覆盖报告） | L0 + L2 全绿；`RawU32` 白名单单调下降 | L |
| **M3 文本层** | §5 | L1 全绿（parity 加 riscv64） | M |
| **M4 ISA 补齐 A 档** | §3.1/3.2/3.3/3.4/3.6/3.7/3.8/3.9（I/M/A/F/D/C/B/Zicsr/Zicond…） | 各族 `encoded`；`-march` 门控矩阵全绿（E0316） | L |
| **M5 ISA 补齐 B 档** | §3.5（Q/Zfh/Zfa）+ §3.10（RVV） | L5 向量/浮点一致性通过；向量 ABI 用例 | L |
| **M6 链接与运行时** | §7/§8 | `.eh_frame`、TLS 三档、PLT/GOT、`-mrelax`、sanitizer、LTO | L |
| **M7 riscv32** | §9 | 注册 + 探针 + 矩阵 + ARCHES 四件套同批；L4 的 rv32 格子全绿 | L |

依赖：`M0 → M1 → {M2 → M3} → M4 → {M5, M6} → M7`。M4 与 M6 可并行（不同文件面），M5（RVV）必须等 M2 的类型化表示，否则会再造一套裸字节。

### 11.2 风险与回滚

| 风险 | 影响 | 处置 |
| --- | --- | --- |
| 改 `build_elf_rel_generic` 波及 aarch64/mips64 | 零漂移护栏失效 | **不改既有签名**；新增参数化入口 + `extra_sections`；PR 内附三目标 `-c` sha256 对比 |
| `-S` 走"裸字节反汇编特例" | 变长 ISA 的对齐/偏移无法保证 | 强制走 `InsnRec`；评审拒绝任何"给 raw 加规则"的实现 |
| `isa.toml` 引入外部清单 | 许可证风险 | 先核对；不过关则用手写清单 + 与交叉 gcc 支持列表差集审计 |
| 与并行窗口改 `src/ssa/**` 冲突 | IR 形状漂移、riscv 侧落 catch-all | L2 的 IR 覆盖契约门禁；riscv PR 不碰 `ssa/**`；shared 改动单列 PR |
| QEMU/重型验证与 sqlite 套件并发 | 假红（HANG/INCOMPLETE） | §10.3：复用机器锁、限制并行、不换二进制 |
| 一次性开 riscv32 注册 | `consistency.yml` 全红 | §9.5 四件套同批；注册 PR 最后一个合 |
| RVV 一口吃下 | 长期分支、无法评审 | 拆 M5，先标量正确再向量；向量期间 `V` 保持 `gated` 不宣称 `encoded` |

### 11.3 PR 拆分建议（按文件面隔离）

1. **PR-A 共享地基**：`shared/elf.rs`（新增参数化入口）、`shared/abi.rs`（`ParamLayout`）、`features.rs`（新增 `Feature`），附全量 sqlite `BUILD_ONLY=1` 编译面验证。
2. **PR-B riscv64 独占**：`src/codegen/riscv64/**`，按 M0→M1→M2 递进。
3. **PR-C 指令/文本**：`shared/riscv/isa.toml`、`mini_asm.rs`、`asm_source.rs`、`output.rs`、`asm_text_parity.sh`。
4. **PR-D 链接/运行时**：`link/relocate.rs`、`debug.rs`、TLS、unwind。
5. **PR-E riscv32**：`cli.rs`/`registry.rs`/探针/矩阵/ARCHES 同批。

---

## 12. 附录

### 12.1 附录 A：RV64GC 指令名单（用于机械核对）

> 用途：`isa.toml` 的 oracle 至少要能覆盖以下集合；分组即 §3 的族。带 `*` 的表示 RV64 独有（RV32 无）。

**RV32I 基础（37 条，按 ratified 2.1 口径；`fence.i` 属 Zifencei，`ecall/ebreak` 属特权）**
`lui auipc jal jalr beq bne blt bge bltu bgeu lb lh lw lbu lhu sb sh sw addi slti sltiu xori ori andi slli srli srai add sub sll slt sltu xor srl sra or and fence`

**RV64I 增量（12 条）**
`lwu* ld* sd* addiw* slliw* srliw* sraiw* addw* subw* sllw* srlw* sraw*`

**M（13 条）**
`mul mulh mulhsu mulhu div divu rem remu mulw* divw* divuw* remw* remuw*`

**A（22 条 + 子扩展）**
`lr.w sc.w amoswap.w amoadd.w amoxor.w amoand.w amoor.w amomin.w amomax.w amominu.w amomaxu.w` + 同名 `.d` 11 条；Zabha：`amo*.b/.h`；Zacas：`amocas.w/.d/.q`；Zawrs：`wrs.nto wrs.sto`

**F（26 条）**
`flw fsw fmadd.s fmsub.s fnmsub.s fnmadd.s fadd.s fsub.s fmul.s fdiv.s fsqrt.s fsgnj.s fsgnjn.s fsgnjx.s fmin.s fmax.s fcvt.w.s fcvt.wu.s fmv.x.w feq.s flt.s fle.s fclass.s fcvt.s.w fcvt.s.wu fmv.w.x`

**D（26 条）**
`fld fsd fmadd.d fmsub.d fnmsub.d fnmadd.d fadd.d fsub.d fmul.d fdiv.d fsqrt.d fsgnj.d fsgnjn.d fsgnjx.d fmin.d fmax.d fcvt.w.d fcvt.wu.d fcvt.l.d fcvt.lu.d feq.d flt.d fle.d fclass.d fcvt.d.w fcvt.d.wu fcvt.d.l fcvt.d.lu`（`.d` 的 `fmv` 复用 F 的 `fmv.x.d/fmv.d.x`）

**Q（与 D 同构）**
`flq fsq` + 4 条 FMA + 5 条算术 + 3 条符号 + 2 条极值 + `fcvt.{w,wu,l,lu}.q` + `fcvt.q.{w,wu,l,lu}` + `feq/flt/fle/fclass`

**C（RV64 可用子集 + Zcb/Zcmp/Zcmt）**
`c.addi c.addiw* c.addi16sp c.addi4spn c.li c.lui c.slli c.srli c.srai c.andi c.mv c.add c.sub c.subw* c.addw* c.and c.or c.xor c.jr c.jalr c.ebreak c.nop c.lw c.ld* c.sw c.sd* c.lwsp c.ldsp* c.swsp c.sdsp* c.flw c.fld* c.fsw c.fsd* c.flwsp c.fldsp* c.fswsp c.fsdsp* c.beqz c.bnez c.j`（RV32 另有 `c.jal`）
Zcb：`c.lbu c.lhu c.lh c.sb c.sh c.zext.b c.zext.h c.zext.w c.sext.b c.sext.h c.not c.mul`
Zcmp：`cm.push cm.pop cm.popret cm.popretz cm.mva01s cm.mvsa01`；Zcmt：`cm.jt cm.jalt`

**Zicsr / Zifencei / Zicntr / Zihpm**
`csrrw csrrs csrrc csrrwi csrrsi csrrci` / `fence.i` / `rdcycle rdtime rdinstret`（RV32 另有 `*h`）/ `csrr` 族访问 `mhpmcounter*`

**B：Zba/Zbb/Zbc/Zbs**
Zba：`sh1add sh2add sh3add add.uw slli.uw`；Zbb：`andn orn xnor clz ctz cpop max maxu min minu sext.b sext.h zext.h rol ror rori orc.b rev8`；Zbc：`clmul clmulh clmulr`；Zbs：`bclr bclri bext bexti binv binvi bset bseti`

**Zicond / Zihint\* / Ztso / Zicbo\***
Zicond：`czero.eqz czero.nez`；Zihintpause：`pause`；Zihintntl：`ntl.p1 ntl.pall ntl.all`；Ztso：`fence.tso`；Zicbom：`cbo.clean cbo.flush cbo.inval`；Zicboz：`cbo.zero`；Zicbop：`prefetch.i prefetch.r prefetch.w`

**特权/系统（gated）**
`ecall ebreak mret sret uret wfi sfence.vma sinval.vma sfence.w.inval` + CSR 读写（`mstatus misa mie mip mtvec mepc mcause mtval satp sstatus sie sip stvec sepc scause stval pmpcfg* pmpaddr*`…）+ H：`hlv.* hsv.* hfence.gvma hfence.vvma`

**V（RVV 1.0，按功能组；不逐条列举以保持可维护）**
配置 `vsetvl/vsetvli/vsetivli`；整数 `.vv/.vx/.vi` 算术/逻辑/移位/乘除/饱和/平均/缩放；加宽 `vw*`、窄化 `vn*`；FMA `vmacc/vnmsac/vmadd/vnmsub`；掩码 `vmand* vmorn* vmn* vcpop vfirst vmsbf vmsif vmsof viota vid`；归约 `vred* vwred* vfred*`；置换 `vslide* vrgather vrgatherei16 vcompress`；内存 `vle/vse/vlse/vsse/vlxei/vsxei/vlseg/vsseg/vlff/vsfo/vsm`；浮点 `vf*`；扩展 `Zvfh/Zvbb/Zvbc/Zvkb/Zvamo/Zvlsseg`

### 12.2 附录 B：核对命令手册

```bash
# 交叉工具链
riscv64-linux-gnu-gcc -march=rv64gc -mabi=lp64d -S x.c -o x.gcc.s
riscv64-linux-gnu-as --version          # 必须存在，否则 parity 门禁是空跑
riscv64-linux-gnu-gcc -print-multi-lib  # 看支持哪些 ABI

# 产物核对
readelf -h a.o        # ELF64/E_FLAGS: RVC / FLOAT_ABI / RVE / TSO
readelf -S a.o        # .text .data .bss .rodata .tdata .tbss .eh_frame .debug_*
readelf -r a.o        # 重定位的节归属（.rela.text 还是 .rela.rodata）
readelf -s a.o        # STT_TLS / STT_FUNC / UND
readelf -A a.o        # .riscv.attributes: arch/stack_align/unaligned_access/atomic_abi
readelf -x .riscv.attributes a.o
objdump -d a.o        # 指令与压缩形态
objdump -h a.o        # .bss 是否 NOBITS

# 运行
qemu-riscv64 -L /usr/riscv64-linux-gnu ./a.out
qemu-system-riscv64 -machine virt -bios none -kernel a.elf -nographic

# dcc 侧
./target/release/dcc --target riscv64-unknown-linux-gnu -c x.c -o x.o
./target/release/dcc --target riscv64-unknown-linux-gnu -S x.c -o x.s
./target/release/dcc --target riscv64-unknown-linux-gnu --dump-isa-coverage --march=rv64gc
./target/release/dcc --target riscv64-unknown-linux-gnu --dump-ir-coverage

# 门禁
bash scripts/checks/backend_features.sh --dcc ./target/release/dcc --check docs/reference/backend_feature_matrix.md
bash scripts/checks/asm_text_parity.sh --arch riscv64
bash scripts/upstream/torture_test.sh --arch riscv64
```

### 12.3 附录 C：错误码命名空间

| 码 | 语义 | 触发点 | 状态 |
| --- | --- | --- | --- |
| `E0311` | inline asm 助记符/操作数不可识别 | `mini_asm` 解析失败 | 现状保留 |
| `E0312` | IR 表达式在该后端未实现 | `expression_impl.rs:427-439` 兜底 | 现状保留，但 riscv 侧应逐步改为 E0317 |
| `E0314` | `long double` 未支持 | `expression_impl2.rs:190-208` | 由 §3.5 取代后删除 |
| **`E0316`** | 指令所需 ISA 扩展不在 `-march` 中（C2） | 发射期门控 | 新增 |
| **`E0317`** | 该 ISA 能力在 RISC-V 后端未实现（C3） | 替代 riscv 场景下的 E0312 兜底 | 新增 |
| `E0398` | 明确不做的扩展（`excluded-by-design`） | RV128/X\*/草案 | 新增 |
| `E0399` | riscv32 未支持 | 现状 | 注册后删除 |

### 12.4 附录 D：术语

| 术语 | 含义 |
| --- | --- |
| `FeatureSet` | `src/codegen/shared/features.rs` 里的能力声明集合，须与探针实测一致 |
| `GasTextOutput` | 能力项：`-S` 产出的文本能被交叉 `as` 汇编回读 |
| C1/C2/C3 | 本方案的完备性/门控/无静默三不变量（§0） |
| `encoded/gated/excluded` | 指令三态（§0.2） |
| `RawU32` | `insn.rs` 的裸 32 位指令逃生口（§4.6） |
| `LP64D` | 64 位 XLEN + 双精度硬浮点 ABI（主目标） |

### 12.5 附录 E：明确"不做"的边界

1. **RV128**：规范未定稿、无实用目标 → `E0398`。
2. **厂商 `X*` 扩展**：无稳定规范 → `E0398` 并列出扩展名。
3. **草案扩展**：批准前不入表 → `E0398`。
4. **`Zimop/Zcmop`**：预留编码，编译器永不生成 → `excluded`（仅内联汇编可用）。
5. **不做"半吊子向量"**：在 M5 完成前，`V` 只能标 `gated`，**不得**在矩阵里写成 `✅`；现有 `gen_vector_expr` 的标量回退要么删除、要么标注为 `scalar-fallback` 并在覆盖报告里暴露。
6. **不做"隐式降级"**：任何能力缺失都必须报错或显式降级（`-march` 不含 B 时走软序列是**显式**的成本模型，不是静默替换）。

---

### 落地前自检清单（Reviewer checklist）

- [ ] 每个工作项能映射到 C1/C2/C3 之一。
- [ ] 每个"已支持"都有 L0–L6 中至少一层的判据，且不是 `text_nonempty` 这类弱判据。
- [ ] 每个 `文件:行` 引用在落地 PR 时复核过（行号会漂移）。
- [ ] 新能力同时改了 `FeatureSet`、探针 fixture、`backend_feature_matrix.md`（GENERATED 块由脚本重生）。
- [ ] 共享文件（`elf.rs`/`features.rs`/`abi.rs`）改动单独成 PR，附三目标 `-c` sha256 零漂移证据。
- [ ] riscv32 注册与探针/矩阵/ARCHES 同批。
- [ ] 重型验证脚本复用 `/tmp/dcc-suite-gate.lock`，且不在套件运行期重编 release 二进制。

---

## 13. 实施进度（增量记录）

> 本章只记"已经落进源码并被验证"的部分；未列出的仍按 §3 矩阵视为缺口。

### 13.1 已落地：指令编码层（`src/codegen/riscv64/encoding.rs`）

新增纯函数编码层，期望值全部由 `riscv64-linux-gnu-as` 汇编后 objdump 反查得到（9 个单测、约 60 条断言）：

| 组 | 覆盖 |
| --- | --- |
| 基整数补全 | `slti sltiu bltu bgeu lhu lwu jalr addiw addw subw sllw srlw sraw slliw srliw sraiw` |
| M | `mulh mulhsu mulhu mulw divw divuw remw remuw` |
| Zbb | `clz clzw ctz ctzw cpop cpopw rev8 orc.b sext.b sext.h zext.h rol ror rolw rorw andn orn xnor min minu max maxu` |
| Zbs / Zba | `bset bclr binv bext bseti bclri binvi bexti` / `sh1add sh2add sh3add add.uw slli.uw` |
| A | `amo()` 通用编码（`funct5 + aq/rl + .w/.d`）、`lr`、`sc`、`amomin/amomax/amominu/amomaxu` |

### 13.2 已落地：位操作内建（`src/codegen/riscv64/special/bitops.rs`）

此前 16 个内建在 riscv64 上完全没有降级路径，全部退化成未定义符号（`nm -u` 可见 `U __builtin_clz` 等）。现已接线：

- `__builtin_clz/l/ll`、`ctz/l/ll`、`popcount/l/ll`、`ffs/l/ll`、`parity/l/ll`、`clrsb/l/ll`
- `__builtin_bswap16/32/64`、`abs/labs/llabs`、`rotateleft32/64`、`rotateright32/64`

分层策略：`-march` 含 B（`riscv_has_b`）→ `clzw/cpop/rev8/rolw` 等单指令；否则 → 只用 RV64I 的可移植序列（循环/移位/掩码），不依赖 libgcc。

验证：

```bash
dcc --target riscv64-unknown-linux-gnu -O1 -c t.c -o t.o
riscv64-linux-gnu-nm -u t.o     # 位操作内建不再出现 U __builtin_*
objdump -d t.o                  # -march=rv64gc 走循环; -march=rv64gcb 出 clzw/cpop/rev8
```

### 13.3 已落地：原子 min/max 与寄存器分配缺陷修复

- 新增 `amomin/amomax/amominu/amomaxu` 发射点，并接线 `__atomic_fetch_min` / `__atomic_fetch_max`（按元素类型的有符号性选 `.signed`/`.unsigned` 版本）。此前这两个内建同样退化为未定义符号。
- 修复 `emit/expr/unary.rs` 内 59 处 `mv_a_reg(N)` 的实参约定错误：该函数按"aN 的 0 基下标"计算目标寄存器（`rd = 10 + idx`），而调用点传的是 x 寄存器号（11..15），导致 `__atomic_*` 把指针/值写进 `s5..s9`，AMO 却读 `a1/a2` —— 所有原子内建此前实际是坏的。现在 `fetch_add/fetch_xor/fetch_min/max/compare_exchange` 的 AMO 操作数寄存器均正确。

验证：`cargo test --lib`（4096 通过）；`objdump` 断言 `amoadd.w`/`amoxor.w`/`amomin.d.aq`/`amomax.d.aq`/`amominu.w.aq` 的操作数为 `(a1)`、值为 `a2`。

### 13.4 已落地：64 位局部变量被截断的修复

`load_a0(off)` 固定发 `lw`（4 字节符号扩展），而局部槽与参数保存都是 8 字节（`sd`）。于是 `long long id64(long long x){return x;}` 编译成：

```asm
sd a0,0(sp)   # 存 8 字节
lw a0,0(sp)   # 读 4 字节 —— 高 32 位丢失
```

修复：`Local`/`Ident` 载入改为按 `value_type_size` 选 `ld/lw/lh/lb`（`emit_load_sz`）。验证 `id64`/`add64`/32 位 `int` 三条：分别为 `ld`、`ld`、`lw`，行为符合 psABI。32 位路径零变化。

### 13.5 已知未解决：`-O2` 与寄存器分配

riscv64 是"仅栈"后端，`-O2` 会触发寄存器分配并报 `E1130/E1131`（"变量模型只有栈，但变量被给了非栈的家"）。这是架构性限制，不在本轮范围内；`-O0/-O1` 正常。落地路径见 §11 的 `ParamLayout`/Home 抽象工作项。

### 13.6 已落地：F/D 浮点层（编码纠错 + 缺指令补齐 + 语义接线）

`encoding.rs` 新增 F/D 编码族（`f_rr`/`fsqrt`/`fadd`…`fcmp`/`fclass`/`fmv`/`fcvt_*`/`fcvt_fmt`/`fma`/`fl`/`fs`），配 14 组单测，期望值全部来自 `riscv64-linux-gnu-as -march=rv64g` 的真实产物。

**修掉的错误编码（旧值是错的，测试里锁的是错值，已一并更正）**：

| 指令 | 旧实现 | 真实编码 | 后果 |
| --- | --- | --- | --- |
| `fcvt.w.d` | funct7=0x60（= `fcvt.w.s`） | 0x61 | `(int)double` 被当成 `(int)float` |
| `fcvt.wu.s` | funct7=0x61（= `fcvt.w.d`） | 0x60 + rs2=1 | 同上 |
| `fcvt.wu.d` | 缺 rs2=1 | 0x61 + rs2=1 | 同上 |
| `fcvt.s.wu` | 硬编码 `0xC8000053`（非法） | 0x68 + rs2=1 | 无符号转浮点不可用 |
| `fcvt.d.s` / `fcvt.s.d` | 两者方向互换 | 0x42058553 / 0x4015f553 | `(double)float` / `(float)double` 全反 |
| `fcvt.d.w` | funct7=0x68（= `fcvt.s.w`） | 0x69 | `(double)int` 得到单精度 |
| `fcvt.d.l` / `fcvt.l.d` | funct7 带错 fmt | 0x69/rs2=2、0x61/rs2=2 | 64 位互转错格式 |
| `fmv.x.d` / `fmv.d.x` | funct7=0x70/0x78（= `.w` 版） | 0x71/0x79 | 位搬运只动低 32 位 |
| `fclass.s` / `fclass.d` | funct7=0x50/0x51（比较族） | 0x70/0x71 | 分类结果恒错 |
| `fsqrt.s` | funct7=0x2D（= `fsqrt.d`） | 0x2C | `sqrtf` 走双精度 |

**新增指令**（此前完全无法发射）：`fmadd/fmsub/fnmsub/fnmadd`（`.s/.d` 共 8 条）、`fsgnjn`/`fsgnjx`（`.s/.d`）、`fcvt.{l,lu}.{s,d}`、`fcvt.{s,d}.{l,lu}`、`fcvt.d.wu`、`fcvt.{s,d}.{s,d}`、`fmv.x.w`/`fmv.w.x`，以及 `fneg.{s,d}`/`fabs.{s,d}`（`fsgnjn/fsgnjx` 自反形态）。

**语义接线**（这是"能编"变"编对"的部分）：

- **double 字面量**：原来一律 `load_float_fa0(v as f32)` + `flw`（8 字节常量按 4 字节装），现按类型位宽选 `fld`，`float_refs` 增加 `is_double` 标志、`patch_auipc_load` 同步。
- **浮点→整数**：按目标宽度 × 符号 × 源格式 8 路选择，`(long)d` 不再退化成 `fcvt.w.d`（截断到 32 位）。
- **整数→浮点**：同样 8 路，`(double)long` 用 `fcvt.d.l`、`(double)unsigned long` 用 `fcvt.d.lu`，不再一律 `fcvt.s.w`。
- **浮点→浮点**：`(float)d` → `fcvt.s.d`、`(double)f` → `fcvt.d.s`（此前完全不转换，静默保留原寄存器）。
- **一元负号**：`-x` 走 `fneg.{s,d}`，此前落 `E0314`（double 取负不可用）。

验证（`objdump -d` 实测）：`fcvt.d.w`/`fcvt.d.l`/`fcvt.d.lu`/`fcvt.l.d`/`fcvt.lu.d`/`fcvt.s.d`/`fcvt.d.s`/`fcvt.s.l`/`fcvt.s.lu`/`flt.d`/`feq.d`/`fle.s`/`fneg.d` 全部按预期出现；double 常量走 `fld`。`cargo test --lib` 4101 通过。

### 13.7 新发现（未修，属 §2 P0-3 范畴）：可重定位输出里数据字面量没有重定位

`-c` 产出的 `.o` 中，**字符串/浮点字面量的地址完全没有重定位**，`auipc` 与随后的 `flw/fld/addi` 都是占位 0：

```text
$ dcc --target riscv64-unknown-linux-gnu -c t.c -o t.o && readelf -r t.o
# 只有 puts 的 JUMP_SLOT；"hi" 的 auipc/addi 无任何 PCREL_HI20/LO12
$ objdump -d t.o
auipc a0,0x0        # 应为 %pcrel_hi(.L.str1)
addi  a0,a0,0       # 应为 %pcrel_lo(.L.str1)
```

原因：字面量走 `float_refs`/绝对偏移回填（`finalize_exec` 的"单块镜像"假设），在 `-c` 的多节 ELF 里这套假设不成立；`load_global_addr_a0` 有 `self.relocatable` 分支，字面量没有。链接期表现为取到错地址（字符串打印为空、浮点常量读到别的数据）。

修复方向即 §2 P0-3：给 `.rodata` 建节符号、字面量改发 `R_RISCV_PCREL_HI20`/`PCREL_LO12_I`（符号= `.rodata` 节符号，addend= 节内偏移），并与 `.rela.text` 的节归属一并修正。此项需要动共享 ELF 写者，单列一批。

### 13.8 已落地：重定位体系、字符串字面量、间接调用、聚合初始化（可运行验证）

环境里既有 `qemu-riscv64-static` 又有 `riscv64-linux-gnu-gcc` 后，本轮改为**运行验证**：`dcc -c` → `gcc -static` 链接 → qemu 执行 → 比对退出码/输出。16 个用例全部通过，同时挖出一串此前静默错误的层。

**1) RISC-V 重定位编号整表是错的（全后端受影响）**

`R_RISCV_*` 常量照 x86_64 的编号写，实测后果：

| 常量 | 旧值 | 真实值 | 症状 |
| --- | --- | --- | --- |
| `R_RISCV_JAL` | 5 | 17 | `jal` 被读成 `JUMP_SLOT` |
| `R_RISCV_PCREL_HI20` | 20 | 23 | 变成 `GOT_HI20` |
| `R_RISCV_PCREL_LO12_I` | 21 | 24 | 变成 `TLS_GOT_HI20` → BFD 断言 `accessed both as normal and thread local symbol` |
| `R_RISCV_HI20/LO12_I/LO12_S` | 23/24/25 | 26/27/28 | 全局取址错 |
| `R_RISCV_32_PCREL` | 3 | 57 | 与 `RELATIVE` 撞号 |
| TLS 族 | 6..12 混排 | 6..11 按 elf.h | 同上 |

全表已按 `elf.h` 校正（`src/codegen/shared/elf.rs`），并补齐 `ADD8/SUB8/SET16/SET32/PLT32/ULEB128` 等缺失条目。

**2) 符号重映射的下标约定被搞混（`sym_index` 1 基 vs 0 基）**

`build_elf_rel_generic`（riscv64/aarch64 走它）里 `sym_index` 是 **1 基**，而 `sym_index_map` 按 **0 基**位置建表，旧代码直接 `map[idx]` 查 → 只要符号排序不是恒等（本轮出现的 `.LC`/`.Lhi` 局部符号就会打破恒等），**所有重定位都指向前一个符号**。现象：`jal` 的重定位符号变成 `.LC45`，链接器报 `relocation truncated to fit: R_RISCV_JAL against .LC45`。

已改为 `map[idx-1]`。注意 `build_elf_rel_x86_64` 的约定相反（0 基），那里保持原样并加注释说明，避免下次又"统一"错。

**3) 字面量进 `.rodata` 没有重定位（§13.7 的修复）**

字面量改为：建局部符号 `.LC<off>`（指向 `.rodata` 内容）+ 局部标签 `.Lhi<pos>`（指向 `auipc` 本身，psABI 强制要求 LO12 的符号指向对应 HI20），`auipc` 挂 `PCREL_HI20`、取数指令挂 `PCREL_LO12_I`，两条都进 `.rela.text`。字符串/`double`/`int64` 三条路径统一。

**4) 字符串字面量在 IR 里被丢弃（`printf("hi")` 实参恒为 0）**

`Expr::String` 原本降级成"无 literal 的 `Constant`"，IR 驱动的后端只能给 0。新增 `ExprLiteral::Str(Vec<u8>)`（`ir.rs`），riscv64 在 `.rodata` 落字节 + 补 NUL 后取址；`lto_bitcode` 增加类型标签 2 的序列化。为携带字节，`ExprLiteral` 去掉 `Copy`（改为 `Clone`），aarch64/lto 相关取值点已同步。

**5) 间接调用 / 函数地址 / 声明初始化宽度**

- `f(a,b)`（f 是函数指针）此前被编成 `jal f`（对符号的直接跳转 + JUMP_SLOT）。现在：callee 在 `locals` 里（或任意表达式形态）→ 先求值落栈，实参就位后 `ld t0; jalr ra, 0(t0)`；只有 locals 查不到的名字才走 `jal` 直调。
- `int (*p)(int,int) = add;` 的 `add` 此前取址得 0。现在 `gen_lvalue_addr`/`gen_expr`/`Address` 的兜底分支走 `load_symbol_addr_a0`（本文件符号按 pc 差 `auipc+addi`；可重定位走 `PCREL_HI20/LO12_I`）。
- 声明初始化一律 `sw`，指针/`long long`/`double` 被截断：改按 `ty.size()` 选 `sd/sw/sh/sb`，浮点声明改存 `fa0`（`double s = 0;` 还要先 `fcvt` —— 否则存的是 fa0 里的垃圾）。

**6) 表达式求值的寄存器 clobber（递归调用算错）**

`fib(n-1)+fib(n-2)` 算出垃圾：左操作数只挪到 `a1`/`fa1`（caller-saved），右侧一调用就被覆盖。整数二元、浮点二元、浮点比较三处统一改为**左值落栈**，右值算完再取回。顺带把两侧操作数按本节点格式归一化（`d * 2` 里的整数操作数要先 `fcvt`；`.s/.d` 混用补 `fcvt`）。

**7) 聚合初始化（`struct P p = {3,4}` 段错误）**

`ExprKind::Aggregate` 此前无实现，`gen_expr` 给 0，`copy_ptrreg_to_sp` 从空指针搬内存。现在按**声明类型的字段表**在栈上逐成员物化（`store_agg_typed`），并在写入前整体清零 —— `struct{int;char*}` 的 `{3,0}` 里那个 `0` 是 int 字面量、成员却是 8 字节指针，只写 4 字节会把栈上的垃圾留在高位（链表尾指针因此非空 → 段错误）。

**8) 其它语义修复**

- `5497558138880LL` / `0x9E3779B97F4A7C15ULL` 等 >32 位字面量被 `trunc_i32` 变成 0：改走 `load_const64_a0`。
- `q->x` 的读写把 `&q` 当成基址（写入落在 q 自己的槽里）：成员路径识别"指向聚合的指针"取 `q` 的值。
- 浮点 `Index`/`Dereference`（`double v[]; v[i]`）在 `gen_float_expr` 里没有分支 → `E0314`：补地址 + `flw/fld`，写侧补 `fsw/fsd`。

**验证**（`/tmp/rvrt`，16 个用例，`-O1` + `gcc -static` + `qemu-riscv64-static`）：

| 用例 | 覆盖 |
| --- | --- |
| `t1_int` | 数组/结构体/指针/循环/switch/递归 |
| `t2_float` | 双精度四则、单双互转、`(long)d`、`(unsigned long)d`、比较、取负 |
| `t3_str` | 字符串字面量、`printf("%d %s %x")`、`strcmp/strlen` |
| `t4_fptr` | 函数指针赋值/传参/返回函数指针 |
| `t5_bit` | 16 个位内建 |
| `t6_64` | 64 位加减/除/移位/无符号比较 |
| `t7_struct` | 结构体按值返回/传参、`->` 读写、嵌套结构体、结构体数组 |
| `t8_mix` | 链表 + 浮点数组 + 函数指针回调 + `printf` |

结果：16/16 退出码 42（`t3`/`t8` 的 stdout 也逐字符合），`cargo test --lib` 4101 通过。

### 13.9 已落地：psABI 实参分类（整数/浮点分开计数 + 变参浮点走 GP）

参考实现取自 `/root/claudes-c-compiler/src/backend/call_abi.rs`（`CallArgClass` 的
`IntReg{reg_idx}` / `FloatReg{reg_idx}` 双计数器模型），但**规则按 gcc 实测校正**：
它的 `variadic_floats_in_gp: true` 把变参调用的**所有**浮点都塞进 GP，而 psABI 实际只
对**匿名**实参这样要求。

**gcc 实测（`riscv64-linux-gnu-gcc -O1 -S`）**

| 源码 | 关键指令 | 结论 |
| --- | --- | --- |
| `printf("%.2f", 2.5)` | `ld a1,.LC0` | 匿名 double → **a1**（GP） |
| `g(1, 2.5, 3.5)`，`g(int,double,...)` | `fld fa0`、`ld a1,.LC1`、`ld a2,.LC0` | 命名 double → **fa0**；匿名 → a1/a2 |
| 变参函数序言 | 只 `sd a0..a7` | 无 `fsd fa0..fa7`，印证浮点在 GP |

**改动**

- caller（`emit/expr/call.rs`）：`int_idx`/`fp_idx` 两个计数器，各自超 8 才走栈；
  `variadic_fns` 记录"名字 → 命名参数个数"，`i >= named` 的浮点实参改走整数寄存器
  （float 先 `fcvt.d.s` 做默认实参提升，再 `fmv.x.d` 取位型）。
- callee（`codegen/functions.rs::emit_param_save`）：同样按类别分配，命名浮点仍是
  fa0..fa7；溢出栈的第 9+ 个参数从 `sp + frame_bytes + k*8` 读（整数/浮点共用源序计数）。
- `variadic` 的 `va_named_gp/flt` 与 `__builtin_va_arg` 同步。

**顺带修掉的三处**

1. **溢出实参没有落脚区**：`stack_arg_off` 原本从 `frame_bytes` 起算，写到帧外 → 踩调用方
   的帧。现在 `gen_function` 先扫函数体内单次调用的最大实参个数
   （`common.rs::max_call_argc`），在 `plan_locals` 开头把 `(n-8)*8` 的溢出区**预留成
   帧底**（psABI 要求栈上实参位于调用时 sp 的 `[0, n*8)`），`out_args_base` 记录基址。
2. **溢出实参拷贝用错临时寄存器**：pass2 借 `t1`(=a2) 做中转，把已装好的第 3 个实参
   ｜覆盖成栈参数值（`m3(1,2,4,...)` 返回 251 而不是 255，差的正是 `c=4`）。改用 `t3`。
3. **隐式实参转换缺失**：`d2(1, 2, ...)`（形参是 double）在 IR 里没有 Cast 节点，
   后端当整数传 → 全是 0。现在按被调函数类型 `ValueType::Function{params}` 取形参类型，
   整数实参喂浮点形参时走 `gen_float_operand`（8 路 fcvt）。
4. **`va_arg(double)` 读错保存区**：既然匿名浮点在 GP，`gen_va_arg_float` 必须从
   GP 保存区按 `gp_offset` 取 8 字节位型 + `fmv.d.x`，而不是读 fa0..fa7 槽（永远读到
   未写入的垃圾）；整数路径的预算也从 48 改成 64（8 个 GP 槽）。

**验证**（qemu，27 个用例全过；`cargo test --lib` 4101 通过）

- `t9_abi`：`mix(int,double)` / `two(int,double,int,double)` + `printf("%.2f")`，
  输出 `f=2.00 d=3.50` / `i=7 f=1.5 i=9`
- `t10_va`：自编译的 `sumv(int,...)`/`sumd(int,...)`（`__builtin_va_arg`）→ 6 / 1.0
- `t11_va2`：10 个 int、10 个 double（各溢出 2 个到栈）、int/double 交错的变参、
  `float` 提升 → `1..10` / `1.00..10.00` / `mix=10.0 pf=2.5`
- `b16`：隐式 `d2(1,2,...)` → 910.0；`b15`：`c=4 ab=3 abc=7 abcd=15`

### 13.10 已落地：全局对象与 `.data` / `.bss`（P0-1）

改动前**所有**文件作用域对象都写进 `.rodata`：`int g; g = 1;` 编译能过、`gcc -static`
能链、跑起来 SIGSEGV（`.rodata` 被映射成只读）。`struct P *g`、`char buf[32]`、
带初值的全局数组同理。

**共享 ELF 写者（`src/codegen/shared/elf.rs`）**

- 新增 `ElfRwData { data, bss_size, data_align, bss_align, relocations }`，给
  `build_elf_rel_generic` 加一个参数：传 `ElfRwData::EMPTY` 的 aarch64 / mips64 /
  旧的 riscv64 入口**逐字节不变**（`present()` 为假时整条链路不分叉）。
- 节号从"手写公式"改成**递增算**。原来 `let n_sections = 1+1+if rodata..+3+1+...`
  这类表达式加一节就要重推一遍，而且极易与节头的书写顺序脱节；现在声明顺序、
  书写顺序、编号三处同源，改动只落在一处。
- `.data`（SHF_ALLOC|SHF_WRITE，占文件字节）、`.bss`（SHT_NOBITS，只有大小）、
  `.rela.data`（`sh_link`=symtab、`sh_info`=`.data`）三个节全部按 psABI/ELF 惯例落盘。
  `.data`/`.bss` 在场时 `.rodata` 一律发（哪怕空），否则后端填的
  `.text`=1/`.rodata`=2/`.data`=3/`.bss`=4 会整体前移一格，符号指到隔壁节。

**后端（`codegen/riscv64`）**

- `emit_globals` 拆成三趟：**布局**（定节/偏移/大小）→ **符号表项** → **初值字节**。
  必须三趟：`int *p = &g; int g = 1;` 的初值要引用后面才定义的符号，而 `.rela.data`
  需要那枚符号的表下标；"先造 section 0 占位符再改"会留下两条同名符号。
- 节选择：有非零初值 → `.data`；零初值/无初值 → `.bss`；TLS 与 exec 镜像保持原样
  （后者只有一个 RWX 段，写 `.rodata` 本来就可写）。
- `.bss` 里默认零，不占文件空间；`.data` 初值支持整数/浮点/字符串/指针/数组/结构体
  嵌套，按**声明类型的字段表**铺开（与运行时初始化共用 `aggregate_fields`）。
- 指针初值落 `R_RISCV_64` 重定位（`&g` / 函数名 / `&arr[k]` 折成加数 /
  `char *p = "abc"` 指向 `.rodata` 里的 `.LC`）。

**访问路径上的四处坑（都是"只有全局真跑起来才会暴露"）**

1. **全局读少了装载**：`ExprKind::Local` 值位置只做 `load_global_addr_a0` 就返回，
   `if (g != 5)` 拿 `&g` 去比。标量补 `emit_load_sz` + 整型提升（数组/聚合仍退化成首地址）。
2. **外部全局的写被静默丢弃**：赋值分支原来是 `if let Some(locals)` / `else if
   global_rodata`，两条都不中就没有 `else` —— `extern int shared; shared = 20;` 什么也不写。
3. **全局数组/结构体作实参给 0**：call 的聚合实参分支对"不在 locals 里"的名字发 `li a0,0`，
   `printf("%s", msg)` 收到 NULL。
4. **"名字不认识就当函数"**：`Local(name)` 的兜底是 `load_symbol_addr_a0`（取址），
   对别的 TU 定义的 `extern int shared` 会拿地址当值。新增 `func_names` 集合区分
   "函数指示符"与"外部全局对象"。

**顺带修掉的**

- `struct R { char c; int x; } rs;` 这种"类型+变量"合并声明：AST 里是一条
  `Decl::Var`，字段表只挂在 `Type::Struct` 上，`build_aggregate_fields` 只看
  `Decl::StructDef` ⇒ 成员偏移全按 0（`rs.x` 读成 `rs.c`）。现在递归登记所有
  声明（含函数体内的局部聚合）。
- 静态初值的常量折叠：`int x = -5`（`Unary(Neg)`）、`double d = 1`（`Cast`）原来
  一律写 0；`char a[] = "abc"` 原来往 4 字节数组里塞一个 8 字节指针重定位。
- 声明合并：`int x; int x = 5;`（试探性定义 + 定义）、`extern int w; int w;` 原来各落
  一份，链接器报 multiple definition。现在按"有任一非 extern 声明或有初值 ⇒ 是定义"
  选一条落盘。
- 32 位无符号字面量的表示：`0xFFFFFFFFu` 之前按数值大小走了 64 位零扩展装载，与本后端
  "32 位值在寄存器里符号扩展"的不变量冲突（`u == 0xFFFFFFFFu` 判假）。现在宽度由
  **字面量类型**决定：≤32 位一律 `li` 截断+符号扩展，64 位才走 `load_const64_a0`。

**验证**（qemu + `gcc -static` 链接，`-O1`/`-O0` 都过）

| 用例 | 覆盖 |
| --- | --- |
| `g1` | `.bss` 标量、`static` 初值、全局数组读写、`const char *` 指向字符串 |
| `g2` | `double`/`long long`/结构体/数组全局、`int *pg = &gz` 重定位、`names[2]` 字符串指针数组 |
| `g3a/g3b` | **跨 TU**：`extern` 全局读写、`static` 函数内局部静态、`char msg[] = "abc"`、结构体数组 |
| `g5/g6` | 成员偏移（`char` 在非 0 偏移）、全局结构体/结构体数组的读写 |
| `g7` | `-5`/`0xFFFFFFFFu`/`'A'`/`-1`/`-9000000000LL`/`1.5f`/`-2.25` 各类初值、`char big[5000]`、`&arr[2]` |
| `g11/g12` | 重复声明去重（试探性定义 + 定义、`extern` + 定义） |

28 个运行用例全绿，`cargo test --lib` 4101 通过，`build_elf_rel_*` 的既有 aarch64/mips64
输出不受影响。

### 13.11 已落地：HFA 按值传参与 `va_arg` 聚合（P0-2）

HFA（同构浮点聚合）此前在 caller/callee 两侧都走 dcc 的"按引用指针"约定，
与 gcc 的 psABI 实参放置不一致：gcc 编译的一方按寄存器/栈摊开，dcc 一方按指针读，
互调时静默取到垃圾。本轮按**实测 gcc 汇编**（`probe*.c`）钉死规则，两侧镜像实现。

**放置规则（`hfa_pass_plan`，`codegen/common.rs`）**

| 聚合 | 位置 |
| --- | --- |
| `struct{float a;}` / `struct{double a;}` | `fa0` |
| `struct{float a,b;}` / `struct{double a,b;}` | `fa0,fa1` |
| `struct{float a,b,c;}` / `{a,b,c,d}` | **`a0,a1`（整数寄存器，两个 float 打包 8 字节）** |
| `struct{double a,b,c,d;}`（>2*XLEN） | 按引用（指针进 `a0`，无寄存器则栈） |
| `struct{float v[4];}`（单字段即同构浮点数组） | 同 4 个 `float` 字段 |

fa 不够时**先退整数寄存器**（不够则把对象本体放进栈上实参区，不是放指针），
这也与 gcc 一致（`probe4/probe5`）。

**实现点**

- `classify_rv_hfa` / 新增 `classify_hfa_type`（callee 只有 AST `Type`，两张入口必须同一结论），
  附带 `offsets[4]`（取 AST 真实字段偏移，兼容 packed）。
- caller（`emit/expr/call.rs`）：`Place::{FpAgg, GpAgg, StackAgg}`；spill 槽存对象地址，
  pass2 逐字段装 `fa` / 逐 8 字节装 `a` / 整块写溢出区。
- callee（`codegen/functions.rs` `emit_param_save`）：同一 `hfa_pass_plan` 逐字段落槽。
- 溢出区大小从"实参个数"改成**字节数**（`max_stack_arg_bytes`，按同一套分类累计），
  否则一个 HFA 落栈会算少槽位。
- 聚合参数超出 `a0..a7` 时的栈路径原来 `addi a0,sp,disp` 后整块拷贝（拷的是槽本身），
  改为先 `ld` 出指针再拷。
- `va_arg(ap, struct S)`：dcc 聚合实参一律按引用，`gen_va_arg_struct` 与整数路径同构
  （取一个 8 字节槽，槽里就是对象地址）。

**顺带修掉的两个静默错值**

- **逻辑非 `!x` 恒等于 `x != 0`**：riscv 的 `UnOp::Not` 借用了 `cmp_a0_zero`
  （`sltu a0,zero,a0`，那是 `&&`/`||` 的布尔化）。于是 `int *p = malloc(16); if (!p)`
  恒真、`if (!z)` 恒假；浮点 `!d` 更直接读 `a0` 残值。现在整数/指针走 `seqz`，
  浮点走 `fcvt + feq`（NaN 天然为 0）。
- **`unsigned long ul = 0xFFFFFFFFu`**：32 位不变量是符号扩展，而隐式加宽（声明初始化、
  赋值、`return`、实参）没有 Cast 节点。新增 `widen_int_a0_to` / `widen_int_a0_to_ast`
  在四个消费点按目标类型补零扩展。

**验证**

| 用例 | 覆盖 |
| --- | --- |
| `h1` | dcc↔dcc：`{float,float}`、`{double,double}`、`{float[4]}` 三种 HFA |
| `habi_*` | **gcc caller → dcc callee**：HFA 进 `fa`；7 个 double 后 `{double,double}` 退整数寄存器 |
| `hx_*` | **dcc caller → gcc callee**：F1/F2/F3/F4/A4/D1/D2 + `gF4_stack`（8 整数后落栈）+ `gD2_gp` |
| `reg_va2` | `va_arg(ap, struct S)`（8/24 字节两种） |
| `reg_int/reg_float/reg_abi/reg_big/reg_va/reg_global/d3/d4/d5` | 回归（`-O1` 与 `-O0` 双跑） |

全绿，`cargo test --lib` 4101 通过。

### 13.12 已落地：非 HFA 聚合摊开、`__int128` 止损、`.bss` panic、fenv

**1. 非 HFA 聚合按 psABI 摊开（`agg_pass_plan`）**

此前只有 HFA 按 psABI 走寄存器，普通小结构体仍走 dcc 内部"按引用指针"约定
（`struct{int a,b,c;}` 传指针，gcc 传 `a0,a1`）——跨编译器互调必然错位。实测 gcc：

| 聚合 | gcc 位置 |
| --- | --- |
| `struct{char c; int x;}`(8B) | `a0` |
| `struct{int a,b,c;}` / `{int v[3];}`(12B) | `a0,a1` |
| `struct{int v[5];}`(20B) | 指针 |
| 8 个整数寄存器占满后再传 12B | 对象**本体**拷到 `0(sp),8(sp)` |

`agg_pass_plan(size, int_idx)` 与 HFA 共用同一个 `HfaPass` 枚举，caller
（`Place::GpAgg/StackAgg`）与 callee（`emit_param_save`）镜像实现，`max_stack_arg_bytes`
同步。顺带把"按引用"路径改成**先拷副本再传地址**：`void bump(struct Big s){ s.v[0]=99; }`
不再改到调用方对象（C 的按值语义；gcc 同款）。

**2. `__int128` 从"静默错值"改成明确报错**

后端只有 64 位寄存器，没有 128 位值的寄存器对表示，`(__int128)a * b` 只算了低 64 位
（高 64 位等于低 64 位的垃圾）。现在 `gen_expr` 见到 `Integer{bits:128}` 报 `E0322`
（每 TU 一次），并从 `FeatureSet::riscv64_cross()` 里删掉谎报的 `Feature::Int128`。
诊断码特意避开 `E0316`（那是 §3 矩阵留给"扩展门控"的码）。

**3. `.bss` 全零初值 panic（P0）**

`int x = 0;`（全零初值 ⇒ 规划到 `.bss`）会让 `write_global_init` 按 `.data` 的偏移
去写 `self.rodata`，越界 panic —— `-c`/`-S` 直接 abort。现在 `plan.section == 4`
时直接返回（`.bss` 由 SHT_NOBITS 隐式全零）。`tests/integration` 里 5 个
`riscv64_atomic_*` 用例此前就是被这一条打挂的。

**4. `fenv.h` 内建：三处编码错**

- `fesetround` 编成 `csrw time, a0`（CSR 号写成 `0xC01` 而不是 `frm=0x002`）→ 运行时
  **SIGILL**（`time` 只读）。五个内建的 CSR 号全部按地址重算：`csrr a0,frm`=`0x00202573`、
  `csrw frm,a0`=`0x00251073`、`csrc fflags,a0`=`0x00153073`、`csrs fflags,a0`=`0x00152073`、
  `csrr a0,fflags`=`0x00102573`。
- `fesetround`/`fegetround` 多做了 `slli/srli 5`：`frm` 是 3 bit CSR，读写都只碰低 3 位，
  移位是读/写整个 `fcsr` 才需要的。现在 `fesetround` 先 `andi a0,a0,7` 再 `fsrm`
  （写入 >4 会让此后所有浮点指令非法），`fegetround` 直接返回 `frrm`。
- **`rm` 策略落地**：`Program.fenv_access`（`#pragma STDC FENV_ACCESS ON`）现在接到
  `Riscv64Codegen::fenv_access`，`special/float_d.rs` 的 36 处 `enc::rm::RNE` 统一走
  `self.frm()`：开 pragma → `rm::DYN`（`fesetround()` 生效），否则静态 RNE（默认路径
  不变，无性能/文本回归）。

**验证**（qemu 实跑，`-O1`/`-O0`）

| 用例 | 覆盖 |
| --- | --- |
| `reg_agv` | 8/12/20 字节结构体按值传参、形参被改不影响调用方 |
| `axC` / `axD` | **跨编译器双向**：`cs3/cci/cs5/cs3of`（含 8 整数后落栈） |
| `gz` | `int x = 0; int a[4]={0}; struct{...}={0};` 不再 panic、读写正常 |
| `fenv1` | `FENV_ACCESS ON`：`fesetround` 三种模式结果不同、`fegetround` 回读一致 |
| `fenv2` | 无 pragma：静态 RNE，`fesetround` 不影响运算（与 gcc 默认一致的行为取舍） |
| `fenv5` | `feclearexcept`/`fetestexcept`/`feraiseexcept` + `1.0/0.0` 置 DZ 位 |
| `i128t3` | `__int128` 报 `E0322` |

`cargo test --lib` 4101 通过；`cargo test --test integration riscv64` 18 通过。

### 13.13 已落地：扩展门控（P0-7 / §3 C2）

`-march=rv64i` 也能照发 `fadd.d`、`div`、`amoadd.d` —— 到 QEMU/硬核上才炸，
这是 §2 P0-7 描述的静默源。现在补齐"`required-ext ⊆ -march`，否则 `E0316`"。

**做法：门控只挂在唯一发射出口上**

200+ 个 `emit_*` 助手各标一次必然漏；只认两个事实来源：

1. **可用集** `ext_gate::available(target)`：显式 `-march`（首段单字母 +
   `_z*` 分段，`g` 展开为 `imafd`+`zicsr`+`zifencei`），否则 triple 默认
   `rv64imafdc`+`zicsr`+`zifencei`。与 `elf_attributes::isa()` 同口径。
2. **需求集** `ext_gate::required(word)`：在 `emit_insn()` 里对**每条编码字**
   按 opcode/funct3/funct7 解码。覆盖 M/A/F/D/Q/C/V/Zba/Zbb/Zbs/Zbc/Zicond/
   Zicsr/Zifencei；`ecall/mret/wfi` 等特权指令刻意不判（报"缺扩展"会误导）。

解码采用"**只对识别出的位型记账**"：认不出的一律当基础 I、不记账。
宁可漏报（等于现状），绝不误报 —— 误报会直接打断合法构建。

**同时覆盖内联汇编**：`AsmOutcomeSink::push_code` 收到的字节流按变长编码
（低 2 位）逐条解码记账。dcc 编不出来的指令走"文本透传"，那条路径本就有
`E0311` 硬错，不会静默。

**门控顺带暴露并修掉的真实缺陷：压缩指令从未受 `-march` 约束**

`emit_addi`/`emit_add`/`emit_lw`/`emit_sw` 四个最基础的发射助手**无条件**把
序列压成 `C.ADDI/C.LI/C.MV/C.ADD/C.LW/C.SW`。于是 `-march=rv64imafd`（无 c）
产出的仍是含 RVC 的目标文件 —— 门控报 E0316，但用户无路可走。
现在这四个助手统一问 `ext_gate.has(Ext::C)`：没有 c 时退回 32 位编码。
`-march=rv64imafd` 因此从"编译失败"变成"可用"，实测产物 RVC 条数 `45 → 0`，
链接后实跑 `rc=42`。

**验证**

| 输入 | 结果 |
| --- | --- |
| `-march=rv64i` + `double f(double,double)` | `E0316` 缺 `[d]` |
| `-march=rv64im` + `__atomic_fetch_add` | `E0316` 缺 `[a]` |
| `-march=rv64gc` / `rv64imafdc` / `rv64imafd` / `rv64gc_zbb` / `rv64gc_zba_…_zicond` | 0 报错，全跑 `rc=42` |
| `-march=rv64imafd` 产物 | RVC 条数 0，`rv64gc` 下 45（默认路径不变） |
| `cargo test --lib` | **4104**（新增 3 个门控单测：解码表 37 条真实编码、`-march` 解析、缺失集计算） |
| `cargo test --test integration riscv64` | 18 |

单测里的 37 条期望编码全部由 `riscv64-linux-gnu-as -march=rv64gc_zba_zbb_zbs_zbc_zicond`
汇编后 objdump 反查得到（§4.1 的"期望值必须来自汇编器"）。

### 13.14 仍未完成（按 §3 矩阵）

- **B 族接线**：`encoding.rs` 已备好 Zba/Zbs/Zbc 编码，但**没有标准 C 级内建名**可用
  （GCC 的 RISC-V 端口也不提供 `__builtin_bset` 之类入口）。两条可行路线：
  (a) 在 `parser.rs` 的内建返回类型表 + `gen_bitops_builtin` 里加一组 dcc 私有名字
  （要同时改前端表，且非 riscv 目标会退化成未定义符号，需加目标门控）；
  (b) 走**模式生成**：`x | (1<<n)`→`bset`、`x & ~(1<<n)`→`bclr`、`x ^ (1<<n)`→`binv`、
  `a + b*2/4/8`→`sh1add/sh2add/sh3add`，只在 `riscv_has_b` 时启用。
  Zbb 那条路已经通了（`__builtin_clz/ctz/popcount/rotl/rotr/bswap*`）。
- **`__int128` 实现**：需要 128 位值的寄存器对表示（`a0:a1`）+ `mulh/mulhu` 交叉项
  + 32 位宽的移位/比较/除法；当前按 `E0322` 显式拒绝，不再静默算错。
- **变参匿名聚合**仍按 dcc 的"按引用"约定（`va_arg(ap, struct S)` 读的是指针），
  与 psABI 的"摊在整数寄存器"不一致；要改就得同时改 `gen_va_arg_struct` 的读取规则。
- **F/D 剩余**：`rm` 策略已落地（13.12：`FENV_ACCESS ON` → `rm::DYN`，否则静态 RNE），
  `fesetround`/`fegetround`/`fflags` 三条路径实跑验证；仍缺 `NaNs/±0/次正规` 与 gcc 的
  逐值比对用例（L4），以及 `-march` 缺 `f`/`d` 时的门控（见 C2）。
- **psABI 剩余**：实参分类（13.9）、全局数据节（13.10）、HFA（13.11）、**非 HFA 小聚合**
  摊开（13.12）均已落地；仍缺 `long double`（F128 软浮点，需软浮点运行时）。
- **Q、C 补全、V、特权/H**：均未开始。
- **指令门控（C2）剩余**：主链路已落地（13.13），仍缺 `-march` 缺 `f`/`d` 时对
  **float ABI（`e_flags`/`Tag_RISCV_arch`）** 的一致性校验，以及 `Zfh/Zfa/Zfinx` 等
  尚未实现族的门控（族本身没实现，暂时无从触发）。

