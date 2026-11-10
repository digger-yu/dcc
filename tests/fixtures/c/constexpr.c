// C23 constexpr 对象（M15）：🔴 `D958` 站按宿主重钉 —— 从前这枚夹具是 `constexpr` 函数，
// 宿主 `gcc -std=gnu23` 交 `‘constexpr’ requires an initialized data declaration` 不落产物。
constexpr int square_v = 25;

int main(void) {
    return square_v == 25 ? 0 : 1;
}
