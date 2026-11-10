// tests/fixtures/c/c23_constexpr_static.c
// C23 `constexpr` 与 `static` 组合（🔴 `D958` 站按宿主重钉：从前写的是 `constexpr` 函数 ⇒ 宿主拒；
// 换成宿主收的对象形，两序都测 —— `static constexpr` 与 `constexpr static`）。

static constexpr int triple_v = 21;
constexpr static int quad_v = 20;

int main(void) {
    return (triple_v == 21 && quad_v == 20) ? 0 : 1;
}
