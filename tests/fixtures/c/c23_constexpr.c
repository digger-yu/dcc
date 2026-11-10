// tests/fixtures/c/c23_constexpr.c
// C23 `constexpr` 对象声明（🔴 `D958` 站按宿主重钉：从前这枚夹具写的是 `constexpr` **函数**，
// 宿主 `gcc -std=gnu23` 逐枚拒 `‘constexpr’ requires an initialized data declaration`（实测
// `.work_tmp/st_d958/json_ac3_gnu23.jsonl` 的 `AC30` 原型 / `AC31` 定义）⇒ 那三枚集成测试钉的是
// 假收非法程序。判据不变（`constexpr` 的语义约束由本户答），夹具换成宿主收的合法形。

constexpr int square_v = 25;
constexpr int add_v = 7;
constexpr long long mul_v = 20000LL;
constexpr int nothing_v = 0;

int main(void) {
    return (square_v == 25 && add_v == 7 && mul_v == 20000LL && nothing_v == 0) ? 0 : 1;
}
