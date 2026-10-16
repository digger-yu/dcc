// 缺陷: 含 `e`/`E` **数字**的十六进制整数字面量被 native C++ 前端判成浮点字面量 (D59)。
//
// 根因只有一句话: `src/cpp/parser.rs::is_float_number` 用 `contains('e')` 作浮点判据,
// 而按 [lex.icon] 十六进制里 `e`/`E` 是**数字**, 指数记号是 `p`/`P` ([lex.fcon])。
// 于是 `0x004e` / `0x1e8` / `0xFFE` / `0xdeadbeef` 全被送去走浮点文本解析, 三条下游
// 后果各不相同 (本夹具三节都覆盖):
//   * 局部/表达式语境: `"0x004e".parse::<f64>()` 失败 -> **静默得 0** (实测 dcc `0`
//     vs g++ `78`) —— 本类里最高危的「不报错只给错值」;
//   * `case 0x004e:`: 折不出常量 -> `case label must be an integer constant
//     expression` —— libcpp `charset` TU 的首错, 单该 TU 就有 649 个这类标签
//     (形状逐字取自 `generated_cpp_wcwidth.h` 与 `charset.cc` 的 Unicode 表);
//   * 全局对象初值: 落到 `native.rs::parse_float_initializer`, 它见 `0x` 前缀一律
//     不发初值 -> `global object '...' has a static initializer ... not
//     representable at link time` 的干净拒绝 (实测 `static const unsigned tab[]
//     = { 0x6e4u, ... }` 整 TU 被拒)。
// libcpp 实测面积 = 20893 处 / 9 个文件 (绝大多数在生成的 Unicode 表里)。
//
// 修法 (窄门控, **两处独立的基数盲点**):
//   1) `is_float_number` 先分流基数 —— 十六进制一侧只认 `.` 与 `p`/`P` 为浮点记号,
//      且剥后缀时只剥 `u`/`l` (`f`/`F` 在十六进制里是数字, 剥掉就把 `0xFF` 弄成
//      `0x`); 十进制一侧的判据**逐字不变**, 所以第 9 节的 `1e3` / `.5` / `1.5f` /
//      `3.` 四个对照必须仍是浮点。
//   2) `absorb_truncated_exponent` (为修复词法把 `1.0e-05f` 切成三段而加的接回)
//      原本也只看「以 e/E 结尾」—— `0x1e` 同样以 `e` 结尾, 于是 `0x1e + 3` 被粘成
//      单个 token `0x1e+3`, 再被 `parse_int_text` 的 `unwrap_or(0)` **静默得 0**。
//      这一半是**本站夹具的第 8/10 节实测抓出来的** (当时 `loop=0` / `mix=0`),
//      且只在第 1 半修好后才暴露 —— 之前整个字面量已被当浮点, 轮不到接回。
//      现按基数分流: 十六进制一侧一律不接回, 十进制侧接回行为由单测钉住。
// 第 8 节 (`0x1e + 3` 作循环上界) 与第 10 节 (`0x1e + 0.5`) 就是第 2 处的复现。
//
// 已知**未修**的相邻形状 (刻意不写进本夹具, 免得把错值钉成期望值): 十六进制浮点
// `0x1p2` 的取值仍错 (得 0.0 / g++ 4.0, 浮点文本解析不认 `0x`), 带 `'` 分隔符的
// 十六进制 `0x1'e8` 仍折成 0, 以及超出 i64 的十六进制常量。
#include <stdio.h>

// 真实形状: `generated_cpp_wcwidth.h` 的 `static const cppchar_t wcwidth_range_ends[]`
// 与 `printable-chars.inc` 的表 —— 原先整 TU 在「静态初值不可表示」上被干净拒绝。
static const unsigned int range_ends[] = { 0x2ffu, 0x6e4u, 0x1e8u, 0xdeadu, 0x5beu };
static const unsigned int single_scalar = 0x6e4u;

// 真实形状: `charset.cc` 里对 UCN 取值做的 switch, case 标签都是含 e 的十六进制。
static int classify (unsigned int ucn)
{
    switch (ucn)
    {
        case 0x004eu:
            return 1;
        case 0x1ffeu:
            return 2;
        case 0xdeadbeefu:
            return 3;
        default:
            return 0;
    }
}

// 枚举显式值同形 (误判时这里也是浮点文本)。
enum phase
{
    PH_NONE = 0x0eu,
    PH_HEX = 0x1e8u
};

int main ()
{
    // 1) 局部标量: 误判的直接后果就是这三个全变 0。
    int a = 0x004e;
    int b = 0x1e8;
    int c = 0xFFE;
    printf ("local=%d %d %d\n", a, b, c);

    // 2) 大写 `E` 同形 + 无符号/长后缀 (类型推定 [lex.icon]/6 不能因为改判据而漂)。
    unsigned int d = 0xDEADBEEF;
    unsigned long e = 0x1eUL;
    unsigned long long f = 0xdeadbeefULL;
    printf ("suffix=%u %lu %llu\n", d, e, f);

    // 3) 全局表元素与全局标量 (修复前这两个声明就让整 TU 干净拒绝)。
    printf ("global=%u %u %u %u %u scalar=%u\n",
            range_ends[0], range_ends[1], range_ends[2], range_ends[3], range_ends[4],
            single_scalar);

    // 4) case 标签: charset 的首错形状。若标签被当浮点, 这条语句根本编不过。
    printf ("case=%d %d %d %d\n",
            classify (0x004e), classify (0x1ffe), classify (0xdeadbeef), classify (0x2b));

    // 5) 算术/移位语境: 误判把操作数变成 0.0, 结果会一起塌成 0。
    printf ("arith=%d %d\n", 1 << 0x0e, 0x1e * 2);

    // 6) 数组维度也用含 e 的十六进制 (维度走同一条常量折叠)。
    int arr[0x1e];
    arr[0] = 0x1e;
    printf ("dim=%d arr0=%d\n", (int) (sizeof arr / sizeof arr[0]), arr[0]);

    // 7) 枚举显式值。
    printf ("enum=%d %d\n", (int) PH_NONE, (int) PH_HEX);

    // 8) 循环条件/边界里的十六进制 (静默错值最容易在这里被读出来)。
    int sum = 0;
    for (int k = 0x1e; k < 0x1e + 3; k++)
        sum += k;
    printf ("loop=%d\n", sum);

    // 9) 反向对照: 十进制浮点判据**没动**, 这四个必须仍是浮点值。
    double g = 1e3;
    double h = .5;
    float i = 1.5f;
    double j = 3.;
    printf ("decimal_floats=%f %f %f %f\n", g, h, (double) i, j);

    // 10) 混合语境: 十六进制整数与浮点同时出现时两侧各归各的类。
    double mix = 0x1e + 0.5;
    printf ("mix=%f\n", mix);

    return 0;
}
