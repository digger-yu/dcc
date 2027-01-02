# SQLite 3.55.0 兼容性与基准测试记录

本文记录 `/root/sqlite-src-3550000`（SQLite 3.55.0）在 DCC 上的编译问题、
修复与完整基准结果。性能对比与完整数据见
`docs/reference/performance_comparison.md` 的 “Data Set B”。

## 环境

- 源码：`/root/sqlite-src-3550000`（SQLite 3.55.0，`sqlite3.c` 276,609 行，
  `shell.c` 42,090 行）
- 编译器：`gcc (GCC) 15.3.0`（默认 `-std=gnu23`）、DCC `0.1.0`
- 基准脚本：`SQLITE_DIR=/root/sqlite-src-3550000 make bench-sqlite`
- 结果目录：`bench-results/sqlite/`，最终状态 `PASS`

## 实际遇到的兼容性缺陷（已修复）

此前记录的 “21 处编译错误 / 无法编译 SQLite 3.55.0” 并非缺少 SQLite 3.55
API；在源码树一致的条件下，GCC 15.3.0 可正常编译 `sqlite3.c`/`shell.c`，
而 DCC 的实际失败集中在两个编译器缺陷：

1. **C23 `va_start` 内建名不识别（MIR 拒绝所有变参函数）**
   - 默认 `gnu23` 下 GCC 15 的 `<stdarg.h>` 把 `va_start` 展开为
     `__builtin_c23_va_start`。
   - MIR 白名单只登记了 `__builtin_va_start`，导致 `sqlite3.c` / `shell.c`
     中所有变参函数被 `E0323 ... reason: underscore-call` 拒绝。
   - 修复：在 MIR lowering、`mir_builtin_supported()`、内联阻塞表、传统
     x86_64 帧设置以及 arm/aarch64/riscv64/x86_16 后端均把
     `__builtin_c23_va_start` 作为 `__builtin_va_start` 的别名处理。SysV
     x86_64 下第二个实参不使用，单参数 C23 形式语义等价。

2. **指针实参传给 `_Bool` 形参误报 `E1205`**
   - glibc C23 `<assert.h>` 的 `assert(...)` 用
     `sizeof(__assert_single_arg(__VA_ARGS__))` 校验单表达式，其中
     `extern _Bool __assert_single_arg (_Bool);`。
   - `speedtest1.c` 中 `assert(g.pStmt)`（`sqlite3_stmt *`）触发
     `E1205: passing argument 1 of ‘__assert_single_arg’ makes integer from
     pointer without a cast`。
   - 修复：`d1024_ask_arg_types()`（`src/frontend/parser/expr_diags.rs`）在
     形参为 `_Bool` 时接受任意标量实参（含指针），符合 C11 6.3.1.2p2 与
     GCC 行为。

## 基准结果摘要

- 编译期（3 轮中位数）：DCC 相对 GCC 在 `-O0..-O3` 分别快
  1.36× / 1.64× / 2.72× / 3.61×。
- 运行时 `speedtest1 --verify`（5 轮中位数）：dcc/gcc 为
  1.03× / 1.18× / 1.29× / 1.29×（`-O0..-O3`，>1 表示 DCC 更慢）。
- 正确性：8 个配置的 Verification Hash 全部一致
  （`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`），
  `status: PASS`。
- 峰值编译 RSS：DCC 333–548 MB，GCC 298–365 MB。

## 复现

```bash
cd /root/dcc
SQLITE_DIR=/root/sqlite-src-3550000 make bench-sqlite
```

完整 benchmark 在本机需约 15–20 分钟（编译期 8 配置 × 3 轮 + 8 个
speedtest1 构建 + 运行期 8 配置 × 5 轮）。摘要原始数据位于
`bench-results/sqlite/`（被 `.gitignore` 忽略），数据已整理进
`docs/reference/performance_comparison.md`。
