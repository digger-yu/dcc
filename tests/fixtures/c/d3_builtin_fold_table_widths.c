// D3 内置符号表合一: 折叠内建的**名字/元数/宽度**只来自那张唯一的表。
//
// 修前 C 侧有两份自己写的折叠算术：
//   • `src/const_eval.rs::eval_intrinsic` 按名字列了 clz/ctz/ffs/bswap/clrsb/parity/popcount
//     的宽度；
//   • `src/parser.rs` 的字面量实参那一档又按名字列了 abs/bswap/popcount 三段。
// 两份各算各的宽度就会各错各的：实测 `__builtin_bswap16 (0x1234)` 在修前交出
// `0x3412_0000_0000_0000`（把 16 位的量交给 `u64::swap_bytes`），而 gcc 是 `13330` ——
// 是**静默错值**，不是拒绝。现在两条入口共问 `builtin_symbols::const_fold`，算术只有一份
// `apply_fold`。
//
// 观察值全部取自 `gcc -std=c11 -O0` 对本文件的输出（逐条与下面 `CHECK` 的期望一致）。
// `__builtin_clz(0)` / `__builtin_ctz(0)` 那一档在 C 里是**未定义输入**：dcc 的约定是交 0，
// 所以本文件不收进判据（不收比收进来更好 —— 收了就等于把 UB 的形状钉成契约）。
//
// 形状两半都要问：字面量实参那一档走前端（`fold_int_intrinsic`），常量表达式那一档走
// `eval_intrinsic`（数组长度 / `static` 初始化器），两条入口共读一座表。

#define CHECK(cond) do { if (!(cond)) return __LINE__; } while (0)

// 常量表达式那一档：数组长度必须是编译期常量，否则本文件根本编不过。
static unsigned char widths[1 + __builtin_popcount(0xffu)];      // 8 + 1
static unsigned char bits64[1 + __builtin_popcountll(0x3ull)];   // 2 + 1
static unsigned char swapped[1 + (__builtin_bswap32(0x00000001u) == 0x01000000u)];
static unsigned char leadzero[1 + (__builtin_clz(1u) == 31)];
static unsigned char tailzero[1 + (__builtin_ctz(8u) == 3)];
static unsigned char firstset[1 + (__builtin_ffs(8) == 4)];
static unsigned char odd[1 + (__builtin_parity(7u) == 1)];
static unsigned char signrun[1 + (__builtin_clrsb(0x7fffffff) == 0)];
static unsigned char absolute[1 + (__builtin_abs(-42) == 42)];

int main(void) {
    // 字面量实参那一档（前端当场折掉）。
    CHECK(sizeof widths == 9);
    CHECK(sizeof bits64 == 3);
    CHECK(sizeof swapped == 2);
    CHECK(sizeof leadzero == 2);
    CHECK(sizeof tailzero == 2);
    CHECK(sizeof firstset == 2);
    CHECK(sizeof odd == 2);
    CHECK(sizeof signrun == 2);
    CHECK(sizeof absolute == 2);

    CHECK(__builtin_clz(0x80000000u) == 0);
    CHECK(__builtin_clz(0xffffffffu) == 0);
    CHECK(__builtin_clzl(1ul) == 63);
    CHECK(__builtin_clzl(0x8000000000000000ul) == 0);
    CHECK(__builtin_clzll(1ull) == 63);
    // 宽度是这张表给的：`clz` 按 32 位、`clzl`/`clzll` 按 64 位（LP64）。
    CHECK(__builtin_clz(1u << 31) == 0);

    CHECK(__builtin_ctz(8u) == 3);
    CHECK(__builtin_ctzl(1ul << 40) == 40);
    CHECK(__builtin_ctzll(1ull << 63) == 63);

    CHECK(__builtin_ffs(8) == 4);
    CHECK(__builtin_ffsl(1l << 40) == 41);
    CHECK(__builtin_ffsll(1ll << 62) == 63);
    CHECK(__builtin_ffs(0) == 0);

    // 本条立住的正是**宽度**：16/32/64 各按自己的位宽翻转，不许借用 64 位那条臂。
    CHECK(__builtin_bswap16(0x00ff) == 0xff00);
    CHECK(__builtin_bswap32(0x12345678u) == 0x78563412u);
    // 两档都问：先接进正确类型的对象，再**直接比** —— 后者是 `D629` 的正面判据
    // (折叠出来的字面量必须带表里那条的返回类型，硬记成 `int` 时 `bswap64 == 0x0807…ull`
    //  两侧不同：gcc `1` / dcc `0`，修前二进制 `dcc-d616` 同读数)。
    unsigned long long sw64 = __builtin_bswap64(0x0102030405060708ull);
    CHECK(sw64 == 0x0807060504030201ull);
    unsigned short sw16 = __builtin_bswap16(0x1234);
    CHECK(sw16 == 13330);
    CHECK(__builtin_bswap64(0x0102030405060708ull) == 0x0807060504030201ull);
    CHECK(__builtin_bswap16(0x1234) == 13330);
    CHECK(__builtin_bswap32(0x12345678u) == 0x78563412u);

    CHECK(__builtin_parity(7u) == 1);
    CHECK(__builtin_parityl(3ul) == 0);
    CHECK(__builtin_parityll(1ull) == 1);

    CHECK(__builtin_popcount(0xffu) == 8);
    CHECK(__builtin_popcountl(0xffffffffful) == 36);
    CHECK(__builtin_popcountll(0x3fffffffffffffffull) == 62);

    // 「符号重复位数」= 与符号位**不同**的最高位之上有多少位 ([builtin] GCC 的读数):
    // `0x7fffffff` 的最高位与符号位不同 ⇒ 0；全同（`-1` / `0`）才是满位。
    CHECK(__builtin_clrsb(0x7fffffff) == 0);
    CHECK(__builtin_clrsb(-1) == 31);
    CHECK(__builtin_clrsb(0) == 31);
    CHECK(__builtin_clrsb(1) == 30);
    CHECK(__builtin_clrsbl(0x7fffffffffffffffl) == 0);
    CHECK(__builtin_clrsbll(1ll << 62) == 0);
    CHECK(__builtin_clrsbll(-1ll) == 63);

    CHECK(__builtin_abs(-42) == 42);
    CHECK(__builtin_labs(-42l) == 42);
    CHECK(__builtin_llabs(-42ll) == 42);

    // 变量实参那一档不许被当场折掉，交回普通调用路径（形状退回必须完整）。
    // 这一格按 `unsigned long` 的**普通变量**问（不是 `volatile`）。原先 `1ul << 变量`
    // 在 -O2/-O3 会把 64 位结果折成 0（🔴 `D630`，优化器自己的宽度账）；该格已按
    // 实测复量闭合（见 `docs/reference/cpp_native_gcc_ledger_local.md` 的 `D630` 条），现在这两行是 `D630` 的
    // **正面回归判据**：折叠宽度必须来自 `binop_ty` (`const_eval::normalize_int_value`)，
    // `-O0`..`-O3` 四档与 gcc 逐值相同（`opt_equivalence.sh` 0 OPT-DIFF）。
    unsigned long shift = 40;
    CHECK(__builtin_clzl(1ul << shift) == 23);
    CHECK(__builtin_popcountl((1ul << shift) | 3ul) == 3); // bit40 + bit1 + bit0

    return 0;
}
