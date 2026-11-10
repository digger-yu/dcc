// D64: 整数的**源拼写**是类型身份的一部分 ([basic.fundamental]/2)。
// LP64 上 `long` 与 `long long` 同宽, `char` 与 `signed char` 同宽,
// 但它们是不同类型 —— 十枚重载必须得到十枚不同符号, 且调用点按实参的
// 声明类型精确落位。任一枚折到邻居上, 返回值就会读错。

int f(char) { return 1; }
int f(signed char) { return 2; }
int f(unsigned char) { return 3; }
int f(bool) { return 4; }
int f(char *) { return 5; }
int f(signed char *) { return 6; }
int f(long) { return 7; }
int f(long long) { return 8; }
int f(unsigned long) { return 9; }
int f(unsigned long long) { return 10; }

int main() {
    char c = 0;
    signed char sc = 0;
    unsigned char uc = 0;
    char cbuf[1] = {0};
    signed char sbuf[1] = {0};
    char *cp = cbuf;
    signed char *scp = sbuf;
    long l = 0;
    long long ll = 0;
    unsigned long ul = 0;
    unsigned long long ull = 0;

    if (f(c) != 1) return 1;
    if (f(sc) != 2) return 2;
    if (f(uc) != 3) return 3;
    if (f(true) != 4) return 4;
    if (f(cp) != 5) return 5;
    if (f(scp) != 6) return 6;
    if (f(l) != 7) return 7;
    if (f(ll) != 8) return 8;
    if (f(ul) != 9) return 9;
    if (f(ull) != 10) return 10;
    return 0;
}
