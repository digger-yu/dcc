#!/usr/bin/env bash
# scripts/kernel_frame_baseline.sh —— 帧基线/门禁（W03，objdump 口径）。
#
# 帧定义复用 scripts/lib/frame_extract.sh：
#   帧 = 序言 push 数 × 8 + 首个 `sub rsp,<imm>`；
#   VLA（`sub rsp,<reg>`）单列、不计入普通和；
#   排除 naked（hv_crash_c_entry）与 `__x86_return_thunk` / `__x86_indirect_thunk*`。
#
# dcc 的帧指针 `push r13` 是结构性 +8 B：脚本单独记录 r13_fns，并在 adjusted
# 总计里扣掉 8×r13_fns，**不参与** dcc/gcc target 比值（比值只报，不判红）。
#
# 用法：
#   bash scripts/kernel_frame_baseline.sh --write [--allow-partial]
#   bash scripts/kernel_frame_baseline.sh --check [--allow-partial]
#   bash scripts/kernel_frame_baseline.sh --check --dcc-tree=/root/build-7.1-all \
#        --gcc-tree=/root/build-gcc-ref --objs=scripts/baselines/frame_objs.txt
#
# 判据（--check）：dcc adjusted 总和 > 基线 × 1.01，或 p95 > 基线 + 16 B ⇒ 失败；
# 每个对象的函数总数/被丢弃数（分母）与基线不同 ⇒ 失败。
# PAIR 类对象缺 gcc 对象 ⇒ 失败；`--allow-partial` 才降级为子集并打印 PARTIAL。
#
# 环境变量：STRICT=1 缺基线/树时 FAIL（默认 SKIP）；ALLOW_FRAME_WRITE=1 允许
# 覆盖已有基线（--write 仍会同时写 raw 文件与 dcc/.config sha256）。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
# shellcheck source=lib/frame_extract.sh
source "$SCRIPT_DIR/lib/frame_extract.sh"

DCC_TREE="${DCC_TREE:-/root/build-7.1-all}"
GCC_TREE="${GCC_TREE:-/root/build-gcc-ref}"
KERNEL_DIR="${KERNEL_DIR:-${KERNEL_TREE:-/root/linux-7.1}}"
DCC_BIN="${DCC_BIN:-}"
if [[ -z "$DCC_BIN" ]]; then
    if [[ -x "$DCC_REPO/bin/dcc-kernel" ]]; then
        DCC_BIN="$DCC_REPO/bin/dcc-kernel"
    elif [[ -x "$DCC_REPO/target/release/dcc" ]]; then
        DCC_BIN="$DCC_REPO/target/release/dcc"
    fi
fi
OBJS_MANIFEST="$SCRIPT_DIR/baselines/frame_objs.txt"
BASELINE="$SCRIPT_DIR/baselines/frames.json"
RAW_ROOT="$SCRIPT_DIR/baselines/frames_raw"
STRICT="${STRICT:-0}"
ALLOW_PARTIAL=0
MODE=""

pass=0
fail=0
skip=0
ok()   { echo "PASS: $*"; pass=$((pass + 1)); }
bad()  { echo "FAIL: $*"; fail=$((fail + 1)); }
note_skip() { echo "SKIP: $*"; skip=$((skip + 1)); }
partial() { echo "PARTIAL: $*"; }

usage() {
    awk 'NR==1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
    exit 2
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --write|--check) MODE="${1#--}" ;;
        --dcc-tree) DCC_TREE="${2:?--dcc-tree 需要值}"; shift ;;
        --dcc-tree=*) DCC_TREE="${1#*=}" ;;
        --gcc-tree) GCC_TREE="${2:?--gcc-tree 需要值}"; shift ;;
        --gcc-tree=*) GCC_TREE="${1#*=}" ;;
        --objs) OBJS_MANIFEST="${2:?--objs 需要值}"; shift ;;
        --objs=*) OBJS_MANIFEST="${1#*=}" ;;
        --allow-partial) ALLOW_PARTIAL=1 ;;
        --help|-h) usage ;;
        *) echo "未知参数：$1" >&2; usage ;;
    esac
    shift
done
[[ -n "$MODE" ]] || usage
[[ -f "$OBJS_MANIFEST" ]] || { echo "FATAL: 缺对象清单 $OBJS_MANIFEST" >&2; exit 2; }

sha256_of() { [[ -f "$1" ]] && sha256sum "$1" | awk '{print $1}' || echo "UNMEASURED"; }

# 排除名单：naked 与 thunk。objdump 不携带 `__attribute__((naked))` 信息，
# 所以 naked 只能按符号名列出（本 allmodconfig 的 x86_64 C 语料没有 naked 函数，
# 这里是安全网）；新出现 naked 符号时用 FRAME_EXCLUDE_RE 覆盖整个正则。
EXCLUDE_RE="${FRAME_EXCLUDE_RE:-^(__x86_return_thunk|__x86_indirect_thunk.*|__x86_indirect_thunk_.*|hv_crash_c_entry|__pfx_.*)$}"

# 扫描一个对象：输出 <name>\t<frame>\t<vla>\t<push_r13>\t<adjusted>
scan_object() { # $1=tree $2=obj $3=out.tsv $4=adjust_r13(1=dcc)
    local tree="$1" obj="$2" out="$3" adjust="${4:-0}"
    objdump -d -Mintel --no-show-raw-insn "$tree/$obj" 2>/dev/null \
        | frame_scan_objdump \
        | awk -F'\t' -v ex="$EXCLUDE_RE" -v adjr13="$adjust" '
            $1 ~ ex { next }
            {
                adj = $2
                if (adjr13 == 1 && $4 == 1) adj = $2 - 8
                printf "%s\t%s\t%s\t%s\t%d\n", $1, $2, $3, $4, adj
            }' >"$out" || true
    # 空对象（例如只有 padding）不是错误，交由评价阶段处理。
    return 0
}

# 统计被排除的函数数（naked/thunk），用于「被丢弃数」。
count_excluded() { # $1=tree $2=obj
    objdump -d -Mintel --no-show-raw-insn "$1/$2" 2>/dev/null \
        | frame_scan_objdump \
        | awk -F'\t' -v ex="$EXCLUDE_RE" '$1 ~ ex { n++ } END { print n + 0 }' || true
}

build_json() { # $1=raw_dir $2=out_json
    local raw_dir="$1" out="$2"
    local rows="$raw_dir/objs.tsv"
    : >"$rows"
    local cat obj dcc_raw gcc_raw dcc_ex gcc_ex
    while IFS=$'\t' read -r cat obj; do
        [[ -n "${obj:-}" ]] || continue
        if [[ ! -f "$DCC_TREE/$obj" ]]; then
            bad "dcc 对象不存在：$DCC_TREE/$obj"
            continue
        fi
        dcc_raw="$raw_dir/dcc-$(echo "${obj%.o}" | tr '/' '_').tsv"
        dcc_ex="$(count_excluded "$DCC_TREE" "$obj")"
        gcc_raw="-"
        gcc_ex="0"
        if [[ "$cat" == "PAIR" && -f "$GCC_TREE/$obj" ]]; then
            gcc_raw="$raw_dir/gcc-$(echo "${obj%.o}" | tr '/' '_').tsv"
            gcc_ex="$(count_excluded "$GCC_TREE" "$obj")"
            scan_object "$GCC_TREE" "$obj" "$gcc_raw" 0
            [[ -s "$gcc_raw" ]] || bad "$obj 的 gcc 扫描为空（objdump 失败或无函数）"
        elif [[ "$cat" == "PAIR" ]]; then
            if [[ "$ALLOW_PARTIAL" == "1" ]]; then
                partial "PAIR 缺 gcc 对象 $GCC_TREE/$obj，gcc 侧记 null"
                gcc_raw="-"
            else
                bad "PAIR 缺 gcc 对象：$GCC_TREE/$obj（--allow-partial 可降级）"
            fi
        fi
        scan_object "$DCC_TREE" "$obj" "$dcc_raw" 1
        [[ -s "$dcc_raw" ]] || bad "$obj 的 dcc 扫描为空（objdump 失败或无函数），拒绝入基线"
        printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$cat" "$obj" "$dcc_raw" "$dcc_ex" "$gcc_raw" "$gcc_ex" >>"$rows"
    done < <(grep -v '^[[:space:]]*#' "$OBJS_MANIFEST" | grep -v '^[[:space:]]*$')

    python3 - "$rows" "$out" "$DCC_TREE" "$GCC_TREE" "$KERNEL_DIR" \
        "$(sha256_of "$DCC_TREE/vmlinux")" "$(sha256_of "$DCC_TREE/.config")" \
        "$(sha256_of "$DCC_BIN")" "$DCC_BIN" "${ALLOW_PARTIAL:-0}" <<'PY'
import json, os, sys
from statistics import median

(rows, out, dcc_tree, gcc_tree, kernel_dir, vmlinux_sha, config_sha, dcc_sha,
 dcc_bin, allow_partial) = sys.argv[1:]

def load(path):
    funcs = []
    if not path or path == "-" or not os.path.exists(path):
        return None
    with open(path) as f:
        for line in f:
            p = line.rstrip("\n").split("\t")
            if len(p) != 5:
                continue
            name, frame, vla, r13, adj = p[0], int(p[1]), int(p[2]), int(p[3]), int(p[4])
            funcs.append({"name": name, "frame": frame, "vla": vla,
                          "push_r13": r13, "adjusted": adj})
    return funcs

def p95(vals):
    if not vals:
        return 0
    s = sorted(vals)
    idx = max(0, min(len(s) - 1, int(0.95 * len(s) + 0.999999) - 1))
    return s[idx]

def summary(funcs, excluded):
    if funcs is None:
        return None
    normal = [f for f in funcs if not f["vla"]]
    vla = [f for f in funcs if f["vla"]]
    total = sum(f["frame"] for f in normal)
    total_adj = sum(f["adjusted"] for f in normal)
    return {
        "functions_total": len(funcs) + excluded,
        "counted": len(normal),
        "discarded": len(vla) + excluded,
        "vla": len(vla),
        "r13_fns": sum(1 for f in normal if f["push_r13"]),
        "total": total,
        "total_adj": total_adj,
        "p95": p95([f["frame"] for f in normal]),
        "p95_adj": p95([f["adjusted"] for f in normal]),
        "max": max([f["frame"] for f in normal], default=0),
    }

objs = {}
dcc_total = dcc_total_adj = gcc_total = 0
dcc_pair_total = dcc_pair_total_adj = 0
dcc_p95_frames = []
dcc_funcs = dcc_discarded = 0
m_dcc = m_gcc = 0
with open(rows) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) != 6:
            continue
        cat, obj, dcc_raw, dcc_ex, gcc_raw, gcc_ex = p
        df = load(dcc_raw)
        gf = load(gcc_raw)
        ds = summary(df, int(dcc_ex))
        gs = summary(gf, int(gcc_ex)) if gf is not None else None
        matched = None
        if df is not None and gf is not None:
            # 同名匹配比值：两侧函数集合不同（内联差异），直接比总和会混淆，
            # 所以额外报一份「两侧都存在」的子集；仍只报告，不作判据。
            dd = {x["name"]: x for x in df if not x["vla"]}
            gd = {x["name"]: x for x in gf if not x["vla"]}
            common = sorted(set(dd) & set(gd))
            if common:
                matched = {
                    "functions": len(common),
                    "dcc_total": sum(dd[n]["frame"] for n in common),
                    "dcc_total_adj": sum(dd[n]["adjusted"] for n in common),
                    "gcc_total": sum(gd[n]["frame"] for n in common),
                }
                matched["ratio_adj"] = (matched["dcc_total_adj"] / matched["gcc_total"]
                                        if matched["gcc_total"] else None)
                m_dcc += matched["dcc_total_adj"]
                m_gcc += matched["gcc_total"]
        rec = {"category": cat, "dcc": ds, "gcc": gs, "matched": matched,
               "raw_dcc": dcc_raw if df is not None else None,
               "raw_gcc": gcc_raw if gf is not None else None}
        objs[obj] = rec
        if ds:
            dcc_total += ds["total"]
            dcc_total_adj += ds["total_adj"]
            dcc_funcs += ds["counted"]
            dcc_discarded += ds["discarded"]
            if cat == "PAIR":
                dcc_pair_total += ds["total"]
                dcc_pair_total_adj += ds["total_adj"]
            if df:
                dcc_p95_frames.extend([x["adjusted"] for x in df if not x["vla"]])
        if gs:
            gcc_total += gs["total"]
data = {
    "schema": 1,
    "generated_at": os.popen("date -Is").read().strip(),
    "partial": allow_partial == "1" or any(
        r["category"] == "PAIR" and r.get("gcc") is None for r in objs.values()),
    "metric": "objdump prologue: push*8 + first sub rsp; VLA separate; excludes naked/__x86_return_thunk",
    "r13_structural_bytes": 8,
    "kernel_dir": kernel_dir,
    "dcc_tree": dcc_tree,
    "gcc_tree": gcc_tree,
    "dcc_bin": dcc_bin,
    "dcc_sha256": dcc_sha,
    "vmlinux_sha256": vmlinux_sha,
    "config_sha256": config_sha,
    "objs": objs,
    "totals": {
        "dcc_total": dcc_total,
        "dcc_total_adj": dcc_total_adj,
        "dcc_functions": dcc_funcs,
        "dcc_discarded": dcc_discarded,
        "dcc_p95_adj": p95(dcc_p95_frames),
        "dcc_pair_total": dcc_pair_total,
        "dcc_pair_total_adj": dcc_pair_total_adj,
        "gcc_total": gcc_total,
        "ratio_adj": (dcc_pair_total_adj / gcc_total) if gcc_total else None,
        "matched_dcc_total_adj": m_dcc,
        "matched_gcc_total": m_gcc,
        "matched_ratio_adj": (m_dcc / m_gcc) if m_gcc else None,
    },
}
with open(out, "w") as f:
    json.dump(data, f, indent=2, sort_keys=True)
    f.write("\n")
print("wrote", out)
PY
}

compare_json() { # $1=current_json $2=allow_partial $3=strict
    python3 - "$BASELINE" "$1" "${2:-0}" "${3:-0}" <<'PY'
import json, sys
base = json.load(open(sys.argv[1]))
cur = json.load(open(sys.argv[2]))
allow_partial = sys.argv[3] == "1"
strict = sys.argv[4] == "1"
fails = 0
skips = 0

def p(v):
    print(v)

bt = base.get("totals", {})
ct = cur.get("totals", {})
for obj, brec in sorted(base.get("objs", {}).items()):
    crec = cur.get("objs", {}).get(obj)
    if not crec:
        if strict:
            p(f"FAIL: {obj} 本轮未扫描（STRICT=1）")
            fails += 1
        else:
            p(f"SKIP: {obj} 本轮未扫描")
            skips += 1
        continue
    bd, cd = brec.get("dcc"), crec.get("dcc")
    if not bd or not cd:
        p(f"FAIL: {obj} 缺 dcc 统计")
        fails += 1
        continue
    if bd["functions_total"] != cd["functions_total"] or bd["discarded"] != cd["discarded"]:
        p(f"FAIL: {obj} 分母变化（functions {bd['functions_total']}->{cd['functions_total']}，"
          f"discarded {bd['discarded']}->{cd['discarded']}）")
        fails += 1
    else:
        p(f"PASS: {obj} 分母不变（functions={cd['functions_total']} discarded={cd['discarded']} "
          f"vla={cd['vla']} r13_fns={cd['r13_fns']}）")
    if brec.get("category") == "PAIR" and brec.get("gcc") and not crec.get("gcc"):
        if allow_partial:
            p(f"PARTIAL: {obj} 本轮缺 gcc 对照（--allow-partial）")
        else:
            p(f"FAIL: {obj} 本轮缺 gcc 对照")
            fails += 1
    bg = brec.get("gcc")
    cg = crec.get("gcc")
    if bg and cg and (bg["functions_total"] != cg["functions_total"]
                      or bg["discarded"] != cg["discarded"]):
        p(f"FAIL: {obj} gcc 侧分母变化（functions {bg['functions_total']}->"
          f"{cg['functions_total']}，discarded {bg['discarded']}->{cg['discarded']}）")
        fails += 1
    ratio = None
    if cd["total_adj"]:
        ratio = cd["total_adj"] / bd["total_adj"] if bd["total_adj"] else None
    p(f"  {obj}: adjusted {cd['total_adj']} B vs 基线 {bd['total_adj']} B"
      + (f" (×{ratio:.3f})" if ratio else "") + f" p95_adj {cd['p95_adj']} vs {bd['p95_adj']}")

bta = bt.get("dcc_total_adj", 0)
cta = ct.get("dcc_total_adj", 0)
if bta:
    tr = cta / bta
    if tr > 1.01:
        p(f"FAIL: dcc adjusted 总和 {cta} B > 基线 {bta} B × 1.01 (×{tr:.3f})")
        fails += 1
    else:
        p(f"PASS: dcc adjusted 总和 {cta} B vs 基线 {bta} B (×{tr:.3f})")
bp = bt.get("dcc_p95_adj", 0)
cp = ct.get("dcc_p95_adj", 0)
if cp > bp + 16:
    p(f"FAIL: dcc p95 {cp} B > 基线 {bp} B + 16")
    fails += 1
else:
    p(f"PASS: dcc p95 {cp} B vs 基线 {bp} B")
p(f"  dcc/gcc 比值（只报）：{ct.get('ratio_adj')}")
p(f"  dcc/gcc 同名匹配比值（只报）：{ct.get('matched_ratio_adj')}"
  f"（matched adj {ct.get('matched_dcc_total_adj')} B vs gcc {ct.get('matched_gcc_total')} B）")
p(f"== frame check: {fails} failed, {skips} skipped")
sys.exit(1 if fails else 0)
PY
}

# ------------------------------------------------------------------ 主流程 ---
if [[ ! -d "$DCC_TREE" ]]; then
    if [[ "$STRICT" == "1" ]]; then
        bad "dcc 树不存在：$DCC_TREE（STRICT=1）"
    else
        note_skip "dcc 树不存在：$DCC_TREE"
    fi
    echo "== summary: $pass passed, $skip skipped, $fail failed"
    [[ "$fail" == 0 ]]
    exit $?
fi

case "$MODE" in
    write)
        if [[ -f "$BASELINE" && "${ALLOW_FRAME_WRITE:-0}" != "1" ]]; then
            bad "基线已存在：$BASELINE（覆盖需 ALLOW_FRAME_WRITE=1）"
        else
            run_dir="$RAW_ROOT/$(date +%Y%m%dT%H%M%S)"
            mkdir -p "$run_dir"
            build_json "$run_dir" "$BASELINE"
            if [[ "$fail" -gt 0 ]]; then
                bad "基线未完整写入（见上面的 FAIL）；删除半截基线，保留 raw：$run_dir"
                rm -f "$BASELINE"
            else
                ok "帧基线写入 $BASELINE（raw: $run_dir）"
            fi
        fi
        ;;
    check)
        if [[ ! -f "$BASELINE" ]]; then
            if [[ "$STRICT" == "1" ]]; then
                bad "缺帧基线 $BASELINE（STRICT=1）"
            else
                note_skip "缺帧基线 $BASELINE；先跑 --write"
            fi
        else
            tmp="$(mktemp -d /tmp/frame-check.XXXXXX)"
            trap 'rm -rf "$tmp"' EXIT
            # check 不需要 raw 入库：写到临时目录，JSON 里的 raw 路径仅作诊断。
            build_json "$tmp" "$tmp/frames.json"
            if [[ "$fail" -gt 0 ]]; then
                bad "本轮扫描失败（见上面的 FAIL），不进入比较"
            elif compare_json "$tmp/frames.json" "$ALLOW_PARTIAL" "$STRICT"; then
                ok "帧基线未退化（$DCC_TREE）"
            else
                bad "帧基线退化（$DCC_TREE）"
            fi
        fi
        ;;
esac

echo "== summary: $pass passed, $skip skipped, $fail failed"
[[ "$fail" == 0 ]]
