// D75: 赋值/复合赋值的左侧是「返回引用的调用」—— `f(i) = x`、`f(i) += x`。
// 标准依据 [expr.ass]/1: 赋值是个**左值**，其类型是左侧的类型，且**只求值一次**；
// [expr.ass]/6: 复合赋值 `E1 op= E2` 等价于 `E1 = E1 op (E2)`，除了 E1 只求值一次。
// 由于返回类型是 `T&` 的调用本身就是 `T` 的左值 ([dcl.ref]/1 引用是所绑定对象的
// 别名)，`f(i) = x` 必须写成「f 的返回值 (= x 所指对象的地址) 处存 x」。
//
// 此前的缺口 (报错文案 `assignment to lvalue kind: "Call"`)：`lower_assign` 的
// 左值分派只认 `Local` / `Member` / `Deref` / `Subscript` 等**具名/带地址**形态，
// `Call` 落进 catch-all 硬错。libcpp 的真实形状 (line-map.cc / rich-location.cc)
// 大量是 `sem_elem[i] = ...`、`m_x[i] = ...` 这类「operator[] 返回引用」的下标写。
//
// 修法与 D79 共用**同一张表** (`deref_base_form`)：写臂要的是「所指对象的地址」，
// 读臂 (D81，值语境) 要的是「所指对象的值」—— 两者的类型谓词必须一致，否则
// 同一形状会一头放行一头硬错，或在某一头少/多一次间接 (静默错值)。
// 判据见 `ref_call_lvalue` / `lower_ir` 的 `ref_call_read`/`ref_call_result`。
//
// 本夹具的判据不是「编得过」而是**逐值**：地址算错 = 写到隔壁变量，
// 少一次间接 = 把地址当值，左侧多求值一次 = 副作用计数翻倍。三者都不报错。
//
// 刻意不覆盖的正交缺口 (放开只会把干净拒绝升级成静默错值)：
//   * `P& f(); f() = p;`（聚合所指的引用返回赋值）—— 需逐字段拷贝，仍未坐实；
//   * `f(i)++` / `++f(i)`（对引用返回调用自增自减）—— 报
//     `increment/decrement of non-local object`，比本站更上游；
//   * `int *&b = a;`（引用绑定到引用变量）其 ABI 表示本身错 = §0.3 D82。
// 数组/类对象初始化一律逐字段赋值，避开 D23。
#include <cstdio>

struct H
{
  int v;
  int w;
};

int elems[6];
H objs[4];
H *slots[4];

// ref_calls 记录「返回引用的调用」被求值的次数：[expr.ass]/1 要求左侧只求值一次，
// 若降级把左侧算了两遍（先算地址再算值，或复合赋值读改写各算一次），这里就会翻倍。
int ref_calls;
int pick_calls;

int &
idx_ref (int i)
{
  ref_calls++;
  return elems[i];
}

H *&
slot_ref (int i)
{
  ref_calls++;
  return slots[i];
}

// 带副作用的下标实参：用来观察「调用本身只求值一次」。
int
pick ()
{
  pick_calls++;
  return 2;
}

// 1) 简单写回读回（标量所指）。
void
assign_plain (int x)
{
  idx_ref (0) = x;
}

// 2) 复合赋值：左侧重复参与运算，最容易多求值一次。
void
add_assign (int x)
{
  idx_ref (1) += x;
}

void
sub_assign (int x)
{
  idx_ref (1) -= x;
}

void
bit_assign (int x)
{
  idx_ref (5) |= x;
}

void
shift_assign (int x)
{
  idx_ref (5) <<= x;
}

// 3) 值语境读（D81 的同一张表）：把引用返回的调用当普通右值用。
int
value_read ()
{
  return idx_ref (2);
}

int
value_in_expr ()
{
  return idx_ref (2) * 3 + 1;
}

// 4) 所指是指针：写之后再解引用读（D79 与本站的交接点）。
void
assign_pointer_referent (H *p)
{
  slot_ref (1) = p;
}

int
read_through_pointer_referent ()
{
  return slot_ref (1)->v;
}

int
star_read_through_pointer_referent ()
{
  return (*slot_ref (1)).w;
}

// 5) 写后再读的链式：`idx_ref(f(i)) = idx_ref(g(i))`。
void
copy_between_ref_calls ()
{
  idx_ref (3) = idx_ref (0);
}

// 6) 反护栏：本站之前就能编的各种左值，逐值必须不变（本站只允许把「被拒」变成功，
//    不许动已成功的）。
int
control_named_ref (int x)
{
  int &rr = elems[4];
  rr = x;
  return rr;
}

int
control_member_ref (int x)
{
  H &hh = objs[0];
  hh.v = x;
  return hh.v;
}

int
control_subscript (int x)
{
  elems[4] = x;
  int *p = elems;
  p[4] = p[4] + 1;
  return elems[4];
}

int
control_star_assign (int x)
{
  int *p = &elems[4];
  *p = x;
  return elems[4];
}

int
control_deref_ref_call (int x)
{
  // D79 形状：引用到指针的调用结果再解引用写。
  H *saved = slots[0];
  slot_ref (0) = &objs[1];
  (*slot_ref (0)).v = x;
  int r = slots[0]->v;
  slots[0] = saved;
  return r;
}

int
main ()
{
  for (int i = 0; i < 6; i++)
    elems[i] = 100 + i;
  for (int i = 0; i < 4; i++)
    {
      objs[i].v = 10 + i;
      objs[i].w = 20 + i;
      slots[i] = &objs[i];
    }

  // 1) 写回读回。
  assign_plain (999);
  printf ("assign_plain %d %d\n", elems[0], idx_ref (0));

  // 2) 复合赋值（先给基准值，再逐项算，期望值全部由 g++ 逐值比对）。
  idx_ref (1) = 50;
  add_assign (7);
  printf ("add_assign %d\n", elems[1]);
  sub_assign (4);
  printf ("sub_assign %d\n", elems[1]);
  idx_ref (1) = idx_ref (1) * 2;
  printf ("double_self %d\n", elems[1]);
  idx_ref (5) = 6;
  bit_assign (8);
  printf ("bit_assign %d\n", elems[5]);
  shift_assign (3);
  printf ("shift_assign %d\n", elems[5]);

  // 3) 值语境读。
  idx_ref (2) = 33;
  printf ("value_read %d\n", value_read ());
  printf ("value_in_expr %d\n", value_in_expr ());

  // 4) 指针所指。
  assign_pointer_referent (&objs[2]);
  printf ("ptr_referent %d %d\n", read_through_pointer_referent (),
          star_read_through_pointer_referent ());
  printf ("ptr_same_obj %d\n", slots[1] == &objs[2]);

  // 5) 调用间拷贝。
  idx_ref (0) = 777;
  copy_between_ref_calls ();
  printf ("copy_between %d %d\n", elems[0], elems[3]);

  // 6) [expr.ass]/1 左侧只求值一次：清零两个计数器后做一次带副作用实参的赋值。
  ref_calls = 0;
  pick_calls = 0;
  idx_ref (pick ()) = 4242;
  printf ("eval_once %d %d %d\n", ref_calls, pick_calls, elems[2]);
  ref_calls = 0;
  idx_ref (1) += idx_ref (2);
  printf ("eval_once_compound %d\n", ref_calls);

  // 7) 反护栏。注意: 实参之间的求值顺序在 C++ 里是**未指定**的 (gcc 右到左),
  //    所以「调用会改写某变量」的观察必须拆成独立语句再打印, 否则这条 diff
  //    测的是参数求值序而不是本站语义。
  int nr = control_named_ref (4711);
  int ns = control_subscript (5);
  int nsa = control_star_assign (9);
  int ndrc = control_deref_ref_call (77);
  printf ("control_named_ref %d %d\n", nr, elems[4]);
  printf ("control_member_ref %d\n", control_member_ref (61));
  printf ("control_subscript %d\n", ns);
  printf ("control_star_assign %d\n", nsa);
  printf ("control_deref_ref_call %d\n", ndrc);
  printf ("control_obj %d %d\n", objs[0].v, objs[1].v);

  return 0;
}
