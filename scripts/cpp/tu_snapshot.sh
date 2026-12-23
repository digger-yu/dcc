#!/usr/bin/env bash
# 把 54 TU 自举的每个 TU 首错存成一份可 diff 的快照。
#
# 用法:
#   bash scripts/cpp/tu_snapshot.sh save <标签>       # 存当前 error_table.txt 到 snapshots/<标签>.txt
#   bash scripts/cpp/tu_snapshot.sh diff <旧标签>     # 与当前表逐 TU 比对
#   bash scripts/cpp/tu_snapshot.sh list              # 列出所有快照
#
# 依赖: 先跑过 `bash scripts/cpp/tu_error_table.sh --compile` (或 --no-compile 读既有结果)。
#
# 归一化: 只保留「TU 名 + 是否通过 + 首错的机制族键」, 丢掉实例名里的数字与
# 单引号内容 —— 同一族的不同实例不该在 diff 里算成两个变化。
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT" || exit 1

TABLE="target/gccdcc_1102/error_table.txt"
SNAPDIR="target/gccdcc_1102/snapshots"
mkdir -p "$SNAPDIR"

normalize() {
    awk '/^[a-z0-9-]+ +[0-9] +/ {
        tu = $1; rc = $2
        line = ""
        for (i = 3; i <= NF; i++) line = line (i > 3 ? " " : "") $i
        if (rc == 0) { print tu "  OK"; next }
        # 去 error 前缀 / 使用点 / 单引号里的具体名字 / 实例名 / 数字
        gsub(/^error\[E[0-9]+\]: C\+\+ native backend: native backend unsupported: /, "", line)
        gsub(/\(使用点: [^)]*\)/, "", line)
        gsub(/'"'"'[^'"'"']*'"'"'/, "<T>", line)
        gsub(/__dcc_[A-Za-z0-9_]*/, "<INST>", line)
        gsub(/[0-9][0-9]*/, "<N>", line)
        gsub(/[[:space:]]+/, " ", line)
        print tu "  " substr(line, 1, 100)
    }' "$TABLE"
}

case "${1:-}" in
    save)
        label="${2:?需要标签}"
        normalize > "$SNAPDIR/$label.txt"
        echo "saved: $SNAPDIR/$label.txt ($(wc -l < "$SNAPDIR/$label.txt") TUs)"
        ;;
    diff)
        label="${2:?需要旧标签}"
        old="$SNAPDIR/$label.txt"
        [ -f "$old" ] || { echo "no such snapshot: $old" >&2; exit 1; }
        normalize > "$SNAPDIR/.current.txt"
        echo "=== 通过 -> 失败 (回归) ==="
        join -j 1 -o '0,1.2,2.2' <(sort "$old") <(sort "$SNAPDIR/.current.txt") \
            | awk '$2=="OK" && $3!="OK"'
        echo "=== 失败 -> 通过 (修复) ==="
        join -j 1 -o '0,1.2,2.2' <(sort "$old") <(sort "$SNAPDIR/.current.txt") \
            | awk '$2!="OK" && $3=="OK"'
        echo "=== 首错推进 (同 TU 换族) ==="
        join -j 1 -o '0,1.2,2.2' <(sort "$old") <(sort "$SNAPDIR/.current.txt") \
            | awk '$2!="OK" && $3!="OK" && $2!=$3'
        ;;
    list)
        ls -1 "$SNAPDIR"/*.txt 2>/dev/null | grep -v '/.current.txt$' || true
        ;;
    *)
        sed -n '2,12p' "$0"
        exit 1
        ;;
esac
