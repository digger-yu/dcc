// 不参与 parity 门禁: C23 constexpr 函数尚未支持（dcc -c 报 error[E1189]），
// 路径 A 都不成立就没有基线可比 —— 与同目录 c23_constexpr.c 同一原因。
// 等 constexpr 函数落地后移回 tests/fixtures/asm/parity/ 顶层即可纳入门禁。
// C23 constexpr 函数: 仅解析, 不强制编译期求值
constexpr int square(int n) { return n * n; }

int main(void) {
    int r = square(5);
    return r == 25 ? 0 : 1;
}
