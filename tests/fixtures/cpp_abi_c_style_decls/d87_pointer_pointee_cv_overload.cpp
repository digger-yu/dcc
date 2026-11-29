// D87: 类型模型不携带「指针 / 引用所指的 cv 限定」，导致「仅靠首参所指 const
// 区分的重载对」既选错支、又 emit 同名符号 —— 两个症状同根，必须一并修。
//
// 真实现场是 libcpp `line-map.h:889-931` 的两对 inline 自由函数重载：
//     inline line_map_uint_t LINEMAPS_USED (const line_maps *set, bool);   // 按值、先声明
//     inline line_map_uint_t &LINEMAPS_USED (line_maps *set, bool);        // 按引用、可作 lvalue
// 实参 `set` 是 `line_maps *`（非 const），按 [over.match.best] 必选「按引用」那一支；
// 而改动前 dcc 的消歧把两支当成同一类型，取了**先声明**的按值支 → 左侧不是 lvalue，
// `LINEMAPS_USED (set, macro_p) = num;` 报 `assignment to lvalue kind: "Call"`。
// 同一位缺失还让两支**修饰出同一个链接名**（所指 const 不进名字），一旦两支都被调用
// 并发射定义，链接期即 `multiple definition`（本夹具把两支都设为外部链接且都调用，
// 正是用「编译能过 + 链接不重复」把症状二钉死：若命名未分家，交叉 harness 的链接步会红）。
//
// 单一真源修法：`MangleType::Pointer/Reference` 与 `CxxType::Pointer/Reference` 携带
// `to_cv: CvBits`（所指类型这一层的顶层 const/volatile，更深一层的 cv 由更深一层自带），
// 「重载选择」与「链接名生成」同一真源读取它 ——
//   * 链接名：`CvBits::sig_suffix()` 把 const→`K`、volatile→`V` 紧接 `P`/`R` 之后编码
//     （Itanium `const S *`=`PKS_`），两支因此分家；
//   * 消歧：`CvBits::covers()` 实现 [conv.qual] 的合法方向（实参可去 cv 匹配更限定的形参，
//     反向则不是隐式转换），使「非 const 实参」优选非 const 支。
// 刻意**不**表示指针对象自身的顶层 cv（`S * const p` 里的 `const` 限定的是 `p` 而非所指），
// 对形参它按 [dcl.fct]/5 一律忽略，误算到所指会把 `f(S * const)` 与 `f(S *)` 错当两个函数。
//
// 观察点（与 g++ 逐值一致，见各 printf）：
//   A: 自由函数两支 —— 先声明 const 支以探测「按先声明取胜」的错误；写回 / 复合赋值都走
//      引用支，再经 const 支读回同一对象。
//   B: 成员 this-const 重载（与自由函数同一真源）—— 非 const 对象选非 const 支，
//      const 对象（经指针与引用）选 const 支。
//   C: 反护栏 —— 指针**自身**的顶层 const (`M * const q`) 不算到所指头上，`(*q).f()`
//      仍走非 const 成员；只有所指是 const (`const M * const cq`) 才走 const 成员。
//
// 刻意不覆盖的正交缺口：`increment/decrement of non-local object`（D92 族，
// `LINEMAPS_USED(p)++` 走的是非局部对象自增，与所指 cv 消歧无关，另站处理）。
extern "C" int printf(const char *, ...);

struct S { unsigned used; unsigned alloc; };
typedef unsigned uint_t;

// 两支只靠首参所指 const 区分，且都**外部链接**、函数体不同值。先声明 by-value(const) 支。
uint_t LINEMAPS_USED(const S *s) { return 200u + s->used; } // const 支 (读值)
uint_t &LINEMAPS_USED(S *s) { return s->used; }             // 非 const 支 (可作 lvalue)

struct M {
  unsigned v;
  unsigned f() { return 100u + v; }
  unsigned f() const { return 200u + v; }
};

static S so;
static M mo;

int main() {
  S *p = &so;
  const S *cp = &so;
  so.used = 5u;
  so.alloc = 9u;
  LINEMAPS_USED(p) = 7u;   // 必须选中引用支并写 so.used
  LINEMAPS_USED(p) += 2u;  // 复合赋值, 仍走引用支
  printf("A %u %u %u\n", so.used, LINEMAPS_USED(p), LINEMAPS_USED(cp));

  mo.v = 7u;
  M *mp = &mo;
  const M *mcp = &mo;
  const M &mcr = mo;
  printf("B %u %u %u\n", mp->f(), mcp->f(), mcr.f());

  M * const q = &mo;         // 顶层 const 属于 q 本身, 不算到所指
  const M * const cq = &mo;  // 所指是 const
  printf("C %u %u\n", (*q).f(), (*cq).f());
  return 0;
}
