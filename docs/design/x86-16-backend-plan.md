# x86-16（`-m16` / `.code16gcc`）C 后端实施方案

> 状态：已实现（M0–M7），M8 待定。落地提交 `d1ab23cc`；验收见 [dcc-kernel-build-verify-report.md](../reports/dcc-kernel-build-verify-report.md) 第 8.16 节（24/24 setup 对象、`setup.bin` 26 016 B、bzImage 启动到 `/init`）。
> 目标读者：实现者、内核构建验证者。
> 相关文档：[kernel_build_guide.md](../guides/kernel_build_guide.md) 第 9 节、[dcc-kernel-build-verify-report.md](../reports/dcc-kernel-build-verify-report.md)、[adding_new_isa.md](../architecture/adding_new_isa.md)。

## 0. 结论摘要

- 这不是“给 x86_64 后端加一个 `-m16` 分支”，而是**新增一个 32 位 x86 代码生成路径 + 一套 ILP32 数据模型 + 一个 code16 发射模式 + 一个 ELF32/EM_386 对象层**。
- 范围锁定在 `arch/x86/boot/**`（24 个 C 文件、3697 行）与 `arch/x86/realmode/rm` 的 C 副本时，估算 **新增/改动 1.4–2.5 万行**；完整 `-m32`/vdso32/COMPAT 不在本方案内。
- 不可绕过的核心：ILP32 指针/`long` 布局、i386 代码生成、regparm(3) ABI、16 位模式指令发射、可被 `ld -m elf_i386` 链接的对象。
- 可以砍掉：DWARF32（`-g` 第一版降级）、完整 `-m32`、PIC/GOT/TLS/SSE/128 位、`-S` 文本输出。
- 最大风险不是指令多，而是**代码尺寸预算**：`setup.ld` 要求 `_end <= 0x8000`、`__end_init <= 2560`，且 `struct boot_params` 必须恰好 4096 字节。

## 1. 范围

### 1.1 In scope

- `dcc -m16 -c foo.c` 产出 **ELF32、`EM_386`、`ET_REL`、`SHT_REL`** 的目标文件。
- 能编译 `arch/x86/boot/*.c`（24 个文件）和 `arch/x86/realmode/rm/*.c`（同一套 C 源）。
- 与 dcc 已支持的 `.S` 路径产物（`as --32` 出的 ELF32）可混合链接。
- 通过 `arch/x86/boot/setup.ld` 链接出 `setup.elf` / `setup.bin`。
- 保持现有 x86_64 路径零行为变化。

### 1.2 Out of scope（第一版明确不做）

- 通用 `-m32` C 编译（`-m32` 继续报 `E0319`）。
- `arch/x86/entry/vdso/vdso32/**`、`CONFIG_COMPAT`、IA32 emulation。
- `arch/x86/boot/compressed/**`（那是 32/64 位保护模式 C，不走 `-m16`；若已有 x86_64 路径可覆盖则另算）。
- C++、LTO、sanitizer、KASAN、ftrace、stack protector、TLS、原子、SIMD、浮点 C 表达式、`__int128`。
- DWARF32 / BTF（`-g` 接受但不发调试节）。
- `-S` 可再汇编文本输出、`--asm-fallback=gas`（第一版显式报错）。
- 原生链接器对 `EM_386` 的支持（内核仍由宿主 `ld -m elf_i386` 链接）。

## 2. 关键事实（实现前必须锁定）

### 2.1 `gcc -m16` 不是“8086 程序”

`-m16` 的语义是 **i386 机器模型 + `.code16gcc` 指令流**：

- 默认操作数尺寸 16，32 位操作加 `0x66`；
- 默认地址尺寸 16，32 位寻址加 `0x67`；
- 指针、`long`、`size_t`、栈槽、near call/ret 都是 32 位；
- 典型产物：`66 55`（push ebp）、`66 89 e5`（mov esp,ebp）、`67 66 89 45 e4`（mov eax,-28(ebp)）、`66 e8 rel32`（calll）、`66 c3`（retl）。

所以“16 位后端”的真实形态是：**i386 代码生成 + code16 发射策略**。

### 2.2 boot C 语料

`arch/x86/boot/Makefile` 的 `setup-y` 共 24 个 C 对象（`a20.c` … `video.c`），合计 3697 行；[REALMODE_CFLAGS](../../../linux-7.1/arch/x86/Makefile) 为：

```
-m16 -g -Os -march=i386 -mregparm=3 -fomit-frame-pointer -fno-pic
-mno-mmx -mno-sse -ffreestanding -fno-stack-protector
-mpreferred-stack-boundary=2 -fno-asynchronous-unwind-tables
```

### 2.3 必须满足的内核硬约束

| 约束 | 出处/形式 | 对实现的影响 |
|---|---|---|
| `sizeof(struct boot_params) == 4096` | `main.c` 的 `BUILD_BUG_ON` | 聚合布局必须按 i386 ABI 算，`packed` 必须正确 |
| `hdr == 0x1f1` | `setup.ld` 的 `ASSERT` | 段布局/符号值必须正确 |
| `_end <= 0x8000` | `setup.ld` | `.text+.rodata+.data+.bss` 总量受 32K 限制 |
| `__end_init <= 5*512` | `setup.ld` | `.inittext` 四函数必须 ≤2560 字节 |
| `ld -m elf_i386 -z noexecstack` | `LDFLAGS_setup.elf` | 对象必须是 ELF32/EM_386/REL |
| `intcall(u8, biosregs*, biosregs*)` | `bioscall.S` | 必须实现 gcc regparm(3)：`AL/DX/CX`，`retl` |
| `struct card_info` / `.videocards` | `video.h`、`video-*.c` | 指针 4 字节、函数指针、自定义节内重定位 |
| `register ... asm("esp")` | `asm/asm.h` 的 `current_stack_pointer` | 必须支持绑定 ESP 的全局寄存器变量 |
| `va_list` = `char*` | i386 ABI；`printf.c` | 变参全走栈，`va_start/va_arg` 按 32 位指针实现 |

## 3. 设计决策（先定，避免返工）

| 编号 | 决策 | 理由 |
|---|---|---|
| D1 | **原生发射对象**，不走“C → GAS 文本 → 宿主 as” | 与 dcc 现有 C 路径一致；kbuild 期望 `-c` 直接出 `.o`；避免再引入一个文本渲染器 |
| D2 | 不新增 `Arch` 变体；用 `TargetTriple.x86_bits = 16` + `Target.code16` 选择新后端 | 避免改动 112 处 `Arch::X86_64` 穷举；宏/预处理器路径已经按 `x86_bits` 分支 |
| D3 | 第一版只放行 `-m16` C；`-m32` 仍 `E0319` | 控制范围；`-m16` 与 `-m32` 共用数据模型，后续可自然扩展 |
| D4 | 新后端走 **AST 直译**（与 x86_64 同层），复用现有优化器 | 新写 SSA 后端成本更高；boot C 体量小，直译 + 简单 peephole 足够 |
| D5 | ILP32 数据模型用 **线程局部、作用域守卫**，只对 x86-16 生效 | `Type::size/align` 有 ~477 个调用点；全量传参侵入过大。其他 target 保持现状，避免回归 |
| D6 | 地址宽度按**可证明的 16 位可达性**逐条选择：`EBP` 栈帧基址 + 16 位位移 → **A16**（`[bp+disp8]`，无 `0x67`）；其他寄存器基址、SIB、下标 → **A32 + `0x67`**；全局符号 → **A16 绝对 disp16 + `R_386_16`** | setup 映像被 `setup.ld` 断言在 32KB 内（`_end <= 0x8000`），栈也在同一段内，故 `bp`/`disp16` 截断安全；指针值可能是 `0xb8000` 等高位地址，不可证明，所以通用寄存器基址仍走 A32（与 gcc `-m16` 一致）。局部访存省 1 字节、全局访存省 3 字节，直接服务尺寸预算（**实现期修订**：原稿为“统一 A32 + `0x67`”，实测不必） |
| D7 | 内联汇编复用 `shared::asm_source` 管线，注入 code16 编码器；**不支持的助记符硬错** | 不允许静默透传（内核链上没有 GAS 兜底）；boot 的 asm 清单是有限集 |
| D8 | DWARF/`-S` 第一版降级为“明确报错/警告”，不静默产出半成品 | 避免“看起来成功、其实不可用”的历史问题 |

## 4. 架构与目录

实际落地是 8 个文件、约 8.9k 行（**实现期修订**：原稿的 `codegen/`、`asm/` 两个子目录按实际耦合度收敛成单文件，`opcode.rs`/`target.rs` 未单独建）：

```
src/codegen/x86_16/
  mod.rs            # Codegen 状态、SectionId/SymId、符号/重定位登记、标签与跳转放松
  backend.rs        # impl Backend（-S / --asm-fallback=gas → E0363）
  insn.rs           # 指令形式与前缀策略、ModRM/SIB、A16 disp16、字节编码入口
  codegen.rs        # AST 直译：函数帧、语句、表达式、调用、64 位、聚合、va_arg
  asm.rs            # code16 内联汇编：AT&T 操作数解析 + 约束/修饰符 + 编码
  object.rs         # ELF32/EM_386/ET_REL/SHT_REL 序列化
  inventory.rs      # boot asm 清单分类（cfg(test)）
  tests.rs          # 单元/黄金字节/布局断言（cfg(test)）
```

原稿的职责划分（`functions/stmt/expr/arith/mem/call/cast/aggregate/vaarg` 与 `asm/{parse,encode}`）在实现中仍然成立，只是不再各占一个文件：前缀/寻址从 `opcode.rs` 并入 `insn.rs`，ISA/ABI 常量随 `Target`/`DataModel` 留在共享层。

共享层只做**加法**：

- `src/cli.rs`：解析 `-mregparm=N`；`-m16` 写 `x86_bits=16`。
- `src/target.rs`：`Target` 增加 `code16`、`regparm`、`isa_level`；`resolve` 按 `x86_bits` 选 I386 数据模型。
- `src/ast.rs` / `src/ir.rs`：`size/align` 读数据模型。
- `src/parser.rs` / `src/driver.rs`：`is_lp64`、`__builtin_va_list`、放行 `-m16`。
- `src/codegen/shared/elf.rs`：新增 `EM_386`、`R_386_*` 常量；新增/扩展 ELF32 REL 写者。
- `src/codegen/shared/registry.rs`：`backend_for` 按 `target.code16` 返回新后端。

**不改** `src/codegen/x86_64/**`（除零星的公共小工具外）。

## 5. 前端改造

### 5.1 Target / CLI / Driver

```rust
pub struct Target {
    // ... 现有字段
    pub code16: bool,     // -m16：i386 + .code16gcc
    pub regparm: u8,      // -mregparm=N，默认 code16 时 3
    pub isa_level: u8,    // 3 = i386（禁 cmov/bswap 等新指令）
}
```

- `cli.rs`：
  - `-m16` → `target.x86_bits = 16`（不是 32）。
  - 新增 `-mregparm=N`（0..=3）；其他 `-mregparm` 值报错。
  - `-m32` 仍 `E0319`。
- `target.rs::resolve`：
  - `Arch::X86_64` 且 `x86_bits==16` → `ptr_size=4, long_size=4`，`code16=true`，`isa_level=3`。
  - 对齐表：`ptr_align=4, long_align=4, llong_align=4, double_align=4, long_double_align=4`。
  - `red_zone=false`，`sse=false`。
- `driver.rs`：
  - `-m16` 的 C 输入不再 `E0319`；`-m32` 保持。
  - `-m16` + C++/LTO/sanitizer/`-pg`/PIC/TLS → 明确错误（新 E036x 段）。
  - `-g`：接受，打印一次“x86-16 暂不产出调试信息”。
  - `-S`/`--asm-fallback=gas`：明确错误（第一版）。

### 5.2 ILP32 数据模型

新增：

```rust
#[derive(Clone, Copy)]
pub struct DataModel {
    pub ptr: u8,
    pub long: u8,
    pub long_long: u8,
    pub long_long_align: u8,
    pub double_align: u8,
    pub long_double: u8,
    pub long_double_align: u8,
}

impl DataModel {
    pub const LP64: Self = ...;   // 现有行为
    pub const I386: Self = Self {
        ptr: 4, long: 4, long_long: 8, long_long_align: 4,
        double_align: 4, long_double: 12, long_double_align: 4,
    };
}
```

- 用 `thread_local!` + `with_data_model(dm, || ...)` 守卫；**只在 x86-16 编译入口**进入 I386，其余 target 保持 LP64。
- 守卫必须覆盖：预处理 → 解析 → 优化 → 代码生成 的整条链，因为表达式/常量折叠/后端都会查 `Type::size()`。
- 并发：每个编译线程各自进入守卫；x86-16 第一版关闭并行发射。
- 调试构建中加断言：x86-16 路径若在未进入守卫时查询布局，直接 `debug_assert!` 失败。

需要按数据模型回答的项：

| 类型 | LP64 | I386 |
|---|---|---|
| `Ptr` / 函数指针 | 8/8 | 4/4 |
| `long` / `unsigned long` | 8/8 | 4/4 |
| `long long` | 8/8 | 8/4 |
| `double` | 8/8 | 8/4 |
| `long double` | 16/16 | 12/4 |
| VLA 退化指针 | 8 | 4 |
| `size_t` / `ptrdiff_t` / `intptr_t` | `unsigned long` / `long` | `unsigned int` / `int` |
| `__builtin_va_list` | SysV 24B 结构 | `char *` |

注意：**只对 x86-16 打开 I386**。ARM/MIPS 现有的“target 说 ILP32、布局却按 LP64”是另一个历史问题，本方案不改，避免现有后端产物漂移。

### 5.3 必须同步修正的前端点

1. `ast.rs::Type::size/align`（两处 `Long/Ptr=8`、`LongDouble=16`）。
2. `ir.rs::ValueType::size`（`Pointer` 用宿主 `usize`；`Function` 同）。
3. `parser.rs` 的 `is_lp64`：从 `target.arch` 改为 `!target.is_ilp32()`（x86-16 得到 `size_t=unsigned int`）。
4. `parser.rs` 的 `__builtin_va_list`：x86-16/x86-32 分支定义 `Type::Ptr(Char)`。
5. 整数常量的类型选择：`long` 只有 4 字节后，十进制常量超过 `INT_MAX` 时要落到 `long long`；加 fixture 锁定。
6. `__SIZEOF_*` 宏已由 `preproc.rs` 按 `x86_32` 正确处理，只需保证 `x86_bits==16` 也走该分支。
7. `-fno-common`：tentative definition 必须进 `.bss`（`pio_ops`、`boot_params` 等）。

### 5.4 前端验证

在 `tests/fixtures/x86_16/layout.c` 里用编译期数组/`BUILD_BUG_ON` 形式断言：

```c
_Static_assert(sizeof(void *) == 4, "");
_Static_assert(sizeof(long) == 4, "");
_Static_assert(sizeof(struct biosregs) == 44, "");
_Static_assert(offsetof(struct biosregs, eax) == 28, "");
_Static_assert(sizeof(struct boot_params) == 4096, "");
_Static_assert(offsetof(struct card_info, set_mode) == 4, "");
```

同时用 `gcc -m16` 的同类 fixture 做对照（见 第 9 节）。

## 6. 后端设计

### 6.1 数据流

```
Module(AST) ──► 函数划分/节分配 ──► AST 直译(指令选择) ──► insn 编码 ──► 节字节 + fixup
                                                │
                                                └─► 符号/重定位登记 ──► ELF32 序列化
```

- `compile()` 只负责 AST → 节字节/符号/重定位，不写 ELF。
- `build_object()` 只做 ELF32 容器打包。
- `render_asm()` 第一版返回 `E0312`（明确不支持），不影响 kbuild。

### 6.2 寄存器与栈模型

- 通用寄存器只用 `eax/ebx/ecx/edx/esi/edi/ebp/esp`（0–7）；**禁止 REX 前缀**，16 位模式下 `0x40–0x4F` 是 INC/DEC。
- 表达式求值：`eax` 主累加器，`edx/ecx` 副手；更多临时值落栈。
- 帧：`push ebp; mov esp,ebp; sub N,esp`，局部量 `-off(%ebp)`；尾声 `leave; retl`。
- 栈槽一律 4 字节对齐；`long long` 局部量 4 字节对齐（i386 ABI）。
- 栈指针是 16 位 SP：`pushl/popl` 用 `0x66`；ESP 相对寻址用 `0x67`。整帧必须保持在 64K 内（boot 链接地址天然满足）。
- `ebx/esi/edi` 若被内联汇编 clobber，必须在 asm 前后保存/恢复；函数自身把它们当 callee-saved。
- `register unsigned long x asm("esp")`：读取时直接发 `movl %esp, %eax`；不分配存储；其他寄存器名报错。

### 6.3 指令编码与前缀策略

编码器只接受三种操作数宽度：`B8/B16/B32`（**没有 B64**），地址只有 `A16/A32`。

前缀决策表：

| 场景 | 前缀 |
|---|---|
| 32 位操作数（C 的 `int`/指针/`long`） | `0x66` |
| 32 位地址（`ebp/esp` 基址、SIB、绝对 disp32） | `0x67` |
| 16 位操作数（`short`、`movw`、`stosw`） | 无 |
| 段覆盖 `%fs/%gs/%ds/%es` | 对应段前缀 |
| 16 位模式下的 `call rel32` | `0x66 E8` |
| `ret` | `0x66 C3` |
| `leave` | `0x66 C9` |
| `rep stosl` | `0x66 F3 AB`（无 `0x67`，与 GAS 一致） |
| `repe cmpsb` | `F3 A6`（无前缀，与 GAS 一致） |
| REX | **禁止** |

地址宽度按 D6 逐条选择：`EBP` 栈帧基址 + 16 位位移走 A16（`[bp+disp8]`，省掉 `0x67`），其他寄存器基址/SIB/下标走 A32 + `0x67`，全局符号走 A16 绝对 `disp16` + `R_386_16`。因此不需要实现完整的 16 位 ModRM 表，只用到 `mod=00 rm=110` 的 disp16 特例。

关键编码（用于黄金测试）：

| 指令 | 字节 |
|---|---|
| `pushl %ebp` | `66 55` |
| `movl %esp, %ebp` | `66 89 E5` |
| `subl $N, %esp` | `66 81 EC imm32` |
| `movl %eax, -28(%ebp)` | `66 89 46 E4`（A16；A32 形态才是 `67 66 89 45 E4`） |
| `movl $42, %eax` | `66 B8 2A 00 00 00` |
| `addl %edx, %eax` | `66 01 D0` |
| `call rel32` | `66 E8 rel32`（`R_386_PC32`，字段写 `-4`） |
| `retl` | `66 C3` |
| `movsbl (%eax), %edx` | `67 66 0F BE 10` |
| `setne %al` | `0F 95 C0` |

### 6.4 ABI（i386 + regparm(3)）

这是与 `bioscall.S` 对齐的硬契约。

**非可变参函数：**

- 第 1/2/3 个 32 位参数/字：`eax`、`edx`、`ecx`；
- 超出 3 个的字：从右往左压栈，调用者清理（`addl $N,%esp`）；
- 64 位参数占两个连续寄存器/两个字；
- 返回：≤32 位在 `eax`；64 位在 `edx:eax`；
- callee-saved：`ebx/esi/edi/ebp`。

**可变参函数（`printf` 家族）：**

- `-mregparm` 对可变参函数无效：**包括命名参数在内全部走栈**；
- 调用者清理；
- `va_list` = `char *`；
- `va_start(ap, last)`：`ap = (char *)&last + align4(sizeof(last))`；
- `va_arg(ap, T)`：4 字节按 4 对齐推进；8 字节按 4 对齐读 `edx:eax` 后 `+8`；结构体按值暂不支持（boot 未使用）；
- `va_end` 为空。

**必须支持的形式：**

- `intcall(u8, biosregs*, biosregs*)` → `AL/DX/CX`，2 参 `biosregs*` 是 4 字节；
- 0–6 个参数（`number()` 有 6 个）；
- 函数指针间接调用（`pio_ops.f_inb`、`card->set_mode`），函数指针 4 字节；
- 返回 `bool/u8/u16` 时调用方按类型做 `movzx/movsx`。

### 6.5 表达式、语句、64 位与聚合

- 基本算术/位运算/移位/比较/`&&`/`||`/条件表达式；
- `switch` 第一版用比较链（boot 的 switch 规模很小）；若尺寸超预算再上绝对跳转表（`R_386_32`）；
- 指针算术按元素大小缩放；指针比较/差值用 32 位；
- 聚合：成员/下标/整体赋值按 `size` 逐块 4 字节搬；支持 packed；
- 64 位整数：
  - `add/adc`、`sub/sbb`、`neg`；
  - `mull`（32×32→64）实现乘法；
  - 移位用 `shld/shrd` 或循环；
  - 比较按高/低字；
  - 64/64 除法第一版可调用内部 helper 或明确报错（boot 的 `__div_u64` 用内联 `divl`，不需要编译器发 64 位除法）；
- 初始化器：标量、数组、结构体、字符串、函数指针、地址常量；
- 不支持：浮点表达式、`__int128`、原子、TLS、VLA、嵌套函数、`_Complex`（遇到时给出精确诊断）。

### 6.6 节、全局与静态初始化

- 内置节：`.text`、`.rodata`、`.data`、`.bss`；
- 自定义节：
  - 函数 `__section(".inittext")`（`tty.c` 四处）；
  - 变量 `__section(".videocards")`（`video-*.c`）；
- 自定义节与内置节一视同仁地参与符号/重定位；
- `__attribute__((aligned(16)))` 写进节 `sh_addralign`（`boot_params`）；
- `__attribute__((used))` 不丢弃；
- 全局初始化中的符号地址（`char *HEAP = _end;`）产生 `.rel.data` 的 `R_386_32`；
- `struct card_info` 的函数指针/字符串指针初始化产生 `.rel.videocards` 的 `R_386_32`；
- `-fno-common` 下 tentative definition 落 `.bss`。

### 6.7 内联汇编

复用 `src/codegen/shared/asm_source.rs` 的“切行 → 分类 → 编码/透传”骨架，注入 `x86_16::asm::encode_line`。**第一版不支持的行必须硬错**，不允许静默透传。

必须覆盖的 boot asm 清单（按实际使用）：

| 类别 | 形式 |
|---|---|
| 端口 I/O | `inb/inw`, `outb/outw`（`a`/`Nd` 约束、`%b/%w` 修饰符） |
| 段寄存器 | `movw %ds/%fs/%gs,%0`, `movw %0,%fs/%gs`, `%fs:`/`%gs:` 覆盖 |
| 中断/控制 | `int $N`, `cli`, `lcallw *mem`, `lgdtl`, `lidtl` |
| CR | `mov %cr0,%0`, `mov %0,%cr0` |
| CPU | `cpuid`, `pause` |
| 位操作 | `btl`, `btsl`（`"=@ccc"`、`"Ir"`） |
| 字符串 | `repe cmpsb`, `rep stosl`, `stosw` |
| x87 | `fninit`, `fnstsw m16`, `fnstcw m16` |
| 视频 | `pushw %es; movw %r,%es; shrw %cx; jnc 1f; stosw; 1: rep stosl; popw %es` |
| 标签 | `1f`/`1b`、多语句 `;`/换行 |

实现要点：

- AT&T 操作数解析：寄存器、`$imm`、`disp(base,index,scale)`、符号、`%seg:`、`*indirect`；
- 约束层复用 `shared::asm_constraints.rs`；支持 `=@cc*`、`+D/+S/+c`、`a/b/c/d/S`、`Nd`、`Ir`、`m/rm/qi/ri/g`、匹配约束 `0/1/2`、clobber；
- 修饰符：`%b0`/`%w1`/`%k2` 等按操作数类型替换；
- code16 默认宽度：`movw` 无前缀、`movl` 加 `0x66`、ESP/EBP 寻址加 `0x67`、`stosl` 加 `0x66`、`lcallw` 用 A16 disp16 + `R_386_16`；
- 内联汇编前后保存/恢复被 clobber 的 callee-saved 寄存器；
- 对每条模板，用 `gcc -m16 -c` 的同一模板字节做黄金对照（见 第 9 节）。

### 6.8 ELF32 对象与重定位

- 头：`ELFCLASS32`、`ELFDATA2LSB`、`ET_REL`、`EM_386=3`、`e_flags=0`；
- 节：`.text`(AX)、`.rodata`(A)、`.data`(AW)、`.bss`(NOBITS, AW)、自定义节、`.note.GNU-stack`(非 alloc)；不生成 `.eh_frame`/`.debug_*`；
- 符号表：局部在前、全局在后（`sh_info = 局部数 + 1`），`Elf32_Sym` 字段顺序必须正确；
- 重定位：`SHT_REL`，不是 `RELA`；加数写在被修补字段里；
- 需要的类型：

| 常量 | 值 | 用途 |
|---|---|---|
| `R_386_NONE` | 0 | 占位 |
| `R_386_32` | 1 | 32 位绝对地址（全局、函数指针、字符串） |
| `R_386_PC32` | 2 | `call rel32`（字段写 `-4`） |
| `R_386_16` | 20 | `lcallw` 的 disp16 绝对地址（gcc 实测） |
| `R_386_PC16` | 21 | 16 位相对（如使用） |
| `R_386_8` / `R_386_PC8` | 22 / 23 | 备用 |

- 每个有重定位的节生成 `.rel.<name>`，`sh_link` 指 `.symtab`，`sh_info` 指目标节；
- 局部标签在函数内直接回填，不进符号表；
- `_end`、`video_cards`、`video_cards_end`、`hdr` 等作为未定义符号保留。

`shared/elf.rs` 现有通用 ELF32 写者只能表达 `.text/.rodata + extra sections`，**缺 `.data`、`.bss`、`.rel.data`、extra 节内重定位**。建议新增一个专用 `build_elf32_rel_i386`（或把通用写者升级为带 `SectionImage` 的模型），并用 ARM/MIPS 黄金产物防止回归。

## 7. 编译/链接/构建接驳

- kbuild 不变：`CC` 仍是 dcc 包装器，`-m16` 由 dcc 识别；
- 汇编输入 `.S` 继续走 `as --32`，与 C 对象同为 ELF32/EM_386/REL；
- 最终链接由宿主 `ld -m elf_i386 -z noexecstack -T setup.ld` 完成；
- `setup.bin` 由 `objcopy -O binary` 生成；
- 完整 `bzImage` 还依赖 `arch/x86/boot/compressed`（32/64 位保护模式 C），**不作为本方案的验收前提**；本方案的验收停在 `setup.elf`/`setup.bin` + QEMU real-mode 冒烟。

## 8. 测试与验收

### 8.1 分层测试金字塔

1. **编码器单元测试**：每个指令形式/宽度/寻址给出期望字节；负例断言不产生 REX。
2. **对象形状测试**：`file`/`readelf -hSWr` 断言 ELF32、EM_386、`SHT_REL`、节/符号/重定位类型。
3. **布局 oracle**：用 dcc 与 `gcc -m16` 各编译同一 fixture，比较：
   - `.bss` 符号的 `st_size`（等价于 `sizeof(T)`）；
   - `.data` 符号的 `st_size`/初始字节中的偏移常量（`offsetof`）；
   - 聚合/指针/`long`/`va_list` 的尺寸。
4. **指令/模板对照**：对 boot 用到的每条内联汇编模板，dcc 与 gcc -m16 的编码字节一致。
5. **QEMU 16 位运行测试**：见 第 8.2 节。
6. **内核链接测试**：全部 24 个 C TU + 4 个 `.S` 用 `setup.ld` 链接，断言 `ld` 的 `ASSERT` 全过。
7. **回归**：`cargo test` 的 x86_64 全量套件不变。

### 8.2 QEMU 16 位 harness

`tests/x86_16/` + `scripts/checks/x86_16_verify.sh`：

- 一个 `.code16` 引导扇区 `.S`（已有 `as` 支持）：
  - 初始化段/栈；
  - 用 BIOS `int 13h` 把测试载荷从镜像后续扇区读到 `0x1000:0000`；
  - 跳转到载荷入口；
- 测试载荷由 dcc 编译、`ld -m elf_i386 -Ttext 0x1000` 链接、`objcopy -O binary`；
- 测试入口调用编译出的 C 函数；成功/失败通过写端口 `0x501` 并 `hlt`；
- QEMU：`qemu-system-i386 -device isa-debug-exit -drive format=raw,file=...`；
- 覆盖：整数/64 位运算、控制流、局部聚合、函数调用 0–6 参、regparm、变参/`printf`、函数指针、内联汇编、`va_list`、全局/静态初始化。

### 8.3 gcc -m16 oracle

新增 `scripts/x86_16_gcc_oracle.sh`：

- 用 `REALMODE_CFLAGS` 编译 24 个 C TU（需要一份 gcc 友好的配置/最小的 `-I` 集合）；
- 记录每个 TU 的节大小、符号大小、重定位类型/数量；
- 提供 `--compare-layout` / `--compare-asm-template` / `--compare-sizes` 三种模式；
- 不作为运行时依赖，只作为开发期对照（保持“内核构建里不起 gcc”的原则）。

### 8.4 `setup.elf` / `setup.bin` 门禁

`scripts/checks/x86_16_verify.sh --kernel`：

1. 用 dcc 编译 24 个 C + 汇编 4 个 `.S`；
2. `ld -m elf_i386 -z noexecstack -T arch/x86/boot/setup.ld`；
3. 断言：
   - `readelf -h setup.elf` → `ELF32`/`Intel 80386`/`EXEC`；
   - `nm setup.elf` 有 `hdr = 0x1f1`；
   - `_end <= 0x8000`，`__end_init <= 0x1400`；
   - `video_cards < video_cards_end`；
   - `objcopy -O binary` 成功且 `setup.bin` 非空；
4. 用 QEMU 跑 `setup.bin`（配合一个最小 loader/调试口）验证进入保护模式跳转；完整 `bzImage` 启动作为可选阶段。

### 8.5 必须增加的门禁命令

- `cargo test`（新增 x86-16 单测 + 现有全量）
- `bash scripts/checks/x86_16_verify.sh --obj`
- `bash scripts/checks/x86_16_verify.sh --qemu`
- `bash scripts/checks/x86_16_verify.sh --kernel`
- `bash scripts/x86_16_gcc_oracle.sh --compare-layout`
- 尺寸预算检查：`setup.elf` 各节大小 vs gcc 基线（阈值建议：总 `.text` ≤ gcc + 10%，且绝对不超 `0x8000`）

## 9. 里程碑与退出标准

> 下面按依赖排序，不代表时间承诺。

### M0：Target + 数据模型

- 交付：`Target.code16/regparm/isa_level`、I386 `DataModel`、`Type::size/align`、`ValueType::size`、`is_lp64`、`va_list` 类型。
- 退出：布局 fixture 的 `_Static_assert` 全过；x86_64 全量测试无变化；`-m16 -fsyntax-only` 可用。

### M1：最小对象发射

- 交付：后端骨架、节/符号/重定位模型、ELF32/EM_386/REL 写者。
- 退出：`int f(void){return 42;}` 的 `.o` 被 `file` 识别为 `ELF 32-bit LSB relocatable, Intel 80386`；`objdump -d` 字节符合 第 6.3 节。

### M2：编码器完备

- 交付：`insn/opcode` 的 B8/B16/B32 形式、前缀策略、ModRM/SIB、立即数/位移、fixup。
- 退出：黄金字节单测全过；无 REX；`objdump -D -b binary -m i8086` 解码无错位。

### M3：纯 C 运行（QEMU）

- 交付：函数帧、表达式、语句、局部变量、整数/64 位、聚合基本操作。
- 退出：QEMU harness 的算术/控制流/局部聚合测试通过。

### M4：调用与 ABI

- 交付：regparm(3)、>3 参、变参、`va_list`、函数指针、64 位参数/返回、callee-saved。
- 退出：QEMU harness 的 ABI/`printf` 测试通过；`intcall` 形状的 `.S` 回调测试通过。

### M5：全局/节/静态初始化

- 交付：`.data/.bss/.rodata`、自定义节、初始化器重定位、`section`/`aligned`/`used`、`-fno-common`。
- 退出：24 个 C TU 全部 `-c` 成功；对象形状检查通过；`sizeof(boot_params)==4096` 编译期断言通过。

### M6：内联汇编

- 交付：code16 asm 编码器、约束/修饰符、标签、段覆盖、x87/cpuid/端口 I/O。
- 退出：asm inventory 全绿；每条模板与 gcc -m16 字节一致；QEMU asm 测试通过。

### M7：内核链接与 real-mode 冒烟

- 交付：`setup.elf`/`setup.bin` 全链；尺寸门禁；QEMU 冒烟。
- 退出：`ld` 的 `ASSERT` 全过；`_end <= 0x8000`；`__end_init <= 0x1400`；QEMU 观察到进入保护模式（或完整 `bzImage` 时到 “Run /init”）。

### M8（可选）：补完项

- DWARF32（`-g` 可用）；
- `-m32` 通用模式（同一后端的 `code16=false`）；
- `-S` 可再汇编文本；
- `__attribute__((regparm(N)))`；
- 486/586 的 cmov 规避（若需要支持老 CPU）；
- 64/64 除法、结构体按值参数/返回（若后续语料需要）。

## 10. 工作量拆解（估算）

| 包 | 内容 | 估算（行） |
|---|---|---|
| W0 | 数据模型 + 前端布局 + va_list | 800–1500 |
| W1 | CLI/Target/Driver/诊断 | 300–700 |
| W2 | 后端骨架 + 节/符号/重定位 + ELF32 写者 | 1200–2500 |
| W3 | 指令编码器 + 前缀/寻址 | 2000–3500 |
| W4 | 函数帧 + ABI + 变参 + va_list | 1800–3000 |
| W5 | 表达式/语句/64 位/聚合 | 4000–7000 |
| W6 | 全局/初始化/自定义节/重定位数据 | 1200–2500 |
| W7 | code16 内联汇编 | 1800–3500 |
| W8 | 测试/harness/脚本/门禁 | 1000–1800 |
| **合计** | | **1.4–2.5 万** |

若改走“C → `.code16gcc` GAS 文本 → 宿主 `as --32`”的备用路线：W2/W3/W7 可省 3–6k，但需要额外的文本渲染器，且与 dcc 现有 C 发射架构不一致；**建议只把它作为编码器进度受阻时的 de-risking 实验，不作为主路线**。

## 11. 风险登记

| 风险 | 影响 | 缓解 |
|---|---|---|
| 数据模型是线程局部环境态，某路径未进入守卫 | 布局静默漂移（最危险） | 作用域守卫 + 调试断言 + 布局 oracle + x86-16 关闭并行；`Type::size` 的单测覆盖所有入口 |
| 代码尺寸超 `0x8000` / `__end_init` 超 2560 | 链接失败 | M3 后立刻做全量尺寸测量；peephole、短分支、跳转表、必要时降低内联 |
| 内联汇编模板覆盖不全 | 编译失败（硬错） | asm inventory 测试；逐模板与 gcc 字节对照；不静默透传 |
| `intcall` ABI 对不上 | QEMU 中 BIOS 调用崩溃 | ABI 黄金测试 + 反汇编审计 + `biosregs` 偏移断言 |
| REL 加数写错 | 链接后跳错地址/数据错 | `call` 字段写 `-4`、`R_386_16` 对照 gcc；链接测试 |
| 64 位整数运算错误 | `simple_strtoull`/`__div_u64` 结果错 | QEMU 单测覆盖 add/sub/mul/shift/compare |
| 优化器/SSA 里的 8 字节假设 | 生成错误宽度 | `ValueType::size` 走数据模型；`-O0/-Os` 对照；`DCC_OPT_SKIP` 二分 |
| `-g`/`-S` 静默降级 | 用户误以为可用 | 明确警告/错误；文档更新 |
| 范围蔓延到 `-m32`/vdso32 | 项目失控 | 第一版门禁只放行 `-m16`；`-m32` 保持 `E0319` |

## 12. 需要拍板的开放问题

1. ~~验收终点是 **`setup.elf`/`setup.bin`**，还是必须 **完整 `bzImage` 启动到 `/init`**？~~
   **已决**：取后者 —— 24/24 setup 对象、`setup.bin` 26 016 B、`bzImage` 35 954 688 B
   经真实 16 位 setup 路径启动到 `/init`（验证报告第 8.16 节）。
2. ~~第一版是否接受 **没有 DWARF**（`-g` 降级）？~~ **已决**：接受 —— `-g` 通过但不出调试节
   （§1.2 Out of scope），需要调试节属于 M8 补完项。
3. 是否需要支持 **486/586**（从而必须禁用 cmov 等）？还是允许先在 686+ 上验证？
4. 是否计划紧接着做通用 `-m32`？若是，建议后续把 `Arch::X86` 独立出来；若否，保持 D2 的低扰动方案。

## 13. 附录

### 13.1 boot 关键结构/符号清单

- `struct boot_params`：4096 字节、`packed`、`.bss`、align 16；
- `struct biosregs`：44 字节、匿名 union/struct、`intcall` 的布局契约；
- `struct card_info`：含 `const char *` 与三个函数指针，放在 `.videocards`；
- `struct gdt_ptr`：`packed`，`lgdtl` 的 6 字节操作数；
- `_end`：`HEAP`/`heap_end` 的 `.data` 初始化重定位；
- `hdr`：`header.S` 定义，C 侧 extern；
- `video_cards` / `video_cards_end`：链接脚本符号；
- `current_stack_pointer`：`register asm("esp")`；
- `pio_ops`：函数指针表，`io.h` 的 `inb/outb` 全部走间接调用。

### 13.2 建议新增的诊断码

- `E0360`：x86-16 不支持的 C 构造（浮点/原子/TLS/VLA/…）；
- `E0361`：x86-16 不支持的内联汇编助记符/操作数；
- `E0362`：x86-16 不支持的 ABI 形状（结构体按值等）；
- `E0363`：x86-16 不支持的输出模式（`-S`/`--asm-fallback=gas`/LTO/sanitizer）；
- `E0319`：继续保持给 `-m32`。

### 13.3 参考资料

- `arch/x86/boot/Makefile`、`arch/x86/Makefile` 的 `REALMODE_CFLAGS`；
- `arch/x86/boot/setup.ld`；
- `arch/x86/boot/bioscall.S`（regparm 证据）；
- `arch/x86/boot/boot.h`、`io.h`、`bitops.h`、`tty.c`、`video.c`、`string.c`、`cpuflags.c`；
- ELF i386 psABI：`R_386_32/PC32/16/PC16`；
- dcc 现有：[target.rs](../../src/target.rs)、[ast.rs](../../src/ast.rs)、[ir.rs](../../src/ir.rs)、[shared/elf.rs](../../src/codegen/shared/elf.rs)、[shared/asm_source.rs](../../src/codegen/shared/asm_source.rs)。
