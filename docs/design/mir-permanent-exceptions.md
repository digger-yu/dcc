# MIR 永久例外清单与覆盖率门禁（2026-12-23）

> 目标：除下列永久例外外，`tests/fixtures/c` 与 `tests/fixtures/opt` 的全部函数在
> `-O0/-O1/-O2/-O3` 均进入 MIR，且目标夹具接受率 **≥95%**；SQLite 3.54.1 四档
> 编译 **0 fallback**。低于阈值即门禁失败，不做静默降级。

## 1. 永久例外（不计入接受率分母）

| reason | 形态 | 原因 / 处理边界 |
|---|---|---|
| `nested-func` | GCC 嵌套函数（`f.is_nested` 或块内函数定义） | 需要 static chain / trampoline ABI，MIR 无此调用约定；由 legacy AST emitter 负责。 |
| `alias` | `__attribute__((alias(...)))` | 无函数体，仅别名符号声明，不属于函数 lowering。 |
| `ifunc-resolver` | `__attribute__((ifunc(...)))` | 符号解析器/IFUNC 发射由对象层处理，无普通函数体。 |
| `target-clones` | `__attribute__((target_clones(...)))` | 多版本克隆由对象层统一生成，不走单函数 MIR。 |
| `no-body` | 仅声明无定义的函数 | 无需生成代码。 |
| `vla` | 运行时 VLA、含 VLA 成员的 VM struct/union | 帧大小/字段偏移是运行期值，MIR 帧布局是静态布局。 |
| `register-asm` | 用户显式 `register ... asm("reg")` 且尚无 home | 需要 legacy 寄存器绑定/占用跟踪通道；自动 home 不属此列。 |
| `invoke` / `eh-landing-pad` | C++ `Invoke` / `EhLandingPad` | MIR 尚无异常边与 landing pad 语义；C 前端不产生。 |

## 2. 非例外（必须继续补齐，计入覆盖率）

- `ret-type` / `param-type` / `unsupported-local-type`：大 struct/union、__int128、
  long double、vector、complex 的 ABI 与局部对象现已支持；Atomic/Fract/Accum/BitInt
  等其余类型缺口仍属待补项，不得加入永久例外。
- `underscore-call`：`__builtin_*` / `__atomic_*` / `__sync_*` 缺口。现已补齐
  `clrsb`/`popcount`/`parity`/`isfinite`/`isnanl`/`nans`/`roundevenf128` 以及
  `lround`/`ilogb`/`lceil` 等整数返回数学内建。
- `lower` / `ssa`：降级失败（例如 long double 条件表达式 Select）应修复 lowering，
  不允许通过回退掩盖。
- `compound-lit` / `aggregate call` / `cleanup local` / `asm expr`：已在 MIR SSA/MIR
  lowering 中支持并有回归测试。

## 3. 覆盖率门禁

```bash
# 目标夹具四档接受率（排除永久例外后必须 ≥95%，当前实测 100%）
bash scripts/opt/mir_fixture_acceptance.sh

# SQLite 四档 0 fallback（严格模式，不允许 legacy 回退）
S=/root/sqlite-src-3540100
for opt in -O0 -O1 -O2 -O3; do
  DCC_MIR=1 DCC_MIR_STATS=1 target/release/dcc $opt \
    -DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE \
    -DSQLITE_THREADSAFE=1 -I$S -c $S/sqlite3.c -o /tmp/sqlite-$opt.o \
    2>/tmp/mirstat-$opt.log || exit 1
  ! grep 'ok=0' /tmp/mirstat-$opt.log || exit 1
  echo "$opt: $(grep -c 'ok=1' /tmp/mirstat-$opt.log) accepted, 0 rejected"
done
```
