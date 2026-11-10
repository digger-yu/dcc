// D419 限定类型拼写在「字符串 → 类型」那一处也要认 —— `new` 的类型-id 与 `enum` 的底层
// 类型文本是这张表的两个消费点，而它们过去只有非限定那一臂（`lookup_unqualified`）。
//
// 修前实测（/tmp/d419q.sh）：
//   * `new ns::T` / `new ns::T()` / `new ns::T(7)` / `new ns::T[2]` / `new (buf) ns::T(4)`
//     全部 `unknown type name: ns`（g++ 五形全收），而**同一份名字的声明形**
//     `ns::T t;`、`ns::T* p = 0`、`sizeof(ns::T)` 三形一字不差地过 ——
//     差的是走哪条路：声明位的拼写是结构化 `MangleType` + `convert_type`，
//     `CppExpr::New(String, ..)` 把拼写**原样**当字符串递给 sema。
//   * `enum class E : ns::u8 { A = 200 }` 两侧都**收**，而 `sizeof(E)` 是
//     **dcc 4 / g++ 1** —— `enum_underlying_type` 把「这条文本解析不出来」咽下并
//     落 [dcl.enum] 的默认 `int`，于是一枚 ABI 尺寸错值静默进 `.o`（红线）。
//
// 本站把限定臂接到唯一的那份逐段走法上（[`Sema::walk_type_path`]，与类外成员定义的
// `resolve_class_path` 共用），**不**用「剥到末段按短名查表」那种兜底：两枚同名不同
// 空间的类（`ns::T` / `other::T`）按短名查会认成表里排第一的那枚，于是 `p->v` 读到
// 另一个类的字段 —— 静默错值比拒绝更坏。这一形在本站**没有**夹具格可放，因为实测
// **声明位也一样坏**（`ns::T a; other::T b; b.w` 报 `member 'w' not found`），
// 根在扁平化名表而不是这条拼写路 —— 按实测另登 `D421`。
//
// 反向件（`ns::Missing` 那一形必须两侧同拒）不放进本夹具 —— 夹具按口径必须编得过；
// 它在集成件 `cpp_qualified_new_type_id_matches_gcc_on_every_form` 的那张拒绝表里。
//
// 本站**不放**这两族，因为它们各有自己的根：
//   * `ns::T` 与 `other::T` 同名不同空间各一枚 —— `D421`：实测**连声明形都坏**
//     （`ns::T a; other::T b; b.w` 报 `member 'w' not found`，与本站的 `new` 臂无关），
//     根在扁平化名表把两条拼写认成同一枚类。
//   * `new Box<int>(7)` —— `D422`：本站的 parser 臂已经把 `Box<int>` 这枚**完整拼写**
//     交了下来（修前只取到 `Box`），而「字符串 → 类型」那处还没有 template-id 那一臂；
//     实测**声明形同坏**（`Box<int> b(6);` 同报 `unknown type name: Box<int>`）。
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace ns {
struct T { int v; T() : v(1) {} T(int x) : v(x) {} };
typedef unsigned char u8;
struct Inner { int k; };
} // namespace ns
struct GlobT { int g; GlobT() : g(3) {} };            // 非限定那一臂的回归件

enum class E : ns::u8 { A = 200 };                   // 别名作底层类型：尺寸必须是 1

int main() {
    // 堆涂污：让「分配回来的存储没被写」这一族露成垃圾而不是侥幸的 0。
    void* keep[48];
    for (int i = 0; i < 48; ++i) { keep[i] = malloc(48); memset(keep[i], 0x5A, 48); }
    for (int i = 0; i < 48; ++i) free(keep[i]);

    ns::T* a = new ns::T();         printf("A %d\n", a->v);              fflush(stdout);
    ns::T* b = new ns::T(7);        printf("B %d\n", b->v);              fflush(stdout);
    printf("C %zu %d\n", sizeof(E), (int)E::A);     fflush(stdout);
    ns::T* e = new ns::T[2];        e[0].v = 4; e[1].v = 5;
                                    printf("E %d %d\n", e[0].v, e[1].v); fflush(stdout);
    GlobT* f = new GlobT();         printf("F %d\n", f->g);              fflush(stdout);
    ns::Inner* g = new ns::Inner(); g->k = 9;       printf("G %d\n", g->k); fflush(stdout);
    ns::T t(5);                     printf("H %d %zu\n", t.v, sizeof(ns::T)); fflush(stdout);
    unsigned long* i = new unsigned long[2];        i[0] = 3; i[1] = 4;
                                    printf("I %lu %lu\n", i[0], i[1]);   fflush(stdout);
    char* j = new char[3];          j[0] = 1; j[2] = 2;
                                    printf("J %d %d\n", j[0], j[2]);     fflush(stdout);

    delete a; delete b; delete[] e; delete f; delete g; delete[] i; delete[] j;
    return 0;
}

