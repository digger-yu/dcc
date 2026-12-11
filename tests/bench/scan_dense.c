// 扫描密集型合成 TU（性能基线输入，不参与 fixture 门禁）。
//
// 目的：把 `forward_memory_values` 的前置扫描压到可测的规模，给「要不要把它们
// 融成一趟」提供可复现读数。代码里共 9 个 `#scan_*` 子阶段（`opt.rs` 注释沿用
// 「八趟」的旧口径）。负载刻意覆盖各趟命中判据所依赖的形状：
//   * 多函数（64 个）+ 大函数体（每函数 48 个局部、一条 48 项求和表达式）；
//   * 多全局（64 个 int）+ 64 个 `static const`（喂 `#setup` 的 const 求值）；
//   * 调用（函数间互相调用，喂 `scan_callx` / `scan_copyfacts`）；
//   * `asm` 与取址（喂 `asm_mentioned` / `addr_taken`）；
//   * `goto`/label 与 cleanup 函数（喂 `scan_goto` / `scan_cleanup`，这两族函数
//     会被提前 continue，正好给出「被拒函数也付扫描钱」的那部分成本）。
//
// 用法：
//   DCC_PASS_STATS=1 target/release/dcc -O2 -c tests/bench/scan_dense.c -o /tmp/sd.o
// 然后从 stderr 里 grep '^PASSSTAT|pass=forward_memory_values'。
//
// 读数是**同一进程内**的相对值；只用于 pass 之间的占比比较，不作墙钟结论。

// ── 全局：64 个 int + 64 个 static const ──
int g0 = 0;
int g1 = 1;
int g2 = 2;
int g3 = 3;
int g4 = 4;
int g5 = 5;
int g6 = 6;
int g7 = 7;
int g8 = 8;
int g9 = 9;
int g10 = 10;
int g11 = 11;
int g12 = 12;
int g13 = 13;
int g14 = 14;
int g15 = 15;
int g16 = 16;
int g17 = 17;
int g18 = 18;
int g19 = 19;
int g20 = 20;
int g21 = 21;
int g22 = 22;
int g23 = 23;
int g24 = 24;
int g25 = 25;
int g26 = 26;
int g27 = 27;
int g28 = 28;
int g29 = 29;
int g30 = 30;
int g31 = 31;
int g32 = 32;
int g33 = 33;
int g34 = 34;
int g35 = 35;
int g36 = 36;
int g37 = 37;
int g38 = 38;
int g39 = 39;
int g40 = 40;
int g41 = 41;
int g42 = 42;
int g43 = 43;
int g44 = 44;
int g45 = 45;
int g46 = 46;
int g47 = 47;
int g48 = 48;
int g49 = 49;
int g50 = 50;
int g51 = 51;
int g52 = 52;
int g53 = 53;
int g54 = 54;
int g55 = 55;
int g56 = 56;
int g57 = 57;
int g58 = 58;
int g59 = 59;
int g60 = 60;
int g61 = 61;
int g62 = 62;
int g63 = 63;
static const int k0 = 0;
static const int k1 = 3;
static const int k2 = 6;
static const int k3 = 9;
static const int k4 = 12;
static const int k5 = 15;
static const int k6 = 18;
static const int k7 = 21;
static const int k8 = 24;
static const int k9 = 27;
static const int k10 = 30;
static const int k11 = 33;
static const int k12 = 36;
static const int k13 = 39;
static const int k14 = 42;
static const int k15 = 45;
static const int k16 = 48;
static const int k17 = 51;
static const int k18 = 54;
static const int k19 = 57;
static const int k20 = 60;
static const int k21 = 63;
static const int k22 = 66;
static const int k23 = 69;
static const int k24 = 72;
static const int k25 = 75;
static const int k26 = 78;
static const int k27 = 81;
static const int k28 = 84;
static const int k29 = 87;
static const int k30 = 90;
static const int k31 = 93;
static const int k32 = 96;
static const int k33 = 99;
static const int k34 = 102;
static const int k35 = 105;
static const int k36 = 108;
static const int k37 = 111;
static const int k38 = 114;
static const int k39 = 117;
static const int k40 = 120;
static const int k41 = 123;
static const int k42 = 126;
static const int k43 = 129;
static const int k44 = 132;
static const int k45 = 135;
static const int k46 = 138;
static const int k47 = 141;
static const int k48 = 144;
static const int k49 = 147;
static const int k50 = 150;
static const int k51 = 153;
static const int k52 = 156;
static const int k53 = 159;
static const int k54 = 162;
static const int k55 = 165;
static const int k56 = 168;
static const int k57 = 171;
static const int k58 = 174;
static const int k59 = 177;
static const int k60 = 180;
static const int k61 = 183;
static const int k62 = 186;
static const int k63 = 189;

static int sink;
volatile int vg = 1;
int helper(int x) { return x * 2 + 1; }

// ── 每函数 48 个局部 + 一条 48 项求和：给 scan_rt/scan_storage/scan_decls 材料 ──
//
// 局部声明与求和都直接写进宏替换表，不再套一层 `LOCALS`/`SUM`：嵌套宏要求
// 展开后对被替换表再扫描一次，本 TU 是测量输入，不拿它去踩预处理器的
// 这个已知缺口。
#define FN(N) \
    int f##N(int a, int b) { \
        int v0 = 0, v1 = 1, v2 = 2, v3 = 3, v4 = 4, v5 = 5, v6 = 6, v7 = 7, v8 = 8, v9 = 9, v10 = 10, v11 = 11, v12 = 12, v13 = 13, v14 = 14, v15 = 15, v16 = 16, v17 = 17, v18 = 18, v19 = 19, v20 = 20, v21 = 21, v22 = 22, v23 = 23, v24 = 24, v25 = 25, v26 = 26, v27 = 27, v28 = 28, v29 = 29, v30 = 30, v31 = 31, v32 = 32, v33 = 33, v34 = 34, v35 = 35, v36 = 36, v37 = 37, v38 = 38, v39 = 39, v40 = 40, v41 = 41, v42 = 42, v43 = 43, v44 = 44, v45 = 45, v46 = 46, v47 = 47; \
        int s = v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7 + v8 + v9 + v10 + v11 + v12 + v13 + v14 + v15 + v16 + v17 + v18 + v19 + v20 + v21 + v22 + v23 + v24 + v25 + v26 + v27 + v28 + v29 + v30 + v31 + v32 + v33 + v34 + v35 + v36 + v37 + v38 + v39 + v40 + v41 + v42 + v43 + v44 + v45 + v46 + v47 + g##N + k##N; \
        if (a < b) s += v3 * 2; else s -= v4; \
        for (int i = 0; i < 8; i++) s += (v0 ^ v1 ^ v2 ^ v3 ^ v4 ^ v5 ^ v6 ^ v7) + i; \
        while (s > 100000) s >>= 1; \
        sink = s; \
        return s + b + helper(a) + (int)(long)&s * 0; \
    }

FN(0)
FN(1)
FN(2)
FN(3)
FN(4)
FN(5)
FN(6)
FN(7)
FN(8)
FN(9)
FN(10)
FN(11)
FN(12)
FN(13)
FN(14)
FN(15)
FN(16)
FN(17)
FN(18)
FN(19)
FN(20)
FN(21)
FN(22)
FN(23)
FN(24)
FN(25)
FN(26)
FN(27)
FN(28)
FN(29)
FN(30)
FN(31)
FN(32)
FN(33)
FN(34)
FN(35)
FN(36)
FN(37)
FN(38)
FN(39)
FN(40)
FN(41)
FN(42)
FN(43)
FN(44)
FN(45)
FN(46)
FN(47)
FN(48)
FN(49)
FN(50)
FN(51)
FN(52)
FN(53)
FN(54)
FN(55)
FN(56)
FN(57)
FN(58)
FN(59)
FN(60)
FN(61)
FN(62)
FN(63)

// ── 调用链：多个调用点，喂 scan_callx 的「被调用函数多」形状 ──
int chain_all(int a, int b) {
    int t = 0;
    t += f0(a, b); t += f1(a, b); t += f2(a, b); t += f3(a, b);
    t += f4(a, b); t += f5(a, b); t += f6(a, b); t += f7(a, b);
    return t;
}

// ── asm：喂 asm_mentioned / scan_storage 的静态符号登记 ──
int with_asm(int a) {
    __asm__ volatile("" : "+r"(a));
    return a + g1;
}

// ── 取址：喂 addr_taken / known_pointer_targets ──
int with_addr(int a) {
    int x = a;
    int *p = &x;
    *p += 1;
    return *p;
}

// ── goto：该函数会被 scan_goto 直接拒掉，但扫描成本已付 ──
int with_goto(int a) {
    int r = 0;
    if (a < 0) goto neg;
    r = a * 2;
    return r;
neg:
    return -a;
}

// ── cleanup 属性：该函数会被 scan_cleanup 拒掉 ──
static void noop_cleanup(int *p) { (void)p; }
int with_cleanup(int a) {
    int x __attribute__((cleanup(noop_cleanup))) = a + 1;
    return x;
}

