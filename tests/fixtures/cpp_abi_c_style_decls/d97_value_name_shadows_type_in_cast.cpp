// D97: C++ 前置声明注入的类型名被同名**值名**（形参 / 局部）遮蔽时，普通查名必须
// 得到值名而不是类型名（[basic.scope.hiding]/3）。
//
// 真实现场是 libcpp `cpplib.h` 的
//     extern "C" { struct op; ... }
// 在 namespace scope 注入了类型名 `op`；而 `macro.cc` 的
//     builtin_has_include (cpp_reader *pfile, cpp_hashnode *op, bool has_next) { … NODE_NAME (op) … }
// 用形参名 `op` 遮蔽了它。`NODE_NAME (op)` 展开成 `(((&(op)->ident))->str)`，其中的
// `(op)` 是「括号表达式」而非「转换到类型 `op`」。
//
// dcc parser 的类型↔表达式消歧咽喉 `is_known_type_name` 原本查一张**全 TU 扁平**
// `type_names` 集（无作用域遮蔽），于是 `op` 恒被判成类型名，cast 消歧把 `(op)` 当成
// 转换到类型 `op`，`->` 处报 `Unsupported("expression")`，整条语句降级 OpaqueStmt
// （静默丢代码，不是编不过）。
//
// 单一真源修法：解析函数体时维护一层「已进入作用域的值名」栈（形参 + 已声明局部，
// 局部从**声明点之后**生效，保持 `int x = x;` 语义），`is_known_type_name` 命中遮蔽
// 即返回 false。
//
// 本夹具把两个方向都钉死，与 g++ 逐值一致：
//   A: 形参 `op` 遮蔽类型名 `op` —— `(&(op)->ident)->str` 走成员访问（非 cast），
//      以及遮蔽名之下 `&&` / `||` 短路条件仍正确求值。
//   B: 反护栏 —— 在**无遮蔽**的作用域里裸 `op` 仍是类型名，可作声明类型与 `sizeof`
//      目标；若把遮蔽层做得过宽（全局把 `op` 踢出类型名），B 会编不过 / 值错。
#include <cstdio>

struct op; // 前置声明：在 namespace scope 注入类型名 op（对应 extern "C" { struct op; }）

struct ht_identifier {
    const char *str;
};
struct hashnode {
    ht_identifier ident;
    int type;
};

// A: 形参名 `op` 遮蔽类型名 `op`。`(op)->ident` 必须是括号表达式（取成员），
// 不能被消歧成「转换到类型 op」。这正是 libcpp NODE_NAME(op) 展开的形状。
const char *node_name(hashnode *op) {
    return ((&(op)->ident))->str;
}

// A: 遮蔽名之下，条件里的 `&&` / `||` 短路求值仍按值走（`op` 是变量不是类型）。
bool is_key(hashnode *op, bool has_next) {
    return (op->type == 2 && has_next) || op->type == 3;
}

// 现在给出 op 的完整定义（与前置声明同一类型），使 B 的裸 `op` 类型用法可用。
struct op {
    int payload;
};

// B: 反护栏。此处没有同名值名遮蔽，裸 `op` 仍是类型名：作指针声明类型、作 `sizeof`
// 目标。若遮蔽层错误地做成全 TU 摘除，`op *p` / `sizeof(op)` 会退化成「op 不是类型」。
int use_as_type(int v) {
    op *p = nullptr;
    (void)p;
    return v + (int)sizeof(op); // sizeof(struct op) == sizeof(int) == 4
}

int main() {
    hashnode n;
    n.ident.str = "NODE";
    n.type = 3;
    hashnode m;
    m.ident.str = "OTHER";
    m.type = 1;
    // A: 成员访问（遮蔽名）+ 短路条件。is_key(&n,true)=n.type==3→true(1)；
    //    is_key(&m,false)=(1==2&&false)||1==3 → false(0)。
    printf("A %s %d %d\n", node_name(&n), (int)is_key(&n, true), (int)is_key(&m, false));
    // B: 裸类型名用法。use_as_type(7) = 7 + 4 = 11。
    printf("B type-use %d\n", use_as_type(7));
    return 0;
}
