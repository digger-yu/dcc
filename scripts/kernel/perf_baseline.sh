#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/kernel/perf_baseline.sh —— 跨 PR 编译性能基线。
#
# 与 `pass_stats.sh` 的分工：后者是 pass 级诊断（-O2 vs -O1 的命中率/耗时），
# 本脚本是**跨 PR 基线**：固定 6 个内核 `.i`，轮内配对测 -O0/-O1/-O2 墙钟与峰值 RSS，
# 输出 `scripts/baselines/perf.json`，`--check` 用 median 比值判退化。
#
# 输入清单：`scripts/baselines/perf_inputs.txt`（生成命令 + sha256）。只有
# `--refresh-inputs` 能改写它；无法生成时状态记 UNBUILT、sha256 记 "-"，绝不伪造。
#
# 用法：
#   bash scripts/kernel/perf_baseline.sh --write
#   bash scripts/kernel/perf_baseline.sh --check
#   bash scripts/kernel/perf_baseline.sh --refresh-inputs
#
# 环境变量：
#   KERNEL_DIR  内核源码树，默认 /root/linux-7.1
#   BUILD       O= 构建树，默认 /root/build-7.1-all
#   DCC         待测编译器，默认 target/release/dcc（无则 bin/dcc-kernel）
#   R           轮数，默认 15（要求 R≥15；--check 也接受更大的 R）
#   STRICT=1    基线/输入缺失时 FAIL（默认 SKIP）
#   PERF_PASS_STATS=1  调用既有 scripts/perf/pass_stats.sh 做 pass 级聚合（默认开）；
#                      它会对同样 6 个 TU 的 .o 做 rm -f + 两个档位重建（KCFLAGS），
#                      有副作用且较慢；只想要墙钟/RSS 基线时设 PERF_PASS_STATS=0。
#   PERF_INPUT_FILTER=<子串>  只跑匹配的输入（冒烟用，不写基线）
#   PERF_JOBS=N  并行任务数，默认 1（串行=原有行为）。N>1 时每个任务跑在独立子
#                进程里，并把 DCC_CODEGEN_THREADS 默认压到 1（除非显式指定），否则
#                -O2 档 N×8 个 codegen 线程会打满/超订核心，读数被争用抬高。
#                并行度/粒度/线程数写进 perf.json；--write 与 --check 必须同值，
#                跨协议比较时 --check 会打印 WARN。
#   PERF_SHARD=tu|cell  任务粒度。tu（默认）=每 TU 一任务，上限 6；cell=每个 (TU,档)
#                一任务，上限 18。8 核机器上 tu 最多 6 路，想试 8/12/16 路只能用 cell。
#   PERF_METADATA_ONLY=1  --write 只冻结清单/元数据（无测量值，status=UNMEASURED）
#   PERF_GCC_LEG=1|0 是否同时测 gcc 腿（默认 1；GCC_REF 不存在时整列 SKIP，不影响 dcc 判据）。
#                  gcc 腿不猜旗标：从 `$GCC_REF/<dir>/.<obj>.cmd` 的 `savedcmd_` 行取 kbuild
#                  原来的命令，`cwd=$GCC_REF`（O= 目录，否则相对 -I 找不到 include/generated），
#                  只把 `-o` 指向临时文件、把 `-O*` 覆盖成当前档。rc≠0 照样记录（例如内核
#                  `.i` 直接喂 gcc 会 `static assertion failed`；强改 -O0 也可能破坏旗标组合），
#                  这种档只写 `gcc_rc`、不产生比值。
#   GCC_REF       gcc 参考构建树（O=），默认 /root/build-gcc-ref
#   GCC_BIN       跑 gcc 腿的编译器，默认 gcc
#   GCC_REPS      gcc 腿每档重复次数，默认 3（取 median；gcc 腿不进 dcc 配对检验）
#   PERF_RATIO_GATE=1  把 dcc/gcc 比值接成门（默认**只报不判红**：目标线 0.5，
#                  当前实测约 ×4.0，先当数字用）；PERF_RATIO_MAX 默认 1.0（超过即 FAIL）。
#   PERF_CC_FLAGS  直接编译 .i 时传给 dcc 的语言/诊断旗标，默认见下方 CC_FLAGS。
#                  这些 .i 是 kbuild 用 `-std=gnu11 -fpermissive ...` 生成的：
#                  dcc 裸档默认已跟 gcc 15 走 `-std=gnu23`，不加就会把内核头文件里的
#                  `enum { false = 0, true = 1 };` 当 C23 关键字拒掉，全 18 档一起
#                  「编译失败」——那是语言档错，不是被测编译器退化。
#
# 判据（--check）：编译时间 median(r) > 基线 × 1.02，或 RSS > 基线 × 1.05 即失败。
# RSS 通道：GNU time 的 `-v`，未安装时用 python3 的 RUSAGE_CHILDREN 取子进程峰值
# （每档只起一个子进程，读数即该档 max RSS）；且 dcc 必须已实现 `DCC_MAX_RSS_MB`。
# 两者都缺时该列打印 `SKIP` 并给出原因，不参与判绿。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/../.." && pwd)}"
KERNEL_DIR="${KERNEL_DIR:-${KERNEL_TREE:-/root/linux-7.1}}"
BUILD="${BUILD:-/root/build-7.1-all}"
DCC="${DCC:-$DCC_REPO/target/release/dcc}"
[[ -x "$DCC" ]] || DCC="$DCC_REPO/bin/dcc-kernel"
R="${R:-15}"
STRICT="${STRICT:-0}"
MANIFEST="${PERF_INPUTS_MANIFEST:-$SCRIPT_DIR/../baselines/perf_inputs.txt}"
BASELINE="${PERF_BASELINE:-$SCRIPT_DIR/../baselines/perf.json}"
RAW_ROOT="${PERF_RAW_ROOT:-$SCRIPT_DIR/../baselines/perf_raw}"
TIME_BIN="${TIME_BIN:-/usr/bin/time}"
RUN_ID="${PERF_RUN_ID:-$(date +%Y%m%dT%H%M%S)}"
PASS_STATS_DIR=""
INPUT_FILTER="${PERF_INPUT_FILTER:-}"
# 与 `scripts/kernel/dcc-kernel-cc.sh` 的编译路径同口径：内核 TU 是 `-std=gnu11` 预处理的，
# 且 kbuild 明确给 `-Wno-incompatible-pointer-types` 一族留了余地（包装器再用
# `-fpermissive` 把 E1205/E1207 降级成 warning）。本脚本直接喂 `.i`，不经过 kbuild，
# 所以这里补上同一组旗标；否则语言档/诊断档的差异会被读成「编译失败」而不是待修的缺口。
CC_FLAGS="${PERF_CC_FLAGS:--std=gnu11 -fpermissive -Wno-implicit-declaration -fno-builtin-linker}"
read -r -a CC_FLAG_ARR <<<"$CC_FLAGS"
# `--check` 把的per-TU RSS 预算接成回归门。4096 MB 是**保守**阈值：
# 正常内核 TU 的峰值 RSS 远低于它（本机实测大 TU 约 1–2 GB），越过就说明某条
# pass 把整树复制/重跑了，没必要等到 OOM。仅在 `--check` 里打开，日常编译
# （DCC_MAX_RSS_MB 默认 0=关）不受影响。
PERF_MAX_RSS_MB="${PERF_MAX_RSS_MB:-4096}"
# gcc 腿（见头部 PERF_GCC_LEG）。这些变量只影响新增的 `gcc.tsv` 列，
# 不参与 dcc 自身的时间/RSS 判据，所以老基线（无 gcc 字段）仍然可比。
GCC_LEG="${PERF_GCC_LEG:-1}"
GCC_REF="${GCC_REF:-/root/build-gcc-ref}"
GCC_BIN="${GCC_BIN:-gcc}"
GCC_REPS="${GCC_REPS:-3}"
PERF_RATIO_GATE="${PERF_RATIO_GATE:-0}"
PERF_RATIO_MAX="${PERF_RATIO_MAX:-1.0}"

pass=0
fail=0
skip=0
input_missing=0
ok()   { echo "PASS: $*"; pass=$((pass + 1)); }
bad()  { echo "FAIL: $*"; fail=$((fail + 1)); }
note_skip() { echo "SKIP: $*"; skip=$((skip + 1)); }

usage() {
    sed -n '2,40p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
}

[[ $# -gt 0 ]] || usage
MODE="$1"

# 输入清单
read_manifest() {
    [[ -f "$MANIFEST" ]] || { echo "FATAL: 缺输入清单 $MANIFEST" >&2; exit 2; }
    grep -v '^[[:space:]]*#' "$MANIFEST" | grep -v '^[[:space:]]*$'
}

refresh_inputs() {
    echo "== --refresh-inputs：重新生成 6 个 .i 并更新 sha256 =="
    local tmp header obj status sha cmd rel got new_status
    tmp="$(mktemp)"
    header="$(grep '^#' "$MANIFEST")"
    while IFS=$'\t' read -r obj status sha cmd; do
        [[ -n "${obj:-}" ]] || continue
        echo "-- $obj"
        if KERNEL_DIR="$KERNEL_DIR" BUILD="$BUILD" \
           CC_WRAP="$DCC_REPO/scripts/kernel/dcc-kernel-cc.sh" \
           HOST_WRAP="$DCC_REPO/scripts/kernel/dcc-host-wrapper.sh" \
           bash -c "$cmd" >/tmp/perf-refresh.$$.log 2>&1; then
            rel="$BUILD/$obj"
            if [[ -f "$rel" ]]; then
                got="$(sha256sum "$rel" | awk '{print $1}')"
                printf '%s\tREADY\t%s\t%s\n' "$obj" "$got" "$cmd" >>"$tmp"
                echo "   READY $got"
            else
                printf '%s\tUNBUILT\t-\t%s\n' "$obj" "$cmd" >>"$tmp"
                echo "   UNBUILT（生成命令成功但产物不存在）"
            fi
        else
            printf '%s\tUNBUILT\t-\t%s\n' "$obj" "$cmd" >>"$tmp"
            echo "   UNBUILT（生成失败，日志 /tmp/perf-refresh.$$.log）"
        fi
    done < <(read_manifest)
    { printf '%s\n' "$header"; cat "$tmp"; } >"$MANIFEST"
    rm -f "$tmp"
    ok "输入清单已刷新：$MANIFEST"
}

# 能力探测
# RSS 通道有两条：GNU time 的 `-v`（权威）与 python3 的 RUSAGE_CHILDREN
# （本机没有 /usr/bin/time 时的替代；每档只起一个子进程，ru_maxrss 就是这一档的峰值）。
# 两者都拿不到才报 missing —— 否则基线永远停在 UNMEASURED，--check 只会 SKIP。
rss_capability() { # 输出 capable|missing-time|not-implemented
    if [[ ! -x "$TIME_BIN" ]] && ! command -v python3 >/dev/null 2>&1; then
        echo "missing-time"
        return
    fi
    # 起 dcc 已实现 DCC_MAX_RSS_MB（能力探测为真）；才把它接成 --check
    # 回归门。字符串表/源码任一命中即视为 capable（便于未重编二进制的树）。
    if strings "$DCC" 2>/dev/null | grep -q 'DCC_MAX_RSS_MB'; then
        echo "capable"
    elif grep -rqs 'DCC_MAX_RSS_MB' "$DCC_REPO/src"; then
        echo "capable"
    else
        echo "not-implemented"
    fi
}

sha256_of() { [[ -f "$1" ]] && sha256sum "$1" | awk '{print $1}' || echo "-"; }

# 代码尺寸护栏：内联后 `.text` 段字节数。
# 内联换取运行时的代价全记在这里——判据是「不超过基线 1.05×」，超了收 `cost_limit`
# （见），不回退整个功能。只用 binutils 的 `size`（脚本已有 objdump
# 依赖，同族工具），取不到就记 `-`（不因缺工具改变别的读数）。
text_size_of() { # $1=object -> bytes|-
    local f="$1" n
    [[ -f "$f" ]] || {
        echo "-"
        return
    }
    n="$(size -A "$f" 2>/dev/null | awk '$1 == ".text" { print $2; exit }')"
    echo "${n:--}"
}

# 测量
# 单轮单档：输出 "<ns>\t<rss_kb|SKIP>\t<rc>\t<text_bytes|->" 到 stdout。
# 时间从进程启动前量到退出后；python3 通道在子进程前后各取一次 monotonic_ns，
# 不含解释器启动开销。
measure_once() { # $1=level $2=src $3=out
    local lvl="$1" src="$2" out="$3"
    local t0 t1 rc=0 rss="SKIP" text="-"
    local err rssfile
    err="$(mktemp)"
    rssfile="$(mktemp)"
    if [[ -x "$TIME_BIN" ]]; then
        t0=$(date +%s%N)
        "$TIME_BIN" -v -o "$rssfile" "$DCC" "${CC_FLAG_ARR[@]}" "$lvl" -c -o "$out" "$src" >/dev/null 2>"$err" || rc=$?
        t1=$(date +%s%N)
        rss="$(awk -F': ' '/Maximum resident set size/ {print $2; exit}' "$rssfile" 2>/dev/null || true)"
        [[ -n "$rss" ]] || rss="SKIP"
    elif command -v python3 >/dev/null 2>&1; then
        # RUSAGE_CHILDREN 是「本进程已经 wait 过的所有子进程」的最大值；这里每个
        # python3 进程只跑一次编译，所以读数就是这一档的峰值 RSS（KB）。
        PERF_ERR_FILE="$err" python3 - "$DCC" "$lvl" "$out" "$src" "${CC_FLAG_ARR[@]}" >"$rssfile" <<'PY'
import os, resource, subprocess, sys, time

dcc, lvl, out, src = sys.argv[1:5]
extra = sys.argv[5:]
with open(os.environ["PERF_ERR_FILE"], "wb") as ef:
    t0 = time.monotonic_ns()
    rc = subprocess.call([dcc, *extra, lvl, "-c", "-o", out, src],
                         stdout=subprocess.DEVNULL, stderr=ef)
    t1 = time.monotonic_ns()
rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
print(f"{t1 - t0}\t{rss}\t{rc}")
PY
        local ns kb prc
        IFS=$'\t' read -r ns kb prc <"$rssfile"
        t0=0
        t1="${ns:-0}"
        rc="${prc:-1}"
        [[ -n "${kb:-}" ]] && rss="$kb"
    else
        t0=$(date +%s%N)
        "$DCC" "${CC_FLAG_ARR[@]}" "$lvl" -c -o "$out" "$src" >/dev/null 2>"$err" || rc=$?
        t1=$(date +%s%N)
    fi
    if [[ "$rc" != 0 ]]; then
        # RSS 预算越限（W1018）是**门禁级**失败，不能被当成「该档编译失败、
        # 跳过判据」—— 后者会让真正的内存回归静默变绿。
        if grep -q 'W1018' "$err" 2>/dev/null; then
            echo "RSS_OVER"
        else
            echo "FAILED:$rc"
        fi
        echo "  $(head -2 "$err" | tr '\n' ' ')" >&2
    else
        text="$(text_size_of "$out")"
        echo "$((t1 - t0))"$'\t'"$rss"$'\t'"$rc"$'\t'"$text"
    fi
    rm -f "$err" "$rssfile"
}

# gcc 腿
# `$1` = 相对 BUILD 的输入路径（如 fs/open.i）。`.cmd` 在 O= 树里是 `fs/.open.o.cmd`
# （basename 前加点），这与 kbuild 的命名规则一致。
gcc_cmd_path() { # $1=obj(rel) -> path|"" 
    local rel="$1" dir base
    dir="$(dirname "$rel")"
    base="$(basename "${rel%.i}")"
    if [[ "$dir" == "." ]]; then
        echo "$GCC_REF/.$base.o.cmd"
    else
        echo "$GCC_REF/$dir/.$base.o.cmd"
    fi
}

gcc_capability() { # -> capable|disabled|missing-ref|missing-gcc|missing-cmd
    [[ "$GCC_LEG" == "1" ]] || {
        echo "disabled"
        return
    }
    [[ -d "$GCC_REF" ]] || {
        echo "missing-ref"
        return
    }
    command -v "$GCC_BIN" >/dev/null 2>&1 || {
        echo "missing-gcc"
        return
    }
    command -v python3 >/dev/null 2>&1 || {
        echo "missing-gcc"
        return
    }
    echo "capable"
}

# 单档 gcc 计时：输出 `obj\tlvl\tns\trc\t<覆盖掉的 -O 个数>` 到 stdout；
# 拿不到 `.cmd` 时返回 1（调用方记 NA）。时间与 rc 都记录：rc≠0 的档只作"该档 gcc 不可测"
# 的证据，不参与比值（`--check` 会打 SKIP 并说明）。
gcc_measure() { # $1=obj(rel) $2=level
    local rel="$1" lvl="$2" cmdpath
    cmdpath="$(gcc_cmd_path "$rel")"
    [[ -f "$cmdpath" ]] || return 1
    GCC_BIN="$GCC_BIN" python3 - "$cmdpath" "$GCC_REF" "$lvl" "$GCC_REPS" "$rel" <<'PY'
import os, re, shlex, subprocess, sys, tempfile
from statistics import median

cmd_path, cwd, lvl, reps, obj = sys.argv[1:6]
gcc_bin = os.environ.get("GCC_BIN") or "gcc"
src = open(cmd_path, encoding="utf-8", errors="replace").read()
m = re.search(r"savedcmd_[^\n]*?=\s*(.*)", src)
if not m:
    sys.exit(1)
# `.cmd` 里 `savedcmd_... := <命令>; <依赖说明>`，只取分号前那半句命令。
argv = shlex.split(m.group(1).replace("\\\n", " ").split(";")[0])
if not argv:
    sys.exit(1)

out = tempfile.mkstemp(prefix="perf-gcc-", suffix=".o")[1]
new = []
replaced, flagdiff = False, 0
i = 0
while i < len(argv):
    a = argv[i]
    if a == "-o":
        new += ["-o", out]
        i += 2
        continue
    if a.startswith("-O"):
        # `.cmd` 自带 `-O2`（kbuild 档）；当前要测哪档就换成哪档。
        if not replaced:
            new.append(lvl)
            replaced = True
        flagdiff += 1
        i += 1
        continue
    new.append(a)
    i += 1
if not replaced:
    new.append(lvl)
if gcc_bin and os.path.basename(new[0]) != gcc_bin:
    new[0] = gcc_bin
# `-Werror*`：gcc 腿量的是"编译这个 TU 要多久"，而 `-Werror` 会把警告变成中止
# （实测 `-O0` 在 `fs/open.c:196` 撞 `-Werror=return-type`，直接 rc=1，一行没编完）。
# 只去掉 -Werror 类旗标，**不**加 `-w`（警告本身仍产生，成本保留），并记录是否动过。
werr = 0
kept = []
for a in new:
    if a.startswith("-Werror"):
        werr = 1
        continue
    kept.append(a)
new = kept

samples, rc, err_txt = [], 0, ""
for _ in range(max(1, int(reps))):
    t0 = __import__("time").monotonic_ns()
    pr = subprocess.run(new, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    t1 = __import__("time").monotonic_ns()
    rc = max(rc, pr.returncode)
    if pr.returncode != 0 and not err_txt:
        # 优先取含 `error:` 的那一行（第一行往往只是 "In function ‘x’:" 上下文），
        # 去掉 tab/换行：rc≠0 的档要让 `--check` 能说清"为什么不可测"。
        lines = [ln.strip() for ln in pr.stderr.decode("utf-8", "replace").splitlines() if ln.strip()]
        pick = next((ln for ln in lines if "error:" in ln), lines[0] if lines else "")
        err_txt = pick[:160].replace("\t", " ")
    samples.append(t1 - t0)
try:
    os.unlink(out)
except OSError:
    pass
print(f"{obj}\t{lvl}\t{int(median(samples))}\t{rc}\t{flagdiff}\t{werr}\t{err_txt}")
PY
}

# 单个输入的完整测量（预热 3 档 + R 轮 × 3 档）。写分片文件，由 measure_all 合并：
#   <run_dir>/meta.<name>.tsv / inputs.<name>.tsv / errors.<name>.tsv
# 计数以「本 TU 增量」写入 <run_dir>/.cnt.<name>——并行时每个 TU 跑在独立子 shell，
# 直接改全局 pass/fail/skip 会丢账，改为落盘后由父进程汇总。
measure_one_input() { # $1=run_dir $2=obj $3=status $4=sha [$5=只跑该档]
    local run_dir="$1" obj="$2" status="$3" sha="$4" only_lvl="${5:-}"
    local rel="$BUILD/$obj"
    local name suffix
    name="$(echo "${obj%.i}" | tr '/' '_')"
    local -a levels=()
    if [[ -n "$only_lvl" ]]; then
        suffix=".$name.$only_lvl"
        levels=("$only_lvl")
    else
        suffix=".$name"
        levels=(-O0 -O1 -O2)
    fi
    local meta inputs errors counter gccfile
    meta="$run_dir/meta$suffix.tsv"
    inputs="$run_dir/inputs$suffix.tsv"
    errors="$run_dir/errors$suffix.tsv"
    counter="$run_dir/.cnt$suffix"
    gccfile="$run_dir/gcc$suffix.tsv"
    : >"$meta"
    : >"$inputs"
    : >"$errors"
    : >"$gccfile"
    pass=0
    fail=0
    skip=0
    input_missing=0
    declare -A BROKEN=()

    if [[ ! -f "$rel" ]]; then
        echo "SKIP: 输入不存在 $rel（先跑 --refresh-inputs）"
        skip=$((skip + 1))
        input_missing=1
        printf '%s\tMISSING\t-\n' "$obj" >>"$inputs"
    else
        local got
        got="$(sha256_of "$rel")"
        if [[ "$status" == "READY" && "$sha" != "-" && "$sha" != "$got" ]]; then
            printf '%s\tDRIFT\t%s\n' "$obj" "$got" >>"$inputs"
            echo "FAIL: $obj sha256 与清单不符（清单 $sha / 实际 $got）"
            fail=$((fail + 1))
        else
            printf '%s\tREADY\t%s\n' "$obj" "$got" >>"$inputs"
            if [[ -n "$only_lvl" ]]; then
                echo "-- $obj $only_lvl（$R 轮）"
            else
                echo "-- $obj（$R 轮 × -O0/-O1/-O2）"
            fi
            local r lvl out key sample reason
            # 预热轮：不计入样本。--check 实测到同一 TU 三档一起漂移 +1.9~+3.3%
            # （`mm/page_alloc.i`，dcc sha256 未变，随后手跑 10 次仍在该读数上），
            # 说明冷/热机状态能把跨轮比较推到 ×1.02 门槛以外。先按档各跑一次、
            # 不记数，让页缓存与频率状态在 R 轮开始前就稳定（判据不变，只改测量协议）。
            for lvl in "${levels[@]}"; do
                out="$(mktemp --suffix=.o)"
                measure_once "$lvl" "$rel" "$out" >/dev/null 2>&1 || true
                rm -f "$out"
            done
            # gcc 腿：与 dcc 的 R 轮无关，每档只测一次（GCC_REPS 次取 median）。
            # 放在预热之后，让两边的页缓存状态尽量同起点。
            if [[ "$GCC_LEG" == "1" ]]; then
                local gline
                for lvl in "${levels[@]}"; do
                    # 传相对路径（`$obj`）：gcc_cmd_path 要拼成 `$GCC_REF/<dir>/.<obj>.o.cmd`，
                    # 传 `$rel`（包含 BUILD 前缀）会拼出错路径。
                    if gline="$(gcc_measure "$obj" "$lvl" 2>/dev/null)" && [[ -n "$gline" ]]; then
                        printf '%s\n' "$gline" >>"$gccfile"
                    else
                        # 没有 `.cmd`（或解析失败）：记 NA，`--check` 打 SKIP。
                        printf '%s\t%s\tNA\t-1\t0\n' "$obj" "$lvl" >>"$gccfile"
                    fi
                done
            fi
            for r in $(seq 1 "$R"); do
                for lvl in "${levels[@]}"; do
                    key="$obj|$lvl"
                    if [[ -n "${BROKEN[$key]:-}" ]]; then
                        printf '%s\t%s\t%s\tFAILED\n' "$obj" "$lvl" "$r" >>"$meta"
                        continue
                    fi
                    out="$(mktemp --suffix=.o)"
                    sample="$(measure_once "$lvl" "$rel" "$out" || true)"
                    rm -f "$out"
                    if [[ "$sample" == RSS_OVER ]]; then
                        printf '%s\t%s\t%s\tRSS_OVER\n' "$obj" "$lvl" "$r" >>"$meta"
                        printf '%s\t%s\t%s\n' "$obj" "$lvl" "W1018" >>"$errors"
                        bad "$obj $lvl 越过 DCC_MAX_RSS_MB=${DCC_MAX_RSS_MB:-?}（W1018）"
                    elif [[ "$sample" == FAILED:* ]]; then
                        printf '%s\t%s\t%s\tFAILED\n' "$obj" "$lvl" "$r" >>"$meta"
                        if [[ -z "${BROKEN[$key]:-}" ]]; then
                            BROKEN[$key]=1
                            reason="$(printf '%s' "$sample" | sed 's/^FAILED://')"
                            printf '%s\t%s\t%s\n' "$obj" "$lvl" "$reason" >>"$errors"
                            note_skip "$obj $lvl 编译失败（rc=$reason），该档不参与时间判据"
                        fi
                    else
                        printf '%s\t%s\t%s\t%s\n' "$obj" "$lvl" "$r" "$sample" >>"$meta"
                    fi
                done
            done
        fi
    fi
    printf 'pass\t%s\nfail\t%s\nskip\t%s\ninput_missing\t%s\n' \
        "$pass" "$fail" "$skip" "$input_missing" >"$counter"
}

# 分片并行。两种任务粒度（PERF_SHARD）：
#   tu   （默认）每个 TU 一个任务，任务内 3 档顺序跑 —— 并行度上限 = TU 数（当前 6）。
#   cell         每个 (TU,档) 一个任务 —— 上限 = 6×3 = 18，配合 8 核可压到 jobs≥8。
# 无论哪种粒度，合并时都按「TU 顺序 → 轮次 → 档」重排，得到与串行完全相同的
# meta.tsv 行序，所以 --check 的逐轮配对（samples_ns[i] vs 基线[i]）不会错位。
measure_all() {
    local run_dir="$1"
    mkdir -p "$run_dir"
    local -a OBJS=() STATS=() SHAS=()
    local obj status sha cmd
    while IFS=$'\t' read -r obj status sha cmd; do
        [[ -n "${obj:-}" ]] || continue
        if [[ -n "$INPUT_FILTER" && "$obj" != *"$INPUT_FILTER"* ]]; then
            continue
        fi
        OBJS+=("$obj")
        STATS+=("$status")
        SHAS+=("$sha")
    done < <(read_manifest)

    local total=${#OBJS[@]}
    if [[ "$total" -eq 0 ]]; then
        : >"$run_dir/meta.tsv"
        : >"$run_dir/inputs.tsv"
        : >"$run_dir/errors.tsv"
        return 0
    fi

    local shard="${PERF_SHARD:-tu}"
    [[ "$shard" == "cell" ]] || shard=tu

    local -a T_OBJ=() T_STAT=() T_SHA=() T_LVL=() T_LABEL=()
    local i lvl
    for i in "${!OBJS[@]}"; do
        if [[ "$shard" == "cell" ]]; then
            for lvl in -O0 -O1 -O2; do
                T_OBJ+=("${OBJS[$i]}")
                T_STAT+=("${STATS[$i]}")
                T_SHA+=("${SHAS[$i]}")
                T_LVL+=("$lvl")
                T_LABEL+=("$(echo "${OBJS[$i]%.i}" | tr '/' '_').$lvl")
            done
        else
            T_OBJ+=("${OBJS[$i]}")
            T_STAT+=("${STATS[$i]}")
            T_SHA+=("${SHAS[$i]}")
            T_LVL+=("")
            T_LABEL+=("$(echo "${OBJS[$i]%.i}" | tr '/' '_')")
        fi
    done

    local ntasks=${#T_OBJ[@]}
    local jobs="${PERF_JOBS:-1}"
    [[ "$jobs" =~ ^[1-9][0-9]*$ ]] || jobs=1
    if (( jobs > ntasks )); then
        jobs=$ntasks
    fi
    if (( jobs > 1 )) && (( BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] < 3) )); then
        echo "WARN: bash ${BASH_VERSION} 不支持 wait -n，PERF_JOBS=$jobs 退回串行" >&2
        jobs=1
    fi

    local name pid launched=0 finished=0
    for i in "${!T_OBJ[@]}"; do
        name="${T_LABEL[$i]}"
        # 子 shell 里跑一个任务；stdout/stderr 落盘，避免并行时行交错。
        (
            set +e
            measure_one_input "$run_dir" "${T_OBJ[$i]}" "${T_STAT[$i]}" "${T_SHA[$i]}" "${T_LVL[$i]}"
        ) >"$run_dir/.log.$name" 2>&1 &
        pid=$!
        launched=$((launched + 1))
        if (( jobs == 1 )); then
            wait "$pid" || true
            finished=$((finished + 1))
            cat "$run_dir/.log.$name"
        elif (( launched - finished >= jobs )); then
            # wait -n 回收任意一个已完成的 worker（同时清掉僵尸），保证并发 ≤ jobs。
            wait -n 2>/dev/null || true
            finished=$((finished + 1))
        fi
    done
    if (( jobs > 1 )); then
        wait || true
        for i in "${!T_LABEL[@]}"; do
            if [[ -f "$run_dir/.log.${T_LABEL[$i]}" ]]; then
                cat "$run_dir/.log.${T_LABEL[$i]}"
            fi
        done
    fi

    # 合并分片：inputs/errors 按 TU 顺序；meta 按「轮 → 档」重排（见函数头注释）。
    : >"$run_dir/meta.tsv"
    : >"$run_dir/inputs.tsv"
    : >"$run_dir/errors.tsv"
    : >"$run_dir/gcc.tsv"
    local f k v
    for i in "${!OBJS[@]}"; do
        name="$(echo "${OBJS[$i]%.i}" | tr '/' '_')"
        for f in "$run_dir"/inputs."$name"*.tsv; do
            if [[ -f "$f" ]]; then cat "$f" >>"$run_dir/inputs.tsv"; fi
        done
        for f in "$run_dir"/errors."$name"*.tsv; do
            if [[ -f "$f" ]]; then cat "$f" >>"$run_dir/errors.tsv"; fi
        done
        for f in "$run_dir"/gcc."$name"*.tsv; do
            if [[ -f "$f" ]]; then cat "$f" >>"$run_dir/gcc.tsv"; fi
        done
        {
            for f in "$run_dir"/meta."$name"*.tsv; do
                if [[ -f "$f" ]]; then cat "$f"; fi
            done
        } | sort -t$'\t' -k3,3n -k2,2 >>"$run_dir/meta.tsv"
    done
    # 汇总计数（每个任务写自己的增量，父进程累加）。
    for f in "$run_dir"/.cnt.*; do
        if [[ -f "$f" ]]; then
            while IFS=$'\t' read -r k v; do
                case "$k" in
                    pass) pass=$((pass + v)) ;;
                    fail) fail=$((fail + v)) ;;
                    skip) skip=$((skip + v)) ;;
                    input_missing) input_missing=$((input_missing + v)) ;;
                esac
            done <"$f"
        fi
    done
    for i in "${!T_LABEL[@]}"; do
        if [[ ! -f "$run_dir/.cnt.${T_LABEL[$i]}" ]]; then
            echo "WARN: worker 未产出计数文件 .cnt.${T_LABEL[$i]}（该任务可能异常退出）" >&2
            fail=$((fail + 1))
        fi
    done
    rm -f "$run_dir"/.log.* "$run_dir"/.cnt.* "$run_dir"/meta.*.tsv \
          "$run_dir"/inputs.*.tsv "$run_dir"/errors.*.tsv "$run_dir"/gcc.*.tsv
}

# JSON 写/比较
write_json() { # $1=run_dir $2=out_json $3=status
    local run_dir="$1" out="$2" status="${3:-MEASURED}"
    local dcc_sha config_sha manifest_sha cap
    dcc_sha="$(sha256_of "$DCC")"
    config_sha="$(sha256_of "$BUILD/.config")"
    manifest_sha="$(sha256_of "$MANIFEST")"
    cap="$(rss_capability)"
    python3 - "$run_dir" "$out" "$DCC" "$dcc_sha" "$config_sha" "$manifest_sha" \
        "$R" "$KERNEL_DIR" "$BUILD" "$cap" "$status" \
        "${PERF_JOBS:-1}" "${DCC_CODEGEN_THREADS:--}" "${PERF_SHARD:-tu}" \
        "$(gcc_capability)" "$GCC_REF" "$GCC_REPS" <<'PY'
import json, os, sys
from statistics import median
(run_dir, out, dcc, dcc_sha, config_sha, manifest_sha, r, kernel_dir, build, cap,
 status, pjobs, cgt, shard, gcap, gref, greps) = sys.argv[1:]
meta = {}
inputs = {}
errors = {}
gcc_cells = {}
with open(os.path.join(run_dir, "inputs.tsv")) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) >= 3:
            inputs[p[0]] = {"status": p[1], "sha256": p[2]}
err_path = os.path.join(run_dir, "errors.tsv")
if os.path.exists(err_path):
    with open(err_path) as f:
        for line in f:
            p = line.rstrip("\n").split("\t")
            if len(p) >= 3:
                errors.setdefault(p[0], {})[p[1]] = p[2]
with open(os.path.join(run_dir, "meta.tsv")) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) < 4:
            continue
        obj, lvl, rnd, ns = p[0], p[1], p[2], p[3]
        rss = p[4] if len(p) > 4 else "-"
        text = p[6] if len(p) > 6 else "-"
        rec = meta.setdefault(obj, {}).setdefault(lvl, {"samples_ns": [], "samples_rss_kb": [], "samples_text": []})
        if ns == "FAILED":
            rec.setdefault("failed_rounds", []).append(int(rnd))
        else:
            rec["samples_ns"].append(int(ns))
            try:
                rec["samples_rss_kb"].append(int(rss))
            except ValueError:
                pass
            try:
                rec.setdefault("samples_text", []).append(int(text))
            except ValueError:
                pass
for obj, levels in meta.items():
    for lvl, rec in levels.items():
        rec["median_ns"] = int(median(rec["samples_ns"])) if rec["samples_ns"] else None
        rec["median_rss_kb"] = int(median(rec["samples_rss_kb"])) if rec["samples_rss_kb"] else None
        texts = rec.get("samples_text") or []
        rec["median_text_bytes"] = int(median(texts)) if texts else None

# gcc 腿：`gcc.tsv` 由 measure_one_input 落分片、measure_all 合并；缺文件或 NA 即"该档不可测"。
gccp = os.path.join(run_dir, "gcc.tsv")
if os.path.exists(gccp):
    with open(gccp) as f:
        for line in f:
            p = line.rstrip("\n").split("\t")
            if len(p) < 4:
                continue
            obj, lvl, ns, rc = p[0], p[1], p[2], p[3]
            fd = p[4] if len(p) > 4 else "0"
            werr = p[5] if len(p) > 5 else "0"
            err = p[6] if len(p) > 6 else ""
            rec = gcc_cells.setdefault(obj, {}).setdefault(lvl, {})
            if ns == "NA" or rc in ("-1", ""):
                rec["gcc_ns"] = None
                rec["gcc_rc"] = None
                rec["gcc_flag_overrides"] = None
                rec["gcc_err"] = None
                rec["gcc_note"] = "no-cmd"
                continue
            rec["gcc_ns"] = int(ns)
            rec["gcc_rc"] = int(rc)
            rec["gcc_samples"] = int(greps) if str(greps).isdigit() else None
            rec["gcc_flag_overrides"] = int(fd) if fd.isdigit() else None
            rec["gcc_werror_disabled"] = bool(int(werr)) if werr.isdigit() else None
            rec["gcc_err"] = (err or None)
            rec["gcc_note"] = None if int(rc) == 0 else "gcc-rc-nonzero"

for obj, levels in meta.items():
    for lvl, rec in levels.items():
        g = gcc_cells.get(obj, {}).get(lvl)
        if g:
            rec.update(g)
        dns = rec.get("median_ns")
        gns = rec.get("gcc_ns")
        rec["ratio_target"] = 0.5
        if dns and gns and not rec.get("gcc_rc"):
            rec["ratio_dcc_gcc"] = round(dns / gns, 4)
        else:
            rec["ratio_dcc_gcc"] = None
data = {
    "schema": 2,
    "status": status,
    "metric": "per-input paired -O0/-O1/-O2 wall clock + peak RSS (GNU time -v / python3 RUSAGE_CHILDREN) + post-inline .text bytes + gcc leg (kbuild .cmd, -O override) with dcc/gcc ratio",
    "generated_at": os.popen("date -Is").read().strip(),
    "dcc": dcc,
    "dcc_sha256": dcc_sha,
    "config_sha256": config_sha,
    "manifest_sha256": manifest_sha,
    "kernel_dir": kernel_dir,
    "build": build,
    "rounds": int(r),
    "parallel_jobs": int(pjobs),
    "shard": shard,
    "codegen_threads": (int(cgt) if cgt.isdigit() else None),
    "rss_capability": cap,
    "gcc_capability": gcap,
    "gcc_ref": (gref or None) if gcap != "disabled" else None,
    "gcc_reps": int(greps) if str(greps).isdigit() else None,
    "raw_dir": run_dir,
    "status_note": (
        "metadata only: 未写入任何测量值；--check 会逐档 SKIP，"
        "需要 R≥15 的 --write 才能产生可比较的时间/RSS 基线"
        if status == "UNMEASURED" else
        ("部分档位编译失败，见 errors；失败档在 --check 中 SKIP"
         if status == "PARTIAL" else "")
    ),
    "inputs": inputs,
    "errors": errors,
    "measurements": meta,
}
with open(out, "w") as f:
    json.dump(data, f, indent=2, sort_keys=True)
    f.write("\n")
print("wrote", out)
PY
}

check_json() { # $1=run_dir；返回 0/1
    local run_dir="$1"
    PERF_JOBS="${PERF_JOBS:-1}" PERF_SHARD="${PERF_SHARD:-tu}" \
        python3 - "$BASELINE" "$run_dir" <<'PY'
import json, os, sys
from statistics import median
from math import comb

base_path, run_dir = sys.argv[1:]

def sign_p(k, n):
    if n == 0:
        return 1.0
    tail = sum(comb(n, i) for i in range(0, min(k, n - k) + 1)) / (2 ** n)
    return min(1.0, 2 * tail)

with open(base_path) as f:
    base = json.load(f)
if base.get("status") not in ("MEASURED", "PARTIAL"):
    print(f"SKIP: 基线 status={base.get('status')!r}，没有可比较的测量值")
    sys.exit(0)
# 协议一致性提示：并行度/分片粒度不同时绝对读数不可比，但判据仍按数值执行（不吞结果）。
cur_jobs = int(os.environ.get("PERF_JOBS", "1") or 1)
base_jobs = int(base.get("parallel_jobs") or 1)
cur_shard = os.environ.get("PERF_SHARD", "tu")
base_shard = base.get("shard") or "tu"
if cur_jobs != base_jobs or cur_shard != base_shard:
    print(f"WARN: 测量协议与基线不一致（PERF_JOBS 基线={base_jobs} / 当前={cur_jobs}，"
          f"PERF_SHARD 基线={base_shard} / 当前={cur_shard}）；绝对值比值可能失真，"
          f"建议用录制基线时的并行度/粒度复跑")
cur_inputs = {}
cur = {}
with open(os.path.join(run_dir, "inputs.tsv")) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) >= 3:
            cur_inputs[p[0]] = {"status": p[1], "sha256": p[2]}
with open(os.path.join(run_dir, "meta.tsv")) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) < 4:
            continue
        obj, lvl, ns = p[0], p[1], p[3]
        rss = p[4] if len(p) > 4 else "-"
        rec = cur.setdefault(obj, {}).setdefault(lvl, {"ns": [], "rss": []})
        if ns == "FAILED":
            rec.setdefault("failed", 0)
            rec["failed"] += 1
        else:
            rec["ns"].append(int(ns))
            try:
                rec["rss"].append(int(rss))
            except ValueError:
                pass

# gcc 腿：本轮自己的读数（基线侧从 `measurements[...]["gcc_ns"]` 读）。
gcc_cur = {}
gccp = os.path.join(run_dir, "gcc.tsv")
if os.path.exists(gccp):
    with open(gccp) as f:
        for line in f:
            p = line.rstrip("\n").split("\t")
            if len(p) < 4 or p[2] == "NA" or p[3] in ("-1", ""):
                continue
            gcc_cur.setdefault(p[0], {})[p[1]] = {
                "gcc_ns": int(p[2]),
                "gcc_rc": int(p[3]),
                "gcc_err": (p[6] if len(p) > 6 and p[6] else None),
            }

fails = 0
skips = 0
for obj, b in sorted(base.get("measurements", {}).items()):
    bstat = base.get("inputs", {}).get(obj, {})
    cstat = cur_inputs.get(obj)
    if cstat is None:
        print(f"SKIP: {obj}（本轮未测）")
        skips += 1
        continue
    if cstat.get("status") != "READY":
        print(f"SKIP: {obj} 输入未就绪（{cstat.get('status')}）")
        skips += 1
        continue
    if bstat.get("sha256") not in (None, "-", cstat.get("sha256")):
        print(f"FAIL: {obj} 输入 sha256 漂移（基线 {bstat.get('sha256')} / 当前 {cstat.get('sha256')}）")
        fails += 1
        continue
    for lvl in ("-O0", "-O1", "-O2"):
        br = b.get(lvl, {})
        cr = cur.get(obj, {}).get(lvl, {})
        if cr.get("failed"):
            if br.get("failed_rounds") and not br.get("samples_ns"):
                print(f"SKIP: {obj} {lvl} 当前也编译失败，且基线该档同样不可编译"
                      f"（{base.get('errors', {}).get(obj, {}).get(lvl, '无记录')}）")
                skips += 1
            else:
                print(f"FAIL: {obj} {lvl} 有 {cr['failed']} 轮编译失败（基线该档可编译）")
                fails += 1
            continue
        bmed = br.get("median_ns")
        cns = cr.get("ns", [])
        if not bmed or not cns:
            print(f"SKIP: {obj} {lvl} 缺样本")
            skips += 1
            continue
        cmed = int(median(cns))
        ratio = cmed / bmed
        bs = br.get("samples_ns", [])
        n = min(len(bs), len(cns))
        k = sum(1 for i in range(n) if cns[i] > bs[i]) if n else 0
        p = sign_p(k, n)
        msg = (f"{obj} {lvl}: median {cmed/1e6:.1f} ms vs 基线 {bmed/1e6:.1f} ms "
               f"(×{ratio:.3f})，符号检验 p={p:.3f} (n={n})")
        if ratio > 1.02:
            print("FAIL: " + msg)
            fails += 1
        else:
            print("PASS: " + msg)
        # gcc 腿：只对"基线与本轮 gcc 都 rc=0"的档给比值。
        # 默认只报不判红——目标线是 0.5，当前实测约 ×4.0，先把它当数字用；
        # PERF_RATIO_GATE=1 时才按 PERF_RATIO_MAX（默认 1.0）判红。
        cg = gcc_cur.get(obj, {}).get(lvl, {})
        bg, bgrc = br.get("gcc_ns"), br.get("gcc_rc")
        cgns, cgrc = cg.get("gcc_ns"), cg.get("gcc_rc")
        tgt = br.get("ratio_target", 0.5)
        if bgrc or cgrc:
            why = br.get("gcc_err") or cg.get("gcc_err") or "无 stderr"
            print(f"  SKIP: dcc/gcc 比值（gcc rc≠0：基线 {bgrc} / 当前 {cgrc}；{why}）")
        elif bg and cgns:
            rg = cmed / cgns
            body = f"dcc/gcc ×{rg:.2f}（基线 ×{bmed / bg:.2f}，目标 ≤{tgt:.2f}）"
            if os.environ.get("PERF_RATIO_GATE") == "1":
                gmax = float(os.environ.get("PERF_RATIO_MAX", "1.0"))
                if rg > gmax:
                    print(f"  FAIL: {body} 超过 PERF_RATIO_MAX={gmax}")
                    fails += 1
                else:
                    print(f"  PASS: {body}")
            else:
                print(f"  RATIO: {body}（只报）")
        else:
            print("  SKIP: dcc/gcc 比值（基线或无本轮 gcc 读数；先 --write 带 PERF_GCC_LEG=1）")
        # RSS 判据只有能力就绪时才真实执行。
        brm = br.get("median_rss_kb")
        crm = cr.get("rss", [])
        if base.get("rss_capability") != "capable":
            print(f"  SKIP: RSS 判定（capability={base.get('rss_capability')}；"
                  f"dcc 未实现 DCC_MAX_RSS_MB 或缺 /usr/bin/time）")
        elif brm and crm:
            crmed = int(median(crm))
            if crmed > brm * 1.05:
                print(f"  FAIL: RSS {crmed} KB > 基线 {brm} KB × 1.05")
                fails += 1
            else:
                print(f"  PASS: RSS {crmed} KB（基线 {brm} KB）")
        else:
            print("  SKIP: RSS 缺样本")
print(f"== perf check: {fails} failed, {skips} skipped")
sys.exit(1 if fails else 0)
PY
}

# 并行分片时压低 dcc 内部 codegen 线程：-O2 默认按 available_parallelism() 起 worker，
# N 路并行会 N×8 线程抢 8 核。串行（PERF_JOBS=1）不设该变量，行为与旧版逐字一致。
if [[ "${PERF_JOBS:-1}" =~ ^[1-9][0-9]*$ ]] && (( ${PERF_JOBS:-1} > 1 )); then
    export DCC_CODEGEN_THREADS="${DCC_CODEGEN_THREADS:-1}"
fi

# 主流程
case "$MODE" in
    --refresh-inputs) refresh_inputs ;;
    --write)
        [[ -x "$DCC" ]] || { echo "FATAL: dcc 不可执行：$DCC" >&2; exit 2; }
        [[ -d "$BUILD" ]] || { echo "FATAL: BUILD 不存在：$BUILD" >&2; exit 2; }
        if [[ "$R" -lt 15 && "${PERF_ALLOW_LOW_R:-0}" != "1" ]]; then
            echo "FATAL: --write 要求 R≥15（当前 $R；冒烟可设 PERF_ALLOW_LOW_R=1）" >&2
            exit 2
        fi
        run_dir="$RAW_ROOT/$RUN_ID"
        if [[ "${PERF_METADATA_ONLY:-0}" == "1" ]]; then
            # 只冻结清单/元数据：不编译、不写任何测量值。status=UNMEASURED，
            # `--check` 会逐档 SKIP，不会把空对象当绿。
            mkdir -p "$run_dir"
            : >"$run_dir/meta.tsv"
            : >"$run_dir/errors.tsv"
            : >"$run_dir/inputs.tsv"
            while IFS=$'\t' read -r obj status sha cmd; do
                [[ -n "${obj:-}" ]] || continue
                if [[ -f "$BUILD/$obj" ]]; then
                    got="$(sha256_of "$BUILD/$obj")"
                    printf '%s\tREADY\t%s\n' "$obj" "$got" >>"$run_dir/inputs.tsv"
                else
                    printf '%s\tMISSING\t-\n' "$obj" >>"$run_dir/inputs.tsv"
                    input_missing=1
                fi
            done < <(read_manifest)
            write_json "$run_dir" "$BASELINE" UNMEASURED
            note_skip "PERF_METADATA_ONLY=1：只冻结清单与元数据，无测量值（status=UNMEASURED）"
            if [[ "$input_missing" -gt 0 ]]; then
                bad "有输入文件缺失，元数据冻结不完整"
                rm -f "$BASELINE"
            fi
        else
        measure_all "$run_dir"
        if [[ -s "$run_dir/errors.tsv" ]]; then
            write_json "$run_dir" "$BASELINE" PARTIAL
        else
            write_json "$run_dir" "$BASELINE" MEASURED
        fi
        if [[ "$input_missing" -gt 0 || "$fail" -gt 0 ]]; then
            bad "基线不完整（input_missing=$input_missing fail=$fail）；已写出的 perf.json 予以删除，请先 --refresh-inputs"
            rm -f "$BASELINE"
        else
            ok "性能基线写入 $BASELINE（raw: $run_dir；编译失败档见 errors.tsv）"
        fi
        fi
        # pass 级聚合：只调用既有 pass_stats.sh，不在这里实现第三份统计。
        # 对象集合与 6 个 perf 输入一一对应（.i → 同名 .o）。
        if [[ "${PERF_PASS_STATS:-1}" == "1" ]]; then
            pass_objs=()
            while IFS=$'\t' read -r pobj _pstatus _psha _pcmd; do
                [[ -n "${pobj:-}" ]] || continue
                if [[ -n "$INPUT_FILTER" && "$pobj" != *"$INPUT_FILTER"* ]]; then
                    continue
                fi
                pass_objs+=("${pobj%.i}.o")
            done < <(read_manifest)
            PASS_STATS_DIR="$run_dir/pass-stats"
            if [[ ${#pass_objs[@]} -eq 0 ]]; then
                note_skip "pass 级聚合对象为空（PERF_INPUT_FILTER=$INPUT_FILTER）"
            elif bash "$SCRIPT_DIR/../perf/pass_stats.sh" "$BUILD" "$KERNEL_DIR" \
                    "$PASS_STATS_DIR" "${pass_objs[@]}"; then
                ok "pass 级聚合：$PASS_STATS_DIR（对象：${pass_objs[*]}）"
            else
                bad "pass_stats.sh 失败"
            fi
        else
            note_skip "pass 级聚合关闭（PERF_PASS_STATS=0）"
        fi
        ;;
    --check)
        # 把 per-TU RSS 预算接成回归门（默认 4096 MB，可用 PERF_MAX_RSS_MB 改）。
        # `DCC_MAX_RSS_MB_ABORT=1` 让超限直接失败，`measure_once` 再把 W1018 认出来
        # 升级成 FAIL；只 alert 不 abort 的话，编译照常产出，`--check` 依旧会绿。
        export DCC_MAX_RSS_MB="${DCC_MAX_RSS_MB:-$PERF_MAX_RSS_MB}"
        export DCC_MAX_RSS_MB_ABORT="${DCC_MAX_RSS_MB_ABORT:-1}"
        if [[ "$R" -lt 15 && "${PERF_ALLOW_LOW_R:-0}" != "1" && -z "$INPUT_FILTER" ]]; then
            echo "FATAL: --check 要求 R≥15（当前 $R；冒烟可设 PERF_ALLOW_LOW_R=1 或 PERF_INPUT_FILTER）" >&2
            exit 2
        fi
        if [[ ! -f "$BASELINE" ]]; then
            if [[ "$STRICT" == "1" ]]; then
                bad "缺基线 $BASELINE（STRICT=1）"
            else
                note_skip "缺基线 $BASELINE；先跑 --write"
            fi
        elif [[ ! -d "$BUILD" || ! -f "$BUILD/.config" ]]; then
            if [[ "$STRICT" == "1" ]]; then
                bad "BUILD 树不可用：$BUILD（STRICT=1）"
            else
                note_skip "BUILD 树不可用：$BUILD"
            fi
        else
            base_status="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("status",""))' "$BASELINE" 2>/dev/null || true)"
            if [[ "$base_status" != "MEASURED" && "$base_status" != "PARTIAL" ]]; then
                note_skip "基线 status=${base_status:-UNKNOWN}，没有可比较的测量值（先跑 --write，R≥15）"
            else
                run_dir="$RAW_ROOT/check-$RUN_ID"
                measure_all "$run_dir"
                if check_json "$run_dir"; then
                    ok "性能基线未退化（raw: $run_dir）"
                else
                    bad "性能基线退化（raw: $run_dir）"
                fi
            fi
        fi
        ;;
    --help|-h) usage ;;
    *) echo "未知参数：$MODE" >&2; usage ;;
esac

echo "== summary: $pass passed, $skip skipped, $fail failed"
[[ "$fail" == 0 ]]
