/* 非稠密 switch（稀疏 case + 真 fallthrough + prelude 标签）走 analysis-only
 * 通道，并在非结构化基名活性复用下绑 callee-saved 家。
 *
 * 根因：`lower_switch` 旧实现把非空体的落空边接到 `sw.exit`，`lower_stmt` 又
 * 丢掉 `Stmt::Switch` 的 `prelude`。独占家通道下这无关紧要，但基名活性复用
 * 依赖「def/use 完整 + CFG 边完整」：落空边丢掉后上一支定义的值不在下一支的
 * live-in 上，号码会被另一个局部复用；prelude 的读写不可见则会让 `goto` 落进
 * prelude 的路径与分派路径的活性都对不上。两者都会静默错值。
 *
 * 这里把 4 个分段里各自独立生命期的局部塞进 4 个 callee-saved 号，逼复用发生。
 */
#include <stdio.h>

static int sink;

__attribute__((noinline)) static int helper(int v) {
    sink = v;
    return v ^ 0x5a;
}

__attribute__((noinline)) static int classify(int k, int seed, int jump_pre) {
    int out = seed;
    {
        int a = seed + 1;
        int b = seed * 3 + 2;
        int r = helper(seed);
        int pre = seed + 3;

        if (jump_pre) {
            goto run_pre;
        }
        switch (k) {
            run_pre:
            pre = helper(seed + 100);
            pre += 1;
            sink = pre;
            case 1:
                a = r + b;
                [[fallthrough]];
            case 100:
                out += a + b + pre;
                break;
            case 200:
                out += b - r;
                [[fallthrough]];
            case 300:
                out += a * 3 + pre;
                break;
            default:
                out ^= b + pre;
                break;
        }
        out += r + pre;
    }
    {
        int c = seed - 7;
        int d = seed ^ 0x55;
        out += helper(c) + d;
        switch (k + 1) {
            case 2:
                c += d;
                [[fallthrough]];
            case 101:
                out += c;
                break;
            default:
                out -= d;
                break;
        }
    }
    {
        int e = seed + 11;
        int f = seed * 5 + 13;
        out += helper(e) + f;
        switch (k + 2) {
            case 3:
                e += f;
                [[fallthrough]];
            case 102:
                out += e;
                break;
            default:
                out -= f;
                break;
        }
    }
    return out;
}

int main(void) {
    int ks[] = {1, 100, 200, 300, 7, 1, 200, 300};
    int total = 0;
    for (unsigned i = 0; i < sizeof(ks) / sizeof(ks[0]); i++) {
        for (int seed = 0; seed < 16; seed++) {
            total = total * 31 + classify(ks[i], seed + i, (i + seed) & 1);
            total &= 0x7fffffff;
        }
    }
    printf("switch_fallthrough_homes: %d sink=%d\n", total, sink);
    return 0;
}
