# 下一步性能优化方案（基于 SQLite 产物级实测，2026-12-17）

> 状态：方案（未落地）。事实来源是本机 `sqlite3.c` 3.54.1 的交叉 A/B 与 callgrind
> 归因，命令可复制（§6）。姊妹文档：`docs/reports/dcc-codegen-quality-gap.md`（根因与历轮实测，
> 下称「质量文档」）、`docs/design/cross-block-regalloc-plan.md`（全局分配设计）。
>
> **一句话结论**：当前 dcc 编译的 SQLite 比 gcc `-O2` 慢约 1.8×，差距**均匀覆盖所有
> 测试项**（1.5–2.3×），不是单点热点；绝对热点是 `sqlite3VdbeExec`（动态指令 26.3%）。
> 经逐层归因与排除法，唯一尚未开采的大杠杆是**全局寄存器分配 + 帧槽流量削减**；
> 本方案先落地一个精准、低风险、**已实测存在 166 对冗余**的切入点（§3 P1），
> 再为大局（§4 P2）建立代价模型，明确不去重走已否决的方向（§5）。

---

## 1. 本次实测读数（新采，与质量文档同口径）

| 量 | gcc 13.3.0 | dcc 当前工作树 | dcc/gcc |
|---|---:|---:|---:|
| `sqlite3.o` 体积 | 1,499,064 B | 2,374,272 B | 1.58× |
| speedtest1 墙钟（`main,cte,orm,fp --memdb`） | 4.10 s | 7.30 s | 1.78× |
| 动态 Ir（`--testset main`，callgrind） | — | 32.53 G | — |

分项比值（dcc/gcc）覆盖 30 个测试项，最低 1.45×、最高 2.29×，**无一接近 1×**：
`LIKE/FROM` 扫描 2.29×、数字 BETWEEN 2.27×、printf 2.18×、Mandelbrot 2.13×、
CREATE INDEX 1.68×。均匀性排除了「某个算法/内建函数拖后腿」，指向代码生成的系统性开销。

`sqlite3VdbeExec` 动态指令归因（callgrind `--dump-instr`，`scripts/perf/ir_category.sh`）：

| 类别 | gcc Ir | dcc Ir | 增量 | 倍数 |
|---|---:|---:|---:|---:|
| FRAME_LOAD | 0.136 G | 1.243 G | **+1.107 G** | 9.16× |
| FRAME_STORE | 0.059 G | 0.844 G | **+0.785 G** | 14.29× |
| FRAME_RMW | 0.002 G | 0.166 G | +0.164 G | 90.9× |
| STACK_PUSH（push/pop） | 0.013 G | 0.466 G | **+0.453 G** | 36.9× |
| FIELD_LOAD | 0.372 G | 0.847 G | +0.474 G | 2.27× |
| REG_COPY | 0.380 G | 0.634 G | +0.255 G | 1.67× |
| EXTEND | 0.139 G | 0.408 G | +0.269 G | 2.94× |
| ALU / BRANCH | — | — | +0.366 / +0.248 G | 1.49 / 1.29× |
| ADDR_CALC | 0.481 G | 0.147 G | **−0.334 G** | 0.30× |

`ADDR_CALC` 反向少 0.334 G，证明质量文档 §2.4 的成员地址折叠**已生效**；剩余钱在
帧槽流量（LOAD+STORE+RMW 合计 +2.06 G）与 push/pop（+0.45 G）。

---

## 2. 结构性根因（为何「调参式」优化已到头）

质量文档 §6/§7 已把边界钉死，本方案完全继承：

1. **家池只有 4 个 callee-saved**（`rbx/r12/r14/r15`），变量值需经求值寄存器搬运，
   帧基址写死 `%r13`。局部槽流量占总差距 44.6%（文档 `:626`）。
2. **所有块内判据已挖尽**：每轮改动动态 Ir 只有 ±0.5%，批次噪声就有 ±1.5%，
   只有同批配对才可信。继续加窥孔规则被文档 `:1912` 明确否决。
3. **两个 2× 热核卡在 analysis-only**：`sqlite3VdbeExec` / `luaV_execute` 因
   间接派发无法进全局分配管线（文档 `:1908-1910`）。
4. 唯一未开采的：文档 `:1977-1979` 点名的 **SSA 值级全局分配 + spill/版本/活性
   联合代价模型**，且要求「先做模型与代表性热函数，不先撒候选」。

本方案据此分两级：P1 是**发射点白名单精准扩展**（不改分配模型、命中已实测的 166 对
冗余），P2 是**为全局分配建代价模型**（大工程，先做热函数可行性）。

---

## 3. P1（已落地）：取地址路径 `&arr[i]` 的下标求值不再押基址

> **2026-12-17 落地记录**：本节的落点假设在实施中被实测推翻并修正。原计划是「扩展
> `rhs_only_writes_stage` 白名单以放行 Struct 成员」；实测发现白名单**已经是**最宽的
> 形态，且拒绝理由集中在 size>8 的大 struct（走 `rep movsb`，绝不能放行）。真正的
> 浪费在别处：**读路径早用白名单判断，取地址路径却一直无条件押栈**。落点因此改为
> 「给取地址路径补上同一判据」，**不扩白名单**。实测收益见 §3.4。

### 3.1 证据

`sqlite3VdbeExec` 静态 469 条 push/pop，其中 **166/167 对**满足「push %rax …
中间只写 %rcx … pop %rax」——中间的 `mov/imul/sub` 根本不写 `%rax`，保存纯粹多余。
动态 0.466 G 条，全部落在热分派循环里。典型形态：

```
mov  -0x228(%r13),%rax    ; 基址
push %rax                 ; ← 冗余
mov  0x8(%rbx),%ecx       ; 下标（只写 ecx）
sub  $0x1,%ecx
pop  %rax                 ; ← 冗余
movslq %ecx,%rcx
imul  $0x18,%rcx,%rcx
add   %rcx,%rax
```

### 3.2 定位（`DCC_PUSH_SITE` 逐调用点统计）

`push` 共 9064 处，按调用点分布：

| 调用点 | 次数 | 判读 |
|---|---:|---|
| `dispatch.rs:4995`（取地址路径 `&arr[i]`） | 3044 | **P1 落点** |
| `utils.rs:524`（`AddrKeep::OnStack`，保存目标地址） | 2682 | 另一类语义（等右值），不在 P1 范围 |
| `abi/call.rs:501` | 1324 | 栈传参 ABI，**必留** |
| `mem/load_store.rs:133` / `mem/access.rs:275` | 848 | 另一类 |

`dispatch.rs:4995` 与读路径 `lvalue.rs:455` **结构同构**，但读路径有
`rhs_only_writes_stage(idx)` 判断、取地址路径没有。逐点统计该路径 3044 处的下标
表达式：**2888 处（94.9%）已通过该判据** —— 即这些 push/pop 纯属多余。

### 3.3 改动

1. `src/codegen/x86_64/emit/expr/dispatch.rs`（取地址臂）：下标求值改用
   `rhs_only_writes_stage(idx)` 判断，命中则不押基址。
2. `src/codegen/x86_64/emit/expr/utils.rs`：新增回退旋钮 `DCC_ADDR_IDX_NOSPILL`
   （默认开）。`=0` 退回无条件押栈，产物与改动前**逐字节相同**（已实测 `cmp` 通过）。
3. `tests/fixtures/opt/rhs_stage_struct_member.c` + `tests/integration/opt.rs`
   的 `addr_index_path_does_not_spill_base_when_index_pure`：钉住三件事——
   纯下标少一对 push/pop、**下标是调用时必须仍然押栈**（否则基址被调用残值踩掉）、
   两臂运行结果一致。

**不扩白名单**：实测拒绝理由最大簇是 size>8 的大 struct（`Lookaside`/`PCacheGlobal`
等），它们走 `rep movsb` 整块拷贝、占 `rcx/rdi/rsi`，放行即错值；变量移位（ISA
强制写 `%cl`）、指针相减、`Cast→_Bool`（写 `%al`）都有已知错值反例。

### 3.4 实测收益

| 指标 | 改动前 | 改动后 | 变化 |
|---|---:|---:|---:|
| `sqlite3.o` 体积 | 2,374,272 B | 2,371,328 B | **−2,944 B** |
| 全对象 push/pop | 16,443 | 13,555 | **−2,888**（与预测的 2888 精确一致） |
| `sqlite3VdbeExec` push/pop | 469 | 165 | **−304** |
| speedtest1 墙钟（10 轮交叉配对） | 7.313 s | 7.232 s | **−1.11%** |

配对统计：5/5 轮更快，配对均值 **−1.11%**，95% CI **[−1.37%, −0.25%]**（不含 0），
t = −4.00 (df=4) ⇒ **统计显著**。

验收：`--verify` hash = `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`；
`cargo test --release` 全绿；`opt-eq` 0 OPT-DIFF；fixtures 全绿；rex-hygiene 仅
40 条基线存量债（与原始 HEAD 逐条一致，非本次引入）。

### 3.5 后续（同一族，尚未做）

`dispatch.rs:2585-2597`（**赋值**路径 `arr[i] = v`）与 `utils.rs:524`
（`AddrKeep::OnStack`）也有同形浪费，但语义不同（赋值要保住**目标地址**直到右值
算完），判据不是 `rhs_only_writes_stage`。实测赋值路径在 SQLite 上**未命中**
（诊断为 0 条），故不在 P1 范围；`AddrKeep::OnStack` 的 2682 处需要新的判据
（"右值不踩目标地址"），属下一轮。


---

## 4. P2（立项调研）：为全局寄存器分配建 spill/版本/活性联合代价模型

> **2026-12-17 调研结论**：详见 `docs/design/global-regalloc-cost-model-plan.md`。
> 关键前置发现：当前 `MAX_DISPATCH_STRICT_IR_BLOCKS = 1024` 会把 VdbeExec
> （2491 块）挡在严格路径外，`DCC_DISPATCH_STRUCT=1` 对 VdbeExec **无作用**；
> §2.22 的「严格 opt-in 11 504 / 36.701 B / 9.59 s」实际是跳过严格构建后的默认
> 路径读数，不能当 P2 验收基线。建议先做 P2-0（诊断 override 量真实严格基线 +
> 压掉重建残差），再落影子代价模型，最后才在严格 VdbeExec 上做单点替换分配。
> **进展（2026-12-17）**：`DCC_DISPATCH_STRICT_BLOCKS` 诊断 override 已加，真实严格
> VdbeExec 实测 `insn=13933/frame_mem=4381/frame=7488`（相对默认 +26.8% 静态，
> 触发 +5% 止损线）；`DCC_HOME_COST_MODEL=shadow` 影子模型已落地且产物逐字节不变。

这不是本次落地项，是 P1 验证后决定是否启动的方向。目标是把质量文档 `:626` 的
「局部槽占差距 44.6%」真正吃到。

1. **先建模型，不撒候选**（文档 `:1977` 的硬要求）：把 spill 槽成本、SSA 版本分裂、
   活性重叠与发射期「家直接读写」同账结算。输入是 callgrind 的实际帧流量
   （VdbeExec FRAME_LOAD+STORE 2.09 G），输出是「哪些 SSA 值该进家、哪些留槽」的决策。
2. **代表性热函数先行**：`sqlite3VdbeExec` 一个函数占动态指令 26.3%，先让它走
   `DCC_DISPATCH_STRUCT=1` 严格重建 + 新模型，过「编译期/静态/Ir」三道门
   （门槛见文档 `:1965`），再谈推广。此前三次「临时值进家」尝试均实测回退
   （文档 `:1441-1485`），故**必须有模型支持才重试**。
3. **不碰的雷区**：epilogue 中 callee-saved 恢复的 push/pop（ABI 义务）、
   `stack_shift` 账本（`instructions.rs:1958-1984`）、call 处的 rsp 对齐
   （`abi/call.rs`，文档 §2.2 的真实 #GP 缺陷）。

---

## 5. 明确不做（质量文档有实测否决，避免重复劳动）

| 方向 | 否决依据 |
|---|---|
| 扩寄存器池 `DCC_EXT_POOL` | 静态指令变差（文档 `:1678-1681`） |
| 形参寄存器家 `DCC_HOME_PARAMS` 调参 | 运行时噪声内（`:1682-1683`） |
| memset 内联 | 动态指令 −0.07%、运行时 +0.8%（`:1689-1700`） |
| 裸放开内联预算 | 天花板 ~5%、.o +118%、编译 8.6×；再放开即误编译（`:145-162`） |
| 函数克隆 / 继续加窥孔规则 | 缺收益模型 / 已挖尽（`:1912-1913`） |
| 通用「删 push R … pop R」窥孔 | 被 `:1912` 否决；独有 0.06% 探针（`:880`），且 rsp 账/CFG 屏障复杂；**不并入 P1** |
| P1 IF_COND gate 转正 | 本会话实测慢 4–5%、体积 +10%，保持默认关 |

---

## 6. 复现命令

```bash
S=/root/sqlite-src-3540100
DEFS="-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1"
# 编译（当前 dcc 与 gcc 对照）
(cd $S && /root/dcc/target/release/dcc -O2 $DEFS -I. -c sqlite3.c -o /tmp/perf-compare/current.o)
(cd $S && gcc -O2 $DEFS -I. -c sqlite3.c -o /tmp/perf-compare/gcc.o)
# 链接（driver.o 见 /tmp/p1-retest/obj/driver.o）
gcc -no-pie -o /tmp/perf-compare/current.bin /tmp/perf-compare/current.o \
    /tmp/p1-retest/obj/driver.o -lpthread -ldl -lm
# 分项墙钟 + hash
/tmp/perf-compare/current.bin --verify --testset main,cte,orm,fp --memdb :memory:
# 动态归因
valgrind --tool=callgrind --dump-instr=yes \
  --callgrind-out-file=/tmp/perf-compare/cgi-dcc.out \
  /tmp/perf-compare/current.bin --testset main --memdb :memory:
cd /root/dcc && bash scripts/perf/ir_category.sh \
  --pair /tmp/perf-compare/cgi-gcc.out=/tmp/perf-compare/gcc.bin \
         /tmp/perf-compare/cgi-dcc.out=/tmp/perf-compare/current.bin \
  --func sqlite3VdbeExec
# 白名单拒绝理由
(cd $S && DCC_RHS_WHY=1 /root/dcc/target/release/dcc -O2 $DEFS -I. -c sqlite3.c -o /dev/null \
   2>/tmp/perf-compare/rhs-why.log)
grep RHSWHY /tmp/perf-compare/rhs-why.log | head
```

---

## 7. 方向修订（2026-12-17，MIR 后端）

> 状态更新：P0/P1/P2 已按 `docs/design/mir-backend-next-plan.md` §7 落地；SQLite `-O2`
> MIR 接受 2262/2400 函数（94.2% 静态，callgrind main 动态约 92.5%），
> 四档 `--verify` 哈希与 legacy/gcc 基线一致。MIR 仍为 `DCC_MIR=1` opt-in，
> P3 默认化另立门禁。

P2-3 完成后，下一步不再继续 legacy 块内窥孔/4-home 调参，转为以
`src/codegen/x86_64/mir/` 为主线的覆盖率推进（当前 MIR 仅覆盖 SQLite 约 8.5%
动态指令，实测 `-O2` 整体已快约 3.0%）。参考 LLVM MIR 的显式操作数/verifier/
live intervals/内存操作数/可测试性设计，完整方案、差距矩阵、分阶段任务与验收
指标见 [`mir-backend-next-plan.md`](mir-backend-next-plan.md)。
