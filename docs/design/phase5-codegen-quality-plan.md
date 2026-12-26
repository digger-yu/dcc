# 下一阶段代码生成质量方案（Phase 5，2026-12-25）

> 状态：**P0 / P1 / P2 已实施（2026-12-25，工作树改动）**。基线 commit：`dfc822ce`
> （`mir: finish cross-block GVN and hotness spill cost`）。
> 事实来源：本次对 `target/release/dcc`（`-O2`，MIR 默认路径）与宿主 gcc 13.3 的
> 同源探针汇编对照、MIR/SSA dump、`src/` 源码走查，以及仓库已有实测报告
> `docs/reports/dcc-gcc-bench-report.md`、`docs/reports/phase2-4-mir-optimizations-benchmark.md`。
> 设计参考：GCC Internals 的 GIMPLE/Tree-SSA 与 RTL 分层、`Optimization-groups`
> 的分组式 pass 组织、LLVM 的 IR→Machine IR 分层与 Frontend Performance Tips
> 中“IR 要显式表达内存/值事实，不要在前端制造冗余访存”的原则。
>
> **实施记录（2026-12-25）**
>
> - P0-1：赋值表达式结果由 `Cast` 从源值得到（不再回读），SSA/MIR 删除死非
>   volatile Load。
> - P0-2：跨 call window 虚拟值禁止 coalesce 进 caller-saved 物理寄存器；
>   增加返回寄存器配色 hint。
> - P0-3：post-RA 可证明冗余的 width-4 self-move 删除；空 latch 别名；
>   `layout_block_order` 优先真分支并把循环 latch 旋转到 header 前。
> - P0-4：32 位 signed load 仅在宽使用/符号扩展 Convert 时用 `movsxd`，
>   否则 `movl`；修复 `emit_setcc` REX 前缀（4..7 号字节寄存器）。
> - P0-5：32 位常量 div/mod magic multiply（无符号含 add 修正与 >2^31 比较
>   回退；有符号基于绝对值无符号 magic + 符号恢复，覆盖 INT_MIN 边界）。
> - P0-6：LEA 链融合（`lea+lea`、`shl1+lea`）、`shl $1` → `lea reg+reg`、
>   `cmp $0` → `test`、`setcc` 32 位零扩展编码。
> - P1-1：MIR 自然循环计数归纳变量非负证明后，把 signed 4→8 索引扩展改为
>   zero-ext 并消除；修复 `strip_redundant_converts_pre_ra` 对 width-4 立即数
>   错误的 `(8,false)` 传播。
> - P1-2：循环回边布局旋转（含真实 phi copy latch 时消除无条件 backedge jmp）；
>   常量 trip 展开仍复用 AST `loop_opt` 的 PGO/cost-model 路径。
> - P1-3：纯小 return 菱形 if-conversion → `Cmov`/`CmovCmp`（含双臂克隆到
>   新虚拟寄存器；调用/访存/volatile/副作用保持分支）。
> - P1-4：`Load + Lea tmp+acc` 融合为 `Mov + AluMem [mem]`；沿用既有跨块
>   内存前递/DSE。
> - P1-5：PGO `is_hot/is_cold` 传入 MIR；`compute_block_weights` 按热度缩放
>   循环体权重，热值 spill 保护沿用既有代价模型。
> - P2-1：MIR 独占 RA 的普通 x86_64 编译跳过 legacy SSA regalloc 的 plan/
>   deliver（诊断/PGO/ABI 实验环境变量存在时保留 legacy 可观测面）；
>   `DCC_SSA_REGALLOC=1` 可恢复 A/B。
> - P2-2：`-O1` 起默认进入 MIR；MIR memcpy/memset 的 `cld` 按函数内联汇编
>   是否含 `std` 事实决定（与 legacy `asm_sets_direction` 对齐）。
> - P2-3：声明初值 inline shape 在 PGO hot caller 上默认放行（cold/普通 -O2
>   保持旧默认，不重开历史回退）。
>
> **实测（同日单次，用于方向确认；正式 A/B 以同批轮转中位数为准）**：SQLite
> 3.54.1 speedtest1 `main,cte,orm,fp` `-O2`：dcc **5.696 s** vs gcc **3.954 s**
> （1.44×；方案前 7.303 s / 4.076 s = 1.79×），Verification Hash 与基线一致；
> `sqlite3.o` `.text` **1,236,204 B** vs gcc **1,073,648 B**（1.15×；此前
> 1.33–1.58×）；dcc 编译 **8.9 s** vs gcc **17.4 s**（0.51×）。图灵机 `-O2`：
> dcc **272.5 ms** vs gcc **181 ms**（1.51×），静态指令 **1034** vs gcc **747**
> （1.38×；此前同口径 1495/747≈2.00×）。`-O1` 因进入 MIR 从旧 legacy 的
> 约 211–401 ms 降到 **281 ms**。
>
> 门禁：`make test`（6341 passed）、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、
> `make rex-hygiene`、`make bootstrap`、`cargo clippy --all-targets -- -D warnings`
> 全绿；disasm snapshots 与 G10 `.text` 哈希按新代码形态人工复核后更新。

---

## 1. 结论摘要

当前 dcc 与 gcc 的差距不是某一个算法或某个热点函数，而是**跨层的系统性代码质量差距**：

- 最近一版 SQLite `-O2`：dcc 7.30 s vs gcc 4.08 s（**1.79×**，状态 `PASS`）；图灵机
  `-O2`：dcc 280 ms vs gcc 175 ms（**1.60×**）。差距在数十个测试项上均匀分布。
- 本次最小探针暴露出 **6 个高杠杆、可独立验收的结构性问题**：
  1. **每条内存赋值语句都会在写后重新 Load 一次赋值结果，且 SSA DCE 显式不删 Load**：
     `*p = v` 编译成 `mov %esi,(%rdi); movsxd (%rdi),%rax`，循环里的 `a[i]=i`
     每轮多一次读。根因见 `src/ssa/lower.rs:147-195` 与
     `src/ssa/passes.rs:356-445`（`dead_inst_elim` 的保留分支不含 `Load`）。
  2. **跨 call 活跃的形参被 RA 合并进 caller-saved 物理寄存器，随后只能落栈**：
     `call1(f,x,y,z)` 把 `y/z` 存到 `-8/-16(%r13)`，gcc 用 `push %rbx; push %rbp`。
     根因是 `src/codegen/x86_64/mir/regalloc.rs:1255` 的 coalescing 先于
     `cross_call_reps`（`:1468`）的颜色偏好，入口 `mov vreg, %rdx/%rcx` 先把 vreg
     合并到了 caller-saved 物理寄存器。
  3. **循环回边带空 phi 搬运行和多余无条件跳转，且 32 位自搬移被当成“零扩展”保留**：
     `sumloop` 每轮 `jge exit; mov edx,edx; mov ecx,ecx; jmp body`（2 条分支），
     gcc 只有 1 条 `jne`。相关代码：`src/codegen/x86_64/mir/frame.rs:1836-1864`
     与 `src/codegen/x86_64/mir/emit.rs:158-166`；空块别名/布局在
     `frame.rs:1651-1810`，且没有 loop rotation。
  4. **32 位 `int` load 一律发成 64 位符号扩展 `movsxd`**：
     `field()` / `addi()` 里每个 `int` 读都是 `movsxd (%rdi),%rax`，gcc 是
     `movl (%rdi),%eax` + `addl`。根因在 `src/codegen/x86_64/mir/emit.rs:610-614`
     (`4 if signed => movsxd`)，而 MIR 已有显式 `Convert` 表达 int→long 扩展。
  5. **常量除法/取模没有 strength reduction**：`x / 7` 仍发 `div %ecx` 或 `idiv`，
     gcc 用 magic multiply。`src/ssa/passes.rs:486-520` 只处理 2 的幂。
  6. **SSA `ivop` 是空壳**：`src/ssa/passes.rs:764-787` 只把 `changed` 置真、
     不做任何改写；`sumloop` 每轮仍 `movsxd %edx,%rax`、`lea 1(%rdx),%edx`，
     gcc 用 64 位指针/下标增量。此外 `Mul pow2` 被 strength reduction 成
     `shl` 后没有和后续 `lea` 合成单条 `lea disp(,x,8)`，`use_small/muladd`
     比 gcc 多一条。

这些点大多落在 **GCC GIMPLE/Tree-SSA 对应层（dcc 的 SSA+AST 重建）** 与
**GCC RTL / LLVM Machine IR 对应层（dcc MIR）** 的边界上。建议按
**P0（1–2 周，低风险高收益）→ P1（2–4 周，循环与内存）→ P2（架构/编译期）**
推进；每项都带独立环境变量开关、探针夹具和同批配对验收，默认只认红绿与 callgrind Ir。

---

## 2. 当前基线与测量口径

### 2.1 已有基线（用于趋势，不在跨会话直接比绝对 ms）

| 负载 | dcc | gcc | 比值 | 来源 |
|---|---:|---:|---:|---|
| SQLite 3.54.1 speedtest1 `main,cte,orm,fp`，`-O2` | 7303 ms | 4076 ms | 1.79× | `bench-results/rerun-2026-12-21/sqlite/run_summary.tsv` |
| SQLite `-O1` | 7588 ms | 4723 ms | 1.61× | 同上（**当前 `-O1` 仍走 legacy，不进 MIR**） |
| 图灵机 `bb5`，`-O2` | 280 ms | 175 ms | 1.60× | `docs/reports/phase2-4-mir-optimizations-benchmark.md`（2026-12-25） |
| SQLite 编译期 `-O2` | 12999 ms | 21531 ms | 0.60× | 同上 rerun；编译期不是当前主矛盾，但不能倒退 |

当前 MIR 开启条件是 `src/codegen/x86_64/mir/emit.rs:3955-3966`：未设 `DCC_MIR`
时 `opt_level >= 2` 自动进入 MIR；`-O1` 仍走 legacy AST/emitter。MIR 内部 pass
与 `opt_level` 无关，进入 MIR 后都会跑同一条 isel/RA 管线（`isel.rs:41-75`）。

### 2.2 本次探针（同源 C，`dcc -O2` vs `gcc -O2`）

探针只用于定位形状，不作为性能读数；完整汇编差异见附录 A。关键形态：

| 探针 | dcc 结果 | gcc 结果 | 指向 |
|---|---|---|---|
| `void f(int *p,int v){*p=v;}` | `store` 后多一条 `movsxd (%rdi),%rax` | 只有 `store` | P0-1 |
| `int swap(...){int t=a[i];a[i]=a[j];a[j]=t;return t;}` | 两次 store 后各重读一次（第二次还是死读） | 无重读 | P0-1 |
| `long call1(f,x,y,z)` | `y/z` 落栈 `-8/-16(%r13)` | `push %rbx/%rbp` | P0-2 |
| `sumloop` | 每轮 `jge` + `jmp`，另带 `mov %edx,%edx; mov %ecx,%ecx` | 单条 `jne` 指针循环 | P0-3/P1-1 |
| `unsigned div7(unsigned)` | `div %ecx` | magic `imul+shr` | P0-5 |
| `int field(struct S*)` / `addi` | `movsxd (%rdi),%rax` + `lea` | `movl` + `addl`（1 条 memory ALU） | P0-4 |
| `use_small` / `muladd` | `lea`+`lea` / `shl`+`lea` 两条 | 单条 `lea disp(,%rdi,scale)` | P0-6 |
| `if (x>10) return x*2; else return x+1;` | 分支保留 | `cmovge` | P1-3 |
| `int arrfill(...)` | 每轮 `movsxd` + 2 分支 + 自搬移 | 识别为 memset/展开 | P0-3/P1-1/P1-2 |

**附带发现（先单独立案，不混入性能代码）**：探针 `unsigned char loadb(const unsigned char *p){return p[3];}`
的 `dcc -O2 -S` 文本产物是 `movzbl (%r11), %r8d; ret`，但同源 `-c` 对象
`objdump -d` 是 `movzbl 0x3(%rdi), %eax; ret`（运行结果恰好正确）。这说明 `-S`
文本渲染路径至少有一处与对象字节不一致；在它修好之前，本轮所有性能验收以
`objdump`/`-c`/运行结果与 MIR dump 为准，不把 `-S` 文本 diff 当唯一真源。

---

## 3. GCC / LLVM / DCC 分层对照：差距落在哪一层

| 阶段 | GCC（参考文档） | LLVM（参考文档） | dcc 位置 | 本轮差距 |
|---|---|---|---|---|
| 高层优化 | Tree-SSA：fold/ccp/forwprop/dom/vrp/ivopts/loop rotate/vectorize | IR opt：instcombine/simplifycfg/GVN/LICM/indvars/loop-rotate/SROA/DSE/inline | AST 管线 `src/optimize/opt/pipeline.rs` + `src/optimize/loop_opt/`；SSA 管线 `src/ssa/passes.rs` | 常量除法缺失；`ivop` 空壳；无 loop rotate；赋值结果重读；SSA rebuild 引入 phi 拷贝/栈临时 |
| 中端事实与内存 | GIMPLE alias/DSE/VN 以 SSA 值+内存 SSA 表达 | LLVM IR 以 SSA 值+显式 load/store/alias 表达 | SSA→AST rebuild (`src/ssa/rebuild.rs`, `expr_rebuild.rs`) 后再 `lower.rs` 重下 MIR | **重建丢失 SSA 值/内存事实**，是很多多余 mov/load/phi 拷贝的总根因 |
| 指令选择 | RTL combine/expand | SelectionDAG/GlobalISel | `src/codegen/x86_64/mir/isel.rs` + `lower.rs` | load 宽度/符号扩展、LEA 融合、cmov/if-conversion 不足 |
| 寄存器分配 | RTL IRA/LRA（live range split、spill cost、remat） | Greedy/RegAllocFast（hints、split、spill weight） | `src/codegen/x86_64/mir/regalloc.rs` 图着色 | coalescing 抢在 cross-call 偏好之前；整 vreg spill、无 live-range split；无返回寄存器 hint；`compute_block_weights` 只有 1/9 两档 |
| 机器层/布局 | RTL sched/peephole/block placement | Machine IR peephole/layout | `frame.rs` + `emit.rs` | 无 loop rotation/通用 backedge 布局；32 位自搬移保留；`test/cmp`、`setcc` 扩展、短编码未做成本模型 |
| 编译期 | pass manager 分组 | NewPM 分组 | MIR path 仍先跑 SSA/AST 及 legacy regalloc 再 `strip_auto_homes`（`emit.rs:4371-4376`） | 有重复工作；`ivop` 假 changed；大 TU RSS 仍需护栏 |

对应结论：**GCC Tree-SSA ≈ LLVM IR 优化 ≈ dcc 的 SSA/AST 层；GCC RTL ≈ LLVM MIR ≈
dcc MIR 层**。dcc 的很多问题其实是“SSA 层该做的没做/重建后丢了，指望 MIR 块内
窥孔补”，这正是为什么继续加单块规则收益递减。

---

## 4. P0：低风险、高确定收益（建议先做）

> 顺序建议：P0-1 → P0-2 → P0-3 → P0-4 → P0-5 → P0-6。每项独立提交、独立 A/B；
> 默认开启前同批配对 + 全量门禁；保留 `DCC_*=0` 回退。

### P0-1：赋值表达式结果不再回读内存；DCE 删除死非 volatile Load

**证据/源码**

- `src/ssa/lower.rs:147-195`（`lower_lvalue` 的 Deref 分支）：Store 后无条件
  发 `Load`，注释明确说这是为了“赋值表达式的值”。Index（`:196+`）与 Member
  同类；volatile 局部反而已经用 `Cast` 而不是再读（`:159-172`）。
- `f.c` 的 SSA dump：`Store ...; _tstore_1 = Load{...}; Ret`；MIR dump 也保留
  `store32; load32s`。
- `src/ssa/passes.rs:356-445`：`dead_inst_elim` 保留集合不含 `Load`；
  `:7612` 的 DSE 注释已经承认“`*(&x)=1` 会紧跟一条没人用的 `_tstore = Load`”，
  说明该冗余是已知但未清理的存量。

**改法**

1. **值的语义**：赋值表达式结果按 C11 6.5.16p3 是左值转换后的存储值，可直接由
   `src` 经过一次 `Cast` 到左值类型得到（与现有 volatile 分支同口径）；对普通标量
   `Deref/Index/Member` 不再发 `Load`。位域/联合体/可能产生布局差异的复杂形态可先
   保留 Load（后续单独覆盖），避免语义风险。
2. **兜底 DCE**：扩展 SSA `dead_inst_elim` 删除“dest 未被使用且非 volatile”的
   `Load/IndexLoad/MemberLoad`（仍保留 volatile、inline asm memory、可能 trap 的
   保守形态；可先限定为 `lower_lvalue` 生成的 `_tstore_*` 形态，再放宽到普通
   load）。MIR `cleanup_machine` 的纯 def 清理也可增加同样规则（非 volatile、
   dest 死、无 call_group）。
3. 由于 `load` 被删后，原先为了 `load32s` 的符号扩展也一起消失；`return (*p=v)`
   这类仍走 `Cast`，不损失截断/符号语义。

**验收**

- 探针 `f/g/h/k/swap/loopassign/inv` 汇编与 gcc 形态一致（不再有 store 后重读）。
- 新增 fixtures：`assign_result_discarded.c`、`assign_result_used.c`（含窄类型
  `char/unsigned/bitfield` 截断）、`volatile_assign_result.c`（volatile 仍保留读）。
- SQLite `--verify` 哈希不变；callgrind `main` 总 Ir 与 `STORE_LOAD/REG_LOAD`
  分类下降；对象 `.text` 下降。
- 回退：`DCC_DCE_LOADS=0`（或复用 `DCC_OPT_SKIP` 名称）只关死 load 删除；
  赋值改 Cast 单独开关，便于定位。

**风险**：删“可能 fault 的 load”会改变非法指针/信号行为，但 C 语义下非 volatile
死读不可观察；保留保守白名单、先只删赋值结果临时量可把风险降到最低。

---

### P0-2：寄存器分配：跨 call 虚拟值不得被 coalesce 进 caller-saved 物理寄存器

**证据/源码**

- `call1` 的 `[ra]` dump：入口 `mov64(%2:%rdx, Phys(rdx))` / `mov64(%3:%rcx, Phys(rcx))`
  被 coalescing 合并，随后 `%2/%3` 跨 call 活跃，只能
  `spill_store64 slot0/slot1`，函数尾部再 reload；而 gcc 用 `%rbx/%rbp` 承载。
- `regalloc.rs:1254-1258` 注释说“跨 call reps 在选色时优先 callee-saved”，但
  `graph.coalesce` 已把虚拟节点合并到物理节点，颜色被物理节点钉死（`:723-760`）；
  `cross_call_reps` 只能在**未合并**的 rep 上生效。`call1` RA dump 还显示
  `gp_alloc_pool` 仍有 `rbx/rbp/r12/r14/r15` 可用，不是池枯竭。
- 返回寄存器同样没有 hint：`udiv16`/`bit` 结果不为 `%rax` 时多发一条
  `mov reg,%rax`；`cmzero` 发 `movzbq %al,%rax`。

**改法**

1. 在 `Graph::coalesce` 中读取 `window_vregs`（跨 call 虚拟 vreg 集合）：禁止把
   跨 call 虚拟节点与 **caller-saved** 物理节点合并（Briggs/George 判据里加约束）。
   或者更一般地：物理 coalescing 只允许在不增加 call-window 代价时进行。
2. 对入口参数 `mov vreg, Phys(argreg)`：若该 vreg 跨 call 且入口寄存器是
   caller-saved，优先不合并，让它在选色时落到 callee-saved（代价是入口一次
   `mov`，但省掉循环/后续 call 的栈流量）。对只跨一次 call 的短值，用真实
   push/pop 或 spill 成本比较，避免机械地抢 callee-saved 导致 prologue 保存。
3. **返回寄存器 hint**：在 RA 选色阶段给 `Ret` 操作数偏好 `%rax`/`%xmm0`
   （或 lowerer 在 ret 前显式物化一个与 `%rax` 的 Mov，让 coalescing 处理）；
   同时给调用实参/返回值传递建立 hint，减少 call 前后的 shuffle。
4. `emit_load`/`Setcc` 的窄化在 P0-4/P0-6 一起收；先别混入 RA 提交。

**验收**

- `call1` 从 `spill_store/spill_load` 变为 `push %rbx/%rbp` 形态（单次 call 场景）；
  `calllive`/多 call 混合场景对比 gcc，确认不是把 spill 换成每 call 两次
  save/restore。
- 新增 RA 单测：跨 call vreg 不与 caller-saved 合并；跨 call 形参在池足够时落
  callee-saved；无跨 call 的短命 vreg 仍优先 caller-saved；返回值 hint 单测。
- callgrind `FRAME_LOAD/FRAME_STORE/STACK_LOAD/STACK_STORE/REG_COPY` 分类下降；
  新增 `DCC_MIR_RA_CALLEE_PREF=0` 回退开关。

**风险**：增加 `push/pop` 会增大码尺寸/函数序言；必须用“跨 call 次数 × 权重 vs
一次保存”成本模型，且对 `-Os`/冷函数保守。现有 `window_saves`/`rep_cross_cost`
可复用。

---

### P0-3：循环回边清理：消除 32 位自搬移、让空 latch 块塌缩，并补 backedge 布局

**证据/源码**

- `sumloop/arrfill` 汇编每轮结尾：
  `cmp %esi,%ecx; jge exit; mov %ecx,%ecx; jmp body`。MIR `[ra]/[frame]` 显示
  latch 块只剩 `mov32(%5:%rdx,%5:%rdx); mov32(%9:%rcx,%9:%rcx); jmp bb4`。
- `frame.rs:1836-1864`（`strip_post_ra_noops`）与 `emit.rs:158-166`
  （`emit_mov_rr`）对 `width==4` 的自搬移**故意保留**，理由是“清零高 32 位”；
  但这里的 dst/src 都是 32 位 MIR 值，后续使用要么是 32 位运算要么经过显式
  `Convert 4→8 signed`，高 32 位不是该 vreg 的语义。真正需要清零的地方应通过
  显式 `Convert`/宽度约定表达，而不是给每个 phi copy 留一条自搬移。
- `frame.rs:1651-1810` 的布局只对“空 `Jmp` 块”做别名；有指令的 latch 不塌缩，
  且布局不会把 latch 放到 header 前形成回边 fallthrough；没有 loop rotation。
- `cfgopt.rs:620-900` 的 phi copy 折叠只处理链式拷贝，不处理“拷贝被 RA 合并后
  变成 self-move”的宽度语义。

**改法（两步）**

1. **语义收口**：明确 MIR 中 `width<8` 的 vreg 只保证低 `width*8` 位有意义；
   所有需要 64 位值的路径必须有显式 `Convert`（lowerer 当前确实会插 `convert`，
   如 `sumloop` 的 `convert 4→8 signed`）。这样 `width=4` 的同寄存器 self-move
   在 RA 后可以删除，`strip_post_ra_noops`/`emit_mov_rr` 可统一恢复为
   “同寄存器 Mov 一律 no-op”，只对显式 `Convert` 保留 `mov %edx,%edx` 需要。
   同时给 verifier/单测加不变量，防某个 64 位使用漏插 Convert。
2. **空 latch 塌缩 + 回边布局**：自搬移删除后空 latch 会被 `canonicalize_targets`
   别名到 header（`frame.rs:1657-1715`），`jge` 的直接目标变成 header，回边
   unconditional `jmp` 消失。对仍含真实 phi 拷贝的 latch：
   - 在 `layout_block_order` 中对**只有单个后继且目标为 header 的 latch** 做
     循环旋转布局（把 latch 放在 header 前，或把条件取反让回边为条件跳转的
     fallthrough）；
   - 使用循环回边权重（当前 `compute_block_weights` 给循环体 9、外部 1）决定
     分支方向与 fallthrough；
   - 在 `cfgopt` 中把单前驱 latch 的 Mov 尽量前移到分支边（不破坏临界边）。

**验收**

- 探针 `sumloop/sum2/inv/arrfill/loopassign` 每轮分支数从 2 降到 1，消除
  `mov r,r`；与 gcc-O2 每轮指令数差 ≤2（不计还没做的 IV/常量除法）。
- 新增 MIR 单测：32 位 self-move 删除；64 位显式 Convert 保留；空 latch 别名；
  带真实拷贝的 latch 旋转后不产生额外 jmp；分支目标正确。
- disasm snapshots 更新并人工审查；`make opt-eq`/bootstrap 全绿。

**风险**：宽度语义改动最容易出误编译；必须先做 verifier 不变量 + 针对
`int→long`、负号、数组索引、返回值 ABI 的定向夹具，再打开默认。

---

### P0-4：32 位 `int` load/运算使用 32 位机器操作（不再无条件 `movsxd`）

**证据/源码**

- `emit.rs:589-625`：`Load` 的 `width==4 && signed` 无条件发 `REX.W 0x63`
  (`movsxd`)，即使目标 vreg 只有 4 字节宽，后续运算是 32 位 `lea32`。
- 探针：`field`、`ldadd`、`addi`、`swap` 全是 `movsxd`；`ldi` 是
  `load32s + convert(4→8 signed)`，最终也成 `movsxd`；`ldu` 已经是 `mov`，但
  dcc 对 `addi` 无法用内存源 `addl`。
- MIR lowerer 对真正的 64 位使用已插 `convert`（`ldi` 的 `[lower]` dump 可见
  `load32s(Virt(1)); convert(Virt(2), Virt(1), 4s→8s)`），因此 load 自身不需要
  提前把 64 位高半部符号化。

**改法**

1. 将 `Load width=4` 的发射改为 `movl`（`0x8B` 无 REX.W，写 32 位寄存器零扩展
   高半部）——与 `width=4 unsigned` 一致；纯 32 位消费者（`addl/lea32/cmp32`）
   不再需要符号扩展。
2. 在 isel/frame 增加 **Load+SExt 融合**：若 `load32s` 的结果唯一被
   `Convert 4→8 signed` 使用（中间无其他使用），直接配成 `movsxd` 一条；同理
   内存源 ALU 可以折叠 `Load + Alu` 为 `AluMem`/`MemAlu`（现有 `fuse_memory_ops`
   已覆盖部分 `AluMem`，本项补 32 位 load 形状）。
3. 检查 `Alu/Shift/Cmp/Lea` 的宽度选择：优先 32 位操作（避免 REX.W、缩短编码），
   并让 `emit_load`/`emit_store` 的目标宽度与 vreg 语义一致。`Setcc`/`CmpSet`
   产生 0/1 时用 `xor %reg,%reg; setcc %reg8` 或 `movzbl %al,%eax` 替代
   `movzbq %al,%rax`；`cmp $0` 改 `test`（见 P0-6 一起做也可）。
4. 保留 8/16 位 load 的符号/零扩展（C 默认整型提升需要），但结果写 32 位寄存器，
   不再制造 64 位 REX.W 依赖。

**验收**

- `field`/`ldadd`/`addi` 生成 `movl`+`addl/lea` 形态，`ldi` 仍为单条
  `movslq`（融合成功），`ldu`/`loadb` 不变。
- 新增 MIR emitter 单测：32 位 signed load 不是 movsxd；Load+SExt 融合；
  窄有符号/无符号扩展语义保持。
- 对象 `.text`、`-S` 静态指令数下降；callgrind 总 Ir 不升；全套 `cargo test`、
  `make opt-eq`、bootstrap 通过。

**风险**：若是否存在“32→64 隐式零扩展依赖”未查清，删 `movsxd` 会错值；
必须用 verifier/单测确保所有 64 位消费点都有显式 Convert，并在 `-O0..-O3`
四档跑等价门禁。

---

### P0-5：常量除法/取模 strength reduction（非 2 的幂）

**证据/源码**

- `src/ssa/passes.rs:486-520` 的 `strength_reduction` 只把 `Div/Mod 2^N`
  转 `Shr/And`；`Div 7` 留到后端变 `div %ecx` / `idiv`。
- 探针 `div7`、`umod7` 与 gcc 差距明显；SQLite 的哈希/索引/进制转换等路径
  常用常量除法。

**改法**

1. 在 SSA 层为 **32 位无符号/有符号常量 Div/Mod** 生成 magic multiply：
   无符号用 `mulhi(x, M) >> s`（先实现 32 位：`(u64)x*M >> (32+s)`，SSA 用
   `Cast to long` + `Mul` + `Shr` + `Cast`，或增加专用 MIR `MulHi` 避免依赖
   前端常量宽度）；有符号按 Hacker's Delight 的加 bias/shift 方案，取模再
   `x - q*d`。
2. 64 位版需要 `MulHi64`/`imul` 的 128 位积，MIR 当前没有显式 high-mul 指令；
   先引入 `MulHi { dst, a, b }`（固定/隐式 `%rax/%rdx` 或 RA 可表达的双输出），
   再推广到 64 位。
3. 在 SSA `known_bits`/fold 中补常数除法的常量折叠测试；对 `INT_MIN / -1`
   等 UB/陷阱形态保持原样，不做魔改；对 `unsigned short/char` 先按 C 提升到 int
   后的宽度做。

**验收**

- `div7/umod7/divs7` 与 gcc 同样无 `div/idiv`；新增 32/64 位 signed/unsigned
  正负边界、除数为 1/2/3/5/7/10/1000、取模结果校验夹具。
- 单测覆盖 magic 生成公式与 signed 修正；`make opt-eq` 0 diff；SQLite 哈希不变。
- 若 64 位 `MulHi` 涉及 ABI/RA 改动，先只默认开启 32 位版本，64 位走开关。

**风险**：有符号 magic 常数/溢出边界算错会产生静默错值；先做数学公式单测和
随机差分（生成大量随机 `x` 与宿主 gcc 跑结果比对）再上默认。

---

### P0-6：LEA 融合与短编码小平移（成本模型优先，不堆散窥孔）

**证据/源码**

- `use_small`：`lea (%rdi,%rdi,2),%eax; lea 1(%rax),%eax` 两条；`muladd`：
  `shl $3,%edi; lea 5(%rdi),%eax` 两条；gcc 各一条 `lea disp(,%rdi,s)`。
- `isel.rs` 的 `fuse_address_ops` 只覆盖部分 `Lea` 组合（`isel.rs:584+`），
  strength reduction 把 `Mul 2^N` 变 `Shl` 后不再被 LEA 融合；`Lea` 后接
  `Add imm` 未折进 `disp`。
- `cmzero`：`cmp $0,%edi; sete %al; movzbq %al,%rax` vs gcc
  `xor %eax,%eax; test %edi,%edi; sete %al`。

**改法**

- 在 **MIR 选择/cleanup** 层增加模式：
  `Shl x,N (N=1..3) + Add/Lea disp` → 单条 `Lea dst,[x*2^N+disp]`（要求 flags
  不被使用、中间值唯一使用）；
  `Lea t,[base+index*s+disp1] + Add/Lea disp2` → 合并 `disp1+disp2`（32 位
  `disp` 范围检查，溢出则保留）。
- `CmpSet` 的 0/1 结果改 32 位定义（`xor dst,dst; setcc dst8`），`cmp $0` →
  `test`；`emit_mov_rr` 对 32 位返回/heap 结果避免不必要的 64 位搬移。
- 所有变换只在 `FlagEffect` 证明 flags 未使用、且源 vreg 唯一使用/可杀死时做；
  以 `-O2` 实测收益为准，不引入无条件规则。

**验收**

- 探针 `use_small/muladd/cmzero/bit/udiv16` 指令数接近 gcc；对象 `.text` 下降；
  新单测覆盖 flags 活跃的负例（不能融合）。
- 与 P0-1/P0-3 的改进分开提交，避免无法归因。

---

## 5. P1：循环与内存（中期，围绕“均匀 1.8×”的主要来源）

### P1-1：真正的归纳变量优化 / 指针强度削减

- **现状**：`ssa::passes::ivop` 是空壳（`764-787`），只扫描 `Mul iv` 并返回
  `changed=true`，既不生成变换，还会让 SSA 小不动点多跑轮次/使事实失效
  （纯编译期浪费）。`sumloop/sum2/inv/arrfill` 每轮都保留 `movsxd` 索引与
  32 位 `i` 更新。
- **方案**：
  1. 先把 `ivop` 改为准确返回 `false`（或实现后按真实 changed 返回），消除
     假 changed 的编译期开销。
  2. 在 SSA 层识别 canonical counted loop（`i=0; i<n; i++` 或可证明等价，
     循环体不重写 i，exit 条件无溢出风险）。把地址使用 `base + i*scale` 改为
     **指针/64 位偏移归纳变量**：preheader 计算 `end = base + n*scale` 或
     `i64` 计数，latch `ptr += scale`；比较用 `ptr != end` 或 `i64 < n64`。
  3. 有符号 `int` 循环的合法性：C 语义下 `i<n` 且 n 为 int 时循环内 `i` 不会
     越过 `INT_MAX`（到达 n 即退出），可安全用 64 位偏移；仍用 range/facts
     证明，无法证明则保留原样；默认遵循 `-fno-strict-overflow` 现有语义。
  4. MIR 层负责把 `base + i*scale` 折成 `[base+index*scale+disp]` 或指针增量；
     x86 不能同时 `add` 内存目标与指针也算，按 MIR 成本选。
- **收益**：去掉每轮 `movsxd`、32 位 `lea` 更新，指针循环降到 gcc 形态；
  对所有数组遍历/解释器循环有效。**验收**：sumloop 每轮 ≤2 条循环控制/地址
  指令，和 gcc 差距 ≤1 条；`DCC_SSA_OFF=ivop` 回退 A/B。

### P1-2：loop rotate / 机器级循环规范化；MIR 展开与成本模型

- 在 MIR pre-RA 增加 **loop rotation**（或先在 SSA CFG 做）：把 header 条件
  检查移到 latch，减少 preheader 检查块与回边无条件跳转；与 P0-3 的布局互补。
- 在 MIR 上支持小常数 trip count 循环展开（-O2 保守，-O3/PGO hot 才放宽），
  复用现有 AST `loop_opt` 的识别但避免在 AST 层制造大量临时量；配 `DCC_MIR_UNROLL`
  开关和代码尺寸/编译期预算。
- 沿用已有 PGO hot 阈值，不重走“裸放开内联/展开”老路。

### P1-3：if-conversion 扩展到小型 return/赋值菱形

- 现状 `lower_selects` 只处理 MIR 整数 GP `Select`（`isel.rs:1557+`），
  前端 `if (cond) return a; return b;` 仍保留分支（探针 `branch`）。
- 方案：在 MIR cfgopt/isel 识别 `Branch` 的 two-arm 单块菱形（无 call/volatile/
  多内存副作用，纯计算/单一赋值/返回），转换为 `Select`/`Cmov` 或条件 move；
  保留 `keep_diamond` 给异常/缺页/昂贵分支与不可投机形态。
- 注意 GCC 邮件列表里 cmov vs branch 的结论：cmov 不是无条件更快。默认只对
  小且可证明无副作用、分支难预测的形态做；PGO 有分支频率时按频率选，加
  `DCC_MIR_IFCONV` 开关和 A/B 门禁。

### P1-4：内存优化补齐（load CSE/store-to-load/DSE/别名）

- P0-1 解决赋值结果重读后，继续扩展 MIR `gvn::forward_memory_ops`
  （`gvn.rs:3034+`）与 SSA `cross_block_load_cse/dse2`：
  - 跨基本块的非 volatile load 转发/死读删除，处理 `base+disp` 部分重叠；
  - 对 `restrict`、局部栈槽、只读全局做更精确 alias；
  - 避免破坏 volatile/asm memory/call 屏障。
- 目标：callgrind 的 `FIELD_LOAD/FIELD_STORE/FRAME_*` 进一步下降；所有变换
  配 alias/volatile 反例单测。

### P1-5：RA 质量第二轮（live range splitting/spill 代码）

- 在 P0-2 修好 call-live coalescing 后，再做：
  - 热循环内 spill 的 live range split（短区间重载/复用寄存器）；
  - 把 `block_weights` 从 1/9 两档升级为真实 PGO/分支概率驱动（当前
    `regalloc.rs:855-908` 只有回边加权，所有非循环块 1.0）；
  - 改进 spill slot 复用与 reload 折叠（已有 `reuse_spill_loads`/`fuse_spill_loads`）；
  - 保留 `hotness_spill_factor`，但把“跨 call 次数 × 权重”纳入统一代价模型。
- 验收用 callgrind FRAME/STACK 分类 + 大函数编译期/RSS 护栏。

---

## 6. P2：架构与编译期复利（避免继续在重建后打补丁）

### P2-1：减少/取消“AST 重建后重下 MIR”的信息损失

- 现状：SSA 优化 → 重建 AST（phi 落版本/临时量）→ MIR lower 重新建 SSA
  （`emit.rs:4387+`）。这会把已经知道的 SSA 值关系/扩展/内存事实丢掉，再靠
  MIR 层补 GVN/LICM/转换；也是 phi copy、临时槽、栈流量的历史根因。
- 分两步：
  1. **短期**：在 MIR 默认路径跳过 legacy SSA regalloc 的 `deliver` 工作
     （`run_ssa_passes` 中 SSA 仍做优化，但 MIR 会 `strip_auto_homes`，所以
     可让 pipeline 知道“将由 MIR 分配”而省去家绑定/冲突复核；注意保留 SSA
     重建所需的 liveness 事实）。收益是编译期与 AST 噪声减少。
  2. **中期**：探索 SSA `Function` 直接降到 MIR（两者数据结构已有相似字段），
     让 AST 层只做高层变换，消除 SSA→AST→MIR 的语义/性能泄漏。需单独设计文档
     与正确性门禁，不混入 P0/P1。

### P2-2：PGO 块级频率 / 优化分组对齐

- 当前 PGO 只把函数标成 hot/cold（`is_hot/is_cold`、inline/unroll 阈值），
  MIR 布局/RA 只有 1/9 两档静态权重。下一步把 callgrind/PROF 的块/分支权重
  接入 `compute_block_weights`、布局、if-conversion、spill 决策。
- 对齐 GCC `Optimization-groups`：明确 `-O1/-O2/-O3` 各跑哪些 pass；当前
  `-O1` 仍走 legacy，而 `-O2` 默认 MIR 且 MIR 内全跑，存在档位语义漂移。
  评估先在 `-O1` 打开 MIR（需按 `opt_level` 裁剪 MIR pass 控制编译期），可同时
  缩小 `-O1` 的 1.6× 差距。

### P2-3：内联与展开复评

- AST inliner 已有成本模型，但 shape 类（声明初值/`x += f()`）在 O2 默认关，
  是历史上“per-site 临时量开销导致慢 1.4–1.9%”的结论（`inline.rs:240-267`）。
  在 P0-1/P0-3 去掉多余 Load/Mov/临时量后重新配对测量；若每站点开销下降，
  再把 shape 纳入 `-O2` 成本模型，而不是直接放开预算。
- MIR inliner 仍保持 opt-in（编译期/RSS 成本高，历史 Ir 仅 −0.3%）；等
  P2-1 消除重复 SSA 构建后再评估。

---

## 7. 明确不做 / 止损线

沿用已有实测否决，不在本轮重提：

| 方向 | 不改的理由 |
|---|---|
| 直接扩大寄存器池 / 把 `%r10` 纳入分配 | 历史实测静态/动态变差；`%r10` 是编码器隐式 scratch |
| 无成本模型地放开内联预算 / MIR inline 默认开 | 历史 .o +118%、编译 8.6×、RSS 高，收益天花板 ≤5% |
| 通用 `push %r; ...; pop %r` 窥孔 | 语义/rsp 账/CFG 屏障复杂，历史收益 ~0.06% |
| 默认切 `DCC_MIR_RSP_FRAME=1` | 源码注释记录 +20 KB .text/+4.4k 指令（SIB 编码代价），先做 P0-4/P0-6 缩短编码再评 |
| memset 循环识别作为首个方案 | 历史收益负/微小；先做 P0/P1 的真实循环质量 |
| 继续堆无模型的块内窥孔 | 质量文档已证伪；本轮只做有源码证据的 6 项与成本模型内的变换 |

止损：任一改动导致 SQLite `--verify` 哈希变化、`make opt-eq` 出现 OPT-DIFF、
或同批配对 10 轮中位数回退 >1% 且无 Ir 改善，立即回退并保留开关；单函数
编译期/RSS 超过现有护栏阈值也回退。

---

## 8. 验收、测量与夹具

### 8.1 每项都必须跑的机器门禁

```bash
cargo build --release
cargo test --lib && cargo test --test integration
make test
make opt-eq          # 0 OPT-DIFF / 0 COMPILE-FAIL
make bootstrap       # dcc0 -> dcc1 -> dcc2 逐字节/语义
make rex-hygiene
cargo clippy --all-targets -- -D warnings
```

正确性快照：disasm snapshot 有变化必须人工审查 diff；新增 `tests/fixtures/opt/`
探针（对应 §2.2 表：`assign_result_*`, `ra_call_live`, `loop_latch`, `int_load`,
`const_div`, `lea_fuse`, `ifconv_return`）。每个探针同时验证 `-O0/-O1/-O2/-O3`
与宿主 gcc 输出一致。

### 8.2 性能读数（同机同批配对，禁止跨会话比绝对 ms）

```bash
# 图灵机基准（现有口径）
RESULTS_DIR=/tmp/phase5-bench TM_DIR=/root/benchmark-claude-code-compiler/tm \
  ROUNDS=3 REPEAT=2 COMPILE_ROUNDS=3 COMPILE_REPEAT=2 \
  DCC=/root/dcc/target/release/dcc bash scripts/perf/bench_vs_gcc.sh

# SQLite speedtest1 正确性 + 墙钟（复用既有 run 脚本/手工编译）
# 对象：当前 dcc -O2 vs gcc -O2，记录 .text、帧大小、编译 wall/RSS
# 动态归因：valgrind --tool=callgrind --dump-instr=yes ...
bash scripts/perf/ir_category.sh --pair gcc.out=/tmp/gcc.bin dcc.out=/tmp/dcc.bin \
  --func sqlite3VdbeExec

# 编译期/RSS 护栏（MIR）
DCC_MIR=1 DCC_MIR_STATS=1 DCC_MIR_PASS_TIME=1 DCC_MIR_BUDGET_US=1 ...
```

记录口径：同批轮转、中位数、配对差/CI；分开记录静态 `.text`、动态 Ir 分类
（FRAME/STACK/FIELD/REG_COPY/EXTEND/ALU/BRANCH）和墙钟；PMU 不可读时不要写 IPC。

### 8.3 预期阶段目标（先作为假设，按实测修正）

- **P0 完成**：探针全数达到 §4 形态；SQLite callgrind 总 Ir 明显下降
  （目标先看 ≥5%，由 P0-1/P0-2/P0-3 合计贡献），对象 `.text` 下降，运行时目标
  从 1.79× 压到 **≤1.55× gcc-O2**；图灵机 ≤1.4×。
- **P1 完成**：循环探针每轮指令数与 gcc 差 ≤1–2 条，SQLite 目标
  **≤1.4× gcc-O2**（累计），`-O1` 不再因 legacy 停留在 1.6×。
- **P2 完成**：架构上消除重复 SSA 构建与事实丢失，向 ≤1.2–1.3× 演进；
  编译期不慢于现基线（dcc -O2 仍应快于 gcc -O2）。

---

## 附录 A：本轮探针汇编摘录（证明根因，非最终性能数字）

```asm
; f: *p = v
dcc:
    mov %esi,(%rdi)
    movsxd (%rdi),%rax   ; ← 写后为赋值结果重读，且被 DCE 放过
    ret
gcc:
    movl %esi,(%rdi)
    ret

; call1(long (*f)(long), long x, long y, long z)
dcc:
    push %r13
    mov %rsp,%r13
    sub $16,%rsp
    mov %rdi,%rax
    mov %rcx,-8(%r13)    ; y/z 落栈：coalesce 抢到了 %rdx/%rcx
    mov %rdx,-16(%r13)
    ...
gcc:
    push %rbp
    push %rbx
    ...

; sumloop
dcc:
.Lbody:
    movsxd %edx,%rax
    movsxd (%rdi,%rax,4),%rax
    lea (%rax,%rcx,1),%ecx
    lea 1(%rdx),%edx
    cmp %esi,%edx
    jge .Lexit
    mov %edx,%edx         ; ← 32 位自搬移（高 32 位零扩展语义被过度保留）
    mov %ecx,%ecx
    jmp .Lbody            ; ← 第二次分支
gcc:
    addl (%rdi),%eax
    addq $4,%rdi
    cmpq %rdx,%rdi
    jne .Lloop

; div7 / field / use_small
dcc div7:   mov %edi,%eax; mov $0,%edx; mov $7,%ecx; div %ecx; ...
gcc div7:   imulq $613566757,%rax,%rax; shrq $32,%rax; ...
dcc field:  movsxd (%rdi),%rcx; movsxd 4(%rdi),%rax; lea (%rcx,%rax,1),%eax
gcc field:  movl (%rdi),%eax; addl 4(%rdi),%eax
dcc muladd: shl $3,%edi; lea 5(%rdi),%eax
gcc muladd: leal 5(,%rdi,8),%eax
```

---

## 附录 B：相关源码入口索引

| 主题 | 位置 |
|---|---|
| AST 优化管线顺序（含 SSA 往返） | `src/optimize/opt/pipeline.rs`；`src/session/driver/pipeline.rs:1101+` |
| SSA pass 顺序 / DCE / strength reduction / ivop | `src/ssa/passes.rs:49-272`, `:356-445`, `:486-520`, `:764-823` |
| 赋值表达式 Store+Load | `src/ssa/lower.rs:62-260`（尤其 `:147-195`） |
| MIR 管线顺序 | `src/codegen/x86_64/mir/isel.rs:41-75` |
| MIR lowering / 调用 / 帧 / RA | `src/codegen/x86_64/mir/lower.rs`, `regalloc.rs`, `frame.rs`, `emit.rs` |
| RA 池 / coalescing / 选色 / 权重 | `mir/ir.rs:1135-1153`；`regalloc.rs:723-760`, `:1120-1265`, `:1445-1520`, `:855-908` |
| 32 位 load / self-move | `mir/emit.rs:158-166`, `:589-625`；`mir/frame.rs:1836-1864` |
| 布局 / 空块别名 / 循环回边 | `mir/frame.rs:1651-1810`；`mir/cfgopt.rs:620-900` |
| 测试/基准/门禁 | `scripts/perf/bench_vs_gcc.sh`、`scripts/perf/ir_category.sh`、`scripts/opt/mir_coverage_scoreboard.sh`、`Makefile` |
