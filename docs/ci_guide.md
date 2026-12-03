# 推送并触发 CI 的精确操作

## 1. 推送代码 (2 选 1)

**A) 用脚本** (推荐):
```bash
cd ~/dcc
bash scripts/ci-trigger.sh
```

**B) 手动**:
```bash
cd ~/dcc
git push origin main
```

## 2. 查看 CI 结果

打开: https://github.com/digger-yu/dcc/actions

**push/PR 自动跑**:
- `dcc-e2e`: ~1–2 分钟
  - `cargo test --release`（单元 + integration + errors snapshot）
  - hello/arith/control/call 等 smoke 用例编译运行
  - `tests/fixtures/smoke/bad_syntax.c` 错误诊断断言（`error[E0006]` + `hint:`）

**仅手动触发**（不自动跑，节省 Actions 额度）:
- `kernel-benchmark`: 约 15–20 分钟, 编 Linux 内核 (Actions → kernel-benchmark → Run workflow)

上面的列表只是 workflow 视角。按**门禁强度**划分的测试分层见 第 6 节。

## 3. 第一性原理: 跑哪一个先看

`dcc-e2e` 是**核心验证**——1 分钟内告诉你 dcc 能不能编出能跑的二进制。
内核 bench 需要时手动跑即可。

## 4. e2e 失败怎么办

CI 会在日志中显示 dcc 的真实报错位置。看:
1. `cargo build --release` 是否过 (语法/类型错误)
2. `cargo test --release` 是否过 (integration + errors snapshot)
3. `Compile hello.c` 是否过 (codegen 错误)
4. `./hello` exit code 是否 42 (运行时错误)

### errors snapshot 不匹配

诊断格式或列号变更后，snapshot 可能失败。详见 [diagnostics.md](./diagnostics.md) 第 10 节。在 Linux 上更新:

```bash
DCC_UPDATE_SNAPSHOTS=1 cargo test --test errors --release
# 或
bash scripts/update_error_snapshots.sh
```

任何一个失败,把日志贴给我,我立刻修。

## 5. Linux 内核回归（可选）

在已经 clone Linux 7.1 源码树 + 已有 `.config` 的开发机上，可依次跑
`scripts/kernel_full_check.sh`（默认 modpost / QEMU / vmlinux，缺产物时 SKIP；已有 bzImage 后 QEMU 为硬门禁）。
需要硬门禁时运行 `STRICT_FULL_BUILD=1 bash scripts/kernel_full_check.sh`，
它会强制构建并要求 `vmlinux`、`bzImage`、modpost、pahole、objtool 全部通过。
`bzImage` 的 16 位 C（`arch/x86/boot/**`）已由 `src/codegen/x86_16/` 后端覆盖，all-dcc
可直接产出 `bzImage` 并启动到 `/init`（验证报告第 8.16 节）；PVH `vmlinux` 是并行的
第二条验收路线（`kernel_pvh_verify.sh`）。相关限制见 `kernel_build_guide.md` 第 9 节。
详见 `docs/kernel_build_guide.md`。

## 6. 测试分层（Tier 0–3）

DCC 的测试按**门禁强度**分四层。本节只做导航与概览；
**每个 Tier 的权威命令清单只有一处**：
[`tests/README.md`](../tests/README.md) 第 1.1 节「Tier 0 命令清单」。
本节**有意不复制完整清单**，避免出现第二套真源后漂移。

```text
Tier 0  PR 必绿（本地等价：make test）
        cargo build --tests / cargo test --release（全部 8 个顶层 target）
        + scripts/check_fixtures.sh（fixture 引用完整性，硬失败无开关）
        + scripts/check_fixtures_selftest.sh（对上述门禁本身做反向注入的元门禁）

Tier 1  Linux CI（.github/workflows）
        ci.yml / consistency.yml / gcc-dg.yml / torture.yml / sqlite-suite.yml
        └─ ci.yml = build 一次 → test / reproducibility / e2e 三个 job 并行 needs: build，
           下载 dcc-bin artifact，连 Rust 工具链都不装。
        └─ consistency.yml = 后端一致性门禁（parity / matrix），因为 artifact 不能跨
           workflow run 复用，它自带一个 build job，再供两个门禁 needs: build。
        └─ check_fixtures 落在 ci.yml 的 "Unit + integration tests" job（独立 step，不带 continue-on-error）
        └─ 两条 workflow 都故意**不加** paths-ignore：被 path filtering 跳过的 workflow，
          其 check 会停在 Pending，而 required status check 因此会把 docs-only PR 永远
          挡死；何况矩阵门禁的输入之一就是 docs/backend_feature_matrix.md，过滤 docs
          等于让只改这个 .md 的 PR 跳过唯一能验证它的检查（假绿）。
        └─ parity / matrix 拆分前后 job 显示名逐字未变，branch protection 里按 name 配
          的 required status checks 不需要改。

Tier 2  内核 / 性能
        scripts/kernel_full_check.sh、QEMU 启动矩阵、kernel-bench.yml（手动触发）

Tier 3  可选深测
        libiberty / GCC 源树（需设 `GCC_SRC` 环境变量）、STRICT_FULL_BUILD=1
```

| Tier | 何时必须跑 | 是否挡合并 | 触发入口 |
|------|------------|------------|----------|
| Tier 0 | 每个 PR / 提交前 | **挡**（任一条红即不可合并） | `make test`（= 第 6 节 四条逐字对应：`cargo build --tests` → `cargo test --release` → `scripts/check_fixtures.sh` → 元门禁 `scripts/check_fixtures_selftest.sh`）；`make test-all` = Tier 0 全量 + `scripts/test_all.sh`（examples 端到端冒烟） |
| Tier 1 | push / PR 自动跑（外部套件按需手动） | `ci.yml`（build / test / reproducibility / e2e）+ `consistency.yml`（build / parity / matrix）共 7 个 job 全为 required；`gcc-dg.yml`、`torture.yml`、`sqlite-suite.yml` 是 `workflow_dispatch` 手动作业（不挡单个 PR） | `.github/workflows/ci.yml`、`consistency.yml`（push/PR）＋ `gcc-dg.yml`、`torture.yml`、`sqlite-suite.yml`（手动） |
| Tier 2 | 需要内核级回归时（手动/定时） | 不挡单个 PR | `scripts/kernel_full_check.sh`、`kernel-bench.yml` |
| Tier 3 | 深测/取证 | 不挡 | `GCC_SRC=~/gcc-src cargo test`、`STRICT_FULL_BUILD=1` |

四条补充规则：

- **优先级**：Tier 2 的内核红灯优先于测试体系自身的整改，不得被 Tier 0 的改造挤占。
- **元门禁**：Tier 0 里 `check_fixtures_selftest.sh` 的作用是证明 `check_fixtures.sh` **真的会红**（反向注入 5 类违规，逐条 exit 1）；
  它自身失败同样视为主门禁失败。具体注入用例与期望标签见
  [`tests/README.md`](../tests/README.md) 第 7 节 与该脚本头部注释。
- **fail-fast 会遮住其余 target**：`make test` 第一条红即早退，所以「只要 lib 里有一条已知红」
  时它给出的是**单个 target 的读数**（integration / cpp_abi / disasm_snapshot 等根本没跑）。
  要看跨全部 target 的总量得直接 `bash scripts/cargo_test_summary.sh --no-fail-fast`
  （汇总器退出码仍透传 cargo 的，不判绿，因此这条不会把红项洗成绿）。跨 target 的完整读数就是这么取的。
- **`make test-all` 的覆盖面大于本表所列，且其中五条根本不在 CI 里**：除 Tier 0 四条与
  `scripts/test_all.sh` 冒烟外，它还会跑 `check_opt_equivalence.sh`、`check_rex_hygiene.sh`、
  `check_pipe_structure.sh`、`check_disasm_coverage.sh`（`LEVELS="0 2" CEILING=0`）与
  `arm_mips_golden_baseline.sh verify`。这五条在任何 `.github/workflows/*.yml` 里都没有调用点
  （`ci.yml` 只跑 `cargo test --release`、`check_reproducible_output.sh determinism` 与 e2e，
  `consistency.yml` 只跑 parity / matrix 两件），所以**「CI 绿」不构成对它们的任何保证**：改了 codegen 或交叉后端必须
  在本机跑 `make test-all`。判据本身的口径写在各脚本头注释与 `Makefile` 对应 target 上方 ——
  例如 disasm-cov 的 `CEILING` 必须给显式数字（不设就等于本次实测值，判据永不红），
  golden-cross 的 `verify` 模式明确禁止在 CI 里悄悄重写基线。
