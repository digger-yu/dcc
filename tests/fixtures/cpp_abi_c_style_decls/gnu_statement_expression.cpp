// 缺陷 (libcpp probe: directives + init + files 三 TU 同形簇, 登记 D44):
//
//   GCC 语句表达式 `({ 语句序列 })` ([gcc extcpp] Statement Expressions)。libcpp
//   里凡是走 obstack 的写法, 预处理后全是这个形状:
//       directives.cc:2805 XOBNEW (&pfile->buffer_ob, struct if_stack)
//                       ->  ifs = ((struct if_stack *) __extension__ ({ struct obstack *__h = ...; ... __value; }));
//       init.cc:379        obstack_free (&pfile->buffer_ob, 0)
//                       ->  __extension__ ({ struct obstack *__o = ...; void *__obj = ...; if (..) .. else ..; });
//       files.cc:2105      copy = (char *) __extension__ ({ ... });
//   dcc native 前端不认 `(` `{`: `parse_primary` 先把 `struct` 当 cast 的 type-id 试,
//   回退后 `parse_comma_expr` 撞 `{` 仍失败, 整条语句降级
//   `unsupported statement kind: OpaqueStmt(" ({ struct obstack *__o = ...")`。
//
//   修法 (D44, 解析点消解 —— 不引入新 AST 变体、不碰 sema/lower/codegen):
//   块体交给 `parse_body` 正常解析, 其中的语句压进 `stmt_prelude`, 由**外层**
//   `parse_body` 排到使用它的那条语句之前; 块尾的表达式语句作为整个构造的值
//   原样返回给使用点。多个块拼进同一作用域时同名块局部 (`__o` / `__o1`) 会被
//   唯一化改名并同步引用点。窄门控: `{` 后必须是声明符/语句关键字 (或已知类型
//   名), 因此 `f({})` / `v({1, 2})` 这类花括号初始化列表作实参的形态逐字不变。
//
//   本夹具用**真宏** (而不是手抄展开文本) 复刻 obstack.h 的宏体, 让
//   预处理 → 解析 → desugar → 求值整条链都被交叉验证; `object_base` /
//   `next_free` / `chunk_limit` / 调用计数这些可观测状态就是真值。
extern "C" int printf(const char *fmt, ...);

struct mini_obstack {
    char *object_base;
    char *next_free;
    char *chunk_limit;
    unsigned long alignment_mask;
    int finish_calls;
    int newchunk_calls;
};

static char store[512];
static struct mini_obstack ob;

// obstack.h 里 `_obstack_newchunk` 的位置: 换一块并把窗口推到新上限。累加 length 而
// 不只是 +1, 是为了让「块局部 __len 跨进分支里的实参」也成为可观测真值。
static void _mini_newchunk(struct mini_obstack *o, unsigned long length) {
    o->newchunk_calls += (int) length;
    o->chunk_limit = o->next_free + 256;
}

// 与 obstack_room / obstack_grow / obstack_finish / obstack_alloc 逐条同形:
// 块局部沿用头文件里的 __o / __o1 / __h / __len / __value 拼写, 以复现
// 「多个同名块局部被拼进同一个外层作用域」的冲突 (头文件把 room 的局部命名为
// __o1, 正是为了避免嵌套展开时 `__o = (__o)` 自引用 —— 那连 g++ 都是 UB)。
#define MINI_ROOM(o)                                                  \
    __extension__                                                     \
    ({ struct mini_obstack *__o1 = (o);                               \
       (unsigned long) (__o1->chunk_limit - __o1->next_free); })

#define MINI_GROW(o, length)                                          \
    __extension__                                                     \
    ({ struct mini_obstack *__o = (o);                                \
       unsigned long __len = (length);                                \
       if (MINI_ROOM(__o) < __len) _mini_newchunk(__o, __len);         \
       __o->next_free += __len;                                       \
       (void) 0; })

#define MINI_FINISH(o)                                                \
    __extension__                                                     \
    ({ struct mini_obstack *__o1 = (o);                               \
       ++__o1->finish_calls;                                          \
       void *__value = (void *) __o1->object_base;                    \
       __value; })

#define MINI_ALLOC(o, length)                                         \
    __extension__                                                     \
    ({ struct mini_obstack *__h = (o);                                \
       MINI_GROW(__h, (length));                                      \
       MINI_FINISH(__h); })

int main() {
    ob.object_base = store;
    ob.next_free = store + 4;
    ob.chunk_limit = store + 64;
    ob.alignment_mask = 0;
    ob.finish_calls = 0;
    ob.newchunk_calls = 0;

    // 1) 值型语句表达式作表达式语句的实参 (块尾是表达式语句)
    printf("room=%d\n", MINI_ROOM(&ob) == 60UL);

    // 2) 嵌套块 + 同名块局部: MINI_GROW 的 `__o` 之内, MINI_ROOM 再声明 `__o1`;
    //    声明点的初值 `(o)` 必须仍指外层那个 (遮蔽规则), 房间够 -> 不进分支
    MINI_GROW(&ob, 8);
    printf("grown=%d\n", (unsigned long) (ob.next_free - store) == 12UL);
    printf("no_chunk=%d\n", ob.newchunk_calls == 0);

    // 3) 房间不够 -> 块内 if 分支被走, 分支之后还读块局部 __len
    //    (chunked 的真值 100 同时证明 __len 被正确传进了分支里的调用)
    MINI_GROW(&ob, 100);
    printf("grown_big=%d\n", (unsigned long) (ob.next_free - store) == 112UL);
    printf("chunked=%d\n", ob.newchunk_calls);

    // 4) 值型块尾是 `void *` 局部变量, 被整体提升到使用点之前
    void *p = MINI_ALLOC(&ob, 8);
    printf("p_is_base=%d\n", p == (void *) store);
    void *q = MINI_ALLOC(&ob, 8);
    printf("q_is_base=%d\n", q == (void *) store);
    printf("grown_alloc=%d\n", (unsigned long) (ob.next_free - store) == 128UL);
    printf("finishes=%d\n", ob.finish_calls);

    // 5) 语句表达式出现在 if 条件里: 块语句必须排在**整条 if 之前**
    if (MINI_ROOM(&ob) < 8UL) {
        printf("tight\n");
    } else {
        printf("loose=%d\n", (int) (ob.chunk_limit - ob.next_free));
    }

    // 6) files.cc 的 `(char *) __extension__ ({...})` 变体: cast 包着块
    char *base = (char *) __extension__ ({ struct mini_obstack *__z = (&ob);
                                             (void *) __z->object_base; });
    printf("base_at_store=%d\n", base == store);

    // 7) 外层已有同名局部时, 块内的 `__o1` 仍不得与之冲突
    struct mini_obstack *__o = (&ob);
    printf("outer_o=%d\n", MINI_ROOM(__o) == 140UL);
    printf("outer_o_intact=%d\n", __o->finish_calls == 2);

    // 8) 块局部在块内分支里被**重赋值**, 之后再于合并点读取。这一形状不来自
    //    obstack.h, 钉的是改名后的局部不得踩中 D46 (以 `_` 开头的 base 被 SSA
    //    重建当成可内联合成临时量 -> 静默错值): 两条各走一边分支。
    ({ struct mini_obstack *__s = (&ob); unsigned long __cap = 7;
       if (MINI_ROOM(__s) < __cap) __cap = MINI_ROOM(__s);
       printf("cap_untaken=%d\n", (int) __cap);
       (void) 0; });
    ({ struct mini_obstack *__s = (&ob); unsigned long __cap = 300;
       if (MINI_ROOM(__s) < __cap) __cap = MINI_ROOM(__s);
       printf("cap_taken=%d\n", (int) __cap);
       (void) 0; });

    return 0;
}
