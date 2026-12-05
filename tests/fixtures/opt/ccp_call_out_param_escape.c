/* bit_ccp: 声明初始化器里把局部地址交给 opaque call，必须让常量事实失效。
 *
 * 退化版本（dcc -O1+，`alterRtrimConstraint` 的真实形状）：`int t = 0` 之后
 * `int n = (int)f(..., &t);` 里的 `&t` 没被 `invalidate_assigned` 看见，
 * `if (t == 186) break;` 于是被折成恒假并删掉；`f` 在字符串结尾返回
 * `n=0, t=TK_ILLEGAL`，循环就此原地打转。SQLite 3.54.0 的
 * `test/altercons2.test` 用例 1.1.2 因此永久挂死。
 *
 * `iters` 守卫把挂死变成可断言的错误返回值，四档都须与 gcc 同值（退出码 0）。
 */
long ccp_sink(const unsigned char *z, int *t) {
  if (*z == 0) {
    *t = 186;
    return 0;
  }
  *t = 65;
  return 1;
}

/* volatile 函数指针：挡住内联，保证 CCCP 看到的是一次 opaque call。 */
long (*volatile ccp_fp)(const unsigned char *, int *) = ccp_sink;

static int token_len(const unsigned char *z) {
  int iOff = 0;
  int iEnd = 0;
  int iters = 0;
  while (1) {
    int t = 0;
    int n = (int)ccp_fp(z + iOff, &t);
    if (t == 186) break;
    if (t != 184 && (t != 185 || z[iOff] != '-')) iEnd = iOff + n;
    iOff += n;
    if (++iters > 8) return -1;
  }
  return iEnd;
}

int main(void) {
  if (token_len((const unsigned char *)"abc") != 3) return 1;
  if (token_len((const unsigned char *)"") != 0) return 2;
  return 0;
}
