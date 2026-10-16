// 缺陷 D103：函数类型 typedef 的「声明符名被冗余括号包裹」形态
// `typedef RET (name) (params);` 被 parser 整条降级 OpaqueStmt 硬拒。GCC 真实形状
// `gcc/gengtype.cc:1902` 的 `typedef outf_p (frul_actionrout_t) (input_file*,
// char**, char**);`（`frul_actionrout_t*` 作 `file_rule_st` 成员、`(frul_actionrout_t*)0`
// 宏）。[dcl.fct]/[dcl.meaning]：`( ptr-declarator )` 是合法 grouping，括号内只有
// 裸 Ident（无 `*`）时它就是 typedef 名本身。parse_typedef_decl 此前只在
// `(*name)`（函数指针，peek(1)=Star）和 `RET name(params)`（无括号函数类型）两种形态
// 取名；`RET (name)(params)` 落到「消费 typedef 名」处，`parse_declarator_ptr_layers`
// 不认 `(`、`expect_ident()` 撞 `(` 直接 Err → 整条 typedef 冒泡降级 `OpaqueStmt`、
// sema 硬报 `unsupported opaque declaration`。修复：在名消费点加**严格** `( Ident )`
// 剥括号支（peek=LParen、peek(1)=Ident、peek(2)=RParen 才触发），后续 `(params)`
// 由既有「函数签名 typedef 占位」照常 depth 跳过。
//
// 本夹具走完全确定的子集：① 纯 grouping 标量别名 `typedef int (int_alias_t);` 取值；
// ② D103 本体 `typedef RET (name)(params);` 函数类型别名——仅证明其被正确解析、
// 登记为类型名，并可用它声明指针与做 `NULL_FRULACT` 空指针比较（**不穿过它调用**，
// 避开正交的「经函数类型别名指针间接调用」语义层，那是独立缺口）；③④ 两枚回归护栏：
// 经典函数指针别名 `RET (*name)(params)`（经它调用）与无括号函数类型别名
// `RET name(params)`，确保修法不扰动既有通过形态。mangling/异常等不确定面一概不碰，
// 保证 g++ 为有效 oracle。
#include <cstdio>

// (A) 纯 grouping 标量 typedef：`typedef RET (name);`（走同一 `( Ident )` 剥括号支）。
typedef int (int_alias_t);
int_alias_t gi = 41;

// (B) D103 本体形状：函数类型 typedef `typedef RET (name)(params);`。
typedef int (frul_actionrout_t)(int a, int b);
frul_actionrout_t *slot = 0;
#define NULL_FRULACT (frul_actionrout_t*)0

// (C) 回归护栏：经典函数指针 typedef `RET (*name)(params)` 仍可经它调用（D39 路径）。
typedef int (*fp_t)(int);
static int add1(int x) { return x + 1; }

// (D) 回归护栏：无括号函数类型 typedef `RET name(params)` 仍可解析（glibc 形状）。
typedef int plain_fn_t(int);
plain_fn_t *pq = 0;

int main() {
    int s = gi;                 // 41
    fp_t p = &add1;
    int called = p(7);          // 8
    int nullchk = (slot == NULL_FRULACT) ? 1 : 0;  // 1（别名指针空比较）
    (void)pq;
    printf("gi=%d\n", s);
    printf("called=%d\n", called);
    printf("nullchk=%d\n", nullchk);
    return (s == 41 && called == 8 && nullchk == 1) ? 0 : 1;
}
