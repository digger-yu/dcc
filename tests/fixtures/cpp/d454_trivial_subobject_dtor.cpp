// D454: 平凡可析构的子对象**没有析构实体** (sema 只在类确有 needs_destruction 时合成
// 隐式析构)。析构体收尾若无条件为每个类类型子对象发一次 `<class>_dtor_base` 调用,
// 产出的就是一枚链接期 undefined reference —— 修前本文件 `nm` 读 `U Triv_dtor_base`。
// 读数取在「序列逐位相同」而不是「编得过」: 只跳过该跳过的, 有实体的必须照旧被调。
int seq[8];
int n = 0;
void rec(int id) { seq[n++] = id; }

struct Triv { int k; char c; };                 // 平凡: 无析构实体
struct Base { ~Base() { rec(1); } };            // 有实体: 基类子对象
struct HasD { ~HasD() { rec(2); } };            // 有实体: 非静态数据成员

struct Der : Base {
    Triv t;
    HasD h;
    ~Der() { rec(3); }
};

Der g;                                          // 文件作用域对象: 收尾走同一条路

int main() {
    {
        Der loc;
    }
    // 销毁顺序 = 本类体 → 非静态成员逆序 (h, 再跳过平凡的 t) → 直接基类逆序
    int order_ok = (n == 3 && seq[0] == 3 && seq[1] == 2 && seq[2] == 1);
    return order_ok ? 0 : 1;
}
