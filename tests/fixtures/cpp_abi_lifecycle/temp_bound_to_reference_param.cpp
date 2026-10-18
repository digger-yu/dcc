// D289 交叉验证: 绑定到**引用形参**的类临时量必须在调用方栈上物化, 传过去的是
// 它的地址, 而且活到全表达式结束 ([dcl.init.ref]/5 + [class.temporary]/6)。
//
// 原生后端以前在 `lower_call_arg` 里对「形参是引用、实参是类类型右值」这一形
// 直接 `lower_expr` 交回按值路径 (注释写着「类类型临时量要跑拷贝构造, 不在此
// 跨界」), 于是指针槽里装的是对象的头几个字节 —— 被调函数一解引用就段错误
// (`/tmp/d287/t1.cpp` 一族)。观察值全部由 printf 打出, 与 g++ 逐行对比:
// 传错形状时这里不是少一行, 而是整个程序跑不到 printf (实测旧二进制在第 1 行
// 之前 SIGSEGV)。
//
// 同一支路上另外三条 (6/7/8) 是本站把判据上收到 `ref_init_form` 之后一并钉住的:
// 「按节点形态分拨」漏掉的不是类右值一条, 而是**引用型表达式** (7) 与**派生右值
// 绑基类引用** (6) 两族; 8 号钉住「需要转换时临时量按所指类型开」——
// 反过来旧二进制在 6 号形状 (`read_z (mkd ())`) 上也是 rc=139 (见 /tmp/d289/a1)。
#include <cstdio>

struct pair_ {
  int v;
  int w;
};

static int sum(const pair_ &a) { return a.v + a.w; }

// 形参只读取一个字段: 传值 (4 字节当指针用) 与传地址在这里必然分叉。
static int first_of(const pair_ &a) { return a.v; }

static pair_ make(int k) {
  pair_ p;
  p.v = k;
  p.w = 10 * k;
  return p;
}

// 6) 派生类右值绑基类引用: 物化的是**派生对象本体**, 引用指向它的基类子对象
//    ([dcl.init.ref]/5)。临时量按所指 (基类) 宽度开就是把派生对象截断存 —— 静默错值。
struct base_ {
  int z;
};
struct der_ : base_ {
  int w;
};
static int read_z(const base_ &b) { return b.z; }
static int read_dw(const der_ &d) { return d.w; }
static der_ mkd() {
  der_ d;
  d.z = 11;
  d.w = 22;
  return d;
}

// 7) 实参**本身就是引用型表达式** (返回引用的调用、到引用的 cast): 它已经是别名,
//    绑的是它持有的那个地址, 不得再物化一个新临时量 (那样 8 号写入看不到别名对象)。
static pair_ gp = {77, 88};
static pair_ &gref() { return gp; }
static pair_ &alias_of(pair_ &p) { return p; }

// 8) 需要转换的右值 (`int` 字面量绑 `const long &`): 临时量的类型是**所指类型**,
//    不是实参类型 —— 按 4 字节开槽再按 8 字节读会读到栈上垃圾。
static long wide(const long &v) { return v * 2; }

// 9) 带**用户拷贝构造**的类作右值实参: 观察拷贝计数。g++ 15 在 `-std=c++14` 与
//    `-std=c++17` 下都给 `5 0` —— 返回对象本身就是那个临时量, 绑定不再另走一次拷贝
//    构造。这条牙钉住「本站物化的是**那个已有的**临时量, 不额外造第二份」。
int copies = 0;
struct Q {
  int a;
  Q(int x) : a(x) {}
  Q(const Q &o) : a(o.a + 1000) { copies++; }
};
static int read_qa(const Q &q) { return q.a; }
static Q mqq(int k) { return Q(k); }

// 10) §0.3 **D130** 登记的原实现场 (`.work_tmp/d116/m9_nested_return.cpp`):
//     链式「返回引用的结果再作按引用实参」+ 用该结果初始化一个对象。
static pair_ copy_ref(const pair_ &o) { return o; }

int main() {
  // 1) 聚合初始化的类临时量
  printf("agg=%d\n", sum(pair_{40, 2}));
  // 2) 按值返回的函数结果绑定到引用形参
  printf("fn=%d\n", sum(make(3)));
  // 3) 嵌套: 临时量作实参再喂给另一个按引用收的形参
  printf("first=%d\n", first_of(make(7)));
  // 4) 同一表达式里两个临时量, 各自的槽不能互相踩
  printf("two=%d\n", sum(pair_{1, 2}) + sum(pair_{100, 200}));
  // 5) 具名左值那条路必须照旧 (它一直是对的, 别让修复退回去)
  pair_ q;
  q.v = 5;
  q.w = 6;
  printf("named=%d\n", sum(q));
  // 6) 派生右值绑基类引用
  printf("derived=%d %d\n", read_z(mkd()), read_dw(mkd()));
  // 7) 引用型表达式作实参: 绑的是别名所指, 绝不能物化成新临时量
  printf("alias=%d\n", sum(gref()));
  q.v = 91;
  printf("alias2=%d %d\n", sum(alias_of(q)), first_of(gref()));
  // 8) 需转换的标量右值
  printf("wide=%ld\n", wide(21));
  // 9) 用户拷贝构造类的右值实参
  printf("qcopy=%d %d\n", read_qa(mqq(5)), copies);
  // 10) D130 原现场
  pair_ z = copy_ref(copy_ref(q));
  printf("chain=%d %d\n", z.v, z.w);
  return 0;
}
