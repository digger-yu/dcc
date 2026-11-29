// 缺陷 (libcpp probe: `directives` TU 在 D39 解除后新暴露的一站, 登记 D40):
//
//   native 后端不支持**经函数指针的间接调用**。HIR 里 callee 已经正确地
//   编码成 `HirCallee::Indirect(expr)` (`src/cpp/hir.rs` 有该变体), 但
//   `src/cpp/lower_ir.rs::lower_call` 只处理 `Direct` / `Virtual`, 其余
//   一落入 catch-all:
//       _ => Err(Unsupported("indirect/ctor/dtor calls"))
//   —— 把一个真实存在的特性缺口和构造/析构混在同一条消息里 (`fp(x)` 与
//   `(*fp)(x)` 全都拒绝)。libcpp 的 `(*p->u.handler)(pfile)` /
//   `(*pfile->cb.line_change)(...)` 等全在这一格。
//
//   另一半根因在 sema: 只有 callee 是 `Local` 时才从 `Pointer(Function)` 取
//   返回类型, 其余 callee 形态一律给 `Void` —— `(*fp)(x)` 的 callee 节点是
//   `Deref`(函数类型), 于是调用点被记成 void, 返回值在 lower 阶段直接丢弃
//   (`int` 结果不进目的栈槽)。
//
// 修法 (两处, 复用既有发射形状):
//   * `src/cpp/sema.rs`: `CxxType::callee_return_type()` —— 依次剔引用 / 指针 /
//     函数指示符转换取 `Function.ret`, 把 `Local` 臂与原 catch-all 合并到这一条
//     判据上 (旧 `Local` 臂的结果与新判据对 `Pointer(Function)` 完全一致)。
//   * `src/cpp/lower_ir.rs`: 新增 `HirCallee::Indirect` 臂。callee 表达式先按
//     HIR **剥掉函数指示符的 Deref 壳**取指针本身, 再 `lower_expr` 成 callee
//     操作数, 发射 `InstKind::Call { callee: Operand::Var(..) }` —— 与虚派发
//     (`lower_virtual_call` 的第 6 步) **同一条已在四个后端跑通的间接调用形状**;
//     codegen 侧 `Expr::Call` 早已按「callee 名字在 var_map/globals 里 ⇒ 间接」
//     判定 (见 codegen/x86_64/emit/expr/call.rs), 故无需改后端。
//     实参仍走 `lower_call_arg` 按形参类型做 ABI 适配, 形参表取自指针所指的
//     函数类型。
//
// 注: `(*fp)(...)` 的 `*` 是函数指示符转换 ([expr.unary.op]/4 + [conv.func]),
//   不是真实读取; 若在 HIR 上把它降成 `Load`, SSA→AST 重建后是 `Deref{ty}`,
//   与 codegen 的剥壳判据两侧错位 (会把指针槽里的地址再解一次引用)。
//
// 本夹具末尾那行 `int (*inline_cb)(int) = add10;` 拖出**另一条同族缺口 (D41)**:
//   语句级「括号包裹的声明符」。`is_local_var_decl_start` 在类型之后只认
//   「`*`/`&`* 然后 Ident」, 名字落在括号**里面**的 `(*name)` 使判据回 false,
//   于是整条局部声明走表达式路径 → `unsupported statement kind: OpaqueStmt(
//   " (*inline_cb)(int) = add10;\n    printf")`。全局作用域早已有
//   `parse_global_fnptr_decl` 处理同一形状, 缺的是语句侧。修法:
//   `is_local_var_decl_start` 补 `(` `*`+ 名字 `)` `(` 的精确形状放行 +
//   `parse_local_var_decl` 新增括号声明符分支 (新方法
//   `try_parse_paren_fnptr_declarator`, 产出与前四条路径同形的
//   `Pointer(Function{ret, params})`); 形状不匹配一律回退 lex 状态走通用路径,
//   不把今天已能处理的语句抢坏。`ret` 必须用**未拆层**的完整类型
//   (`int *(*f)(void)` 的括号前 `*` 属于被指函数的返回类型, 不是声明符的指针层)。
#include <cstdio>

typedef int (*unary_cb)(int);
typedef void (*void_cb)(void);
typedef int (*mix_cb)(int, long, char *);

struct dispatcher {
    unary_cb on_int;
    unsigned int tag;
};

union choice {
    unary_cb f;
    unsigned int ident;
};

int add10(int v) { return v + 10; }
int mul3(int v) { return v * 3; }
static int counter;
void bump(void) { counter = counter + 1; }
int mix(int a, long b, char *c) { return a + (int)b + (c != 0 ? 1 : 0); }

/* 形参是函数指针, 在体内按指针直接调用 */
int call_twice(unary_cb cb, int v) { return cb(v) + cb(v); }

int main() {
    unary_cb f = add10;
    printf("a=%d\n", f(5));       // 15  (不解引用)
    printf("b=%d\n", (*f)(5));    // 15  (函数指示符转换)
    f = mul3;
    printf("c=%d\n", (*f)(7));    // 21  (换目标后必须调新函数)

    /* 返回值参与更大的表达式 */
    printf("d=%d\n", 100 + (*f)(0)); // 100

    /* void 返回 + 副作用 */
    counter = 0;
    void_cb v = bump;
    (*v)();
    v();
    printf("e=%d\n", counter); // 2

    /* 多实参 / 混合类型 (long 与指针)。第三个实参必须是 `char*` (形参类型),
       不能顺手把 `int*` 传进去 —— g++ 会拒, 而 harness 断言 g++ 必须接受夹具。 */
    mix_cb m = mix;
    char tail = 0;
    printf("g=%d\n", m(1, 2, &tail));  // 1 + 2 + 1 = 4
    printf("h=%d\n", (*m)(3, 4, 0));      // 3 + 4 + 0 = 7

    /* struct 成员指针 + 经指针取成员 */
    struct dispatcher d;
    d.on_int = add10;
    d.tag = 7;
    struct dispatcher *dp = &d;
    printf("i=%d\n", (*d.on_int)(1));   // 11
    printf("j=%d\n", (*dp->on_int)(2)); // 12
    printf("k=%u\n", dp->tag);          // 7

    /* union 成员指针 (libcpp pragma_entry 的形状; 写 f 之后只读 f) */
    union choice ch;
    ch.ident = 9;
    ch.f = mul3;
    printf("l=%d\n", (*ch.f)(6)); // 18

    /* 作为实参传给另一个函数, 在被调函数内间接调用 */
    printf("m=%d\n", call_twice(add10, 3)); // 26
    printf("n=%d\n", call_twice(mul3, 4));  // 24

    /* 内联类型 (非 typedef) 的函数指针同样要走这条路径 */
    int (*inline_cb)(int) = add10;
    printf("o=%d\n", (*inline_cb)(9)); // 19
    return 0;
}
