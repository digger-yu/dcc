// D455: `return e;` 与「块内自动存储期对象的析构」的先后 —— [stmt.return]/3 +
// [basic.stc.auto]: 返回表达式先求值 (按返回类型初始化结果对象), 然后才销毁自动存储期
// 对象, 最后转移控制。dcc 旧写法两头都错, 且都是**静默错值**:
//   ① 表达式无副作用 ⇒ 析构排在 Return 之前 ⇒ 取值落在析构之后 (`return n` 读到 1 而非 0);
//   ② 表达式有副作用 ⇒ 干脆不排, 析构留在块末、落在终止符之后的死代码里 ⇒ 一次都不跑。
// 读数取在两半各一枚 + 一枚「析构必须恰好跑一次」的反探针, 全部与 g++ 逐值互校。
int n = 0;
int copies = 0;

struct D { ~D() { ++n; } };

struct Cnt {
    int v;
    Cnt() : v(3) {}
    Cnt(const Cnt& o) { v = o.v; ++copies; }
};

int g() { return 7; }

// ① 无副作用的返回表达式: g++ 先算返回值 (0) 再销毁 d。
int f_scalar() { D d; return n; }
// ② 有副作用的返回表达式: g++ 先跑 g() 与销毁 d, 两处各自可见。
int f_call() { D d; return g(); }
// ③ 按值返回类对象 + 块内要销毁的对象: 值必须在销毁之前物化好。
Cnt f_class() { D d; return Cnt(); }
// ④ 返回引用: 取的是地址, 不是对象内容 —— 这条门控不许把它改成按值拷贝。
int gv = 5;
int& f_ref() { D d; return gv; }

int main() {
    int r1 = f_scalar();   // g++ 实测: 0 (先取 n, 后销毁 d)
    int r2 = f_call();     // g++ 实测: 7
    int after_call = n;    // g++ 实测: 2 —— f_scalar 与 f_call 各销毁一次, 一次都不许多
    Cnt c = f_class();     // g++ 实测: v=3 (值在销毁之前物化好)
    int& rr = f_ref();     // 引用返回: 必须仍绑到 gv 本体, 不许被物化成临时槽
    rr = 11;               // 写穿透 —— 返回临时槽地址的修法在这里红 (g++: gv 变 11)
    int after_class = n;   // g++ 实测: 4 = ①②③④ 各**恰好**一次 (双重发射会读成 6/8)
    return (r1 == 0 && r2 == 7 && after_call == 2 && c.v == 3 && gv == 11 &&
            after_class == 4)
        ? 0
        : 1;
}
