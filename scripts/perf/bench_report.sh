#!/bin/bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/perf/bench_report.sh — 把 bench-results/ 的原始数据渲染成 Markdown 报告
#
# 判据说明: 报告里的比较数一律由 **中位数** 得出 (不是均值), 因为宿主降频是长尾
# 而不是正态噪声; 均值会被少数被抢占的样本拉偏, 中位数不会。
# 只有纯 bash/awk: 不依赖 python/jq, 任何能跑 dcc 的机器都能出报告。
#
# 用法: bash scripts/perf/bench_report.sh [结果目录]
#   DCC_REPO=... RESULTS_DIR=... REPORT_OUT=... bash scripts/perf/bench_report.sh
# 产出: 默认写到 docs/reports/dcc-gcc-bench-report.md（**入仓**的渲染件），并打印到 stdout。
#   原始样本留在 bench-results/（已 gitignore，不入仓）。
set -o pipefail

REPO=${DCC_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)}
RESULTS_DIR=${1:-${RESULTS_DIR:-$REPO/bench-results}}
OUT=${REPORT_OUT:-$REPO/docs/reports/dcc-gcc-bench-report.md}

[ -d "$RESULTS_DIR" ] || { echo "error: 结果目录不存在: $RESULTS_DIR (先跑 scripts/perf/bench_vs_gcc.sh)" >&2; exit 1; }
[ -f "$RESULTS_DIR/metadata.txt" ] || { echo "error: 缺少 $RESULTS_DIR/metadata.txt" >&2; exit 1; }

meta() { sed -n "s/^$1=//p" "$RESULTS_DIR/metadata.txt" | head -1; }

ratio() { awk -v a="$1" -v b="$2" 'BEGIN { if (b == 0 || b == "") { print "n/a" } else { printf "%.2f", a / b } }'; }
pct()   { awk -v a="$1" -v b="$2" 'BEGIN { if (b == 0 || b == "") { print "n/a" } else { printf "%.1f", (a - b) / b * 100 } }'; }
num1()  { awk -v v="$1" 'BEGIN { printf "%.1f", v }'; }

# --- 配置与数据 -------------------------------------------------------------
CONFIG_NAMES=()
CONFIG_CC=()
CONFIG_FLAGS=()
while IFS=$'\t' read -r name cc flags; do
    [ -n "$name" ] || continue
    CONFIG_NAMES+=("$name")
    CONFIG_CC+=("$cc")
    CONFIG_FLAGS+=("$flags")
done < "$RESULTS_DIR/configs.tsv"

declare -A RT_MED RT_MIN RT_MAX RT_USER
if [ -f "$RESULTS_DIR/runtime_summary.tsv" ]; then
    while IFS=$'\t' read -r name med min max umed; do
        RT_MED[$name]=$med
        RT_MIN[$name]=$min
        RT_MAX[$name]=$max
        RT_USER[$name]=$umed
    done < "$RESULTS_DIR/runtime_summary.tsv"
fi

declare -A CC_MED CC_MIN CC_MAX CC_USER
if [ -f "$RESULTS_DIR/compile_summary.tsv" ]; then
    while IFS=$'\t' read -r name med min max umed; do
        CC_MED[$name]=$med
        CC_MIN[$name]=$min
        CC_MAX[$name]=$max
        CC_USER[$name]=$umed
    done < "$RESULTS_DIR/compile_summary.tsv"
fi

# size 输出第二行: text data bss dec hex filename
declare -A SZ_TEXT SZ_DATA SZ_BSS SZ_TOTAL
for f in "$RESULTS_DIR"/size/*.txt; do
    case "$f" in *symbols*) continue ;; esac
    [ -f "$f" ] || continue
    name=$(basename "$f" .txt)
    read -r t d b tot _ < <(sed -n '2p' "$f")
    SZ_TEXT[$name]=${t:-0}
    SZ_DATA[$name]=${d:-0}
    SZ_BSS[$name]=${b:-0}
    SZ_TOTAL[$name]=${tot:-0}
done

declare -A ASM_LINES ASM_INSNS
for f in "$RESULTS_DIR"/assembly/*_stats.txt; do
    [ -f "$f" ] || continue
    name=$(basename "$f" _stats.txt)
    ASM_LINES[$name]=$(sed -n 's/^total_lines=//p' "$f")
    ASM_INSNS[$name]=$(sed -n 's/^instruction_count=//p' "$f")
done

PERF_AVAILABLE=$(meta perf_available)

# 环境行：容器里 nproc --all 是宿主核数，可用核由 cgroup cpuset 决定，
# 两个数并列写，避免把「8 核容器」读成「128 核机器」。
env_cpu_line() {
    local model vis host cpuset
    model=$(meta cpu)
    vis=$(meta cpus_visible)
    host=$(meta nproc)
    cpuset=$(meta cgroup_cpuset)
    local line="\`$model\`"
    if [ -n "$vis" ] && [ -n "$host" ] && [ "$vis" != "$host" ]; then
        line="$line — 可用逻辑核 **$vis**（cgroup cpuset \`$cpuset\`；宿主报 $host 核）"
    elif [ -n "$vis" ]; then
        line="$line — 可用逻辑核 $vis"
    fi
    printf '%s' "$line"
}

env_perf_line() {
    local avail paranoid cycles
    avail=$(meta perf_available)
    paranoid=$(meta perf_event_paranoid)
    cycles=$(meta perf_cycles_probe)
    if [ "$avail" = "1" ]; then
        printf '可用（paranoid=%s）' "$paranoid"
    else
        printf '不可用 — `perf` 存在、paranoid=%s，但 PMU 读数为 `%s` cycles（虚拟化屏蔽），按不可用处理' \
            "$paranoid" "${cycles:-0}"
    fi
}

pin_line() {
    local pin scope
    pin=$(meta pin_cpu)
    scope=$(meta pin_scope)
    if [ -z "$pin" ] || [ "$pin" = "none" ]; then
        printf '无（未设 `PIN_CPU`；宿主存在降频时结论会带漂移）'
        return
    fi
    if [ "$scope" = "runtime-only" ]; then
        printf '`taskset -c %s`，**仅运行时**；编译期还原全部可用核（dcc 多线程，绑单核会把“被剥夺并行度”记成“编译慢”）' "$pin"
    else
        printf '`taskset -c %s`（全程）' "$pin"
    fi
}

mkdir -p "$(dirname "$OUT")"

# --- 渲染 -------------------------------------------------------------------
{
    echo "# gcc vs dcc 基准报告"
    echo ""

    # 1. 环境
    echo "## 1. 测试环境"
    echo ""
    echo "| 项 | 值 |"
    echo "| :--- | :--- |"
    echo "| **时间** | $(meta date) |"
    echo "| **主机** | \`$(meta hostname)\`（容器；内核 $(meta kernel)） |"
    echo "| **CPU** | $(env_cpu_line) |"
    echo "| **内存** | $(awk -v kb="$(meta mem_total_kb)" 'BEGIN { if (kb > 0) printf "%.1f GiB", kb/1048576; else print "n/a" }') |"
    echo "| **gcc** | $(meta gcc_version) |"
    echo "| **dcc** | $(meta dcc_version)，git \`$(meta dcc_git)\`$( [ "$(meta dcc_git_dirty)" = "yes" ] && echo "（工作区有未提交改动）") |"
    echo "| **dcc 路径** | \`$(meta dcc_path)\` |"
    echo "| **dcc sha256** | \`$(meta dcc_sha256)\` |"
    echo "| **绑核** | $(pin_line) |"
    echo "| **perf / PMU** | $(env_perf_line) |"
    echo ""
    echo "**负载**: 图灵机模拟器，卡片 \`$(meta bench_card)\`，纸带 \`$(meta bench_tape)\`，"
    echo "最大步数 $(meta bench_max)。"
    echo ""
    echo "**口径**:"
    echo "- 运行时每个样本 = 同一产物连续执行 $(meta repeat) 次（摊薄进程启动），"
    echo "共 $(meta rounds) 轮；每轮轮转配置顺序，因此宿主降频/邻居噪声对每个配置等量分摊。"
    echo "- 编译期每个样本 = 同一 TU 连续 \`-c\` $(meta compile_repeat) 次，共 $(meta compile_rounds) 轮。"
    echo "- 表中一律为**中位数**；相对倍率以该表最快配置为 1.00x。"
    echo "- 运行时表的「折算单次」= 中位数 ÷ $(meta repeat)，与「每样本 $(meta repeat) 次」的口径解耦："
    echo "样本数变了不影响这一列，历史报告之间可直接比较。"
    echo "- 硬件计数器仅在 PMU 可见时采集，否则不臆造 IPC。"
    echo ""
    echo "| 配置 | 编译器 | 选项 |"
    echo "| :--- | :--- | :--- |"
    for ((i = 0; i < ${#CONFIG_NAMES[@]}; i++)); do
        echo "| ${CONFIG_NAMES[$i]} | \`${CONFIG_CC[$i]}\` | \`${CONFIG_FLAGS[$i]}\` |"
    done
    echo ""

    # 2. 正确性
    echo "## 2. 正确性"
    echo ""
    if [ -f "$RESULTS_DIR/correctness/summary.txt" ]; then
        # 先收 hash 与状态, 再渲染: 每个格子按「与 gcc-O0 是否同 hash」逐项判定,
        # 而不是笼统打勾 —— 单个配置独有的不一致必须能看出来。
        declare -A CASE_HASH CASE_STATUS
        case_name=""
        while IFS= read -r line; do
            case "$line" in
                "Test Case:"*) case_name=${line#Test Case: }; case_name=${case_name# } ;;
                *"Status:"*)
                    if [[ $line == *PASS* ]]; then CASE_STATUS[$case_name]=PASS; else CASE_STATUS[$case_name]=FAIL; fi
                    ;;
                *": "*)
                    cfg=${line%%:*}; cfg=${cfg# }; cfg=${cfg// /}
                    h=${line##*:}; h=${h// /}
                    [ -n "$case_name" ] && CASE_HASH["$case_name|$cfg"]=$h
                    ;;
            esac
        done < "$RESULTS_DIR/correctness/summary.txt"

        printf '| 用例 |'
        for name in "${CONFIG_NAMES[@]}"; do printf ' %s |' "$name"; done
        printf ' 结果 |\n| :--- |'
        for _ in "${CONFIG_NAMES[@]}"; do printf ' :---: |'; done
        printf ' :---: |\n'

        for case_name in $(printf '%s\n' "${!CASE_STATUS[@]}" | sort); do
            ref=${CASE_HASH["$case_name|gcc-O0"]}
            printf '| %s |' "$case_name"
            for name in "${CONFIG_NAMES[@]}"; do
                if [ -n "$ref" ] && [ "${CASE_HASH["$case_name|$name"]}" = "$ref" ]; then
                    printf ' ✓ |'
                else
                    printf ' ✗ |'
                fi
            done
            if [ "${CASE_STATUS[$case_name]}" = PASS ]; then
                printf ' ✅ **PASS** |\n'
            else
                printf ' ❌ **FAIL** |\n'
            fi
        done

        if grep -q 'Status: FAIL' "$RESULTS_DIR/correctness/summary.txt"; then
            echo ""
            echo "❌ **存在输出不一致的用例**，本次运行不可作为性能结论的依据。"
        else
            echo ""
            echo "✅ **全部用例通过**：所有配置的 stdout 逐字节一致（MD5 相同）。"
        fi
    else
        echo "*无正确性数据*"
    fi
    echo ""

    # 3. 运行时性能
    echo "## 3. 运行时性能"
    echo ""
    if [ ${#RT_MED[@]} -gt 0 ]; then
        base=""
        for name in "${CONFIG_NAMES[@]}"; do
            [ -n "${RT_MED[$name]:-}" ] || continue
            if [ -z "$base" ] || awk -v a="${RT_MED[$name]}" -v b="$base" 'BEGIN{exit !(a<b)}'; then
                base=${RT_MED[$name]}
            fi
        done
        echo "| 配置 | 中位数 (ms/样本) | 折算单次 (ms) | 最小 (ms) | 最大 (ms) | 用户态 (ms) | 相对 |"
        echo "| :--- | ---: | ---: | ---: | ---: | ---: | ---: |"
        for name in "${CONFIG_NAMES[@]}"; do
            [ -n "${RT_MED[$name]:-}" ] || continue
            r=$(ratio "${RT_MED[$name]}" "$base")
            if awk -v v="$r" 'BEGIN{exit !(v<=1.01)}'; then
                rel="**${r}x**"
            else
                rel="${r}x"
            fi
            per=$(awk -v v="${RT_MED[$name]}" -v n="$(meta repeat)" 'BEGIN{printf "%.1f", v/n}')
            printf '| %s | %s | %s | %s | %s | %s | %s |\n' \
                "$name" "${RT_MED[$name]}" "$per" "${RT_MIN[$name]}" "${RT_MAX[$name]}" "${RT_USER[$name]}" "$rel"
        done
        echo ""
    else
        echo "*无运行时数据*"
        echo ""
    fi

    # 4. 编译期
    echo "## 4. 编译期性能"
    echo ""
    if [ ${#CC_MED[@]} -gt 0 ]; then
        base=""
        for name in "${CONFIG_NAMES[@]}"; do
            [ -n "${CC_MED[$name]:-}" ] || continue
            if [ -z "$base" ] || awk -v a="${CC_MED[$name]}" -v b="$base" 'BEGIN{exit !(a<b)}'; then
                base=${CC_MED[$name]}
            fi
        done
        echo "单 TU \`-c\`，每样本为 $(meta compile_repeat) 次连续编译，已含进程启动开销。"
        echo ""
        echo "| 配置 | 中位数 (ms/样本) | 折算单次 (ms) | 最小 (ms) | 最大 (ms) | 相对 |"
        echo "| :--- | ---: | ---: | ---: | ---: | ---: |"
        for name in "${CONFIG_NAMES[@]}"; do
            [ -n "${CC_MED[$name]:-}" ] || continue
            r=$(ratio "${CC_MED[$name]}" "$base")
            per=$(awk -v v="${CC_MED[$name]}" -v n="$(meta compile_repeat)" 'BEGIN{printf "%.1f", v/n}')
            if awk -v v="$r" 'BEGIN{exit !(v<=1.01)}'; then rel="**${r}x**"; else rel="${r}x"; fi
            printf '| %s | %s | %s | %s | %s | %s |\n' \
                "$name" "${CC_MED[$name]}" "$per" "${CC_MIN[$name]}" "${CC_MAX[$name]}" "$rel"
        done
        echo ""
    else
        echo "*无编译期数据*"
        echo ""
    fi

    # 5. 体积
    echo "## 5. 二进制体积"
    echo ""
    if [ ${#SZ_TEXT[@]} -gt 0 ]; then
        echo "| 配置 | .text | .data | .bss | 合计 |"
        echo "| :--- | ---: | ---: | ---: | ---: |"
        for name in "${CONFIG_NAMES[@]}"; do
            [ -n "${SZ_TEXT[$name]:-}" ] || continue
            printf '| %s | %s | %s | %s | %s |\n' \
                "$name" "${SZ_TEXT[$name]}" "${SZ_DATA[$name]}" "${SZ_BSS[$name]}" "${SZ_TOTAL[$name]}"
        done
        echo ""
    else
        echo "*无体积数据*"
        echo ""
    fi

    # 6. 汇编规模
    echo "## 6. 汇编规模（静态）"
    echo ""
    if [ ${#ASM_INSNS[@]} -gt 0 ]; then
        base="${ASM_INSNS[gcc-O2]:-0}"
        echo "| 配置 | 总行数 | 指令数（助记符白名单） | 相对 gcc-O2 |"
        echo "| :--- | ---: | ---: | ---: |"
        for name in "${CONFIG_NAMES[@]}"; do
            [ -n "${ASM_INSNS[$name]:-}" ] || continue
            echo "| $name | ${ASM_LINES[$name]} | ${ASM_INSNS[$name]} | $(ratio "${ASM_INSNS[$name]}" "$base")x |"
        done
        echo ""
        echo "注：静态计数不等于动态执行指令数；没有 PMU 时它只说明代码形态，不能换算 IPC。"
        echo ""
    else
        echo "*无汇编统计数据*"
        echo ""
    fi

    # 7. SQLite（独立负载：编译期 + 运行时）。小节号自增，避免没跑 SQLite 时出现 6 → 8 的跳号。
    SEC=7
    if [ -f "$RESULTS_DIR/sqlite/compile_summary.tsv" ]; then
        echo "## $SEC. SQLite amalgamation（编译期 + 运行时）"
        echo ""
        sq_meta="$RESULTS_DIR/sqlite/metadata.txt"
        sqver=$(sed -n 's/^sqlite_version=//p' "$sq_meta" 2>/dev/null | head -1)
        sqflags=$(sed -n 's/^common_flags=//p' "$sq_meta" 2>/dev/null | head -1)
        sqcr=$(sed -n 's/^compile_rounds=//p' "$sq_meta" 2>/dev/null | head -1)
        sqrr=$(sed -n 's/^run_rounds=//p' "$sq_meta" 2>/dev/null | head -1)
        sqrep=$(sed -n 's/^run_repeat=//p' "$sq_meta" 2>/dev/null | head -1)

        declare -A SQ_C_MED SQ_C_RSS SQ_R_MED SQ_R_MIN SQ_R_MAX
        while IFS=$'\t' read -r name med _min _max rss; do
            SQ_C_MED[$name]=$med
            SQ_C_RSS[$name]=$rss
        done < "$RESULTS_DIR/sqlite/compile_summary.tsv"
        while IFS=$'\t' read -r name med min max _umed; do
            SQ_R_MED[$name]=$med
            SQ_R_MIN[$name]=$min
            SQ_R_MAX[$name]=$max
        done < "$RESULTS_DIR/sqlite/run_summary.tsv"

        echo "SQLite $sqver amalgamation（\`sqlite3.c\` $(sed -n 's/^sqlite3_lines=//p' "$sq_meta" 2>/dev/null | head -1) 行 +"
        echo "\`shell.c\` $(sed -n 's/^shell_lines=//p' "$sq_meta" 2>/dev/null | head -1) 行，同一份源码），"
        echo "编译样本 $sqcr 轮、运行样本 $sqrr 轮（每轮每配置各一次，轮转顺序）。"
        if [ -n "$sqflags" ]; then
            echo "编译期共同开关：\`$sqflags\`。"
        else
            echo "编译期两个编译器都不带额外开关；运行时 speedtest1 两侧同用"
            echo "\`-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1\`。"
        fi
        echo ""
        echo "| 配置 | 编译中位数 (ms) | 编译峰值 RSS (MB) | 单次执行 (ms) | 最小 (ms) | 最大 (ms) |"
        echo "| :--- | ---: | ---: | ---: | ---: | ---: |"
        for name in "${CONFIG_NAMES[@]}"; do
            [ -n "${SQ_C_MED[$name]:-}" ] || continue
            rssmb=$(awk -v v="${SQ_C_RSS[$name]:-0}" 'BEGIN { printf "%.0f", v/1024 }')
            printf '| %s | %s | %s | %s | %s | %s |\n' "$name" \
                "${SQ_C_MED[$name]}" "$rssmb" "${SQ_R_MED[$name]:--}" \
                "${SQ_R_MIN[$name]:--}" "${SQ_R_MAX[$name]:--}"
        done
        echo ""

        if [ -f "$RESULTS_DIR/sqlite/correctness.txt" ]; then
            sqts=$(sed -n 's/^st1_testset=//p' "$sq_meta" 2>/dev/null | head -1)
            if grep -q "^status: PASS" "$RESULTS_DIR/sqlite/correctness.txt"; then
                echo "✅ SQLite 负载输出一致：八个配置（两编译器 × O0/O1/O2/O3）跑上游 speedtest1（testset \`${sqts:-main,cte,orm,fp}\`，\`--verify\`），Verification Hash 全部同号。"
            else
                echo "❌ SQLite 负载输出不一致（Verification Hash 不同号），运行时间不可用于结论。"
            fi
            echo ""
        fi

        # 四档逐档给倍率（用户要求：不再只报 O2）。
        for L in 0 1 2 3; do
            scg=${SQ_C_MED[gcc-O$L]:-}; scd=${SQ_C_MED[dcc-O$L]:-}
            srg=${SQ_R_MED[gcc-O$L]:-}; srd=${SQ_R_MED[dcc-O$L]:-}
            if [ -n "$scg" ] && [ -n "$scd" ]; then
                echo "- 编译期 \`-O$L\`：dcc / gcc = $(ratio "$scd" "$scg")x（>1 为更慢）"
            fi
            if [ -n "$srg" ] && [ -n "$srd" ]; then
                echo "- 运行时 \`-O$L\`：dcc / gcc = $(ratio "$srd" "$srg")x"
            fi
        done
        echo ""
        echo "> 两个编译器都不带额外开关。历史上这里要加 \`-Wno-incompatible-pointer-types\`：dcc 曾把"
        echo "> 「经函数指针成员调用、且返回函数指针」的表达式类型取成被调者自身类型，\`sqlite3.c:27932\` 的"
        echo "> \`return pVfs->xDlSym(...)\` 因此被判 E1207；根因是字段声明符把外层 \`(params)\` 后缀接到了"
        echo "> 错误层级（两级签名对调），已在 \`parse_field_declarator\` 修掉，产物输出仍与 gcc 逐字节一致。"
        echo ""
        SEC=$((SEC + 1))
    fi

    # 8. 硬件计数器
    echo "## $SEC. 硬件性能计数器"
    echo ""
    if [ "$PERF_AVAILABLE" = "1" ]; then
        echo "| 指标 |"
        printf '| :--- |'
        for _ in "${CONFIG_NAMES[@]}"; do printf ' ---: |'; done
        echo ""
        metrics=(cycles instructions cache-references cache-misses branches branch-misses task-clock)
        labels=(周期数 指令数 缓存引用 缓存未命中 分支数 分支预测失败 task-clock)
        for ((m = 0; m < ${#metrics[@]}; m++)); do
            printf '| %s |' "${labels[$m]}"
            for name in "${CONFIG_NAMES[@]}"; do
                f="$RESULTS_DIR/perf/$name.txt"
                v="-"
                if [ -f "$f" ]; then
                    v=$(awk -v k="${metrics[$m]}" '
                        $0 ~ "^[[:space:]]*[0-9,]+[[:space:]]+"k"(:[uk])?([[:space:]]|$)" {
                            gsub(/,/, "", $1); print $1; exit
                        }' "$f")
                    [ -n "$v" ] || v="-"
                fi
                printf ' %s |' "$v"
            done
            echo ""
        done
        echo ""
    else
        echo "> 本机 PMU 不可读（\`perf_event_paranoid=$(meta perf_event_paranoid)\`，"
        echo "> 或计数器读数为 0 / 虚拟化屏蔽），因此**不提供** cycles/instructions/IPC。"
        echo "> 报告只用墙钟与用户态 CPU 时间；汇编规模见第 6 节。"
        echo ""
    fi

    echo "## $((SEC + 1)). 结论"
    echo ""
    g0=${RT_MED[gcc-O0]:-}
    g2=${RT_MED[gcc-O2]:-}
    d0=${RT_MED[dcc-O0]:-}
    d2=${RT_MED[dcc-O2]:-}
    cg2=${CC_MED[gcc-O2]:-}
    cd2=${CC_MED[dcc-O2]:-}
    t_g2=${SZ_TEXT[gcc-O2]:-}
    t_d2=${SZ_TEXT[dcc-O2]:-}

    # 四档逐档的 dcc/gcc 运行时倍率（用户要求 O0-O3 全覆盖）。
    # 这里用「折算单次」= 每样本中位数 ÷ repeat，与第 3 节的最后一列同源，
    # 因此和历史报告（样本数不同）仍然可直接比较。
    rt_per() { awk -v v="$1" -v n="$(meta repeat)" 'BEGIN{printf "%.1f", v/n}'; }
    echo "- **四档运行时倍率**（折算单次）："
    for L in 0 1 2 3; do
        gg=${RT_MED[gcc-O$L]:-}; dd=${RT_MED[dcc-O$L]:-}
        if [ -n "$gg" ] && [ -n "$dd" ]; then
            echo "  - \`-O$L\`：dcc $(rt_per "$dd")ms / gcc $(rt_per "$gg")ms = $(ratio "$dd" "$gg")x"
        fi
    done
    [ -n "$g2" ] && [ -n "$d2" ] && \
        echo "- **运行时**：dcc \`-O2\` 是 gcc \`-O2\` 的 $(ratio "$d2" "$g2")x（折算单次 $(rt_per "$d2")ms vs $(rt_per "$g2")ms）；同一输入同一机器，差异只能来自代码生成。"
    [ -n "$g0" ] && [ -n "$d0" ] && \
        echo "- **同档对比**：dcc \`-O0\` / gcc \`-O0\` = $(ratio "$d0" "$g0")x。"
    [ -n "$d0" ] && [ -n "$d2" ] && {
        delta=$(pct "$d2" "$d0")
        if awk -v v="$delta" 'BEGIN{exit !(v>=0)}'; then
            echo "- **dcc 自身**：\`-O2\` 比 \`-O0\` 慢 ${delta}%。"
        else
            echo "- **dcc 自身**：\`-O2\` 比 \`-O0\` 快 $(awk -v v="$delta" 'BEGIN{printf "%.1f", -v}')%。"
        fi
    }
    [ -n "$g2" ] && [ -n "$d2" ] && [ -n "$g0" ] && \
        echo "- **位置**：dcc \`-O2\` 是 gcc \`-O0\` 的 $(ratio "$d2" "$g0")x。"
    [ -n "$cg2" ] && [ -n "$cd2" ] && \
        echo "- **编译期**：dcc \`-O2\` 比 gcc \`-O2\` 快 $(ratio "$cg2" "$cd2")x（单 TU，含进程启动）。"
    [ -n "$t_g2" ] && [ -n "$t_d2" ] && \
        echo "- **体积**：dcc \`-O2\` 的 \`.text\` 是 gcc \`-O2\` 的 $(ratio "$t_d2" "$t_g2")x（$(pct "$t_d2" "$t_g2")%）。"
    if [ -f "$RESULTS_DIR/correctness/summary.txt" ] && ! grep -q 'Status: FAIL' "$RESULTS_DIR/correctness/summary.txt"; then
        echo "- **正确性**：全部用例输出一致，性能数字可用。"
    fi

    # SQLite 负载的结论（若跑过）
    if [ -f "$RESULTS_DIR/sqlite/run_summary.tsv" ]; then
        declare -A SQC SQR
        while IFS=$'\t' read -r name med _a _b _c; do SQC[$name]=$med; done < "$RESULTS_DIR/sqlite/compile_summary.tsv"
        while IFS=$'\t' read -r name med _a _b _c; do SQR[$name]=$med; done < "$RESULTS_DIR/sqlite/run_summary.tsv"
        for L in 0 1 2 3; do
            if [ -n "${SQC[gcc-O$L]:-}" ] && [ -n "${SQC[dcc-O$L]:-}" ]; then
                echo "- **SQLite 编译期 \`-O$L\`**：dcc ${SQC[dcc-O$L]}ms，gcc ${SQC[gcc-O$L]}ms（$(ratio "${SQC[dcc-O$L]}" "${SQC[gcc-O$L]}")x）。"
            fi
            if [ -n "${SQR[gcc-O$L]:-}" ] && [ -n "${SQR[dcc-O$L]:-}" ]; then
                echo "- **SQLite 运行时 \`-O$L\`**：dcc ${SQR[dcc-O$L]}ms，gcc ${SQR[gcc-O$L]}ms（$(ratio "${SQR[dcc-O$L]}" "${SQR[gcc-O$L]}")x）。"
            fi
        done
        if [ -f "$RESULTS_DIR/sqlite/correctness.txt" ] && ! grep -q '^status: PASS' "$RESULTS_DIR/sqlite/correctness.txt"; then
            echo "- ⚠️ **SQLite 输出不一致**：dcc 产物行为与 gcc 不同，上面的运行时间不可用。"
        fi
    fi
    echo ""
    echo "---"
    echo ""
    echo "*生成于 $(date -u +%Y-%m-%dT%H:%M:%SZ)*；"
    echo "本文件由 \`scripts/perf/bench_report.sh\` 从 \`bench-results/\`（原始样本，已 gitignore，不入仓）渲染，"
    echo "复现：\`make bench PIN_CPU=N && make bench-report\`。*"

    # 附录: hyperfine (若安装)
    if [ -f "$RESULTS_DIR/hyperfine/benchmark.md" ]; then
        echo ""
        echo "## 附录 A. hyperfine 串行统计（仅供参考）"
        echo ""
        echo "串行测量会把宿主漂移算到先跑的配置上，故只作交叉验证，不用于结论。"
        echo ""
        cat "$RESULTS_DIR/hyperfine/benchmark.md"
    fi
    if [ -f "$RESULTS_DIR/compile/benchmark.md" ]; then
        echo ""
        echo "## 附录 B. 编译期 hyperfine 统计"
        echo ""
        cat "$RESULTS_DIR/compile/benchmark.md"
    fi
} > "$OUT"

cat "$OUT"
echo ""
echo "== 报告已写入: $OUT =="
