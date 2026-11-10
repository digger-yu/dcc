// D362: 类的 **static 数据成员**是静态存储实体, 不是子对象字段。
//
// 起点是 `D351` 站写夹具时照出的那一形 (`field 'o' not in layout of class N`),
// `D360` 站把它量成一张 10 格矩阵, 实测三格是**静默错值** (`return m + o` 交出 `m+m`)、
// 两格是编译器内部错、五格是硬错。根因是同一句 [class.static.data]/2 在使用侧被写了
// 三份、只补了一份:
//   * `Member` 臂 (`E1.name`) 早就有「static ⇒ 静态实体」的出口 (D199);
//   * `Ident` 臂 (成员体里的裸名 `o`) 没有 ⇒ 无条件 `this->field`;
//   * 限定名臂 (`C::m`) 只认「能折成编译期常量」的那一半。
// 三处判据现在共用同一份 (`Sema::static_field_entity_is_routable`)。
//
// 名字侧另一半: 使用点要的符号名与类外定义发出的必须同一拼写
// (`lower_ir::static_data_member_symbol` = `<class>_<member>`, 与 `member_func_symbol`
// 同一条约定)。拼错一枚的后果不是链接失败而是**静默**: codegen 对「全局表里查不到的
// 名字」的旧兜底是替引用者凭空分配一枚本地栈槽 (登记为 `D368`) —— 所以本夹具除了值,
// 还由 `cpp_lang.rs` 钉「产物里真的有指向定义符号的重定位」。
//
// 形状约束: 每一格**只在一个完整语句里**求值一次。`printf("%d %d", f(), g())` 的
// 求值次序是实现定义的 (g++ 从右往左), 本站曾因此把「未指定的次序」误当成缺陷读数。
//
// 口径边界 (本站**不**放宽的): 类模板实例的静态数据成员仍必须硬错 —— 它的实体从来
// 不被单态化发射, 路由过去就是把响错换成静默错值 (实测 `bag<real>::bump()` 里
// `count += 1` 会交出 24 而 g++ 是 9)。那一半登记为 `D369`。
#include <cstdio>

struct owner {
  static int o;      // 只读格用, 全程不改
  static int w;      // 写侧格用
  int m;
  int mf_read() { return o; }                  // 裸名读 (修前: 静默读邻居字段)
  int mf_write() { w += 1; return w; }         // 裸名写 (修前: 内部错 not in layout)
  int mf_qual() { return owner::o; }           // 成员体内的限定名
  static int sf_read() { return o; }           // 静态成员函数体里的裸名 (修前: 内部错 this…)
  static int sf_qual() { return owner::o; }    // 静态成员函数体里的限定名
  int f_ofdef();                               // 类外定义的成员体
};

int owner::f_ofdef() { return o; }             // 类外定义里的裸名
int owner::o = 41;
int owner::w = 41;

// 命名空间里的类: 链接名要带上「类符号自己的链接名」那一层前缀。
namespace ns {
struct inner {
  static int q;
  static int get() { return q; }
};
int inner::q = 5;
}  // namespace ns

static int free_read(void) {
  owner a;
  a.m = 1;
  return owner::o + a.m;                       // 自由函数视角 (修前: 'o' is not a value)
}

static int addr_write(void) {
  int *p = &owner::w;                          // 取静态成员实体的地址 (修前: 同上)
  *p = 8;
  return *p;
}

// 台账登记的原始那一形: **类类型**的静态数据成员。它比标量多一件事 —— 静态成员
// 不是子对象字段 ([class.mem]/7), 所以包围类绝不能因为它「需要构造」就把它排进
// 自己的构造初始化序列 (修前: `internal error: member 'p' not found in class N`,
// 出处是 `class_field_symbols` 这条枚举没按 `is_static` 排除)。
//
// 这一族只在 `-O0` 交叉验证 (cpp_abi 那条脚本的口径)。`-O2/-O3` 会撞
// `.init_array` 引用了从未发射的 `__dcc_global_init_<对象>` —— 实测**一枚普通的
// 命名作用域类对象** (`payload g_p;`) 在 `-O2` 同样如此, 与静态成员无关,
// 是台账 `D366` 那一条的范围 (命名作用域动态初值的发射), 不是本条的判据。
struct payload {
  int x;
  payload() : x(3) {}
  int get() const { return x; }
};

class holder {
 public:
  static payload p;
  static payload *addr();                      // 类外定义里 `return &p;` = 登记的原形
  static int read();                           // 类外定义里 `return p.get();`
  int member_read() { return p.get(); }        // 成员体内的裸名 + 类类型
};

payload *holder::addr() { return &p; }
int holder::read() { return p.get(); }
payload holder::p;

int main() {
  owner a;
  a.m = 1;
  printf("MF_READ %d\n", a.mf_read());
  printf("MF_QUAL %d\n", a.mf_qual());
  printf("SF_READ %d\n", owner::sf_read());
  printf("SF_QUAL %d\n", owner::sf_qual());
  printf("OFDEF %d\n", a.f_ofdef());
  printf("FREE_READ %d\n", free_read());
  // 对象点号访问静态成员 (修前: 静默 2, 连警告都没有)
  int obj_dot = a.o + a.m;
  printf("OBJ_DOT %d\n", obj_dot);
  // 裸名写 (修前: 内部错)
  int mw = a.mf_write();
  int mw2 = owner::w;
  printf("MF_WRITE %d %d\n", mw, mw2);
  // 对象点号写 (修前: assignment to lvalue kind "Global")
  a.o = 7;
  int wo = owner::o;
  int wo_a = a.o;
  printf("WRITE_OBJ %d %d\n", wo, wo_a);
  int aw = addr_write();
  int aw_now = owner::w;
  printf("ADDR %d %d\n", aw, aw_now);
  int ns_get = ns::inner::get();
  int ns_direct = ns::inner::q;
  printf("NS %d %d\n", ns_get, ns_direct);
  // 类类型的静态成员: 定义即构造, 三种使用位点读到的必须是同一块存储。
  holder h;
  int h_addr = holder::addr()->get();
  int h_read = holder::read();
  int h_member = h.member_read();
  printf("PAYLOAD %d %d %d\n", h_addr, h_read, h_member);
  int h_dot = holder::p.x;
  printf("PAYLOAD_DOT %d\n", h_dot);
  return 0;
}
