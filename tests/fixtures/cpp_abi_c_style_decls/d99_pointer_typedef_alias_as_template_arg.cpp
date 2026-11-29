// D99 交叉夹具：指针 typedef 别名 (`tree = union tree_node *`) 作模板实参。
//
// 真实形状来自 GCC `gcc/coretypes.h`：`std::pair` 的定义 (来自被 `system.h` 先拉入的
// `<utility>`) 排在 `typedef union tree_node *tree` (:97) 之前，而
// `typedef std::pair<tree, tree> tree_pair` (:384) 在 native Step 0 按**模板定义锚点**
// 合成的实例类字段里携带 `Class("tree")`；别名遍之前该 typedef 尚未登记，于是第二遍
// 处理实例字段时报 `unknown class type: tree`（曾阻塞 24/34 个 gcc generator TU）。
//
// 本夹具把「模板定义 → 指针别名 typedef → 用别名实例化并读写」这三段按同一**声明序**
// 铺开，每个观察 printf 出可回读的值，dcc 与 g++ 必须逐值一致：
//   * `first` / `second` 经模板实例字段仍各自指向正确的 `tree_node`；
//   * 两指针互异 (`distinct`)，别名没有被折成同一目标；
//   * 经别名指针写入 (`slot.first->i = 99`) 反映到原对象 (`a.i`)，证零静默错值。
#include <cstdio>

// 模板定义在最前（对应 `<utility>` 里的 `std::pair` 被 `system.h` 先拉入）。
template <typename A>
struct pair_like {
    A first;
    A second;
};

// 指针 typedef 别名在模板之后（对应 coretypes.h:97 `typedef union tree_node *tree`）。
union tree_node {
    int i;
};
typedef union tree_node *tree;

// 别名作模板实参的全局实例（对应 `tree_pair = std::pair<tree, tree>`）。
pair_like<tree> slot;

int main() {
    union tree_node a;
    union tree_node b;
    a.i = 10;
    b.i = 20;
    slot.first = &a;
    slot.second = &b;
    printf("first=%d second=%d\n", slot.first->i, slot.second->i);
    printf("distinct=%d\n", (int)(slot.first != slot.second));
    slot.first->i = 99;
    printf("mutated=%d a.i=%d\n", slot.first->i, a.i);
    return (slot.first->i == 99 && a.i == 99 && slot.second->i == 20) ? 0 : 1;
}
