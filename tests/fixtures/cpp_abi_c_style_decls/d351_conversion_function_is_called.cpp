// D351: 用户定义转换函数 (conversion function) 必须真的被**调用**。
//
// 修前的失效形态是静默错值: `int p = h;` 在 HIR 里留下一条 `Cast{Int}` 套着
// `Class` 操作数, 后端按目标宽度去读**对象自己的头几字节** —— 转型函数符号
// (`H_operatorcvi_K`) 明明已发射, 调用点一次也不跳。所以本夹具的每一格都必须
// 同时满足两件事: 值与 g++ 相同, 且 `G_CALLS` 恰好等于「本应发生的调用次数」
// (只比值的单向绿会把「读对象字节恰好读对」读成通过)。
//
// 口径边界 (不属于本条轴, 混进来会让门禁红在无关轴上):
//  * 目标是引用 (`vrange &mut = vr;`) 属 D350;
//  * 目标也是类 (走构造函数候选) 与 `operator->` 重载属 D349;
//  * 「没有可用转型函数时 gcc 必须拒绝」属 D345/D354 那条「接受面比 gcc 宽」;
//  * `explicit` 的转型函数不得参与隐式转换 —— dcc 目前不建模这一位, 本夹具不收。
#include <cstdio>

struct fmt {
  int x;
};

// 每次进入任一转型函数体就加一: 这一列是「调用真发生了」的直接证据,
// 也是「值侥幸对」与「真的跳进了实体」之间的分辨器。
static int g_calls = 0;

// ---- 1. 六枚目标类型 × cv 两态 (登记的那张矩阵) ----
class ToInt {
 public:
  long m;  // 故意放在偏移 0 且带一个可辨识的魔数: 读对象字节的实现会交出低半
  ToInt() : m((long)0x1122334455667788L) {}
  operator int() const {
    g_calls += 1;
    return 7;
  }
  int plain_value() const { return 7; }
};
class ToConstInt {
 public:
  operator const int() const {
    g_calls += 1;
    return 8;
  }
};
class ToLong {
 public:
  operator long() const {
    g_calls += 1;
    return 9;
  }
};
class ToDouble {
 public:
  operator double() const {
    g_calls += 1;
    return 2.5;
  }
};
class ToChar {
 public:
  operator char() const {
    g_calls += 1;
    return 'k';
  }
};
// 指针目标用**文件作用域**的对象: 「成员函数体里引用本类 static 数据成员」
// 本身是另一条既有缺陷 (D361), 混进来会让本夹具红在无关的轴上。
static fmt g_a = {31};
static fmt g_b = {41};
static fmt g_c = {51};
class ToPtr {
 public:
  operator fmt *() const {
    g_calls += 1;
    return &g_a;
  }
};
class ToConstPtr {
 public:
  operator const fmt *() const {
    g_calls += 1;
    return &g_b;
  }
};
class ToPtrConst {
 public:
  operator fmt * const() const {
    g_calls += 1;
    return &g_c;
  }
};
class ToCStr {
 public:
  operator const char *() const {
    g_calls += 1;
    return "cv-cstr";
  }
};

// ---- 2. 真值两个方向 ----
class TrueBool {
 public:
  operator bool() const {
    g_calls += 1;
    return true;
  }
};
class FalseBool {
 public:
  operator bool() const {
    g_calls += 1;
    return false;
  }
};
class ZeroInt {
 public:
  operator int() const {
    g_calls += 1;
    return 0;
  }
};

// ---- 3. 候选筛选 ----
// 精确匹配优于「转型后再来一段标准转换」([over.match.best]/1)。
class RankTwo {
 public:
  operator long() const {
    g_calls += 1;
    return 9;
  }
  operator int() const {
    g_calls += 1;
    return 7;
  }
};
// 转型函数可被继承 ([class.inhctor] 之外的普通名字查找)。
class BaseConv {
 public:
  operator int() const {
    g_calls += 1;
    return 4;
  }
};
class DerivedConv : public BaseConv {};
// const 对象只能绑 const 版 ([over.match.funcs]/4: 不许丢 const)。
class CvtColor {
 public:
  operator int() {
    g_calls += 1;
    return 1;
  }
  operator int() const {
    g_calls += 1;
    return 2;
  }
};

// ---- 消费位点: 每个位点单独一枚函数 ----
int take_int(int v) { return v + 100; }
const char *take_cstr(const char *s) { return s; }
int ret_from_toint() {
  ToInt h;
  return h;  // 返回语境
}
int explicit_cast() {
  ToInt h;
  return (int)h;  // 显式强制
}
int functional_cast() {
  ToInt h;
  return int(h);  // 函数式记法
}
int assign_cell() {
  ToInt h;
  int z = 0;
  z = h;  // 赋值语境
  return z;
}
int ternary_cell() {
  ToInt h;
  return h ? 11 : 12;
}
int not_cell() {
  ZeroInt z;
  return !z;
}

int main() {
  int base = g_calls;
  ToInt h;
  ToConstInt ci;
  ToLong lg;
  ToDouble dd;
  ToChar ch;
  ToPtr pt;
  ToConstPtr cp;
  ToPtrConst pc;
  ToCStr cs;
  TrueBool tb;
  FalseBool fb;
  ZeroInt zi;
  RankTwo rk;
  DerivedConv dv;
  const CvtColor cv_const_obj;
  CvtColor cv_mut_obj;

  // 1) 声明初始化: 六枚目标类型
  int p_int = h;
  const int p_cint = ci;
  long p_long = lg;
  double p_dbl = dd;
  char p_char = ch;
  printf("INIT %d %d %ld %.1f %d\n", p_int, p_cint, p_long, p_dbl, (int)p_char);

  // 2) 指针目标三形 + 字符串目标
  fmt *q1 = pt;
  const fmt *q2 = cp;
  fmt *const q3 = pc;
  const char *q4 = cs;
  printf("PTR %d %d %d %s\n", q1->x, q2->x, q3->x, q4);

  // 3) 「读对象字节」的 kill 格: 偏移 0 是 0x1122334455667788,
  //    修前交出的就是它的低半 0x55667788, 修后必须是 7。
  printf("KILL %d %d\n", p_int, (int)0x55667788L != p_int);

  // 4) 显式转换 / 实参 / 赋值 / 返回
  printf("SITE %d %d %d %d\n", explicit_cast(), functional_cast(),
         take_int(h), ret_from_toint());
  printf("ASSIGN %d\n", assign_cell());

  // 5) 真值语境两个方向 (单向绿会把「恒真」读成通过)
  printf("TRUTH %d %d %d %d\n", tb ? 1 : 0, fb ? 1 : 0, ternary_cell(),
         not_cell());
  if (fb) {
    printf("BRF t\n");
  } else {
    printf("BRF f\n");
  }
  if (tb) {
    printf("BRT t\n");
  } else {
    printf("BRT f\n");
  }

  // 6) 候选筛选: 精确匹配优先 / 继承来的转型函数 / cv 相符优先
  int rk_int = rk;
  long rk_long = rk;
  int dv_int = dv;
  int cv_const_cell = cv_const_obj;
  int cv_mut_cell = cv_mut_obj;
  printf("CAND %d %ld %d %d %d\n", rk_int, rk_long, dv_int, cv_const_cell,
         cv_mut_cell);

  // 7) 调用真的发生了: 上面每一格各进一次函数体
  printf("CALLS %d\n", g_calls - base);

  // 8) 转型函数与普通成员函数共用同一调用通道 (回归件)
  ToInt plain;
  printf("PLAIN %d\n", plain.plain_value());
  return 0;
}
