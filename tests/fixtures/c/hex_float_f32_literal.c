/* 回归: float 后缀的十六进制浮点字面量必须正确解析.
 *
 * 旧缺陷: Type::Float 分支直接调 Rust 的 f32::from_str, 它不接受
 * `0x...p...` 形式, 解析失败静默回落 0.0 —— 凡用 hex float 写期望值
 * 的用例全部假失败（如 gcc.dg/torture/fp-double-convert-float-1.c
 * 的 `f != 0x1.4ccccep+0f` 被比成 `f != 0`）。double/long double/
 * binary128 分支各自有 hex 通道, 只有 float 缺。
 *
 * 判据: 每个字面量的 32 位位型与 IEEE-754/gcc 一致; 用整数位型而非
 * 十进制浮点表示期望值, 避免判据自身再依赖 hex 解析。
 */
int main(void) {
  float a = 0x1.4ccccep+0f; /* 1.2999999523162842 */
  float b = 0x1.547ae2p+0f; /* 1.3300000429153442 */
  float c = 0x1p+63f;       /* 2^63 */
  float d = 0x1.8p-1f;      /* 0.75 */
  float e = -0x1.4p+2f;     /* -5.0 */
  float g = 0x1.fp+0f;      /* 1.9375 */
  float h = 0x0.000002p-126f; /* FLT_TRUE_MIN (亚正规) */
  unsigned ua = *(unsigned *)&a;
  unsigned ub = *(unsigned *)&b;
  unsigned uc = *(unsigned *)&c;
  unsigned ud = *(unsigned *)&d;
  unsigned ue = *(unsigned *)&e;
  unsigned ug = *(unsigned *)&g;
  unsigned uh = *(unsigned *)&h;

  if (ua != 0x3FA66667u)
    return 1;
  if (ub != 0x3FAA3D71u)
    return 2;
  if (uc != 0x5F000000u)
    return 3;
  if (ud != 0x3F400000u)
    return 4;
  if (ue != 0xC0A00000u)
    return 5;
  if (ug != 0x3FF80000u)
    return 6;
  if (uh != 0x00000001u)
    return 7;
  return 0;
}
