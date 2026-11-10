// D396: 数组 / 函数左值交到非引用形参前先做 [conv.array]/1 + [conv.func]/1 的
// 左值转换，重载排序看到的必须是 decay 后的指针类型。
// 每一对重载都按「错误的那一枚在前」声明：按声明序取第一枚会读错，
// 只有真的先 decay 再排序才能过。

int f(char) { return 2; }
int f(char *) { return 1; }

int g(int) { return 4; }
int g(int (*)(int)) { return 3; }

int pick(char *) { return 10; }
int pick(signed char *) { return 9; }

struct W {
    int v;
    W(char) : v(6) {}
    W(char *) : v(5) {}
    int m(char) { return 8; }
    int m(char *) { return 7; }
};

int id(int x) { return x; }

int main() {
    char buf[2] = {0, 0};
    signed char sbuf[1] = {0};

    if (f(buf) != 1) return 1;
    if (g(id) != 3) return 2;
    W w(buf);
    if (w.v != 5) return 3;
    if (w.m(buf) != 7) return 4;
    if (pick(sbuf) != 9) return 5;
    return 0;
}
