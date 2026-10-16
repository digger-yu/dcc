// D79: 引用不是对象，而是它所绑定对象的别名，所以**内建间接运算要穿过引用层**
// 作用在它持有的指针上 ([expr.unary.op]/1)：`H *const &r; *r;` 与 `*p;` 同义，
// `r->m` 同理。此前有两处缺口：
//   * `src/cpp/sema.rs` 的一元 `*` 类型谓词 (以及被 sema 脱糖成
//     `Member(Deref(..))` 的 `->`) 只 match `Pointer` / `Array`，操作数是
//     `LValueRef(Pointer(..))` 就直接报 `dereference of non-pointer type`；
//   * `src/cpp/lower_ir.rs` 只在**具名引用变量** (`Local`) 的值位置发
//     `ref_rvalue` 间接读，而 `operator[]` / 引用返回函数这类 **结果类型是
//     引用的 `Call`** 作基数时给的是「所指对象的地址」，少一次间接读 = 把
//     地址当指针用 (实测读到 `0x2d28cc30` 一类栈上地址)。
// libcpp 的真实形状是 `line-map.cc:2246`（`rich_location` 拷贝构造）
//   `m_fixit_hints.push (new fixit_hint (*other.m_fixit_hints[i]));`
// —— `semi_embedded_vec<fixit_hint *, N>::operator[] const` 返回 `const T &`
// 即 `fixit_hint * const &`，外层再对它有内建 `*`。
//
// 修法：sema 只剥**类型**（一层，[dcl.ref]/9 的引用折叠保证 HIR 里不会有两层
// 引用，实测 `int *&b = a;` 的 `b` 就记为 `LValueRef(Pointer(Int))`），不另发
// `Deref` 节点；取**值**统一走 `lower_ir::deref_base_pointer_value`：具名引用变量
// 沿用已有的 `ref_rvalue` 间接读，`Call` / `Global` 等形态在那里补一次 `Load`。
// 两头共用同一谓词 (`scalar_ref_referent`)，不会「多 load 一次」。
//
// 本夹具的判据不只是「编得过」：本站改的是「间接次数」的语义 —— 多剥一层会指向
// 错误对象、少剥一层会读到地址当值，两者都是**静默错值**而不是报错。所以每个形状
// 都先写再读回，并把「少/多一次间接立刻暴露」的取地址比较也打出来，与 g++ 逐值比对。
//
// 刻意不覆盖的正交缺口（本站故意不放开，放开只会把干净拒绝升级成静默错值）：
//   * `H *const &r; r[i];` —— 下标基数的「值」在降级里被当成「左值地址」，该缺陷
//     与引用无关、纯 C 已命中 (`int **pp; (*pp)[i];` 得栈上垃圾) = §0.3 D80；
//   * `int *&b = a;`（引用绑定到引用变量）其 ABI 表示本身就错 = §0.3 D82；
//   * `int v = get();`（引用返回在**一般值位置**不间接读）= §0.3 D81 —— 本站只在
//     间接运算基数处补洞，故只测 `*get()` / `get()->m`，不测 `T q = get();`；
//   * `assignment to lvalue kind: "Call"`（= D75，经引用返回赋值）；
//   * `unsupported opaque declaration: f(int (&a)[N])`（引用到数组作形参，卡在
//     parser 声明层，比本站更上游）。数组/对象初值一律逐字段赋值，避开 D23。
#include <cstdio>

struct H
{
  int v;
  int w;
};

// 真实形状：返回 `const T &`（T = H*）的下标运算符，调用方对结果再一元 `*` / `->`。
struct PtrVec
{
  H *items[4];
  int n;
  H *const & operator[] (int i) const
  {
    return items[i];
  }
};

H gA;
H gB;
H gC;
H gVec_obj;
H elems[4];
H *gptrs[4];
PtrVec gvec;

// 自由函数返回引用到指针（`Call` + `HirCallee::Direct`，与成员 `operator[]`
// 是两条不同的 callee 路径，都要覆盖）。
H *const &
pick (int i)
{
  return gptrs[i];
}

// 1) 引用到指针 + 一元 `*`（读与写）。
int
read_star (H *const &r)
{
  return (*r).v;
}

void
write_star (H *const &r, int x)
{
  (*r).w = x;
}

// 2) 引用到指针 + `->`（与 `*` 同经 sema 的 Deref 谓词）。
int
read_arrow (H *const &r)
{
  return r->v;
}

void
write_arrow (H *const &r, int x)
{
  r->w = x;
}

// 3) 两层：引用到二级指针，`**rp`（剥一层引用后还要两次间接）。
int
read_pp (H **&rp)
{
  return (**rp).v;
}

void
write_pp (H **&rp, int x)
{
  (**rp).v = x;
}

// 4) 解引用穿过引用后取地址：`&*r` 必须就是 `r` 本身。少剥/多剥一层都会在此暴露，
//    因为它比较的是地址而不是值。
int
addr_of_star_is_ref_value (H *const &r)
{
  return (&*r) == (H *) r ? 1 : 0;
}

// 5) 经引用改写它绑定的指针，再读 —— 引用别名语义。
int
rebind_then_arrow (H *&rp, H *p)
{
  rp = p;
  return rp->v;
}

// 6) 真实形状：`operator[]` 返回 `const T &` 后接 `*` 与 `->`（含写）。
int
star_via_index_op (int i)
{
  return (*gvec[i]).v;
}

int
arrow_via_index_op (int i)
{
  return gvec[i]->w;
}

void
write_via_index_op (int i, int x)
{
  gvec[i]->v = x;
}

// 7) 引用返回的自由函数调用后接 `*` / `->`（含写）。
int
star_via_ref_call (int i)
{
  return (*pick (i)).w;
}

int
arrow_via_ref_call (int i)
{
  return pick (i)->v;
}

void
write_via_ref_call (int i, int x)
{
  pick (i)->w = x;
}

// 8) 反护栏：普通指针、引用到类、二级指针、普通下标 —— 这些在本站之前就能编，
//    逐值必须不变（本站只允许把「被拒」变成功，不许动已成功的）。
int
control_star (H *p)
{
  return (*p).v;
}

int
control_arrow (H *p)
{
  return p->w;
}

int
control_ref_class (H &hr)
{
  return hr.v;
}

int
control_ref_class_write (H &hr, int x)
{
  hr.v = x;
  return hr.v;
}

int
control_index (H *p, int i)
{
  return p[i].w;
}

int
control_pp (H **pp)
{
  return (**pp).w;
}

int
control_ref_copy (H *const &r)
{
  H *q = r;
  return q->v;
}

int
main ()
{
  gA.v = 1; gA.w = 2;
  gB.v = 3; gB.w = 4;
  gC.v = 5; gC.w = 6;
  gVec_obj.v = 7; gVec_obj.w = 8;
  elems[0].v = 10; elems[0].w = 11;
  elems[1].v = 12; elems[1].w = 13;
  elems[2].v = 14; elems[2].w = 15;
  gptrs[0] = &gA; gptrs[1] = &gB; gptrs[2] = &gC;
  gvec.items[0] = &gA; gvec.items[1] = &gB; gvec.items[2] = &gVec_obj;
  gvec.n = 3;

  // 1) `*r` 读 / 写。
  printf ("star_read %d\n", read_star (&gA));
  write_star (&gA, 21);
  printf ("star_write %d %d\n", gA.v, gA.w);

  // 2) `r->m` 读 / 写（另一个对象，避免与上一步的写互相遮蔽）。
  printf ("arrow_read %d\n", read_arrow (&gB));
  write_arrow (&gB, 41);
  printf ("arrow_write %d %d\n", gB.v, gB.w);

  // 3) `**rp`。rp 是「引用到二级指针」，必须是 H** 左值，故经 pp 变量传入。
  H *cp = &gC;
  H **pp = &cp;
  printf ("pp_read %d\n", read_pp (pp));
  write_pp (pp, 55);
  printf ("pp_write %d %d\n", gC.v, gC.w);

  // 4) `&*r == r`。
  printf ("addr_of_star %d\n", addr_of_star_is_ref_value (cp));

  // 5) 经引用改写绑定的指针。
  H *rp = &gA;
  printf ("rebind %d\n", rebind_then_arrow (rp, &gVec_obj));

  // 6) 真实形状（成员 `operator[]` 返回 const T&）。
  printf ("opindex_star %d %d\n", star_via_index_op (0), star_via_index_op (2));
  printf ("opindex_arrow %d %d\n", arrow_via_index_op (1), arrow_via_index_op (2));
  write_via_index_op (1, 333);
  printf ("opindex_write %d %d\n", gB.v, gA.v);

  // 7) 自由函数引用返回后接 `*` / `->`。
  printf ("refcall_star %d %d\n", star_via_ref_call (0), star_via_ref_call (2));
  printf ("refcall_arrow %d %d\n", arrow_via_ref_call (1), arrow_via_ref_call (2));
  write_via_ref_call (1, 444);
  printf ("refcall_write %d %d\n", gB.w, gA.w);

  // 8) 反护栏。
  printf ("control_star %d\n", control_star (&gA));
  printf ("control_arrow %d\n", control_arrow (&gA));
  printf ("control_ref_class %d\n", control_ref_class (gA));
  printf ("control_ref_class_write %d\n", control_ref_class_write (gA, 77));
  printf ("control_index %d\n", control_index (elems, 2));
  printf ("control_pp %d\n", control_pp (pp));
  printf ("control_ref_copy %d\n", control_ref_copy (cp));

  return 0;
}
