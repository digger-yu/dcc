#!/usr/bin/env bash
# scripts/lib/frame_extract.sh —— objdump 帧口径的唯一实现（W03/W04 共用）。
#
# 帧定义（与计划 §4.1 W03 一致）：
#   帧 = 序言 push 数 × 8 + 首个 `sub rsp,<imm>`；
#   `sub rsp,<reg>`（VLA / 动态 alloca）单列，不计入普通和；
#   序言里的 `call __fentry__` / `__sanitizer_cov_trace_pc` / `endbr64` / `nop`
#   不截断序言；其余 call/jmp/jcc/ret/pop/leave 立即结束序言扫描。
#
# 输入：`objdump -d -Mintel --no-show-raw-insn` 的输出（stdin）。
# 输出：每个函数一行，制表符分隔：
#   <name>\t<frame>\t<vla 0|1>\t<push_r13 0|1>
# 说明：`<name-0x...>:` 这类 pfx padding 头不会命中（必须有 `>:`）。
frame_scan_objdump() {
    awk '
        function hex2dec(s,   i, n, c) {
            sub(/^0x/, "", s)
            n = 0
            for (i = 1; i <= length(s); i++) {
                c = index("0123456789abcdef", tolower(substr(s, i, 1))) - 1
                if (c < 0) return -1
                n = n * 16 + c
            }
            return n
        }
        function emit() {
            if (name == "") return
            if (vla) printf "%s\t%d\t1\t%d\n", name, pushes * 8, pushr13
            else     printf "%s\t%d\t0\t%d\n", name, frame, pushr13
            name = ""; done = 1
        }
        /^[0-9a-f]+ <[^>]+>:$/ {
            if (name != "") emit()
            line = $0
            sub(/^[0-9a-f]+ </, "", line)
            sub(/>:$/, "", line)
            # objdump 会把函数前的 pfx padding 显示成 `<__pfx_foo-0x1c8>:`；
            # 编译器内部标签 `.Lasm_local_*` 也会被当成一个“函数”。两者都不是
            # 真实函数，既不计帧也不进分母。
            if (line ~ /-0x[0-9a-f]+$/ || line ~ /^__pfx_/ || line ~ /^\.L/) {
                name = ""; done = 1; next
            }
            name = line
            pushes = 0; frame = 0; vla = 0; pushr13 = 0; n = 0; done = 0
            next
        }
        {
            if (name == "" || done) next
            n++
            inst = $0
            addr = inst
            sub(/^[ \t]*/, "", addr)
            sub(/:.*/, "", addr)
            sub(/^[ \t]*[0-9a-f]+:[ \t]*/, "", inst)
            # 入口 fentry/mcount：gcc 的 .o 里常显示成 `call <下一指令地址>`
            # （重定位未符号化），dcc 则显示 `<__fentry__>`。两者都不是真实调用，
            # 不截断序言。
            if (inst ~ /^call[ \t]+[0-9a-f]+/ && pushes == 0 && frame == 0 && vla == 0) {
                tgt = inst
                sub(/^call[ \t]+/, "", tgt)
                sub(/[ \t].*$/, "", tgt)
                if (hex2dec(tgt) == hex2dec(addr) + 5) next
            }
            if (inst ~ /^push[ \t]/) {
                pushes++
                if (inst ~ /(^|[ \t,])r13($|[ \t,])/) pushr13 = 1
                next
            }
            if (inst ~ /^sub[ \t]+rsp,[ \t]*0x[0-9a-fA-F]+/) {
                v = inst
                sub(/^sub[ \t]+rsp,[ \t]*/, "", v)
                sub(/[^0-9a-fA-Fx].*$/, "", v)
                frame = pushes * 8 + hex2dec(v)
                emit(); next
            }
            if (inst ~ /^sub[ \t]+rsp,[ \t]*[a-z]/) { vla = 1; emit(); next }
            if (inst ~ /^(endbr64|nop|mov|lea|push|pop|leave|ret|call[ \t].*<__fentry__>|call[ \t].*<__sanitizer_cov_trace_pc>)/) {
                # pop/leave/ret 属于终止符；其余允许出现在序言里。
                if (inst ~ /^(pop|leave|ret|jmp|j[a-z]+)/) { frame = pushes * 8; emit() }
                next
            }
            if (inst ~ /^(jmp|j[a-z]+|ret|call|int3|ud2)/) { frame = pushes * 8; emit(); next }
            if (n > 24) { frame = pushes * 8; emit() }
        }
        END { if (name != "") emit() }
    '
}

# 从 objdump 输出里取单个函数的帧字节数；读不到输出 0。
frame_of_disasm() {
    frame_scan_objdump | awk -F'\t' 'NR == 1 { print $2; found = 1 } END { if (!found) print 0 }'
}
