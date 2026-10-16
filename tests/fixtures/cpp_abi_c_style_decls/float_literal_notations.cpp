// 浮点字面量记法的**单一真源**回归护栏: 十进制 / 十六进制 ([lex.fcon]) / 省略整数
// 部分 / C++14 数字分隔符 / 类型后缀, 全部收在 const_text::float_literal_value* 一份
// 解码里。历史上各调用点各写一份, 漏掉的一侧表现为「不报错, 给你一个 0」(D61)。
// 期望值以 g++ 实测为准。
//
// 全局初值与局部语境曾走**不同的**解码器 (同一字面量在一侧算对、另一侧被拒或给 0),
// 所以两种语境都定住。
//
// 不做 `(double)` 显式促升直接 `printf("%g", hex_f)` —— 变参槽的默认促升本身
// 是 D67 (修复前实测 g++ 2.5 / dcc 5.31535e-315), 与本站的「字面量解码」是两件
// 事; 现在两者都在本站钉住: 解码错会给错值, 不促升也会给错值, 而只有两个都对
// 才能与 g++ 逐行一致。
#include <cstdio>

static const float kGlobalHex = 0x1p2f;    // 4
static const double kGlobalSep = 1'000.25; // 1000.25 (曾在全局初值上"解不出")

int main() {
  float hex_f = 0x1p3f;        // 十六进制浮点 + f 后缀: g++ 8
  float sep_f = 1'000.5f;      // C++14 数字分隔符: g++ 1000.5
  double lead_dot = .5e-1;     // 省略整数部分 (D51): g++ 0.05
  double hex_d = 0x1.8p1;      // g++ 3
  long double hex_ld = 0x1p3L; // g++ 8 (80 位一侧, 不经 f64 中转)
  printf("hex_f=%g sep_f=%g lead_dot=%g hex_d=%g\n", hex_f, sep_f, lead_dot, hex_d);
  printf("hex_ld=%.4Lf kGlobalHex=%g kGlobalSep=%g\n", hex_ld, kGlobalHex, kGlobalSep);
  // 参与运算: 错值在这里会被放大成可观察的整数
  printf("scaled=%d scaled_sep=%d\n", (int)(hex_f * 100.0f), (int)sep_f);
  return 0;
}
