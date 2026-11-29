// D363: `explicit` 的转型函数只服务**显式**语境，而且在显式语境里也只服务
// 「返回类型逐字等于目标类型」那一格 ([class.conv.fct]/2 + [conv.bool]/1)。
//
// 本站落地前两件事都不成立: `CppDecl::OperatorFn` 没有 `is_explicit` 字段
// (`explicit` 关键词在成员分发里被当普通说明符剥离即遗忘)，候选表看不出这枚转型函数
// 是不是显式的。后果是**双向**的:
//  * 比 gcc 宽 —— `int p = h;` (h 只有 `explicit operator int`) g++ 拒、dcc rc=0;
//  * 比 gcc 窄 —— `static_cast<long>(m)` 明明该调 `explicit operator long`，
//    dcc 的 `static_cast` 臂根本不问转型函数，交出的是**对象自己的地址**
//    (实测 `V 140730036326072` 那种数量级)。
// 所以本夹具两半都收: 每一格既比**值**、也由 `CALLS` 那一列钉住「调用真发生了、
// 而且发生的是**这一枚**转型函数」(只比值会把「选了另一枚恰好同值」读成通过)。
//
// 口径边界 (不属本条轴，混进来会让门禁红在无关轴上):
//  * 标量的**直接初始化** `long x(m);` / `long x{m};` —— parser 在声明器尾巴上把
//    单实参的 paren/brace 形式摊成裸初始化式 (src/cpp/parser.rs:23607 与
//    `list_init_expr`)，「这次初始化是直接还是拷贝」那位在到达 sema 之前就已丢失，
//    属声明建模站，登记为 `D371`;
//  * `explicit` **构造函数**在拷贝初始化里不得参与，以及非显式的转换构造函数从不被
//    调用 —— 同一句标准的构造半边，`D372` 已落地，读数与夹具在
//    `d372_converting_constructor_is_called.cpp` 与
//    `cpp_converting_constructor_call_and_copy_init_rejections`;
//  * 按值 `const` 形参的顶层 cv (`const Mixed m` 这类) 属 `D364`;
//  * 目标是引用属 `D350`，目标也是类属构造函数候选轴。
#include <cstdio>

static int g_calls = 0;

// ---- 1. 隐式与显式成对: 语境决定哪一枚进候选 ----
class Mixed {
 public:
  operator int() const {
    g_calls += 1;
    return 1;
  }
  explicit operator long() const {
    g_calls += 1;
    return 2;
  }
};

// ---- 2. safe-bool 惯用形: 真值语境里显式 operator bool 赢过隐式 operator int ----
// operator int 故意交 0: 选错那一枚的条件是假，选对了才是真 —— 值本身就是分辨器。
class SafeBool {
 public:
  operator int() const {
    g_calls += 1;
    return 0;
  }
  explicit operator bool() const {
    g_calls += 1;
    return true;
  }
};

// ---- 3. 只有显式转型函数: 只能出现在显式语境 ----
class OnlyExplicit {
 public:
  explicit operator int() const {
    g_calls += 1;
    return 7;
  }
  explicit operator long() const {
    g_calls += 1;
    return 8;
  }
};

// ---- 4. 显式转型函数的 cv 成对 ([over.match.funcs]/4 不许丢 this 的 const) ----
class CvPair {
 public:
  explicit operator int() {
    g_calls += 1;
    return 11;
  }
  explicit operator int() const {
    g_calls += 1;
    return 12;
  }
};

// ---- 5. 声明侧写 `explicit`、体外定义侧不写 ([dcl.fct.spec]/4: 这一位属于
// 类内那一枚声明，体外定义重复它反而是 ill-formed) ----
class Deferred {
 public:
  explicit operator int() const;
};
Deferred::operator int() const {
  g_calls += 1;
  return 5;
}

// ---- 6. 显式转型函数可被继承 (候选集来自基类的那一遍名字查找) ----
class BaseConv {
 public:
  explicit operator int() const {
    g_calls += 1;
    return 4;
  }
};
class DerivedConv : public BaseConv {};

int take_int(int v) { return v + 100; }

// 每个交付位点单独一枚函数: 「哪个位点漏了语境位」必须能从函数名读出来。
int site_static_cast_long() {
  Mixed m;
  return (int)static_cast<long>(m);  // 显式语境 + 返回类型逐字相等 → operator long
}
int site_cstyle_cast_long() {
  Mixed m;
  return (int)((long)m);  // 同上，C 风格记法
}
int site_functional_cast_long() {
  Mixed m;
  return (int)long(m);  // 同上，函数式记法
}
int site_static_cast_int() {
  Mixed m;
  return static_cast<int>(m);  // 显式语境，但 operator long 不是恒等 → 仍选 operator int
}
int site_copy_init_int() {
  Mixed m;
  int x = m;  // 拷贝初始化: 隐式语境，显式那枚根本不进候选
  return x;
}
int site_assign_int() {
  Mixed m;
  int z = 0;
  z = m;  // 赋值右边是隐式语境
  return z;
}
int site_argument_int() {
  Mixed m;
  return take_int(m);  // 实参绑定是隐式语境
}
int site_return_int() {
  Mixed m;
  return m;  // 返回值是隐式语境 (函数返回 int)
}
int site_if_safebool() {
  SafeBool s;
  return s ? 21 : 22;  // 语境转换到 bool: 显式 operator bool 参与且恒等
}
int site_and_safebool() {
  SafeBool s;
  return (int)(s && 1);  // [expr.log.and]/1: 两端各是一次语境转换
}
int site_or_safebool() {
  SafeBool s;
  return (int)(0 || s);
}
int site_not_safebool() {
  SafeBool s;
  return (int)!s;
}
int site_while_safebool() {
  SafeBool s;
  int n = 0;
  while (s && n++ < 2) {
  }
  return n;
}
int site_for_safebool() {
  SafeBool s;
  int n = 0;
  for (; s && n++ < 3;) {
  }
  return n;
}
int site_only_explicit_two_targets() {
  OnlyExplicit o;
  return static_cast<int>(o) + (int)static_cast<long>(o);  // 7 + 8
}
int site_cv_pair() {
  CvPair c;                    // 非 const 对象 → 非 const 版
  const CvPair k;              // const 对象 → const 版
  return static_cast<int>(c) + static_cast<int>(k);  // 11 + 12
}
int site_deferred_definition() {
  Deferred d;
  return static_cast<int>(d);  // 体外定义不重复 explicit，仍必须是显式语境才可调
}
int site_inherited_explicit() {
  DerivedConv v;
  return static_cast<int>(v);  // 基类的显式转型函数, 恒等 → 4
}

int main() {
  int base = g_calls;
  printf("S %d %d %d %d\n", site_static_cast_long(), site_cstyle_cast_long(),
         site_functional_cast_long(), site_static_cast_int());
  printf("I %d %d %d %d\n", site_copy_init_int(), site_assign_int(), site_argument_int(),
         site_return_int());
  printf("B %d %d %d %d\n", site_if_safebool(), site_and_safebool(), site_or_safebool(),
         site_not_safebool());
  printf("L %d %d\n", site_while_safebool(), site_for_safebool());
  printf("E %d %d %d %d\n", site_only_explicit_two_targets(), site_cv_pair(),
         site_deferred_definition(), site_inherited_explicit());
  Mixed m;
  int implicit_uses = 0;
  implicit_uses += (int)(m ? 1 : 0);   // 真值语境: 无 operator bool，退到隐式 operator int
  implicit_uses += (int)(!m);          // 同上 (m 的 operator int 是 1 → !m 为 0)
  printf("N %d\n", implicit_uses);
  printf("CALLS %d\n", g_calls - base);
  return 0;
}
