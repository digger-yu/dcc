# DCC 编译 Linux 内核（x86_64）操作手册

范围：用 dcc 编 Linux 7.1 / x86_64 的 `localmodconfig` 内核并起进 QEMU。
验收标准是**内核编译与链接全程不许出现 gcc**，产物用 PVH 直接引导到用户空间 `init`。
缺陷清单、实测数据与验证结论都在 [dcc-kernel-build-verify-report.md](../reports/dcc-kernel-build-verify-report.md)，本手册只写怎么做。

## 0. 构建阶段的硬规则：成功前只做增量，成功后做一次全量

验收线是「allmodconfig 全量编译通过 **且** QEMU 引导进入用户空间」。**在这条线达成之前，
构建树一律只做增量续跑，禁止推倒重来**；达成之后，才允许且要求做一次 clean 的全量复验
作为最终结论。

| 阶段 | 允许 | 禁止 |
|---|---|---|
| 验收未通过（调试期） | 换 dcc 后 `purge_stale_objects.sh` 作废旧 `.o`；`--deps` / `--src` / `--insn` 定向作废；`cleanup_disk.sh --only 1`、`--cache-prune-minutes` 腾磁盘 | `make clean` / `mrproper`、手删整棵 `*.o`、删 `include/generated`、换一个 `O=` 目录从头来 |
| 验收通过（收尾） | 一次 clean 之后的全新全量构建 + 引导复验 | 拿混版树（旧二进制 `.o` 与新二进制 `.o` 共存）的结果当结论 |

为什么调试期不许 clean：

* **时间**：allmodconfig 一轮 `-j6` 是数小时量级。clean 连宿主工具、`include/generated`、
  `.config` 一起拆，多付几十分钟，却不改变任何判据。
* **正确性不靠 clean，靠产物级判据**：`purge_stale_objects.sh` 按「`.o` mtime 早于
  dcc 二进制」+「`.comment=GCC`」两条二进制级判据删对象，正好覆盖「换编译器必须重编」的
  全部需求（第 5.1 节、第 5.2 节）。它等价于「只对受影响的 TU 做 clean」。
* **磁盘不是 clean 的理由**：构建中腾空间用 第 8 节 的 `--cache-prune-minutes` / `--only 1`，
  删的是可重建缓存与死重量，编译进度全部保留。

唯一的例外是**判据本身已经不可信**：`.cmd` 与产物对不上、`/dev/null` 被换成普通文件
（第 5.10 节）、同一个 `O=` 目录被别的 CC 动过（第 5.5 节）这类「这棵树说不清」的情况，才允许
clean 重建，且要在报告里写明触发原因。

## 1. 前置

| 项 | 值 |
|---|---|
| 内核源码 | 纯净发布树，本手册示例用 `/root/linux-pvh-src`（不带 git 元数据、不打本地补丁） |
| 依赖 | `build-essential make bc flex bison libssl-dev libelf-dev`；引导验证需 `qemu-system-x86_64` |
| dcc | 本仓库 `cargo build --release -j2` → `target/release/dcc` |
| 并行度 | 一律 `-j2` / `--test-threads=2`（内存小的机器上更高会 OOM） |
| 磁盘 | 全量构建 + include 缓存可达数十 GB，见 第 7 节 |

gcc 在这里只有一个身份：**对照基线**（`--partial` 的逐字节对拍、产物差异判定）。它不是构建工具，
构建里一旦被起起来，验收装置的 gcc 陷阱会以退出码 99 当场失败。

## 2. 四阶段验收装置

一切从 `scripts/kernel/pvh_verify.sh` 走，四个阶段可单独跑：

```bash
export KERNEL_TREE=/root/linux-pvh-src BUILD=/root/pvh-lmc3 DCC_BIN=/root/dcc/target/release/dcc

bash scripts/kernel/pvh_verify.sh --config   # 落配置（O= 外建，源码树不动）
bash scripts/kernel/pvh_verify.sh --build    # 全树 make vmlinux，PATH 上摆 gcc 陷阱
bash scripts/kernel/pvh_verify.sh --partial  # realmode 六个 .S 与 gcc -m16 逐字节对拍
bash scripts/kernel/pvh_verify.sh --boot     # QEMU -kernel vmlinux，验到 Run /init
```

环境变量：`JOBS`（默认 2）、`KCONFIG`（默认 `localmodconfig`，压力项可传 `allmodconfig`、
快速通道 `x86_64_defconfig`）、`BUILD_TARGET`（默认 `vmlinux`；要模块就传 `all`）、
`QEMU_TIMEOUT`（默认 45 秒）。`--all` 依次跑四步。

配置里必须成立的四条：`CONFIG_PVH=y`、`CONFIG_ACPI_SLEEP` / `CONFIG_IA32_EMULATION` /
`CONFIG_COMPAT` 全关。这条链只需要 `vmlinux`，所以关掉 32 位 C 语料（`COMPAT`、vdso32，
通用 `-m32` 仍无后端）；`arch/x86/boot/**` 的 `-m16` C 已由 `src/codegen/x86_16/` 覆盖，
`bzImage` 路线会自然带上它（见 第 9 节）。配置用
`$(KERNEL_TREE)/scripts/config` 改，不用 `sed`：`ACPI_SLEEP` 没有 prompt，`sed` 写进去会被
`olddefconfig` 按 `default y` 拉回来。

`--build` 自带两条可证伪的判据，输出直接印在终端：

```
gcc traps:  0        # PATH 陷阱目录里 gcc/cc/g++/c++/clang/ld.bfd 被起过几次
delegates:  0        # 包装器日志里的 GCC-DELEGATE 行数
```

最终链接仍由宿主 `ld` 完成 —— dcc 产出可重定位目标文件并直接驱动链接器，它不是链接器，
这与 gcc 构建里 `gcc → as → ld` 的分工等价。

## 3. 手工等效命令

验收装置里这两条命令是全部实质，需要绕过脚本时照抄：

```bash
# 配置：与构建用同一个 CC，否则 kbuild 会按 $(CC) --version 重写 .config（见 第 5.5 节）
make -C "$KERNEL_TREE" O="$BUILD" CC=/root/dcc/scripts/kernel/dcc-kernel-cc.sh \
     HOSTCC=/root/dcc/scripts/kernel/dcc-host-wrapper.sh HOSTLD=ld defconfig
make -C "$KERNEL_TREE" O="$BUILD" CC=… HOSTCC=… localmodconfig < <(yes "")
"$KERNEL_TREE/scripts/config" --file "$BUILD/.config" \
    -e PVH -d SUSPEND -d HIBERNATION -d ACPI_SLEEP -d IA32_EMULATION -d COMPAT
make -C "$KERNEL_TREE" O="$BUILD" CC=… HOSTCC=… olddefconfig

# 构建
make -C "$KERNEL_TREE" O="$BUILD" -j2 \
     CC=/root/dcc/scripts/kernel/dcc-kernel-cc.sh \
     HOSTCC=/root/dcc/scripts/kernel/dcc-host-wrapper.sh HOSTLD=ld vmlinux
```

`CC`/`HOSTCC` 的值会被按 shell 词法拆分，所以带参数的包装器可以直接写。宿主工具（`scripts/`、
`tools/`）也走 dcc：`dcc-host-wrapper.sh` 是 `dcc -c` + 直接驱动 `ld`；`fixdep` 另有 Rust 版
退路（`scripts/kernel/build_fixdep_dcc.sh`）。

## 4. 单个翻译单元重放

全树日志只能告诉你哪个对象红了。要只看一个 TU，用构建树里现成的 `.cmd` 指纹重放：

```bash
bash scripts/kernel/repro_kbuild_tu.sh /root/pvh-lmc3 arch/x86/kernel/apic/apic.o /tmp/apic.o
```

它读 `$BUILD/<dir>/.<obj>.cmd` 里的 `savedcmd`，截掉 objtool 段，改写 `-o` 后在 `$BUILD` 目录下执行。
要把源文件换成自己写的复现件（借同一整套内核 include 路径与宏）：

```bash
bash scripts/kernel/dcc_kernel_tu.sh /root/pvh-lmc3/t.c /tmp/t.o /root/pvh-lmc3
```

拿预处理产物缩小现场：把 `savedcmd` 里的 `-c -o …` 换成 `-E -o /tmp/x.i`，得到完整宏展开的单一文件。
注意 dcc 与 kbuild 一样按 `srctree` 解析源路径，替换源文件时要把**整段绝对路径**换掉，
留下 `/root/linux-pvh-src/` 前缀会得到 `cannot read /root/linux-pvh-src//tmp/x.c`。

## 5. 改完 dcc 之后怎么接着跑

### 5.1 标准三步（顺序不可颠倒）

```bash
cd /root/dcc && cargo build --release -j2                     # 1) 只重编二进制
bash scripts/kernel/purge_stale_objects.sh "$KERNEL_TREE" /root/dcc/target/release/dcc   # 2) 作废旧产物
make -C "$KERNEL_TREE" O="$BUILD" -j2 \
     CC=/root/dcc/scripts/kernel/dcc-kernel-cc.sh \
     HOSTCC=/root/dcc/scripts/kernel/dcc-host-wrapper.sh HOSTLD=ld vmlinux   # 3) 同一棵树续跑
```

kbuild 的 `if_changed` 只比命令行字符串，句子里写的是包装器路径 —— 编译器换版它不认，
旧 `.o` 会原样留在 `vmlinux` 里。所以**先 purge 再 make**；只做第 3 步会得到一棵说不清版本、
也不可复现的混版树。purge 不是 `make clean`：`include/generated`、宿主工具、`.config` 都保留。

验收通过之前（第 0 节），这三步是唯一允许的重编方式：不要用 `make clean` 代替 purge，
否则每修一个 dcc 缺陷就要多付一次全量 prepare 与本轮已完成的全部编译。

### 5.2 只影响一部分对象时按签名定向作废

| 模式 | 判据 | 用于 |
|---|---|---|
| 默认 | `.o` 的 mtime 早于基准二进制，或带 gcc 的 `.comment` | 编译器一换就全量 |
| `--gcc-fallback-only` | 只看 `.comment=GCC` | 改动不改产物字节 |
| `--deps <子串>` | `.o.cmd` 的依赖表里出现该头文件 | 头文件里的宏 / inline 被改对 |
| `--src <子串>` | `.o.cmd` 里出现该源文件 | 单个 TU |
| `--insn <ERE>` | 现有 `.o` 的反汇编命中该正则 | 编码层缺陷（产物里有可识别的坏形状） |

`--list` 与任一模式合用先看命中集。两条前提：改动在**未命中集**上不产生字节差异；
签名能从产物里完整判定。命中集接近全树时别硬做定向，直接回默认模式。

宿主工具与有意交给 gcc 的 16 位产物（`arch/x86/boot/*.o`、`realmode/rm/*`、`rmpiggy.o`）
不参与判据、不许删；`arch/x86/boot/startup/`、`boot/compressed/`、`realmode/init.o` 是普通
64 位 TU，照常参与。

### 5.3 全树构建期间要用只读二进制快照

全树 make 与手工实验共用 `target/release/dcc` 时，实验每重编一次二进制，树里就多一版对象。
给这一轮树固定一个快照路径：

```bash
mkdir -p /root/dcc-tree-snap            # 路径自定，重点是这一轮树只认它
install -m 0755 target/release/dcc /root/dcc-tree-snap/dcc
bash scripts/kernel/purge_stale_objects.sh "$KERNEL_TREE" /root/dcc-tree-snap/dcc
# 之后实验随便重编 target/release/dcc；要把改动入树时重装快照再 purge
```

杀后台构建要杀真正的 make 进程组，不是包装 bash：

```bash
ps -eo pid,pgid,comm,args | awk '$3=="make" && $NF ~ /^CC=\/root\/dcc/ {print $2; exit}'
```

`args` 字段本身以命令名开头，所以 `CC=…` 落在 `$NF` 而不是 `$5`。日志里 `kill` 造成的
`*** … 已终止` 不是编译失败，只有 `错误 1` / `error[Exxxx]` 才是。

### 5.4 测试链必须单例

`cargo test` 会重写 `target/release/dcc`，两条链并行时第二条会排在 cargo 的构建锁后面，
拿到的是「lib 是上一版源码、用例是这一版」的混版判据。开链前确认没有别的 cargo：

```bash
pgrep -af 'bin/cargo' | head        # arg0 是全路径，^cargo 匹配不到
```

### 5.5 一个 `O=` 目录只认一个 CC

在同一个 `O=` 目录上用别的 CC 跑任何 `make`（哪怕只是 `prepare0` 重编宿主工具），
syncconfig 都会按新 CC 重写 `CONFIG_CC_VERSION_TEXT` 及其派生旗标，下一轮全树从
`include/generated` 起全部过期。要 gcc 版做对照就另开独立树（本项目用
`GCC_BUILD=/root/pvh-gcc-rt`，`scripts/kernel/runtime_closure.sh --gcc-build` 会断言它与 `BUILD`
和源码树不是同一棵）。
判本轮是不是增量只看日志开头：出现 `SYNC include/config/auto.conf.cmd` 就是从 prepare 重来。

混进来的 gcc 对象不会让构建失败——kbuild 只比命令行字符串，`.cmd` 里写着 gcc 的对象就一直是
gcc 产物。判断时**不要 grep `gcc` 子串**：`-I/usr/lib/gcc/…` 会让几乎每一行命中（实测 565 个
误报）。跑 `bash scripts/kernel/runtime_closure.sh --audit`：它取每个 `.cmd` 的 `savedcmd_` 行，只看
`:=` 后的首个 token，`gcc` / `gcc-N` / `cc1` / `cc1plus` 即判污染。
`arch/x86/kernel/{cet,ibt_selftest}.o` 就是这样在定向编译时留在树里的。

全树版门禁是 `bash scripts/kernel/runtime_closure.sh --audit-cc1`：除 ``.cmd`` 首 token 外还扫产物的
`.comment`（`GCC: (` 与 `.GCC.command.line`，候选须 `readelf -S` 复核）。**不在 `vmlinux`
依赖图上的构建输入照样要干净**：实测一轮 `make vmlinux` 会漏掉 7 个 host 工具
（`gen_crc*table` / `mktables` / `mkregtable` / `xe_gen_wa_oob` / `conmakehash` /
`pnmtologo`）与 18 个 dtbo 测试件，它们的 `.cmd` 停在更早的 gcc 构建上。重编时两个坑：
直接点文件目标（`lib/crc/gen_crc64table`、`drivers/clk/….dtbo`）会得到
`Nothing to be done`，必须按**目录目标**（`make lib/crc/ …`）构建；而构建目录会因
`tools/objtool/objtool` 比对象新而把目录内所有 `.o` 全部重编（见
`build_with_wrappers.sh` 的增量体检警告），内置对象一旦变新就要重新拼 archive、
`vmlinux.a` 与重链。过程与数字见报告 第 8.21 节。

### 5.6 include 缓存与「同名头文件」解析

`~/.dcc/cache` 存的是**每个头文件连同其嵌套 include 的展开结果**（输出文本 + 宏表 +
依赖指纹 + `__pragma pack` 状态 + 身份宏读数），键里带依赖哈希、include 嵌套深度和
编译器身份。两个处置要点：

* **解析缓存键必须含「包含者目录」**。引号包含按包含者所在目录优先解析，而内核里
  `conf.h` / `io.h` / `debug.h` 这类名字在不同目录下大量重名。曾经的键只有
  `(name, is_system)`，于是**第一个**解析结果被后续所有同名 include 复用：实测
  `wl12xx/main.c` 先经 `wlcore/wlcore_i.h` 把 `"conf.h"` 解析成 `wlcore/conf.h`，
  随后 `wl12xx/wl12xx.h` 与 main.c 自己的 `#include "conf.h"` 全拿到 wlcore 那份，
  守卫 `__CONF_H__` 已定义 ⇒ 整文件跳过 ⇒ `enum wl12xx_sg_params` 与
  `struct wl12xx_conf_rf` 消失 ⇒ `wl12xx_conf` 的 `[WL12XX_CONF_SG_…]` designator
  退化成标识符 ⇒ `error[E1006]: ../global initializer … not a supported constant expression`。
  **这解释了「冷缓存必现、热缓存不现」**：命中缓存时不下降进嵌套头，解析顺序变了。
  看到「某头文件内容凭空消失」时先用 `DCC_INCLUDE_TRACE=1` 打出名字→真实路径。
* **编译器身份默认混进键里**（换 dcc 即整批作废）。迭代期这太贵（一个内核 TU 冷读
  ~46 s、命中 0.8 s），可以设 `DCC_INCLUDE_CACHE_NO_BINHASH=1` +
  `DCC_INCLUDE_CACHE_SALT=<串>`，身份就只剩 `DCC_PREPROCESSOR_CACHE_V15` 那个语义
  版本串。代价：**改了 `preproc.rs` 的预处理语义就要手工 bump 版本串**（改 codegen/
  后端不影响本缓存，条目里不存中间表示）。全量验收构建（`run15.sh`）**不设**这个
  开关：一轮十六小时，宁可换二进制时整批作废，也不要回放到旧语义的条目。

缓存条目是按 pid 唯一化 tmp 名 + rename 落盘的（`-j8` 下多个 dcc 会同时收尾同一个
头文件），坏条目只会是「整条旧」或「整条新」，不会出现两份内容混在一起。

### 5.7 「大 TU 卡住几小时」：先看 codegen worker 的栈

判据（实测 `net/sctp/sm_statefuns.o`、`net/bridge/br_multicast.o`）：

* 只有启动时生成的 `.xxx.o.d`，`.o` 一直是旧的或不存在；
* 进程 `utime` 一直涨，`voluntary_ctxt_switches` 不涨（`vmstat`/`/proc/<pid>/status`），
  纯用户态 100% 飞行；
* `VmRSS` 稳定不涨，**栈深度也有界**（约 64 层），同一组返回地址在栈上反复出现。

最后两条很关键：它**不是**死循环，也不是栈溢出，而是**共享类型图的指数级展开**。

取证：`DCC_CODEGEN_THREADS=1` 仍会起一个 worker，主线程停在
`emit_functions_parallel` 的 `Thread::park`，真正的计算在 worker 上。所以直接
`gdb -p <pid> -batch -ex 'thread apply all bt 32'`，看第二线程：

```
#0..#31  <dcc::codegen::x86_64::codegen::Codegen>::collect_free_idents_type ()
#34      <dcc::codegen::x86_64::codegen::Codegen>::plan_late_slot_budget ()
```

根因：`plan_late_slot_budget` 对**每个形参**无条件调 `collect_free_idents_type`，
而该递归每次遇到 `Ptr` 就重新展开整张子图。C 的类型图不是树 —— 内核里
`struct sock`(113 字段) / `sk_buff`(28) / `sctp_transport`(56) 互相指针引用，同一
叶子被成千上万条路径共享，代价是**路径数**（指数级）而不是字段数。

修复：两道闸，键都是 `Arc::as_ptr(fields)`。`stack` 判**真自引用**
（`struct list_head { struct list_head *next; }`，命中时该记录仍在当前递归路径上），
`done` 去重**已完整扫过的记录**（扫一遍的结果与路径无关）。同级函数
`late_need_type` 早就有同义的 `ty_seen`，这条路径漏了。

回归测试在 `src/codegen/x86_64/emit/func_setup.rs`：
`collect_free_idents_type_dedupes_shared_type_dag` 用一个 20 层二叉共享图
（2^20 条到叶子的路径）断言叶子只被收集一次 —— 去掉 `done` 时它立刻变成
1048576 ≠ 1。

### 5.8 cprop 块代回的「3^嵌套深度」

`propagate_const_locals_in_conditions` 在一次编译里要跑多次（`driver.rs` 在
sanitizer 插桩前调一次、`opt.rs` 在插桩后还要调三次）。旧口径是「每个块最多重走三轮，
每轮重新收一次本块候选表」：

```rust
for _ in 0..3 {
    let here = block_const_local_cands(items);
    subst_cprop_items(items, cands, &here, visible, clean);   // 每轮递归进全部嵌套块
    if !c { break; }
}
```

`c` 来自 `subst_cprop_in_expr` 的 `expr_mentions_any(e, visible)` —— 只要子树里
**出现**任何可见候选的读就为 true，所以几乎每个块都跑满三轮，而每轮又递归进全部嵌套块
⇒ 块访问次数是 `3^嵌套深度`。

实测 `net/bridge/br_multicast.c`（KCOV 插桩后嵌套加深）：单次代回访问 **4291 万**个块、
500 s 不收敛、RSS 887 MB；同文件正常量级是 2 万块。带 KASAN 的树里没炸，是因为那条
路径插桩后的块形态不同、总块数只有 35 万，三倍三倍乘完仍在可控范围 —— 所以「同一条
pass、两个配置一个卡死一个通过」不是随机现象。

修复：把「让表长大」和「真代回」拆开。`settle_block_cands` 只反复折**本块顶层声明**
的初值把表收敛（不下探嵌套块；表只会变大，`next.len() <= here.len()` 即收敛），随后用
收敛后的表做**一次**深度代回。用长度判收敛而不是「有没有变」：代回只在条件/赋值右值里
换字面量，换出来的仍是字面量，同一张表重走是幂等的。修复后同文件 3.0 万块 / 30.8 s。

计数开关：`DCC_CPROP_COUNT=1` 打印 `[cprop-count] fns=… blocks=… items=… dt=…ms`；
`DCC_CPROP_TRACE=1` 逐函数打印 `[cprop] fn=… dt=…ms`。

### 5.9 对象式宏别名 + 字符串里的 `(`：`tail_call` 括号扫描

现场（`scripts/dtc/dtc-parser.tab.c`，bison 生成；`dtc-parser.tab.h` 把 `YYDEBUG` 定为 1）：

```c
#define YYFPRINTF fprintf
  YYFPRINTF (yyo, "%s %s (", yykind < YYNTOKENS ? "token" : "nterm", yysymbol_name (yykind));
  YYLOCATION_PRINT (yyo, yylocationp);
  YYFPRINTF (yyo, ": ");      /* 这一行不再展开 */
```

`dcc -E` 输出里第二处 `YYFPRINTF` 原样保留 ⇒ 链接期
`undefined reference to YYFPRINTF`（`yydestruct` / `yyparse` 各若干处）。

根因是对象式宏的 `tail_call` 优化：`#define F fprintf` 后面紧跟 `(` 时，为了把
「替换体 + 实参表」一次重扫，实现里用裸字节扫本组括号。它不跳过字符串字面量——
`"a ("` 里的 `(` 让深度 +1，行尾的 `)` 只把深度带回 1，扫描于是越过本次调用一路吞到
下一个 `)`；被吞进去的源码不参与宏展开，同名宏就残留在输出里。

修复：`src/preproc.rs` 的 tail_call 扫描改成与 `parse_macro_args` 同口径的状态机
（跳过字符串/字符字面量；`'` 前一个有效字符是标识符字符时按 C++ 数字分隔符
`1'000` 处理，不当字面量起点）。回归测试
`preproc::tests::object_like_alias_survives_paren_inside_string_literal`。

判据：链接期 `undefined reference to <全大写标识符>`，且该标识符在源码里是
`#define X Y` 形式的别名 —— 先用 `dcc -E` 看是否残留。修好后这个 TU 的
`YYFPRINTF` 残留应为 0（`grep -c`）。

### 5.10 `/dev/null` 必须是字符设备

Kconfig 与 kbuild 把 `/dev/null` 当「空输入」用：

* `scripts/Kconfig.include` 的 `cc-option`：`$(CC) -Werror … -c -x c /dev/null -o .tmp_$$/tmp.o`；
* `scripts/Makefile.compiler` 的 `try-run`：把 `-E`/`ld -r` 的输出也写进 `/dev/null`。

如果 `/dev/null` 在容器里退化成一个 0 字节**普通文件**（mknod 失败留下的），这些探针
读到的是上一次写进去的东西：`-x c /dev/null` 读到 ELF 头 ⇒ 探针全线失败 ⇒
`CONFIG_KASAN`、`CONFIG_STACKPROTECTOR_STRONG`、`CONFIG_RANDSTRUCT_FULL`、
`CONFIG_CC_MS_EXTENSIONS` 等 67 项被**静默**丢弃（Kconfig 只当「不支持」，不报错）。
构建照跑、产物小一圈，到链接或启动才炸；同时会零星出现 `Bus error`。

判据与修法：

```bash
stat -c '%F %s' /dev/null        # 期望：character special file 0
mv /dev/null /root/dev-null-broken.bak
mknod /dev/null c 1 3 && chmod 666 /dev/null
dd if=/dev/zero of=/dev/null bs=1M count=4 2>/dev/null; stat -c '%F %s' /dev/null
```

修好后必须重新 `olddefconfig` + `syncconfig` 才能把丢掉的项目捡回来（`auto.conf` 比
`.config` 旧时构建会用旧配置，见 第 5.1 节）。`run15.sh` 的配置守卫把这一步自动化了。

### 5.11 构建脚本的配置守卫

`/root/build-7.1-all/run15.sh` 在开跑前做四件事，任何一条不成立就 `rc=3` 退出：

1. `syncconfig`（带同一个 `CC`/`HOSTCC`）；
2. 断言 `/dev/null` 是字符设备；
3. 断言 `include/config/auto.conf` 里关键项：`STACKPROTECTOR_STRONG`、`RANDSTRUCT_FULL`、
   `TRIM_UNUSED_KSYMS`、`KCOV`、`UBSAN`、`CC_MS_EXTENSIONS` 都在，`CONFIG_KASAN` 不在
   （本轮取舍见 第 9 节）；
4. 陷阱目录（`gcc`/`cc`/`g++`/`c++`/`clang`/`ld.bfd` 一律 `exit 99`）在**第一条 make
   之前**就进 `PATH`。

第 3 条的坑：`auto.conf` 里的值**不带引号**（`CONFIG_CC_MS_EXTENSIONS=-fms-anonymous-structs`），
`.config` 里带（`CONFIG_CC_MS_EXTENSIONS="-fms-anonymous-structs"`）——守卫要按
`auto.conf` 的形态写，否则永远报 missing。

第 4 条的坑：clean 过的树上 `syncconfig` 会自己建 `scripts/basic/fixdep`、
`scripts/kconfig/conf` 等 host 工具。陷阱晚建一步，这一步就用上系统 gcc，`.cmd`
从此留着 gcc（第 5.5 节）。

### 5.12 混版树与 modpost 的 10 条上限：什么时候必须回到默认 purge

`modpost` 一次最多列 10 条 `ERROR: modpost: ... undefined!`。当树里同时存在多个
dcc 版本编出的对象时，逐条定向重编会陷入「修完这 10 条，下一轮又是新的 10 条」：
每一条都能在源码里找到正确写法，问题在于**那个对象是旧二进制编的**。

判据（本轮 round 17 实测）：

* 同一条符号在 `nm -u <obj>` 里是 `U`，但本模块没有任何 `T/t/W/w` 定义；
* 用当前 `bin/dcc-kernel` 单独重放该 TU（`scripts/kernel/repro_kbuild_tu.sh`）后符号消失；
* 对象 mtime 早于当前 dcc 二进制。

满足这三条就不是「新缺陷」，而是旧产物。只要修复触及预处理语义、符号表/链接性、
`__cleanup__` 记账、GCOV 运行时这类**对任何 TU 都可能改变产物**的位置，定向作废
（`--deps`/`--src`/`--insn`）就不再能表达影响面，应直接跑默认 purge：

```bash
bash scripts/kernel/purge_stale_objects.sh /root/build-7.1-all /root/dcc/bin/dcc-kernel
```

它按「`.o` mtime 早于 dcc 二进制」+「`.comment=GCC`」删内核 TU 产物，保留
`.config`、`include/generated`、宿主工具与 `.cmd`；随后同一棵 `O=` 目录跑
`make vmlinux` 就是一轮**单一编译器身份**的全量重编（比 `make clean` 少掉 prepare
与宿主工具那一段）。round 17 → round 18 就是这么收尾的：29164 个旧对象一次作废。

## 6. 产物检查

```bash
bash scripts/kernel/scan_jump_table.sh "$BUILD/vmlinux"     # 期望 ok=N bad_nop=0
bash scripts/kernel/frame_hist.sh "$BUILD"                  # 序言帧分布（对照 gcc 树）
bash scripts/kernel/cc_asm_repro.sh                         # @cc 不可见输出绑定检查
bash scripts/kernel/runtime_closure.sh --audit                     # 每个 .cmd 的首 token 必须是 dcc 包装器
bash scripts/kernel/runtime_closure.sh --audit-cc1                 # 同上 + 产物 .comment 全树；含 host 工具/dtbo
bash scripts/kernel/runtime_closure.sh --stress                    # -smp 4 + virtio-net，两侧 26 行 RT|/MOD| 逐字节比
bash scripts/kernel/boot_gate.sh                            # gate 档：到 /init 即 PASS，panic 在 /init 之前算失败
INITRD_GZ=… bash scripts/kernel/boot_gate.sh --target       # target 档：debug_pagealloc=on + gzip，必须出现 init 收尾标记
readelf -SW "$BUILD/vmlinux" | grep -E 'altinstr|jump_table'
```

**两档启动门禁的判据不同**：gate 档只要到 `/init`；target 档还要求 init 自己打印完收尾标记
（`DCC kernel: user space is alive`）才判 PASS。这条不是形式主义：陈旧 initramfs 里旧版
init 的 `main` 直接 `return 0`，会在 `/init` 之后 0.19 s 触发 `WARNING: kernel/exit.c:902` +
`Attempted to kill init`，只看「到 `/init`」会把假 PASS 判成通过（详见报告 第 8.23.2 节）。
换 initramfs 后先用 `sha256sum` 对一下里面 `init` 的哈希，别拿昨天的 cpio 压新 gz。

objtool 是链接路径的一部分，每个对象都过；它的 `error` 会直接让 `--build` 失败，
不需要单独跑。反汇编某个符号：

```bash
nm "$BUILD/vmlinux" | awk '$3=="apic_set_fixmap"{print $1}'
objdump -d --start-address=0x<地址> --stop-address=0x<地址+宽> -Mintel "$BUILD/vmlinux"
```

**objtool 栈要抬高**：dcc 产物经 KASAN + gcov + sancov 全开插桩后单函数体很大
（实测 `arch/x86/kvm/cpuid.o` 的 `.text` 1.98 MB，`kvm_update_cpuid_runtime`
一个符号覆盖 92 KB），objtool 对 CFG 做递归校验时在默认 8 MB 栈上 `SIGSEGV`
（stderr 打出 `objtool stack overflow!`，make 报 `Error 139`，很容易误判成 dcc 崩了）。
**验证方法**：把 objtool 那段命令行单独拿出来跑，再 `bash -c 'ulimit -s 262144; …'`
对比。构建脚本里先抬一次，限制被子进程继承：

```bash
ulimit -s 262144
make … vmlinux
```

**体积归因（为什么 dcc 的对象比 gcc 大一个量级）**：allmodconfig 同时打开
`CONFIG_KASAN=y`（内联 shadow 检查）与 `CONFIG_KCOV_INSTRUMENT_ALL=y`（`trace-cmp`
覆盖全树）。dcc 的 KCOV 插桩在 **AST 层**（`src/sanitizer.rs`），每条比较都包成
`({ int __dcc_cmp_a = a; int __dcc_cmp_b = b; __sanitizer_cov_trace_cmp4(…); a OP b; })`；
GCC 的 `sancov_pass` 排在优化**之后**，常量比较根本不发回调。实测
`arch/x86/kvm/cpuid.o`（KASAN 内联 + KCOV 全开）：

| 符号 | dcc 实测 | 成因 |
|------|----------|------|
| `kvm_initialize_cpu_caps` | 1.26 MB / 24.4 万条指令 | 400+ 个 `F()` 宏串联，每个都带 `x86_feature_cpuid()` 的**运行期**查表比较 ⇒ 每条比较一次 `__sanitizer_cov_trace_cmp4` 调用（`sub $0x20,%rsp` + 两参数搬运 + `add`，约 20 条指令） |
| `kvm_dev_ioctl_get_cpuid` | 422 KB | 同上 |
| `kvm_vcpu_after_set_cpuid` | 136 KB | 同上 |

这不是单个 codegen 缺陷能修掉的：`__sanitizer_cov_trace_cmp4` 调用是 KCOV 契约本身
要求的（gcc 也调，只是插桩点少一个量级）。要压体积得把 `trace-cmp` 从 AST 层
移到优化后的 IR 层（UBSAN 的 IR 层插桩 `__dcc_ubsan_*` 是同一条路的先例）。
在那之前 objtool 只能靠抬高栈。

## 7. 并行度与内存

`make -jN` 之外还有一层并行：dcc 自己会把一个 TU 的函数分给
`available_parallelism()` 个 codegen 线程（最多 8）。两层叠起来是 N×8 个线程在
8 核上互拖，内存也按进程数×线程数放大 —— allmodconfig `-j8` 实测把 15 GB 吃光，
dcc 被 OOM 杀，构建变成「杀了重编」的死循环。

`DCC_CODEGEN_THREADS` 压每进程上限，把并行度交给 make：

```bash
export DCC_CODEGEN_THREADS=1     # 配合 make -j8
export ulimit -s 262144         # objtool 递归校验需要，见 第 6 节
```

实测（6 个并发 `arch/x86/kvm/cpuid.c`，8 核）：默认 8 线程 700 s，上限 2 →
406 s，上限 1 → 368 s。即「让 make 并行」比「让编译器并行」快一倍。

## 8. 磁盘

```bash
bash scripts/ci/cleanup_disk.sh --dry          # 先看占用，不删
bash scripts/ci/cleanup_disk.sh                # 安全档（1–6，不动 target/）
bash scripts/ci/cleanup_disk.sh --only 1       # 只清 ~/.dcc 缓存（可达数十 GB）
bash scripts/ci/cleanup_disk.sh --cache-prune-minutes 90   # 构建中途腾磁盘：只清 90 分钟没写过的条目
```

构建进行中**不要**跑默认档：第 6 项会整棵清空 `.work_tmp/`，那里放着调试现场；
也不要整删缓存（正在命中的条目会全部重算），按 mtime 切掉旧条目只造成 miss，
不影响正确性。`df -h /` 每轮复跑。

验收未通过时腾磁盘同样不许 clean（第 0 节）：这一阶段唯一合法的「释放」是删缓存、删旧轮次日志
和可重建中间件，编译产物本身只按 purge 的判据删。

## 9. 已知限制

* **`-m16` C 已有后端**：`src/codegen/x86_16/` 覆盖 `arch/x86/boot/**` 与
  `realmode/rm/**` 的 C 输入（24/24 setup 对象、`setup.bin` 26 016 B、
  `bzImage` 35 954 688 B 走真实 16 位 setup 路径启动到 `/init`，见验证报告第 8.16 节）；
  `-m16` 的 `.S` 输入仍走既有汇编路径。
* **通用 `-m32` 还没有后端**：`-m32` 的 C 输入报 `E0319` 并留
  `DCC-GAP reason=m16/m32-no-c-backend` 标记，且**不会**回退 gcc（`--partial` 断言这一点），
  所以 `COMPAT` / `vdso32` 不在验收配置里。
* **`make vmlinux` 在 allmodconfig 下会连模块一起编**：`CONFIG_TRIM_UNUSED_KSYMS=y`
  时顶层 `Makefile:1303` 置 `KBUILD_MODULES := y`（不编模块就不知道哪些导出符号
  真被用到），`vmlinux` 的 `modpost` 依赖 `modules_check` → `modules`。因此
  「全量 allmodconfig」= 约 2.6 万个编译单元，`make vmlinux` 与 `make all` 在这里
  是同一件事；想只编内核自带部分得先关掉 TRIM_UNUSED_KSYMS。
  当前进度、逐轮结局与剩余阻塞项（`net/bridge/br_multicast.c`、`drivers/iio/adc/ti-tsc2046.c`）
  见 [验证报告 第 8 节](../reports/dcc-kernel-build-verify-report.md) 与 `O=` 目录下的 `run15.sh`。
* **内核 GCOV 只保证链接，不产出 `.gcda`**：`-D__KERNEL__` 时 dcc 在每个 TU 里用
  私有的静态 counter 数组（`__dcc_gcov_counters[idx]++`），不再调用需要
  `<stem>.gcovrt.c` 的 `__dcc_gcov_counter_inc`（kbuild 不会编译那个文件）。
  内核自己的 gcov 子系统读的是 GCC ABI，dcc 的 `.gcno`/`.gcda` 不参与内核
  覆盖率采集；用户态 GCOV 端到端行为不变。
* 编译器侧的能力矩阵见 [support_features.md](../reference/support_features.md)。
* **本轮全量验收配置关掉了 `CONFIG_KASAN`**（`/root/build-7.1-all/.config`，带 KASAN 的原
  配置留在 `.config.with_kasan`）。理由：KASAN 让每个对象膨胀一个量级、链接峰值内存
  >15 GB，而「进用户空间」不依赖它；`STACKPROTECTOR_STRONG`、`RANDSTRUCT_FULL`、
  `TRIM_UNUSED_KSYMS`、`KCOV`、`UBSAN`、`-fms-anonymous-structs` 全部保留。恢复办法：
  `cp .config.with_kasan .config && make olddefconfig syncconfig`，然后**全树重编**
  （`-fsanitize=kernel-address` 写在 `.cmd` 里，配置一变 `asm-offsets.h` 也跟着变，
  见 第 5.5 节）。

## 10. 诊断开关

只打印，不参与任何判据，也不改变产物：

`DCC_OPT_SKIP=<pass>`（跳过单个优化 pass，反向验证杠杆）、`DCC_FOLD_TRACE=1`、
`DCC_CPROP_TRACE=1`（块级常量传播：逐函数的 `[cprop] fn=… dt=…ms` + 每一轮块的候选表）、
`DCC_CPROP_COUNT=1`（整 TU 汇总：`[cprop-count] fns/blocks/items/dt`，看 3^depth 是否复发，
见 第 5.8 节）、
`DCC_DUMP_LEFTOVER=1`、`DCC_DCE_TRACE=<fn>`、`DCC_EMIT_TRACE=1`、`DCC_TRACE_SKIP=1`（`.skip` 测距）、
`DCC_DEBUG_PACK=1`（include 缓存的 pack 状态）、
`DCC_INCLUDE_TRACE=1`（每条 `#include` 的 `[inc] lvl=<n> written=<名字> -> <真实路径>`，见 第 5.6 节）、
`DCC_STATIC_INIT_TRACE=1`（E1006 时逐项展开静态初始化器，定位哪个成员不是常量）、
`DCC_TYPE_CYCLE_TRACE=1`（打印真正回指自己的类型记录名，见 第 5.7 节）。

`DCC_SKIP_AI_BODY=1` 只能用于排障：它把「该展开却展不开」的形状从编译错误变成链接错误，不能当修复用。

## 11. 相关文档

* [dcc-kernel-build-verify-report.md](../reports/dcc-kernel-build-verify-report.md) — 实测结果、缺陷账目、复现链
* [support_features.md](../reference/support_features.md) — 能力与缺口矩阵
* `scripts/kernel/pvh_verify.sh` 头部注释 — 为什么走 PVH、四阶段各自做什么
