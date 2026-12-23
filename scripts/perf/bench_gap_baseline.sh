#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/perf/bench_gap_baseline.sh —— gcc / dcc-old / dcc-current 三方基线。
#
# 为什么要单独一支脚本：历史读数散在 /tmp/sqlbench 的多份 raw-*.txt 里，负载
# （--testset）与计时口径（TIMEFORMAT 的几列）每轮都靠人记。这里把三件事钉死：
#
#   1. 编译口径：sqlite3.c + test/speedtest1.c 都走 -O2、同一组 -D、同一链接命令，
#      `size -A` 的 .text 与两份 .o 的 sha256 一并留档；
#   2. 计时口径：只认 bash 的 `time` 三列（real/user/sys），**交错轮转**，
#      每个样本单独一行落盘，汇总只做可复算的统计（中位数 + 配对符号检验）；
#   3. 正确性口径：每个配置的 speedtest1 输出里必须出现同一条
#      `Verification Hash:`，不一致即失败（不允许用性能换正确性）。
#
# 刻意不采集硬件计数器：本机 perf 的 PMU 读数为 0（guest 无 vPMU），
# 拿 `perf stat` 只会得到全 0 的假数据。指令数/分支走 callgrind，
# 见 docs/reports/dcc-codegen-quality-gap.md §3。
#
# 用法：
#   bench_gap_baseline.sh build  <dir> <label>=<cc> [<label>=<cc> ...]
#   bench_gap_baseline.sh run    <dir> <rounds> <testset>      # 例：main,cte,orm,fp
#   bench_gap_baseline.sh report <dir> <ref-label>
#
# 例：
#   d=bench-results/gap-$(git rev-parse --short HEAD)
#   scripts/perf/bench_gap_baseline.sh build  "$d" gcc=gcc old=/tmp/dcc-c9fb/target/release/dcc \
#                                             cur=target/release/dcc
#   scripts/perf/bench_gap_baseline.sh run    "$d" 25 main,cte,orm,fp
#   scripts/perf/bench_gap_baseline.sh report "$d" gcc
set -o pipefail

SQLITE_SRC=${SQLITE_SRC:-/root/sqlite-src-3540100}
DEFS=(-DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS)
HOSTCC=${HOSTCC:-gcc}
# 固定 CPU：混合核/共享宿主上不 pin 会看到 2 倍级的离群样本。
PIN=${PIN:-}

die() { echo "error: $*" >&2; exit 1; }

[ -d "$SQLITE_SRC" ] || die "SQLITE_SRC 不存在: $SQLITE_SRC"

# ---------------------------------------------------------------- build
cmd_build() {
    local dir=$1; shift
    [ $# -ge 1 ] || die "build 需要至少一个 <label>=<cc>"
    mkdir -p "$dir/bin" "$dir/obj" || die "无法创建 $dir"
    : > "$dir/manifest.tsv"

    local spec label cc od text
    for spec in "$@"; do
        label=${spec%%=*}; cc=${spec#*=}
        [ -n "$label" ] && [ -n "$cc" ] && [ "$label" != "$spec" ] || die "坏参数: $spec"
        command -v "$cc" >/dev/null || die "编译器不可执行: $cc"
        od=$dir/obj/$label; mkdir -p "$od"
        echo "== build $label <- $cc"
        "$cc" -O2 "${DEFS[@]}" -I"$SQLITE_SRC" -c "$SQLITE_SRC/sqlite3.c" \
            -o "$od/sqlite3.o" || die "$label: sqlite3.c 编译失败"
        "$cc" -O2 "${DEFS[@]}" -I"$SQLITE_SRC" -c "$SQLITE_SRC/test/speedtest1.c" \
            -o "$od/speedtest1.o" || die "$label: speedtest1.c 编译失败"
        "$HOSTCC" -no-pie -o "$dir/bin/$label" "$od/sqlite3.o" "$od/speedtest1.o" \
            -lm -lpthread -ldl || die "$label: 链接失败"
        # .text 是代码体积的口径；整个 .o 的字节数受调试段/重定位表影响，不作判据。
        text=$(size -A "$od/sqlite3.o" | awk '$1==".text"{print $2}')
        printf '%s\t%s\t%s\t%s\t%s\t%s\n' \
            "$label" "$cc" "${text:-?}" \
            "$(sha256sum "$od/sqlite3.o" | cut -d' ' -f1)" \
            "$(stat -c %s "$od/sqlite3.o")" \
            "$(sha256sum "$dir/bin/$label" | cut -d' ' -f1)" >> "$dir/manifest.tsv"
    done
    echo "manifest -> $dir/manifest.tsv"
    awk -F'\t' 'BEGIN{printf "%-6s %-42s %10s %12s %10s\n","label","cc","text_B","obj_B","obj_sha256"}
                 {printf "%-6s %-42s %10s %12s %.12s\n",$1,$2,$3,$5,$4}' "$dir/manifest.tsv"
}

# ---------------------------------------------------------------- run
cmd_run() {
    local dir=$1 rounds=$2 testset=$3
    [ -d "$dir/bin" ] || die "先跑 build"
    [ -n "$rounds" ] && [ "$rounds" -ge 1 ] 2>/dev/null || die "rounds 必须是正整数"
    [ -n "$testset" ] || die "testset 不能为空"

    local -a names=() bins=()
    local f
    for f in "$dir"/bin/*; do
        names+=("$(basename "$f")"); bins+=("$f")
    done
    local n=${#names[@]}
    [ "$n" -ge 2 ] || die "至少两个配置"

    # 并发守卫：同机另有一轮 speedtest 在跑时，绝对值会整体抬高一倍（比值仍可用但
    # 噪声变大）。默认拒绝，ALLOW_BUSY=1 才继续。
    local busy
    busy=$(pgrep -f 'speedtest1|sqlbench/bin|/bin/(gcc|old|cur) ' | grep -v -e "^$$\$" || true)
    if [ -n "$busy" ] && [ "${ALLOW_BUSY:-0}" != 1 ]; then
        die "检测到并发的基准进程（ALLOW_BUSY=1 可强制）:\n$busy"
    fi

    local out=$dir/run-${testset//,/_}
    mkdir -p "$out"
    local ARGS=(--verify --testset "$testset" --memdb :memory:)
    local -a PINARG=(); [ -n "$PIN" ] && PINARG=(taskset -c "$PIN")

    echo "== warmup ($n 个配置，各一次)"
    local i
    for i in $(seq 0 $((n-1))); do
        timeout 600 "${PINARG[@]}" "${bins[$i]}" "${ARGS[@]}" >/dev/null 2>&1 \
            || die "warmup 失败: ${names[$i]}"
    done

    # 校准：每轮的第一个配置轮转，抵消温度/频率漂移；单样本一行，便于事后复算。
    : > "$out/samples.tsv"
    local r j idx name bin t0 t1 rc out3 wall user sys ms
    for ((r=0; r<rounds; r++)); do
        for ((j=0; j<n; j++)); do
            idx=$(( (r + j) % n ))
            name=${names[$idx]}; bin=${bins[$idx]}
            out3=$(TIMEFORMAT='%R %U %S'; { time timeout 600 "${PINARG[@]}" "$bin" "${ARGS[@]}" \
                    > "$out/stdout-$name.txt" 2> "$out/stderr-$name.txt"; } 2>&1)
            rc=$?
            [ "$rc" -eq 0 ] || die "运行失败: $name (round $r, rc=$rc)"
            read -r wall user sys <<< "$out3"
            ms=$(awk -v v="$wall" 'BEGIN{printf "%.0f", v*1000}')
            printf '%s\t%s\t%s\t%.0f\t%.0f\n' "$r" "$name" "$ms" \
                "$(awk -v v="$user" 'BEGIN{print v*1000}')" \
                "$(awk -v v="$sys"  'BEGIN{print v*1000}')" >> "$out/samples.tsv"
            printf '  r%-3s %-6s %6s ms\n' "$r" "$name" "$ms"
        done
    done

    # 正确性：所有配置的验证哈希必须一致（缺哈希也算失败）。
    local h
    h=$(grep -h '^Verification Hash:' "$out"/stdout-*.txt | awk '{print $3" "$4}' | sort -u)
    [ "$(printf '%s\n' "$h" | grep -c .)" -eq 1 ] \
        || die "Verification Hash 不一致或缺失：$h"
    printf '%s\n' "$h" > "$out/verify-hash.txt"
    echo "verify hash: $h"
    echo "samples -> $out/samples.tsv"
}

# ---------------------------------------------------------------- report
cmd_report() {
    local dir=$1 ref=$2
    [ -n "$ref" ] || die "report 需要参考配置名（如 gcc）"
    local f
    for f in "$dir"/run-*; do
        [ -f "$f/samples.tsv" ] || continue

        echo "== $f"
        awk -F'\t' '
            FILENAME ~ /manifest\.tsv$/ { text[$1]=$3; next }
            { vals[$2, ++cnt[$2]] = $3; cfg[$2] = 1 }
            END {
                for (c in cfg) {
                    n = cnt[c]
                    for (i=1;i<=n;i++) v[i] = vals[c, i]
                    for (i=2;i<=n;i++){ t=v[i]; j=i-1; while(j>=0 && v[j]>t){v[j+1]=v[j];j--} v[j+1]=t }
                    med = (n%2) ? v[(n+1)/2] : (v[n/2]+v[n/2+1])/2
                    printf "%s\t%s\t%d\t%.0f\t%.0f\t%.0f\n", c, text[c], n, med, v[1], v[n]
                }
            }' "$dir/manifest.tsv" "$f/samples.tsv" | sort | \
            awk 'BEGIN{printf "%-6s %10s %4s %10s %10s %10s\n","config","text_B","n","wall_med","wall_min","wall_max"}
                 {printf "%-6s %10s %4s %10s %10s %10s\n",$1,$2,$3,$4,$5,$6}'

        # 配对：同一轮内 ref 与各配置的墙钟比；符号检验给「同向轮数」的显著性。
        echo "-- paired wall ratio (cfg/ref, >1 = 慢于 $ref)"
        local cfg
        for cfg in $(cut -f2 "$f/samples.tsv" | sort -u); do
            [ "$cfg" = "$ref" ] && continue
            paste <(awk -F'\t' -v c="$ref" '$2==c{print $1"\t"$3}' "$f/samples.tsv" | sort -k1,1n) \
                  <(awk -F'\t' -v c="$cfg"  '$2==c{print $1"\t"$3}' "$f/samples.tsv" | sort -k1,1n) | \
            awk -F'\t' -v c="$cfg" -v r="$ref" '
                $2>0 && $4>0 {
                    a[++n] = $4/$2
                    if ($4 > $2) slower++; else if ($4 < $2) faster++
                }
                END {
                    if (n == 0) { printf "  %-6s no paired samples\n", c; exit }
                    for (i=2;i<=n;i++){ t=a[i]; j=i-1; while(j>=0 && a[j]>t){a[j+1]=a[j];j--} a[j+1]=t }
                    med = (n%2) ? a[(n+1)/2] : (a[n/2]+a[n/2+1])/2
                    # 双侧精确符号检验：2 * P(X <= min(slower,faster))，截到 1
                    m = (slower < faster) ? slower : faster
                    p = 0; c0 = 1
                    for (k=0;k<=m;k++) {
                        if (k > 0) c0 = c0 * (n-k+1) / k
                        p += c0
                    }
                    p = 2 * p / (2^n); if (p > 1) p = 1
                    printf "  %-6s median %.4f  min %.4f  max %.4f  slower %d/%d  tie %d  sign-p %.4f\n",
                           c, med, a[1], a[n], slower, n, n-slower-faster, p
                }'
        done
    done
}

case ${1:-} in
    build)  shift; cmd_build  "$@" ;;
    run)    shift; cmd_run    "$@" ;;
    report) shift; cmd_report "$@" ;;
    *) sed -n '2,40p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
