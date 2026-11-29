// D384: 块作用域 static 类对象的初始化式必须**选构造** —— `= 标量` 走转换构造,
// 无初始化式走默认构造, 括号 / 花括号形是直接初始化。四种形各一枚 static,
// 每枚只构造一次 (一次性初始化), 返回 bad 计数供 dcc / g++ 逐值对照。
int n = 0;
struct S { int v; S(int x):v(x*7){ n += 1; } };
struct T { int v; T():v(1){ n += 1; } T(int x):v(x*10){ n += 1; } };
struct D { int v; D():v(9){ n += 1; } };

int fa(){ static S s = 6; return s.v; }
int fb(){ static T t = 7; return t.v; }
int fc(){ static D d;  return d.v; }
int fd(){ static S s(6); return s.v; }
int fe(){ static S s{6}; return s.v; }

int main(){
    int bad = 0;
    if (fa() != 42) bad++;
    if (fb() != 70) bad++;
    if (fc() != 9) bad++;
    if (fd() != 42) bad++;
    if (fe() != 42) bad++;
    if (n != 5) bad++;
    // 第二次进函数: 对象已构造, 不得再跑构造函数。
    if (fa() != 42) bad++;
    if (fb() != 70) bad++;
    if (n != 5) bad++;
    return bad;
}
