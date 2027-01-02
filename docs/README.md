# DCC 文档索引

`docs/` 按用途一层分组；新增文档必须落进既有子目录并在本文件登记（`scripts/checks/repo_layout.sh` 强制检查）。

## `architecture/` — 架构、后端扩展与设计决策

| 文件 | 内容 |
|------|------|
| [`docs/architecture/architecture.md`](architecture/architecture.md) | DCC 总体架构、分层与三层寄存器结构 |
| [`docs/architecture/adding_new_isa.md`](architecture/adding_new_isa.md) | 新增 ISA 后端需要改动的点 |
| [`docs/architecture/adr.md`](architecture/adr.md) | 设计决策记录（ADR） |
| [`docs/architecture/dcc-dual-arch-asm-solution.md`](architecture/dcc-dual-arch-asm-solution.md) | 双架构汇编器方案 |
| [`docs/architecture/p12-physreg-spill-design.md`](architecture/p12-physreg-spill-design.md) | P12 物理寄存器分配与帧偏移设计 |

## `guides/` — 操作指南

| 文件 | 内容 |
|------|------|
| [`docs/guides/ci_guide.md`](guides/ci_guide.md) | 推送触发 CI 与失败排查 |
| [`docs/guides/cross_compile.md`](guides/cross_compile.md) | 跨平台/跨架构编译 |
| [`docs/guides/static_build.md`](guides/static_build.md) | 静态链接构建 |
| [`docs/guides/kernel_build_guide.md`](guides/kernel_build_guide.md) | 编译 Linux 内核（x86_64）操作手册 |
| [`docs/guides/profiling.md`](guides/profiling.md) | 性能分析与插桩子系统 |

## `reference/` — 能力矩阵与参考文档

| 文件 | 内容 |
|------|------|
| [`docs/reference/support_features.md`](reference/support_features.md) | 已支持特性清单 |
| [`docs/reference/missing_features.md`](reference/missing_features.md) | 缺失特性与已知限制 |
| [`docs/reference/backend_feature_matrix.md`](reference/backend_feature_matrix.md) | 各后端能力矩阵（含脚本校验的 GENERATED 块） |
| [`docs/reference/c_standard.md`](reference/c_standard.md) | C 标准支持情况 |
| [`docs/reference/diagnostics.md`](reference/diagnostics.md) | 错误诊断码参考 |
| [`docs/reference/performance.md`](reference/performance.md) | 性能模型（第一性原理） |
| [`docs/reference/roadmap.md`](reference/roadmap.md) | 路线图与里程碑历史 |
| [`docs/reference/test_coverage.md`](reference/test_coverage.md) | 特性 → 夹具 → 用例索引（由 `scripts/fixtures/coverage_index.sh` 生成维护） |
| [`docs/reference/cpp_native_gcc_ledger_local.md`](reference/cpp_native_gcc_ledger_local.md) | C++ Native 后端对齐 GCC 的支持/不支持清单 |
| [`docs/reference/performance_comparison.md`](reference/performance_comparison.md) | 与 GCC 的性能对比实测记录 |
| [`docs/reference/sqlite355_testlog.md`](reference/sqlite355_testlog.md) | SQLite 3.55 编译/运行实测日志 |

## `design/` — 设计方案（历史快照）

已冻结的设计/方案文档，正文按编写时状态保留，不再持续更新；现行结论以代码和 `reference/` 为准。

| 文件 | 内容 |
|------|------|
| [`docs/design/alloc-arena-interning-plan.md`](design/alloc-arena-interning-plan.md) | 分配策略重构：arena + interning |
| [`docs/design/arch-perf-refactor-plan.md`](design/arch-perf-refactor-plan.md) | 架构级性能重构方案 |
| [`docs/design/compile-perf-ssa-ast-mir-plan.md`](design/compile-perf-ssa-ast-mir-plan.md) | SSA→AST→MIR 编译性能路线与实施记录 |
| [`docs/design/cross-block-regalloc-plan.md`](design/cross-block-regalloc-plan.md) | 跨块寄存器分配器 |
| [`docs/design/global-regalloc-cost-model-plan.md`](design/global-regalloc-cost-model-plan.md) | 全局分配代价模型调研 |
| [`docs/design/mir-backend-next-plan.md`](design/mir-backend-next-plan.md) | MIR 后端设计与下一步优化方案 |
| [`docs/design/MIR_OPTIMIZATION_PLAN.md`](design/MIR_OPTIMIZATION_PLAN.md) | MIR 模块优化与性能改进方案 |
| [`docs/design/mir-permanent-exceptions.md`](design/mir-permanent-exceptions.md) | MIR 永久例外清单与覆盖率门禁 |
| [`docs/design/OPTIMIZATION_COMPLETE.md`](design/OPTIMIZATION_COMPLETE.md) | SQL 数值聚合向量化与寄存器复用优化总结 |
| [`docs/design/OPTIMIZATION_RESULTS_SUMMARY.md`](design/OPTIMIZATION_RESULTS_SUMMARY.md) | SQL 优化实测结果汇总 |
| [`docs/design/OPTIMIZATION_SUMMARY.md`](design/OPTIMIZATION_SUMMARY.md) | SQL 优化方案简要说明 |
| [`docs/design/PERFORMANCE_OPTIMIZATION_PLAN.md`](design/PERFORMANCE_OPTIMIZATION_PLAN.md) | SQL 性能优化计划 |
| [`docs/design/perf-next-steps-plan.md`](design/perf-next-steps-plan.md) | 下一步性能优化方案 |
| [`docs/design/phase5-codegen-quality-plan.md`](design/phase5-codegen-quality-plan.md) | Phase 5 代码生成质量优化方案 |
| [`docs/design/riscv-backend-completion-plan.md`](design/riscv-backend-completion-plan.md) | RISC-V 后端补齐方案 |
| [`docs/design/runtime-perf-ssa-ast-mir-plan.md`](design/runtime-perf-ssa-ast-mir-plan.md) | SSA→AST→MIR 运行时性能路线图 |
| [`docs/design/x86-16-backend-plan.md`](design/x86-16-backend-plan.md) | x86-16（`-m16`）后端方案 |
| [`docs/design/aarch64_encoding_defects.md`](design/aarch64_encoding_defects.md) | AArch64 内联汇编编码缺陷登记 |

## `reports/` — 实测与验收报告（历史快照）

带日期的实测/验证报告，正文保留当时的读数与结论。

| 文件 | 内容 |
|------|------|
| [`docs/reports/dcc-codegen-quality-gap.md`](reports/dcc-codegen-quality-gap.md) | 生成质量与 GCC 的差距根因分析 |
| [`docs/reports/dcc-gcc-bench-report.md`](reports/dcc-gcc-bench-report.md) | GCC vs DCC 基准报告（由 `scripts/perf/bench_report.sh` 渲染） |
| [`docs/reports/dcc-kernel-build-verify-report.md`](reports/dcc-kernel-build-verify-report.md) | Linux 内核构建与验证报告 |
| [`docs/reports/dcc-lua-build-verify-report.md`](reports/dcc-lua-build-verify-report.md) | Lua 构建与验证报告 |
| [`docs/reports/dcc-sqlite-build-verify-report.md`](reports/dcc-sqlite-build-verify-report.md) | SQLite 构建与验证报告 |
| [`docs/reports/dcc-gcc-build-verify-report.md`](reports/dcc-gcc-build-verify-report.md) | GCC 15.3.0 验证报告 |
| [`docs/reports/phase2-4-mir-optimizations-benchmark.md`](reports/phase2-4-mir-optimizations-benchmark.md) | Phase 2-4 MIR 优化与 PGO 基准报告 |
