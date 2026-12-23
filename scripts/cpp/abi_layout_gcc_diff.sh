#!/usr/bin/env bash
# C++ ABI 布局**对真实 GCC/libcpp 类型**的差分仪器（**免链接**实现）
#
# WHY 需要它: tests/fixtures/cpp_abi_* 用的是自己写的小夹具, 布局对不对只在人造形状上
# 验证过。真正会出事的是**真实头里的真实类型**: 位域、union、空基类优化、内嵌类、对齐
# 属性、模板基类混排。一处偏移算错就是**静默读邻居字段**, `cargo test` 全绿也发现不了。
#
# WHY 免链接: 上一版让探针 `printf` 出 sizeof/offsetof 再跑对拍, 被两件无关的事挡住:
#   ① dcc 会把头里**每一个** inline 函数都发射出去(哪怕没人调用), 于是探针对象里冒出
#      `ht_lookup_with_hash` 等一串未定义引用;
#   ② 想链 libcpp 的对象凑齐符号, 又撞上 D175(重复定义)与 D187(`lex.cc` 还编不过)。
#   布局数**不需要运行**: 把答案发射成一张只读常量表, 直接从段里按符号偏移读出来 ——
#   与链接能力彻底解耦, 今天就能出结论。
#
# 类型/字段清单**从源头自动抽取**(不是手抄): 解析头里的 `struct|union|class X { ... };`,
# 只取 **public** 数据成员(私有成员让 offsetof 报错, 那是访问控制不是布局, 混进来会误杀
# 好类型); 任一侧编不过的条目自动剔除并逐条打印, 保证对比集是「两边都接受」的交集。
#
# 用法:
#   scripts/cpp/abi_layout_gcc_diff.sh                     # 默认 libcpp 三个头
#   HEADER=/path/to/one.h scripts/cpp/abi_layout_gcc_diff.sh
#   DCC_BIN=/path/to/dcc scripts/cpp/abi_layout_gcc_diff.sh
# 退出码: 0 = 与 g++ 逐条一致; 2 = 有差异/dcc 侧读不出; 1 = 环境错误
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/../.." && pwd)"
GCC_SRC="${GCC_SRC:-/root/gcc-15.3.0}"
DCC_BIN="${DCC_BIN:-$REPO/target/release/dcc}"
WORK_DIR="${WORK_DIR:-$REPO/.work_tmp/layout-diff}"
STD="gnu++14"
MAX_FIELDS="${MAX_FIELDS:-6}"

cd "$REPO" || exit 1          # dcc 按 CWD 相对路径找替身 stdlib 头
[[ -x "$DCC_BIN" ]] || { echo "找不到 dcc: $DCC_BIN" >&2; exit 1; }

OUT="$WORK_DIR"
rm -rf "$OUT"; mkdir -p "$OUT"

if [[ -n "${HEADER:-}" ]]; then
    HEADERS=("$HEADER")
else
    HEADERS=("$GCC_SRC/libcpp/include/cpplib.h"
             "$GCC_SRC/libcpp/include/line-map.h"
             "$GCC_SRC/libcpp/internal.h")
fi

nice -n 19 python3 - "$OUT" "$GCC_SRC" "$DCC_BIN" "$STD" "$MAX_FIELDS" "${HEADERS[@]}" <<'PY'
import io, json, os, re, subprocess, sys

outdir, gccs, dccbin, std, maxf = sys.argv[1:6]
headers = sys.argv[6:]
maxf = int(maxf)
INC = ['-DHAVE_CONFIG_H', '-I' + gccs + '/build/libcpp', '-I' + gccs + '/libcpp',
       '-I' + gccs + '/include', '-I' + gccs + '/libcpp/include']

# ---------- 1) 抽类型与 public 数据成员 ----------
BLOCK = re.compile(r'\b(?:typedef\s+)?(struct|union|class)\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{')
FIELD = re.compile(r'^[A-Za-z_][A-Za-z0-9_:<>\s]*?([a-z_][A-Za-z0-9_]*)\s*(\[[^\]]*\])?;$')
BAD = re.compile(r'\b(static|return|if|for|while|case|template|typedef|using|operator|virtual|friend|enum|constexpr)\b')

def bodies(text):
    out = []
    for m in BLOCK.finditer(text):
        kind, name, i = m.group(1), m.group(2), m.end() - 1
        depth, k = 0, i
        while k < len(text):
            if text[k] == '{':
                depth += 1
            elif text[k] == '}':
                depth -= 1
                if depth == 0:
                    break
            k += 1
        out.append((kind, name, text[i:k]))
    return out

cands, seen = [], set()
for h in headers:
    try:
        t = io.open(h, encoding='utf-8', errors='replace').read()
    except OSError:
        continue
    t = re.sub(r'/\*.*?\*/', '', t, flags=re.S)
    t = re.sub(r'//[^\n]*', '', t)
    for kind, name, body in bodies(t):
        if name in seen or len(name) < 4:
            continue
        access = 'public' if kind in ('struct', 'union') else 'private'
        fields = []
        for raw in body.split('\n'):
            ln = raw.split('/*')[0].strip()
            if not ln or ln.startswith('#'):
                continue
            acc = re.match(r'^(public|private|protected)\s*:', ln)
            if acc:
                access = acc.group(1)
                ln = ln[acc.end():].strip()
                if not ln:
                    continue
            if access != 'public' or not ln.endswith(';'):
                continue
            head = ln.split('=')[0]
            if '(' in head or '&' in ln or re.search(r'\w\s*:\s*\d', ln):
                continue                     # 函数/函数指针、引用、位域
            if BAD.search(ln):
                continue
            m = FIELD.match(ln)
            if not m or m.group(2):
                continue                     # 数组成员不取(要扣维度, 增益有限)
            f = m.group(1)
            if f in ('', name) or f in fields:
                continue
            fields.append(f)
        if not fields:
            continue
        seen.add(name)
        cands.append({'type': name, 'fields': fields[:maxf]})

# ---------- 2) 生成只发射常量表的探针 TU ----------
def gen(items, path):
    L = ['#include "config.h"', '#include "system.h"', '#include <cstddef>']
    for h in headers:
        L.append('#include "%s"' % h)
    rows = []
    for it in items:
        for f in it['fields']:
            rows.append('(unsigned long)sizeof(%s)' % it['type'])
            rows.append('(unsigned long)offsetof(%s, %s)' % (it['type'], f))
    if not rows:
        rows = ['0']
    # 不加 const: `const` 命名空间作用域对象是**内部链接**, g++ 对「没人读的 static」
    # 直接不发射符号, 表就读不出来了。外部链接保证两边都把 LP 放进数据段。
    L.append('unsigned long LP[] = { %s };' % ', '.join(rows))
    io.open(path, 'w', encoding='utf-8').write('\n'.join(L) + '\n')

keep = list(cands)
for attempt in range(80):
    gen(keep, os.path.join(outdir, 'probe.cpp'))
    p = subprocess.run(['g++', '-std=' + std] + INC +
                       ['-c', '-o', os.path.join(outdir, 'g.o'),
                        os.path.join(outdir, 'probe.cpp')],
                       capture_output=True, text=True)
    if p.returncode == 0:
        break
    # 三类剔除: ①类型侧不可用(名字来自非类型宏/模板/不完整类型) → 整型丢掉;
    # ②字段侧不存在(抽取器把宏展开名、匿名 union 成员、条件编译残影当成了成员)
    #   → **只丢那个字段**, 保留同类型里其余有效成员。上一版只会整型剔除, 于是
    #   一个坏字段拖死一整个类型, 且循环无法收敛(剔除数为 0 就退出)。
    drop_types = set(re.findall(
        r"error: ‘([A-Za-z_][A-Za-z0-9_]*)’ was not declared", p.stderr))
    drop_types |= set(re.findall(
        r"error: ‘([A-Za-z_][A-Za-z0-9_]*)’ does not name a type", p.stderr))
    drop_types |= set(re.findall(
        r"error: ‘([A-Za-z_][A-Za-z0-9_]*)::[A-Za-z_][A-Za-z0-9_]*’", p.stderr))
    drop_types |= set(re.findall(
        r"error: ‘([A-Za-z_][A-Za-z0-9_]*)’ is not a class, namespace, or enumeration", p.stderr))
    drop_types |= set(re.findall(
        r"error: invalid use of incomplete type ‘(?:class|struct) ([A-Za-z_][A-Za-z0-9_]*)’", p.stderr))
    keep = [x for x in keep if x['type'] not in drop_types]
    ntype = len(drop_types)

    # ‘T’ {aka ‘struct T’} has no member named ‘f’  /  ‘f’ is not a member of ‘T’
    # GCC 把类型名连同 elaborated-specifier 一起放进引号: ‘struct dummy’ has no member …
    TQ = r"‘(?:(?:struct|union|class|enum)\s+)?([A-Za-z_][A-Za-z0-9_:]*)’"
    drop_fields = set()
    for m in re.finditer(
            r"error: " + TQ + r"(?: \{aka [^}]*\})? has no member named " + TQ, p.stderr):
        drop_fields.add((m.group(1), m.group(2)))
    for m in re.finditer(
            r"error: " + TQ + r" is not a member of " + TQ, p.stderr):
        drop_fields.add((m.group(2), m.group(1)))
    if drop_fields:
        for x in keep:
            x['fields'] = [f for f in x['fields'] if (x['type'], f) not in drop_fields]
    keep = [x for x in keep if x['fields']]
    if not drop_fields and not ntype:
        unk = [l for l in p.stderr.splitlines() if 'error:' in l]
        sys.stderr.write('g++ 侧无法收敛 (未识别的错误形态):\n' +
                         '\n'.join(unk[:12] or p.stderr.splitlines()[:12]) + '\n')
        sys.exit(1)
    print('  剔除(g++): %d 个类型, %d 个字段' % (ntype, len(drop_fields)))

print('== 布局差分(免链接): %d 个真实类型' % len(keep))

# ---------- 3) 两边各编一次, 从段里按符号偏移读常量表 ----------
def read_table(obj):
    """nm/readelf 定位 LP 的 (段, 偏移, 字节数), objcopy 导段, 小端 8 字节解码。"""
    nm = subprocess.run(['nm', '-S', '--defined-only', obj], capture_output=True, text=True)
    line = next((l for l in nm.stdout.splitlines() if l.split() and l.split()[-1] == 'LP'), None)
    if not line:
        return None, 'nm 里没有 LP 符号'
    f = line.split()
    value = int(f[0], 16)
    size = int(f[1], 16) if len(f) > 3 and re.fullmatch(r'[0-9a-f]+', f[1]) else 0
    ndx = ''
    # readelf -sW 一行: `Num: Value Size Type Bind Vis Ndx Name` → split 后
    # g[0]='36:' g[1]=value g[2]=size g[3]=type g[4]=bind g[5]=vis g[6]=ndx g[7]=name。
    # (取错一列会把 'DEFAULT' 当段号, 于是段名永远匹配不上。)
    for l in subprocess.run(['readelf', '-sW', obj], capture_output=True,
                            text=True).stdout.splitlines():
        g = l.split()
        if len(g) >= 8 and g[-1] == 'LP':
            ndx = g[6]
            if not size:
                size = int(g[2])
            break
    name = None
    for l in subprocess.run(['readelf', '-SW', obj], capture_output=True,
                            text=True).stdout.splitlines():
        m = re.search(r'\[\s*' + re.escape(ndx) + r'\]\s+(\S+)', l)
        if m:
            name = m.group(1)
            break
    if not name or not size:
        return None, 'LP 的段/大小定位失败 (ndx=%r size=%r)' % (ndx, size)
    dump = os.path.join(outdir, 'sec_' + os.path.basename(obj) + '.bin')
    subprocess.run(['objcopy', '-O', 'binary', '--only-section=' + name, obj, dump], check=True)
    raw = io.open(dump, 'rb').read()
    vals = []
    for i in range(0, size, 8):
        chunk = raw[value + i:value + i + 8]
        if len(chunk) < 8:
            break
        vals.append(int.from_bytes(chunk, 'little'))
    return vals, None

d_obj = os.path.join(outdir, 'd.o')
dp = subprocess.run([dccbin, '-std=' + std] + INC +
                    ['-c', '-o', d_obj, os.path.join(outdir, 'probe.cpp')],
                    capture_output=True, text=True)
if dp.returncode != 0:
    print('   FAIL  dcc 编不过布局探针:')
    print('\n'.join((dp.stdout + dp.stderr).splitlines()[:8]))
    sys.exit(2)

truth, eg = read_table(os.path.join(outdir, 'g.o'))
got, ed = read_table(d_obj)
if truth is None or got is None:
    print('   FAIL 读不出常量表: g++=%s dcc=%s' % (eg or 'ok', ed or 'ok'))
    sys.exit(2)

names = []
for it in keep:
    for f in it['fields']:
        names.append('%s sizeof' % it['type'])
        names.append('%s.%s' % (it['type'], f))

bad = []
if len(truth) != len(got):
    bad.append(('(表长度)', len(truth), len(got)))
for i, n in enumerate(names[:len(truth)]):
    g = got[i] if i < len(got) else None
    if truth[i] != g:
        bad.append((n, truth[i], g))
io.open(os.path.join(outdir, 'table.json'), 'w').write(
    json.dumps({'names': names, 'gcc': truth, 'dcc': got}, indent=1))
if bad:
    print('   FAIL  %d/%d 条与 g++ 不一致:' % (len(bad), len(names)))
    for n, t, g in bad[:25]:
        print('     %-46s g++=%-8s dcc=%s' % (n, t, g))
    sys.exit(2)
print('   PASS  %d 条 sizeof/offsetof 与 g++ 逐条一致（%d 个真实 libcpp 类型）'
      % (len(truth), len(keep)))
PY
exit $?
