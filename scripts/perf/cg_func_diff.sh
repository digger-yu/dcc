#!/usr/bin/env bash
# scripts/perf/cg_func_diff.sh —— 两份 callgrind 输出的**按函数**动态指令差（Ir）。
#
# 数据源是 `callgrind_annotate`，不是自己解析 .out：压缩格式里 `calls=` 的下一行是
# 调用边的**包含代价**（对 main 就是整个程序），`cfn=` 之后的行归属还带嵌套语义，
# 手写解析器很容易得到「总量对、分布错」的结果（本脚本第一版就这样：总量
# 40,891,560,854 一字不差，moveToRoot 却被放大 8.8×）。annotate 是同一个作者维护的
# 权威读取器，直接吃它的表更稳。
#
# gcc 的 `.isra.N` / `.constprop.N` / `.part.N` / `.cold` 后缀是**特化产物**：
# 默认给「原样」视图（不归并），`--group` 给「并到基名」视图，两个都保留。
#
# 用法:
#   scripts/perf/cg_func_diff.sh <ref.out> <cand.out> [top=25] [--group]
# 输出（按 |ΔIr| 降序）:
#   fn  ref_Ir  cand_Ir  delta_Ir  share_of_delta  ratio
set -o pipefail

REF=$1; CAND=$2; TOP=${3:-25}; VIEW=${4:-}
[ -f "$REF" ] && [ -f "$CAND" ] || { echo "usage: $0 <ref.out> <cand.out> [top] [--group]" >&2; exit 1; }
case $TOP in ''|*[!0-9]*) TOP=25 ;; esac

# 「函数名<TAB>Ir」；同名（不同 ob）相加，`PROGRAM TOTALS` 不算函数。
per_fn() {
    callgrind_annotate --auto=no --threshold=100 "$1" 2>/dev/null | awk '
        # 一条函数行 = 每个 event 一组 "值 (百分比)" + 名字。
        # 开了 --branch-sim 后 events 有 Ir/Bc/Bcm/Bi/Bim 五列，所以不能用固定列数，
        # 只认「第一个数是 Ir」和「最后一个右括号之后是名字」。
        /^[ ]*[0-9,]+ \(/ {
            n = $1; gsub(/,/, "", n)
            k = 0
            for (i = 1; i <= length($0); i++) if (substr($0, i, 1) == ")") k = i
            if (k == 0) next
            rest = substr($0, k + 1); sub(/^[ ]+/, "", rest)
            sub(/ \[[^]]*\]$/, "", rest)          # 去掉对象文件名
            if (rest == "PROGRAM TOTALS" || rest == "") next
            j = 0
            for (i = 1; i <= length(rest); i++) if (substr(rest, i, 1) == ":") j = i
            nm = substr(rest, j + 1)
            if (nm == "" || nm == "<unknown>") nm = rest
            tot[nm] += n
        }
        END { for (nm in tot) printf "%s\t%d\n", nm, tot[nm] }
    '   # 不传文件名：awk 读管道里的 annotate 输出，不是原始 .out
}

tmp=$(mktemp -d /tmp/cgdiff.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
per_fn "$REF"  | sort > "$tmp/ref.tsv"
per_fn "$CAND" | sort > "$tmp/cand.tsv"

awk -F'\t' '
    FILENAME == ARGV[1] { ref[$1] = $2; next }
    { cand[$1] = $2 }
    END {
        for (f in ref)  seen[f] = 1
        for (f in cand) seen[f] = 1
        for (f in seen) printf "%s\t%d\t%d\t%d\n", f, ref[f], cand[f], cand[f] - ref[f]
    }
' "$tmp/ref.tsv" "$tmp/cand.tsv" > "$tmp/diff.tsv"

if [ "$VIEW" = "--group" ]; then
    awk -F'\t' '
        function base(n) { sub(/\.(isra|constprop|part|lto_priv|cold)(\.[0-9]+)?$/, "", n); return n }
        { b = base($1); g[b] += $4
          if (b != $1) if (suf[b] == "") suf[b] = $1; else suf[b] = suf[b] " " $1 }
        END {
            for (b in g) printf "%s\t%d\t%s\n", b, g[b], suf[b]
        }' "$tmp/diff.tsv" | \
    awk -F'\t' '
        { d = $2 < 0 ? -$2 : $2; t += d; row[NR] = $0; key[NR] = d }
        END {
            for (i=2;i<=NR;i++){ r=row[i]; k=key[i]; j=i-1
                while (j>=1 && key[j]<k) { row[j+1]=row[j]; key[j+1]=key[j]; j-- }
                row[j+1]=r; key[j+1]=k }
            printf "%-46s %14s %7s %s\n", "fn (suffixes merged)", "delta_Ir", "share", "merged from"
            m = (NR < '"$TOP"') ? NR : '"$TOP"'
            for (i=1;i<=m;i++) {
                split(row[i], p, "\t")
                if (p[2] == 0) continue
                printf "%-46s %14d %6.1f%% %s\n", p[1], p[2], 100*p[2]/t, p[3]
            }
            printf "%-46s %14d\n", "== sum |delta| (all functions)", t
        }'
    exit 0
fi

awk -F'\t' '
    { d = $4; ad = d < 0 ? -d : d; t += ad; row[NR] = $0; key[NR] = ad }
    END {
        for (i=2;i<=NR;i++){ r=row[i]; k=key[i]; j=i-1
            while (j>=1 && key[j]<k) { row[j+1]=row[j]; key[j+1]=key[j]; j-- }
            row[j+1]=r; key[j+1]=k }
        printf "%-46s %14s %14s %14s %7s %6s\n", "fn", "ref_Ir", "cand_Ir", "delta_Ir", "share", "ratio"
        m = (NR < '"$TOP"') ? NR : '"$TOP"'
        for (i=1;i<=m;i++) {
            split(row[i], p, "\t")
            if (p[4] == 0) continue
            ratio = (p[2] > 0) ? p[3]/p[2] : 0
            printf "%-46s %14d %14d %14d %6.1f%% %6.2f\n", p[1], p[2], p[3], p[4], 100*p[4]/t, ratio
        }
        printf "%-46s %14s %14s %14d\n", "== sum |delta| (all functions)", "", "", t
    }' "$tmp/diff.tsv"
