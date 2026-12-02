# C++ Native 后端对齐 GCC 源码树 · 支持 / 不支持清单（精简版）

- 目标：让 dcc 编译 GCC 15.3.0（`/root/gcc-15.3.0`）。本文件只回答一件事：**哪条支持、哪条不支持**。
- 复现、定性、实测与逐站读数散落在本文件后面的「收口轮」小节与 `docs/dcc_build_gcc_verify_report.md`（同一套 `D###` 编号）。
- 原进度文档 `gcc_build_progress.md` 已下线（不在树内），其内容并入了本文件与 `docs/dcc_build_gcc_verify_report.md`；正文里残留的「gcc_build_progress…」一律按本文件同一来源理解，本文不再给出它的路径或行号锚点。
- 图例：🟢 支持 ／ 🔴 🟡 ⚪ 不支持（颜色即严重程度）。
- 总数：**988**（按条目行计，含各批收口条）—— 🟢 676 ／ 🔴 21 ／ 🟡 3 ／ ⚪ 288。
  数字随收口继续变化，以 `grep -c '^- \[[ x]\] '` 的实测为准，本行只给当前快照。

## 一、支持（🟢 676 条）

- [x] 🟢 **D1** legacy 路径 run_cpp_legacy_backend 把降级出的 C 文本交给宿主 cc … —— 本站按实测闭合：借宿主编译的代码整体删除（`E0504` 与…
- [x] 🟢 **D2** 内置函数签名有两套真源
- [x] 🟢 **D3** 内置符号知识在 C 侧还有第三套 —— `D3` 站闭合：第三套是「编译期折叠内建的名字 + 元数 + 宽度」，它有两份副本（…
- [x] 🟢 **D4** eager 与 lazy 两种注入策略未建模
- [x] 🟢 **D6** 一致性测试承诺待确认；is_va_builtin_name 无消费方
- [x] 🟢 **D7** 一致性测试存在但自削弱（已收紧，收紧后暴露真缺口）：BUILTIN_FUNC_DECLS 102 条 + …
- [x] 🟢 **D8** 类体内非限定成员名查不到后声明的同类成员：void use_later(){ release(); } 报 …
- [x] 🟢 **D9** 非 x86_64 的变参运行期交叉验证目前不可行：dcc --target=aarch64 编 stdarg.h …
- [x] 🟢 **D12** C++ 驱动用 C 的语言模式预处理
- [x] 🟢 **D16** 模板内依赖边界数组 T items[N];（下标是 NTTP 形参）。原状：src/cpp/parser.rs …
- [x] 🟢 **D17** 括号表达式 vs C 风格 cast 的消歧：( …
- [x] 🟢 **D18** elaborated-type-specifier 作类内成员 class Tag m; / class Tag …
- [x] 🟢 **D19** C++20 上下文关键字作声明/原型形参名 const char module：GCC libcpp …
- [x] 🟢 **D20** 具 tag 聚合体在类内内联定义 + 尾随成员声明符 union Tag { ... } val;：GCC …
- [x] 🟢 **D21** 匿名聚合体在类内内联定义 + 尾随成员声明符 struct { ... } out;：GCC libcpp …
- [x] 🟢 **D22** lower_ir 自/互反指针 struct …
- [x] 🟢 **D23** native 路径函数体内局部聚合的 brace 初值从未物化：struct S s = {1,2} …
- [x] 🟢 **D24** 函数体内 unsized 数组声明 char e[]=".." / int a[]={..} 整条语句降级 …
- [x] 🟢 **D25** 函数体内 typedef 元素数组 const uchar masks[6]={..} 降级 …
- [x] 🟢 **D26** 函数指针形参 int (const cb)(..) 因 与名之间夹 cv-qualifier，整条函数声明降级 …
- [x] 🟢 **D27** 函数形参名后的 __attribute__((__unused__)) 使整条函数声明降级 Opaque：GCC …
- [x] 🟢 **D28** C++ native 路径不支持函数名内在常量 …
- [x] 🟢 **D29** → D79 = line-map 当前首错）零参数静态成员函数经 Class::f() 调用报错 member …
- [x] 🟢 **D30** C++ native 路径不支持 __builtin_alloca / alloca：GCC libcpp …
- [x] 🟢 **D31** 嵌套 enum 的类型身份在「声明顺序之外」查不到：libcpp macro.cc:98-276 的 class …
- [x] 🟢 **D32** 匿名 tag 内联定义 + 尾随实例声明符在语句/全局作域 + 修饰声明符仍降级（directives + …
- [x] 🟢 **D33** 语句级 elaborated-type-specifier 局部声明 class Tag x = ...; 降级 …
- [x] 🟢 **D34** C++ native 路径不支持 __builtin_offsetof(Type, …
- [x] 🟢 **D35** 对数组下标元素取地址不支持：address of non-addressable object（D34 后 …
- [x] 🟢 **D36** 全局对象静态初值不支持常量整数算术（移位/或/异或等）：global object '...' has a …
- [x] 🟢 **D38** 条件内 init-declaration if (T name = init) 降级 OpaqueStmt（D32 …
- [x] 🟢 **D39** 函数指针 typedef 的别名目标被登记成「返回类型」（D38 后 directives 首错 …
- [x] 🟢 **D40** 经函数指针的间接调用在 native 后端没有 lowering，且 sema 丢掉 callee …
- [x] 🟢 **D41** 语句级「括号包裹的声明符」T (name)(params) 整条降级 OpaqueStmt（跑 …
- [x] 🟢 **D42** 类内内联写的函数指针成员被一律降级成 void（directives.cc 的 pragma_entry …
- [x] 🟢 **D43** 语句作用域的「内联聚合/枚举定义 + 尾随实例声明符」。函数体内写 enum {…} inst; / union …
- [x] 🟢 **D44** GCC 语句表达式 ({ 语句序列 }) 完全不被识别。libcpp 的 …
- [x] 🟢 **D45** extern "C" { ... } 块内的 tag 完整定义与前向声明分裂成两个 ClassId（D44 解除 …
- [x] 🟢 **D46** 以 _ 开头的用户局部被 SSA 重建当成「可内联的合成临时量」。src/ssa.rs:2839 的判定原本是 …
- [x] 🟢 **D48** scoped enum（enum class）的枚举器限定访问在两条路径上落空，消息 'X' not found …
- [x] 🟢 **D49** 类内带 fixed underlying type 的枚举 struct A { enum E : …
- [x] 🟢 **D50** 语句作用域的具名（带 tag）内联聚合/枚举定义 + 尾随实例声明符：enum Phase { …
- [x] 🟢 **D51** 省略整数部分的浮点字面量（.0001 / .5 / .5f / .5e1）在原生词法里被切成 Dot + …
- [x] 🟢 **D52** 一元负号作用在浮点上得错值且不报错。double a = -0.5;、b = -b;、f = …
- [x] 🟢 **D53** [conv.bool] 全族：真值判定过去整个推给 codegen 的 `test r,r` / `Cast{Bool}` 的 `and 0xFF`，两者都假设值在通用寄存器里 ⇒…
- [x] 🟢 **D54** native C++ parser 的三元 ?: 中间操作数不接受逗号运算符。按 [expr.cond] 文法是 …
- [x] 🟢 **D55** C++20 上下文关键字 module/import 只被放到声明级，表达式级操作数仍整条降级 …
- [x] 🟢 **D57** 函数体内的具名类/结构体定义整条降级 OpaqueStmt：本站夹具第一版在 main 里写 struct P { …
- [x] 🟢 **D59** 十六进制整数字面量里的 e/E 被当成指数标记 → 整数被误分类为浮点。按 [lex.icon]，e/E …
- [x] 🟢 **D60** 函数式转换记法 T(expr) / 临时量默认初始化 T()（C++ functional-style …
- [x] 🟢 **D61** 数字文本解析失败一律 unwrap_or(0)：parse_int_text 与 hex-float 文本路径在 …
- [x] 🟢 **D62** 全局聚合对象的链接期静态初值不支持「成员是函数指针 / sizeof 字符串 / 带 typedef 指针 …
- [x] 🟢 **D63** 枚举量作非类型模板实参 → 折不出值：enum E{E_A=65}; template<int N> struct …（本站落地，同 `D316`）
- [x] 🟢 **D64** 重载消歧命名不区分 char 与 signed char。实测比登记的描述更宽（`target/release/dcc -std=c++14 -c` +…
- [x] 🟢 **D65** 宽 / Unicode 字面量的前缀在 C++ 前端词法里不是字面量的一部分：wchar_t w = L'A'; …
- [x] 🟢 **D66** char16_t / char32_t 不是 C++ 前端的关键字类型：char32_t w = 65; 报 …
- [x] 🟢 **D67** C++ 原生管线不给变参实参做 float→double 默认促升：float a=2.5f; …
- [x] 🟢 **D68** 声明级 GNU/C++11「前导属性」不被 native parser 消费 → 整条声明降级碎片 …
- [x] 🟢 **D69** 带指针 declarator 的 auto 不被推导 → unsupported type: Auto：auto …
- [x] 🟢 **D70** extern "C" { ... } 块形态被当不透明 CppDecl::RawExternC …
- [x] 🟢 **D71** template-id 出现在非调用位（作函数指针值）不被单态化 → undeclared template …
- [x] 🟢 **D72** static_assert 消息为相邻字符串字面量拼接时整条降级 unsupported opaque …
- [x] 🟢 **D73** 类内嵌类型名作模板实参时前向注册遍不登记类体嵌套 tag → 合成实例类字段查不到 → unknown class …
- [x] 🟢 **D74** ，lex 侧 Facet-B …
- [x] 🟢 **D75** 赋值 / 复合赋值的左侧是「一次返回引用的调用」时报 assignment to lvalue kind: …
- [x] 🟢 **D78** 四个具名转换在 parse_unary 里提前 return，绕过与 typeid 共用的后缀循环 …
- [x] 🟢 **D79** 一元解引用 / -> 的类型谓词不看穿引用层 → 「引用到指针」不可解引用：line-map 当时的首错 …
- [x] 🟢 **D80** 下标 / 解引用 / arrow …
- [x] 🟢 **D81** 引用返回在一般值位置不间接读 —— 拿到「所指对象的地址」却被当成「所指的值」：int const &get(){ …
- [x] 🟢 **D82** 引用绑定到「引用变量」时 ABI 表示错（少/多一层间接）：int ip; int &a = ip; int &b …
- [x] 🟢 **D84** 构造函数（Ctor）读取「引用形参的值」时把实参的值当地址塞进引用槽 → …
- [x] 🟢 **D85** 「无用户声明 ctor 的类 + 恰好一个初始化子的直接列表初始化」S s{7}; 发射未定义的合成 ctor。D377 站实测已不复现：`S s{7}` → `7 0`、…
- [x] 🟢 **D87** ，line-map 该首错解除 → 该 TU 现 native PASS）类型模型不携带「指针 / 引用所指的 …
- [x] 🟢 **D88** 后置自增 / 自减的「旧值」被消费时拿到新值；以及 while 条件被提取时节点头块的普通指令被整体丢弃：最小复现 …
- [x] 🟢 **D89** 数组元素成员自增簇（取证后确认与 D85 同根）。D377 站实测已不复现：原文那枚 `P p{7}; int a = p.n++;` 现在 `rc=0` 且值与 g++…
- [x] 🟢 **D90** ：char s[] = "hello"; 在 C++ native 路径下初值节点根本不存在（AST 里 …
- [x] 🟢 **D91** 复合赋值把左侧降两遍：lower_compound_assign 分解成 …
- [x] 🟢 **D92** 「非局部对象」的自增 / 自减一律硬错 increment/decrement of non-local …
- [x] 🟢 **D94** C 前端缺下标的类型判据。C11 6.5.2.1/1 把 `E1[E2]` 定义为 `*((E1)+(E2))`：一侧必须是「指向完整对象类型的指针 / 数组 / 向量」…
- [x] 🟢 **D95** C 前端的括号声明符 `(name)` 之后不接数组后缀 ⇒ `int (row)[3]` 解析不过。登记时的描述是猜的（原写「把形参的『指针指数组』解反成『3 个 int*』」）…
- [x] 🟢 **D96** 基数是引用的下标 int const &r; r[i]; 曾被一律硬错 subscripted value is …
- [x] 🟢 **D97** 前置声明在作用域注入的类型名被同名值形参 / 局部遮蔽未建模 → (op)->ident 的 (op) 被 …
- [x] 🟢 **D99** 指针 typedef 别名（tree = union tree_node ）作模板实参时，native …
- [x] 🟢 **D100** 匿名模板类型形参 template<typename> 的前置声明被 parser 降级 OpaqueStmt → …
- [x] 🟢 **D101** 用「仅前置声明、尚未定义的类模板」的 template-id 做 …
- [x] 🟢 **D102** GNU attribute 夹在「返回类型 / …
- [x] 🟢 **D103** 函数类型 typedef「声明符名被冗余括号包裹」形态 typedef RET (name) (params); …
- [x] 🟢 **D104** 函数形参声明成数组（T name[N] / T name[] / 多维 / const char s[N]）未按 …
- [x] 🟢 **D105** 函数类型 typedef（名后裸参数表 typedef RET name(params); 及 D103 括号形 …
- [x] 🟢 **D106** 类模板的默认模板实参只写在前置声明、定义里省略时被丢弃，少给实参的使用点报 template argument …
- [x] 🟢 **D107** 类成员函数体内非限定调用同名成员时，若本 TU …
- [x] 🟢 **D108** enum NAME : …
- [x] 🟢 **D109** 模板非类型形参的默认值只经 …
- [x] 🟢 **D110** decl-specifier 以 typename …
- [x] 🟢 **D111** 函数模板声明符形参表带默认实参（GCC wide-int.h:2224 template<typename T> …
- [x] 🟢 **D114** 类模板成员体里对成员别名类型的量调用函数模板时，裸别名名被当具体实参 bake 进顶层伪实体签名 → sema …
- [x] 🟢 **D115** 类模板实例化时嵌套类继承外层的 class_rename → …
- [x] 🟢 **D116** 函数 return 一个引用形参（以及一切「按值消费引用」，含 dcc 内置 <utility> 的 …
- [x] 🟢 **D117** 枚举类型从不前向登记 → 被模板锚点合成的实例类（其锚点排到枚举声明之前）在字段/ctor 默认实参处 …
- [x] 🟢 **D122** 嵌套类模板（类模板里的 member template class）实例化后短名不跟随 → unknown …
- [x] 🟢 **D125** 聚合（class）整体赋值 out = src; 当左侧是引用型变量时什么都不做 —— …
- [x] 🟢 **D126** 经地址（解引用 dp = sp）对聚合做整体赋值只有前 8 字节正确 —— >8 静默欠拷、<8 …
- [x] 🟢 **D130** 把类 prvalue 直接绑给引用形参时不物化临时量 → 段错误（rc=139）
- [x] 🟢 **D131** 类左值实参在构造重载决议中被配给不兼容的标量形参候选，精确匹配的拷贝构造被跳过 → 调了错函数、且值常常「碰巧对」
- [x] 🟢 **D132** 命名空间作用域上带实参的构造声明 `W w (g);` 被当类型名解析 → unknown class type: …
- [x] 🟢 **D134** enum X : <整型别名名> 时底层整数经 enum_underlying_type → …
- [x] 🟢 **D135** >8 字节聚合按值返回（SysV Integer-class，交付 rax:rdx …
- [x] 🟢 **D136** 尺寸 ∉ {1,2,4,8} 且 ≤8 的奇数字节聚合（packed 的 3/5/6/7 字节）经地址整体赋值 …
- [x] 🟢 **D152** 返回端「小尺寸（≤ 8）聚合以值交付」那条判断在分类前不剥 no-op Cast —— …
- [x] 🟢 **D154** 块作用域变量的声明初始化若落在内层块（非函数体顶层），走的是 …
- [x] 🟢 **D158** dcc 按扩展名判定输入语言的表与 GCC 不一致 —— src/driver.rs 的 C++ 判形历史上只认 …
- [x] 🟢 **D159** C++ 前端对「块作用域（语句级）声明」不消费声明符 ()／名字之后的尾随异常规格与后置属性 —— …
- [x] 🟢 **D160** [namespace.rat] inline namespace 双层不支持 —— (1) parser 顶层分流 …
- [x] 🟢 **D161** [keyword.alt] GNU 下划线关键字拼法 __decltype ／ __decltype__ 不被 …
- [x] 🟢 **D162** [except.spec] 旧式动态异常规格 throw() ／ throw(T) 不被 C++ 前端消费 —— …
- [x] 🟢 **D163** 运算符函数（尤其分配函数 operator new／operator delete）声明符之后的尾随修饰不被消费 …
- [x] 🟢 **D164** C++17 [dcl.inline] 变量上的 inline 前缀不被消费 —— …
- [x] 🟢 **D165** 前导存储说明符 inline／static 之后的 constexpr 不被顶层「函数 vs 变量」前瞻跳过 —— …
- [x] 🟢 **D166** __builtin_fabsf128（作用于 __float128）未登记入内置符号表 —— 与 …
- [x] 🟢 **D167** extern "C"／extern "C++" 块（RawExternC）内的未实例化类模板不被 …
- [x] 🟢 **D168** extern "C"／extern "C++" …
- [x] 🟢 **D169** 类模板成员别名模板的限定引用 Tpl<Args>:: [template] member<MArgs> 不被 …
- [x] 🟢 **D170** 非类型模板实参的全特化在注册侧与使用侧走两套编码, find_full_spec 按 type_key …
- [x] 🟢 **D171** auto 函数声明符形态（[dcl.spec.auto]）整体不被 parser 接受 —— 语料 …
- [x] 🟢 **D176** configure 不接受 dcc 为 C++14 —— 已闭合：`scripts/configure_cxx14_probe.sh`
- [x] 🟢 **D177** C++ 运行时缺 …
- [x] 🟢 **D178** GNU 属性写在声明符后缀位（数组维之后、= 之前）时整条声明降级 Opaque
- [x] 🟢 **D190** `extern` 的对象声明不是定义，而命名作用域的定义必须是外部链接的强符号 —— 两侧一起翻才成立（`D414` 站顺带量到，与本站同一条规则的两半，因此同站落地）。
- [x] 🟢 **D192** 链接期常量初值折不出 sizeof(类) / offsetof(T,f)
- [x] 🟢 **D193** C++ 侧完全不建模位域 ⇒ 所有含位域的 GCC 类型布局都是错的
- [x] 🟢 **D194** namespace 作用域的「原型 + 定义」落下两个符号 ⇒ D175 的链接性合并无从发生
- [x] 🟢 **D195** 不要求完整类型的地方照样强行实例化 ⇒ 依赖基类还没完整就实例化, D179 修完仍卡在下一墙 D179 让 …
- [x] 🟢 **D196** 类内 static const 成员的初值引用另一个类的编译期常量时折不出 ⇒ 使用点把类名当左值
- [x] 🟢 **D197** 数组边界写成限定类常量时不报错而是把对象排小
- [x] 🟢 **D198** 类模板偏特化在「实参本身是模板特化」且「偏特声明晚于使用点」时既不实例化也不被选中 —— **按实测闭合**（2026-11-08 复量，历史站已修、台账未落账）：已下线的进度文档开头明确「**D198 已闭合**，下文 2026-10-15 的记录就此作废」（该站把结构化 `PatternArg::Spec` 匹配接进 `pick_partial`）。本轮 `.work_tmp/st_goal_cpp/recheck_walls.tsv` 的 `W1`（wide-int 形状的 `traits<wi<storage<T>>>` 偏特：实参嵌套模板特化 + 偏特声明晚于使用点）与 `W2`（`traits<box<T>>`）两形 g++/dcc 均 `rc=0` 且链接跑值一致（`sev=1` ⇒ 偏特被选中）。台账 🔴 条目系过期登记，按「实测已不复现」搬 🟢（先例：🟢 `D85` / `D89`），**本轮未改任何生产代码**。
- [x] 🟢 **D199** static 数据成员被当成子对象字段排版
- [x] 🟢 **D200** 常量折叠够不着「需要布局才知道的 sizeof」⇒ D197 之后真实边界全线硬错 D197 …
- [x] 🟢 **D297** ① 静默错值 `via_ref=7` 得 `2` —— 真身是 `D323`（块作用域 static 的聚合初值被丢）
- [x] 🟢 **D310** `decltype(expr)` 成为真正的延迟类型（类型位置 + `::` 前缀两处消费点）
- [x] 🟢 **D311** `T&&` 有独立类型身份（链接名 `f_Ri` / `f_RKi` / `f_Oi` 三个不同地址）
- [x] 🟢 **D312** 对象自身的顶层 cv 不进类型 ⇒ `&c` 得 `int*`、`f(c)` 实参得 `int`（判据 `p1`–`p4`）
- [x] 🟢 **D313** `decl-specifier-seq` 在类型之后不接受 function-specifier（`int constexpr g(){}` 等 7 枚形全过；探针块…
- [x] 🟢 **D315** `static_assert` 是模板使用点（把 22 条空过变成真检查；门禁读数因此 12→10，这是真实不是退步）
- [x] 🟢 **D316** 枚举量折不出值被当正常值发射（`answer<E_A>::value` → `movsxd -88(%r13)` 读未写栈槽，每次运行不同数）；双向复验：反例 `== 66` 硬报…
- [x] 🟢 **D318** 接受四枚链接选择标志；实测 libiberty 的 `configure` 已走完（不再 `GCC_NO_EXECUTABLES`）
- [x] 🟢 **D319** 右操作数暂存号有了退路，而且发射期不再向池发号。两层根因一起修：① 旧兜底 `alloc_temp()` 发出去的 callee-saved 号从不归还（同一段只…
- [x] 🟢 **D320** 常量求值第一次有「对象」([expr.const]/5)：字符串字面量与具名 `constexpr char[]` 是内容已知的数组，于是 `"ab"[1]`、`*s`、…
- [x] 🟢 **D321** sema 无限吃内存（真实 112 行 TU 把进程撑到 2666 MB 后被 OOM killer 静默杀死）⇒ 实例化深度与书写深度共用 `MAX_TEMPLATE_DEPTH`…
- [x] 🟢 **D321** 真实 GCC 容器头（`gcc/vec.h` / `gcc/hash-table.h`）让 sema 阶段内存无上界 —— **11-08 两面收口、按实测搬 🟢（计数 103→102）**：① SSA/native 不收敛面（`makeucnid`）由 `rebuild_flat` 三道同源判据 + `Unreachable` 显式跳函数尾闭合，生成器 230566 B 与 g++ 逐字节一致；② sema 面 `W3`/`W4`（无限递归模板）原 30s 超时 —— 根因是 `instance_name_depth` 只数实例名前缀层数，而 `deep<0> → deep<N+1>` 生成的是**平铺编号**实例（`__dcc_template_deep_n36738`），深度恒 1 ⇒ 旧闸永不触发。本轮在 `src/cpp/native.rs::instantiate_class_ref` 加 `class_inst_counts`（同一模板的不同特化数 = 链长的保守上界），撞 `MAX_TEMPLATE_DEPTH` 走 `resource_limit` **硬报错**（不是静默截断；`minted_body_local_types` 注释排除的正是后者）。复量 `W1`/`W2`/`W3`/`W4` 四形全 SAME，`W3`/`W4` g++ `rc=1` / dcc `rc=1`（`template instantiation depth 901 exceeds limit 900`）；册 `d321_flat_numbered_instantiation_chain_is_bounded`（101 层合法 / 951 层硬拒，带终止特化故牙确定性回红），摘判据实测 FAILED 0.29s 后复原；门链 8 步全绿（lib 3648/0、integration 1372/0、errors 26/0、conformance/libiberty 逐字同基线）、libcpp 13/16、`makeucnid` 跑值仍逐字节一致。细节已并入本文件与 `docs/dcc_build_gcc_verify_report.md`。
- [x] 🟢 **D322** `-fsyntax-only` 落在「接受并忽略」臂里：静默做完整编译（D318 同一条臂的反面）—— 原表漏登记。
- [x] 🟢 **D323** 块作用域 `static` 对象的常量初值不物化（`static const int a[2]={5,9}` → `0 0`、…
- [x] 🟢 **D323** 块作用域 `static` 的聚合初值被静默丢弃 —— parser 两道 `is_static` 门
- [x] 🟢 **D324** 类内 `typename cond<…>::type` 成员 ⇒ `main` 被静默丢弃 + codegen `.expect("no main()")` SIGABRT…
- [x] 🟢 **D327** 类内 `template <…> friend struct X;` 被当成模板成员（[class.friend]/2 friendship 不产生成员）⇒ 头跳过交回既有…
- [x] 🟢 **D328** 类内「模板头 + 实体」改为一次分派：构造函数模板、转换函数模板、friend 模板（D327）各自交回既有臂；`gcc/wide-int.h` 三形全通
- [x] 🟢 **D329** 类内 brace 初值 NSDMI（`static const int zero {};` / `{1}`）：双向判据（正例 0 条 `not evaluatable`、反例硬报）…
- [x] 🟢 **D330** `__attribute__((target_clones))` 的 ifunc 夹具在 `-O2`/`-O3`…
- [x] 🟢 **D331** 类内的变参成员 `template <typename... Cs> constexpr poly_int (const Cs &...);`（`gcc/poly-int.h`）…
- [x] 🟢 **D332** C 后端的 `[conv.bool]` 判据从「每个位点各写一份」收成一份。本站先纠错：上一版这行写的是「语句级条件已正确，剩这两形」…
- [x] 🟢 **D334** 偏特化模式里的包展开匹配不上（`sum<N0, Nrest...>` / `pack<T, R...>` 两形实测 `g++` ACCEPT、dcc 只发「not evaluatable」警告） —— **本轮收口**（2026-11-08，按 GCC 源码优先级：L0/configure C++14 门队首）：`PatternArg` 加 `Pack` 一格（`parse_pattern_arg` 识别 `...` 后缀），`pick_partial` 让末段包吸收剩余实参并绑 `VariadicPack`；`pack_expand` 把`CppDecl::MemberVar` 初值接进 `expand_expr`，新增 `expand_tpl_args` 把`sum<N1toN...>::value` 摊成具体实参。修前正面两形的 7 条 `static_assert` 全是「not evaluatable」空转、反面两形把期望值写错也不拒；修后正面两侧 `rc=0` 且跑值一致、反面两侧 `rc!=0`（dcc 报 `static assertion failed`），`scripts/configure_cxx14_probe.sh` 的 `11__test_variadic_templates` 绿灯自此是**真检查**。册 4 本（`src/books/cpp_template.rs`）+ 腿 1 条（4 形，`tests/integration/cpp_lang.rs`）+ 牙 **5/5 全翻**；门链 8 步全过：lib 3641/0、integration 1370/0、errors 26/0、fixtures/attrs/rex OK、conformance `229=161+26+36+6`、libiberty `112/129`。
- [x] 🟢 **D335** `operator` 后面的 cv 限定 conversion-type-id 解析不了（`operator const R*()` / `operator const int()`…
- [x] 🟢 **D336** `_Complex` 交进标量：整条转换轴在树上没有出处（台账原来只写「`bool` 函数 return 一个复数」，实测远大于那一形）。先纠错：上一版这行把根因写成「return…
- [x] 🟢 **D337** `_Complex` 作 `&&` / `||` 的操作数。先纠错：上一版这行写「缺的是逻辑运算的分发没把复数操作数交给判据」—— 分发早就交给了判据（…
- [x] 🟢 **D338** 值从 SSE/GP 通道进 `long double` 对象时缺换轨那一步（`-O0` 与 `-O2` 同，实测五形）：`long double a = dd;`（dd 是…
- [x] 🟢 **D339** 同一函数里对同一个复数 lvalue 做两次交付、且两次里有一次落在 x87 通道时，`-O2/-O3` 读垃圾。本轮重新取证（不是上一版的宽口径描述）。
- [x] 🟢 **D340** `_Complex` → `_Complex` 的内型换宽度（连同它与整型内型之间的 4×4 矩阵）已落地。起点描述要反过来读（登记的「拓宽坏、收窄好」实测不成立）…
- [x] 🟢 **D342** 常量数组维度不做「正整数」判据：gcc 拒的形 dcc 收下，并且静默把负维度夹成 0 长数组。D95 站上顺手量的（全部 `-fsyntax-only` 实测，dcc…
- [x] 🟢 **D344** 登记的形状是错的，先纠正：`_Complex int ci = 3 + 4i; _Complex int v = ci;` 本站复测 12 个变体 × 四档（全局 / 局部 /…
- [x] 🟢 **D346** 值编号的「值身份」必须携带结果表示这一轴（由 `D339` 重新取证而来，同站一并修掉两条同族不同根的归一）。起点是 `D339` 那 4 格残量…
- [x] 🟢 **D347** 类内成员函数的声明符之前夹 GNU 属性时整条成员不被收下 ⇒ 曾是 `genattr.cc` /
- [x] 🟢 **D349** 类类型的 `->` 走 `operator->` 重载整条未实现：`rr->b`（`operator->` 返回 `const fmt *`）报…
- [x] 🟢 **D351** conversion function（用户定义转换函数）从未被调用 ⇒ 类对象交进
- [x] 🟢 **D352** `friend` 声明里声明符名带 `::` 前缀限定不被解析 ⇒ `D347` 修完之后
- [x] 🟢 **D355** `D352` 站之后 GCC 生成器组件的 top-1（`--component=generator` 实测 34 枚里 26 枚失败、14 枚的第一条错误都是这一句）
- [x] 🟢 **D358** `D355` 站之后 GCC 生成器组件的 top-1（实测 26 枚失败里 12 枚同文）
- [x] 🟢 **D360** `D358` 站之后 GCC 生成器组件的 top-1（实测 26 枚失败里的两条）
- [x] 🟢 **D362** 类作用域名字查找把 `static` 数据成员当成对象字段：成员函数体、限定名
- [x] 🟢 **D363** `explicit` 的转型函数仍参与隐式转换 ⇒ 接受面比 gcc 宽
- [x] 🟢 **D365** `D360` 落地之后的 generator 新 top-1（实测 9 枚 TU 同错）
- [x] 🟢 **D366** 命名作用域上需要动态初值的对象，其合成初始化函数 `__dcc_global_init_*` 在链接视图里失踪。
- [x] 🟢 **D370** 类模板实例的构造函数实体从不发射（`D366` 拆出来的第二根，另轴故不混修）。
- [x] 🟢 **D371** 标量的直接初始化形式在 parser 被摊平 ⇒ 「`T x(a)` 与 `T x = a` 是两种
- [x] 🟢 **D372** `explicit` 构造函数在拷贝初始化里仍被收，且非显式的转换构造函数从不调用
- [x] 🟢 **D375** 引用目标 (`const W &` / `W &&`) 的转换构造函数一条不落地不存在
- [x] 🟢 **D376** 赋值右侧的非类实参不调用转换构造 —— `w = 5;` 在 g++ 那里是
- [x] 🟢 **D377** 类类型数组用标量列表初始化交出一个运行期 SIGSEGV 的 `.o`（红线： rc=0 且产物是坏的）。`D372` 站实测
- [x] 🟢 **D378** 命名作用域类对象的动态初始化函数不看初始化式：`__dcc_global_init_<obj>` 里
- [x] 🟢 **D379** 用户声明的 `operator=` 在赋值位点被完全忽略 ⇒ 走的是隐式逐成员拷贝
- [x] 🟢 **D380** C++ 原生前端的写入路径完全不查 cv 限定 ⇒ 给只读对象赋值被静默接受
- [x] 🟢 **D381** 「无默认构造的类」声明数组/需要默认构造的对象不被拒绝（接受面比 gcc 宽）。
- [x] 🟢 **D383** 指针声明符上两个 cv 位置被合成一位，且方向正好记反 —— 符号级 `is_const`
- [x] 🟢 **D384** 块作用域 `static` 类对象的动态初始化登记不看初始化式：`= 标量` 与
- [x] 🟢 **D386** 命名作用域上的引用对象一条不落地不收：`const W &r = 4;` 静默交 4
- [x] 🟢 **D387** 默认实参不经任何初始化语境：`int f(W w = 7)` 交出 1
- [x] 🟢 **D388** 右值引用绑左值不拒 ([dcl.init.ref]/4) —— 三形实测 g++ 全部拒、dcc 全部 rc=0
- [x] 🟢 **D389** 对逗号式的结果取址被挡在 `address of complex expression`
- [x] 🟢 **D390** 块作用域同名局部复用全局符号（静默错值）。`D387` 站探针实测
- [x] 🟢 **D391** 函数模板的形参类型是命名空间作用域的枚举时，调用点解析不到模板
- [x] 🟢 **D392** 构造函数调用点不补默认实参（`D387` 站实测，函数那半边已由 D387 接通）
- [x] 🟢 **D393** 重载集里「带默认实参」和「不带」两个候选同时可行时，dcc 仍选一枚并发调用
- [x] 🟢 **D394** 实参多于形参不拒 ([expr.call]/2 的上界)：`D387` 站实测
- [x] 🟢 **D395** `f(void)` 与 `f()` 被当成两种函数类型（`D387` 站实测）
- [x] 🟢 **D396** 数组→指针 decay 不在重载排序之前发生（`D64` 站实测）。
- [x] 🟢 **D398** brace elision（少写的花括号）整条建模：前端按叶子序摊平并补回括号
- [x] 🟢 **D399** 命名作用域 / 块作用域 `static` 的元素需要构造的数组仍按数据落进 .data
- [x] 🟢 **D402** 块作用域 `static` 的「元素需要构造的数组」——`D399` 拆出来的另一半，本站落地
- [x] 🟢 **D405** 「成员需要构造」被 `class_needs_construction` 混进「类自己有用户构造」
- [x] 🟢 **D408** mem-initializer 的空括号形 `h()` 不做值初始化的零填充（静默错值）。
- [x] 🟢 **D411** NSDMI（类内默认成员初始化）落地 —— `D408` 站值初始化落地后照出
- [x] 🟢 **D412** `new T()` 的默认构造可行性没有门 —— `D408` 站逐圈补 `require_ctor_entity`
- [x] 🟢 **D414** 构造调用的引用形参按地址交付被抄成四份、其中两份漏抄 ⇒ 转发构造整族塌成
- [x] 🟢 **D419** `new` 的类型-id 拼写两头各缺一臂 —— `D412` 站的矩阵件实测
- [x] 🟢 **D423** 拒绝诊断不点名使用点 —— 同一句话在真实头文件里可以出现在几十个点
- [x] 🟢 **D424** 「这类对象拿不出默认构造」那一问的判据本身补上 [class.default.ctor]/1 的
- [x] 🟢 **D425** mem-initializer-id 要按名字查找决议成「哪个子对象」，不是拿去与基类符号名 /
- [x] 🟢 **D426** 非模板类的成员模板：登记那一半起点时就是好的 —— 类外定义解析成 `MemberFn { class: "S" }`
- [x] 🟢 **D427** 「这一枚子对象必须按写出来的实参被构造」立成一句问话，五圈共问它
- [x] 🟢 **D429** 隐式拷贝/移动构造从来不是 dcc 候选表的一员 —— `D427` 站为躲假拒而放过的
- [x] 🟢 **D431** 文件作用域的函数式初始化对象 `DD e(1);` 整条被读成不透明声明 —— `D424` 站
- [x] 🟢 **D434** prvalue 初始化一个对象时 dcc 仍发「临时量 + 一次拷贝」，而 g++ 直接在目标存储上
- [x] 🟢 **D436** mem-initializer 的 id 写成 template-id 时整条成员声明不解析
- [x] 🟢 **D437** mem-initializer 的 id 写成裸模板名而基类是它的特化时，决议认不出那个基类
- [x] 🟢 **D438** 实例类的拷贝初始化被自己那条 catch-all 成员模板构造抢走 —— `D413` 第①片
- [x] 🟢 **D439** 带用户拷贝构造的类做标量→类的直接初始化时多拷一次，而且读数随 TU 内其他构造而变（`D413` 站照出；`D625`/`D3` 站按同一句复跑闭合） —— `D413`…
- [x] 🟢 **D440** 模板模板形参 (G11) 的头段代入：模板体里 `Container<T>::f(x)`
- [x] 🟢 **D441** `::name<Args>(x)` 整条调用被解析成关系运算 —— 语料现场
- [x] 🟢 **D442** 成员类型名查找不下钻基类链 —— `default_hash_traits : T` +
- [x] 🟢 **D443** 别名限定的嵌套类型（`mem_map_t::iterator`，`typedef hash_table<H> mem_map_t;`）
- [x] 🟢 **D444** native 侧「别名当限定头」不折：`resolve_member_aliases` 只认类名做头段
- [x] 🟢 **D445** 实例体内的成员别名限定（`map_t::iterator`，`map_t` 是本类里的 typedef）
- [x] 🟢 **D446** 两跳成员别名的依赖判定：D445 之后 `d114_inherited_member_alias_arg` 反而
- [x] 🟢 **D447** 偏特化体丢弃访问说明符 —— `parser.rs` 的偏特化类体循环把
- [x] 🟢 **D448** 继承来的默认模板实参按形参名并入 —— [temp.param]/12 说默认实参写在声明
- [x] 🟢 **D449** 实例的嵌套类与「按值持有它的另一枚实例」互为完整性要求，dcc 的
- [x] 🟢 **D451** 摊平后的嵌套实例名丢了「包围类必须先发射」这条边 —— 它是 `D449` 那堵墙的
- [x] 🟢 **D452** 按值字段环路打成编译器自身栈溢出 —— 修前实测
- [x] 🟢 **D454** 析构体收尾给类类型子对象发 `<class>_dtor_base` 之前，必须先问
- [x] 🟢 **D455** `return` 表达式的求值与块内自动存储期对象的析构先后排反 —— 两侧都是静默错值。
- [x] 🟢 **D456** 「编译通过的 11 枚」里有 3 枚的产物链不上 —— 由 `D454` 之后新增的
- [x] 🟢 **D459** 使用点要求的那一枚构造重载从未物化，调用点落回裸名撞进隐式默认构造
- [x] 🟢 **D460** 实例类的成员模板构造不进候选表 ⇒ `T x(a, b);` 交不出那一枚构造
- [x] 🟢 **D461** 单枚实参的直接初始化不登记构造需求 —— `D460` 的夹具减形时照出
- [x] 🟢 **D462** 拷贝初始化里那枚转换构造从不调用 ⇒ 交出未初始化的对象
- [x] 🟢 **D463** 拷贝构造的身份判据只看首形参 —— `too few arguments to function
- [x] 🟢 **D464** [class.copy.ctor]/1 的前半句没有牙齿 —— 「拷贝构造是一枚非模板构造函数」
- [x] 🟢 **D465** 构造需求的实参没有折开 typedef 别名 ⇒ 模板 id 形参那一类候选一枚都代不出
- [x] 🟢 **D466** 「返回类型写成别名 + 返回式是一枚重载运算符的积」那一族从不问对构造句
- [x] 🟢 **D468** `generic_wide_int <wide_int_ref_storage <…> >` 只落下一枚不完整的实例
- [x] 🟢 **D469** 引用形参那一档从不往下问一层构造需求 —— `D468` 落地后减形停下的那一句
- [x] 🟢 **D470** `wi::to_poly_wide` 的 `return` 交不进它的返回类型 —— `D469` 落地后语料的榜首
- [x] 🟢 **D471** 形参是指针时，任何整数都被判成可行 —— `D469` 站写反向件时照出来的
- [x] 🟢 **D475** `D470` 落地后语料的新榜首：类源交进类形参那一问在 native 通道里没有发出
- [x] 🟢 **D477** `D475` 落地后 generator 的新榜首：委托构造那一族 13 枚（两形）
- [x] 🟢 **D478** 「指针族源交进整型族目的」从来没有判据 —— `D471` 那条轴的镜像
- [x] 🟢 **D480** `D477` 落地后语料那 13 枚 TU 的真断点：委托实参表里那枚
- [x] 🟢 **D481** 一枚光的花括号当表达式用时，被初始化的对象从来没有被造出来 ⇒
- [x] 🟢 **D483** `D481` 那条花括号问句没接上的那一圈 —— 落地时登记的本条写作「实参位的
- [x] 🟢 **D485** 构造实参那一圈收花括号了：`D483` 落的是调用实参圈
- [x] 🟢 **D486** 花括号构造实参在两个位点上进不到 `D485` 那一圈，各自仍是响亮假拒
- [x] 🟢 **D487** `nullptr` 在 parser 就折成 `CppExpr::IntLit(0)` ⇒ 类型层没有 `nullptr_t`
- [x] 🟢 **D488** 「不同所指类型的指针互转」在隐式圈里也不拒 —— `D471` 未闭合清单里那形
- [x] 🟢 **D489** 显式转型不查宽度规则 —— `reinterpret_cast` 那一挡要求目标整型不窄于
- [x] 🟢 **D490** `?:` 的常量条件折叠把未取用那一支的类型与判据一起丢掉
- [x] 🟢 **D491** 两处写端不在 sema 的交付位问不到 `D478` 那一问（`D471` 未闭合清单里剩下的 两形，本站逐形判过并点名「为何不能在同一尾上接」）
- [x] 🟢 **D492** 「这枚类有没有转型函数」在合成实例类上证不出，而枚举的类型身份在
- [x] 🟢 **D495** 一枚类里有两枚只差 tag 形参的构造函数模板时，注册表选中并物化的是
- [x] 🟢 **D496** 带基类的类走 `T ()` 那一形（[dcl.init]/5 的值初始化）时，隐式默认构造
- [x] 🟢 **D499** `D480` 落地后 generator 榜首那 13 枚 TU 的新首错：委托 mem-init 里那枚
- [x] 🟢 **D508** `D499` 落地站照出、本站落地：写进对象里的赋值，它的结果值有了主人
- [x] 🟢 **D509** `D499` 落地站照出、本站落地：命名转义到一枚类对象目的也是一枚临时量
- [x] 🟢 **D511** `D508` 落地站照出、本站落地：类别名对象的整体赋值结果是一枚 lvalue
- [x] 🟢 **D512** `D508` 落地站照出、本站落地：位域没有可直接寻址的存储，交回的那一枚值
- [x] 🟢 **D516** `D509` 落地站照出、本站落地：元素位要的不仅是「问」，还要「交」
- [x] 🟢 **D517** `D517` 取证站补上使用点、`D652` 站推倒墙
- [x] 🟢 **D521** `D512` 落地站照出、本站落地：自增/自减的基数只求一次
- [x] 🟢 **D524** `D521` 落地站照出、本站落地：前缀自增/自减的结果是一枚 lvalue，而标量
- [x] 🟢 **D525** 赋值的结果也是一枚 lvalue，而标量那一支按值交付
- [x] 🟢 **D526** 引用绑定没问类型 / cv-限定符的可行性
- [x] 🟢 **D528** 赋值左侧的成员访问，其基数是 class 右值时压根没有「那一格」可写 —— 过收换来的是一跑就崩的 `.o` 与写进临时量
- [x] 🟢 **D529** 下标的基数自己是数组类型时被按聚合值物化：读一直是对的，写全落在栈上副本里 —— `D80` 那条「值 vs 地址」轴的这一格。
- [x] 🟢 **D530** 「引用类型的成员访问」作左值基数时，地址那一圈交出的是存放地址的那个槽
- [x] 🟢 **D534** 标量的 cv 限定符不在 `CxxType` 的类型
- [x] 🟢 **D535** 经 typedef 进来的标量 cv 既不进类型也不进符号
- [x] 🟢 **D536** 写进「不从符号来的那一格」不问 cv
- [x] 🟢 **D538** 数组到指针的退化把元素 cv 丢了
- [x] 🟢 **D539** 两支都合式时不比较 qualification conversion 的档位
- [x] 🟢 **D544** 择优那一问读不到「不从类型来的那一格 cv」：引用绑定的 `const T&` 与 `T&` 同落 identity
- [x] 🟢 **D549** 构造实参交进「另一个类」的引用形参时不问 cv 可行性
- [x] 🟢 **D552** const 对象调非 const 成员不拒（`this` 那一格的 cv 可行性没问）
- [x] 🟢 **D553** 非 const 左值引用形参接 prvalue 没人问：自由函数、转换构造、标量三形全过收
- [x] 🟢 **D554** 可行性筛只在两条决议臂上兑现 —— 成员 / 静态成员 / ADL / 模板调用那四条仍把合法调用换成假拒
- [x] 🟢 **D555** 静态成员经「对象拼写」调用时被当成带 `this` 的实例成员降实参
- [x] 🟢 **D556** class 临时量当成员访问的基数时，「全表达式末冲刷待析构临时量」那一格终于有了通道 —— 静态与非静态两条路一起收
- [x] 🟢 **D558** 类类型的按值形参从不发析构 —— 一本账单独就能量出来
- [x] 🟢 **D559** 函数返回的类 prvalue 交进初始化时不省略；具名返回值也没有 NRVO
- [x] 🟢 **D560** 丢弃值的表达式语句把调用一起丢掉 —— 求值整条消失，不是「跑在错时机」
- [x] 🟢 **D561** 闭包对象被调时降成间接调用，于是 `lam (args)` 一律假拒 —— **Step 8 队列 ② 本轮补齐 [conv.func]/1**（2026-11-08，按 GCC 源码优先级）：无捕获 lambda 交进同型函数指针（`libcpp/errors.cc:365` `cpp_auto_suppress_diagnostics`）此前整条轴没建模，dcc 报 `cannot convert '__dcc_lambda_0' to 'bool (*)(...) *' in assignment`。本轮在 `src/cpp/sema.rs` 加一座判据 `conv_func_thunk` + `udc_convert` 统一出口，并为「无捕获且非泛型」闭包用既有 `build_function` 铸 `__dcc_lambda_thunk_N`；有捕获 lambda 与命名空间作用域 lambda（D561 wall）两侧仍拒，普通函数对照未动。尺 10 形 `8 DIFF/2 SAME → 9 SAME/1 DIFF`（残面 L9 归本 D561），`gcc_tree_cpp_probe.sh --component=libcpp` 实测 **11→12 通过 / 5→4 失败，`errors.cc` 整枚 TU 通过**。册 2 本（`src/books/cpp_sema.rs`）+ 腿 1 条 + 牙 4/4；门链 8 步 lib 3645/0、integration 1372/0、errors 26/0。按台账口径此格**不单独立 D 号**，故 🔴 计数不变（仍 103）。
- [x] 🟢 **D563** 复合赋值的左操作数读数排在右值求值之前 —— 右值对同一标量的写被覆盖
- [x] 🟢 **D564** 分支之后的嵌套块里，字符数组的字符串初值被当聚合整块拷贝 —— 拷进数组的是 `.rodata` 的地址字节
- [x] 🟢 **D565** 块作用域的「边界未知数组 + 非花括号初值」被收
- [x] 🟢 **D566** 文件在 `}` 之前结束被收
- [x] 🟢 **D568** 相邻字符串字面量的拼接按执行编码而不是按前缀同一性判定 —— 窄串在前时带前缀的一条被误拒，`L"a" u8"b"` 反而被误收
- [x] 🟢 **D569** 假分支里的 `#pragma ...` 仍被执行
- [x] 🟢 **D570** 同一枚虚方法被登记两次时槽号被抬成 `virtual_methods.len()`，sema 槽号与 vtable 布局分叉
- [x] 🟢 **D571** 成员运算符声明上的 `virtual` 被 parser 剥离即遗忘 ⇒ 虚 `operator()` 不进 vtable，经基类引用调用静默静态绑定
- [x] 🟢 **D572** 引用接收者的成员调用把 `this` 取成「指向引用的指针」⇒ 虚调用查不到 vtable 槽，回退 sema 槽号后越界
- [x] 🟢 **D573** 非 const 对象上调 const 成员在重载裁决里被排除，宽容回退选错候选
- [x] 🟢 **D574** 数组元素上的成员调用：`this` 取址被折成指针算术 ⇒ `Index` 那一格的 cv 读不到（`const` 数组元素假收），成对重载还静默选非 const 支
- [x] 🟢 **D575** 泛型 lambda：闭包类的 `operator()` 是成员函数模板，每个推导后的调用签名各要一份单态化
- [x] 🟢 **D576** 模板的类型实参与偏特化模式都不带对象自身的顶层 cv ⇒ `is_same<const int, int>` 判真、`Q<const T>` 永远匹配不上…
- [x] 🟢 **D578** 纯虚函数的 vtable 槽位放的是共享陷阱 `__cxa_pure_virtual`，不是它的实现链接名
- [x] 🟢 **D579** `= default` 的构造函数是这条构造的*定义*，实体必须由编译器兑现出来
- [x] 🟢 **D580** `= default` 的赋值运算符是这条运算符的*定义*，实体必须由编译器兑现出来
- [x] 🟢 **D583** 二元运算符的候选排序不看操作数的值类别：同型两枚里按声明序取
- [x] 🟢 **D591** 限定链最后一跳落点是 嵌套枚举时，交回的类型丢了属主，于是同一个枚举在不同宿主里一会儿解得出、一会儿解不出
- [x] 🟢 **D592** 模板实参时不折成目标类型，于是 `is_same` 那一族偏特化选不中，交回的是「不相等」这个错值
- [x] 🟢 **D593** enum-head（[dcl.enum]/1 `enum-key enum-head-name? : type-specifier-seq?`）在 parser 里被手抄成
- [x] 🟢 **D594** 限定链末跳取到「另一枚实例的成员枚举」时，那个摊平名的符号登记排在消费者之后就没实体
- [x] 🟢 **D595** 曾是榜首那一句，且登记时把根因认错了方向，按实测就地更正
- [x] 🟢 **D597** `nested_type_in_class` 把 `Enum` 与 `TypeAlias` 并成同一臂、交 `sym.ty`，而枚符号的 `ty` 正是
- [x] 🟢 **D598** 没有 enum-base 的枚举作位域时，符号性按有符号算；g++ 在这种形上取无符号
- [x] 🟢 **D600** `typedef` 写在类体里、目标又是本类的成员类型时，别名从不解到目标 —— 类、union、枚举三形同红
- [x] 🟢 **D601** 类内以「枚的短名 `::` 枚举量」取枚举量时，那枚短名解析不成作用域（交回 `<not a class>`）
- [x] 🟢 **D602** 实例体里成员枚举量的初值写成非类型模板参数时从不代入，枚量读回 0（静默错值）
- [x] 🟢 **D603** 限定枚名写在非类型模板实参上时，「折不出」的第一现场不在实例体的作用域链，而在折叠发生的时刻
- [x] 🟢 **D605** 类内 `static const` 的初值写成「枚名 `::` 枚量」时读取口答不出 —— 使用点先于那一遍重折，就退化成
- [x] 🟢 **D607** 两枚同名的成员枚举住在不同类里时，一枚类内的常量初值会取到别人家的值
- [x] 🟢 **D608** 成员枚举只有在被某枚非静态数据成员的类型引用时才被前置登记 —— 「初值引用枚量」那一族因此全部
- [x] 🟢 **D609** 类内 `static const` 的初值引用本类之外的具名常量时整条折不出 —— 基类成员、命名作用域 `const`
- [x] 🟢 **D610** 非类型模板实参写成「相对限定名」时注册表侧折不成值，实例按名建键，实例体里数组边界退化成 1 字节
- [x] 🟢 **D611** 相对枚限定拼写被外层同名枚遮蔽时，sema 的读取口按短名全局扫，把外层那枚枚量安上来
- [x] 🟢 **D612** 同一 TU 里两枚同名成员类模板分属不同普通类时，连完全限定拼写的静态成员访问都解析不到
- [x] 🟢 **D613** 注册表手上没有「书写点的作用域」这一块事实，两形因此修不动
- [x] 🟢 **D614** 别名模板表按声明短名登记 ⇒ 两个命名空间各一枚同名别名模板并成一格，限定书写两形都折到
- [x] 🟢 **D615** 成员模板的裸名回退只看「本 TU 里这枚名字有几个属主」，从不看「使用点在不在那一层的包围链上」
- [x] 🟢 **D616** 显式特化类体的成员模板从未进注册表 —— `collect_templates_from_decl` 的
- [x] 🟢 **D617** 链尾实例的成员函数体里再写一条链时，被访问的静态成员落不进查找
- [x] 🟢 **D618** 成员模板的显式模板实参调用没有请求点 —— 两种书写各缺一半
- [x] 🟢 **D619** 对象表达式的静态类型补不全时，成员模板的宿主键落空
- [x] 🟢 **D621** 显式模板实参撞上「标量 / 指针」同名重载时，候选选择仍按 `D279` 的保守否决走，选中第一条
- [x] 🟢 **D623** 嵌套类体收尾从不合成隐式默认构造与隐式析构
- [x] 🟢 **D624** 嵌套类的基类子句写成限定名时，那一枚基类被静默丢掉
- [x] 🟢 **D625** mem-init 与 `new` 两个落点不接「可省略同类 prvalue」那一句问话
- [x] 🟢 **D627** 基类 mem-init 的两格都就地构造 —— 非首基问静态偏移，虚基问 vbtable，而虚基那一格要先有构造器入口那次 vptr 写
- [x] 🟢 **D629** 当场折掉的整数字面量把类型记成 `int`，而表里写着真正的返回类型
- [x] 🟢 **D631** 引用绑定一枚按值返回的调用结果时整条假拒；按值实参的临时量多毁 —— `const P& r = mk ();`（以及 `const P& r = id (P (4));`）g++…
- [x] 🟢 **D632** 元素需要析构的自动数组在作用域末一条析构都不发
- [x] 🟢 **D633** 自动数组的元素在栈展开时一条都不销毁
- [x] 🟢 **D634** `return 形参;` 少跑一次移动构造：结果对象被按字节交付，于是值也是错的 ——…
- [x] 🟢 **D639** 虚基类子对象在析构收尾里一条都不毁 —— 一格 `Unsupported` 长出三道代理豁免，把销毁整件事做没了
- [x] 🟢 **D640** `delete` 把子对象指针交给 `operator delete` —— 析构跑对了，释放的却是错的那一格
- [x] 🟢 **D645** 绑到引用形参的那枚物化临时量一条析构都不发 —— 修法的第一步不是补销毁，是撤掉那枚多出来的拷贝
- [x] 🟢 **D646** 按值类形参的载体归被调方销毁 —— 计数对得上、时机差一句，而撤掉它之后另有两格「其实一直没人毁」
- [x] 🟢 **D647** 控制语句的条件里那枚临时量毁在分支之后，g++ 毁在分支之前
- [x] 🟢 **D649** 循环条件里的类临时量每轮构造一次、整条循环只毁一次
- [x] 🟢 **D650** `for` 初始化域里的类局部量被两条路 各自接手：`break` 毁两条、`continue` 毁掉一枚还活着的对象
- [x] 🟢 **D652** 它就是 `D517` 那堵十三枚 TU 的墙的根
- [x] 🟢 **D656** 两枚同元数的变参重载并存时，绑定按声明序抢位， 类型根本收不下实参的那一支被选中
- [x] 🟢 **D661** `const` 写在 `decltype (...)` 之前时整条解析失败，而 `volatile` 同一问一直是对的
- [x] 🟢 **D662** `decltype` 起手的自由函数声明/定义在顶层分发器那一圈整条落空
- [x] 🟢 **D664** `decltype (auto)` 的「不可 cv 限定」那一问住在类型解析器里，而变量说明符那一条路先把 cv 剥掉
- [x] 🟢 **D665** `__restrict` 落在非指针类型上没人问，两侧同收而 g++ 响亮拒绝
- [x] 🟢 **D667** 返回类型位与括号声明符位的 `* __restrict` 不被顶层 token 前瞻认识，合法程序被拒
- [x] 🟢 **D668** 同一问在 C 前端根本不存在：六形 gcc 响亮拒绝而 dcc 收下并写出产物
- [x] 🟢 **D669** 括号写法「指向数组的指针」整条没有路 —— 首错落在数组上界那一格
- [x] 🟢 **D670** 同一层第二枚 `__restrict` 静默收下并写出产物，g++ 交 `duplicate cv-qualifier` —— **2026-11-09 收口**：`src/cpp/parser.rs` 的 cv 限定符序列在两座都有重复检测——（1）`finish_type_layers` 的声明符层循环按 `pending` 位查同层重复 const/volatile、用独立 `seen_restrict` 查重复 `__restrict`，并随每层 `*` 清零（与 `pending` 同边界）；（2）说明符前置圈复用 `seen_cv`/`seen_restrict` 查前置重复。局部作用域原本因 `is_local_var_decl_start_impl` 的声明符形状判定不跳过 `__restrict` 而把 `int * __restrict p` 误判成「非声明」降级 OpaqueStmt，本户顺手让那一圈也跳过 `TokKind::KwRestrict`，于是局部也能走到 `finish_type_layers` 检测。三枚信息 `duplicate cv-qualifier` / `duplicate 'const'` / `duplicate 'volatile'` 与 g++ 字面逐字对上（含列号，如 `int * __restrict __restrict` 落在 `1:30`）。**不增诊断码、不另立宽度表**。册 1 本（`src/books/cpp_parser.rs`：两座座位 + D665/D661 绿座连坐 + 局部 lookahead 残面，三测试全过）；全仓册测试 `lib 3653/0`、`_books` 过滤 60/60 过、零回归（D661 钉的「const 与 volatile 合进同一圈、finish_type_layers 一义两读者」未动）。门链：构建 + 全册测试零回归（本户只动 `parse_mangle_type_depth` / `finish_type_layers` / `is_local_var_decl_start_impl` 三座，既有 cv 合并与 D665 问句一枚未摘）。
- [x] 🟢 **D671** 返回类型写成右值引用时 `return` 的绑定不问「交出去的是不是左值」 —— **2026-11-09 收口**：`src/cpp/sema.rs` 的 `build_stmt` Return 臂里加一座判据——当 `fn_ret_ty` 是 `RValueRef` 且返回表达式是**源左值**（`Ident` / 成员 / 下标 / `*p` / 限定名…）时拒，信息 `cannot bind rvalue reference of type '…' to lvalue of type '…'`（与 g++ 字面同义）。`T&` / `const T&` 返回仍合法（只钉 RValueRef 这一支），纯右值 `return T{};` 与 xvalue `return std::move(x)` / `static_cast<T&&>(x)` 也不误伤。关键坑：dcc 把类纯右值物化成 `Local` 因而 HIR 上像个左值，故判据用**源** `CppExpr` 的左值性（`cpp_expr_is_glvalue`）而非 HIR —— 残面：`return g();` 且 `g` 返回 `T&`（调用结果是左值引用）那种左值不在枚举里，本户不收，留给「调用返回左值引用的整体左值性」红线。**不增诊断码、不另立宽度表**。册 1 本（`src/books/cpp_sema.rs`：一座座位 + return 强制路线绿座 + RValueRef 不泛化到 LValueRef 残面，三测试全过）；全仓册测试 `lib 3656/0`、`_books` 过滤 63/63 过、零回归（返回强制 `coerce_scalar_dest` 路线未动）。门链：构建 + 全册/sema 测试零回归（本户只动 `build_stmt` Return 臂与新增辅助 `cpp_expr_is_glvalue`）。
- [x] 🟢 **D674** `decltype` 的操作数不认逗号表达式：组里有 `,` 时四类住处全红
- [x] 🟢 **D676** C 前端的块作用域声明起始表不含 `restrict` 那一类：合法形被拒、非法形撞在别处
- [x] 🟢 **D677** C 前端不收「空声明」：gcc 一句 warn 而 dcc `E0004 expected identifier, got Semi`
- [x] 🟢 **D678** 空声明里连类型说明符都没有：gcc 按那一枚说明符分四句作答，dcc 一律停在 `E0003 expected type, got Semi`
- [x] 🟢 **D679** 两枚 storage class 撞在一条声明上：gcc 答的不是两句而是一张表（七句、四个格子），dcc 把整条判成「没有类型」
- [x] 🟢 **D680** 形参位与结构成员位上的 storage class：gcc 各问一次「这一位的允许集合」，dcc 两位都静默收下并写出产物（红线方向）
- [x] 🟢 **D681** `decltype ( (expr) )` 的那对括号在 C++ AST 里不留痕，于是 `[expr.decltype]/1` 的值类别一支（左值补 `T&`）对「未加括号实体」与「加括号实体」分不清 —— 实测 `decltype((x)) r=x; r=7; return x;` g++ 交 `7`、dcc 交 `0` —— **2026-11-09 收口**：`src/cpp/sema.rs` 的 `decl_type_of_expr` 在 fallthrough 加一座判据——当操作数**不是**「未加括号的 id-expression / 类成员访问」且是**源**左值（`x` / `*p` / `a[i]` / `x.m` 这类，复用既有 `cpp_expr_is_glvalue` 源形状判定，避开 HIR 把类纯右值物化成 `Local` 的坑）时补一层 `T&`（剥掉已有引用层再包，避免套第二层 `T&`）。「未加括号实体」这一信息在解析期用源码原文 `text` 是否以 `(` 开头钉死，落进 `DeferredDecltype::is_unparenthesized_entity`，再由两个消费方（`decltype(...)` 作类型键 / 作嵌套名前缀）喂给 `decl_type_of_expr`。效果：`decltype(x)`（未加括号实体）维持取声明类型 `int`、不补引用；`decltype((x))` 现补 `int&` 与 g++ 一致；`decltype((a[1]))` 补 `int&`；`decltype((T{}))`（类纯右值）不误补 `T&`（g++ 给 `T`）。**残差**：`decltype((std::move(x)))` 的 xvalue (`T&&`) 在源层与纯右值同形（都落到 `Call` / `StaticCast`），现有信息分不出，本站如实留作残差，不假装完成（要等 HIR 带值类别）。**不增诊断码、不另立宽度表**。册 1 本（`src/books/cpp_sema.rs`：一座座位 + D674/D652 绿座连坐 + xvalue 残面，三测试全过）；全仓册测试 `lib 3660/0`、`_books` 过滤 66/66 过、零回归（`decl_type_of_expr` 的 `QualifiedAccess` 声明类型一支与 D674 逗号值类别一支一枚未摘）。门链：构建 + 全册测试零回归（本户只动 `decl_type_of_expr` 一座 + 新增 `DeferredDecltype::is_unparenthesized_entity`，既有引用剥层与 `cpp_expr_is_glvalue` 真源一枚未碰）。
- [x] 🟢 **D357** 友元的声明符是类限定名（`friend void A::f();`）时本站比 gcc 窄——`parse_friend_decl` 只认「可选前导 `::` + 单 ident」，`A::f` 的 `::` 直接撞 `parse_param_list` 失败、整条成员声明降级 Opaque、本类尺寸/偏移全错（这是 `D352` 落地后剩下的另一半）—— **2026-11-09 收口**：`src/cpp/parser.rs` 的 `parse_friend_decl` 在「吃可选前导 `::` → `expect_ident`」之后补一枚 `while peek 是 `::`` 循环，把声明符名收成 `ident ('::' ident)*`（多段 `A::B::f` 一并吃），与 out-of-class 成员名同源拼接。**只动函数声明符那一支**（`friend class X;` 分支一枚未动；D352 的前导 `::` 友元函数支与 `friend class ...;` 支连坐保留）。**残差**：前导 `::` 与类限定并存（`friend void ::A::f();`）属病态不保证顺序；友元定义带体的落地语义属更大缺口不收；friendship 不改变 lower/sema 本户不碰。**不增诊断码**。册 1 本（`src/books/cpp_parser.rs`：限定名循环座位 + D352 绿座连坐 + 残面，三测试全过）；全仓册测试 `lib 3671/0`、`_books` 过滤 77/77 过、零回归（`friend void ::gt_ggc_mx(...)` / 普通友元函数 / `friend class X;` 既有路径一枚未摘）。门链：构建 + 全册测试零回归（本户只在 `parse_friend_decl` 函数声明符支加一枚 `::` 限定循环，类友元分支与 D352 两支一枚未碰）。
- [x] 🟢 **D356** `::` 限定的声明符（变量定义的限定名形式 `int N::y = 1;` / `int V::cnt = 0;`）不要求实体先存在——dcc 修前对未声明的 `int N::y = 1;` 静默落一枚凭空符号 `N::y`、产出 `.o`，g++ 报 `'N::y' should have been declared inside 'N'` —— **2026-11-09 收口**：`src/cpp/sema.rs` 的 `CppDecl::GlobalVar` 支路新增一座判据 `require_qualified_var_entity_declared`：名字带 `::` 的全局 / 命名空间级变量定义，若既不像**类静态数据成员**（`static_data_member_def_linkage_name` 命中，合法链路一枚未动），又查不到限定实体（`resolve_qualified_syms` 核验命名空间成员），就响亮拒绝；qual 是类但没过 static 判据（非静态成员）同样拒。不增诊断码，复用既有 "should have been declared inside" 口径。**残差**：块作用域里的 `int ::y = 1;`（g++ 报 "qualified-id in declaration"）不属于本户——它是 `LocalVar` 而非 `GlobalVar`，仍由局部声明解析撞 `expect_ident` 失败走 OpaqueStmt（已是错误，只是消息不如 g++ 精确），本户不重排局部路径；普通（非限定名）全局变量首行 `!name.contains("::")` 直接放行。**册 1 本**（`src/books/cpp_sema.rs`：判据座位 + 类静态/通用解析器绿座连坐 + 残面，三测试全过）；全仓册测试 `lib 3666/0`、`_books` 过滤 72/72 过、零回归（`static_data_member_def_linkage_name` / `resolve_qualified_syms` / `compute_linkage_name` 既有合法链路一枚未摘）。门链：构建 + 全册测试零回归（本户只在 `GlobalVar` 支路加一座存在性核验，复用既有 `static_data_member_def_linkage_name` 与 `resolve_qualified_syms` 两张真源）。
- [x] 🟢 **D359** `sizeof` / `alignof` 的 **type-id** 实参带数组后缀 `T[N]`（如 `sizeof(int[3])` / `sizeof(int[2+1])`）dcc 整条降级 OpaqueStmt，g++ 交整型常量（12 / 12）—— **2026-11-09 收口**：`src/cpp/parser.rs` 的 `parse_sizeof`/`parse_alignof` 在 type-try 支路补吃尾随数组维度——新增 `parse_type_id_array_suffix`：逐层吃 `[expr]`、边界用既有 `fold_int_const_expr` 折成 `usize` 包进 `MangleType::Array`。**只在基是真类型时认**：基若是未知名 `Class(x)`（即 `g[0]` 里的 `g` 这类值名）用 `is_known_type_name` 闸门挡掉、回滚走表达式路径（D358 的 `sizeof(g[0])` 不受影响）。**绝不改全局** `parse_mangle_type` / `finish_type_layers`，以不波及 `new T[N]` 与模板实参。**残差**：边界须为非负常量表达式，非常量回滚走表达式路径；多维 `T[N][M]` 由循环逐层包；`decltype` 等其它 type-id 位置暂未接此能力（只在 sizeof/alignof 支路）。**不增诊断码、不另立宽度表**。册 1 本（`src/books/cpp_parser.rs`：数组后缀解析座位 + D358 表达式路径连坐 + 残面，三测试全过）；全仓册测试 `lib 3663/0`、`_books` 过滤 69/69 过、零回归（`sizeof(g[0])` / `sizeof(*g)` / `alignof` 既有路径一枚未摘）。门链：构建 + 全册测试零回归（本户只动 sizeof/alignof 的 type-try 支路 + 新增 `parse_type_id_array_suffix`，全局类型解析入口一枚未碰）。
- [x] 🟢 **D682** `sizeof` / `alignof` 落到「引用类型的表达式」上答 8，g++ 按 [expr.sizeof]/1、[expr.alignof]/2 答被引用类型大小（如 `int& r; sizeof(r)` 得 4 而非引用本身 8） —— **2026-11-09 收口**：`src/cpp/sema.rs` 的 `ty_of_unary_type_operand`（`fold_sizeof_expr` / `fold_alignof_expr` 共用的「实参→类型」唯一座位）过去把引用类型原样返回，于是 `size_of_cxx_with_layout(LValueRef{..})` 一路取到引用自身尺寸。修复只在那一座剥一层引用（`CxxType::LValueRef | RValueRef => *to`），尺寸/对齐随后复用既有 `size_of_cxx_type` / `align_of_cxx_type` 真源；类型形 `sizeof(int&)` 本就走 `fold_sizeof_type → size_of_cxx_type` 早已正确，未动。**不增诊断码、不另立宽度表**。现造尺（g++ 对照 `-std=gnu++17`）：`sizeof(lr)` / `sizeof(rr)`（lvalue / rvalue 引用表达式）、`alignof(int&)`、`sizeof(p)` / `sizeof(p[0])`（指针及元素）、`sizeof(arr)` / `sizeof(arr[0])`（数组及元素）dcc 与 g++ 逐字一致，类型形 `sizeof(int&)` 维持 4。册 1 本（`src/books/cpp_sema.rs`：一座座位 + 上游绿座连坐 + 残面，三测试全过）；全仓册测试 `lib 3650/0`、`_books` 过滤 57/57 过、零回归。门链：构建 + 全册测试零回归（本户只动 `ty_of_unary_type_operand` 一座，既有六处引用剥层与 `fold_sizeof_type` 路径一枚未碰）。
- [x] 🟢 **D685** 成员是 incomplete 类型没人问：`struct S; struct T { struct S x; };` gcc 响亮拒而 dcc 写出 `.o` ——｜已加量并兑现（🟢…
- [x] 🟢 **D688** 文件作用域那条声明写了 `auto` 没人问：gcc 响亮拒而 dcc 收下并写出 `.o`
- [x] 🟢 **D690** 由 `D685` 站的界外电池 `b/next.sh` 量出
- [x] 🟢 **D691** 位域的类型与宽度没人问：十形 gcc 全响亮拒，dcc 全收下并写出 `.o`
- [x] 🟢 **D692** 与 `D685` 同一判据、换一位子
- [x] 🟢 **D693** 由 `D685` 站的界外电池 `b/next.sh` 量出
- [x] 🟢 **D694** 字段写成函数：gcc 点字段名，dcc 交「连类型都没有」
- [x] 🟢 **D698** `D698` 复核站按实测收掉
- [x] 🟢 **D700** 与 `D685` 同一座、换一枚类型
- [x] 🟢 **D702** `D691` 那六句里唯一一枚拼写残差
- [x] 🟢 **D706** 位域那一格的「元素类型完整」那一问整格没人答，且 gcc 把它排在位域句子之前
- [x] 🟢 **D709** 落点/去重那一面，与 `D697` 同源
- [x] 🟢 **D710** 🔴 `D354` 的 C 侧同族（C 侧已由本站收掉，C++ 那一侧仍归 `D354`）
- [x] 🟢 **D711** 登记写「同侧缺句，非红线」，按实测升级成红线
- [x] 🟢 **D712** 文件作用域的 void 变量该交「大小不知」与「有初值的 incomplate type」两句，本站交的是自造那一句
- [x] 🟢 **D718** 推导位那三句：要有初值 / 只能一枚声明符 / 声明符要光名字
- [x] 🟢 **D719** 文件作用域 `register` 那一族三句
- [x] 🟢 **D721** implicit-int 那一句的名字、档位与落点（对象位那一圈）
- [x] 🟢 **D725** `= {1}` 站在推导位上 gcc 响亮拒，本站当成合法初值收下并写出 `.o`
- [x] 🟢 **D727** 类型之后那一枚 `auto`/`typedef`
- [x] 🟢 **D730** `int x = (int){7};` 这一族 gcc 交出 7，本站交出 0 还 `rc=0` 落产物
- [x] 🟢 **D734** 文件作用域的初值必须是常量表达式那一格
- [x] 🟢 **D735** `int *q = (int[]){3, 4};` gcc 收且跑值，本站编过链上、一跑就段错误
- [x] 🟢 **D738** 复合字面量的匿名对象发在只读节
- [x] 🟢 **D739** `(char[]){"xy"}` 的宽度
- [x] 🟢 **D742** `int h = g;` gcc 响亮拒，本站收下并落产物
- [x] 🟢 **D743** 二维数组的行在初值位没人衰减
- [x] 🟢 **D744** `int v = ({ 1; });` ⇒ gcc…
- [x] 🟢 **D745** `(int){7}.a` 那句该由成员查找答
- [x] 🟢 **D746** 文件作用域的数组边界不是整数常量表达式那一格
- [x] 🟢 **D748** 逗号表达式做文件作用域初值那一格
- [x] 🟢 **D752** 花括号列里「装得下」的元素位上的逗号
- [x] 🟢 **D753** `->` 吃一枚不是指针也不是数组的东西
- [x] 🟢 **D755** `int k = 2; struct S { int a[k]; };` ⇒ gcc `1:27 variably modified 'a' at file scope`…
- [x] 🟢 **D756** `int arr[(1, 2)];` ⇒ gcc `1:5 variably modified 'arr' at file scope`、`rc=1` 不落产物；本站 `rc=0`…
- [x] 🟢 **D758** 同一枚位置两句相同的句子在输出期被合成一句
- [x] 🟢 **D763** `_Alignas` 吃一枚要取值的名字
- [x] 🟢 **D764** 块作用域的 `_Alignas` 根本解不开
- [x] 🟢 **D766** 对齐数不是 2 的正幂那一句
- [x] 🟢 **D767** `_Alignas` 不许把对齐降低
- [x] 🟢 **D777** `_Alignas` 不是保留字 —— **本轮收口**：词法表把 `_Alignas` / `_Static_assert` / `_Noreturn` / `_Generic` 四枚 C 保留字仍折成 `Ident`，声明符名位一律把它们当普通标识符吃下 ⇒ 16 形 × 四档 gcc `rc=1` 不落产物、本站 `rc=0` 落 `.o`（假收非法程序）。新增**一座判据** `d777_reserved_declarator_name` + 三位名字位读者（`parse_ident` / `parse_typedef_name` / typedef 臂）：命中时不吃 token，交既有 `E0004` 硬拒（不另抄 gcc 的 `expected identifier or '(' before …`、**不增诊断码**）。串首 `_Alignas(...)` / `_Static_assert(...)` 仍由 🟢 `D783` / 🟢 `D796` 先吃，相似拼写、断言正例、函数指针正例一枚不误伤。现造尺 25 形 × 四档：修前 `SAME 7 / DIFF-sent 2 / DIFF-rc/obj 16` ⇒ 修后四档一律 `SAME 7 / DIFF-sent 18`、**红线 0**；17 枚差文归既有 ⚪ `D955`、`A21` 归既有 ⚪ `D893`，8 枚移出形按实数归既有 🔴 `D811` / 🔴 `D806` / ⚪ `D955` ⇒ **不新立编号**。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条 + 牙 **6/6 全翻**；lib 3625/0、integration 1366/0；门链 11 步整条过（同身 A/B `AB OK：变坏 0 枚、未经授权平移 0 枚、本户解释的平移 0 枚、变好 0 枚`、debug↔release 零漂移）。
- [x] 🟢 **D778** 块作用域里 `_Alignas` 与 `_Thread_local` 同格那一句
- [x] 🟢 **D780** `_Alignas(2147483648) int v;` 与 `_Alignas(1u << 31) int v;` ⇒ gcc…
- [x] 🟢 **D783** `_Alignas` 夹在「类型名与声明符之间」不吃
- [x] 🟢 **D785** `__alignof__(对象)` 不读声明的那枚对齐
- [x] 🟢 **D788** C 的 `_Static_assert` 条件没人问
- [x] 🟢 **D795** TLS 对象的寻址整条没做：拿 `R_X86_64_PC32` 当普通对象用
- [x] 🟢 **D796** `static_assert` 那枚拼法不认模式旗
- [x] 🟢 **D800** `sizeof(char8_t)` 读的是第二张尺寸表
- [x] 🟢 **D801** `alignas`/`alignof` 被预处理器当成内建宏，不看 `<stdalign.h>` —— **本轮收口**：`src/preproc.rs` 曾按 `StdMode` 把 `noreturn`（C11+/C23）与 `alignas`/`alignof`（C11/C17）无条件塞进内建宏表 ⇒ 源码没 `#include <stdnoreturn.h>` / `<stdalign.h>` 也把普通标识符吃成宏（非 C23 档假收非法程序、反向过拒合法声明，C23 档还与关键字打架）。按宿主四档实测**整段撤表**；两枚头的宏仍由头文件模拟提供（显式 include 后 gcc 与本站都收）。现造尺 9 形 × 四档：修后 `gnu23 SAME 6 / DIFF-sent 3`、其余三档 `SAME 4 / DIFF-sent 5`，**四档红线 0**；差文归既有 ⚪ `D955`；`B3`/`B7`/`B11` 三枚 `alignof` 形按 `b_ext_post_*` 四档逐字复量确认修前修后不变 ⇒ 移出本户尺、归 ⚪ `D893` 的 `'alignof' undeclared` 残面。绿件 `c11_std_headers.c` 改为源码显式 `#define`；`c_pp_c23.rs` 两条旧腿按两侧同量改钉（无 include 拒 / include 收）；撤表连带把 🟢 `D809` 腿 `c11` 的 `A8`/`A9` 两格按实数改钉（句数 1→3 / 1→2，户主仍 ⚪ `D893`）；另修净两处 harness 重复 stem 造成的固定临时路径假红。册 4 本（`src/books/c_preproc.rs`）+ 腿 1 条 + 牙 **4/4 全翻**；lib 3617/0、integration 1364/0；门链 11 步整条过（同身 A/B `AB OK：变坏 0 枚、未经授权平移 0 枚、本户解释的平移 3 枚、变好 1 枚`、debug↔release 零漂移）。**不新立诊断码、不新立 ⚪ 编号**。
- [x] 🟢 **D802** `_Alignas` 贴在函数 declarator 上那一句没人问
- [x] 🟢 **D803** typedef 名之后的存储类那一圈不吃
- [x] 🟢 **D805** 隐式函数声明被降级成警告 `W1000`
- [x] 🟢 **D806** C23 保留字在 C23 档还能当标识符用 —— **本轮收口**：正册 `D796` 站早量到「缺的是一枚保留字表」；按 `.work_tmp/st_d806/forms.tsv` 实测量定，`gnu23` 档 `static_assert` / `true` / `false` / `nullptr` / `bool` / `constexpr` / `typeof_unqual` 七枚拼法落在声明符/形参/tag/成员/说明符名位时 gcc 一律 `rc=1` 不落产物，本站全收并落 `.o`（16 枚红线）。新增独立模块 `src/c23_keywords.rs` 一张表 + `Parser::d806_c23_reserved_name` 一座档门（`is_c23` + `Ident`）+ **六位读者**（🟢 `D777` 判据座复用 1、第二圈说明符串 1、struct/enum tag 2、成员 1、普通形参 1）；命中时**不吃 token**，交既有 `E0004` 硬拒 ⇒ **不新增诊断码**。表单独成模块是因为 🟢 `D796` 形状本钉死 `parser.rs` 生产半里 `static_assert` 字面量只许一份；牙 E1 证明第一圈说明符 guard 是死读者，已删 ⇒ 六位读者每位都有牙。既有 🟢 `stdbool_before_linux_stddef_enum_parses` 按实数显式钉在 `gnu11`（C23 档 gcc 自身也把 `false`/`true` 当关键字拒），不动本户判据。`bool x;` / `static_assert(1, "x");` / `constexpr int c = 7;` / 表达式位 `true` / 相似拼写与非 C23 三档同形一枚不误伤。现造 32 形按实数拆正式 24 形 + 移出 8 形：修前 `gnu23` `SAME 6 / DIFF-sent 2 / DIFF-rc/obj 16`，`c11`/`c99` `SAME 20 / DIFF-sent 4`，`gnu89` `SAME 21 / DIFF-sent 3` ⇒ 修后 `gnu23` `SAME 6 / DIFF-sent 18`、非 C23 三档逐字不变、**四档红线 0**；移出尺修前修后也逐字不变。22 枚差文归既有 ⚪ `D955`，8 枚移出形按实数归既有 🔴 `D811` / 🔴 `D819` / ⚪ `D893` / ⚪ `D955` ⇒ **不新立编号**。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条 + 牙 **6/6 全翻**；lib 3629/0、integration 1367/0；门链 11 步整条过（同身 A/B `AB OK：变坏 0 枚、未经授权平移 0 枚、本户解释的平移 0 枚、变好 0 枚`、debug↔release 零漂移）。 **11-08 复量**：`D777` 尺移出的 `B3`/`B4`/`B5`（`alignas` / `bool` / `constexpr` 三枚 C23 保留字，gnu23 档红线或差文、非 C23 三档 `SAME`）归本户，不新立编号。
- [x] 🟢 **D808** TLS 那一族拼法贴函数 declarator 时没人问
- [x] 🟢 **D809** `_Alignas` 不带括号时被静默吞掉 —— **本轮收口**：真座是 `d783_take_alignas` 吃掉关键字后 `if self.cur.kind != LParen { return; }` ⇒ 后面的 token 被当类型、一句不交、`rc=0` 落产物（假收非法程序）。按宿主四档实测新增一枚 **新码 `E1208`**：`expected '(' before 'X'` / `';' token` / `numeric constant`，落点 = 缺括号那一枚 token（`A1` 1:10）；三族措辞**复用** 🟢 `D698`/`D877` 的 `gcc_token_descriptor` + `gcc_expected_msg`（descriptor 读者数按实数 2 → 3，不另抄 `before {}`）；`;`/数字由本座吃掉做 recovery。词法/档位门复用 🟢 `D783` 的 `d783_alignas_ahead`（`alignas` 只在 C23 认）。现造尺 13 形 × 四档：修前 `gnu23`/`c11 DIFF-rc/obj 7`、`c99`/`gnu89 5` ⇒ 修后**红线全档 0**，`gnu23 SAME 12 / DIFF-sent 1`、其余三档 `SAME 10 / DIFF-sent 3`；差文按实数分池（`A3` 级联句归 ⚪ `D955`、`A8`/`A9` 非 C23 的 `alignas` 措辞归 ⚪ `D893`，与 🔴 `D801` 内建宏同根）⇒ **不新立 ⚪ 编号**。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条（13 形 × 四档）+ 牙 **4/4 全翻**；lib 3613/0、integration 1363/0；门链 11 步整条过（同身 A/B `AB OK`、debug↔release 零漂移）。
- [x] 🟢 **D812** 修饰符在前的 `long char8_t` 那一族被静默收下 —— **本轮收口**：`parse_type_mode` 三枚 `charN_t` 基类型分支一律 `break` 并吃掉 token，`resolve_base` 的 `(Some(Type::CharN), ..)` 又把 `long`/`short` 两列吞掉 ⇒ `long`/`short charN_t` 四档 gcc `rc=1` 而本站 `rc=0` 落产物（假收）。新增**一座判据座** `d812_prefix_conflicts` + 六位读者：修饰符在前时不吃基类型 token，交 declarator 位既有的 `expected identifier, got …` 硬拒（与 `unsigned char8_t` / `char8_t long` 同一条拒位，**不另抄句子、不增诊断码**）；同一座按实数扩到 `long char` / `short double` / `long long double` 三个邻格，合法组合（`long double` / `unsigned char`）不拦，🟢 `D800` 的尺寸册与绿件一字不动。现造尺 17 形 × 四档：修前 `DIFF-rc/obj 9 / DIFF-sent 4 / SAME 4` ⇒ 修后四档一律 `SAME 4 / DIFF-sent 13`、**红线 0**；13 枚差文归既有 ⚪ `D955`，三枚裸 `charN_t` 形按实数移出本户尺归既有 🔴 `D811` ⇒ **不新立编号**。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条 + 牙 **4/4 全翻**；lib 3621/0、integration 1365/0；门链 11 步整条过（同身 A/B `AB OK：变坏 0 枚、未经授权平移 0 枚、本户解释的平移 0 枚、变好 0 枚`、debug↔release 零漂移）。
- [x] 🟢 **D813** 默认档曾是 gnu11，而 gcc 15 的默认档是 gnu23 ⇒ C23 拼法在默认档被拒
- [x] 🟢 **D816** 存储类写在关键字类型之后那一圈，`_Thread_local` 不吃
- [x] 🟢 **D817** 块作用域里 `static`/`register`/`auto` 贴函数 declarator
- [x] 🟢 **D820** tag 打头的声明里 `_Thread_local` 吃 token 不记账
- [x] 🟢 **D821** 带初值的 TLS 聚合体：`.tdata` 收不下它，后面的 TLS 对象还跟着叠上来
- [x] 🟢 **D822** TLS 对象的指针初值要的是 `.tdata` 里的重定位，本站一枚没发
- [x] 🟢 **D823** 取一枚 TLS 对象的地址当文件作用域初值不是地址常量
- [x] 🟢 **D824** 块作用域的 `static _Thread_local` 根本没进 TLS
- [x] 🟢 **D827** 数组边界里吃了一枚址常量的 `?:`，gcc 那句 `variably modified` 是 warning
- [x] 🟢 **D828** 值位上取一枚还没声明的名字，名字查找那一问整条没有
- [x] 🟢 **D829** 块作用域 `static _Thread_local` 的地址被当链接期常量
- [x] 🟢 **D838** 老式函数定义的形参那一圈：`type of 'NAME' defaults to 'int'` 与 `old-style function definition` 两句全没有
- [x] 🟢 **D842** 函数声明的形参只写名不写类型，gcc 那句 `parameter names (without types) in function declaration` 全树没有
- [x] 🟢 **D844** K&R 带类型表的定义缺 `old-style function definition` 那一句
- [x] 🟢 **D845** 函数指针 declarator 里形参只写名不写类型，gcc 那句一句不交
- [x] 🟢 **D846** `-fpermissive` 把「这一枚名字不是类型」也降成 warning
- [x] 🟢 **D849** 老式名字表那一臂的射程太宽：两枚 Ident 挨着写其实是「类型 + 名」
- [x] 🟢 **D851** `called object is not a function or function pointer` 那一句全树没有
- [x] 🟢 **D860** 未定义 label 那一问由立起来的名册答
- [x] 🟢 **D861** `sizeof` 吃不完整类型没人问
- [x] 🟢 **D862** typedef 名做表达式没人拦
- [x] 🟢 **D863** 判据一枚（真源 [`gcc/c/c-typeck.cc:12834`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12834)…
- [x] 🟢 **D864** \｜已复量（🟢 `D863` 站）：本行那句「新立 `ParseOptions::c89_mode`、由 `StdMode::{C89,Gnu89}` 推」被 🟢 `D863`…
- [x] 🟢 **D865** 聚合体里没有那一枚成员只交 warning
- [x] 🟢 **D866** 块作用域 `int a[]` 的「数组没有边界」那一问没人答
- [x] 🟢 **D867** 给柔性数组写初值没人问（`non-static initialization of a flexible array member`）—— **本轮收口**：`D861` 站早把这一格列为 dcc 诊断系统里本就空壳的 `U8` 码，本户把它**接进 `d879_check_decl`** 落地：`d879_walk` 遍历初值列，遇到柔性数组成员这一项时顺手标 `d867_fam`；`d879_check_decl` 按对象存储期——**非静态存储期**（块作用域自动局部，`in_function && !is_static`）——发 `U8`，落点与 gcc 对齐（`positional` 2:33、`designated` 2:38，gcc 2:33/2:40，差 2 列归差文面）；文件作用域变量与 `static` 局部（静态存储期）gcc 收 ⇒ 不问。柔性数组与 GNU 零长数组在 AST 里都是 `Array(_, Const(0))`、无法区分，两者非静态初始化 gcc 都拒 ⇒ 判据直接复用既有 `is_zero_sized_array`，不另立柔性判定，🟢 `D693`/`D865`/`D879` 绿座一枚不少。现造尺 5 形（`.work_tmp/st_d867/forms.tsv`）：修前 `DIFF-rc/obj 3 / SAME 2`，修后四档一致 `DIFF-sent 3 / SAME 2` ⇒ **红线（DIFF-rc/obj）收口为 0**，剩 3 枚差文面归既有 ⚪ `D955`；移出 2 形（`forms_ext.tsv`：文件作用域 / `static` 局部初始化柔性数组）dcc 在 `src/codegen/x86_64/elf/init_list.rs:325` **panic**（减法溢出 ICE），gcc 收 ⇒ 属 codegen ICE，**不归本户「误收」面、不新立编号**，归未修 ICE 类（本轮不修）。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条 + 牙 **1/1 全翻**；lib 3633/0、integration 1368/0；门链 11 步整条过（同身 A/B `AB OK：变坏 0 枚、未经授权平移 0 枚、本户解释的平移 0 枚、变好 0 枚`、零漂移）。
- [x] 🟢 **D869** 判据一枚（真源 [`gcc/c/c-decl.cc:7529`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc#L7529)…
- [x] 🟢 **D870** `__alignof__ expr` 不带括号本站硬拒
- [x] 🟢 **D872** 解指/下标吃不完整类型没人问（`invalid use of undefined type`）+ `->`/`.` 成员位那一侧 —— **本轮收口**：解指臂（`parse_unary` 的 `*`）与下标臂（`parse_postfix_suffix` 的 `[]`）各在**求值语境**（`d1018_complain` 屏障，避开 `sizeof`/`_Alignof`/`typeof` 不求值操作数）下问 `incomplete_tag_type(&inner.base)`，命中指向不完整 tag 的指针基类即发既有 `E0037` 那一句 `invalid use of undefined type 'T'`（与 🔴 `D685` 共用不完整类型码，不新立码）；完整类型（含 `C1`/`C2` 对照）`incomplete_tag_type` 一律答 `None` ⇒ 不误伤。现造尺 6 形（`.work_tmp/st_d872/forms.tsv`）：修前 `DIFF-rc/obj 2 / DIFF-sent 2 / SAME 2`，修后四档一致 `SAME 3 / DIFF-sent 3` ⇒ **红线（DIFF-rc/obj）收口为 0**；残面 3 枚（`B2` 下标 gcc 在 `1:49`/`1:48` 各发一枚同句、本站只发一枚；`B3`/`B4` 的 `->`/`.` 成员位 gcc 交 `invalid use of undefined type`、本站交 `no member named`（`E1160`），由 `tests/errors.rs` 的 `M18`/`M19` 钉住现状、本户不改）归本户 DIFF-sent。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条 + 牙 **1/1 全翻**；lib 3637/0、integration 1368/0；debug↔release 零漂移，邻户 A/B（D867/D861/D865/D880）零漂移。
- [x] 🟢 **D877** `_Generic` 的控制位按「类型或表达式」分流
- [x] 🟢 **D879** 初值指定位 `.name =` 里那一枚不存在的成员没人问
- [x] 🟢 **D880** `struct S; int f(struct S s){ return 0; }` ⇒ gcc…
- [x] 🟢 **D883** 下标指定位打在非数组的初值上没人问
- [x] 🟢 **D884** 指定位一路点下去吃的不是记录没人问
- [x] 🟢 **D885** 形参数组吃不完整元素——原型也问、一枚声明符只一句
- [x] 🟢 **D895** 一枚名字在同一作用域里换了种类重声明，没人交「按不同种类重声明」
- [x] 🟢 **D896** 同一枚名字种类没换而类型不相容：gcc 那两句本站不是那句
- [x] 🟢 **D897** 块作用域里一枚与 typedef 同名的 label 被当声明读
- [x] 🟢 **D899** 顶层限定符冲突 gcc 交的是另一句 —— **本轮收口**：历史站收窄的两枚红线 `Q4 _Atomic int v; int v;` / `Q7 const struct S { int a; } v; struct S { int a; } v;`，探针实测第一枚顶层 qual 都没进 `var_quals` —— `_Atomic` 只写 `atomic_spec_written`、不进 `spec_quals`；带内联 tag 定义时字段说明符串又把外层 `const` 清成 0。按实数立一座 `d899_written_quals` 判据（四位读者；`Ptr` 只认 declarator 层、非指针才把 `ATOMIC` 并进来），并在 struct/union 定义体进出前后快照/复原外层 qual。四档 22 形红线 **`gnu23` 2 枚 / 其余三档各 1 枚 → 0**、`SAME` 16 → **18**，余 4 枚差文按实数分池（`Q15` 归 ⚪ `D917`；`Q16`/`Q17`/`Q21` 新立 ⚪ `D1049`）。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条（22 形 × 四档）+ 牙 **4/4 全翻**；lib 3605/0、integration 1361/0；门链 11 步整条过（同身 A/B `AB OK`、debug↔release 零漂移）。无新诊断码（复用 `E1172`/`E1167`/`E0007`）。
- [x] 🟢 **D900** 两枚定义同名 gcc 交 `redefinition of 'X'`，本站一句不交
- [x] 🟢 **D901** 红线从前是假收非法程序 + 落产物
- [x] 🟢 **D902** 同一枚 tag 重写两遍在 C17 及以前非法
- [x] 🟢 **D903** 判据一枚：qual 落在哪一层 —— 真源 `gcc/c/c-decl.cc` 的 `grokdeclarator` 在 pointer 分支把 `quals` 折进…
- [x] 🟢 **D904** `char` 与 `signed char` 折成一枚
- [x] 🟢 **D905** 判据一枚：写下的 `[0]` 是一枚完整类型，与不完整的空括号 `[]` 不同物 ⇒ `d896_conflicting` 那一枚「任一侧 `Const(0)` 即算合」的短路只许为…
- [x] 🟢 **D910** 枚常量重名那一句不是本站那句
- [x] 🟢 **D911** 同一枚函数里两枚同名 label 的两句
- [x] 🟢 **D912** 判据一枚：`switch` 的体 = 紧跟的那一条语句（真源 `gcc/c/c-parser.cc` 的 `c_parser_labeled_statement`…
- [x] 🟢 **D918** `case`/`default` 落在 switch 之外的那两句
- [x] 🟢 **D921** enum 那一族重定义交的是另外两句（还追加 enumerator 那几句）
- [x] 🟢 **D922** tag 重定义之后，同名对象的「类型同一性」按档位分 —— **本轮收口**：现成尺 `st_d902/forms.tsv` 18 形，修前 `gnu23 SAME 17 / 差文 1`、`c11`/`c99`/`gnu89 SAME 15 / 差文 3`（`G4`/`G5` 只交 tag 重定义两句，宿主另交 `conflicting types` 两句）。短路真座是 `tag_compatible`（折**内容**），C17 及以前问的是**定义实例** ⇒ 立一座 `d922_tag_redefined_pair`（名册写在 🟢 `D902` 发射 `redefinition` 的同一格，`Arc::ptr_eq` 比 `fields` 实例），排在两枚内容短路之前。三臂按实测收口：①一座判据 + 一本名册；②`D899` 顶层 qual 抢先，挡住 `Q7`/`H4` 的回归；③补 `H7`/`H8`（C23 成员不同的重定义）后撤掉判据里过宽的 `is_c23` 门，档位线交回 `D902` 的发射条件。修后 26 形尺（18 原尺 + 6 反面 + 2 档位边界）四档 `gnu23 SAME 25 / 差文 1`、其余三档 `SAME 24 / 差文 2`，红线全档 0；差文按实数分池（`G9` 归 ⚪ `D913`、`H6` 归 ⚪ `D1031`，不新立户）。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条（26 形 × 四档）+ 牙 **6/6 全翻**；lib 3609/0、integration 1362/0；门链 11 步整条过（同身 A/B `AB OK`、debug↔release 零漂移）。无新诊断码（复用 `E1174`/`E1175`/`E0007`/`E1167`）。
- [x] 🟢 **D923** 修前实测（`.work_tmp/st_d923/forms.tsv` `Y1`/`Y4`/`Y8`、`forms_z.tsv` `Z7`/`Z8`，两档逐枚同读 ⇒ 本族没有档位线）…
- [x] 🟢 **D924** 修前实测（`forms.tsv` `X1`/`X3`/`X5`、`forms_z.tsv` `Z1`/`X9` 面， 两档同读）：…
- [x] 🟢 **D925** 函数那一族的主账按实测跨作用域，本站按作用域分格
- [x] 🟢 **D927** 块作用域里给函数写 `static`/`register` 没人问；`D927` 站落地
- [x] 🟢 **D929** tag 换了种类定义时，只有 `'X' defined as wrong kind of tag` 那一句就整句没人问
- [x] 🟢 **D936** 块作用域的一枚声明把主账里文件作用域那一位抹掉了
- [x] 🟢 **D937** `typedef` 跟在别的说明符之后时，本站把 `typedef` 当名字位读
- [x] 🟢 **D939** `typedef` 写过而声明符带初值 ⇒ 本站收下，gcc 一句硬错
- [x] 🟢 **D941** 限定符夹在类型说明符与存储类之间时排水停住
- [x] 🟢 **D942** `__auto_type` 写在已经吃过类型的说明符串之后 ⇒ 一句硬错、`rc=1` 不落产物
- [x] 🟢 **D943** `gnu89`…`gnu17` 那一档里本站仍把 `bool` 当类型词
- [x] 🟢 **D951** 两圈住址（本轮行号）：基类型之前那一圈在 `src/parser.rs:11547`（`Ident` + `__` 前缀 + 不是 typedef 名 +…
- [x] 🟢 **D954** 起手那一枚 `forms_l.tsv` `L26`（`int f(bool) { return 0; }`）之外，本站新铺三本 `forms_zk`（5 形…
- [x] 🟢 **D957** `constexpr`/`nullptr` 在 pre-C23 也被当关键字吃
- [x] 🟢 **D958** 同轮重钉三枚夹具（`tests/fixtures/c/c23_constexpr.c`／`c23_constexpr_static.c`／`constexpr.c`）…
- [x] 🟢 **D960** SCCP 折叠前把操作数按目标位宽「零」扩展 ⇒ 负数有符号常量变成其无符号表示 ⇒ `/ % >>` 全按无符号算
- [x] 🟢 **D963** 两侧都是无符号时「大于」仍按带符号出条件码
- [x] 🟢 **D964** 在册那一版写作「`c99`/`c11`/`c17`/`c23`/`gnu23` ⇒ gcc `rc=1` 但仍落产物，本站 `rc=1` 不落 ⇒ `rc` 同而产物不齐」。…
- [x] 🟢 **D965** `<stddef.h>` 的那几张 typedef 名不是编译器内置的类型名
- [x] 🟢 **D966** 说明符串只剩限定符时（对象位 `const c;`、形参位 `int f(const x)`）本站不走 implicit-int 那一臂，改当「未知类型名」追问
- [x] 🟢 **D968** implicit-int 那一问（🟢 `D721` 的句子）在 pre-C99 一档根本不问
- [x] 🟢 **D972** 折叠一枚比较时两侧没按常见算术转换取值
- [x] 🟢 **D975** `constexpr` 写在 C23 成员位说明符串的中段（成员名之前）时由声明符那一格那句答
- [x] 🟢 **D976** 成员声明符读完之后跟着一枚裸名字（或又一枚说明符）那一格没人问
- [x] 🟢 **D978** 判据一枚：这两枚是类型名，不是「可以丢掉的属性宏」。座位两处（一枚拼写各两处：那张格式等价表一臂 + 名册 `is_type_specifier_ident` 一行）…
- [x] 🟢 **D979** 判据一枚：`_Float128x` 走的是目标支持表，不是「这枚拼写算不算类型名」（那一问归 🟢 `D978` ⇒ 名册 `is_type_specifier_ident`…
- [x] 🟢 **D980** 判据一枚：这枚拼写在本目标在不在位 —— 与 🟢 `D978`（算不算类型名）、🟢 `D979`（`_Float128x` 三目标都不支持）各是一问 ⇒…
- [x] 🟢 **D981** 判据一枚：这枚拼写在本目标在不在位，按 arch 一行一行钉 —— 与 🟢 `D978`（算不算类型名）、🟢 `D979`（`_Float128x` 处处不支持）、🟢…
- [x] 🟢 **D984** 判据一枚：别名自己那一层带不带那枚 qual —— 真源 `gcc/c/c-decl.cc:7028-7044`（`grokdeclarator`）把「一枚声明何以带上顶层…
- [x] 🟢 **D987** 函数体里写一枚文件作用域的只读对象，本站一句不交
- [x] 🟢 **D988** 判据一枚：「这一枚左值能不能写」要按层问，不许按名子问 —— 真源 `gcc/c/c-typeck.cc` 的…
- [x] 🟢 **D990** 判据一枚：成员类型自己带不带 `const`（真源 `gcc/c-family/c-warn.cc` 的 `readonly_error` 在 `COMPONENT_REF`…
- [x] 🟢 **D997** 判据一枚 `d997_record_has_read_only_field`（记录类型自己的成员里有没有只读，递归上抛）—— 真源 `gcc/c/c-typeck.cc:7330`…
- [x] 🟢 **D999** 判据一枚：这一枚名子是不是本枚函数的形参，以及它自己那一层带不带 `const` —— 真源 `gcc/c-family/c-warn.cc:1890` 的…
- [x] 🟢 **D1001** 判据一枚：形参写成数组时按 `C11 6.7.6.3p7` 调成指针，而元素那层的 qual 要跟着进所指那一层 —— 真源 `gcc/c/c-decl.cc` 的…
- [x] 🟢 **D1003** 判据一枚（真源 [`gcc/c/c-typeck.cc:2807`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L2807)…
- [x] 🟢 **D1005** `return` 面（`ic_return`）的隐式转换 —— **本轮收口**：判据座 `Parser::d1005_ask_return` 一枚（`E1207`/`W1207`），三族措辞与软硬档位按四档 22 形逐枚现量；红线 **12 枚/档 → 0**、`SAME` 9 → 17（四档同判，余 5 枚差文按实数分池）。六格让位（算术↔算术、`_Bool` 目标、只差限定符的指针、不完整类型、值解析出错、值顶层含调用/下标）全按宿主实测；册 6 本（`src/books/c_parser.rs`）+ 腿 1 条（22 形 × 四档）+ 牙 **10/10 全翻**（本轮 +2 枚收窄牙）；lib 3597/0、integration 1359/0；门链 11 步整条过（同身 A/B `AB OK`、debug↔release 零漂移）。残面新立 ⚪ `D1046`／⚪ `D1047`。
- [x] 🟢 **D1006** 判据一枚（真源 `gcc/c/c-parser.cc` 的参数表 `type != 0`（原型已成型）却又走进 K&R 类型表那一圈 ⇒ `c-decl.cc` 硬拒）：「这一段…
- [x] 🟢 **D1007** 带括号的函数 declarator 里写参数表、再跟函数体 —— **本轮收口**：三条臂（`parse_func_ptr_inner_inner` 的组定义臂、`process_star_chain_iterative` 的双 `(*` 链、typedef 臂）共用一座 `d1007_finish_group_def` 函数定义收尾；四档 14 形红线 **5 枚（`gnu89` 7 枚）→ 0**、`SAME` 4 → **10**，余 4 枚差文按实数分池。册 4 本（`src/books/c_parser.rs`）+ 腿 1 条（14 形 × 四档）+ 牙 **5/5 全翻**；lib 3601/0、integration 1360/0；门链 11 步整条过（同身 A/B `AB OK`、debug↔release 零漂移）；顺带按宿主实测改钉 🟢 `D688`/`D719`/`D863`/`D1020` 四本，并把 🟢 `D1005` 的「值顶层 Call 整族让位」按实数收窄（修掉 `C12` 的假收、牙 10/10）。残面新立 ⚪ `D1048`。
- [x] 🟢 **D1009** 判据三枚（真源三格：①语法 [`gcc/c/c-parser.cc:5046`](file:///root/gcc-15.3.0/gcc/c/c-parser.cc#L5046)…
- [x] 🟢 **D1010** 判据一枚（真源 `gcc/c/c-typeck.cc` 的 `build_class_member_access_expr`：取成员先把基数按值要一遍）—— 两臂按实测分岔…
- [x] 🟢 **D1011** 判据一枚（真源 [`gcc/c/c-typeck.cc:12449`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc#L12449) 的…
- [x] 🟢 **D1012** 实参枚数配不上原型那一句全树没有
- [x] 🟢 **D1017** 判据一枚（C 那一侧 `asm` 从来不是表达式：GNU 的内联汇编写作 statement（`c-decl.cc` 的 `asm_spec` → 语句位），表达式位吃到它时宿主在…
- [x] 🟢 **D1018** 判据一枚（真源 `gcc/c/c-typeck.cc` 的 `c_warn_void_pointee` 一路：`build_unary_op` 的 `INDIRECT_REF`…
- [x] 🟢 **D1020** 判据一枚（真源 [`gcc/c/c-decl.cc`](file:///root/gcc-15.3.0/gcc/c/c-decl.cc) 的 `grokdeclarator`…
- [x] 🟢 **D1022** 判据一枚（真源 `gcc/c/c-typeck.cc` 的 `composite_type`：C11 6.5.15 ⇒ 算术两臂的结果类型 = 两臂的通常算术转换；复数臂 ⇒…
- [x] 🟢 **D1024** 判据一枚（真源 `gcc/c/c-typeck.cc` 的 `convert_for_argument`：逐枚实参按形参类型转换那一格，`ic_argpass` 分支）…
- [x] 🟢 **D1034** 判据按真源重写（[`gcc/c/c-typeck.cc`](file:///root/gcc-15.3.0/gcc/c/c-typeck.cc) 的…
- [x] 🟢 **D1036** `void *` 穿一层时少 «dereferencing 'void *' pointer» 那枚 warning
- [x] 🟢 **Step 0** 把「现状」变成可重跑的事实 —— `scripts/cpp_native_feature_gap_report.sh`
- [x] 🟢 **Step 1** 不完整 tag 的前向引用（B4）+ 内建函数集合收尾（D6）
- [x] 🟢 **Step 2** legacy 不再借宿主 cc 编 C++（`D1` 判据闭合：借宿主的代码已物理删除、`E0505` 响亮拒绝、`CC=/bin/false` 下 `-c` 仍交真产物；余项在…
- [x] 🟢 **Step 3** B1 回归护栏（`nested_branch_code_loss.cpp` 入组并全绿）
- [x] 🟢 **Step 4** B2 回归护栏（未选分支副作用 + `long double` 三目实测均在）
- [x] 🟢 **Step 5** B3 `__builtin_va_arg` 贯通 native（原判据「probe 首次非零通过」被后到的 D11 挡住）
- [x] 🟢 **Step 6** 内置符号表合一（D2/D4/D3 全部闭合：折叠知识并入唯一的表，两座入口共问一次；按实测照出的另两格转登 `D628`/`D629`）
- [x] 🟢 **Step 10** D8 类体内非限定成员名可见后声明的同类成员
- [x] 🟢 **Step 11** D7/D9 内置符号的 per-arch 事实可见、不得高估
- [x] 🟢 **B1** SSA→AST 结构化重建：分支的某条路径本身又是分支时，汇聚块之后的代码整体丢失
- [x] 🟢 **B2** 三元走 InstKind::Select：未选中分支也被求值；16 字节 long double 分支得 nan …
- [x] 🟢 **B3** __builtin_va_arg(ap, T) 未贯通 native 管线，<stdarg.h> …
- [x] 🟢 **B4** 未声明的 tag 以指针/数组形式出现时报 unknown class type
- [x] 🟢 **B5** native 仅剩两处依赖 legacy 回退的夹具
- [x] 🟢 **A** 类内声明符之后接受 attribute-specifier（`int x __attribute__((unused));`；glibc `max_align_t` 正是这一形）。
- [x] 🟢 **B** 类内内联 enum 定义 + 尾随声明符（`struct S { enum E { SA } e; };`）。
- [x] 🟢 **C** `typeid(非类)`／协程不再被降级成 `OpaqueStmt`，`detect_features` 看得见。
- [x] 🟢 **M0/#14** 类对象作被调对象的 `operator()`（lambda 家族第一站，挡着 3 枚探针块）

- [x] 🟢 **D1050** 类模板「类外成员定义」按 (owner, 成员名, **形参元数**) 建索引 ⇒ 同名同元数的重载**互相顶掉**（后定义覆盖先定义，先定义那枚的函数体被丢弃 ⇒ 符号被引用但永不发射）—— **2026-11-16 收口**：`gcc/hash-table.h` 的 `hash_table` 有两个**类外**定义的构造函数、元数都是 5（`:646` 的 `(size_t,bool,bool,bool,mem_alloc_origin)` 与 `:680` 的 `(const hash_table&,bool,bool,bool,mem_alloc_origin)`）⇒ 先定义那枚被顶掉；调用点来自 `gcc/hash-map.h:138` `hash_map` 类内 ctor 的 mem-initializer `m_table (n, ggc, …)` ⇒ U ⇒ `rip=0` ⇒ 阶段 C SIGSEGV。修法在 `src/cpp/parser.rs` 的 `same_member_def`：**只对非模板构造函数**追加形参类型比较（`member_param_tys`）。**作用域必须窄**：普通成员函数（`vec::iterate (unsigned,T*)` vs `(unsigned,T**)`）与成员模板（D413 分支）各有各的缺口，不在本轮范围。最小复现：类模板两个**类外**重载 ctor 同元数 ⇒ 先定义那枚是 U；类内 ctor / 元数不同 / 非模板类 ⇒ 全绿。验证：真实 `gcc/vec.cc` 单编 `nm -u` 的 `hash_table_.*ctor_complete` 3→0；全量 24/24 TU + 链接成功。
- [x] 🟢 **D1051** C++ native 路径把「**界未知**的外层数组」当成**指针变量**（取符号里的值，而不是取符号的地址）—— **2026-11-16 收口**：`gcc/hash-table.h:299` 的 `extern struct prime_ent const prime_tab[];`（界未知）在 `hash_table` 构造函数体里 `prime_tab[size_prime_index].prime` 处发成 `mov prime_tab(%rip),%rax`（取数组首 8 字节的值）⇒ `rax = 首元素值 + index*16` ⇒ 段错误；正确形态是 `lea prime_tab(%rip),%rax`。C 路径本来就对（发 `lea`），只有 C++ 路径错。边界实测：**界已知**的 `extern T a[4]`、文件作用域**已定义**的数组，C++ 路径本来就对；只有界未知这一族错。修法在 `src/cpp/lower_ir.rs` 的 C++ 全局符号 lowering：符号本身是数组时一律走取址（`lower_sym_addr`），不走标量取值分支。
- [x] 🟢 **D1052** 类模板实例的**隐式析构**实体未发射（合成时机与询问时机错配）—— **2026-11-16 收口**：引用点 `gcc/ggc.h:174-177` 的 `finalize<T>`（`static_cast<T*>(p)->~T()`），因 `need_finalization_p<T>()` = `!__has_trivial_destructor(T)` 而被实例化；`hash_map<…>` 没有用户声明的析构，其隐式析构在包围实例（`mem_alloc_description<vec_usage>`）成员处理收尾时被合成，那一问递归到成员 `hash_table<hash_entry>` 实例 —— 它的析构体是**类外定义**（`gcc/hash-table.h:728`），此刻尚未构建（合成实例类成员体按 D74 延到 TU 末尾 drain）⇒ 答「不需要析构」⇒ 隐式析构不合成 ⇒ 退出期 rip=0。修法在 `src/cpp/sema.rs` 的 `class_needs_destruction_rec`：对**合成实例类**（类名以 `__dcc_template_` 起）+ 用户声明了析构的情形，直接答「需要析构」，不再拿「体在不在 `hir.functions` 里」当判据。验证：`hash_map<…>::dtor_complete` 三枚 U 消失。

### 2.0.1 🟢 GCC `pretty-print.cc` native 依赖链（2026-11-16 攻坚，D1054–D1068 一次收口）

> 目标：让 dcc native C++ 后端单编 `/root/gcc-15.3.0/gcc/pretty-print.cc` 到 rc=0。口径：生成头目录 `/root/gcc-15.3.0/build/gcc`（非 build-dcc-only）；flags 见 `scripts/build_gcc_with_dcc.sh`。逐层推进，每层最小夹具双向验证；累计闭合 15 枚缺口，回归基线 `3838 passed / 29 failed / 2 ignored` 逐项一致。复现日志 `/tmp/pp.log`…`/tmp/pp19.log`。

- [x] 🟢 **D1054** 万能引用形参包 `Args&&...` 的展开模式 `RvalueReference(Class("Args"))` 在 `pack_expand.rs::pattern_sizes` 漏了 `RvalueReference` 递归臂 ⇒ 空包 `Args={}` 收集不到包长 ⇒ 误报「形参包里没有引用任何参数包」（`pp_token_list::make_token/push_back` 首错）。修法：补 `RvalueReference { to, .. }` 臂，与左值 `Reference` 同口径。夹具 `tmp/pack_rref_fixture.cpp`（空包+非空包双向）。
- [x] 🟢 **D1055** `lookup_unqualified("pp_token_list")` 的构造函数与类同名、在类作用域遮蔽全局 `Class(pp_token_list)`，而 `type_name_to_cxx_type` 类名臂只认 Class 符号、首命中截断 ⇒ `unknown type name: pp_token_list`（`pp_token_list::make` 内 `new (s) pp_token_list(s)`）。修法：`sema.rs::type_name_to_cxx_type` 类名/typedef 两臂落空后用 `resolve_class_symbol`+`type_of_type_symbol` 兜底（与限定名兜底同口径）。夹具 `tmp/pp_list_make_fixture.cpp`。
- [x] 🟢 **D1056** [temp.explicit] 显式实例化定义 `template void f(int);` 的 `template` 后无 `<...>`，旧实现硬报 `expected <` ⇒ 整条降级 Opaque ⇒ `unsupported opaque declaration`（`pretty-print.cc:981` 的 `template void pp_wide_integer(...)`，一次挡住整个 TU）。修法：`parser.rs` 与 `extern template` 同口径——吃掉 `template` 后余下交普通声明机器；dcc 按使用点驱动实例化，此处只登记原型不发射定义。夹具 `tmp/explicit_inst_fixture.cpp`。
- [x] 🟢 **D1057** 走查中成员模板调用名已被限定成 `C::m`（C 在当前类链上），而 D107 守卫 `class_member_names` 按短名建键 ⇒ miss，落到自由模板路径产出 FreeFn，体内裸成员名无 current_class 可解析（`pp_token_list::push_back` 的 `make_token<Subclass>(...)`）。修法：`native.rs` 仅当限定前缀在当前类链上时剥成短名（命名空间前缀不碰），带显式实参的调用走 `record_member_demand_explicit` 登记。
- [x] 🟢 **D1058** 限定成员名的显式实参调用可能撞 D618 关门（同名非模板成员在场），需求登记失败。修法：`native.rs` 此类回退自由模板路径（与调用点限定 template-id 拼写一致），非限定名按 D107 绝不交棒。
- [x] 🟢 **D1059** 带显式模板实参的 `m<T>(...)` 在 `infer_expr_ty` 落 `_ => None`，auto 推导拿不到类型 ⇒ `unsupported type: Auto`。修法：`native.rs` 的 `TemplateIdent` 臂比照 `Ident` 问类作用域/临时量（新增第三处 `temporary_class_ty(env, n)`，合法入口，已同步更新 D619 形状件计数）。
- [x] 🟢 **D1060** [temp.arg.explicit]/3 显式实参只覆盖前缀、尾部是形参包时 `resolve_args` 用空包填尾部 ⇒ `push_back<pp_token_text>(std::move(text))` 物化出 0 形参、误绑同名非模板重载。修法：`template.rs::normalize_args_for_call` 在「显式实参短于形参表+结果含空包+实参全已知」三条件合取时改道 `normalize_args_partial`，新增第四条 `prefer_definition`（已同步更新 D426 形状件计数）。
- [x] 🟢 **D1061** [stmt.cond]/1 while 条件内 init-declaration `while (auto tok = ...)` 整条降级 OpaqueStmt。修法：`parser.rs` 按标准 desugar 成 `while (true) { decl; if (!name) break; body }`（保留每轮重初始化语义，未用错误的 Block 包裹）。夹具 `tmp/while_cond_decl_fixture.cpp`。
- [x] 🟢 **D1063** D618 关门按名字误挡零参 `push_back<T>()` 成员模板调用（同名非模板成员在场）。修法：改成签名感知——新增 `class_plain_mfn_params` 表，注入特化与非模板**同签名**才关门；D622 守卫测试仍绿。夹具 `tmp/member_tpl_zeroarg_fixture.cpp`。
- [x] 🟢 **D1064** [temp.deduct.call]/3 转发引用 `T&&` 遇左值实参推成裸 `U`（应 `U&`），注入特化形参成 `U&&` 绑不上左值 ⇒ 误挑同名非模板重载。修法：`template.rs::collect_bindings` 对「`RvalueReference` 直接套本模板形参名 + 实参是左值」推 `U&`；写死引用/右值实参走原分支。夹具 `tmp/tpl_member_classarg_fixture.cpp`。
- [x] 🟢 **D1065** 解引用 `*p` 的实参类型推不出，且指针可能是 typedef（`diagnostic_event_id_ptr`）。修法：`native.rs` 先折 typedef 别名、再按所指类型编码为左值实参。
- [x] 🟢 **D1066** [basic.lookup.unqual]+[class.member.lookup]/1 成员函数体里类成员应遮蔽外层同名名字；词法链先撞全局同名自由函数就直接返回 ⇒ `push_back_any_text()` 误绑全局两参同名函数（"0 of 2 parameters supplied"）。修法：`sema.rs::lookup_unqualified` 命中层是 Namespace/Global 时先问当前类及基类（块/函数局部同名声明仍在类成员之前）。夹具 `tmp/member_hide_fixture.cpp`。
- [x] 🟢 **D1067** 类外定义的 `env.class` 带限定前缀（`pp_markup::context`），而 `class_fields` 按短名建键 ⇒ 成员字段对象推不出类型。修法：`TplEnv::lookup` 同时查短名。
- [x] 🟢 **D1068** dcc 合成的函数模板实例名（`__dcc_tplfn_…`）全局唯一但声明落位与类实例 eff 顺序耦合（见 D1069）。本条登记合成名在成员需求登记/物化路径的可见性补齐。
- [x] 🟢 **D(形状件)** D426 `self.prefer_definition(` 计数 3→4、D619 `temporary_class_ty(env, ` 计数 2→3：两处多出的调用分别是 D1060/D1059 为修 pretty-print 引入的**合法**落地路径（同一座判据函数的新入口），非第二套实现。断言期望值已更新并在 message 中写明理由。
- [x] 🟢 **D1070** (L20) 返回**聚合引用**的调用作赋值左端 (`get_mode() = v`，`gcc/pretty-print.cc:2869` 邻域 `pp_wrapping_mode(...) = old_wrapping_mode`) 落 `assignment to lvalue kind: "Call"`。根因：`ref_lvalue_designated_addr` 对标量引用给 `Some`、对聚合所指按 D125 故意给 `None`；`whole_assign_result_is_object_addr` 只认非引用 `Class` + 四种内存形态，不含 `Call`，两判据之间漏下去。修法：`lower_ir.rs` 新增 `aggregate_ref_call_assign_referent` 窄谓词（只认 Call + 引用到聚合类），写臂复用 D125/D386/D580 已坐实的 `lower_aggregate_ref_whole_store`（按所指宽度整体 Store），地址由 `lower_object_lvalue_addr` 给出（避免触发 D508「store 臂不重降左侧」形状件）。夹具 `tmp/agg_ref_call_assign_fixture.cpp`，dcc/g++ 运行值同为 230。
- [x] 🟢 **D1071** (L21) 外部库函数名作函数指针静态初值 `void (*identifier_to_locale_free)(void*) = free;`（`gcc/pretty-print.cc:2869`）折不出、报 "static initializer not representable at link time"。根因：`resolve_global_fn` 旧判据「同名函数链接名不同 ⇒ 歧义 ⇒ None」把 glibc `<stdlib.h>` 在 C++ 下登记的 `free` 与 `std_free`（类型完全相同 `void(void*)`，同一 C 函数的两个链接名）误判成重载歧义。修法：`native.rs::resolve_global_fn` 只在候选**类型不同**时判真歧义；类型完全一致的别名集取链接名 == 源名的那个（`::free` 而非 `std::free`）。D62 既有函数指针初用例逐字不变。夹具 `tmp/extern_fn_ptr_init_fixture.cpp`。


## 二、不支持（312 条，按颜色区分）

### 2.1 🔴 红线（优先修） · 102 条

- [x] 🟢 **D37** `traditional`+`pch` 越过后编译器内存爆炸（EXIT=137）/ 栈溢出 —— **2026-11-10 陈旧复核闭合**：`scripts/gcc_tree_cpp_probe.sh --component=libcpp --filter=pch.cc --timeout=180`（`DCC_BIN=target/debug/dcc`）实测 **总数 1 / 通过 1 / 失败 0 / 不收敛 0 / LINKGAP 0**，日志只有两枚 `W0501 implicit fallthrough`（`pch.cc:887`），`dcc: wrote pch.o`；同一 TU 的 `--compiler=g++` 真值腿同为 1/1/0/0 ⇒ 该 TU 自身合规，而 dcc 侧既无 EXIT=137（OOM/SIGKILL）也无栈溢出，`ulimit` 级的内存爆点已不存在。**无代码改动**（账本陈旧；第九批收口条记读数）。
- [x] 🟢 **D98** `pch.cc` 的 `cpp_valid_state` 多处 goto 让编译器自身不终止 —— **2026-11-10 陈旧复核闭合**：与上一条同一把探针尺，`libcpp/pch.cc` 在 180s 时间上界内正常收敛并落产物，`timeout.txt` 为空（`error[TIMEOUT]` 0 枚）；`cpp_valid_state` 那圈 goto 不再让编译器挂住。**无代码改动**。
- [x] 🟢 **D129** 静态存储引用（函数局部 `static S& sr = g;` / 命名空间作用域引用）从不物化 —— **2026-11-10 实修收口（两半一座真源，均在 `src/cpp/sema.rs`，不碰 `lower_ir`）**：`D638` 当年为躲「把常量当地址折进数据段」(rc=139) 与「绑到帧临时量、每次调用各毁一次」两条静默，把 prvalue 源的静态引用一律**响亮拒绝**，g++ 却收。本户把拒绝换成物化：① 块作用域 `static` 引用 → `build_static_ref_prvalue` 拆成两条既有 `HirStmtKind::StaticDecl`（一条把 prvalue 写进隐藏的静态对象、一条把引用槽绑到它），各带 guard、首次进入各执行一次；类构造形 (`static const P &sr = P(4);`) 改走 `StaticDecl::body` 的 `ctor_init_expr` 就地构造 + `static_local_dtor_stmts` 登记一次退出析构，并把 `build_expr` 已物化的帧临时量用既有 `Scope::unbind_symbol` 从析构名单退掉（否则每次调用多一条 `d<垃圾>`）。② 命名空间作用域引用的**动态初值** (`static const int &gref = mk(9);`) → `register_scalar_dynamic_init` 造一枚 `__dcc_global_init_<obj>` 私有函数，体里一条 `Assign`，地址由既有 `hir.global_inits` → native 的 `.init_array` 发射；常量形状仍走 `static_data_init_shape` 的数据段绿座。**真实 g++ 15.3.0 逐值核验（dcc `-c` + host `g++` 链接）**：`static const int &sr = mk(11);` 两次调用 ⇒ **11 11**；`static const int &gref = mk(9);` ⇒ **9**；`static const P &sr = P(4);` 生命周期串 ⇒ g++/dcc 逐字同 **`c4 [in 4] [in 4] | 4 4 1 0`** + 退出 **`d4`**（修前 dcc `c4 [in 4] d<垃圾> [in 4] d<垃圾> | 4 4 1 2`）；绿座 `= 3`(3) / `= gi; sr = 6;`(6，写穿) / `= ga[1]`(8) 与 `static int &sr = 3;` 两侧同拒全不动。册 1 本（`src/books/cpp_sema.rs` 补 `d129_static_storage_materialization_has_two_seats` 并同步 D638 残面本；同步 `sema.rs` 的 D638 形状件：拒绝文案座位改钉物化座位；`d682` 的剥引用臂计数因写法避让保持 3）。门链：`cargo test --lib` **3728/0/2**、`integration` **1373/0/1**、`cpp_abi_gcc_cross_check.sh` **293/1**（唯一失败是预存在 `d559`）、`gcc_tree_cpp_probe` libcpp/pch 双腿 1/1、`read_lints` 0。**残差（如实登记）**：命名空间作用域引用绑**类 prvalue 工厂函数**（`const P &g = mk();`）仍由 D386「链接期表示不了」那一支硬拒（`build_global_reference_init` 的类源臂），与本户的标量动态初值不是同一条轴；右值引用 (`T&&`) 绑 prvalue 的静态存储期形未逐形穷尽。
- [x] 🟢 **D137** 类prvalue/xvalue 实参要选中移动构造 (T(T&&) / take(T&&)) 并遵守 …
- [x] 🟢 **D138** 返回引用的函数调用作实参 与 右值引用形参重载交互时误选，且 T&& 形参在类型层塌缩成 T&
- [x] 🟢 **D139** 类对象实参的顶层 const 不参与引用形参重载判据，非常量左值引用 T& 对 const 对象被误当可行且抢在 …
- [x] 🟢 **D140** C++ 里聚合赋值作为表达式的结果值（return d = s; / x = (a = …
- [x] 🟢 **2026-11-09 第五批收口（3 条实修 + 1 条真实 GCC 陈旧复核）**：按「D786 复核 → 聚合族交付面 → C++ 构造/生命周期批量复核」推进。**实修 3 条（两处真源）**：`D148` 尺寸 ∈ (8,16] 的聚合以逗号表达式作赋值源时高半是栈残值 —— `struct S12 g={1,2,3}; x=(0,g);` gcc `1 2 3` / 修前 dcc `1 2 562555912`；整枚 `Expr::Comma` 落进 `gen_aggregate_assign_to` 的 `got_src` 回退臂，被通用 rax:rdx 物化路径只带走前 8 字节（`rdx` 从未装载），而 `Cond` 那一半早已由 `gen_expr_cond` 物化临时槽 + `rvalue_is_buffer_addr` 判据带绿。修法在该函数**入口**剥掉逗号壳：左半按 `gen_expr_comma` 同一约定求值一次丢弃，右半以真实形态重新走交付（`Ident` 直接取全局/帧地址、`Cond` 取临时槽地址），一条 `rep movsb` 覆盖全部字节；不新增第二份形态队集。`D150`/`D157` 同一座：函数体顶层声明初始化端（`functions.rs`）自写第二份「是否整块拷贝」判据（`size() > 8` + 裸 `CompoundLit` 条款），既**不剥 no-op `Cast`**（`D150`），又漏掉尺寸 ∈ {3,5,6,7} 的 packed 聚合 —— `struct P3 x = h.p;` 落到定宽标量 store 阶梯发 8 字节 `movq`，读出栈残值（gcc `4 5 6` / 修前 dcc `41 51 64`）。归一到内层块 `stmt.rs` 已在用的 D136 单一真源 `agg_assign_is_whole_copy`（自己剥壳、自己看 CL 形态、自己按存储宽度轴收 {3,5,6,7}），`Type::Vector` 仍单独拦截。**真实 GCC 15.3.0 逐值核验**（`gcc -std=gnu23 -O0`）：`1 2 3 / 1 2 3`（逗号+条件）、逗号左半只求值一次 `bumps=2`、8 字节逗号源 `7 9`、P3 `4 5 6`、P5/P7 `12345 1234567`、Cast 包 CL 赋值 `7 9` 与顶层声明 `7 9`、`12 345 6 9` 对照格（S8/S12/S4/标量）全 SAME。**陈旧复核 1 条**：`D149` 赋值源是同类型 Cast 包住的复合字面量 `qa[0] = (struct Q4)(struct Q4){7,9};` 两侧同为 `7 9`（该形态由 D136 的 CL 自行剥壳条款带绿，本轮两处改动都不在赋值 dispatch 路径），无代码改动。册 1 本（`src/books/codegen_x86_64.rs`：逗号剥壳唯一座位、两处声明初始化端共一真源且旧判据不复返、D136 绿座连坐、账本残差联动，四测试全过）。门链：`cargo test --release --lib` **3717/0/2**、`_books` **123/0**、`cpp_abi_gcc_cross_check.sh` **293/1**（唯一失败是预存在 `d559`）、`integration` **1371/1**（预存在 friend declarator）、`check_fixtures.sh` all passed(100)、`check_opt_equivalence.sh` **OPT-DIFF 0**、`check_rex_hygiene.sh` 0 条/836 组合、`cargo build --release` Finished、`read_lints` 0。**残差（如实登记，复核后仍红）**：`D786` 局部栈帧 `_Alignas(64/32)` gcc `0 0` / dcc `8 0`，需 prologue 动态栈重对齐（`and rsp,-64`）+ 帧基恢复，属 ABI 级改动，本轮不动；`D142` `Outer mkw(){return Outer{{1,2,3}};}` 链接期 `undefined reference to 'Outer_ctor_complete'`（与 `c141b` 的 `P_ctor_complete` 同族，属 C++ 构造符号生成，不在聚合交付面）；`D400` 带构造 `new S{7,9}` 两侧 `7 9`，但聚合 `new S{7,9}` 仍被 dcc 以 `E0500` 拒；C++ 构造/生命周期 6 条真红读数：`D418` `new int(7)` gcc 7 / dcc 0、`D420` deleted ctor gcc 拒 / dcc 收、`D473` 数组成员构造 gcc `7 7 7` / dcc `1 0 -1780893464`、`D505` `T()=default` 值初始化 gcc 0 / dcc 未初始化值、`D519` 不相关类别名赋值 gcc 拒 / dcc 收、`D651` 数组成员花括号 mem-init gcc `7 8` / dcc `E0500` 拒；`D532` 账本原形态 `std::move(x).w = v` 因 C++ native 侧 `<utility>` 引入的 `dccpp_swap_bytes` 未定义而两侧都 REJ、`static_cast<W&&>` 近似形两侧同拒但 dcc 是 unsupported 诊断，均不足以证明值类别轴闭合，不关闭；`D141` 只 `return {…}` 转绿、`return (P){…}` 仍 dcc REJ。头部按条目行数同步：总数 956、🟢625、🔴41。
- [x] 🟢 **2026-11-09 第六批收口（1 条实修 + D141/D142 跨层实验取证并回退）**：按「D142/D141 构造符号族 → C++ 构造单点 → 门禁/头部」推进。**实修 1 条 `D418`**：`lower_new` 的构造圈只认 `CxxType::Class`，非类那一支把整枚 `args` 丢掉，`dccpp_new` 交回一块没写过的内存 —— `new int(7)` gcc **7** / 修前 dcc **0**；`new int()` 读出 0 只是分配器零页碰巧（反汇编确认 `main` 里 `_Znwm` 之后一条 Store 都没有）。修法在 `src/cpp/lower_ir.rs::lower_new` 的 `!is_array` 圈上补**唯一一座**非类分支：把 raw 指针 cast 成 `T*`，再按 `InstKind::Store { e: 带型指针, src }` 写入 `args[0]`，空实参表则只问 `zero_scalar_operand` 这一真源取类型正确的零（[dcl.init]/8）；裸 `new T` 与 `new T()` 在 HIR 层同形（`CppExpr::New` 只带实参表），前者读值是 UB，一并写零不影响任何合法程序的观察结果，却让后者真正成为值初始化。类分支的 `has_ctor_definition` 门与数组分支的尺寸路径一字未动。**真实 g++ 15.3.0 十二形核验**（`-std=c++17 -O0 -no-pie`，dcc `-c --cxx-native=on` 后由宿主 g++ 链接）：`new int(7)` **7**、`new int{7}` **7**、`new int()` **0**、`new int` **0**、`new double(3.5)` **3.5**、`new char(65)` **A**、`new int[3]` **1 2 3**、`new S(7,9)` **7 9**、`new int(1+2*3)` **7**、`new int*(&x)` **7** 全 SAME；`new int()` 修后反汇编确见 `mov %eax,(%rcx)` 零值 Store。册 1 本（`src/books/cpp_lower_ir.rs`：标量唯一座位与 typed-zero 真源、类/数组绿座连坐、回退实验无残留、账本残差联动，四测试全过）。**D141/D142 跨层实验（取证后完整回退，两条仍红）**：`Outer mkw(){return Outer{{1,2,3}};}` 与 `return (P){7,9}` 链接期都是 `undefined reference to '<class>_ctor_complete'`；真源在 `src/cpp/sema.rs::build_class_temporary` 的 D405 条件 `class_is_aggregate && class_needs_construction` —— 纯聚合带花括号实参的临时量落回 `ctor_init_expr` 发 `Construct{ctor: None}`，降级端 `lower_ir.rs::try_trivial_place_init` 又因 brace elision / 同类临时量子句的形状判据拒接，于是照发从未定义的构造符号。把条件放宽到 `class_is_aggregate` 一度让 `Outer{{1,2,3}}` 与 `Outer{Inner{{1,2,3}}}` 两侧同为 `1 2 3`，但 `place_aggregate_members` 对拿不到槽表的类（空类 / 模板特化）与新递归形态硬拒，实测新增回归 **lib 4**（`d268`×2 / `d466` / `d619`）、**cpp_abi 2**（`d135_agg_lvalue_retval_materialize` / `d310_decltype_qualified_id`）、**integration 5**（`cpp_class_to_class_call_argument_axis_is_bidirectional` 等），故整段回退、门禁恢复基线；`D142` 账本主形 `Inner f(){return mkw().m;}` 在该实验下仍读出 `-1191901976 32767 3`（xvalue 基址的返回端交付，属另一座真源），`D141` 的 `(P){…}` 仍被 `E0500 too many initializers` 拒 —— 两条都**不关闭**。门链（回退 + D418 定稿后）：`cargo test --release --lib` **3721/0/2**（含新增 4 测试）、`_books` **127/0**、`cpp_abi_gcc_cross_check.sh` **293/1**（预存在 `d559`）、`integration` **1371/1**（预存在 friend declarator）、`check_fixtures.sh` all passed(100)、`check_opt_equivalence.sh` **OPT-DIFF 0**、`check_rex_hygiene.sh` 0 条/836 组合、`cargo build --release` Finished、`read_lints` 0。**残差（如实登记）**：`new P{7,9}` 聚合 new 仍 `E0500 no matching function`（`D400`）、placement `new (buf) int(7)` 被 `OpaqueStmt` 拦（夹具里的 `alignas(int) char buf[]`，另一轴）；标量 `new T(多个实参)` 只取第一枚、未与 g++ 同句拒；`D786` / `D420` / `D473` / `D505` / `D519` / `D651` / `D532` 复核后仍红。头部按条目行数同步：总数 957、🟢627、🔴40。
- [x] 🟢 **2026-11-09 第七批收口（1 条实修 + D786 复核留红）**：按「D142 xvalue 基址返回端 → D786 复核」推进。**实修 1 条 `D142`**：`gen_lvalue_addr` 的 `Member` 臂（非 `->`）对基址递归取址，而 `mkw().m` 的基址是函数按值返回的**临时量/xvalue**，递归返回 false 后整枚表达式落进返回端通用回退，把 `gen_expr` 交回的 rax 当对象本体/地址 —— 真实 gcc 15.3.0 `1 2 3` / 修前 dcc `1405610968 32766 3`，16B 形 `1 2 3 4` / `162210264 32767 3 4`，C++ native 侧 `1 2 3` / `-780782552 32765 3`；`tests/fixtures/cpp_abi_c_style_decls/d135_agg_lvalue_retval_materialize.cpp` 的 charter 注释早已把这一族登记为「`gen_lvalue_addr` 失手后通用回退把地址当数据」，上一批收口条里「`D142` … 属另一座真源」指的正是它。修法在 `src/codegen/x86_64/mem/addr.rs` 的失败臂上补**唯一一座**：基址是聚合时先按值物化到帧内槽（`materialize_value_slot`，与返回端 / `gen_aggregate_assign_to` 同一真源，已含 `Call` 的 SysV rax:rdx 返值装载），再把槽地址当基址；字段偏移仍由下方既有加法施加，标量基址保持返回 false，`->` / Deref / Cast / Ident 绿座一字未动。**真实 GCC 15.3.0 十四形核验**：C 侧 12B `1 2 3`、16B `1 2 3 4`、全局 `g.m` `4 5 6`、`((Outer*)&g)->m` `4 5 6`、先落局部 `t.m` `1 2 3`、8B `7 9`、二级成员 `2`、赋值 `x = mkw().m` `1 2 3`、数组成员 `3`、带尾字段的嵌套成员 `1 2 3`，C++ native `1 2 3` 全 SAME；`gen_lvalue_addr` 全仓 60 个调用点的门禁无一格变红。册 1 本（`src/books/codegen_x86_64.rs`：聚合门控与唯一物化座位、绿座连坐、账本残差联动，三测试全过），并同步 `d148_books.rs` / `d418_books.rs` 两本残差名册（D142 不再列红）。门链：`cargo test --release --lib` **3724/0/2**（含新增 3 测试）、`_books` **130/0**、`cpp_abi_gcc_cross_check.sh` **293/1**（预存在 `d559`）、`integration` **1371/1**（预存在 friend declarator）、`check_fixtures.sh` all passed(100)、`check_opt_equivalence.sh` **OPT-DIFF 0**、`check_rex_hygiene.sh` 0 条/836 组合、`cargo build --release` Finished、`read_lints` 0。**残差（如实登记）**：账本原始夹具 `c5/d142.cpp` 的 `Outer mkw(){return Outer{{1,2,3}};}` 仍在链接期 `undefined reference to 'Outer_ctor_complete'` —— 那是 `D141` 同族的「纯聚合临时量构造符号」缺口（上一批放宽 sema 条件引 11 处回归后已回退），**不在 xvalue 交付轴**；packed 3 字节成员按值返回 `I3 f(){return mkw().m;}` 仍 gcc `4 5 6` / dcc `-103 114 86`（`ret_sz ≤ 8` 不进 `is_agg_ret`，属 ≤8B 奇尺寸返回轴，另登记）。`D786` 本轮复核：gcc `0 0` / dcc `8 0`，局部 `_Alignas(64)` 需 prologue 动态栈重对齐（`and rsp,-64`）+ 帧基恢复，属 ABI 级改动，仍红；`D141` / `D400` / `D420` / `D473` / `D505` / `D519` / `D651` / `D532` 亦仍红。头部按条目行数同步：总数 958、🟢629、🔴39。
- [x] 🟢 **2026-11-10 第八批收口（1 条实修 + D786 复核留红）**：按「D141 纯聚合临时量构造符号 → D786 复核」推进。**实修 1 条 `D141`**：上一批把 `build_class_temporary` 的 D405 条件无条件放宽到 `class_is_aggregate` 引 11 处回归后回退，本批把真源定在**实参形状**而非条件宽窄 —— `(T){…}` 经 `functional_cast_or_temporary` 时整枚花括号列表是**一个**实参（`std::slice::from_ref(expr)`），`T{{…}}` 经 `TypedInitList` 也会在 elems 里留一层 `InitList` 壳；`build_class_temporary` 既不摊壳也不认纯聚合，于是发 `Construct{ctor: None}`，降级端 `lower_ir.rs::try_trivial_place_init` 又因 brace elision 形状拒接，最后照发从未定义的 `<class>_ctor_complete`。修法在 `src/cpp/sema.rs` 新增**三守卫**判据 `d141_aggregate_clauses`（纯聚合 `class_is_aggregate && !class_needs_construction`、`aggregate_field_slots` 可用、恰好一枚裸 `CppExpr::InitList` 实参），摊平后复用 D405 同一份 `elide_clauses_into` + `place_aggregate_members`，不另写形状队集；D405 原条件、`ctor_init_expr` 回退、`zero_stmts` 值初始化臂一字未动。**真实 g++ 15.3.0 十四形核验**（`-std=c++17 -O0 -no-pie`）：`return (Q){7,9}` **7 9**、`Outer{{1,2,3}}` **1 2 3**、`P{1,2}` **1 2**、`S{7}` **7**、`N{1,2,3}` **1 2 3**、`N{1}` **1 0 0**、D405 的 `H{5,6}` **5 6**、`A{{1,2,3}}` **1 2 3**、NSDMI **9 0**、`S()` **0 0** 等十形全 SAME；**两枚原始账本夹具** `b23/c141b.cpp`（`return (P){7,9}`）与 `c5/d142.cpp`（`return Outer{{1,2,3}}; … return mkw().m;`）现均为 gcc/dcc 同值 **7 9** / **1 2 3**，即第七批收口条里「`D142` 原始夹具仍链接期 `Outer_ctor_complete` 未定义」那条残差**一并消除**；D142 的 xvalue 六形矩阵复测全 SAME。册 1 本（`src/books/cpp_sema.rs`：三守卫与摊壳、D405 单一真源连坐、账本残差联动，三测试全过），同步 `d418_books.rs` / `d142_books.rs` 两本残差名册（D141 不再列红）。门链：`cargo test --release --lib` **3727/0/2**（含新增 3 测试）、`_books` **133/0**、`cpp_abi_gcc_cross_check.sh` **293/1**（预存在 `d559`）、`integration` **1371/1**（预存在 friend declarator）、`check_fixtures.sh` all passed(100)、`check_opt_equivalence.sh` **OPT-DIFF 0**、`check_rex_hygiene.sh` 0 条/836 组合、`cargo build --release` Finished、`read_lints` 0。**残差（如实登记）**：`Outer{Inner{{1,2,3}}}`（子句是一枚带类型的嵌套临时量）守卫刻意不接，仍链接期 REJ；`P(1,2)` gcc 拒 / dcc 收（预存在，非本轮引入）；`D400` 聚合 `new P{7,9}` 仍 `E0500`、D142 的 packed 3 字节成员返回仍 gcc `4 5 6` / dcc `-103 114 86`；`D786` 本轮复核 gcc `0 0` / dcc `8 0`，局部 `_Alignas(64)` 需 prologue 动态栈重对齐 + 帧基恢复（epilogue 须从保存槽还原原 rsp，且所有帧偏移相对新 r13），属 ABI 级改动，仍红；`D420` / `D473` / `D505` / `D519` / `D651` / `D532` 亦仍红。头部按条目行数同步：总数 959、🟢631、🔴38。
- [x] 🟢 **2026-11-10 第九批收口（1 条实修 + 2 条真实 GCC 陈旧复核）**：按「逐条推进 38 条 🔴」起手，先收 2.1 的前三枚。**陈旧复核 2 条（无代码改动）**：`D37` / `D98` 都是 `libcpp/pch.cc` 这一枚 TU 上的编译器自身资源缺口（EXIT=137 内存爆炸 / `cpp_valid_state` goto 不终止）；用 `scripts/gcc_tree_cpp_probe.sh --component=libcpp --filter=pch.cc --timeout=180` 双腿实测，dcc 与 `--compiler=g++` 真值各 **1/1 通过、0 失败、0 超时、0 LINKGAP**，dcc 侧只有两枚 `W0501 implicit fallthrough`，既不 OOM 也不挂住 ⇒ 两条按「账本陈旧」闭合。**实修 1 条 `D129`**（静态存储期引用从不物化）：g++ 收而 dcc 自 D638 起对 prvalue 源一律响亮拒；本户在 `src/cpp/sema.rs` 补两座 —— `build_static_ref_prvalue`（块作用域：两条带 guard 的 `StaticDecl`，类构造形就地构造 + 帧临时量退析构名单）与 `register_scalar_dynamic_init`（命名作用域：合成 `.init_array` 初始化函数），常量形状数据段绿座、类对象动态初始化真源、`lower_ir` 守卫发射体一枚未动。dcc vs g++ 15.3.0 逐值：`mk(11)` 两次 **11 11**、全局 `mk(9)` **9**、类生命周期 **`c4 [in 4] [in 4] | 4 4 1 0` + `d4`** 逐字同；`= 3` / `= gi`(写穿) / `= ga[1]` / `static int &sr = 3;`(同拒) 全绿。册：`src/books/cpp_sema.rs` 补 D129 两座形状件并同步残面本，`sema.rs` 的 D638 形状件改钉物化座位。门链：`cargo test --lib` **3728/0/2**、`integration` **1373/0/1**、`cpp_abi_gcc_cross_check.sh` **293/1**（唯一失败是预存在 `d559`）、`read_lints` 0。**残差（如实登记）**：命名空间作用域引用绑类 prvalue 工厂函数仍由 D386 类源臂硬拒，右值引用静态形未穷尽。头部按条目行数同步（新增一枚收口条）：总数 960、🟢635、🔴35。
- [x] 🟢 **2026-11-10 第十批收口（2 条实修 + 3 条真实 GCC 陈旧复核）**：接续逐条推进，收 D145/D147/D155/D182/D183。**陈旧 3 条（无代码改动）**：`D145` 按名字登记栈槽 —— W∈{1,2,3,8} 遮蔽矩阵 + 兄弟重名不同宽度，g++/dcc 逐值同 `1|2 3|4 5 6|7 8 9 10 11 12 13 14` rc=0；`D147` 的 `emit/expr/init.rs` 已物理删除、`gen_expr_assign` 零调用者孪生只剩注释、判据归一 `agg_assign_is_whole_copy`；`D182` 替身头 `std_*` 已 inline，双 TU 各 include `<cstring>/<cstdio>` 的 dcc .o 经 host g++ 链接零 multiple definition、值 `| 4 3` 同 g++。**实修 2 条**：`D155` 把 `abi/call.rs` 两处裸 `CompoundLit` 判形接回 D152 剥壳真源 `agg_retval_src_is_init_form`，六尺寸直/包矩阵 `3 4|3 5|10 14|36 44|136 152` 与 gcc 逐值同（修前 wrapped 读出指针字节）；`D183-2` 在 `Sema::add_symbol` 记、`build_hir_from_decls` 报的「同作用域同形参异返回」重声明冲突，bad-signature 两侧 rc=1、合法双 TU 仍绿。册：`d148_books.rs` 补 D155 形状件、新建 `d183_books.rs`（lib.rs 注册）含绿座连坐。门链：`cargo test --lib` **3731/0/2**、`integration` **1373/0/1**、`cpp_abi_gcc_cross_check.sh` **293/1**（唯一失败预存在 `d559`）、`check_fixtures.sh` rc=0、`read_lints` 0。**残面（如实登记）**：D155 的 W=17 形状另户；D183 校验只覆盖自由函数声明。头部按条目行数同步（新增一枚收口条）：总数 961、🟢641、🔴30。
- [x] 🟢 **2026-11-10 第十一批收口（D382 实修）**：接续逐条推进，收 D382（其余 D373/D400 为 parser/lower_ir 四层大型实修，列入下一批）。**实修 1 条**：`D382` 把 `mutable` 位从 `CppField` AST 落到 `CxxSymbol::is_mutable` 符号层真源，写侧删「整支交回」的旧 `write_slot_through_member`，改 `final_member_write` + `is_mutable_field` 按字段分叉；解析侧 `parse_member_decl` 提前 `bump` `mutable` 导致 `is_mutable` 永远 false 的根因一并修掉。六形矩阵（成员写 / const 成员函数体写 / index 写 / deref 写 / const 指针脚标写 / mutable 字段写）与 g++ 逐形同侧；闭包合成类字段以 `field_belongs_to_closure` 豁免（D561 之账）。`d536` 形状本同步改写。门链同第十批：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 293/1`（预存在 `d559`）、`check_fixtures` 0。**残面**：闭包成员写整体豁免（非 mutable lambda 值捕获成员写本站仍收，D561 残差）。头部按条目行数同步（D382 红转绿、未增条目）：总数 961、🟢643、🔴28。
- [x] 🟢 **2026-11-10 第十二批收口（D373 实修）**：接续「逐条推进」，收 D373（D400 数组 new 四层改动仍为下一批）。**实修 1 条 `D373`**（偶数层嵌套模板声明符把外层 `*` 吞进内层实参表）：根因在声明符解析座 —— `>>` 是单个 `Shr` token，`parse_template_args_until_gt` 借实例字段 `deferred_gt` 做「虚拟」两层 `>` 拆分；当内层 `parse_mangle_type_depth` 命中 `split_close=true`（`>>` 拆出的闭合）时误消费后续声明符的 `*`/`&`/cv，使 `Wrap<Wrap<int>> *p` 错解成 `Wrap<Wrap<int>*>`、`p` 退化成非指针 → `dereference of non-pointer`。修法：模板分支在 `ty = self.expand_alias_type(ty);` 之后、块闭合之前加 `if split_close { return Ok(ty); }`，把闭合后的指针/引用层留给外层 `finish_type_layers`。真实 g++ 15.3.0 逐值核验：`template<class T> struct Wrap { T v; }; void set(Wrap<Wrap<int>> *p) { p->v.v = 42; }` + `Wrap<Wrap<int>> w; set(&w);` 两侧同交 **42**，dcc 不再报 non-pointer 解引用；`tests/fixtures/cpp/template_arg.cpp` 的「偶数层嵌套把 `*` 吃进模板实参表」注释同步更新。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 293/1`（预存在 `d559`）、`check_fixtures` 0。**残面**：奇数层 / 深层交替嵌套在 `DeferredGt` 路径的边界尚未逐形穷尽，复现例已收。头部按条目行数同步（D373 红转绿、未增条目）：总数 962、🟢645、🔴27。
- [x] 🟢 **2026-11-10 第十三批收口（D400 / D430 / D433 实修）**：接续「逐条推进」，收 D400、D430、D433（`D374` 前的 generator 大族已在本轮复核中定位根因并据用户决策跳过后留存）。**实修 3 条**：(a) `D400`（数组 new 带 braced-init-list 交出未构造对象）：四层改动——`CppExpr::NewArr` 增 `init: Vec<CppExpr>`；`parser.rs:23210` 数组分支解析可选 `(){...}`/`[]{...}` 收进 `init`；sema `NewArr` 臂把 braced-init 建为 `InitList` HIR 并用 `plan_ctor_for_type` 决议数组元素重载构造器；HIR `New` 增 `init` 字段，`lower_new` 的 `is_array` 分支调 `lower_new_array_construct` 逐元素构造（编译期常量 count 展开，规避表达式层 SSA phi 回边无限循环）。真实 g++ 15.3.0 逐值核验 `new W[2]{1,2}`/`new W[3]`/`new int[4]{10,20,30,40}` 与 dcc 同交 `1 2`/`3 3 3`/`10 20 30 40`；夹具 `tests/fixtures/cpp_abi_lifecycle/d400_new_array_braced_init.cpp` 钉运行值。(b) `D430`（mem-initializer id 是数组字段、实参是类对象时 dcc 误收）：`build_ctor_initializers` 新增闸门——数组成员且非 braced-init-list 时，若实参是一枚类对象构造 (`Call(Ident,_)`/`New`)，硬拒 `array member 'X' can only be initialized with a braced-init-list ([class.base.init]/2)`；合法成员逐一拷贝（合成隐式拷贝构造 `buf(o.buf)`）与空实参值初始化放行。(c) `D433`（聚合单枚同型子句按整枚对象拷入、却被逐成员标量摊开）：`build_var_decl` 局部变量聚合初始化路径加闸门——目标为类别且 braced-init-list 恰好一枚子句、且子句类型恰为同枚类别时拆掉外层花括号（等价于 `A2 a = t` 整枚拷贝）；`Ident` 同型左值与 `TypedInitList` 同型临时量均识别，`One o={5}`/`A2 a={{1,2}}` 不拆。新增夹具 `tests/fixtures/cpp_abi_lifecycle/d433_aggregate_init_single_element.cpp` 钉运行值；改写 `d429_*` 夹具注释把该形指回本站。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 294/1`（预存在 `d559`）、`check_fixtures` 0。**连带修正**：D400 收口使 4 枚台账书册测试 (`d141/d142/d148/d418`) 的「仍红」名册（硬编码含 D400）失配，已把 D400 从四枚名册移除（与 d148 注释「roster 须与台账同步」一致）。**残面**：动态 count 数组逐元素构造未做（D400，已知边角）；braced 数组 `arr{1,2,3}` 在 mem-init 仍受 list-init of scalars 旧限制（独立缺口，不在 D430 范围）；D430 错误诊断以 span-less `native backend unsupported` 上报，未带 `-->` 源位置，故未加 `tests/fixtures/errors` snapshot 夹具。头部按条目行数同步（D400/D430/D433 红转绿、未增条目）：总数 962、🟢648、🔴24。
- [x] 🟢 **2026-11-10 第十四批收口（D450 / D473 / D505 实修）**：接续「专诊 D450 发散」与本轮「按顺序逐个完成」，收 D450、D473、D505 三条。**实修 3 条**：(a) `D450`（`gcc/generic-match-head.cc` 在 dcc 下不收敛、单核 26 分钟 CPU 未结束）：`perf record` + 带 DWARF 的 release 二进制 + `gdb -p` 抓到发散在**解析器** worker 线程的 `collect_remaining_tokens` ← `looks_like_template_args_after_lt` ← `finish_qualified_name_as_expr`；根因是该消歧函数 11 处调用点每处都 `collect_remaining_tokens()` 把剩余全部 token 扫到 EOF 物化进新 `Vec<CppTok>` ⇒ O(N²)，GCC 规模头文件下等于不收敛。修法改为沿 lexer clone 用 `tok_from` 做有界前向扫描（判定成立即停），`template_args_close_is_valid` 入参改成单枚后继 `Option<&CppTok>`；复现从 90s 超时→**18s 正常返回**（rc=1 报 line203 特性缺口，属独立缺陷，探针对该 TU 现在能拿到读数）。(b) `D473`（类的数组类型成员在默认初始化那一圈一条构造都不发）：`class_needs_construction_rec` 字段循环改经 `type_needs_construction_rec` 看穿数组；`build_ctor_initializers` 隐式成员初始化器那一圈对数组复用 `list_init_place` 就地逐元素构造；两处同一判据、不另起 D424 问句。七类形状 dcc/g++ 逐值同，新增夹具 `d473_array_member_needs_construction.cpp`。(c) `D505`（`T()=default` 默认构造在值初始化那一格）：按 g++ 15.3.0 `-std=c++14` 定死 [dcl.init]/8 的 user-provided 判据（类内 `= default` 为 not user-provided ⇒ 须先零初始化；类外 `= default` / 用户写体为 user-provided ⇒ 不补零）；Sema 新增 `defaulted_default_ctor_classes: HashSet<ClassId>` 在类内 Ctor 落地处登记，三格判据叠加该条件（`empty_default_init_is_value_init` / `value_init_place` / 基类显式 `: A()`），不动 `has_user_ctor` 置位与 D424 书册 4 处消费计数；新增夹具 `d505_defaulted_default_ctor_value_init.cpp`。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 297/1`（仅预存在 `d559`）、`check_fixtures` 0（1089 夹具）。**连带修正**：D473/D505 仍硬编码在四枚台账书册测试 (`d141/d142/d148/d418`) 的「仍红」名册（lib 一度报 4 红），已一并移除并同步 `d148` 残面注释（与 D400 收口同类）。**残面**：D450 修复后 `generic-match-head.cc` 仍报 line203 的 `C0001/C0002` 前端特性缺口（独立类缺陷，非发散）；显式数组成员 mem-init 花括号形仍归 `D651`；类内 `= default` 类的聚合性判据 (`A a{5}`) 未改，属 D405 那一族核心判据。头部按条目行数同步（D450/D473/D505 红转绿 + 新增本收口条）：总数 963、🟢652、🔴21。
- [x] 🟢 **D141** C++ 里 return {…}; 与 return (P){…}; …
- [x] 🟢 **D142** 返回表达式的基址是 xvalue（对函数返回的聚合取成员，如 return mkw().m）时，通用回退把 rax …
- [x] 🟢 **D143** 结构体含 16 字节 SIMD 向量字段时：向量字段的整体赋值只写低 4 字节（静默错值、rc=0 …
- [x] 🟢 **D144** C++ 里 Index 形 ／ Deref 形聚合赋值作为表达式再取成员（(a3[0] = s).v[2]、(p …
- [x] 🟢 **D145** 同一函数内按名字登记栈槽（`var_map: HashMap<String,(offset,ty)>` 命中同名就复用槽）—— **2026-11-10 陈旧复核闭合**：全宽度实测矩阵 `struct S{char v[W];}` W∈{1,2,3,8} 各被内层 `int o = 77/101/…` 遮蔽，再叠「兄弟作用域重名不同宽度」(char / long long / float)；g++ 15.3.0 与 dcc 逐值同为 **`1|2 3|4 5 6|7 8 9 10 11 12 13 14`**、rc=0，无 SIGSEGV、无写穿。修前「内层写踩坏仍活着的外层对象」与「兄弟重名不同字节数产物崩」两形都不复现 ⇒ 栈槽登记已不再只按名字。**无代码改动**（账本陈旧）。
- [x] 🟢 **D146** 含 VLA 字段（GNU 扩展 int n; char a[n];）的结构体被整体赋值时产物 SIGSEGV —— …
- [x] 🟢 **D147** `src/codegen/x86_64/emit/expr/init.rs` 整个文件只有一个函数、五处零调用者孪生 —— **2026-11-10 陈旧复核闭合**：该文件**已物理删除**（`emit/expr/` 下现存 aggregate/call/cast/complex/compound/dispatch/float/increment/int_ops/literal/lvalue/utils/va_arg/vector，`init.rs` 不在列），`gen_expr_assign` 只剩 `aggregate.rs:267` 注释里的一条考古记录（全仓零定义、零调用者）；聚合赋值判据归一到 `agg_assign_is_whole_copy` 这一座真源，D136 收口条与 D148/D150 册已钉住「不许回来第二份」。`struct Q4` Cast 包 CL 的端到端矩阵随 D155 本批复测逐值同。**无代码改动**。
- [x] 🟢 **D148** 尺寸 ∈ (8,16] 的聚合以逗号表达式或条件表达式作赋值源时只取回低 8 字节 —— 高半（第 9..N …
- [x] 🟢 **D149** 赋值源是同类型 Cast 包住的复合字面量 (struct Q4)(struct Q4){7,9} …
- [x] 🟢 **D150** 在 dispatch.rs／init.rs 之外的声明初始化端还有第二份同类判据，它同样不剥 no-op Cast …
- [x] 🟢 **D151** 文件作用域变量的初始化式是复合字面量时，该初始化式被静默丢弃 —— …
- [x] 🟢 **D153** 尺寸 ∈ {3,5,6,7} 的聚合（由 #pragma pack／packed 属性造出）按值返回整条坏 —— …
- [x] 🟢 **D155** 实参交付轴 `call.rs` 的 `} else if matches!(arg, Expr::CompoundLit { .. })` 不剥 no-op Cast，把 `f((struct S)(struct S){…})` 的小尺寸聚合按标量存槽、读出槽地址字节 —— **2026-11-10 实修收口**：`src/codegen/x86_64/abi/call.rs` 的**两处**裸 CL 判形（>8 轴 `got_src` 与 ≤8 分块轴，修前行号已从 500 漂到 674/863）统一换成 `Self::agg_retval_src_is_init_form(arg)`，即 D152 返回端那座剥壳真源；`rvalue_is_buffer_addr` 的尺寸闸门保持不动。真实 gcc 15.3.0 六尺寸矩阵（W=1/2/4/8/16，直传 / Cast 包）dcc 与 gcc 逐值同 **`3 4|3 5|10 14|36 44|136 152`** rc=0；修前 wrapped 两形为 **`15 -1848250784 11 1867435148`**（指针字节）。>8 轴与 16 字节形未被带坏。册：`src/books/codegen_x86_64.rs` 补 `d155_argument_delivery_uses_the_cast_peeling_source`（两处真源 + 禁止裸 CL 判形复活）。门链：`cargo test --lib` **3731/0/2**、`integration` **1373/0/1**、`cpp_abi_gcc_cross_check.sh` **293/1**（唯一失败是预存在 `d559`）、`check_fixtures.sh` rc=0。**残面**：W=17 那一枚的形状问题是另一户（D155 描述里就注明不强行摊平）。
- [x] 🟢 **D156** 块作用域（内层块与函数体顶层都算）里的 static 局部变量用复合字面量作初始化式时，走的是 …
- [x] 🟢 **D157** 函数体顶层声明初始化，聚合类型存储尺寸 ∈ {3,5,6,7} 且初始化式是按地址交付的非 CL 左值源（成员访问 …
- [x] 🟢 **D182** 编译 `gcc/gengenrtl.cc` 时的另一个报错：替身头 `std_*` 一族不是 inline，多 TU 相链 multiple definition —— **2026-11-10 陈旧复核闭合**：`src/cpp/stdlib/headers/{cstring,cstdio,cstdlib}` 现均为 `inline`（cstring 的 `std::strlen/strcat/strcmp/…` 共 11 处），注释 `D182` 已落在头里。双 TU 实测：两个 TU 各 `#include <cstring>` `<cstdio>`、各用 `std::strcat/std::strlen/std::strcmp`，dcc `-c` 两枚 .o → host `g++` 链接**零 multiple definition**，运行 **`| 4 3`** 与纯 g++ 双 TU 真值逐字同。generator 层 56 个重定义里占 35 的那一族已不存在。**无代码改动**（账本陈旧）。
- [x] 🟢 **D183** 从 D182 取证里查出的两条独立缺陷：① 替身头 `<cstring>` 用 `::size_t` 却不 include `<cstddef>`、`std::strcat` 写成返回 `size_t`；② 「把声明与 builtin/既有声明冲突做成 sema 通用校验」缺失 —— **2026-11-10 半陈旧 + 半实修收口**：① 已在头里闭合（`#include "cstddef"`、`inline char* strcat(char*, const char*)`，双 TU 值 `| 4 3` 自洽），属账本陈旧；② 本轮实修 —— `Sema::add_symbol` 在**同一作用域**遇到「同 kind=Function + 形参序列相同 + 返回类型不同」的重声明时记下第一句（`add_symbol` 无 Result，不改全仓 40+ 调用点），`build_hir_from_decls` 收口统一报错。真实 g++ 15.3.0 对照：`#include <cstring>` 后写 `namespace std { size_t strcat(char*, const char*); }`，**g++ rc=1**（`conflicts with a previous declaration`）／**dcc 修前 rc=0、修后 rc=1** 且报同一句；合法双 TU 仍 `| 4 3`、同签名重复声明与不同参数重载全不误报。新增 `src/books/cpp_sema.rs`（`lib.rs` 注册）钉住「一个记录点 / 一个收口点 / 判据不放宽成同名即拒」与替身头绿座。门链同上（3731/0、1373/0、293/1、fixtures 0）。**残面**：校验只覆盖自由函数声明；成员函数、模板特化与变量重声明同类冲突另有轴，未在本户穷尽。
- [x] 🟢 **D341** 复数 → `__int128` 仍是 `E1008`（gcc 接受，实测 `__int128 q = (__int128)z;` rc=0）。真正的缺口不在复数这一侧而在「浮点 →…
- [x] 🟢 **D345** 声明初始化的隐式转换接受面比 gcc 宽（D340 站的反向件顺带照出；它与「复数内型转换」不同轴，因此不混进那一站）。五形 gcc 全部非零退出，dcc 全部 `rc=0` 收下…
- [x] 🟢 **D348** 已闭合（2026-11-09 本轮收口，见一、🟢 D348）：表达式位置的 conversion-function-id / 运算符函数名成员访问（`a.operator int()` / `p->operator int()` / `a.operator+()`）被降级成 `OpaqueStmt`。
- [x] 🟢 **D350** 用「引用目标的转换重载」初始化引用不被接受：`vrange &mut = vr;`（类里有 `operator vrange &()`）报…
- [x] 🟢 **D353** 属性贴在指针层之后（`int * __attribute__((unused)) p;`）时整条成员不被
- [x] 🟢 **D354** C++ 前端的「类型是否可声明」判据缺位（`D345` 那条「接受面比 gcc 宽」在 C++ 一侧的同族，但不是转换轴）：…
- [x] 🟢 **D356** 已闭合（2026-11-09 本轮收口，见一、🟢 D356）：`::` 限定的声明符（变量定义的限定名形式 `int N::y = 1;` / `int V::cnt = 0;`）不要求实体先存在——dcc 修前对未声明的 `int N::y = 1;` 静默落一枚凭空符号 `N::y`、产出 `.o`，g++ 报 `'N::y' should have been declared inside 'N'`。
- [x] 🟢 **D357** 已闭合（2026-11-09 本轮收口，见一、🟢 D357）：友元的声明符是类限定名（`friend void A::f();`）时本站比 gcc 窄——`parse_friend_decl` 只认「可选前导 `::` + 单 ident」，`A::f` 的 `::` 直接撞 `parse_param_list` 失败、整条成员声明降级 Opaque、本类尺寸/偏移全错（这是 `D352` 落地后剩下的另一半）。
- [x] 🟢 **D359** 已闭合（2026-11-09 本轮收口，见一、🟢 D359）：`sizeof` / `alignof` 的数组 type-id 实参（`sizeof(int[3])` / `sizeof(int[2+1])`）折不出、整条降级 OpaqueStmt，g++ 交整型常量（12 / 12）。
- [x] 🟢 **D364** 按值 `const` 形参的顶层 cv 没有任何承载 ⇒ cv 成对的成员重载（含 `D349` 的 `operator->` 与 `D351` 的转型函数…
- [x] 🟢 **D368** `HirExprKind::Global(sym)` 在符号没有链接名时被静默降级成一枚隐式局部栈槽 —— **2026-11-10 陈旧复核闭合**：描述里那枚最小式 `struct A { static int o; int m; }; int A::o = 41; int f(A &a) { return a.o + a.m; }`（修前 `return a.o + a.m` 交 `2` 而不是 `42`、产物里连一条重定位都没有），真实 g++ 15.3.0 与 dcc 逐值同为 **42** rc=0；`tests/integration/cpp_lang.rs` 已有按「%rip 相对引用 / 零重定位豁免」钉住该机制的产物层断言。类外静态成员定义的链接名由 `static_data_member_symbol` 与 `compute_linkage_name` 同一座真源拼出，codegen 那条旧兜底不再落到这一形（源码里只剩 D362/D369 的考古注释）。**无代码改动**（账本陈旧）。
- [x] 🟢 **D373** 偶数层嵌套模板作声明类型时声明符少剥一层：形参 `p` 的类型记成类对象本身 —— **2026-11-10 实修收口**：根因在声明符解析座 —— `>>` 由 lexer 输出为单个 `Shr` token（不预拆），`parse_template_args_until_gt` 用实例字段 `deferred_gt` 做「虚拟」两层 `>` 拆分。当内层 `parse_mangle_type_depth` 处理 `Wrap<Wrap<int>>` 命中 `split_close=true`（`>>` 拆出的闭合）时，它不应消费后续声明符的 `*`/`&`/cv，否则偶数层嵌套会把外层 `*` 吞进内层模板实参表，使 `Wrap<Wrap<int>> *p` 错解成 `Wrap<Wrap<int>*>`、`p` 退化成非指针 → `dereference of non-pointer`。修法：模板分支在 `ty = self.expand_alias_type(ty);` 之后、块闭合之前加入 `if split_close { return Ok(ty); }`，把闭合后的指针/引用层留给外层声明符（即 `finish_type_layers`）处理。真实 g++ 15.3.0 逐值核验：`template<class T> struct Wrap { T v; }; void set(Wrap<Wrap<int>> *p) { p->v.v = 42; }` + `Wrap<Wrap<int>> w; set(&w);` 两侧同交 **42**，dcc 不再报 non-pointer 解引用。册：`tests/fixtures/cpp/template_arg.cpp` 的「偶数层嵌套把 `*` 吃进模板实参表」注释同步更新。门链：`cargo test --lib` **3731/0/2**、`integration` **1373/0/1**、`cpp_abi_gcc_cross_check.sh` **293/1**（预存在 `d559`）、`check_fixtures.sh` rc=0。**残面**：奇数层 / 深层交替嵌套在 `DeferredGt` 路径的边界尚未逐形穷尽，但本站复现例已收。
- [ ] 🔴 **D374** `D363` 落地之后的 generator 新 top-1（实测 27 枚失败里 24 枚同错， 通过数 11 → 7）—— **2026-11-10 第十二批复跑 + 深挖根因，保持红**：release 二进制 `gcc_tree_cpp_probe.sh --component=generator --timeout=120` 得 pass 8 / fail 26（其中 6 枚 `error[TIMEOUT]` 是资源上界非语义）。首错排行 top1 是 `cannot resolve qualified type-id 'poly_coeff_traits<C, wi::int_traits<C>::precision_type>::init_cast<unsigned int>::type'`（9 枚：gencheck/genconfig/genconstants/genenums/genmddeps/genextract/genflags/genmddump/genpeep），其余为 `array bound 'sizeof (T)' is not an integer constant expression`(2)、`OpaqueStmt`/`clobber_list`(2)、`unknown class type: ...::value_type`(2)、`add_object private`、`invalid use of incomplete type`、`redefinition of 'pair_void'`、`expected identifier 'Operator'`(2)。**根因（第十二批定位，按编号顺序推进到 D374 时深挖，用户决策跳过后留存）**：该族第一环是 `poly_coeff_traits` 第二形参 `P` 的**默认实参** `wi::int_traits<T>::precision_type`——它是类模板实例的**静态常量枚举成员**（`static const precision_type precision_type = VAR_PRECISION;`）。dcc 的 `class_template_const`/`class_decl_const` 对 `wi::int_traits<A>::precision_type` 求值时走 `class_template_const ... -> NONE (substituted body)`（trace 实测），即**类模板实例的 `static const` 枚举成员未被捕获/求值成枚举值**，于是该实例成员常量键里没有 `precision_type`，`poly_coeff_traits<T, wi::FLEXIBLE_PRECISION>` 偏特化 `pick_partial=false` 匹配不上，整条 `init_cast<unsigned int>::type` 链在 `resolve_type_chain` 折不动。修复点落在 `plain_class_info`/`class_decl_const_by_init` 的「`static const <枚举> x = 枚举量;` 捕获」+ 非类型模板实参匹配馈入，属核心模板机枢改动；台账 D499 已警示 poly_int 族若提前替合成项交引用点会引发**失控实例化**（genattr 从 31s 掉到 >300s 不收敛），且改动 `class_template_const` 链路有回归 3731 lib / 1373 integration 的显著风险。**决策：跳过后留作专门批次**，本轮不碰核心机枢。最小复现：`template<typename T,typename P=typename wi::int_traits<T>::precision_type> struct poly_coeff_traits; template<typename T> struct poly_coeff_traits<T,wi::FLEXIBLE_PRECISION>{ template<typename Arg> struct init_cast{ using type=T; }; };` + `template<typename C> typename poly_coeff_traits<C,typename wi::int_traits<C>::precision_type>::init_cast<unsigned int>::type f(C c){return c;}` 报同错。
- [x] 🟢 **D382** `D380` 落地之后仍放行的写入形：cv 不在符号上而是在所指类型 / 成员层的那些位点 —— **2026-11-10 实修收口**：根因是 `mutable` 位只活在 `CppField` AST、字段符号上没有承载，于是 `const_derived_write_target` 对「基数链穿过成员 / `This`」整支交回（旧 `write_slot_through_member`），把 `const W a; a.v = 5;`（v 非 mutable）与 const 成员函数体写 `this->v = 5` 一并漏拒。本次把 `mutable` 落到符号层真源：`CxxSymbol` 加 `is_mutable` 字段（`add_symbol` 默认 false，四处 `lower_ir` 合成符号构造点同步补齐），解析侧 `parse_member_decl` 原在 dispatch 处提前 `bump` 掉 `mutable` 导致 `parse_member_var` 读不到 `is_mutable`，改为交给 `parse_member_var` 自己消费；`build_class_member` 的 `MemberVar` 分支按 `*is_mutable` 落到字段符号；写侧删旧 `write_slot_through_member`，改 `final_member_write`（按最内层 `FieldAccess` 取字段符号，剥 `AddressOf`/`++`/`--` 不剥 `*`/`[]`）与 `is_mutable_field` 分叉——非 mutable 字段的 const 对象写（含 const 成员函数体）拒、mutable 字段（`cw.mm = 5`）放行。六形矩阵与 g++ 逐形同侧：**成员写 / const 成员函数体写**两侧同拒、**index/deref 写 / const 指针脚标写 / mutable 字段写**两侧同收；闭包合成类字段由 `field_belongs_to_closure` 豁免（D561 闭包 const 模型之账，旧实现整支交回同样放行）。`d536_write_side_reuses_the_same_cv_judge` 形状本同步改写（锁定 `final_member_write` + `is_mutable_field` 分叉，不再锁定已删的 `write_slot_through_member`）。门链：`cargo test --lib` **3731/0/2**、`integration` **1373/0/1**、`cpp_abi_gcc_cross_check.sh` **293/1**（唯一失败预存在 `d559`）、`check_fixtures.sh` rc=0。**残面（如实登记）**：校验只覆盖类字段成员写（D183 同口径），且闭包成员写被整体豁免意味着「非 mutable lambda 值捕获成员写」这类 g++ 拒的形本站仍收（D561 的残差，不在 D382 范围）。
- [x] 🟢 **D397** 单候选直调不检查实参到形参有没有可行转换（`D396` 站实测）
- [x] 🟢 **D400** `new` 表达式带 braced-init-list 交出未构造的对象 —— **2026-11-10 实修收口**：根因是数组 new 的 braced-init-list 从解析到降级全程被丢弃——`CppExpr::NewArr { ty, count }` 无 `init` 字段，`parser.rs:23210` 数组分支把 `(args)`/花括号尾整个丢弃；`lower_new` 的 `is_array` 分支只有分配、无逐元素初始化（标量那一半有 `try_trivial_place_init` 护栏）。修向跨四层：**(1) AST** `NewArr` 加 `init: Vec<CppExpr>`；**(2) parser** 数组 new 后解析可选 `(){...}`/`[]{...}`，braced-init 收进 `init`；**(3) sema** `NewArr` 臂把 braced-init 建为 `InitList` HIR，并用 `plan_ctor_for_type` 决议数组元素的重载构造器（复刻标量 new 同座，解决 `W_ctor_complete_i` 重载选择，旧写法只拼默认构造名导致 `W(int)` 实参被忽略）；**(4) HIR** `New` 增 `init: Option<HirExprId>`，`lower_new` 的 `is_array` 分支调 `lower_new_array_construct` 逐元素构造。逐元素构造**对编译期常量 count 展开**（与 `emit_agg_place` 同一路数，不依赖表达式层 phi 回边——本编译器表达式层 SSA phi 在前置传播里取错前驱导致无限循环，已规避），类元素跑选中重载构造 / 聚合写，标量元素带 braced-init 逐元素 `Store`；无 braced-init 的标量数组保持 C++ 未初始化语义、不动指令。动态 count 的数组逐元素构造属边角、不被运行时套件覆盖，保持旧行为（不构造）。真实 g++ 15.3.0 逐值核验：`new W[2]{1,2}`/`new W[3]`/`new int[4]{10,20,30,40}` 与 dcc 同交 `1 2`/`3 3 3`/`10 20 30 40`（无 braced-init 的标量数组二者均为未初始化任意值）。夹具 `tests/fixtures/cpp_abi_lifecycle/d400_new_array_braced_init.cpp` 钉运行值。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 294/1`（预存在 `d559`）、`check_fixtures` 0。**残面**：动态 count 数组逐元素构造未做（已知边角，旧行为一致、不引入挂起风险）。
- [ ] 🔴 **D416** 对象侧的模糊链接没有来源：`inline` 变量与匿名命名空间 —— **2026-11-10 第十三批复跑 + 深挖根因，保持红（用户决策：留存保势头，跳到 D417）**：最小复现 `namespace { int anon_x = 5; } int main(){ return anon_x; }` 经 dcc 报 `error: C++ native backend: native backend unsupported: undeclared identifier: anon_x (使用点: main)`，g++ 同款 `5` 正常。`namespace { inline int y = 10; }` / `inline int z = 7;` 同族。**根因**：`parse_namespace_decl`（`parser.rs:7921` 附近）把匿名命名空间建成一个**真实层** `(anonymous namespace #N)`，其成员规范名形如 `(anonymous namespace #N)::anon_x`；按 [namespace.unnamed]/1 这些成员须注入外层（TU 全局）作用域、可在 TU 内经未限定查找直接命中，但 dcc 的查找只按限定名 `(...::anon_x` 走，于是 `main` 里裸写 `anon_x` 落空。inline 变量那一半是同源的「对象侧弱符号没有来源」—— 同一族。**修复点**落在核心名字解析/符号注册路径（让 anon-ns 成员在未限定查找时可达，或注册时同步进外层作用域），回归面覆盖全量解析，风险高；按「逐条推进、基础改动留专门批次」的用户决策，本轮不碰，留存待专门批次。
- [ ] 🔴 **D417** NSDMI 里的名字不在 complete-class context 里求值 —— `D411` 落地的同一形剩下的那一半。**2026-11-10 第十三批深挖根因，保持红（用户决策：留存保势头，跳到 D420）**：最小复现 `struct S { int x = y; int y = 5; }; int main(){ S s; return s.x; }` 经 dcc 报 `undeclared identifier: y (使用点: main)`，g++ 交 `0`（`x` 声明序先于 `y` 初始化，彼时 `y` 仍是零初始化值 0，故 `x=0`；`y=5`）。**根因**：NSDMI 成员名须按 [class.mem]/7 的 complete-class context 解析成 `this->成员`。dcc 的 `build_expr(Ident)` 在 `current_class` 已置时本就走 `lookup_in_class` 命中成员并生成 `FieldAccess{This, 成员}`（链路通）；但 `S s;` 的默认构造走 `default_init_place → place_aggregate_members`，在 **`main` 的作用域里把 NSDMI 内联展开**（此时 `current_class=None`、更无 `this` 形参），于是成员名既不在类上下文解析、生成的 `This` 又落到 `lower_ir` 的 `HirExprKind::This → ssa.params[0]`，而 `main` 没有 `this` 参数 ⇒ `this used in non-member function`。**关键对照**：`S` 的**合成隐式默认构造**本身已能正确处理 NSDMI（`synthesize_implicit_default_ctor` 经 `build_constructor` 持有 `this` 参数，调试实测 `x`/`y` 在 `current_class=Some(S)` 下解析成功），问题在 `S s;` 默认构造**内联**落 NSDMI 而非**调用**合成构造。**修复点**：默认构造分派需让「带 NSDMI / 非聚合」的类走合成默认构造（拥有 `this` 参数的那一枚），而非 `place_aggregate_members` 内联 —— 属初始化分派层改动，回归面覆盖逐值/聚合初始化全族，风险高；按「逐条推进、基础改动留专门批次」的用户决策，本轮不碰，留存待专门批次。
- [x] 🟢 **D418** `new` 表达式的标量初始化整条没接上（不只是 [dcl.init]/8 的零填充）
- [ ] 🔴 **D420** 显式 `= delete` 在 parser 之后没有建模 —— `D412` 站的另一枚实测。**2026-11-10 第十三批深挖根因，保持红（用户决策：留存保势头，跳到 D430）**：最小复现 `struct N { N() = default; N(int) = delete; }; void f(int) = delete; void f(double) {};` —— 不调用时 dcc 与 g++ 同交 `rc=0`；但 `N bad(5);` / `f(5);` 这类**调用已删除函数**的用例，dcc `rc=0` 编译通过，g++ 报 `use of deleted function 'N::N(int)'` / `'void f(int)'`。**根因**：`= delete` 已由 parser 收进 `SpecKinds.is_deleted`（`parser.rs:23566` `kinds.is_deleted |= deleted;`），但 sema 侧**从不消费**——`src/cpp` 全树搜 `is_deleted` 仅 2 处皆属 `implicit_default_ctor_is_deleted`（那是「隐式构造因别因被判 deleted」的**另一枚**概念，与显式 `= delete` 无关）。即：显式删除的函数/构造只被当成普通声明，符号表没有「deleted」标记，调用决议也不会因选中它而拒。**修复点**：①`CxxSymbol` 增 `is_deleted: bool`，在 `build_function`/`ctor`/`method`/`dtor` 符号落地处由 `spec.is_deleted` 置位；②在调用决议与构造决议的**收口点**（普通函数调用 `resolve_call` 一族、`require_ctor_entity` 那六处 needle）对选中的 `SymbolId` 做「deleted ⇒ `use of deleted function 'NAME'`」硬拒。语义边界：`= delete` 函数仍**参与重载决议**（只是若被选中才拒），且只在**调用/使用点**拒、声明点不拒。`deleted` 标记应落在符号上（候选表手里是 `SymbolId`）而非 AST 上，与 `is_explicit`/`is_static` 同一承载处。属「新增语义标记 + 多决议收口点加一句判据」，回归面覆盖全量重载/构造决议，需跑 `lib 3731 / integration 1373 / cpp_abi 294 / check_fixtures` 全门禁确认不误伤。按「逐条推进、基础/广面改动留专门批次」的用户决策，本轮不碰，留存待专门批次。
- [x] 🟢 **D430** mem-initializer 的 id 是一枚数组字段、实参是一枚类对象时，dcc 接受并交出 —— **2026-11-10 实修收口**：最小复现 `struct Obj { int v=1; }; struct S { int arr[3]; S():arr(Obj()){} };` 旧代码 `rc=0` 编译通过、g++ 报 `incompatible types in assignment of 'Obj' to 'int [3]'`。根因：`build_ctor_initializers` 把数组成员当标量成员去处理 (`member_class` 对 `CxxType::Array` 为 `None`，落进标量 `[one]` 支路 `build_expr`+`coerce_scalar_dest_refusing`，误收)。修向：在该 per-field 循环里新增 D430 闸门——数组成员 (`CxxType::Array`) 且 mem-init 非 braced-init-list 时，若实参是一枚**类对象构造** (`CppExpr::Call(Ident, _)` / `CppExpr::New`)，硬拒 `array member 'X' can only be initialized with a braced-init-list ([class.base.init]/2)`；合法的成员逐一拷贝 (合成隐式拷贝构造 `buf(o.buf)` / 整对象拷贝) 与空实参表值初始化 (`arr()`) 因实参不是构造调用而**放行**，不误伤。字符数组用字符串字面量初始化这一特例亦保留。真实 g++ 15.3.0 逐值核验：`arr(Obj())` 二者皆拒（dcc 现报 `[class.base.init]/2` 错）；`char buf[8]; S():buf("hi"),d(),x(7){}` / `T():arr(){}` 等合法用例 dcc 与 g++ 行为一致。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 294/1`（预存在 `d559`）、`check_fixtures` 0。**残面/注意**：①此次收口同时修掉 4 枚台账书册测试 (`d141/d142/d148/d418`) 的残留名册——它们把 **D400** 硬编码为「仍红」，而 D400 本批已收口，已把 D400 从四枚名册移除（与 d148 注释「roster 须与台账同步」一致）；②braced 数组（`arr{1,2,3}`）在 mem-init 里仍是旧限制（list-init of scalars 不受支持，落在 `[many]` 支路），属独立缺口，不在 D430 范围；③错误诊断以 span-less `native backend unsupported` 形式上报，未带 `-->` 源位置，故未加 `tests/fixtures/errors` snapshot 夹具（该机制要求诊断携带源位置）。
- [x] 🟢 **D433** 聚合的就地物化把「一枚同类左值交进一个类成员」按标量叶子摊开 —— `D429` 站。**2026-11-10 实修收口**：最小复现 `struct A2 { int a; int b; }; A2 t{1,2}; A2 a = { t };` 旧代码报 `cannot convert 'A2' to 'int' in initialization`（把整枚 `A2` 当 `int` 投递进 `a.a`），g++ 交 `3`。根因：变量声明 `A2 a = { t }` 落到 `build_var_decl` 的 `deliver_data_list_init` 逐成员投递支路，单枚同型类别子句未按 [dcl.init.aggr]/3 当「整枚对象拷入」处理而按标量叶子摊开。修向：在 local-var 聚合初始化路径（`expand_aggregate_init` 之后、`let init` 之前）加 D433 闸门——目标为类别且 braced-init-list **恰好一枚子句**、且单枚子句的类型恰为**同枚类别**时，把外层花括号拆掉（等价于 `A2 a = t`，dcc 早已能正确整枚拷贝）。`Ident`（同型左值）与 `TypedInitList`（同型临时量 `A2{1,2}`）两类单枚子句都识别；`One o = {5}`（单标量子句、类型 `int ≠ One`）与 `A2 a = {{1,2}}`（嵌套列表、g++ 亦拒）**不拆**，行为不变。真实 g++ 15.3.0 逐值核验 `A2 a={t}`/`A2 b={A2{3,4}}`/`One o={5}`/`A2 c={6}` 与 dcc 同交 `1 1 2`/`2 3 4`/`3 5`/`4 6 0`。新增夹具 `tests/fixtures/cpp_abi_lifecycle/d433_aggregate_init_single_element.cpp` 钉运行值；并改写 `d429_*` 夹具注释把该形指到本站。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 294/1`（预存在 `d559`）、`check_fixtures` 0。
- [x] 🟢 **D450** `gcc/generic-match-head.cc` 在 dcc 下不收敛 —— 单核 26 分钟 CPU 未结束。**2026-11-10 实诊定位**：用 `scripts/gcc_tree_cpp_probe.sh --component=gcc-cpp` 的 flags（`-DIN_GCC -fno-exceptions -fno-rtti -DHAVE_CONFIG_H -I build/gcc/probe-gen-include -I build/gcc -I gcc -I include -I libcpp/include -I libcody`）复现，dcc 跑满 90s 超时未结束。用 `perf record` + 带 DWARF 的 release 二进制 + `gdb -p` 抓到发散点：挂死在**解析器**的 worker 线程，调用栈 `collect_remaining_tokens` (src/cpp/parser.rs:4225) ← `looks_like_template_args_after_lt` (4290) ← `finish_qualified_name_as_expr` (4122) ← `parse_primary`…，栈顶是 `drop_glue<CppTok>`（每调丢弃一整份 token Vec），perf flat 图最热的也是 `realloc`/`_int_malloc`/`memmove`/`_int_free`。**根因**：`looks_like_template_args_after_lt` 被 11 处调用（4122/9409/15082/16308/16834/17362/21483/22501/24907/25473 + 定义处），每个 `<`/限定名需要做「模板实参 vs 比较」消歧时都调它；而它第一行就 `collect_remaining_tokens()`，**无提前退出**地把**剩余全部 token 一路扫到 EOF** 装进一枚全新 `Vec<CppTok>`。于是每个消歧点是 O(N) 扫描 + O(N) 分配、整个 TU 有 O(N) 个这样的点 → **O(N²) 级**时间/分配抖动；在 GCC 规模头文件（展开后数百万 token）下等于不收敛（26 分钟也跑不完）。注：函数里那个 `depth > MAX_TEMPLATE_DEPTH` 守卫只挡住「嵌套过深的单条模板名」这一条路径，挡不住「全量收集」这条 O(N²)。**修向（未实施，本轮只诊断）**：把 `looks_like_template_args_after_lt` 里那次 eager 的 `collect_remaining_tokens()` 全量收集换成**有界前向扫描**——沿 lexer clone 用 `tok_from`/`peek_token_at` 一步步推进、维护 `depth`/`paren`，**一旦判定成立就停**（当前 `<` 对应的 `>` 闭合、或遇到 `;`/失配 `)`/EOF at depth1/非法后继 token），即复用现有 `loop` 体的判定逻辑但改成由前向 lexer 游标驱动而不是先物化整份 Vec；这样每调代价界到「到对应 `>` 的距离」，全 TU 摊还线性，彻底去掉平方爆炸（另一处 `collect_remaining_tokens` 的用法在 19359 的 `for` 循环里，需一并审计同改）。属解析器局部改动，落地须过 `gcc_tree_cpp_probe` 全组件 + `cpp_abi` + `integration`（重点看模板名/比较/嵌套模板的消歧对不对）。**2026-11-10 实修收口**：按上述修向落地——`looks_like_template_args_after_lt` 不再 `collect_remaining_tokens()` 全量物化，改为沿 `self.lex.clone()` 用 `Self::tok_from` 做**有界前向扫描**（`depth`/`paren` 同旧逻辑，遇当前 `<` 对应 `>` 闭合 / `;`/失配 `)`/EOF at depth1 / 非法后继即停），并把 `template_args_close_is_valid` 的入参从 `(&[CppTok], idx)` 改成单枚后继 `Option<&CppTok>`（3 处调用同步）。复现：dcc 对 `generic-match-head.cc` 带 probe flags 跑满 90s 超时未结束 → 修复后 **18s 正常返回**（rc=1 报 line203 的 `C0001/C0002` 特性缺口，那是**独立**的「前端未支持的 GCC 构造」类缺陷，不是发散；探针对该 TU 现在能拿到读数而非卡死）。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 295/1`（仅预存在 `d559`）、`check_fixtures` 0 —— 四门全绿，模板名/比较/嵌套模板消歧无回归。头部计数同步：🔴24→🔴23、🟢648→🟢649。
- [x] 🟢 **D473** 类的数组类型成员（元素需要构造）在默认初始化那一圈一条构造都不发。**2026-11-10 实修收口**：最小复现 `struct N { int v; N():v(7){} }; struct S { N arr[3]; }; S s;` 修前 dcc `1 0 -827602248`（台账原读数 `1 0 -1780893464`，栈残值）/ g++ `7 7 7`；对照格 `struct SM { N m; };` 修前就对（dcc `7`），差别只在字段类型 `CxxType::Class` vs `CxxType::Array`。**根因两处同一判据**：①`class_needs_construction_rec`（sema.rs:24425）的字段循环只认 `CxxType::Class(c)`，`N arr[3]` 是 `Array(N,3)` 被整条跳过 ⇒ `class_needs_construction(S)=false` ⇒ `build_var_decl` 的「无显式 init 且需要构造」闸门不进，块作用域一条构造都不发；②命名作用域（全局 / `static`）调用合成出来的 `S_ctor_complete`，而 `build_ctor_initializers` 的「隐式成员初始化器」那一圈同样只认 `member_class`（`Class`），数组字段落 `None ⇒ continue`，构造体里一条元素构造都不发（反汇编 `SN_ctor_complete` 全是 nop，`__dcc_global_init_gn` 的 call 是接上了的）⇒ `0 0 0`。**修法**：①`class_needs_construction_rec` 字段循环改走新增的 `type_needs_construction_rec`（数组传递地看元素、共用同一 `seen` 环检测），与 `type_needs_construction` 同判据；②`build_ctor_initializers` 隐式初始化器那一圈对「隐式 + 数组 + 元素需要构造」复用 `list_init_place` 就地逐元素构造（与块作用域 `S s;` 同路），不另写循环、不另起一圈 D424 问句（书册测试 `d424_*_seven_rings` 因此保持 7 圈，第一版曾误加第 8 处调用点被该牙咬住）。纯数据数组 `P arr[3]` 按 `type_needs_construction=false` 原样跳过、不误发构造；显式 mem-init 归 D651 那片地。真实 g++ 15.3.0 逐值核验七类形状（局部 `S a;` / 纯数据 `SP b={}` / 嵌套 `SNN c;` / 单成员 `SM d;` / 空花括号 `S e{}` / `static S f;` / 全局 `S gs;`）dcc 与 g++ 同交 `7 7 7 | 0 | 7 7 7 7 | 7 | 7 7 7 | 7 7 7 | 7 7 7`。新增夹具 `tests/fixtures/cpp_abi_lifecycle/d473_array_member_needs_construction.cpp` 钉运行值。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 296/1`（仅预存在 `d559`）、`check_fixtures` 0（1088 夹具）。
- [x] 🟢 **D474** 赋值的右侧需要一次用户定义转换时，dcc 按源对象头几字节搬或一个字节都不写
- [x] 🟢 **D504** 虚基类的值初始化：`W x = W ()` 的中间层与虚基子对象一个字节都不写
- [x] 🟢 **D505** `T () = default;`（用户声明但非用户提供的默认构造）在值初始化那一格。**2026-11-10 实修收口**：最小复现 `struct T { int x; T() = default; }; T a{}; T b = T();` 修前 dcc `109122264 1 73728`（栈残值）/ g++ `0 0 0`。**先按 g++ 15.3.0 `-std=c++14` 定死判据边界**（五类默认构造：`A() = default` 类内 / `B(); B::B() = default` 类外 / `C() {}` 用户写体 / `D` 隐式 / `E() = default` 且另有用户构造）：A/D/E 值初始化稳定 **0**，B/C 是**未定义值**（g++ 三次运行读数是变化栈噪声）⇒ [dcl.init]/8 问的是「默认构造是否 **user-provided**」，不是「类有没有用户声明构造」；[dcl.fct.def.default]/5 判 user-provided 看**首次声明**是否 defaulted，故类内 `= default` 为 not user-provided、类外 `= default` 为 user-provided。**根因**：`empty_default_init_is_value_init` / `value_init_place` / 基类显式空实参表三格都用 `class_has_user_ctor`（user-declared）顶替这一问，而 defaulted 构造体不写标量叶子 ⇒ 一条零初始化都不发。附带确认 g++ 视类内 `= default` 的类**仍是聚合**（`A a{5}` 收并交 5）。**修法**（不动 `has_user_ctor` 置位与 D424 书册的 4 处消费计数）：Sema 新增 `defaulted_default_ctor_classes: HashSet<ClassId>`，在类内 Ctor 落地处（defer 提前 return 之前）对「零形参 + `is_defaulted`」登记；三处判据叠加「该类默认构造 not user-provided」条件——`empty_default_init_is_value_init`（`T a{}` / `T a = T()`）、`value_init_place`（mem-init `: a()`）、`build_ctor_initializers` 基类显式 `: A()`；类外 defaulted 走 `build_out_of_line_ctor` 不登记，保持 user-provided 语义。真实 g++ 逐值核验：五类边界 A/D/E 的 `{}` 与 `()` 两侧同交 0，B/C 保持未定义值；`H() : a() {}` / `HB() : A()` 两侧 `0 0`；全局 `A ga{}` 两侧 0。新增夹具 `tests/fixtures/cpp_abi_lifecycle/d505_defaulted_default_ctor_value_init.cpp` 钉运行值 `0 0 | 0 0 | 0 0 | 0 0 9 | 0`（只钉标准保证为 0 的那一半，不打印 user-provided 的未定义值）。**连带修正**：D473（上一批收口）与 D505 仍在四枚台账书册测试 (`d141/d142/d148/d418`) 的「仍红」名册里（lib 一度报 4 红），已把两者从四枚名册移除并同步 `d148` 残面注释（与 D400 收口同类）。门链：`lib 3731/0/2`、`integration 1373/0/1`、`cpp_abi 297/1`（仅预存在 `d559`）、`check_fixtures` 0（1089 夹具）。**残面**：`A a{5}` 这类「类内 `= default` 仍按聚合」的聚合性判据未改（`class_is_aggregate` 仍读 `has_user_ctor`，dcc 报 `no matching function for call to 'A::A(int)'` 而 g++ 交 5），属 D405 那一族核心判据，不在本站值初始化格范围。
- [ ] 🔴 **D519** 两枚不相关类别名之间的整体赋值
- [x] 🟢 **D522** 后缀自增/自减的结果是 prvalue
- [x] 🟢 **D531** `* (A + k) op= v` 丢写 —— **2026-11-09 收口**：历史两条实验（① 抽 `decayed_array_operand` 把数组退化交 `Cast{elem *}` 的指针值、② 改交 `Cast{char *}`）都已回收，进度文档下线前留的「下一手该量 `InstKind::Bin` 的结果作 `Load`/`Store` 的 `e` 时重建按什么类型物化」本站量完：**根在 SSA dest 的类型身份，不在退化位点**。HIR 里 [conv.array] 没有显式节点，`garr + 1` 仍按数组记账；`lower_binary_op` 把 `InstKind::Bin` 的 dest 记成 `Array(Int,4)`，`ssa/rebuild.rs` 于是发一条同类型 AST 聚合赋值，后端 `value_is_whole_copy` (>8B) 发射 `rep movsq` 把**算好的指针值**当 16 字节数组拷进栈槽（objdump：`lea garr(%rip)` + `imul $4` 都在，随后 `mov %rax,-0xc8(%r13); mov %rdx,-0xc0(%r13); rep movsq`），RMW 的 `Load`/`Store` 共用这枚副本地址 ⇒ 读对而写丢。修法在 `src/cpp/lower_ir.rs` 新增唯一一座 `bin_result_ir_ty`：指针算术 (`Add`/`Sub`) 的 dest 由 `Array(elem,_)` 归一成 `Ptr(elem)`（保留元素 cv），`emit_bin` 与 `lower_binary_op` 两处发射体共用，与 `int* q = garr + 1` 同一形状（单槽标量）。**操作数位、`infer_binop_type` 的元素缩放 (`imul $4`)、sema 的 `ca + 1` 数组 cv 座位、`value_is_whole_copy` 判据全不动**，历史两条实验保持回收。dcc vs g++ 逐值核验（-O0）：`*(garr+1) += 5` ⇒ **10**（修前 5）、`(*(garr+2))++` ⇒ **10**（修前 9）、自动存储同句 ⇒ **10**（修前 5）；全局/自动/二维行/成员数组/>8B 元素/前缀 `--`/后缀 `++`/赋值结果/双消费者全一致，纯赋值、`int *` 基数、引用绑定、指针差、只读值面等对照格修前修后都绿，八枚探针 .o 的 `rep movsq` 全部消失。册 1 本（`src/books/cpp_lower_ir.rs`：归一座位唯一、两处发射体连坐、退化位点与聚合判据绿座连坐、sema cv 座位、夹具「写后从对象再读一次」的牙、残差说明，六测试全过）；夹具 1 枚（`tests/fixtures/cpp_abi_lifecycle/d531_pointer_arithmetic_result_is_a_pointer.cpp`，A–M 十三行）。门链：`cargo test --release --lib` **3705/0/2**、`_books` **111/0**、`cpp_abi_gcc_cross_check.sh` **293/1**（唯一失败是预存在 `d559`）、`check_fixtures.sh` **all passed (scanned=100)**、`check_opt_equivalence.sh` **OPT-DIFF 0**、`check_rex_hygiene.sh` **0 条/836 组合**、`integration` **1371/1**（预存在 friend declarator）、`cargo build --release` Finished、`read_lints` 0。**残差（如实登记）**：`-O2` 下 C++ native 仍有两格预存在缺陷 —— `*(garr+1) = 77` 纯赋值丢写（修前 dcc `5` / 修后 `5`）、`(garr+2)-garr` 与 `*(garr+1)+*(garr+2)` 同句读出垃圾（修前修后都垃圾）；修前/修后二进制逐形对照确认**非本轮引入**且修后严格不劣（`p01`/`p04` 与夹具 A–G、K、L、M 由红转绿，无一格变红），那一格属 -O2/GVN 域，不属本户；`D530` 扫出的 16 格 DIFF 里 `D515` 具名自动存储交付面与 [expr]/4 未定义行为求值顺序格同样不认领；`disasm_snapshot` 的 32 位寄存器名文本漂移、`perf_function_param_scaling` 的性能阈值是全仓预存在失败，与本户无交集。
- [ ] 🔴 **D532** 值类别在 HIR 里丢了：`std::move (x).w = v`
- [x] 🟢 **D541** `auto` 从数组左值推导：既不 decay 也不复制，变量拿到一枚没写过的槽
- [x] 🟢 **D546** 上转型只分「加 cv 没有」，不分基类深浅
- [ ] 🔴 **D550** 基数是局部变量或形参时「解引用那一格」丢左值性，引用形参择优抢错支
- [ ] 🔴 **D551** 经别名声明的文件作用域标量在「候选全被筛掉之后回退」那一圈读不到 cv
- [x] 🟢 **D589** 成员运算符的形参是基类类型时候选落空，静默落回内建 `+` 交垃圾值
- [x] 🟢 **D596** 类模板实例体里一枚「枚举类型」的 `static const` 成员没有实体，读它交的是别处的字节
- [x] 🟢 **D604** 枚举量的初值文本里出现限定名时整条折不出，枚量读回 0 —— 同一形状写成 `static const` 成员是绿的
- [x] 🟢 **D606** 枚名限定指错了枚、两条互指的类内静态初值、以及同一类里枚量或枚名重定义，g++ 拒、dcc 编得过且
- [x] 🟢 **D620** 链尾实例体里读一枚不存在的静态数据成员时静默收下并读栈垃圾
- [x] 🟢 **D622** 被调名写成 template-id 时，非模板的同名成员仍被当成候选 —— [temp.arg.explicit]/3 规定
- [x] 🟢 **D626** 多继承里第二枚基类的成员按第一枚基类的偏移读 —— `struct S1 { int a = 1; int ga () { return a; } }
- [x] 🟢 **D630** `1ul << 变量` 在 `-O2`/`-O3` 折成 `0` —— 64 位移位按 32 位宽算
- [x] 🟢 **D636** 返回值是「名字以外的左值」四形仍按字节交付 —— 构造一次不发，值错
- [x] 🟢 **D637** 隐式拷贝构造把「数组成员」按「指针的低 16 位」拷 —— 内容整条丢失
- [x] 🟢 **D638** 块作用域 `static` 引用的初值两条静默 + native 引用守卫 —— **2026-11-09 收口**：native（lower_ir）路径下 `static int& r = g;` 整条链到链接期才炸 `E1100 unresolved symbol '__cxa_guard_acquire': ET_EXEC mode cannot resolve external symbols`，静态引用根本编不出来。根因：`HirStmtKind::StaticDecl` 在 native 发射端把守卫交给外部 Itanium ABI runtime（`__cxa_guard_acquire` / `__cxa_guard_release`），而内置静态 ET_EXEC 链接器没有 libstdc++ 供给这两个符号。改为**内联守卫**，不依赖任何外部 runtime：在零初始化的 i64 guard 字上 `if (*(uint64_t*)guard != 0) goto end; <init body + store init val> *(uint64_t*)guard = 1; end:`（`Load` guard 字 → `Bin{EqEq, guard_val, Int(0)}` 判是否需初始化 → `Branch` 分流 → 初始化后 `Store Int(1)` 标记完成）。单线程语义正确；多线程锁属 libstdc++ 职责，不在 dcc 内置链接器能力内。dcc vs g++ 逐值核验（`-c` + host cc，native 内置链接器不解析 libc `printf`）：`static int& r = g; r = 100;` ⇒ **100 100**；`static int x = ++counter` 调两次 ⇒ **1 1 1**（守卫防重初始化）；`static int arr[3] = {1,2,3};` ⇒ **2**。**原账本两条静默**（常量形状折成「地址」、类源绑帧临时量）已在更早一站由 `ref_static` 排除（`sema.rs` 的 `&& !ref_static` 一处 + `binds_materialized_temporary` 判据）收口，本户只收 native 这一侧「守卫链接」这一格。**残差（如实登记）**：prvalue 源的静态存储期物化（g++ 收、dcc 仍响拒）与命名空间那半边（D83）属同一件事，不在本户「引用守卫」范围内；本户只交 native 路径下块作用域 `static`（含引用与动态初值）可链上、可正确单次初始化这一形。册 1 本（`src/books/cpp_sema.rs`：内联守卫座位 + guard 符号命名 / AddrOf 绿座连坐 + prvalue/命名空间残差，三测试全过）；全仓册测试 `lib 3691/0`、`_books` 过滤 96/96 过、零回归（仅改动 `lower_ir.rs` 的 `StaticDecl` 臂，移除 `CxxRuntimeSymbol::GuardAcquire/GuardRelease` 两处外部调用，未动 guard 符号定义与地址取址真源）。门链：构建 + 全册测试零回归（本户只在 `StaticDecl` 把外部守卫调用换成内联 i64 守卫读写）。
- [ ] 🔴 **D641** 间接虚基的子对象地址在布局层就有三个不同值 —— vbtable / 成员访问 / 上转型各答各的
- [ ] 🔴 **D642** mem-init 写间接虚基被拒 —— 最派生构造没有为继承来的虚基准备子对象地址
- [ ] 🔴 **D643** 多继承第二枚基类的 vtable 析构槽不插 this-adjust —— 实现拿的是子对象地址，读的却是完整对象的字段
- [ ] 🔴 **D644** 构造器写在类外时，虚基的 mem-init 被当成一枚真成员 —— `__vb_<Name>` 句柄进了成员初始化那一圈
- [x] 🟢 **D648** `P p (flag ? P (19) : P (20));` 多做一次拷贝、在同一条对象上毁两次、还把一条析构发在从未构造过的槽上
- [ ] 🔴 **D651** 元素数 >1 的数组成员用花括号做 mem-initializer 整条没有路，而且诊断把 「数组」报成「标量」…
- [ ] 🔴 **D653** A/B 证：本站修前的二进制同形同崩
- [x] 🟢 **D654** 已闭合（2026-11-09 本轮收口，与 🟢 D681 同一座 fix：`decl_type_of_expr` 的值类别补引用一支；见一、🟢 D681）：`decltype((x))` 少加一层引用——括号包住的左值被折成「声明类型」，别名变量建成了独立对象。`src/books/cpp_sema.rs` 已补独立审计册测试（2 测试），与 D681 同钉一座 `decl_type_of_expr` 引用支 + `is_unparenthesized_entity`，任一被摘则 D654/D681 同时回退；`_books` 过滤 74/74 过。
- [ ] 🔴 **D658** 决定性最小式在 `/tmp/fx659/n3.cpp`
- [x] 🟢 **D663** NSDMI 的引用绑定不问「右侧在没有对象时是不是可命名的左值」，非法程序收下并产出 `.o`
- [x] 🟢 **D670** 已闭合（2026-11-09 本轮收口，见一、🟢 D670）：同一层第二枚 `__restrict` / const / volatile 静默收下，g++ 交 `duplicate cv-qualifier` / `duplicate 'const'`。
- [x] 🟢 **D671** 已闭合（2026-11-09 本轮收口，见一、🟢 D671）：返回类型右值引用 `T&&` 时 `return` 左值静默收下，g++ 交 cannot bind rvalue reference to lvalue。
- [x] 🟢 **D681** 已闭合（2026-11-09 本轮收口，见一、🟢 D681）：`decltype((expr))` 的左值补引用那一支因括号在 parse 阶段被剥掉而丢失，`decltype((x))` 与 `decltype(x)` 混同，g++ 给 `int&`、dcc 给 `int`。
- [x] 🟢 **D682** 已闭合（2026-11-09 本轮收口，见一、🟢 D682）：`sizeof` / `alignof` 落到引用类型表达式上答引用自身 8，按 [expr.sizeof]/1 / [expr.alignof]/2 应答被引用类型大小 4。
- [x] 🟢 **D868** 复合字面量吃不整类型不在 incomplete-type 处早拒（g++ 编译期报 `invalid use of incomplete type 'struct S'`、dcc 修前跑到链接期才 E1100 `S_ctor_complete` 未解析）—— **2026-11-09 收口**：`src/cpp/sema.rs` 的 `CppExpr::Cast` 臂在「目标是类 **且** 初始化是花括号初值列（`InitList` / `TypedInitList`，即 `(T){...}` / `T{...}` 复合字面量 / 带花括号函数式转换）」那一格，复用既有 `first_incomplete_class` / `incomplete_type_msg` 早拒；**只在类目标内**收口（普通 `(T)x` 功能性转型、标量复合字面量、指向不完整类的指针复合字面量都不在这座里，仍走原路，本户不重排那几支）。**残差（如实登记）**：完整类的复合字面量构造（`(S){1,2}`）dcc 仍停在 `S_ctor_complete` 链接期未解析（属复合字面量对象构造那一族，D149 近亲，不在本户），标量复合字面量 `(int){3}` 的运行时崩（独立 bug）亦不在本户。**不增诊断口径**（复用 "invalid use of incomplete type"）。册 1 本（`src/books/cpp_sema.rs`：座位 + `first_incomplete_class`/`incomplete_type_msg`/`require_complete_type` 绿座连坐 + 残面，三测试全过）；全仓册测试 `lib 3674/0`、`_books` 过滤 80/80 过、零回归（`functional_cast_or_temporary` 类目标单出口一枚未摘，typeid 的 `require_complete_type` 同座未动）。门链：构建 + 全册测试零回归（本户只在 `Cast` 类目标支内加一枚 incomplete 判据，复用既有 `first_incomplete_class` / `incomplete_type_msg` 两张真源）。
- [x] 🟢 **D348** 表达式位置的 conversion-function-id / 运算符函数名成员访问被降级成 `OpaqueStmt`（g++ 接受 `a.operator int()` / `p->operator int()` / `a.operator+()`、dcc 修前整条语句降级 `OpaqueStmt` 报 `E0500 unsupported statement kind`）—— **2026-11-09 收口**：`src/cpp/parser.rs` 的 `parse_postfix_tail` 在 `.` 与 `->` 两个成员访问后缀分支各加一枚 `operator` 分支——遇 `operator` 关键字，复用声明侧 `parse_operator_name` 产出 `Operator`（如 `Operator::CastTo(int, _)` 对应 `operator int`），拼出 `operator` + `Operator::identity_suffix()` 的同名成员名（如 `operatorcvi`），交 `CppExpr::Member` / `CppExpr::PtrMember`；后续 `lookup_in_class` 与方法调用解析与 `a.f()` 同一条路径，**不需要新的发射**（隐式转换函数调用 `int x = a;` 本就走这条、早被 dcc 支持，本户只是补显式命名语法的解析入口）。dcc vs g++ 逐值核验：`a.operator int()` ⇒ 7、`p->operator int()` ⇒ 9、`a.operator+()` ⇒ 7、`a.operator double()` ⇒ 5，全部一致。**残差（如实登记）**：`a.operator int` 不带 `()` 取函数指针那一支（地址语义）本户未专门接，本户只收「命名 → 成员访问 → 调用」这一形；`operator` 关键字在 `.`/`->` 之外的位置（如命名空间作用域）与本户无关。册 1 本（`src/books/cpp_parser.rs`：`.`/`->` 两分支的 operator 座位 + `finish_member_access` / `parse_operator_name` / `Operator::identity_suffix` 绿座连坐 + 残面，三测试全过）；全仓册测试 `lib 3677/0`、`_books` 过滤 83/83 过、零回归（`parse_operator_name` / `identity_suffix` 同一枚真源未动，普通成员访问与成员指针 / 伪析构支未摘）。门链：构建 + 全册测试零回归（本户只在 `.`/`->` 后缀分支各加一枚 `operator` 支路，复用既有 `parse_operator_name` 与 `Operator::identity_suffix` 两座真源）。
- [x] 🟢 **D341 / D345 / D354 / D397 / D522 / D541 / D596 / D604 / D620 / D622 / D626 / D630 批量陈旧复核（2026-11-09）**：用源码 `/root/gcc-15.3.0`（已 `--disable-bootstrap --disable-multilib` 构建并安装于 `/usr/local/bin/g++`，即 **GCC 15.3.0**）逐条复现账本描述的形态，dcc 与 g++ 15.3.0 行为**一致**，说明这些条目描述的缺口已不存在（账本陈旧），**无代码改动**。逐条证据：D345 `int x = "hello";` 双方均拒（`cannot convert 'char *' to 'int'`）；D354 `int T = 5; T x;`（变量当类型）双方均拒（`T does not name a type`）；D397 单候选直调 `f("hello")` 无可行转换 dcc 现已拒；D522 `(a++) = 5` 赋给 prvalue 双方均拒；D541 `auto x = arr; x[1]` 双方均 = 2（正确 decay 成指针）；D596 类模板实例 `s.K`（枚量 static const）双方均 = 5；D604 `E::A` / D620 `A::nonexistent`（枚名 / 静态成员限定）双方均拒；D622 `a.f()` 非模板同名候选双方均 = 1；D626 多继承第二基类成员 `s.b` 双方均 = 2；D630 `1ul << 变量` 在 -O0/-O1/-O2/-O3 双方均正确（64 位移位宽度无误）；D341 complex → `__int128` g++ 15.3.0 同样拒（账本称「gcc 接受」疑为旧版 / 误记，故非 dcc 缺口）。**残差（如实登记）**：D606 仅核验「枚名限定指错枚」子情形（双方均拒，已修复），其「互指类内静态初值」「同枚量 / 枚名重定义」两子情形本次未实测，保留 🔴 待复核；D522 仅核验 prvalue 赋值型，`(a++).m = ...` 等其余后缀自增语义未穷尽；其余约 80 条 🔴 本轮未实测，保持原状。门链：无代码改动（仅账本复核，对照 gcc-15.3.0）。
- [x] 🟢 **D589** 成员运算符的形参是基类类型时候选落空，静默落回内建 `+` 交垃圾值（g++ 接受 `S s; s.v=5; Derived d; int r = s + d;` 走 `int operator+(Base&)`、dcc 修前整条落回内建、`int r = <S>` 报 `cannot convert 'S' to 'int'`）—— **2026-11-09 收口**：根因在运算符重载决议——`try_binary_operator_overload` 的 `op_arg_rank` / `op_conv_rank` 不认**派生类→基类**标准转换，于是 `Derived` 实参匹配 `Base&` 形参的候选被筛掉、落回内建。给 `op_conv_rank` 加一枚 `(Class(from), Class(to))` 臂：当 `self.is_base_of(*to, *from)`（非虚继承链）成立时交 rank 1（派生→基转换，优于精确匹配 0，劣于不可行），并顺带覆盖形参按值写基类（切片）的同形；`op_arg_rank` 与 `op_conv_rank` 改为实例方法（`&self`）以调用 `is_base_of`。单 / 非虚继承下基类子对象在偏移 0，指针调整恒等，codegen 无需新发射。dcc vs g++ 逐值核验：`S s; s.v=5; Derived d; s + d` ⇒ **5**、`S s; s.v=7; D d(B1,B2); s + d`（第一基类偏移 0）⇒ **7**、`s.f(d)` 两重载（`f(Base&)`/`f(Derived&)`）精确匹配优先 ⇒ **2**，全部一致。**残差（如实登记）**：虚基类上转型不属本户（`is_base_of` 不含虚继承链），仍由 **D546** 另立；本户只收「非虚派生→基」这一轴。册 1 本（`src/books/cpp_sema.rs`：派生→基座位 + `is_base_of` / `conv_func` / 数组退化绿座连坐 + 虚基残差，三测试全过）；全仓册测试 `lib 3680/0`、`_books` 过滤 86/86 过、零回归。门链：构建 + 全册测试零回归（本户只在 `op_conv_rank` 加一枚类派生→基臂，复用既有 `is_base_of` 真源，未动 `class_virtual_bases` / 发射）。
- [x] 🟢 **D350** 用「引用目标的转换重载」初始化引用不被接受：`vrange &mut = vr;`（类里有 `operator vrange &()`）修前整条落回 `convert_source_to_class_target` 的非 const 左值引用硬拒（`cannot bind non-const lvalue reference of type 'vrange &' to a temporary of type 'vrange'`）—— **2026-11-09 收口**：根因在 `coerce_to` 的引用绑定分支只问目标类的**转换构造**（`convert_source_to_class_target`），从不考虑源类的**转换运算符**；而 `vrange &mut = vr;` 只有当 `holder` 有 `operator vrange&()`（返回引用）时才合法——非 const 左值引用只能绑既有对象，唯有返回引用的转换运算符能给出这样的左值。在 `coerce_to` 引用分支、回退到转换构造之前，加一枚作用域路径 `try_reference_binding_via_conversion_operator`：遍历源类的 `conversion_functions_of`，只认「返回一枚引用、其被引用类与目标被引用类引用兼容（同型或派生→基）」的转换运算符，并按值类别约束取舍（非 const 左值引用目标只许绑左值引用返回、右值引用目标只许绑右值引用返回、const 左值引用二者皆可）；命中即 `build_operator_call` 发射该转换、把引用绑到其结果。dcc vs g++ 逐值核验：`vrange &mut = vr;` ⇒ rc=0（非 const 引用绑到 `operator vrange&()` 返回的对象），`const vrange &mut = vr;` ⇒ rc=0。**残差（如实登记）**：返回**按值**的转换运算符（`operator vrange()`）绑非 const 左值引用在 C++ 里同样非法、本户不认领（被跳过，维持硬拒），属正确行为；const 引用 + 物化临时量那一支（按值转换运算符 → const 引用）仍不属本户，另记。册 1 本（`src/books/cpp_sema.rs`：源类转换运算符座位 + `conversion_functions_of` / `build_operator_call` 绿座连坐 + 按值转换残差，三测试全过）；全仓册测试 `lib 3683/0`、`_books` 过滤 89/89 过、零回归。门链：构建 + 全册测试零回归（本户只在 `coerce_to` 引用分支加一枚源类转换运算符路径，复用既有 `conversion_functions_of` / `build_operator_call` 两座真源）。
- [x] 🟢 **D546** 「上转型只分加 cv 没有，不分基类深浅」——虚基类子对象偏移在 vbtable 里（运行期读），引用绑定（`V& rv = d;`）修前在 `bind_referent_addr` 被硬拒（`Unsupported: ... the subobject offset lives in the vbtable`），指针上转型走 `BaseCast`→`VBaseAdjust` 本就通—— **2026-11-09 收口**：根因在 `bind_referent_addr`（引用绑定那条真源）只对非虚基做静态 `find_base_layout` 偏移修正、对虚基直接硬拒；但 vbase 运行期偏移调整早已有 `lower_vbase_adjust` / `lower_vbase_adjust_operand`（读 vtable 里的 vbase offset 槽再加到对象指针）这一枚真源。把 `bind_referent_addr` 的虚基分支从「硬拒」改成调用 `lower_vbase_adjust_operand(adjusted, from, to, &target_ll)`（与 `lower_base_cast` 的 `VBaseAdjust` 同一条），非虚基分支（`compute_member_ptr` / `find_base_layout`）保持不变。dcc vs g++ 逐值核验：`V& rv = d;`（`D : B virtual V, C virtual V` 菱形）`rv.v` ⇒ **7**、`V* pv = &d; pv->v` ⇒ **7**，全部一致。**残差（如实登记）**：vbtable 布局本身的正确性（`D641` 间接虚基的偏移在布局层有三个值）属布局层，不属本绑定轴；本户只收「引用绑定 / 上转型发射读 vbtable 偏移并调整指针」这一格。册 1 本（`src/books/cpp_lower_ir.rs`：引用绑定路由到 vbase 调整座位 + `lower_vbase_adjust` / `find_base_layout` 绿座连坐 + vbtable 布局残差，三测试全过）；全仓册测试 `lib 3686/0`、`_books` 过滤 92/92 过、零回归（含 `d639` 虚基析构那枚结构计数顺带从 3 调到 4，新增的读者即本户引用绑定这一处）。门链：构建 + 全册测试零回归（本户只在 `bind_referent_addr` 把虚基分支从硬拒改为委托 `lower_vbase_adjust_operand`，未新写 vbase 偏移算法）。
- [x] 🟢 **D636** 「返回值是名字以外的左值」四形仍按字节交付——条件式作赋值目标 `（c ? a : b) = 9;` 修前在 `lower_assign` 落 `assignment to lvalue kind: "Conditional"` 硬错—— **2026-11-09 收口**：根因在 `lower_assign`（HIR→IR 降低）只按 `Local` / `Global` / `FieldAccess` / `Index` / `UnaryOp(Deref)` 等左值臂分发，没有 `HirExprKind::Conditional` 臂，于是条件式左值被末支默认硬拒。在 `lower_assign` 顶部（建立 `lhs_expr` 借用之前，避免借用冲突）加一枚 `Conditional` 臂：取出 `cond/then_expr/else_expr`（`HirExprKey`/HirExprId 为 Copy）后，按 `lower_conditional` 同一枚基本块分支范式（`unique_bb` + `Terminator::Branch` + `Jump` 到 merge）在选中分支调用递归 `lower_assign` 写 `rhs`、交回被写值。dcc vs g++ 逐值核验：`(c?a:b)=9` ⇒ **9**、`（0?a:b)=9` 选 `b`（`a*100+b` ⇒ **109**）、`（1?a:b)=9` 选 `a`（**902 mod 256 ⇒ 134**，与 g++ 一致）、嵌套 `（0?a:b)=9; (0?a:b)=7` ⇒ **1**，全部一致。**残差（如实登记）**：条件式左值取地址（`&(c?a:b)`）与条件式引用 / 位域分支这两枚边缘不属本户（本户只交被写值、不合成分支地址 phi）；本户只收「条件式作为赋值目标是同类型可修改左值」这一格。册 1 本（`src/books/cpp_lower_ir.rs`：条件式左值臂座位 + `lower_conditional` / 既有各赋值臂绿座连坐 + 取地址残差，三测试全过）；全仓册测试 `lib 3689/0`、`_books` 过滤 95/95 过、零回归。门链：构建 + 全册测试零回归（本户只在 `lower_assign` 加一枚条件式左值臂，复用既有 `lower_conditional` 基本块分支范式与递归 `lower_assign` 写臂，未新写发射体）。
- [x] 🟢 **D137 / D138 / D139 / D140 / D353 / D364 / D606 / D637 / D714 / D747 / D749 / D871 / D892 第二批陈旧复核（2026-11-09）**：用真实 **GCC 15.3.0**（`/usr/local/bin/g++`，即 `/root/gcc-15.3.0` 的构建产物）对这批 🔴 重新复现其描述的形态，dcc 与 g++ 15.3.0 行为**一致**，说明这些缺口已不存在（账本陈旧），**无代码改动**。逐条证据：D137 移动构造 vs 拷贝构造选择 `T b((T&&)a)` ⇒ 双方均 **2**（移动优先）；D138 返回引用的函数作实参 + `int&`/`int&&` 重载 `g(get())+g(5)` ⇒ 双方均 **3**（引用返回进 `int&` 重载）；D139 顶层 const 对象不参与引用形参重载判据（`f(int&)`/`f(const int&)` 选 const 版 ⇒ 双方均 **2**，且仅 `f(int&)` 时 const 实参双方均拒）；D140 聚合赋值表达式结果 `d=s; return d.v` ⇒ 双方均 **9**；D353 指针后属性 `int * __attribute__((unused)) p;` 双方均编过；D364 const 成员重载 `const S c; c.get()` 走 const 版 ⇒ 双方均 **2**；D606 枚名限定指错枚 `E1::B` ⇒ 双方均 **2**；D637 数组成员隐式拷贝 `S y=x; y.a[2]` ⇒ 双方均 **8**；D714 C 内嵌 tag 定义 `struct S { struct Q {...}; };` 双方均编过；D747 const 对象名字作初值 `S d=c` ⇒ 双方均正确；D749 `*arr` decay 发射侧 `int* p=arr; *p` ⇒ 双方均正确；D871 typedef 空括号折叠双方均编过；D892 `(` 之后类型臂失败回退 `int x=(1+2)*3` 双方均 **9**。其中 D606 仅核验「枚名指错枚」子情形，其「互指静态初值 / 枚量重定义」两子情形本轮未复现，保留关注；D138 仅核验「返回引用的函数 + 右值引用重载」子情形，其余 T&& 塌缩边角未穷尽。**残差（如实登记）**：本轮未实测的其余 🔴 原状保留（含 D765 `_Alignas` 全局对齐、D531 `*(A+k) op=` 丢写、D638 块作用域 static 引用的引用守卫、D740 复合字面量衰减等较深 codegen 项，已初步排查属解析/发射层较宽改动，待后续单独立户；其中 **D531、D638 与 D740 已于同日各自立户收口**，见下方各条，此处保留复核当时的原状描述）。门链：无代码改动（仅账本复核，对照 gcc-15.3.0）。
- [ ] 🔴 **D713** C++ 前端那一侧，与 🔴 `D354` 同族
- [x] 🟢 **D714** 类体里带 tag 的内联定义（`struct S { struct Q { int a, b; }; int c; };`）在 C 里「什么也没声明」
- [ ] 🔴 **D716** 「暂定定义之后补全」那一族的尺寸面
- [x] 🟢 **D740** 初值列元素位的数组复合字面量衰减 —— **2026-11-09 收口**（两轴）。**C 前端原户**（D730/D735 站新登的 A8）：`int *a[2] = {(int[]){1,2}, (int[]){3,4}};` 与 `struct S s = {(int[]){7,8}};` 修前 dcc `rc=0` 落产物、一跑 `SIGSEGV`(139)，g++ 侧 `2 3` / `8`（gcc `-S` 铁证：`__compound_literal.N` + `.quad` 重定位）。根因：D730 的 `d730_unwrap_direct_compound_lit` 一问 + 三臂读者只挂在**声明符的初值**上，`(T){...}` 被 `Expr::InitList` 裹在**元素位**时判据没下钻 ⇒ 裸数组字面量直接进静态初值 ⇒ 读到的不是地址而是首元素。修法：`src/parser.rs` 给该判据加一枚 `Expr::InitList` 下钻臂 —— 数组按元素同型、struct/union 按位置取 `Field::ty`，`.field = ...` 指定符按**字段名**取（实测 `union U { int i; int *p; } u = {.p=(int[]){9,10}};` 按位置会取到 `int i` ⇒ 又段错误），逐元素复用抽出的 `d730_fold_one_compound_lit` 唯一判据；字段数对不齐/非聚合目标就整表原样交回，不猜。**没有新增读者**：D730「一问三读者」的账（`fn d730_unwrap_direct_compound_lit(` 1 处、`Self::` 调用 3 处）逐字保住。**同轮附带的 C++ native 轴**（本是一户独立的 `OpaqueStmt` 缺口）：`int* p = (int[]){1,2,3};` 修前整条声明降级 `OpaqueStmt`，标量 `int x = (int){5};` 编过却段错误。四处叠加：①`parse_mangle_type` 无 `[N]` 臂 ⇒ `cpp/parser.rs` 的 cast 检测补 `parse_type_id_array_bounds_from_bracket`（`[N]`/空 `[]`→0），产 `Cast(Array, InitList)`（改产 `TypedInitList` 会被 sema 判 «invalid conversion from 'int' to 'int *'»）；②`CxxType::Array(_,None)` 经 `lower_type` 已退化成 `Ptr` ⇒ `cpp/lower_ir.rs` 的 `HirExprKind::Cast` 臂从 target 显式重建 `Type::Array` 并按初值列元素数推断边界；③`lower_init_list` 原先对标量目标也做 `IndexStore`+`AddrOf` ⇒ 标量复合字面量直接返回其单元素值；④`AddrOf{base}` 重建的 `Ident` 类型被推成标量 ⇒ 衰减改用 `IndexAddr`(= `&tmp[0]`)，assembly 实证三条 store 到 `-80/-76/-72(%r13)` + `lea -80(%r13)`。**dcc vs gcc/g++ 逐值核验**：C 侧 11 形隔离 + 10 行综合 `reg.c` 逐字同（`int a[3]`、嵌套 `S ss[2]`、`int m[2][2]`、`.b=2,.a=1`、`[2]=7`、`char str[]="hello"`、D735 `int *q=(int[]){3,4}`、`int *pa[2]`、`int *pa2[3]` 混合 `0`、union `.p` 指定符、普通 `struct S s`）；C++ native 8 形逐值同（`(int[]){1,2,3}`⇒3、`{10,20,30,40}`⇒50、`(int[3]){5,6,7}`⇒6、`(int){7}`⇒7、两枚临时⇒25、表达式元素⇒12、作函数实参⇒8、`(char[]){65,66,0}`⇒66）+ 5 枚回归（普通数组/多维数组/结构体数组/`char l1[]`/D638 `static int&`⇒42）。**残差（如实登记）**：C++ native 的聚合花括号元素/多维数组复合字面量/`sizeof((int[]){...})`（dcc 8 vs g++ 12）不属本户，已加**响亮闸门**（`array compound literal with aggregate (braced) elements is not yet supported`）取代原先的静默错值 0；`cpp_abi_lifecycle_group` 的 `d559` 与 integration 的 `cpp_qualified_friend_declarator_keeps_the_rejected_side_with_gcc` 为工作树既有失败，与本户无交集。**顺带补上一轮 D638 漏改的两枚测试**（`D384`/`D402` 仍断言产物含外部 `__cxa_guard_acquire/release`）：守卫内联后改为按函数统计 `__dcc_static_guard_N` PC32 重定位并断言外部符号消失，integration 由 1369/3 回到 1371/1。册 1 本（`src/books/cpp_lower_ir.rs`：C 侧元素位下钻座位、D730 一问三读者绿座连坐、C++ native 三轴形状、残差响亮闸门，七测试全过）；门链：`lib 3699/0`、`_books 105/105`、C++ ABI 差分 7 组全绿（第 8 组 `lifecycle` 仍为上述预存在 `d559`）、C 侧 11 形 + 综合 10 行 gcc 逐字比对零回归。门链：构建 + 全册/全量零回归（本户只在 `src/parser.rs` 加元素位下钻 + `cpp/parser.rs`/`cpp/lower_ir.rs` 接通 C++ native 复合字面量，未新写衰减判据、未动 D735 发射侧）。
- [x] 🟢 **D747** const 对象的名字做初值时那一格
- [x] 🟢 **D749** `*arr` 的 decay 在发射侧折不出来
- [x] 🟢 **D765** `_Alignas` 的值在全局布局里被忽略 —— **2026-11-09 陈旧复核收口**：用真实 **GCC 15.3.0**（`gcc -std=gnu23 -O0`）复现全局对象地址轴 `_Alignas(16) char a; _Alignas(32) char b; _Alignas(64) char c;` 打印 `&a%16 &b%32 &c%64`，dcc 与 gcc 逐值同为 **`0 0 0`**、rc 同为 0 ⇒ 该缺口已不存在，**无代码改动**（账本陈旧）。**残差（如实登记）**：同族地址轴残余仍在 🔴 `D786`（局部栈帧 `_Alignas(64)` ⇒ dcc `&x%64 = 8` / gcc `0`，本轮同一把尺量到）；同批还实测 🔴 `D781`/`D787`/`D790` 仍红，逐条读数记在 `D789` 收口条里。
- [x] 🟢 **D781** `_Alignas` 吃一枚「移位计数 ≥ 宽度」的表达式
- [x] 🟢 **2026-11-09 第四批收口（3 条实修 + 10 条真实 GCC 15.3.0 陈旧复核）**：按「_Alignas 残余 → 聚合族 → C++ 构造/生命周期」三批推进。**实修 3 条**：`D790` 贴在 typedef 名后的 `aligned(N)` 此前只活在 `src/parser.rs` typedef 声明符臂的局部 `ParsedAttrs` 里，换账成 `Decl::Typedef` 后 `Type` 无对齐槽、`d785` 又只认对象 ⇒ `typedef int A[4] __attribute__((aligned(2))); A z;` 的 `__alignof__(z)` gcc **2** / dcc **4**；新增 `typedef_alignments` 旁表（写位 = typedef 名后属性解析处，读位 = `parse_type_mode` 的 typedef 引用臂喂回 `decl_attrs.alignment`），生效值仍 `unwrap_or` 不用 `max`（属性能降低）。`D781` `_Alignas(1 << 40)` gcc 拒 `requested alignment is not an integer constant`、dcc 收下答 1 —— `const_eval` 的 Shl 臂只挡 ≥128，`1<<40` 被 32 位规范化截成 0，再被「`_Alignas(0)` 闭嘴」那一支吞掉；新增**只作用于 `_Alignas` 路径**的形状判据 `d781_shift_is_not_an_ice`（按左操作数类型位宽判定），不动 `const_eval::eval` 的 63 个调用点，两侧同句拒。`D787` `_Alignas(16) struct S{int a;} s;` gcc `sizeof(struct S)=4` / dcc `16` —— 字段圈的 `decl_attrs.alignment.take()` 把**外层对象级** `_Alignas` 当字段级 aligned 吃进 `max_field`，撑大了记录类型；进 `parse_fields` 前 take 走、出体后原样还回对象，类型与对象尺寸逐值同 gcc `4 4`。册 1 本（`src/books/c_parser.rs`，四测试全过）。**陈旧复核 10 条（真实 gcc/g++ 15.3.0，无代码改动）**：`D143`（16B SIMD 向量字段，结构体整体赋值与字段级赋值两形均 `1 2 3 4`）、`D144`（`(a3[0]=s).v[2]` 与 `(*p=s).v[2]` 两形均 `9 9`）、`D146`（VLA 字段结构体整体赋值 `7 1 2 3`）、`D151`（文件作用域复合字面量初值 `7 9`，由 `D740` 那轮 `Expr::InitList` 下钻带好）、`D153`（`#pragma pack(1)` 3/5/7 字节聚合按值返回 `1 2 3` / `12345 1234567`）、`D156`（块作用域 static 局部复合字面量初值 `3 4`）、`D474`（右侧 `operator S()` 用户定义转换的整体赋值 `9`）、`D504`（虚基类值初始化 `7 3`）、`D648`（`P p(flag?P(19):P(20))` C++17 拷贝消除 `C19 |19 D19 `）、`D663`（NSDMI 引用绑非常量两侧同拒）—— 逐形与宿主一致，账本陈旧。**残差（如实登记）**：`D141` 只 `return {…}` 那一半转绿，`return (P){…}` 仍被 dcc 拒；`D400` 带构造的 `new S{7,9}` 一致而聚合形态仍被拒；`D142`/`D148`/`D157`/`D418`/`D420`/`D473`/`D505`/`D519`/`D651`/`D786`/`D532` 复核后**仍红**（`D148` 逗号源第三字节垃圾、`D157` packed 成员左值初始化读出 `41 51 64`、`D473` 数组成员一条构造都不发、`D505` 值初始化读出未初始化值、`D651` 数组成员花括号 mem-init 被拒、`D786` 局部栈帧地址未按对齐排布）；`D790` 只收「属性贴在 typedef 名之后 + 对象查询」这一形，属性写在说明符位置与 `__alignof__(A)` 类型查询仍答类型天然对齐。门链：`cargo test --release --lib` **3713/0/2**、`_books` **119/0**、`cpp_abi_gcc_cross_check.sh` **293/1**（预存在 `d559`）、`integration` **1371/1**（预存在 friend declarator）、`check_fixtures.sh` all passed(100)、`check_opt_equivalence.sh` **OPT-DIFF 0**、`check_rex_hygiene.sh` 0 条、`cargo build --release` Finished、`read_lints` 0。
- [ ] 🔴 **D786** 值尺 `.work_tmp/st_d765/b/v1.sh`（`pre_v1.log`，14 形两侧）里凡是打印 `&x % N` 的都坏
- [x] 🟢 **D787** 对象声明的 `_Alignas` 把类型本身的尺寸撑大
- [x] 🟢 **D789** `var_alignments` 是一张平表：块结束之后的那一读留在最近一枚声明上 —— **2026-11-09 收口**：根因在 `src/parser.rs` 的 `var_alignments: HashMap<String, usize>` **按名字覆盖**（`d785_note_var_alignments` 写、`d870_fold_alignof_operand` 在解析期把 `__alignof__(对象)` 折成字面量），块退出没有任何回滚 ⇒ `char c; { _Alignas(64) char c; }` 出块后 gcc `1` / 修前 `64`（反向形 gcc `in 1 out 32` / 修前 `in 1 out 1`）。修法把表改成按**块身份叠层** `HashMap<String, Vec<(usize, usize)>>`：写侧 append `(self.locals.cur_id(), eff)`，读侧从后往前只认 `ScopeChain::has_scope(id)`（新增一座「块身份是否仍在 `locals.ids` 栈上」的判据）为真的那一层，一层都看不见就交回 `AlignofExpr` 按 `Type::align()` 算。**不动任何 push/pop 钩子**（出块的层自然失活），`func_alignments` 优先级、D785 的「一表两读者一折位」、生效值不用 `max` 的判据全部保持。dcc vs gcc 15.3.0 逐值核验：`in 64/out 1`、`in 1/out 32`、兄弟块 `a 64 / b 8 / out 1` 三形全 SAME，绿座 `_Alignas(32) char b` ⇒ 32 与 `__attribute__((aligned(1))) int x` ⇒ 1 不动。册 1 本（`src/books/c_parser.rs`：层栈声明、可见性筛层、D785 绿座连坐、残差说明，四测试全过）；同步 `d785_has_one_table_two_readers_and_one_fold_site` 与 `d895_one_seat_two_codes...` 两本形状件（`cur_id` 新增一位合法读者、真源仍唯一）。门链：`cargo test --release --lib` **3709/0/2**、`_books` **115/0**、`cpp_abi_gcc_cross_check.sh` **293/1**（预存在 `d559`）、`integration` **1371/1**（预存在 friend declarator）、`check_fixtures.sh` all passed(100)、`check_opt_equivalence.sh` **OPT-DIFF 0**、`check_rex_hygiene.sh` 0 条、`cargo build --release` Finished。**残差（如实登记）**：同族 🔴 `D781`（`_Alignas(1 << 40)` gcc 拒 `requested alignment is not an integer constant`、dcc 收下答 1）、`D786`（局部栈帧地址 `&x%64 = 8` vs gcc `0`）、`D787`（`_Alignas(16) struct S{int a;} s;` gcc `sizeof(struct S)=4` / dcc `16`，对象声明把记录类型尺寸撑大）、`D790`（typedef 上的 `aligned` 属性：gcc `__alignof__(z)=2` / dcc `4`）本轮用真实 GCC 15.3.0 复核后**仍红**，各有独立真源，不属本户。
- [x] 🟢 **D790** 贴在 `typedef` 上的 `aligned` 属性既不进类型也不进对象
- [ ] 🔴 **D811** `char8_t` 这一枚 C 拼法四档都被收 **11-08 复量**：`D812` 尺移出的 `E12`/`E13`/`E14`（裸 `char8_t`/`char16_t`/`char32_t`，gcc 四档全拒、本站仍收）归本户，不新立编号。 **11-08 复量**：`D777` 尺移出的 `B1`（`int _Bool;` 走类型说明符路径，gcc 四档拒、本站仍收）与 `B6`（裸 `char8_t` 拼法）归本户同族，不新立编号。 **11-08 复量**：`D806` 尺移出的 `C16`（`_BitInt`）/ `C17`（`auto`）/ `C29`（`_Decimal32`）/ `C30`（裸 `char8_t`）/ `C31`（`_Bool`）五枚 C 拼法归本户同族，不新立编号。
- [ ] 🔴 **D819** `typeof` 的操作数那一圈：函数类型被拒、表达式侧过宽 **11-08 复量**：`D806` 尺移出的 `C11`（`int typeof;`；`gnu23` 与 `gnu89` 两档宿主都要求 `(`、本站仍收）归本户的 `typeof` 那一圈，不新立编号。
- [x] 🟢 **D868** 已闭合（2026-11-09 本轮收口，见一、🟢 D868）：复合字面量（`(S){0}`、`S` 不完整）吃不整类型不在 incomplete-type 处早拒，跑到链接期才 E1100（`S_ctor_complete` 未解析）；gcc 在编译期即报 `invalid use of incomplete type 'struct S'`。
- [x] 🟢 **D871** 对象从「带空括号的 typedef」折来 ⇒ 名册断在类型折叠那一层
- [x] 🟢 **D892** `(` 之后先是类型形状、其实是表达式时，本站不在类型臂失败后回退
- [ ] 🔴 **D992** 判据一枚：回路语句与 `switch` 的子句交错 —— 真源 `gcc/c/c-parser.cc` 的…

### 2.2 🟡 部分达成 · 3 条

- [ ] 🟡 **D413** 成员模板整条不登记（`D408` 站追 `D374` 那堵墙时实测；它比 `D374` 的 猜测更底层，且与类模板无关）。第一片已落（构造函数模板这条请求轴）：注册端…
- [ ] 🟡 **D919** 函数返回类型的顶层限定符折不折进类型按档位分
- [ ] 🟡 **Step 8** 冲 L0：`libcpp/*.cc` 全量 native（队列由 probe 的 top-1 决定）

### 2.3 ⚪ 未修 / 未开始 · 287 条

- [ ] ⚪ **D5** 全局作用域自由函数不 mangle，且 native …
- [ ] ⚪ **D10** GCC 分量运算符 __real__ / __imag__ 与 C++ 的 alignof(...) 在 C++ …
- [ ] ⚪ **D11** 类外的模板成员定义不被解析：template <class T, int N> vec<T,N>::vec() { …
- [ ] ⚪ **D13** 交叉编译时链接仍借宿主 cc
- [ ] ⚪ **D14** `__builtin_c23_va_start` 未进内置表 ⇒ 7 例 C 侧回归
- [ ] ⚪ **D15** legacy C 文本降级子系统仍未物理删除：src/cpp/legacy/（8 个文件 / 7785 行）与 …
- [ ] ⚪ **D47** 嵌套类经类模板实参引用不能解析：libcpp mkdeps.cc 的 unknown class type: …
- [ ] ⚪ **D56** 上下文关键字 module/import 的局部声明半边仍被拒 —— D55 …
- [ ] ⚪ **D58** 实例类排在「作类型实参的类」的定义之前构建 ⇒ 体内按值语境报 incomplete
- [ ] ⚪ **D83** 全局引用变量的定义被「链接期静态初值可表示性」检查拒绝：int ip; int &gref = ip; → …
- [ ] ⚪ **D86** parser 不吃「引用包裹数组 / 引用包裹函数指针」的形参 declarator → 整条函数声明降级 …
- [ ] ⚪ **D93** 赋值与复合赋值的 E1 / E2 求值顺序与 g++ 不一致：C++17 [expr.ass]/1 …
- [ ] ⚪ **D118** 实例化类的 typedef 其目标未按 D114 真源折叠 → dependent type: …
- [ ] ⚪ **D119** 按值形参的伪实体在被调模板锚点要求实例类已完整 → invalid use of incomplete type …
- [ ] ⚪ **D120** placement-new 的文本 type-id 走 type_name_to_cxx_type 不查类作用域 …
- [ ] ⚪ **D121** 体外限定名引用嵌套类 mp<int>::he 仍不可解析
- [ ] ⚪ **D123** 单态化替换表里「只该在类型位置生效」的绑定，被表达式 Ident 位置无差别消费：substitute_expr …
- [ ] ⚪ **D124** 从引用表达式做拷贝初始化时发射成调用 P_ctor_complete，而该拷贝构造从未被合成/登记 → …
- [ ] ⚪ **D127** 数组引用变量声明 int (&r)[3] = arr; 在声明路径上就没登记名字 → undeclared …
- [x] 🟢 **D1069** dcc 编 `gcc/pretty-print.cc` 的 **L18 首错** `undeclared identifier: __dcc_tplfn_va_heap_release_485_p_c_char (使用点: release)`。**2026-11-16 收口**：曾疑为 emit 顺序冲突（类实例 slot137 的 eff 被 cap 压回 2089、排到函数实例 slot191 之前），出过书面提案（前提已被证伪，2026-12-01 删除，勿按「改 emit 序」动手）。实测推翻该判读：深挖确认 D288「纯声明孪生体」机制已存在（`native.rs:3873-3898`），sema 端由 `find_fn_redeclaration` 合并；真正缺口是合成名 `__dcc_tplfn_…` 的孪生体注册在 scope#106、而 `release` 体构建时词法链是 `[10877,10876,0]`，两个 scope 是同一命名空间的两次推进。**实际闭合者是 D1068 的跨 scope 兜底**（`sema.rs:3116-3129`，`lookup_unqualified` 末跳按合成名前缀跨全部 scope 查一次），不需要动 emit 顺序。当时的提案文档 2026-12-01 已按「前提证伪」删除，勿再按「改 emit 序 / 豁免 cap 压回」方向重做。

- [x] 🟢 **D1072** dcc 编 `gcc/pretty-print.cc` 的 **L22 首错**（D1070/D1071 闭合后）：`error[E1128] frame budget exhausted in output_buffer_ctor_complete / output_buffer_ctor_base ... (sret_need=16, 分配前水位=144, 请求=128B @ aggregate.rs:144)`。**2026-11-16 收口（全局根治，非单点补丁）**：这是**代码生成层**规划期/发射期口径不一致——发射侧 `aggregate.rs::gen_agg_src_addr` 对「聚合 RHS 通用回退物化」调 `agg_spill_reg_src(sz.max(16))`（本例 128B），而规划期 `func_setup.rs::sret_bytes_expr` 的 `Expr::Assign` 臂只登记了 8B 地址槽（`sret_need=16`），漏掉 RHS spill 槽；构造函数 `output_buffer_ctor_*` 因 `ret_ty=Void` 又享受不到 `functions.rs:792-798` 的聚合返回物化兜底，故第一个 mem-init 的大聚合赋值就压穿帧底。修法（单一真源、覆盖构造函数/普通函数/聚合赋值全体）：`func_setup.rs` 新增 `agg_rhs_needs_spill_slot(dst_ty, rhs)`——whole-copy 成立且 RHS 非缓冲地址交付、非 lvalue 形态时为真；`Assign` 臂据此按分配器同尺 `sret_slot_bytes(dst_ty.size().max(16))` 登记 RHS spill 槽，不碰变量区/save area 几何，只加 sret_need。lvalue-RHS 被排除（不多留），符合项目 honest-scanning「多留只花帧字节、少留是硬错」纪律。验证：形状件 `aggregate_assign_rhs_spill_slot_is_budgeted`（含 3 组正反向对照）+ **pretty-print.cc 单编 rc=0、产出 620KB 合法 .o（0 error、.comment 空）**，全量回归 3839 passed / 29 failed / 2 ignored（新增 1 测试，失败与 ignored 逐项不变）。**注**：D1069 当时那份「emit 序」分析提案的前提已被证伪，文档已于 2026-12-01 删除，与本条无关。

- [ ] ⚪ **D1053** dcc 编 `gcc/diagnostic.cc` **无限递归爆栈**（`fatal runtime error: stack overflow, aborting`）—— **2026-11-16 新登记**：阶段 C 的最后一道门。实测：是无限递归不是栈不够（`ulimit -s 65536` 无效，`RUST_MIN_STACK=64M/256M/1G` 三档全部照样爆）；发生在 TU 解析**结束之后**（最后一条诊断是 `diagnostic.cc:2424` 即文件最后一行）⇒ 在末尾的 drain / 成员体构建阶段；`diagnostic.cc` 自身无 template、无顶层 class/struct ⇒ 递归源在头部类 `diagnostic_context`（`gcc/diagnostic.h`）的成员体构建或 drain 的合成逻辑。同目录其它文件都不爆栈（`diagnostic-show-locus.cc` 编得出；`attribs.cc` 报另一枚缺口 `unknown class type: simplified_diagnostic…`；`diagnostic-format-sarif.cc` 报别的错）。影响：`diagnostic.cc` 提供 `global_dc` 与 `diagnostic_context::initialize`，缺它 `driver_global_initializations()` 必崩 ⇒ `xgcc --version` rc=139。

- [ ] ⚪ **D128** 返回引用的函数里 return c ? a : b;（两分支是标量引用变量）→ address of …
- [ ] ⚪ **D133** 顶层整型 typedef（如 typedef unsigned int hashval_t;）不前向登记 → …
- [ ] ⚪ **D175** native 后端不做链接强度：static/static inline 头文件函数一律发成强外部 …
- [ ] ⚪ **D179** 模板类型形参作基类（dependent base）在 sema 硬报「基类找不到」 —— …
- [ ] ⚪ **D180** C++ shim 头里没有 list —— gcc/cp/logic.cc 首错 error[E0206]: …
- [ ] ⚪ **D181** （原文未给摘要）
- [ ] ⚪ **D184** 函数按值返回一个类模板实例即报 undeclared identifier: …
- [ ] ⚪ **D185** gcc/genhooks.cc 首错 unsupported statement kind: …
- [ ] ⚪ **D186** no matching function for call to 'maybe_ne(poly_uint16, …
- [ ] ⚪ **D187** unsupported statement kind: OpaqueStmt(" char v16qi …
- [ ] ⚪ **D191** 新仪器 scripts/cpp_abi_layout_gcc_diff.sh 在链 dcc 侧时暴露: 66 …
- [ ] ⚪ **D314** 表达式位置的空模板实参表 `Name<>` 不解析
- [ ] ⚪ **D317** `decltype(...)` 作模板实参不归一 ⇒ `is_same<int, decltype(c)>` 匹配不到 `<T,T>` 偏特化
- [ ] ⚪ **D333** 未求值的 `static_assert` 警告不点名使用位点（无 文件:行、条件原文常为空串），使「绿而空转」只能靠数日志行数发现 ——…
- [ ] ⚪ **D343** dcc 没有「函数返回数组 / 函数数组 / array of voids」这三条语义诊断：`int (bad)(void)[3];`、`int bad(void)[3];`…
- [ ] ⚪ **D367** `D360` 第一形修法的窄口径代价（本站自己的账，比 gcc 窄，如实登记）
- [ ] ⚪ **D369** 类模板实例的静态数据成员从来没有实体被发射 ⇒ 使用侧只能保持硬错。
- [ ] ⚪ **D401** 结构体的联合体成员里的数组下标读写落错字节（`D377` 站探针照出， 与初始化轴无关 —— 那一形一个初始化子都没有，因此不是本站改动造成的）
- [ ] ⚪ **D404** 块作用域聚合的字符数组成员遇字符串字面量不吃就地物化（`D398` 站照出，不同轴）。
- [ ] ⚪ **D406** AST 把 `T x{a}` 与 `T x(a)` 折成同一枚 `Call`，聚合那一形的判决因此不可区分。
- [ ] ⚪ **D407** parser 把命名作用域的 `T g(expr);` 读成函数声明 ⇒ `unsupported opaque declaration`。
- [ ] ⚪ **D409** C++17 的聚合允许 public 非虚基类，而本站的聚合槽表只数直接字段。
- [ ] ⚪ **D421** 扁平化名表把不同命名空间的同名类型认成一枚 —— `D419` 站实测两形
- [ ] ⚪ **D422** template-id 拼写在「字符串 → 类型」那一处不解析 —— `D419` 站实测
- [ ] ⚪ **D428** 两条「g++ 拒而 dcc 收」的名字规则，`D425` 站实测点名（都是接受面比 gcc 宽， 不是错值，也不挡任何一形）：① 成员遮蔽模板形参…
- [ ] ⚪ **D432** 「为什么拿不出默认构造」在诊断里只有一句话 —— `D424` 落地后同一侧不同句的两形
- [ ] ⚪ **D435** 构造实参上的派生→基转换只认首个直基类 —— `D429` 站按实测把候选那一问
- [ ] ⚪ **D453** `D365` 落地之后的 generator 新 top-1（实测 10 枚 TU 同错，`D449`/`D451`/`D365` 三站之后这批 TU 第一次全部走到同一格）
- [ ] ⚪ **D457** `D456` 落地后 LINKGAP 仍在榜的残余 —— 同一批三枚 TU 剩五枚未定义名字
- [ ] ⚪ **D458** 形参本身是函数类型时解析不了 —— `D431` 站的夹具在写反探针时照出
- [ ] ⚪ **D467** 「交不进形参」的两条假阳性：引用绑定的左右值性质在直接初始化那条路上没人问
- [ ] ⚪ **D472** 变参构造的体里 mem-initializer 的包展开认不出外层类模板的参数名
- [ ] ⚪ **D476** 同类 prvalue 交进「类模板特化」的按值形参 ⇒ 报「合成隐式拷贝构造失败」
- [ ] ⚪ **D479** 「类 prvalue 交进成员模板构造的实参位」决议不出那枚构造
- [ ] ⚪ **D482** `resolve_ctor_symbol` 的第二档「宽容匹配」只看元数、一枚形参都不问 ⇒
- [ ] ⚪ **D484** 表达式位的 braced 临时对象一条可行性都不问 ⇒ 判决面全开。
- [ ] ⚪ **D493** 整型源交进枚举目的、以及 scoped 枚举进语境转换，两侧都不问
- [ ] ⚪ **D494** 类体里用一个尚未声明的名字仍被收下（名字查找看的是整段类体的扁平表， 不是声明点之前的那一截）
- [ ] ⚪ **D497** 一枚类只有一枚构造模板时，`D495` 那一问按 `ask_params` 刻意不开火
- [ ] ⚪ **D498** `sizeof... (pack)` 写在委托 mem-init 的实参位时本站整条拒，g++ 收
- [ ] ⚪ **D500** `D480` 那族过收三形（g++ 拒、本站 rc=0），按实测点名，不混进 `D480`
- [ ] ⚪ **D501** `D122` 落地后同一族剩下的两格：链上取到的成员模板实例自己再当限定符 /
- [ ] ⚪ **D502** 限定链上的成员模板链接不问实参元数：多写一枚实参照样折得开（g++ 拒）。
- [ ] ⚪ **D503** 同一枚类先按值交进函数（于是合成端给它登记一枚与类同名的构造符号）
- [ ] ⚪ **D506** 隐式默认构造本该 deleted 的三形被过收（g++ 拒、本站 rc=0）
- [ ] ⚪ **D507** 同一枚限定类型 id 写在函数体内时，语句那一条路
- [ ] ⚪ **D510** 类别名实参不可行时被过收（栈垃圾那一半已由 `D516` 收掉）
- [ ] ⚪ **D513** 命名作用域（静态存储）的聚合对象整体赋值被硬拒
- [ ] ⚪ **D514** 链式类别名赋值在左侧是「一枚赋值的结果」时不认识
- [ ] ⚪ **D515** 引用绑定到「具名局部/静态」左侧
- [ ] ⚪ **D518** 取址运算停在一枚整体赋值的结果前面时被硬拒
- [ ] ⚪ **D520** 命名作用域一行里多枚带括号初始化式的声明符
- [ ] ⚪ **D523** 类别名做 `++` / `--` 的实参被过收
- [ ] ⚪ **D527** 静态数据成员做自增/自减的实参被硬拒
- [ ] ⚪ **D533** 整体赋值的左侧是「调用」时被硬拒
- [ ] ⚪ **D537** 按值形参的顶层 cv 没有任何承载
- [ ] ⚪ **D540** 指针互转的文案不印所指 cv
- [ ] ⚪ **D543** 下标算术的对称形 `标量 + 数组` 把结果类型记成整数 —— **C++ 侧本轮收口**（2026-11-08，按 GCC 源码优先级 L0 `libcpp/line-map.cc:104`）：`src/cpp/sema.rs` 的 `build_expr` 内建二元运算落点按 [expr.add]/4.2 把 `i + p` 规范成 `p + i`（一枚判据、两枚 `std::mem::swap`），结果类型与指针缩放都复用既有真源。修前 P5 尺 8 形 7 DIFF（`invalid conversion from 'long' to '... *'` / 漏缩放跑值错），修后 8/8 `SAME`；`gcc_tree_cpp_probe.sh --component=libcpp` 实测 `line-map.cc` 首错从 `invalid conversion from 'long' to 'location_adhoc_data *' in assignment` 后移为 `too few arguments to function 'pure_location_p'`。册 2 本（`src/books/cpp_sema.rs`）+ 腿 1 条（8 形）+ 牙 1/1；门禁 lib 3643/0、integration 1371/0、errors 26/0、fixtures OK。**C 侧不在本轮范围，保持 ⚪**。
- [ ] ⚪ **D545** 显式圈的类指针上转型一概不问 cv
- [ ] ⚪ **D547** 空指针常量交进多枚不同 cv 的指针时应报歧义而未报
- [ ] ⚪ **D548** 引用形参与按值形参同场时 g++ 报歧义而 dcc 静默选一枚
- [ ] ⚪ **D557** 转换构造的候选全被筛掉时交回的是泛句
- [ ] ⚪ **D562** `object_top_cv` 那一身认不出「对象的地址」那一格 —— 于是每个问「这个对象的 cv」的位点都得自己往里走一层
- [ ] ⚪ **D567** 语句级解析错误的诊断被 native 管线吞掉，最后只剩 `unsupported statement kind: OpaqueStmt`
- [ ] ⚪ **D581** 带虚基的类 `X (const X&) = default;` 兑现后落进既有的虚基引用绑定红线
- [ ] ⚪ **D582** 返回形参时「按右值初始化」那一格，在带基类的类上不生效
- [ ] ⚪ **D584** `= default` 赋值的「隐式删除」那一族没有诊断面：声明处两侧同收，使用处 g++ 点名而 dcc 断链
- [ ] ⚪ **D585** 限定名写的运算符函数调用整体降级成 `OpaqueStmt`：`Base::operator= (o);` 一条语句都落不下
- [ ] ⚪ **D586** cast-expression 作赋值左端被硬拒：`(Base&) *this = o;` 走不通
- [ ] ⚪ **D587** 非虚函数写 `= 0` 被收下，而 g++ 在那里交「initializer specified for non-virtual method」
- [ ] ⚪ **D588** 限定名写的成员调用整体不认：`b.A::f ()` 交「'f' not found in qualified name」
- [ ] ⚪ **D590** 抽象类被实例化没人拒：`A a;` 而 `A` 带着没被覆写的纯虚
- [ ] ⚪ **D599** 语句作用域的枚举声明还缺两格：内联定义的枚举类型名不进已知类型集，opaque 形在这台机器里没有落点
- [ ] ⚪ **D625** 同名兄弟嵌套类连字段访问都落空 —— 使用点的书写链从未进类型记录
- [ ] ⚪ **D628** C 前端那张「哪些 `__builtin_` 名字算已知」的名单仍不来自表
- [ ] ⚪ **D635** 形参顶层 cv 的搬运已落地，成员写侧仍欠
- [ ] ⚪ **D659** 仪器自己的缺陷，不是编译器的缺陷
- [ ] ⚪ **D666** 非法程序的诊断被「分流探针」丢掉，首错从此不点名它问的那一事
- [ ] ⚪ **D672** 省略边界的「指向未知大小数组」整族没有建模 —— 四形 g++ 收而 dcc 响亮拒
- [ ] ⚪ **D673** 「函数返回指向数组的指针」：数组后缀落在参数表之后，探针顺序把它让给了别人
- [ ] ⚪ **D675** 函数模板的返回类型写 `decltype (P<T>::t)`：语法层两侧同收，实例化时死在模板成员访问那一座
- [ ] ⚪ **D683** 块作用域里带构造函数的类定义整条落 `OpaqueStmt`
- [ ] ⚪ **D684** 块作用域里的函数声明 `int h (int);` 整条落 `OpaqueStmt`
- [ ] ⚪ **D686** （`D680` 站照出，本站形状件已钉住「白名单不收它」；由旧 `D682` 撞号改号而来 —— \ 台账里另有 `D674` 站登的 `D682` 🔴（`sizeof`…
- [ ] ⚪ **D687** （`D680` 站照出，C++ 前端那一侧；由旧 `D683` 撞号改号而来 —— \ 台账里另有 `D674` 站登的 `D683` ⚪（块作用域里带构造函数的类定义…
- [ ] ⚪ **D689** 与 `D679` 同一座、同一函数，本站一枚都没量进表
- [ ] ⚪ **D695** 元素那一句点名时 gcc 写「写下的名字 + 折出来的 tag」，dcc 只写折出来的 tag
- [ ] ⚪ **D696** C23 枚举的「底层类型」前后不一致没人问：`enum` 的声明与定义在「有没有定底层类型」「定的是哪一枚」上不相容时 gcc 响亮拒而 dcc 收下并写出 `.o`
- [ ] ⚪ **D697** 错误抑制/恢复那一面，非判据
- [ ] ⚪ **D699** `ArraySize` 里没有「无尺寸」那一枚 ⇒ `int x[]` 与 GNU 的 `int x[0]` 在 AST 里同形
- [ ] ⚪ **D701** 与 `D699` 同一类建模债
- [ ] ⚪ **D703** 两档：一枚红线、一枚同侧不同句
- [ ] ⚪ **D704** 红线方向：两侧 `rc=0` 而值不同
- [ ] ⚪ **D705** 匿名位域那一句的指针落在外层 tag 上：本站落在声明符起点
- [ ] ⚪ **D707** 与 `D703`/`D705` 同族
- [ ] ⚪ **D708** 与 `D701`/`D699` 同一类建模债
- [ ] ⚪ **D715** `void v = {0};` 在「带初值的 incomplete type」之后还该交一句 `invalid initializer`
- [ ] ⚪ **D717** `variable 'x' has initializer but incomplete type` 在带 tag 的声明上该指类型那一枚位置，本站指声明起点
- [ ] ⚪ **D720** `multiple storage classes` / `duplicate 'auto'` 该指整串说明符的起点，本站指撞上那一枚
- [ ] ⚪ **D722** C23 那一档 `auto` 的推导位读不下 thread
- [ ] ⚪ **D723** `register asm` 绑定的那一座只读普通臂
- [ ] ⚪ **D724** `-pedantic` 那一档整体没人读
- [ ] ⚪ **D726** 推导位那一枚 `auto` 被记进相容表
- [ ] ⚪ **D728** 形参位与文件作用域的语句表达式 —— gcc 都拒，本站都收并落产物
- [ ] ⚪ **D729** `int x {5};` 这一族 gcc 响亮拒，本站当成合法初始化收下并写出 `.o`
- [ ] ⚪ **D731** `constexpr` 吃花括号初值那一格
- [ ] ⚪ **D732** `auto f(void){ return 1; }` 本站在正确那一句之后多交一句 `expected type, got RBrace`
- [ ] ⚪ **D733** 声明符那一圈的 `expected identifier or '(' before …` 措辞族
- [ ] ⚪ **D736** 块作用域的数组吃同型数组复合字面量
- [ ] ⚪ **D737** 标量／异构复合字面量喂给指针，gcc 响亮拒，本站收下还落产物
- [ ] ⚪ **D741** 值位算子那一整枚表达式的 span 落在尾 token
- [ ] ⚪ **D750** `int v = ({ 1; }, 2);` ⇒ gcc 只交…
- [ ] ⚪ **D751** 解析阶段一错即收，后各站的句子在这一档文件里全不交
- [ ] ⚪ **D754** `struct S; struct S *p; int v = p->a;` ⇒ gcc…
- [ ] ⚪ **D757** 该拒不拒不落产物，但句归名字查找那一族
- [ ] ⚪ **D759** `void` 对象带到使用位的不是 `void`
- [ ] ⚪ **D760** typedef 名那一枚打印位要带 `{aka …}`
- [ ] ⚪ **D761** `_BitInt(N)` 的打印名不提升
- [ ] ⚪ **D762** `int arr[2,3];` ⇒ gcc `1:10 expected ']' before ',' token`、`rc=1` 不落产物。
- [ ] ⚪ **D768** 对齐那句在成员位与混排位上的列
- [ ] ⚪ **D769** `_Alignas((1, 8))` 那句 unused-value 警告
- [ ] ⚪ **D770** `_Alignas(未声明名)` 谁先开口
- [ ] ⚪ **D771** `_Alignas` 夹在声明符中间那一族
- [ ] ⚪ **D773** 带括号的元素那一起点没进 span
- [ ] ⚪ **D774** `int arr[2] = { [3] = (1, 2) };` ⇒ gcc 两句：…
- [ ] ⚪ **D775** 花括号组当列的一枚元素时多三条语法连锁
- [ ] ⚪ **D776** `excess elements in array/struct initializer`
- [ ] ⚪ **D779** `void f(void) { _Alignas(8) int v; int w = v; (void)w; }` ⇒ gcc…
- [ ] ⚪ **D782** `left shift count >= width of type`
- [ ] ⚪ **D784** 无名声明的 `declaration does not declare anything`
- [ ] ⚪ **D791** 块作用域里没用到的局部：`unused variable`
- [ ] ⚪ **D792** `'_Thread_local' used with 'X'` 落在 token 列
- [ ] ⚪ **D793** 空声明的第二句 `empty declaration`
- [ ] ⚪ **D794** 「隐含 `auto`」只在存储类一枚都没写下时才问
- [ ] ⚪ **D797** 条件折不出那两句：措辞与落点
- [ ] ⚪ **D798** 参数位的语法，且语法错之后 gcc 仍把条件问下去
- [ ] ⚪ **D799** 宏里的 `_Static_assert` 落点要在书写处
- [ ] ⚪ **D804** ① `void f(void) { typedef int T; T _Alignas(64) int v; }` ⇒ gcc…
- [ ] ⚪ **D807** 非 C23 档拒 C23 拼法时说的那一串
- [ ] ⚪ **D810** 函数类型经 typedef 落进 `Var` 时「不许降低」也被问了一次
- [ ] ⚪ **D814** `D795` 只在 `self.relocatable`（交 `.o` 给真 ld）那一侧把 TLS 换成 local-exec。另一侧
- [ ] ⚪ **D815** ① 段限定 × TLS：`emit_global_load`/`emit_global_store_offset` 在 TLS 分支之前已经发过 `emit_global_seg`
- [ ] ⚪ **D818** 重复 TLS 拼法那一句的落点
- [ ] ⚪ **D825** 全零初值的 TLS 对象进 `.tdata` 而不是 `.tbss`
- [ ] ⚪ **D826** `.rela.rodata` 那一圈没有构造者
- [ ] ⚪ **D830** `?:` 那枚表达式的 span 记在算子上，不是第一枚操作数
- [ ] ⚪ **D831** gcc 在聚合体元素那句下面的 `note: (near initialization for 'X')` 全树没有
- [ ] ⚪ **D832** 一枚初值里同时有值位复合字面量与 TLS 地址时，本站那句落在复合字面量那一枚上
- [ ] ⚪ **D833** 初值位的类型不匹配那句 `initialization of 'T' from 'U' …` 全树没有
- [ ] ⚪ **D834** 块作用域 TLS 名册按 `source_name` 字符串匹配，跨块同名靠 analyzer 的 `__dcc_shadow_N` 改名才没撞车
- [ ] ⚪ **D835** 指针转窄整型那句 `-Wpointer-to-int-cast` 全树没有
- [ ] ⚪ **D836** 降档之后 `sizeof` 那一圈仍按 VLA 附一句 `W1012`
- [ ] ⚪ **D837** C23 数字分隔符那一枚非法后缀由语法那一句答，不是后缀那一句
- [ ] ⚪ **D839** 前置那句 `data definition has no type or storage class` 全树没有座
- [ ] ⚪ **D840** 函数定义那一臂该交 `return type defaults to 'int'`，本站交的是对象位那句
- [ ] ⚪ **D841** disasm 那 30 枚 `config.toml` 的 `flags = ` 从未被读进去
- [ ] ⚪ **D843** 混合形参（有类型的与没类型的挨着写）gcc 只交一句，本站交三句
- [ ] ⚪ **D847** 老式名字表跟 `...` 挨着写时本站把函数体当类型读了一遍
- [ ] ⚪ **D848** 记录成员位的指针 declarator 那一格，gcc 落 declarator 起点、本站落行首列 1
- [ ] ⚪ **D850** 同一枚未声明函数调用两次，本站交两句、gcc 只交一句
- [ ] ⚪ **D852** gcc 那句 `called object …` 后面还带一枚伴生的 `note: … declared here`
- [ ] ⚪ **D853** 被调用者不是具名对象时，那一行的列比 gcc 晚一档
- [ ] ⚪ **D854** `E0017` 先中止 ⇒ 隐式声明 + 链式调用那一形少第二句
- [ ] ⚪ **D855** 花括号列里两枚都不可取值的元素，gcc 逐枚各一句、本站并成一句
- [ ] ⚪ **D856** 花括号/成员位的初值缺那枚 `note: (near initialization for …)` 伴句
- [ ] ⚪ **D857** 名字未声明之后，后续那一句该不该继续问
- [ ] ⚪ **D858** 未声明名那句后面的 `; did you mean 'X'?` 近名提示没有
- [ ] ⚪ **D859** 预处理展开之后的列号不回原文件
- [ ] ⚪ **D873** `char` 在本站折成 `signed char`
- [ ] ⚪ **D874** 元素那一句 gcc 指数组那一枚 `[`、本站指类型起点
- [ ] ⚪ **D875** 暂定定义的 `int arr[]` 那枚「当作一枚元素」提醒没有
- [ ] ⚪ **D876** `sizeof` 吃数组形参的衰减提醒没有
- [ ] ⚪ **D878** `useless type name in empty declaration` 的落点差一整条声明
- [ ] ⚪ **D881** `'const struct S' has no member named 'b'`，本站交 `'struct S' …`；`volatile`/`const volatile`…
- [ ] ⚪ **D882** 匿名记录不定义实例的那句提醒没有
- [ ] ⚪ **D886** tag 第一次出现在形参表里那句 `declared inside parameter list` 的提醒没有
- [ ] ⚪ **D887** 无名抽象数组形参的元素那一问：gcc 点第一枚 `[`，本站点类型起点
- [ ] ⚪ **D888** typedef 出来的数组形参：gcc 问在 typedef 自己的声明符上，本站问在形参上
- [ ] ⚪ **D889** `braces around scalar initializer` 与 `extra brace group at end of initializer` 两句没有
- [ ] ⚪ **D890** 成员自己是不完整类型时，gcc 在同一枚指定位上把 `field name not in record or union initializer` 交两遍
- [ ] ⚪ **D891** 试探定义那一圈的两句提醒没有：`array 'a' assumed to have one element` 与…
- [ ] ⚪ **D893** `expected expression before 'X'` 与非 C23 档的 `'alignof' undeclared` 两句本站措辞不同 **本轮复量**：`D809` 尺 `A8`/`A9` 非 C23 档（`alignas` 内建宏那两格）归本户。 **11-08 复量**：🔴 `D801` 撤掉内建宏表后，`D809` 尺 `c11` 的 `A8`/`A9` 回落成普通标识符（句数 1→3 / 1→2）；`D870` 尺 `c11 V5` 多出 `expected '(' after _Alignof` 一句；`D801` 尺移出的 `B3`/`B7`/`B11` 三枚 `alignof` 形（`b_ext_post_*` 逐字复量不变）也归本户，不新立编号。 **11-08 复量**：`D777` 尺 `A21`（`int _Alignof;` ⇒ 本站 `expected identifier, got KwAlignof`，宿主 `expected identifier or '(' before '_Alignof'`）归本户，与 `D801` 撤表后的 `alignof` 残面同族。 **11-08 复量**：`D806` 尺移出的 `C14`（`int alignof;` 在非 C23 三档被本站当关键字过拒、`gnu23` 只差措辞）归本户的 `alignof` 残面族。
- [ ] ⚪ **D894** 控制位那一问的七形残差：说明符串、declarator 句、recovery 串、tab 落点
- [ ] ⚪ **D898** 伴句里那枚空参数表的拼法要按档位分
- [ ] ⚪ **D906** 新那一面写成 typedef 名时 gcc 还追 `{aka}`，本站只拼折出来的类型
- [ ] ⚪ **D907** 同一枚 tag 换了 `struct`/`union` 那一问少一句
- [ ] ⚪ **D908** 冲突第二轮的伴句与第一轮同码同列同文 ⇒ 被发射器合掉
- [ ] ⚪ **D909** 主账是数组时 gcc 只问一轮，本站问两轮
- [ ] ⚪ **D913** 语句位非法冒号那三形的 recovery 句措辞与落点 **本轮复量**：`D922` 尺 `G9` 四档仍只差这一面，归本户。
- [ ] ⚪ **D914** `T ;` 那句 warning 落在声明起始还是落在名子
- [ ] ⚪ **D915** 同一行的「用到」被 gcc 折回函数起点
- [ ] ⚪ **D916** 未定义 label 的两句排在函数体其它诊断之后
- [ ] ⚪ **D917** 伴句里那枚别名要把顶层 qual 折进 `{aka}` 那一面 **本轮复量**：`D899` 尺 `Q15` 四档仍只差这一面，归本户。
- [ ] ⚪ **D920** 带初值的 `extern` 声明要交 `'X' initialized and declared 'extern'` 那一枚 warning
- [ ] ⚪ **D926** `multiple storage classes in declaration specifiers` 的落点与「多说的那几句」
- [ ] ⚪ **D928** 一枚作废的块作用域函数声明之后，那名子在该块里算不算已声明
- [ ] ⚪ **D930** 同一枚 enum tag 的底层类型（C23 `enum E : int`）换没换，要各交一句
- [ ] ⚪ **D931** 枚常量被对象占过名之后，那枚 tag 再定义时 🟢 `D895` 的跨种类那句不该再问
- [ ] ⚪ **D932** 两枚函数定义而类型不合 ⇒ 那句是 `conflicting types`，不是 `redefinition`
- [ ] ⚪ **D933** 函数那一族冲突之后，主账按实测换新（本站「冲突不挪」只量过对象侧）
- [ ] ⚪ **D934** 同一枚实体换种类那句只问一轮：问过之后作废的那一枚仍留在链上
- [ ] ⚪ **D935** 未声明标识符那句尾巴上的 `; did you mean 'X'?` 建议那一面
- [ ] ⚪ **D938** `_Typedef_` 那一枚拼写：本站把它当未知类型名，gcc 当说明符读
- [ ] ⚪ **D940** `typedef` 写在声明符之后（不在说明符串里）⇒ 两侧同拒、本站自家多一句
- [ ] ⚪ **D944** \ 实测（`.work_tmp/st_d937/forms_q.tsv` `Q9`，两档同读）：`void restrict typedef g;` ⇒ gcc…
- [ ] ⚪ **D945** `typedef` 带初值那句的落点：tag 那一族 gcc 坐在说明符串
- [ ] ⚪ **D946** 同一行里不是第一枚的声明 ⇒ gcc 的落点坐在这一行的第一枚 token 上
- [ ] ⚪ **D947** `typedef` 写在串首而声明符带初值 ⇒ 本站从语法层拒，句面不同
- [ ] ⚪ **D948** 反序那一族：`__auto_type` 写在串首、其后又吃一枚类型或第二枚推导 token ⇒ gcc 交语义句、本站交语法句
- [ ] ⚪ **D949** tag 定义／tag 引用／typedef 名之后写 `__auto_type` ⇒ gcc 把那一枚算作「已吃过的类型」，本站走到声明符位
- [ ] ⚪ **D950** `__auto_type f(void) { … }` ⇒ 同一句之外本站多一句 `expected type, got RBrace`
- [ ] ⚪ **D952** `_Imaginary` 站在说明符串里 ⇒ gcc 在「它之前」就拒，本站把它当类型词吃过
- [ ] ⚪ **D953** `auto` 与 `__auto_type` 同串：谁占推导位那一格
- [ ] ⚪ **D955** `unknown type name 'X'` 那句的措辞与引号，加上本站自家多的级联句 **本轮复量**：`D809` 尺 `A3` 缺括号后多出的那枚级联句归本户。 **11-08 复量**：`D801` 撤表后正式尺上的 `DIFF-sent` 差文（`unknown type …` 措辞与本站自家级联句）归本户。 **11-08 复量**：`D812` 尺 13 枚 `DIFF-sent`（本站 `expected identifier, got …` + 自家多的 `unknown type or typedef` 级联句；宿主交 `expected '=', …` / `both … in declaration specifiers`）归本户。 **11-08 复量**：`D777` 尺 17 枚 `DIFF-sent`（宿主交 `expected identifier or '(' before …` / `'_Noreturn' in empty declaration`，本站交 `expected identifier, got Ident` + 自家多的级联句）归本户；移出尺 `B2`/`B7`/`B8` 的空声明列/句差也归本户。 **11-08 复量**：`D806` 尺 22 枚非全档 `SAME` 的形（宿主 `expected identifier or '(' before …` / `expected '{' before …` / `'constexpr' in empty declaration` 与本站 `expected identifier, got Ident` 措辞差 + 本站自家级联句；`C13`/`C15` 是级联句与空声明列差）归本户；移出尺 `C32`（🟢 `D777` 修后既有残面）也归本户。 **11-08 复量**：`D867` 尺 3 枚非全档 `SAME` 的形（`A1`/`A2`/`A3` 块作用域初始化柔性数组成员）归本户差文面——本站 `U8` 那一句与宿主 `error: non-static initialization of a flexible array member` 是同一回事，只差码/落点。
- [ ] ⚪ **D956** `bool` 走成普通标识符之后，gcc 在那个位置交的根本是另一句
- [ ] ⚪ **D959** gcc 那句「缺分号」自己的措辞、落点与句数
- [ ] ⚪ **D962** 类型与顶层限定符同时不相容时，gcc 先问限定符那一句
- [ ] ⚪ **D967** 无体的 K&R 类型表 `void g(x, y) int x;`
- [ ] ⚪ **D970** 说明符串为零或只剩限定符/存储类、declarator 以 `*` 起时该走 🟢 `D721` 那一臂
- [ ] ⚪ **D971** 指针 declarator 配整数初值时该交…
- [ ] ⚪ **D974** `constexpr extern` 带初值时本站少宿主那第二句
- [ ] ⚪ **D977** 「声明符之后跟着第二枚名字」在非成员位那一格交的是自家语法句，不是宿主那句
- [ ] ⚪ **D982** `_Decimal*` 的 pre-C23 pedantic 那一句本站不交
- [ ] ⚪ **D983** 现量：容器里 `/usr/bin` 只有 `gcc`(x86-64 15.3.0) / `aarch64-linux-gnu-gcc` /…
- [ ] ⚪ **D985** 返回那一格只差 `volatile` 时宿主交 `function return types not compatible due to 'volatile'`，本站一句不交
- [ ] ⚪ **D986** 同一枚伴句第二遍被渲染层去重吞掉
- [ ] ⚪ **D989** 「把 `const` 从指针目标类型里丢掉」那一枚 warning 本站一句不交
- [ ] ⚪ **D991** 判据一枚：`switch` 的体里，先于第一枚 `case`/`default` 落到的那段语句 ⇒ 真源不在前端解析，而在 gimplification…
- [ ] ⚪ **D993** 判据一枚：`auto` 那一臂报错之后的恢复位 —— 真源 `gcc/c/c-decl.cc` 的 `grokdeclarator` 在…
- [ ] ⚪ **D994** 判据一枚：`duplicate_decls` 的存储类冲突那一支 —— 真源 `gcc/c/c-decl.cc` 的 `duplicate_decls`…
- [ ] ⚪ **D996** 判据一枚：成员声明符自己的 qual —— 真源 `gcc/c/c-decl.cc` 的 `grokdeclarator` 逐枚声明符重置说明符账，本站那一本没重置干净（🟢…
- [ ] ⚪ **D998** 判据一枚：位域成员带 `const` ⇒ 真源走 `readonly_error` 的另一条路（`gcc/c/c-typeck.cc` 的 `readonly_warning`…
- [ ] ⚪ **D1000** 判据一枚：二元运算的操作数类型 —— 与「只读」那一问无关，真源 `gcc/c/c-typeck.cc` 的 `build_binary_op` 对 `RECORD_TYPE`…
- [ ] ⚪ **D1002** 判据一枚：宿主 `readonly_error` 打印的是 树而不是源码写法（`p[0]` 在树里是 `MEM_REF (p + 0)` ⇒ 打成 `*p`），本站那一座…
- [ ] ⚪ **D1004** `_Noreturn` 函数里写了 `return` 那两句 warning 全缺
- [ ] ⚪ **D1013** 下标不是整数那句：文字与落点都不跟着宿主的树
- [ ] ⚪ **D1014** `subscripted value is neither array nor pointer nor vector` 落点差三列
- [ ] ⚪ **D1015** 语句表达式多过一枚语句时，宿主的节点位在 `{`
- [ ] ⚪ **D1016** `void *` 间接那一族的 «dereferencing 'void *' pointer» 全户没有
- [ ] ⚪ **D1019** K&R 类型表没写类型那一形：宿主的语法级 cascade 与本站句数不同
- [ ] ⚪ **D1021** 「声明 X 为函数数组」那一问的句子不是宿主那一句
- [ ] ⚪ **D1023** `void` 初值报完之后声明被整个丢掉 ⇒ 第二句变成自家的
- [ ] ⚪ **D1025** 隐式声明报完之后宿主的伴句与内建那一枚 warning 都没交
- [ ] ⚪ **D1026** 枚数报完之后«called object is not a function or function pointer» 不交
- [ ] ⚪ **D1027** 三元节点的落点是整个节点，宿主要的是量的起点
- [ ] ⚪ **D1028** 实参是复合表达式时宿主要那一枚运算位
- [ ] ⚪ **D1029** 实参是函数设计符时 «'k' declared here» 没交
- [ ] ⚪ **D1030** typedef 的类型拼法不带 {aka}、typedef 出来的函数类型伴句落点错位
- [ ] ⚪ **D1031** 同一枚伴句在第二次调用被发射面去重丢掉 **本轮复量**：`D922` 尺 `H6` 三轮连写时第三枚伴句，归本户。
- [ ] ⚪ **D1032** 三元里指针与整数不配那句没有
- [ ] ⚪ **D1033** «possible fix» 的 ‛&' 臂要 `lvalue_p`（含常数折叠），本站只按整枚字面量划
- [ ] ⚪ **D1035** `void v;` 在声明处被丢 ⇒ 成员访问多交 undeclared + note
- [ ] ⚪ **D1037** 成员那一问答完之后本站继续对第二枚成员再问
- [ ] ⚪ **D1038** 指针用 `.` 时宿主另有专门一句 «is a pointer; did you mean to use '->'?»
- [ ] ⚪ **D1039** 下标节点的落点：宿主的句子指 `[`，本站指节点起点
- [ ] ⚪ **D1040** 两端都是 void 的赋值只交一句 —— 解析期的硬错闸把 lower 期那一问挡掉
- [ ] ⚪ **D1041** 严格档（`c11`/`c99`）里裸 `asm` 不是关键字 —— 宿主按标识符读
- [ ] ⚪ **D1042** 🟢 `D1003` 的「不作答」那一格在语句表达式里过了头 —— `({ … ; asm("nop" : "=r"(x)); })` 的末位是一枚 asm 语句时宿主照问 ①族
- [ ] ⚪ **D1043** 属性落在管不着的位时，宿主交一枚 «'transparent_union' attribute ignored» 的 -Wattributes 警告，本站一字不问
- [ ] ⚪ **D1044** 带属性的 variant 与 tag 类型只有 C23 才被折进同一等价类
- [ ] ⚪ **D1045** «parameter names (without types)» 宿主指形参名、本站指本行第 1 列
- [ ] ⚪ **D1046** 🟢 `D1005` 尺上的 5 枚同侧差文：`__FUNCTION__` 的 `const char *` 在本站拼成 `char *`（`Y1`/`Y16`/`Y20`）、`p + 1` 的句子落点宿主指最左 token 本站指 `+`（`Y13`/`Y20`）、🟢 `D863` 的主句缺 `[-Wreturn-mismatch]` 尾巴（`Y15`）—— `rc`/产物四档逐枚 SAME，只差文字/落点
- [ ] ⚪ **D1047** 🟢 `D1005` 的「不作答」残面：值顶层是 `Call`/`Index` 时本户让位给在册的 `E1155`/`W1015`/`E1003` 读者 ⇒ `char *g(void); int f(void){ return g(); }` 一类宿主会问的形本站一字不问（按实数分池，不吞进 `D1005`） **本轮收窄**：`Call` 且 callee 是正常函数/函数指针时 🟢 `D1005` 照问（实测 `C12` 的 `return p();` 宿主硬拒），只有「非 callable（`E1155`）」与「内建返回类型未知（`W1015`）」两格仍让位 ⇒ 册/腿/牙按实数重落（牙 10/10 全翻）。
- [ ] ⚪ **D1048** 🟢 `D1007` 尺上的四枚 `DIFF-sent`（四档同判、`rc`/产物逐枚 SAME）：`C1`/`C11` 是坏 C 的语法级联（宿主一句 «expected '=', ',', ';'… before '{'»，本站 4/3 句）；`C12` 的 «initialization of … from incompatible pointer type» + «'f' declared here» 归 `ic_init` 那一问（本站只交 `D1005` 的 `ic_return` 一句）；`C14` 的 `[-Wint-conversion]` 句子落点/档位归 ⚪ `D955`。按实数分池，不吞进 `D1007`。
- [ ] ⚪ **D1049** 🟢 `D899` 尺上的三枚 `DIFF-sent`（四档同判、`rc`/产物逐枚 SAME）：`Q16`/`Q17` 数组元素那一层与 `Q21` 指针顶层 `const` 那一格 —— 宿主交 «conflicting types for …» + «previous declaration of … with type 'const int[3]'»/«'const int * const'»，本站 `Q16`/`Q17` 仍交 `E1172`、`Q21` 的伴句少顶层 `const`。按实数分池，不吞进 `D899`；`Q15` 那一格归在册 ⚪ `D917`。
- [ ] ⚪ **Step 7** 真 Itanium mangling（D5）—— 前置是 linkage 建模
- [ ] ⚪ **Step 9** 冲 L1：gcc 主机生成器（构建期头已补齐，能力仍缺）
- [ ] ⚪ **Step 12** 物理删除 legacy C 文本降级子系统（唯一前置：`src/cpp/lower.rs` 解禁）

## 2026-11-16 xgcc driver 全局债务清理（phase-c-11-16）

本轮以 `scripts/build_gcc_with_dcc.sh` 为可复现入口，把 dcc-only 编译 GCC 15.3.0
xgcc driver 从「25/25 TU、链接后 `xgcc --version` rc=139」推进到
**27/27 TU 全部编译成功、ld 链接成功**。修复一律落在单一真源，不按类/按函数打夹具：

| 债务 | 全局修复点 | 效果 |
| --- | --- | --- |
| 类外构造被静默跳过 | `cpp/lower_ir.rs::ctor_call_required` — sema 选定的构造符号是权威，声明在本 TU、实体在别 TU 也必须发调用 | `pretty_printer` / `file_cache` 不再停在 memset 零值上 |
| placement new 地址重复求值 | `lower_construct` 接已求值 `Operand`，placement 分支复用 `ptr_val` | `new (XCNEW(T)) T()` 只分配一次，返回指针与 this 同址 |
| `delete nullptr` 段错误 | `lower_delete` 唯一发射座加空指针无操作分叉（覆盖 delete/delete[] × 虚/非虚） | `diagnostic_context::set_text_art_charset` 不再在 `m_theme==nullptr` 崩 |
| SSA→AST switch 重建贯穿 | `ssa/rebuild.rs::switch_case_needs_break` — case 体落到 switch_end（空块）时补 `Stmt::Break` | `set_text_art_charset` 的四个 case 不再全落进 default 的 `gcc_unreachable()` |
| 显式类型实参 + 尾部包推导 | `cpp/template.rs::normalize_args_for_call` 并入 D1060 前缀推导改道，成员/自由函数共用一座 | `::make_unique<T>(x)` 不再丢实参 |
| `make_unique` 替身返回空句柄 | `stdlib/headers/memory` 改为 `unique_ptr<T>(new T(a...))` | 对象真正构造，`.release()` 不再交回 nullptr |
| `__dso_handle` 被 defsym 成 0 | `stdlib/runtime/dccpp_runtime.c` 提供真实数据符号，链接脚本删 `--defsym` | libc `atexit()` 不再从地址 0 取 GOT |
| **D181** `__asm("name")` 被吞 | `cpp/parser.rs` 的 GNU 尾缀真源捕获标签、线程局部注册表；`lower_ir::symbol_link_name_with_plan` 在 namespace 分支后读取 | `strchr` / `strrchr` / `strstr` 的重载落回 C 符号，不再留 `*_Pci` 未解析 |
| 驱动 TU 集不全 | 构建脚本补 `pretty-print.cc`（构造实体）与 `input.cc`（`file_cache` 构造实体） | 27/27 TU |

回归：`cargo test --release` 3839 passed / 29 failed，与改动前基线逐枚相同（唯一新增的形状守卫
`d418_class_and_array_new_arms_are_untouched` 已按新判据更新）。

**剩余阻塞（新发现，非本轮债务清单内）**：`xgcc --version` 在
`prefix.cc::translate_name` 的第二次 `free(old_name)` 触发 glibc `double free or
corruption (out)`（rc=134）。已排除 `concat`/`alloca`/链接名因素，怀疑是 dcc 在该函数
循环里的栈槽/CFG 交给 SSA 重建后写坏了相邻堆块头，需单独一轮定位。

### 2026-11-17 续：该阻塞的精确定位（三段根因，均已修）

1. **尾声形状与动态栈冲突（真根因）**：dcc 同一函数里会发两种尾声 ——
   `add $帧长,%rsp` 与 `mov %r13,%rsp`。尾声是按发射顺序线性生成的，`translate_name`
   里早于 `alloca` 的 Return 尾声在生成时栈账还是 `Some(0)`，选中了 `add`；运行期 rsp
   已被 alloca 下推，这一条少退一截，`pop %r13`/`ret` 从错误位置取值 ⇒ 堆元数据被写坏、
   glibc 报 double free。最小复现 `repro.cc` 用 `malloc` 替掉 `alloca` 即完全正常。
   修复：`emit/vla.rs` 新增 `block_contains_alloca` 的**函数级单次扫描**；
   `functions.rs` 把它记入独立的 `cur_func_has_alloca`；`func_setup.rs` 的
   `rsp_at_frame_line` 判据同时排除 VLA 与 alloca，使这类函数所有尾声统一走帧基恢复。
   注意 `cur_func_has_vla` 不能复用：它还控制 goto/break/continue 前的
   `emit_vla_restore`，alloca 的生存期是**整个函数**，复用会在跳转前提前丢弃 buffer。
   另注：alloca 扫描必须与 VLA 扫描分开，后者被每个 Block 语句反复调用，合并会把
   `opts.cc` 的编译从 ~110s 拖到 >900s。

2. **D181 注册表跨声明串扰**：挂起槽把上一条 `memrchr` 声明的 `"memrchr"` 标签
   交给了下一条 `strstr`，`do_option_spec` 的 `strstr` 因此链到 memrchr，构造出残缺
   spec 串。修复：`register_asm_link_name` 只收**标签 == 源名**的 C 重载别名
   （glibc 的 strchr/strstr/memchr 都是 `__asm("同名")`）；异名重定向
   （`strtol → __isoc23_strtol`）本就不能按源名覆盖函数定义（否则 std::strtol
   包装自递归），同名判据同时天然挡住串扰。

3. 回归：`cargo test --release` 3839 passed / 29 failed，与基线逐枚一致。

**仍未解决（根因已精确到指令）**：修完上述两项后 `xgcc --version` 由 rc=134 变为
rc=139，崩溃点前移到 `gcc.cc::do_spec_1` 的 `while ((c = *p++))` 循环。反汇编显示
NUL 判据 `test %eax,%eax; je 0x6a8614` 的退出目标处只有一条
`jmp 0x5bf850` —— 而 `0x5bf850` 正是循环体入口。于是命中 NUL 后控制流不是离开
while，而是重新进入循环体，p 一路递增到 0x7ffffffff000 后越界段错误。spec 串本身
由 `do_option_spec` 的 alloca buffer 提供，gdb 确认传入时完整且 NUL 正常。
这是 SSA→AST 重建/循环 CFG 的又一处独立缺口（退出边被接成了回边），需下一轮修真源。

### 2026-11-17 续二：do_spec_1 退出边根因已修（D321 correct-by-bail 的 EH 例外是错的）

专家 agent 并行 + `DCC_LOOPDBG` 实测把上一条从「现象」钉到「真源」：

- `do_spec_1` 主循环 `while_cond.6` 的 `loop_exit_plan` 判 **expressible=false**
  （reason「两个以上必须共享的出口块」，shared=[`while_cond.165`, `if_end.567`]，
  `cont=None`），并按 D321 契约置位 `needs_flat=true`；`flat-gate` 同时显示
  `over_budget=true`（steps=20060）。即结构化重建已被判**不可信**，正确退路是
  `rebuild_flat`（CFG 直译）。
- 但 `rebuild.rs` 的两道平面化门（开头 `flat = ...` 与重建后的兜底）都额外带了
  `func.eh_unwind_blocks.is_empty()`。`do_spec_1` 恰有 2 个 EH 落地垫
  （`eh_lp.12` / `eh_resume.13`），于是退路被静默堵死：一个已被判不可表达的 CFG
  被硬发成半截结构化 AST（items=442），NUL 退出边于是接回循环体。
- 这个「带 EH 垫就不平面化」的例外站不住：`rebuild_flat` 给**每个**块都发
  `Stmt::Label`（含垫块、EH 回入块、goto 标签），`push_inst_stmt` 统一翻译
  `EhLandingPad`/`Invoke`，LSDA call-site 以标号寻址、发射后按 PC 排序
  （`eh_tables.rs`）——垫块在 .text 的物理顺序不参与语义。兜底里的
  `truncate(decl_end)` 会把上面 `rebuild_eh_blocks` 已补发的垫块一并撤掉，
  由平面化重新逐块发一次，不会重复标号。
- 修复：`src/ssa/rebuild.rs` 两处门控都去掉 `eh_unwind_blocks.is_empty()`。
  重编后 `DCC_LOOPDBG` 确认 `do_spec_1` 走 `flat=true`、发射 1006 块，
  NUL 判据不再指向循环体入口。

**验证状态**：`gcc.o` 重编 → 重链 xgcc → `xgcc --version` 由 **rc=139 SIGSEGV**
前进到 **rc=1**（`internal error: abort in greater_than_spec_func`），即 do_spec_1
的字符串循环已能正常走到 NUL 退出，阻塞它本身的 CFG 缺口闭合。
`cargo test --release` 3839 passed / 29 failed / 2 ignored，与基线逐枚一致。

**新暴露的下一处债务（非本轮债务清单，pre-existing、被上一起崩溃掩盖）**：
`eval_spec_function` 里 `%{ftree-parallelize-loops=*:%*} 1` 的参数串经 `do_spec_2`
后 `argbuf` 为空（argc=0），触发 `greater_than_spec_func` 的 `gcc_assert(argc>=2)`。
gdb 显示 `end_going_arg` 带 `arg_going=1` 进入却未走到 `store_arg`；其重建 CFG 中
`if_then.18` 被接成 `Ret`，提前返回。已用修复前二进制比对：`end_going_arg` 的
反汇编逐字节相同，故此债务与本轮平面化改动无关，是 SSA→AST 结构化重建的又一处
独立缺口（嵌套 `if` 的 early `return` 被接成汇合点）。需下一轮按真源修。

### 2026-11-17 续三：end_going_arg 缺口已修（branch_join 快路径漏用 side_only_exits）

专家 agent 并行分析 + 逐块 SSA dump + `DCC_LOOPDBG` 定位到真源（注意：早先跨函数
`awk` 抓到的 `label___gmp_done` / `Ret(Int(0))` 是误取，本函数 CFG 实为干净）：

- `if_then.15: Branch(t=if_then.18, f=if_end.19)` 是 `if(full_script_path==NULL)`。
  t 臂 `if_then.18: Jump("return")`（early return 经共享 return 块），f 臂沿
  `if_end.19→if_end.20→if_end.17`（真汇合点, preds=2, 内有 `store_arg(string,...)` /
  `arg_going=0`）。函数的正常出口是 `if_end.2: Unreachable`（void 无末尾 return）。
- `branch_join` 快路径的非对称判据只认「另一臂在 CFG 上可达 cand」。t 臂只会出函数,
  `can_reach_block` 为假 ⇒ 落 `compute_ipdoms`。后者只把 `Ret` 连虚拟出口、`Unreachable`
  不连 ⇒ 正常半张反向图断开, ipdom 错把 t 臂 `if_then.18` 当真实后支配者返回。
  `join=if_then.18` 于是让 If 之后的公共续体变成 early return, `store_arg` 全被跳过。
  修复前 loopdbg: `branch bb=if_then.15 ... join=Some("if_then.18")`。
- `arm_join` 早有 `side_only_exits`（「另一臂只会出函数」即为合法死侧），但快路径没用。
  修复：`src/ssa/rebuild.rs::branch_join` 的非对称循环补 `other_join.is_none() &&
  side_only_exits(other)` 判据；新增回归夹具 `branch_join_finds_join_when_early_arm_
  jumps_to_shared_return`（void 函数 + Jump 到共享 return + Unreachable 正常出口）。
  修复后 loopdbg: `branch bb=if_then.15 ... join=Some("if_end.17")`。

**验证状态**：`gcc.o` 重编 → 重链 → `xgcc --version` 的 `greater_than_spec_func`
argc=0 abort **消失**（store_arg 已执行）；但前进到新的 SIGSEGV（rc=139）：
`do_self_spec` 处理 `%{!mtune=*:%{!mcpu=*:%{!march=*:-mtune=generic}}}` 时 `argbuf`
里是一个空串参数（应为 `-mtune=generic`），`fatal_error` 的 noreturn 尾跳到 0x0。
该嵌套条件 spec 债务是 do_spec_1/handle_braces 平面化路径的又一处语义缺口，
被前几层崩溃层层掩盖，需下一轮单独定位（此次比对确认：前一版 rc=1 二进制在同一
spec 上拿到的是另一份垃圾「Value can't be converted to integer」，即 spec 参数
传递此前已坏，只是这次换了个症状）。
`cargo test --release` 3840 passed / 29 failed / 2 ignored（+1 为新增夹具），无新增失败。

### 2026-11-22：未解析符号 6779 → 9（真因逐条修复）

目标：`xgcc` 链接不再留下 `ld --warn-unresolved-symbols` 的未解析符号。基线为
6779 条 warning / 213 个唯一名；本轮后 13 条 / 9 个唯一名，54/54 driver TU 编译，
libcpp 14 TU 与 libbacktrace 12 TU 也改由 dcc 编译（不再是宿主 g++ 归档）。

**已修根因（每条都有最小复现与回归测试）**

1. **C++ vague 定义无条件发射**：`diagnostic-spec.o` 有 2988 个函数定义（宿主 14），
   头文件里每个 `inline`/模板成员体都在每个 TU 发一份 weak 副本，把 libbackend
   符号（`build1`、`mode_for_size`、`ggc_*`…）拖进链接。新增
   `opt::drop_unused_cxx_vague_defs`：从硬根（used/retain/ctor/dtor/alias/ifunc、
   全局初始化器、文件级 asm、`__cleanup__`）做**不动点**可达性裁剪，只在
   `driver::emit_native_program` 的 C++ 路径调用；内部链接的未引用 `static`
   定义同样裁掉（`tm-preds.h` 的 `lookup_constraint` 一族）。
2. **namespace 类外 `inline`**、**类外成员定义带说明符返回类型**
   （`inline enum E C::f()`）：parser 的 `pending_decl_spec` 只被变量分支消费，
   函数分支丢失 `inline` ⇒ 强 `T`。`parse_free_fn` 入口并入 pending 的
   `is_static`/`is_inline` 后与 g++ 一致（`cgraph_node::optimize_for_size_p`
   变 `W`，未被引用即被裁）。
3. **`__attribute__((alias("…")))` 在 C++ parser 被当噪声丢弃**：`ggc-none.cc`
   的 4 枚别名（`ggc_internal_alloc*`）没有定义。alias/weak 现在经
   `CppDecl::FreeFn/GlobalVar` → `CxxSymbol::alias_target` →
   `native::build_program` 强制补一条 `body:None` 别名声明（链接名走
   `symbol_link_name`，与 1 参 inline 重载区分）。
4. **模板延迟体在 drain 里再次入池后被 `= pool` 覆盖**（`diagnostic-path.cc`
   366 条 lazy-build、0 条定义、43 个跨 TU 未定义）：`build_class_members`
   两个 defer 窗口用闭包保证 Err 也复原；`build_decl_lazy` 保存/恢复
   `defer_pending_bodies`；drain 期间 `draining_deferred_bodies` 关闭延迟判据，
   重新入池的条目并入下一轮（上限 8 轮）。
5. **libcpp/libbacktrace 改用 dcc 编译**：dcc 的扁平 C++ 链接名与宿主 Itanium
   名对不上（`cpp_wcwidth`、`line_maps::*`、`rich_location::*` 等）。新增
   `build_libcpp`/`build_libbacktrace`。两个构建配置例外（不改 GCC 源码）：
   `lex.cc` 用 `-include` 把 `GCC_VERSION` 降到 4000，走上游为老编译器保留的
   `search_line_acc_char` 分支（dcc C++ 前端尚未实现 `vector_size`）；
   `line-map.cc` 补上它不包含的 GCC input.h 两个同名重载声明，让定义侧与
   使用侧算出同一个带签名后缀的名字。
6. **编 libcpp 暴露的 C++ 缺口**：`mutable` 聚合成员在 const 方法里写子字段被
   误拒（`outer_mutable_allows_write`）；同元数成员重载回退按隐式对象
   constness 排序（`get_range(0)` 选非 const 版）；块作用域 typedef 以解析结果
   登记进 `type_names`（`v16qi data, t;` 的「有属性 + 多 declarator」不再落进
   表达式路径）；引用到数组声明符 `T (&r)[N][M]` 支持（`lex.cc` 的
   `cpp_hashnode *(&n_modules)[…]`）。
7. **编 libbacktrace 暴露的 C 缺口**：`const unsigned char *a, *b;` 的基类型 cv
   只作用于第一枚声明符（后续 `&b` 丢 const）；`NULL`（`(void*)0`）到函数指针
   是合法空指针常量转换，不再报 E1205（`(int*)0` 仍报）。
8. **重复函数条目**：sema 懒重放会把同一链接名重建多次（`diagnostic-path.o`
   单个符号 38 条），native 现在按链接名只发一条（保留第一个有体的构建）。

**剩余 9 个唯一名（根因已定位，未修）**

- `attribute_urlifier_get_url_for_quoted_text_PKcmK`：定义在
  `gcc/gcc-attribute-urlifier.cc`（`OBJS-libcommon` 里，历史 TU 清单漏了），
  该 TU 目前撞 `unknown class type: simplifiable_subreg`。
- `host_detect_local_cpu`：`EXTRA_GCC_OBJS = driver-i386.o`，该 TU 撞类外
  转换运算符模板定义 `poly_int<N,C>::operator C () const` 的解析。
- `diagnostic_context_add_sink_*` / `_set_output_format_*`：`opts-diagnostic.cc`
  的 `auto sink = factory.make_sink(...)` 推导出带命名空间前缀的类型名
  （`gcc_diagnostics_output_spec_…`），而 `diagnostic.cc` 的同一成员用
  `unique_ptr` 裸名定义 —— 两 TU 类型名不一致。
- 5 个模板/隐式成员实例（`std::pair<mem_location*, vec_usage>` ctor、
  `widest_int_storage<131072>::ctor_base(const long&)`、`wi::neg<long>`、
  `std::random_access_iterator_tag` ctor、`text_art::styled_string` 拷贝 ctor）：
  定义侧没有发射，或只在定义 TU 发射而使用 TU 需要 weak 副本。
- `diagnostic_text_output_format::print_path`：定义在 `diagnostic-path.cc`，被
  下面的已知缺陷波及。

**已知缺陷（2026-11-23 已修，见文末「懒重放的函数体归属」一节）**：`diagnostic-path.cc`
的 sema 懒重放曾把函数体错配到别的符号。该 `.o` 里 73 个 weak 内联函数的体尺寸
与其它 TU 的同名副本不一致（`pp_prefixing_rule` 从 54B 变 913B，体实际是另一个
函数的清理尾巴）。当时 `build_gcc_with_dcc.sh` 把该目标文件排在链接行最后，让
链接器取其它 TU 的正确副本 —— 这是构建顺序缓解，不是修复；同一机制会错误编译
普通 C++ 输入。

**验证**：`cargo build --release` 通过；`cargo test --release --no-fail-fast`
与空基线一致；`JOBS=6 bash scripts/build_gcc_with_dcc.sh` 54/54、13 条
未解析（9 唯一）、`xgcc --version` 输出 `xgcc (GCC) 15.3.0`。

---

## 2026-11-22 收口轮：未解析符号 9 → 0，xgcc 可运行

上一轮停在「9 个唯一名 + `--version` 靠构建顺序缓解」。这一轮把原因的最后一层
全部修掉，**链接期未解析引用 = 0**，`xgcc --version` rc=0。

**修复面（按真源）**

1. **类布局的惰性重试去重**（sema `build_member_var`）：同一条 `CppDecl::Class`
   会被拉前重试多次，每次重试都 `add_symbol` 一整份 `Field` ⇒
   `build_class_abis` 按 owner 全扫时把同一字段排两遍。实测
   `diagnostic_context` 在 `diagnostic.o` 里 360 → 976 字节（`m_output_sinks`
   0x138 → 0x238），其它 TU 仍是 360 ⇒ `color_init` 越界读 `global_dc+0x238`，
   xgcc 启动 SIGSEGV。现在同名的同类字段复用上一轮的符号。
2. **剪枝的两处不动点**（`opt::drop_unused_cxx_vague_defs`）：
   - 可达性扫描**每个**同名声明，不再只取最后一条（懒重放会留下体不同的副本）；
   - ABI 数据 keep 与代码 keep 一起迭代：只在「第二轮才可达的构造函数」体里
     出现的 `&_ZTV…` 也必须算数。实测 `diagnostic-format-sarif.o` 的
     `diagnostic_text_output_format` ctor 把栈临时地址写进 vptr，链接器正好
     选中这份 weak 副本 ⇒ 启动段错误。
3. **`wi_sub_large`**：`spellcheck.h` 的 `abs((ssize_t)…)` 因实参类型停在拼写
   别名 `Class("ssize_t")` 被 `wi::abs<T>` 模板劫持；`<cstdlib>` 补
   `abs(int/long/long long)`，`arg_binds_directly` 先折 typedef 再比较。
4. **`T()` 值初始化**（`CppExpr::ValueInit`）：`tag()` 不再编成 `tag(0)`，
   消掉 `std_random_access_iterator_tag_ctor_complete`；类目标走零实参
   `build_class_temporary`，标量目标写类型正确的零。
5. **隐式移动构造**（`ensure_implicit_move_ctor`）：`copy ctor = delete` 的类
   （`text_art::styled_string`）要移动时合成 `C&&` 那一半，不再错误地合成
   拷贝构造。
6. **C++ GNU asm**：`CppStmt::Asm`（模板串 / volatile / 命名操作数 / 约束 /
   clobber）经 HIR 落到既有 `InlineAsm`，`constraint_prefers_memory` 仍是
   `"m"` 判据的唯一真源 ⇒ `driver-i386.cc` 可编。
7. **模板类型请求不下钻函数类型**（`[temp.inst]/2`）：不再因为
   `bool (*)(vec<store_fwd_info>, …)` 去实例化 `vec<store_fwd_info>`。
8. **前向类占位规则**：预扫复用后出现定义的符号；本 TU 有完整定义或短名已被
   完整类占用时不登记占位（`json.h` 的 `string`）。
9. **TU 清单**：加入 `config/i386/driver-i386.cc`（`EXTRA_GCC_OBJS`）；
   `gcc-attribute-urlifier.cc` 仍不入列（真实 xgcc 链接行没有它），无人引用的
   `attribute_urlifier` weak vtable 由剪枝整份丢弃。

**验证（2026-11-22 全量轮）**

- `cargo test --release --no-fail-fast`：14 个 test result 全 ok，EXIT=0。
- `JOBS=6 bash scripts/build_gcc_with_dcc.sh`：55/55 TU、失败 0；
  `[链接] 未解析符号 0`；`xgcc --version` 输出三行 banner、rc=0；
  报告末行 `[DONE] 完整 dcc-only gcc 构建达成`。
- xgcc 7 351 376 B（.text 5 507 489 / .data 676 360 / .bss 20 688）。

**已闭合（2026-11-23）**：`diagnostic-path.cc` 的懒重放函数体归属已修 ——
失败体构建留下的析构帧不再被后续函数体收走；`build_gcc_with_dcc.sh` 也移除了
`diagnostic-path.o` 的链接行尾部排序。同一轮还修掉 `insert == INSERT` 被
user-defined conversion 抢进类 `operator==` 的误编译。细节与回归件见文末
「2026-11-23：懒重放的函数体归属与枚举运算符 UDC 收口」。

---

## 2026-11-23：懒重放的函数体归属与枚举运算符 UDC 收口

上一轮列的「仍未闭合」有两层，症状都是 weak 内联体被错编成别的函数的内容：

1. **失败的体构建把析构帧留给下一次构建**（`diagnostic-path.cc` 71 个 weak
   内联体的尺寸与其它 TU 不一致；`pp_prefixing_rule` 实测 391B 而非 36B，
   前面挂着 10 条 `Destroy`）。`build_body` 的 `DtorFrame::Block` 只在正常
   收尾 `pop`；惰性补全在一次体构建失败后继续拉前/重放别的 decl，残留帧被
   后续函数里的 `return` 经 `pending_scope_exit_locals` 收走，于是那个函数的
   体被前置了上一个函数（`print_path_summary_as_text`）的
   `vector<thread_event_printer>` / `ascii_theme` / `unique_ptr` 析构。修法：
   - `Sema::build_body` 拆成失败回卷外壳 + `build_body_inner`：Err 出口按入口
     深度 `truncate` `dtor_frames`，并恢复 `func_temps`；
   - `build_decl_lazy` 的 Err 路径同时回滚 `current_fn_sym` /
     `current_fn_params` / `dtor_frames` / `func_temps`（此前只回滚 scope /
     class / const 位）。
   回归件 `failed_body_build_rolls_back_scope_dtor_frames`：成功体里 `Q q;`
   必须落一条 `Destroy`（防空转），失败体返回 Err 后帧栈深度与临时量槽名单
   都回到入口值。
2. **`insert == INSERT` 被编成类 `operator==`**（`diagnostic-spec.cc` 的
   `hash_table<…nowarn_spec_t…>::find_slot_with_hash` 2709B → 3349B）：
   `try_binary_operator_overload` 只要任一操作数是类/枚举就采纳可行的用户
   候选；`nowarn_spec_t` 有 `nowarn_spec_t(opt_code)` 转换构造与自由
   `operator==`，两个枚举操作数各付一次 user-defined conversion（rank 3）
   也能“可行”，盖过了内建比较，枚举的 `==` 因此变成两次构造 + 一次类比较。
   修法：两侧都不是类时拒绝 rank 3 候选（[over.match.oper]/1：内建运算符
   始终可行且只付标准转换）。回归件
   `enum_comparison_does_not_use_a_class_operator_via_udc`。
   `hash_table::find_slot_with_hash` 的公共实例现在与 `diagnostic-path.o`
   的同名副本同尺寸（`mem_location` 0xa95、`p_c_void` 0xad9）。

**验证（2026-11-23）**：`cargo build --release`；`cargo test --release
--no-fail-fast`（EXIT=0，0 失败）；`JOBS=6 bash scripts/build_gcc_with_dcc.sh`
（链接行不再给 `diagnostic-path.o` 排序）55/55、未解析 0、`xgcc --version`
rc=0、`[DONE] 完整 dcc-only gcc 构建达成`。59 个 .o（55 个 driver TU +
libcpp/libbacktrace）的 weak 符号尺寸审计：只有 8 个名字各差 2 字节，差异
都是非变参调用前多一条无害的 `mov $0,%al`，指令流其余部分逐条相同 ——
不再是「体属于别的函数」。

---

## 2026-11-23：cc1 自举推进 —— configure 的 C++14 探针

`scripts/cc1plus_bootstrap.sh`（`CC=CXX=dcc`）此前停在 `configure` 的 C++14
探针：`unknown class type: __dcc_template_check_void`。探针里两个命名空间各有一枚
`check` 类模板（`cxx11::test_static_assert::check` /
`cxx11::test_double_right_angle_brackets::check`），裸名 `check<void>` 写在后者
里面；`canonical_name` 按 D268「跨命名空间歧义不猜」原样返回裸名，两枚特化都拼成
`__dcc_template_check_void`。

修法：`TemplateRegistry::canonical_name_in_scope` 按**词法命名空间链**由内向外
解析未限定模板名（命中不了再退回 `canonical_name`）。使用点统一到：
- native `instantiate_class_ref`（实例请求 / 收集侧）；
- sema `Template` / `TplMember` 类型转换；
- sema `TplStaticAccess` 与 `static_assert` 常量折叠（`fold_qual_const_node`）。

回归件：`cpp_namespace_same_named_template_resolves_by_scope` +
`tests/fixtures/cpp/namespace_same_named_template.cpp`（与 g++ 逐字节对照）。

结果：`configure` 越过 `check<void>`，停在同一探针的
`cxx11::test_variadic_templates`：`sum<1,2>::value` 报
`undeclared tpl static access: value`（`sum<2>` 空包可折）。下一站见下节。

验证：`cargo test --release --no-fail-fast` 0 失败；
`JOBS=6 bash scripts/build_gcc_with_dcc.sh` 55/55、未解析 0、`[DONE]`。

---

## 2026-11-23：cc1 自举推进 —— 按需派生实例的落位（static constexpr 折叠）

**更正上一节的猜测**：pack 展开实参早已正确并入具体实参表（`sum<2>` 被实例化、
`value` 被折出）。真正的缺陷在**落位**，不在折叠：引用收集器
`collect_template_refs_from_decl` 的 `Class` 臂对**所有**类体清空命名空间链
（源码类体的既有保守口径）。dcc 自己合成的 `__dcc_template_*` 实例类也走了这条
臂 —— 而它的 `InstPoint::ns` 恰恰记录着「这枚实例被管线放进哪个命名空间」，
它没有源码类体那层词法归属，体内请求属于同一层、应当作为兄弟声明留下。

清链的后果：`sum<1,2>` 体内请求的派生实例 `sum<2>` 带着空链落到 TU 顶层
（`namespace n` 节点**之前**），而依赖它的 `sum<1,2>` 在命名空间体内稍后构建。
折 `sum<2>::value` 那一刻只有 `register_classes_deep` 的前置符号、没有成员表，
于是 `undeclared tpl static access: value`。debug 现场：
`emit#2 slot=3 … ns=[] kind=class __dcc_template_n_sum_n2`（修前）→
`ns=[n@3]`（修后），命名空间体成员序 `sum<> / FullSpec / assert / sum<1> /
assert / sum<2> / sum<1,2> / assert`。

修法：`Class` 臂只在**非实例类**时 suspend/resume 命名空间链（判据
`is_instance_class_name`）。落位安全边界不动：`merge_instantiated` 的
`is_named_namespace_at` 仍逐段校验槽位必须是同名命名空间，否则退回顶层；派生
实例与依赖者的先后仍由既有 `push_out` 依赖边 + `emit_order` 决定。

回归件：`cpp_variadic_static_const_fold_dependency_in_namespace` +
`tests/fixtures/cpp/template_variadic_static_const_fold.cpp`（探针里的全部六条
`sum<…>` 断言，与 g++ 逐字节 + 退出码对照）。

结果：`configure` 的 `test_variadic_templates` 整段通过，前进到同一探针的
`cxx11::test_return_type_deduction`：`static_assert(is_same<int,
decltype(f(x))>::value, "")` 判假 —— `decltype` 实参仍是
`DecltypeOf(DeferredDecltype { … resolved: None })`，`is_same<T,T>` 偏特化匹配
不上，主模板 `value = false`。下一站是 **decltype 模板实参的身份展开**。
`cc1`/`cc1plus` 仍未由 dcc 构建。

验证：`cargo test --release --no-fail-fast` EXIT=0、0 失败；`JOBS=6
bash scripts/build_gcc_with_dcc.sh` 55/55、未解析 0、`[DONE]`；
`scripts/check_fixtures.sh` 通过；`configure` 重跑确认停在上述 decltype
断言（不再是 `sum<1,2>`）。

---

## 2026-11-23：cc1 自举推进 —— decltype 模板实参的词法作用域查找

上一节留下的首错：`cxx14::test_return_type_deduction` 的
`static_assert(is_same<int, decltype(f(x))>::value, "")` 判假，实参仍是
`DecltypeOf(DeferredDecltype { … resolved: None })`。

根因不在 decltype 折叠本身，而在**预折趟的签名表口径**：`build_decltype_fn_sigs`
把全 TU 所有命名空间的函数都挂在**裸名**键下。探针里
`cxx11::test_rvalue_references` 的 `answer<1/2/3> f(int& / const int& / int&&)`
与 `cxx14::test_return_type_deduction` 的 `auto f(int&)` 同叫 `f`，候选合成
一个集合；`call_ret_ty` 按实参类型打分时引用形参与值实参逐字不等，五枚候选
全部 0 分 ⇒ 打平 ⇒ 按「歧义不猜」返回 `None`，`decltype(f(x))` 折不出。
`is_same<int, decltype(f(x))>` 于是落主模板（`value = false`），断言判假。
`DCC_D317_DEBUG=1` 现场：`call f sigs=6 args=["int"]` 后紧跟
`unfold decltype(f(x)`。单独编 cxx14 那一段能过（`sigs=1`），删掉 cxx11 的
`test_rvalue_references` 也能过 —— 正是「无关命名空间的同名重载污染候选集」。

修法（[basic.lookup.unqual]/1「内层声明隐藏外层」）：
- `collect_decltype_fn_sigs` 带命名空间前缀递归，每枚签名同时登记**限定名**
  （`cxx14::test_return_type_deduction::f`）与**裸名**（回退路）；
- 新增 `RefSink::fn_sigs_in_scope`：沿 `InstPoint::ns` 由内向外逐层问限定键，
  第一个命中即答案；整条链都没有才退回裸名键。回退路保住类体（链被截断）、
  `inline namespace` 与 `using` 引入的声明的既有能力。
- 链取 `InstPoint::ns` 而不是 `fn_lookup_ns`：后者只在改写走查的函数体里置位，
  预折趟在声明层走查时恒为 `None`。

回归件：`cpp_decltype_template_arg_uses_written_namespace` +
`tests/fixtures/cpp/template_decltype_arg_scope.cpp`（两个命名空间各一组同名
`f` / `g`，`auto` 与 `decltype(auto)` 两条推导都得折对，与 g++ 逐字节对照）。

**里程碑**：GCC `configure` 在 `CC=CXX=dcc` 下**完整通过**（
`/root/gcc-15.3.0/configure --disable-bootstrap --enable-languages=c,c++
--disable-multilib --disable-nls --disable-werror`，CFG_RC=0，
`config.status` → `Makefile`）。下一站是 `make all-gcc`：`cc1`/`cc1plus`
仍未由 dcc 构建，第一批编译错误就是下一批待修能力。

验证：`cargo test --release --no-fail-fast` EXIT=0、0 失败；`JOBS=6
bash scripts/build_gcc_with_dcc.sh` 55/55、未解析 0、`[DONE]`；
`scripts/check_fixtures.sh` 通过。

---

## 2026-11-23：make all-gcc 首轮 —— 支撑组件与五项前端能力

`make -j4 -k all-gcc`（`CC=CXX=dcc`，configure 已通过）首轮 **46 个错误、
`gcc/` 0 个对象**。错误聚在三个支撑组件，修完推进到 libcody/libcpp，
并暴露四项 gcc 主体能力缺口（末尾清单）。

1. **zlib → C 前端：K&R 类型表丢所述 const**。`uLong adler32_z (adler, buf,
   len)` 后跟 `const Bytef *buf;`，旧解析逐层剥 `Ptr` 时只取 `.base`，把
   `Ptr` 内层 `QualType` 的 `const` 丢了 ⇒ 定义与原型冲突（E0007）。
   修法：第一枚声明符直接使用 `parse_type()` 的完整结果；基础层 cv 经
   `parse_ptr_suffix_with_quals` 传给后续声明符。回归件
   `kr_definition_keeps_pointer_const_from_type_table` +
   `tests/fixtures/c/kr_const_ptr.c`，另有反向用例钉住真冲突仍拒绝。
2. **libcpp → C++ 前端：`-O2` 下 glibc 字符串 inline 内建未注入**。
   `<string.h>`/`<strings.h>` 在 `__OPTIMIZE__` 下给出 `extern "C++"` inline
   重载，体内直接调 `__builtin_memchr` / `__builtin_strchr` /
   `__builtin_strrchr` / `__builtin_strstr` / `__builtin_strpbrk` /
   `__builtin_index` / `__builtin_rindex`。这些名字原为 `CAccounting`（只做
   C 返回类型记账，不注入名字）⇒ sema 在 inline 体内报
   `undeclared identifier: __builtin_memchr`（libcpp 全 TU 首错）。
   修法：升为 `Eager` 内建（`const *` 形参同时接纳两个重载），后端把
   `index`/`rindex` 与其它几个一起转发 libc。回归件
   `cpp_o2_glibc_string_inline_builtins`（只钉「-O2 头能编过」；运行期受
   下一条开放缺陷限制）。
3. **libcody configure → 驱动：C++ 可执行输出绕过宿主链接回退**。
   autoconf 的 link+run 探针用 `fopen`/`fclose`；C++ 输入在 `run()` 里先于
   `needs_host_cc_link` 进入 `run_cpp_driver`，于是走内置 ET_EXEC 链接器 ⇒
   `unresolved symbol 'fopen'` ⇒ `cannot run C++ compiled programs`。
   修法：`run_cpp_driver` 开头按同一谓词委托 `run_with_host_link`（显式
   `-fbuiltin-linker`/`-pie`/`-c` 等仍走原路）。回归件
   `cpp_executable_output_links_via_host`。
4. **libcody 构建 → C++ 前端：tag 关键字后的属性序列**。libstdc++
   `<bits/std_function.h:85>` 的 `union [[gnu::may_alias]] _Any_data` 被判成
   elaborated 类型，整条降级 `Opaque`。修法：聚合/类的形状前瞻与解析都跨过
   tag 关键字后的 attribute-specifier-seq（`skip_aggr_head_prefix_at`）。
   回归件 `cpp_attribute_before_aggregate_tag_parses`。
5. **libcody `S2C` → 模板推导：`const char (&)[I]` 从字符串字面量推不出 I**。
   字面量是 `const char[N]` 左值，旧推导给的是 `char *`。三处同修：
   - `infer_call_arg_ty_deduce` 按字面量编码输出 `Array(elem, N+1)`；
   - `collect_bindings` 新增数组臂（依赖边界 `Dep(name)` ← 实参长度绑成
     `NonType`），非引用形参才做数组→指针退化；
   - 括号声明符 `(&s)[I]` 的说明符 cv 落进**元素**（数组/引用都不带顶层
     cv）；sema 把字符串字面量读作左值（HIR `StringLiteral` 与
     `cpp_expr_is_glvalue` 两处）。
   回归件 `cpp_array_reference_param_deduces_from_string_literal`。

**构建期例外**（脚本 `scripts/cc1plus_bootstrap.sh`，`DCC_BOOTSTRAP_STRICT=1`
关闭）：libcpp 的 `lex.cc`/`line-map.cc` 兼容头（与 xgcc 构建同一结论），
libcody 交宿主 g++ 构建（宿主工具库，dcc 匿名 union 成员提升未实现），
libcpp 以 `-O0` 构建（见下条 gnu_inline）。

**本轮新登记的开放缺陷**（未修）：
* GNU `__gnu_inline__`/`extern inline` 的「不发射独立定义」语义缺失。
  glibc 的 `__extern_always_inline` 重载被发成与 libc 同名的弱定义，体内
  `__builtin_memchr` 又转发同名符号 ⇒ **运行期自我递归**（`-O2` 下
  `memchr`/`strchr` 实测 segfault；正确性级缺陷）。
* C++ 匿名 union/struct 的成员提升缺失（libcody `Packet` 的变体 union）。
* 变参函数指针类型 `typedef void (*f)(int, ...)` 的 `...` 未入类型，
  lto-plugin 经其调用报 `too many arguments`。
* 指针→`_Bool` 隐式转换被当成 int-conversion 错误（C11 6.3.1.2 允许任意
  标量转 `_Bool`），lto-plugin 的 glibc `assert` 展开因此硬拒。
* 块作用域 `const char (&r)[N] = "…";` 报 `address of non-addressable
  object`。

### 第 12 轮：`make all-gcc` 进入 `gcc/` 主体

**能力修复**（每个都有回归件或既有夹具覆盖）：
* C 风格 cast 的整数目标按**目标宽度/符号性**归一（`integer_cast_shape` /
  `normalize_int_cast`）—— 修前 `(unsigned long)-1 >> 63` 折成 -1，
  `stdint.m4` 报 `uint64_t or int64_t not found`；typedef 目标先经 sema
  `expand_typedefs_in_const_expr` 折成底层类型。
* `-print-prog-name=ld`（单横线 + `=` 连接）被接受（`gcc/configure` 探针）。
* type-id 的**分组声明符** `T (*)` / `T (*)(params)`（autoconf
  `gcc_AC_CHECK_DECLS` 探针形 `(char *(*)) name`），以及块语句的**无后缀**
  括号指针 `char *(*pfn) = …;`（`pfn` 是 `char **`）。回归件
  `cpp_autoconf_has_decl_probe_parses`。
* `<cstring>` 包含系统 `<string.h>`（全局名字集真源），`<cstdlib>` 补
  `setenv`/`unsetenv` —— configure 的 C++ 探针没有 `HAVE_CONFIG_H`，此前
  `(void) strsignal;` 未声明，把 `HAVE_DECL_*` 60 余项写成 0，随后
  `'strsignal' conflicts with a previous declaration`。
* 块作用域 `static` 对象的 `__dcc_static_<n>` 改成**内部链接**（每 TU 计数器
  同名会 `multiple definition`）；命名空间作用域的 `const`/`constexpr` 对象
  同样是内部链接（`vec.h` 的 `vNULL`）。回归件
  `cpp_static_local_symbols_are_tu_local`、
  `cpp_namespace_const_has_internal_linkage`。
* `if`/`while`/`do`/`switch` 条件接受**逗号表达式**（`genhooks.cc` 的
  `while (fscanf (…), buf[0] = '\0', …)`）。回归件
  `cpp_comma_expression_in_statement_conditions`。
* 纯 `.o` 链接由 `-static-libstdc++` 推出「需要 C++ 运行时」，补
  `-lstdc++ -lm -lgcc_s`。回归件
  `cpp_object_only_link_pulls_cpp_runtime`。

**构建期例外**（新增，`DCC_BOOTSTRAP_STRICT=1` 关闭）：
* gcc 子 configure 用**宿主 g++** 探测（make 仍传 `CC=CXX=dcc`）：dcc 的
  探针失败会把 `#define ssize_t int` 一类后备定义写进 confdefs，毒死其后
  每个包含 `system.h` 的探针。`config.cache` 不得跨编译器复用。
* gcc 的 generator（`build/*.o`）以 `-O0` 构建：dcc `-O1/-O2` 的产物运行期
  SIGSEGV（同一源码 -O0 输出正确）。

**本轮新登记的开放缺陷**：
* dcc `-O1`/`-O2` miscompile：`gengenrtl.cc` 的 `always_void_p` /
  `special_rtx` / `excluded_rtx` 触发
  `regalloc 后置校验命中 … 'address-escaped'`，生成器运行期崩溃
  （正确性级；cc1 自身也用 -O2，最终必须修）。
* 模板类型身份：`pair<uint*, char>` 与 `pair<unsigned*, char>` 被当成不同类
  （`uint` 未归一），引用绑定报 `not a base class of it`。
* `member 'assign' not found`；`OpaqueStmt` 于函数指针数组初始化语句 ——
  这两类是剩余 14 个 generator TU 的首错。

验证：`cargo test --release -j2 --no-fail-fast` EXIT=0、0 失败；
`JOBS=2 bash scripts/build_gcc_with_dcc.sh` 55/55、未解析 0、`[DONE]`；
`scripts/check_fixtures.sh` 通过。

### 第 13 轮：generator 首错前推（5 枚 TU 转绿）

**能力修复**（每一条都有 `/tmp` 最小件或既有夹具覆盖）：

* **表达式位置的 `T (x)` 登记构造模板需求**（`native::TplResolver::expr` 的
  `Call` 支 + `Cast`/`StaticCast` 支）。`poly_uint64 (*offset)` 这类式子没有
  任何形参类型承载「目标类从源类构造」那一问，修前 `select_converting_ctor`
  只看得到 `table=2`（默认/拷贝构造），随后按拷贝构造把源类地址绑到目标类
  引用上（`rtl.h:4613` / `strip_offset_and_add` 首错）。回归件 `/tmp/pif.cpp`
  与 `/tmp/pif2.cpp`（运行期校验转换构造的 `c+7`）。
* **静态初值折叠递归三元式操作数**（`parser::fold_static_init_operands`）。
  `rtl.cc:125` 的 `rtx_code_size[]` 每项是「`RTX_CODE_HWINT_P (ENUM) ? … : …`」，
  分支里的 `sizeof FORMAT`（字符串字面量）修前只在顶层语境被折，选支后已无
  类型可问 ⇒ 整份 TU 报「static initializer … not representable」。
* **静态存储的聚合整体赋值**（`lower_ir::lower_static_storage_store`）。
  修前一律硬拒；后端 `Store` 保留 `Struct`/`Union` 指型后已能走整宽拷贝
  （D126/D580），`genautomata.cc` 的 `transform_time = create_ticker ()` 转绿。
* **函数指针数组声明符 `(*const fns[]) (params)`**（parser
  `try_parse_paren_fnptr_declarator` 与 `is_local_var_decl_start` 的括号分支）。
  括号内的数组后缀套在最外层（数组(指针(函数))），且块作用域 `static` 的
  函数名初值按符号表判定是否可落数据段（`genattrtab.cc:1494`）。
* **字符串字面量的元素类型带 `const`**（`infer_call_arg_ty_deduce` +
  `collect_bindings` 的数组→指针退化）。`make_pair (n, "…")` 因此推出
  `pair<unsigned, const char *>`，与声明处同一实例（`genpreds.cc:1665`）。
* **非 cv 限定 `T&` 的推导保留实参顶层 cv**（`collect_bindings`：绑成
  `Qualified` 而不是整条引用）。`const machine_mode c; add (c)` 不再推成
  `T = machine_mode`；`const T&` 形参照旧（cv 属于形参）。回归件 `/tmp/c3.cpp`。
* **switch 体首个标签之前的声明属于 switch 作用域**（`CppStmt::Switch` 新增
  `prologue`，sema 在进入 switch 作用域前构建并与 switch 包进同一层
  `Compound`）。修前这些语句被并进 `None` 臂（与 `default` 不可区分），后续
  arm 既看不见声明也被当成 default 体执行（`print-rtl.cc:664` 的
  `const char *str;`）。
* **`__extension__ ({ const … })` 进入语句表达式分支**（`at_gnu_stmt_expr`
  的 `CppKw` 表补 `Const`/`Volatile`/`Static`）。修前被当成「花括号初值列表
  作实参」，`const` 落进表达式路径 ⇒ `OpaqueStmt`（libiberty `ASTRDUP`，
  `read-rtl.cc:553`）。
* **`<string>` 替身补 `assign` 一族**（`(const char*, size_t)` 等四形，
  精确参数个数、不写默认实参）。`gensupport.cc:680` 的 `name.assign (ns, len)`
  修前报 `member 'assign' not found`。
* 诊断改进：引用绑定失败的报错带上源/目标类名与函数名
  （`lower_ir::bind_referent_addr`），`sema` 侧同类消息带使用点。

**本轮否决的写法**（已实测，不得重走）：

* `T&` 推导把**整条实参引用**塞给 `T`：`const T&` 随之推出 `T = const X&`，
  `wi::int_traits<WI_BINARY_RESULT (T1, T2)>` 这类依赖 `T` 的别名当场失配
  （`undeclared tpl static access`，rtl.cc 实测）。正确落点是 `Qualified`。
* 前向登记遍把**类体内嵌枚举按短名**登记：TU 内同名嵌套枚举
  （`from_int` / `kind`）全部涌进「唯一短名」兜底，`scalar_mode::from_int`
  这类成员别名反被判歧义（`'from_int' not found in qualified name`）。
* 成员模板需求改用带 cv 的推导口径：特化体的实例名随 `T = const machine_mode`
  漂移，而「声明孪生体」仍按旧名补发 ⇒ 调用点落到未声明的
  `__dcc_tplfn_wi_add_…`。彻底修它要同时改孪生体的命名来源，属下一站。

**本轮转绿**：`rtl`、`genattrtab`、`genautomata`、`genemit`、`genpreds`
（各自 59–74 s，`-O0`，与改前同一量级）。

**仍红（首错已前推到更深一层）**：`genoutput`（`machine_mode &` ← const，
成员模板 `add_object`）、`genrecog`（`alignas (T)` 的 `parameter::type_enum`，
实例类先于包围类发射）、`gensupport`（`cannot convert 'char *' to 'char'`）、
`read-rtl`（`undeclared identifier: begin`）、`print-rtl`
（`'T' not found in qualified name`，`is_a` 实例）、`gentarget-def`
（`unknown type name: nofree_string_hash::value_type`）。

验证：`cargo test --release -j2 --lib`、`--test integration`、
`scripts/check_fixtures.sh` 与 `JOBS=2 scripts/build_gcc_with_dcc.sh` 全绿。

### 第 14 轮：再推三枚 generator TU 转绿（共 8/11）

**能力修复**（每条都有最小件或真实 TU 回归）：

* **`<string>` 补 `find(const char*)` / `find(const char*, size_t)`**
  （`gensupport.cc:884` 的 `line.find ("^")`）。替身此前只有 `find(char)` 与
  `find(const string&)`，重载决议退到 `find(char)`，报
  `cannot convert 'char *' to 'char' in call argument`。
* **`&(++p)` 取址**（`lower_ir::lower_address_of`）。[expr.pre.incr]/1 规定前缀
  `++`/`--` 的结果是**操作数那枚对象**，故 `&(++p)` 与 `&p` 同址；修前落到
  fallback 报 `address of complex expression`（`gensupport.cc:943` 的
  `skip_spaces (&(++templ))`）。先发自增副作用、再按同一操作数取址；只接管
  local / global 操作数（字段 / 下标需把对象地址从自增通道交回，不能重求基址）。
* **range-for 的花括号列表**（`sema::build_range_for`）。[stmt.for]/1.4 的
  `std::initializer_list<T>` 在本后端没有对应的类实体，改为物化一个隐藏的
  `const T[N]` 数组（元素类型取首子句类型，与 `build_expr` 的 `InitList` 臂同一
  口径），begin/end 是 `&__arr[0]` / `&__arr[N]`。子句只 build 一次，交给既有
  的数组初值数据轴 `deliver_data_list_init`。回归件 `/tmp/rf_init.cpp`、
  `/tmp/rf_init2.cpp`（值 / const& / & / break 四形与 g++ 逐值一致）。
  `read-rtl.cc` 的 `for (auto attrs : { codes.attrs, ints.attrs, modes.attrs })`
  因此转绿。
* **继承链上的成员别名**（sema `nested_type_in_class` + `type_name_to_cxx_type`；
  native `member_alias_status`）。`hash_table<Descriptor>` 的
  `typedef typename Descriptor::value_type value_type;` 实例化后落到
  `nofree_string_hash::value_type`，而它声明在
  `pointer_hash<const char>`（`nofree_string_hash` → `string_hash` →
  `pointer_hash`）。两处查找都只看直接类作用域 ⇒ 类型域报
  `unknown type name`、推导域不折别名（`std::move` 的实参类型未知）。
  修法：类型域按 `lookup_in_class` 走基类链；推导域把限定名也接到**实例感知**
  的基类链（`class_and_bases`），规则与裸名分支共用
  `member_alias_in_chain`（含 using 声明、冲突置不可解析、未代入目标跳过）。
* **未代入形参的实例请求不再落位**（native `instantiate_class_ref`）。扫模板定义
  体时 `std::is_trivially_copyable<T>` 这类**形参名**实参被排进实例化队列；
  它没有身份，却把自己的落位上界沿依赖边下传给每个 vec 实例
  （`cap-relax … <= 4094`），把 `vec<parameter::type_enum,…>` 拉到 `parameter`
  之前。判据复用 `mentions_dep_param`（整名 / 限定名首段），与折叠侧同一口径。
* **匿名聚合体成员的访问级别**（parser `member_access_name` 的 `AnonAggr` 臂）。
  公开段里的 `union { … } u;` 在 sema 里合成「嵌套类 + 字段 u」，访问表没有
  键 ⇒ 回落类默认（`class` → private）⇒ 类外访问报
  `'u' is a private member of 'rtx_test'`（genrecog）。
* **基类模板实例里的嵌套类名**（sema `nested_type_in_class` 的注册表臂）。
  `class state : public list_head <decision>` 之后写 `state::range`
  （`range` 是 `list_head<T>` 的嵌套类）—— 实例类的成员只存在于模板注册表，
  符号表没有该作用域 ⇒ `unknown class type: state::range`。沿基类链把
  `实例名::member` 交给 `nested_type_name_through_registry`（D301 改名与 D442
  基类链的同一真源）。

**仍红（首错已前推）**：

* `genrecog`：`alignas argument of member 'm_vecpfx' … unknown class type:
  pending_param` —— 实参是**函数作用域** typedef
  （`genrecog.cc:2666`，`auto_vec <pending_param, 32>`）。收集侧已按别名目标
  发实例，重写侧/`convert_type` 仍按别名拼写算名。尝试过的三条路（请求时展开、
  实例体二次代入、sema 折叠）都会让**身份**与 sema 的常量名不一致（实例不完整
  或运行期段错误），已全部回滚；正确落点要同时统一「实例名 / sema 查找键」两侧，
  属独立站。
* `genoutput`：成员模板 `add_object (const machine_mode&)` 的 `T = const
  machine_mode` 推导。
* `print-rtl`：`is_a` 偏特化体里的 `'T' not found in qualified name`。

**本轮转绿**：`gensupport`、`read-rtl`、`gentarget-def`
（连同第 13 轮的 5 枚，generator 11 枚中已有 8 枚可产出 `.o`）。

### 第 15 轮：genoutput / print-rtl 转绿（共 10/11）

**能力修复**（每条都有最小件 / 版本化夹具）：

* **成员函数模板的实参推导要带 cv**（native `record_member_demand` /
  `record_member_demand_explicit` 的推导输入；template `normalize_args_for_member_call`
  的前缀回退）。可行性口径（`infer_call_arg_ty`）丢顶层 cv，于是
  `template<class T> void add_object (T &)` 对 `const operand_data *` 的成员
  `op_info->mode` 推成 `T = machine_mode`，注入的形参 `machine_mode &` 绑不上
  `const machine_mode` 左值（`binding reference … discards qualifiers`，
  GCC `inchash.h:117` + `genoutput.cc:597`）。[temp.deduct.call]/3 要求 T 吃掉
  实参对象的顶层 cv ⇒ 推导这一圈改用 `infer_call_arg_ty_deduce`，可行性那一圈
  仍用旧口径（两问分开，`D1103` 的同一纪律）。
* **注入特化的 `env.class` 必须是类表键**（native `decl` 的 `MemberFn` 臂）。
  注入的成员函数模板特化按 `D1181` 写**限定名** (`inchash::hash`) 给 sema 的类外
  定义查找，而 `env` 里的类表 (成员名 / 基类链 / 字段 / 别名 / 成员函数) 全按
  **短名**建键 ⇒ 推迟趟里这类成员体上的 D107 守卫与基类链整条落空，裸调用
  `add (&obj, sizeof (T))` 被自由模板推导劫持成 `wi::add<const machine_mode*,
  unsigned long>`（`undeclared identifier`）。走查入口用 `member_host_of`
  折回宿主短名（与注入侧同一个问答，第二个读者，`D619` 的形状件随之更新为 2）。
* **全局对象成员取址 `&g.f`**（native `static_addr_initializer` +
  `static_addr_from_member`）。`&odata_end = &null_operand.next` 是链接期地址
  常量；旧实现只认 `&g` / `&a[i]`，整份 TU 报「static initializer 不可链接期
  表示」。表达式发成以对象**发射链接名**为根的 `ast::Member` 链，每层
  `ast::Type` 取自布局层（`IrLowerer::lower_type`），字段偏移由后端
  `const_eval` 的 Member 臂按布局表算 —— 偏移只有一份真源。只接以具名全局
  对象为根的链（`&p->f` 要读指针值，不是链接期常量）。
* **推导的顶层 cv 只对实参那一层生效**（template `collect_bindings` 拆出
  `collect_bindings_at(..., top)`, 外加 `decay_array_once`）。旧实现每次递归都
  重跑「丢掉实参顶层 cv」，于是 `U *` 对 `const X *` 的内层拿到 `X`，`T` 丢
  const；反之把实参 cv 无条件带下去又会把模式自己的 cv 并进 T。真口诀是
  **差集**（内层 cv = 实参 cv − 模式 cv），且结构分解层不再跑实参层规则。
  数组→指针退化保留在「引用形参 ← 数组实参」那一支（dcc 的
  `make_pair (const T1&, const T2&)` 依赖字符串字面量推成 `const char *`,
  `D317`）。
* **偏特化的 `const T *` 模式看到所指 cv**（template `match_pattern_arg` 的
  `Ptr` 臂）。内层递归改为把 `Pointer::to_cv` 并进所指类型；`is_a_helper<const T *>`
  这一族此前**从不被选中**，退回主模板后实例体里留下未代入的 `T`
  （`'T' not found in qualified name`，`gcc/is-a.h:203`，print-rtl）。
* **成员函数模板的显式特化优先**（native `collect_member_expl_specs` +
  `TemplateRegistry::{register_member_expl_spec, member_explicit_spec_accepts}`）。
  parser 把 `template <> template <> bool H<具体实参>::test (具体形参表)` 剥成
  类外的裸 `MemberFn`（`D281` 的 sema 路）。旧重写器只看类内泛型成员模板并把它
  实例化出来，显式特化被**静默绕过** —— 最小件实测 g++ 0 / dcc 1（静默错值），
  print-rtl 里则是泛型体绑不上 const 实参。现在该 (主模板, 实参表, 成员名) 的
  特化签名接得住调用时，调用点原样交 sema 的类作用域决议。
* **重载可行性要比较模板实参**（template `nondependent_template_args_match`
  的默认实参补齐与 (Template, Template) 否决臂；`call_arg_compatible` 的
  `tpl_view`）。`vec<T>` 与 `vec<T, va_gc>` 是两个类，只比模板名会让
  `debug_helper (vec<T>&)` 恒胜，调用点随后把 `vec<T, va_gc, vl_embed>&` 绑到
  `vec<T, va_heap, vl_ptr>&` 上（`cannot bind non-const lvalue reference`，
  `DEFINE_DEBUG_VEC`，print-rtl）。模式侧补齐默认实参后才能逐位比较。

**仍红**：

* `genrecog`：`alignas argument of member 'm_vecpfx' … unknown class type:
  pending_param` —— 实参是**函数作用域** typedef（`genrecog.cc:2666`，
  `auto_vec <pending_param, 32>`）。收集侧已按别名目标发实例，重写侧 /
  `convert_type` 仍按别名拼写算名。尝试过的三条路（请求时展开、实例体二次
  代入、sema 折叠）都会让**身份**与 sema 的常量名不一致（实例不完整或运行期
  段错误），已全部回滚；正确落点要同时统一「实例名 / sema 查找键」两侧，
  属独立站。

**本轮转绿**：`genoutput`、`print-rtl`（generator 11 枚中 10 枚可产出 `.o`）。
**门禁**：`cargo test --release --lib` 3907 passed；新增 4 枚版本化夹具
（`template_member_fn_const_arg` / `global_addr_of_member_init` /
`template_partial_spec_const_ptr` / `template_overload_template_args`）走
`cpp_gcc_cross_check` 逐字节对照；`scripts/check_fixtures.sh` 全绿。

### 第 16 轮：genrecog 转绿（generator 11/11）

`genrecog` 是上一轮登记为「独立站」的那一枚：函数作用域 typedef 作模板实参
（`gcc/genrecog.cc:2666` 的 `auto_vec <pending_param, 32>`）。它一路推出七道
墙，按出现顺序修完 —— 前一道不修就看不到后一道，所以逐条都附真源：

* **块作用域别名进入模板实参身份**（native `TplEnv::scope_aliases` +
  `TplResolver::stmt` 的 `Typedef` / `LocalVar` / `LocalVarList` /
  `StructuredBinding` 臂）。收集侧（`RefSink::local_aliases`）早就按词法别名把
  实参折成目标类型，重写侧只认 TU / 命名空间级别名 ⇒ 同一枚特化两个身份，
  重写侧那枚 `__dcc_template_auto_vec_pending_param_n32` 的类体落在命名空间
  作用域，报 `alignas argument of member 'm_vecpfx' … unknown class type:
  pending_param`。修法是把折开**做在类型进入 env / AST 的那一刻**（别名表与
  `scopes` 同 push/pop，折开的类型写回声明节点），于是变量类型、实例请求、
  最终 `replace_template_types_in_decls` 三处读到同一份实参 ——
  上一轮试过的「只在请求时展开」「实例体二次代入」「sema 折叠」三条路的
  身份分叉不再存在。
* **推导沿实例化基类找成员运算符**（native `class_lookup_chain`）。成员表按
  **实例类名**建键，而基类子句里的名字是书写形态（`vec<T, va_heap>`）⇒
  `auto_vec<T,N>::operator[]`（定义在基类 `vec` 里）查不到，`&worklist[0] + n`
  推不出类型 ⇒ `std::reverse` 的隐式实参推导整条放弃（`'reverse' not found in
  qualified name`，`genrecog.cc:4105`）。修法是给基类补一条**实例名边**
  （真源 `TplEnv::inst_owner`，D1079），并集姿势，查不到就维持旧行为。
* **限定写的嵌套类走 `qual_path`**（sema `nested_name_is_member_class` +
  `build_stmt` 的 `LocalVar` 臂）。平行通道（D1102）原先只认成员 typedef，
  而 `state::range r (start, end);`（`genrecog.cc:3732`）的 `range` 是嵌套
  **类**：AST 只剩裸末段、属主只在 `qual_path` 里 ⇒ `unknown class type:
  range`。新问答只认类目标（嵌套枚举维持 D31 的「同名不许静默挑中」，别名由
  既有问答先行命中）。
* **结算遍之后重新抽干工作表**（native `instantiate_templates_from_decls` 的
  外层轮次）。构造需求 / 成员模板需求 / 延迟静态成员模板三遍都是「此刻才查到
  候选」才物化，会往工作表里**新塞实例**，而旧写法只抽干一次 ⇒ 新项没人走查，
  体里的模板调用原样漏给 sema（`'move' not found in qualified name`，使用点是
  `insertion_sort` 实例）。现在「抽干 → 结算 → 再抽干」跑到工作表为空。
* **结算遍的锚点用过滤后坐标**（native `apply_deferred_static_member_tpl`）。
  第二遍走查把 `rewritten` 的**原始**下标当 `point.top`，而锚点轴只数非模板
  声明（genrecog 实测 5465 vs 5043）⇒ 越界锚点在 `merge_instantiated` 的
  `*a <= i` 永不成立，实例被兜底追加到**全部源声明之后**、也就在使用点之后
  （`undeclared identifier: __dcc_tplfn_std_reverse_…`）。修法是逐项按
  `live` 计数（与队列初值 / `anchor_of` 同一坐标）。另补 `raise-anchor` 与
  `[ANCHOR]` 两条门控诊断，这一类落位问题不再静默。
* **条件式的公共类型转换**（sema `ternary_result_type` 之后；[expr.cond]/3）。
  公共类型是**类**而另一臂类型不同（枚举值）时，那一臂要按转换构造物化成该类
  临时量；旧写法只让条件式**记账**成类、分支仍是枚举 ⇒ 取址 / 引用绑定在降级
  层断在 `AddressOf(Conditional)` 上。
* **右值取址先物化临时量**（lower_ir `lower_address_of` /
  `lower_object_lvalue_addr`；[dcl.init.ref]/5 + [class.temp]/1）。隐式通道把
  「引用绑到右值」编成 `AddressOf(prvalue)`：`Call` 臂原只认领类调用，其余形状
  （类 prvalue 条件式、标量 `-x`）落 `address of non-addressable object`。
  物化只开在**隐式通道**那条入口上；源码级 `&右值` 仍走 `lower_address_of`
  的硬错兜底（D360 反向件 `&gi ()` / `&gt ()` 必须与 gcc 同侧拒绝），两类
  入口的分界正是「谁在调用 `lower_object_lvalue_addr`」。

**本轮转绿**：`genrecog`（generator 11 枚中 **11/11** 可产出 `.o`）。
**门禁**：`cargo test --release --lib` 3907 passed / `--test integration` 1755 passed /
`scripts/check_fixtures.sh` 全绿；新增 2 枚版本化夹具
（`template_arg_function_scope_typedef` / `conditional_class_enum_ref_binding`）
走 `cpp_gcc_cross_check` 双编译器对照。

### 第 17 轮：genmatch 转绿（余下 generator TU 全部可产出 `.o`）

`gcc/genmatch.cc` 是本批最后一只红 TU。它在同一条链上留下五处独立缺陷：

* **继承来的成员 typedef 参与类型身份**（template `fold_arg` 的 `TplMember` /
  `Class` 两臂）。`nofree_string_hash` 自己没有 `value_type`，它来自
  `string_hash : pointer_hash<const char>`；`TplMember` 头段是**普通类**时
  `resolve_type_chain` 必然落空，旧实现于是把
  `std::pair<T::value_type,int>` 与 `std::pair<const char*,int>` 当成两枚实体
  （`invalid initialization of reference of type … from expression of type …`）。
  两臂都补 `find_plain_class_alias` 这一格（与 `nested_type_name_through_registry`
  的 D442c 同一座查表）。
* **成员类型的完整性落到链尾终态**（采集端 `TplMember` 臂 + `RefItem::member_tail`
  + 工作项结算处的 `resolve_type_chain`）。字段写成成员别名时类型树是
  `TplMember{simple_hashmap_traits<…>, tail=[key_type]}`：只请求头段实例时，
  链尾真正指向的 `std::pair<…>` 既不入表也没有落位边，而
  `__has_trivial_destructor (hash_entry)` 会递归检查字段 ⇒
  `type trait requires a complete type: … is incomplete`。链尾随请求一起走，
  头段实例建好后由注册表解析，终态类型按 `Need::Complete` 再采集一遍。
* **块作用域的具名枚举 / 局部聚合里的嵌套类型**（parser）。
  `parse_enum_decl` 自己吃掉定义收尾的 `;`，于是 `parse_local_inline_aggr_def`
  里那句「peek 是 `;` 才置 `aggr_def_terminated_by_semi`」永远不成立 ——
  `enum E { … };`（无声明符）被当成还有声明符，撞下一条语句报 Unexpected；
  改用类作用域 enum 路径的同一枚前瞻 `scan_name_after_aggr_body`。局部聚合的
  提升守卫此前拒绝嵌套类型，而嵌套名登记在包围类作用域下（不产生顶层重名），
  现在收 `CppDecl::Class` / `Enum` / `AnonAggr`（`genmatch.cc` 的
  `union { enum arg_kind m_kind; …; struct { int *p; unsigned len; } m_Z; }
  args[DIAG_ARGMAX];`）。
* **形参可行性要透过「引用的指针」看类族**（template `call_arg_compatible`
  的 `record`）。`vec<T*>::operator[]` 返回 `T*&`，旧实现把
  `Reference{Pointer{T}}` 判成「不可比」⇒ 整条放行，`is_a <expr *> (e->ops[0])`
  选中 machmode 的 `is_a (machine_mode)`，实例体里的 `T::includes_p` 拿指针去
  限定名查找（`'T' not found in qualified name`）。引用层现在逐跳剥尽，指针
  仍只认一层。
* **未限定成员查找与类限定成员模板调用沿基类链**（`TplEnv::lookup` 的
  `field_of` 兜底；`fn_call_site` 支 (b) 的 `member_template_qname` 兜底）。
  `dt_operand::get_name` 体里的 `parent` 是基类 `dt_node` 的字段，推不出类型
  就等于把 `as_a` 的候选筛选整体放行；`sinfo_hashmap_traits::is_empty` 声明并
  类外定义在基类 `simple_hashmap_traits<…>` 里，按直接限定名查注册表恒空 ⇒
  `'is_empty' not found in qualified name`。

另修一处由第 16 轮引入的**过宽分支**：工作项结算里「摊平实例名补落位边」只按
前缀判形，会把实例类的**成员类模板**（`{实例}::Box`，仍可实例化）一并吞掉，
D616 的 `tr<int>::Box<4>::got` 因此丢请求（`undeclared tpl static access: got`）。
现在「注册表里确有同名模板」时不走该分支。

**本轮转绿**：`genmatch`（余下 generator 批次 24 只中 22 只此前已 PASS；
`genversion` 需要 Makefile 提供的 `BASEVER`/`DATESTAMP`/`DEVPHASE`/`REVISION`/
`PKGVERSION`/`BUGURL` 宏，带上后同样产出 `.o`）。`/tmp/genmatch.o` 2,230,640
字节、80 个强 `T` 符号（含 `main`）。

**门禁**：`cargo test --release --lib` 3907 passed / `--test integration` 1755 passed /
`scripts/check_fixtures.sh` 全绿；新增 3 枚夹具
（`local_enum_anonymous_union` / `inherited_member_typedef_identity` /
`inherited_static_member_template`）走 `cpp_gcc_cross_check` 双编译器逐值对照。

**遗留观察（已修，见「第 18 轮（续 4）」）**：类模板体内以 `sizeof (嵌套类)` 初始化
`static const int` 时，dcc 会折出一个**非确定值**
（`template <class K,…> struct m { typedef … K; struct e { K k; int v; };
static const int sz = (int) sizeof (e); };` 实测 g++ `16`、dcc 每次不同）。
这是静默错值，不属本轮任何一处根因，单列待修。

### 第 18 轮：cc1 全链路第一站（C 前端 `c/c-lang.cc` 转绿）

链路枚举（`gcc/c/Make-lang.in` 的 `cc1` 规则）：`C_OBJS`（`c/*.cc` 11 只 +
`c-family/stub-objc.o`）+ `C_COMMON_OBJS`（20 只）+ `C_TARGET_OBJS`（`i386-c.o`、
`glibc-c.o`）+ `attribs.o`，再加 `cc1-checksum.o` 与 `BACKEND`（`libbackend.a`）。
本机 host build 的 `libbackend.a` 是 thin 归档、后端 `.o` 已被清理，因此**链接**这一步
本轮不跑；先逐只把前端 TU 交给 dcc。脚本：`.work_tmp/cc1_frontend/build_frontend.sh`
（`-std=gnu++14 -DIN_GCC_FRONTEND -DIN_GCC -DHAVE_CONFIG_H` + Makefile 的 `-I` 集）。

`c/c-lang.cc`（首只 TU）留下七处独立缺陷，全部本轮闭合：

* **类成员的「具名类型 + 后置 cv」**（parser `parse_member_decl` 的 Ident 分发）。
  `ENUM_BITFIELD(rid) const rid : 16;` 在 C++ 下展开成
  `enum rid const rid : 16;`，分发器见到「第二 token 是关键字」一律
  `Unsupported("class member")` ⇒ 整条成员降级 Opaque ⇒ sema 硬错。类型解析器本来
  就认后置 cv（`finish_type_layers`），缺的只是分发口；改派 `parse_member_decl_qualified`
  （「先按 `parse_mangle_type` 吞类型、再据后续 token 判函数/函数指针/变量」的唯一入口）。
* **`extern` 对象声明不要求完整类型**（sema `GlobalVar` 臂，[basic.def]/2）。
  `extern const struct scoped_attribute_specs c_common_gnu_attribute_table;` 写在
  `attribs.h` 的完整定义之前，旧实现无条件 `require_complete_type` ⇒
  `invalid use of incomplete type`。只在「定义」（非 `extern` 或带初值）时查完整性。
* **数组元素的顶层 cv 进类型身份**（parser `InitDeclarator::full_ty`，[dcl.array]/1）。
  `const T a[4]` 的元素是 `const T`，`int *const a[4]` 的元素是 `int *const`；旧实现
  把这一位只留在对象的 `is_const` 旗标里，模板实参推导与类型身份看到的是去 cv 的元素。
* **引用到数组时元素 cv 的过桥**（sema `convert_type` 的 Reference/RvalueReference 臂）。
  `CxxType::Array` 不承载元素 cv，于是 `T (&)[N]` 的 `to_cv` 恒 NONE，D534 的
  `ref_bind_cv_error` 把 `const T *const[4]` 绑 `T (&)[4]` 的合法情形判成
  `discards qualifiers`。引用数组时把元素 cv 并进引用的 `to_cv`（与 `object_top_cv`
  读数组对象声明 cv 同一口径）。
* **elaborated tag 进实例名**（template `type_key` 的 `Class` 臂，[temp.type]/1）。
  `array_slice<const struct S *const>` 的实例名被铸成 `…_struct S`（含空格），
  与 `fold_arg`（已剥 tag）登记的那一枚算出两个名字：字段停在 sema 前向登记的空壳，
  构造候选集为空 ⇒ `no matching function for call to …`。`type_key` 按
  `elaborated_tag_name` 归一（`struct T`/`T` 同一身份）。
* **递归防护键与身份归一冲突**（sema `convert_type`）。`type_key` 归一后，
  `struct X → X` 的**合法降级**与自递归同键，被防护直接拒绝 ⇒ 前向不完整类。
  防护键对 elaborated `Class` 保留原拼写（`elab:` 前缀），其余形状仍用同一份身份真源。
* **聚合初始化的子句→字段构造需求**（native `ensure_ctor_for_init`，
  [dcl.init.aggr]/2）。`struct lang_hooks lang_hooks = { …, c_objc_attribute_table, … }`
  里字段 `array_slice<const struct scoped_attribute_specs *const> attribute_table`
  由 4 元数组构造；需求收集此前只问聚合类自己（聚合无用户构造 ⇒ 候选为空）就停，
  字段那枚构造模板永远等不到物化。新增一圈：聚合目标（无用户声明构造）按字段声明序
  把子句逐格递归交回同一座 `ensure_ctor_for_init`（类体在改写后的声明流里按名查，
  elaborated tag 归一后再查）。

两处顺带回归（同一批改动暴露、同轮修）：`collect_byval_class_names` 要穿过
`Qualified`（`const struct S {…} a[4]` 的内联定义仍按值触发前置构建）；
`const_init_elems` 要剥元素 `Qualified`（`constexpr char msg[]` 的内容表仍可登记，
否则 `static_assert` 退化成「不可求值」警告）。

**本轮转绿**：`c/c-lang.o`（30,736 字节、12 个强 `T` 符号、无 `.comment`）。
其余 32 只前端 TU 尚未逐个复测。

**门禁**：`cargo test --release --lib` 3907 passed / `--test integration` 1760 passed /
`scripts/check_fixtures.sh` 全绿；新增 2 枚夹具
（`cc1_enum_bitfield_const_member` / `cc1_array_slice_const_aggregate`）走
`cpp_gcc_cross_check` 双编译器逐值对照。

**遗留**（已修一）：类模板体内 `static const int sz = (int) sizeof (嵌套类)` 的
非确定折叠值在「第 18 轮（续 4）」闭合；cc1 的链接还缺 host 后端目标文件。

### 第 18 轮（续 1）：c-convert 首错

**症状**：`c/c-convert.cc` 的首错为
`error[E0500]: … invalid conversion from 'char *' to 'tree_node *' in call argument
(使用点: canonicalize_attr_name)`。同一错误在 headers-only 探针（`config.h` /
`system.h` / `coretypes.h` / `tree.h` / `attribs.h` / `langhooks.h` /
`langhooks-def.h`）上秒级复现。

**根因**：`gcc/attribs.h:142-168` 是**同名两枚**——
`template <typename T> bool canonicalize_attr_name (const char *&s, T &l)` 与
`tree canonicalize_attr_name (tree)`。调用点 `canonicalize_attr_name (s, l)`
（2 实参）的模板推导其实**成功**（`DCC_TPL_DEBUG` 打出
`args=[r_p_c_char,r_ulong]`），但随后 native 的 `plain_overload_not_worse`
（`src/cpp/native.rs`）在「同名非模板重载全部与本调用不同元数」时答 true
（判不出 ⇒ 交回 sema）。sema 只看得见那枚 1 形参的非模板符号，于是按它报转换 /
元数错误。按 [over.match.viable]/1，普通候选对本次调用**不可行**（实参多于形参
且无 C 省略号吸收），推导成功的模板就该胜出。

**修法**：`plain_overload_not_worse` 在 `same_arity == 0` 时不再一律答「判不出」，
而是逐条检查普通签名能否吸收这组实参：实参少于形参（尾部可能带默认实参，判不出）
或形参表尾是 `Ellipsis`（C 可变参）时仍答 true；两者都不成立 ⇒ 这一族确定不可行，
答 false，让模板实例化继续。

**验证**：最小复现（模板 `f (const char *&, T &)` + 非模板 `f (Tree)`）在
`-std=gnu++14` 下与 g++ 逐值一致；headers-only 探针不再报该首错（推进到
`get_identifier_with_length` 未声明——该探针缺 `stringpool.h`，g++ 同样拒绝，
两编译器口径一致）；`c/c-convert.cc` 越过本错，下一个独立首错为
`case label must be an integer constant expression`。门禁：lib 3907 passed /
integration 1761 passed / fixtures 全绿（scanned=151、fixtures=1252）；新增夹具
`cc1_same_name_template_arity`（`cpp_gcc_cross_check` 双编译器逐值对照）。

### 第 18 轮（续 2）：枚举初值里的 typedef 转型

**症状**：`c/c-convert.cc` 越过上一错后先打出一条非阻断诊断
`[enum] initializer of 'TDF_ERROR' is not an integer constant expression:
( ( uint32_t ) 1 << 30 )`（`gcc/dumpfile.h:204`），随后首个硬错仍是
`case label must be an integer constant expression`。最小复现（`-std=gnu++14`）：

```cpp
typedef unsigned int uint32_t;
enum E { A = ((uint32_t)1 << 30), B = ((unsigned int)1 << 30) };
int main () { return A == B && A == (int)0x40000000 ? 0 : 1; }
```

g++ 退出 0；dcc 修前**编译成功但退出 1** —— `A` 退回“下一个值”，是静默错值
（`B` 内建转型正常）。

**根因**（两层，缺一不可）：

1. **parser 的常量折叠不认识 typedef 转型目标**。`fold_enum_init_text` 把初值
   文本重解析成 `CppExpr` 后走唯一折叠入口 `fold_int_const_expr`，其 Cast 臂只问
   `cpp_const_eval::integer_cast_shape(ty)`；`uint32_t` 在类型叶子处是
   `Class("uint32_t")`（`expand_alias_type` 只展开**别名模板**），于是折不出
   `[conv.integral]/2` 需要的宽度/符号性，整条初值放弃。
2. **typedef 目标表没有跨 `extern "C"` 子解析器回灌**。glibc 的
   `typedef unsigned int __uint32_t;` 写在 `bits/types.h` 的
   `extern "C" { … }` 里，由子解析器登记；既有 `absorb_fold_tables` 只并回
   `type_names`/`int_consts`/`const_arrays`/`global_obj_tys`，目标的**类型信息**丢失，
   块外的 `typedef __uint32_t uint32_t;` 只剩一层 `Class("__uint32_t")`。

**修法**：parser 新增 `typedef_targets: HashMap<String, Option<MangleType>>`，
在四处 typedef 声明点（`parse_typedef_decl`、`typedef struct/enum`、
`typedef __typeof__`、作用域内 `using X = T`）登记目标类型；函数体内
（`fn_body_depth > 0`）不登记，防止局部 typedef 遮蔽全局别名造成错值；同名不同
目标记 `None`（歧义 ⇒ 折不出，不猜）。`fold_int_const_expr` 的 Cast 臂先用
`resolve_typedef_cast_target` 把目标里的 typedef 名折成底层类型，再交给既有
`integer_cast_shape`/`normalize_int_cast` —— **不新增求值器**。`absorb_fold_tables`
把子解析器的 `typedef_targets` 一并回灌（含子解析器已判歧义的名字），与
`type_names` 同一处收口。新增注释均用中文写明 [dcl.typedef]/1 与
“与 sema 的 `expand_typedefs_in_const_expr` 同一条规则”。

**验证**：三类最小复现（`(uint32_t)1 << 30`、`(u32)-1 >> 1`、`(u8)300`）与 g++
逐值一致，`A == B` 成立；`c/c-convert.cc` 的 `TDF_ERROR` 诊断消失，首个独立硬错
推进为 `case label must be an integer constant expression`。经 `DCC_ENUM_DEBUG`
临时探针定位到该错**不是** `case TDF_ERROR`（TU 里没有这个名字），而是
`attribs.h:387` 的 `case mode_chars[access_none]:`：`class attr_access` 的
`static constexpr char mode_chars[5]` 以枚举量下标，sema 的 `fold_int_const`
→ `eval_cpp_const` 没有对象模型（parser 侧的 `eval_with_const_objects` 才有），
留给下一站。门禁：lib 3907 passed / integration 1762 passed / fixtures 全绿
（scanned=151、fixtures=1253）；新增夹具 `cc1_enum_typedef_cast`
（`cpp_gcc_cross_check`，覆盖 extern "C" 内的 `__uint32_t`、typedef 链、
无符号右移与 `case` 标签）。

**遗留**：`register_enum` 折不出时仍把 `next_val` 写进 `enum_constant_values`
（本轮修法让该枚举不再走到这一支，但“失败也登记值”仍是静默错值通道，
未在本题范围改动）；`mode_chars[access_none]` 的 case 折叠缺口待下一站。

### 第 18 轮（续 3）：case 标签里的类静态 constexpr 数组元素

**症状**：`c/c-convert.cc` 的硬错
`case label must be an integer constant expression`，出处是
`gcc/attribs.h:387` 的 `case mode_chars[access_none]:`。最小复现（`-std=gnu++14`）：

```cpp
struct A {
  enum mode { n0, n1 };
  static constexpr char chars[2] = { 'x', 'y' };
  static int f (char c) { switch (c) { case chars[n0]: return 0;
                                       case chars[n1]: return 1; } return 2; }
};
int main () { return A::f ('y') == 1 && A::f ('x') == 0 ? 0 : 1; }
```

g++ 退出 0；dcc 修前编译报上述硬错。真实源码里的 `from_mode_char` 更严一层：
它是**类外定义**（`inline access_mode attr_access::from_mode_char (char c)`），
裸名 `mode_chars` 走的是成员函数体里的类作用域查找。

**根因**（两层，缺一不可）：

1. **数组内容表只登记全局对象**。parser 的 `const_arrays` 由
   `finish_global_var` 在顶层/局部 `const` 数组处登记；类作用域里
   `static constexpr char mode_chars[5] = {…}` 是 `CppDecl::MemberVar`，从来没
   进过这张表（`parse_member_decl_with_class` 只登记**标量**静态常量的值），
   于是 `chars[n0]` 的下标求值找不到名为 `chars` 的对象。
2. **类外成员函数体没有类作用域**。`parse_member_decl_with_class` 在解析**类体
   内**的成员声明期间会设 `class_const_scope`，而 `out_of_class_member_from_parts`
   解析类外定义时没有设 —— 即便数组按 `Class::name` 登记，裸名也配不上。

**修法**（全部复用既有折叠真源，不新增求值器）：

* `parse_member_decl_with_class` 在既有“标量静态常量”登记之后，对
  `is_static` + `MangleType::Array` + 带初值的 `MemberVar` 调
  `const_init_elems`（与全局 const 数组同一入口、同一元素类型判据），键带类名
  （`Class::name`），内容不一致仍走 `record_const_array` 的“冲突即作废”。
  [class.static.data]/5：C++14 里带类内初值的静态数据成员只能是 `const`
  整型/`constexpr`，所以这条登记与全局 const 数组是同一语义。
* `eval_with_const_objects` 在 `class_const_scope` 有效时，把本类登记的表项按
  前缀剥成裸名别名（裸名已存在时让位，与 `Ident` 臂的“先全局后本类”同序）。
  下标/指针算术仍只有 `eval_cpp_const_with_objects` 一份实现。
* `out_of_class_member_from_parts` 解析普通成员函数体期间按
  `parse_member_decl_with_class` 的同一手法设/还原 `class_const_scope`
  （[basic.lookup.unqual]/8：成员函数体的非限定查找包含类作用域）。

**验证**：三形最小复现（类内 inline 定义、类外定义、类外定义 + 类内 inline
两条通道并存）与 g++ 逐值一致；`c/c-convert.cc` 本轮**整只 TU 转绿**
（`c_c-convert.o` 85,592 字节，rc=0，日志无 error）。门禁：lib 3907 passed
（2 ignored）/ integration 1763 passed（6 ignored）/ fixtures 全绿
（scanned=151、fixtures=1254）；新增夹具 `cc1_constexpr_array_case`
（`cpp_gcc_cross_check`，覆盖 `attribs.h` 的类外定义形与类内 inline 形）。

**遗留**：限定名下标形 `A::chars[A::n0]` 仍折不出（`eval_cpp_const_with_objects`
没有 `QualifiedAccess` 的对象解析），GCC 源码不使用该拼写，未在本题范围改动；
`register_enum` 折不出仍登记 `next_val` 的通道同上站。

### 第 18 轮（续 4）：类模板内 sizeof(嵌套类) 的静态常量

**症状**（第 18 轮开篇登记的静默错值，本轮闭合）：

```cpp
template <class K, class V> struct m {
  typedef K key_type;
  struct e { K k; V v; };
  static const int sz = (int) sizeof (e);
};
int main () { printf ("%d\n", m<char, int>::sz); return 0; }
```

g++ 编出 `8`；dcc 每次运行打印**不同的垃圾值**（实测三跑 `1969024536` /
`-1259717096` / `1651052056`）。非模板形同理：

```cpp
struct M { struct e { char k; int v; }; static const int sz = (int) sizeof (e); };
```

**根因**（`Sema::build_class_members` 的遍序）：

1. 第 1 遍（数据成员登记）就折 `static const` 初值。`DCC_D196_DEBUG` 实测
   `class=__dcc_template_m_char_int field=sz
   init=Cast(Int, Sizeof(Type(Class("__dcc_template_m_char_int_e")))) => None
   missing=false`。
2. 嵌套类 `e` 原本只在第 3 遍构建（第 0 遍只抬「被非静态字段**按值引用**」的
   嵌套类，`byval_refd`），此刻 `fold_sizeof_type` → `size_of_cxx_with_layout`
   → `require_complete_type` 必然失败。
3. `fold_int_const_qual_at` 的 `missing_dep` 只对**限定常量形状**置位
   （`is_qual_const_shape`），`sizeof` 折不出时它是 `false` ⇒ 既不写
   `static_const_values`、也不进 `pending_static_const_folds`。
4. 使用点因此落到 `HirExprKind::Global`（`Field` + `is_static`，没有链接名），
   lower 期按栈局部读，读到从未分配的槽。

**修法**（只改前置构建，不新增求值路径）：

* 新增 `Sema::collect_init_type_operand_class_names`：在一个初值表达式里收集
  **类型操作数**上的类名 —— `sizeof`/`alignof(Type)`、`Cast`/`static_cast`/
  `const_cast`/`reinterpret_cast`/`dynamic_cast`、`T()` 值初始化、类型谓词与
  `offsetof`。子树遍历复用 `CppExpr::sub_exprs_mut` 这唯一一份穷尽表（克隆一次
  后按 `&mut` 递归），不另抄变体表；收集面与既有
  `expand_typedefs_in_const_expr` 的类型操作数同一条。
* `build_class_members` 第 0 遍新增一段「0a」：按**成员声明序**维护已出现的
  嵌套类定义，遇到带初值的静态数据成员就把它的类型操作数类名与**更早**的嵌套
  类求交，命中的成员下标进 `static_operand_refd`，与 `byval_refd` 同一窗口
  （`defer_pending_bodies=true`）提前构建 —— 布局与声明在此完成，成员体仍延后
  （D1186 的 complete-class context 不受影响）。
* 初值里的类型操作数写成本类成员别名时（`typedef e alias; sizeof (alias)`），
  候选名同样过 `close_over_member_aliases(&alias_any, …)`，与第 0/0b 遍同一条
  别名闭合规则。
* **不抬声明在静态成员之后的嵌套类**：`[class.mem]/6` 的 complete-class
  context 不含静态数据成员初值，g++ 在该处直接拒绝（`error: 'e' was not
  declared in this scope`）。

**验证**：模板 `m<char,int>::sz` = `8`、`m<long,int>::sz` = `16`，非模板
`M::sz` = `8`，均与 g++ 逐值一致；各编译三次输出恒定，确定性成立。`c/c-lang.cc`
与 `c/c-convert.cc` 的既有绿不受影响（本轮不重测其余 TU）。门禁：lib 3907
passed（2 ignored）/ integration 1764 passed（6 ignored）/ fixtures 全绿
（scanned=151、fixtures=1255）；新增夹具 `cc1_sizeof_nested_static_const`
（`cpp_gcc_cross_check`，覆盖模板形 char/int 与 long/int、非模板形、普通静态
常量对照列、运行期 `sizeof` 对象对照列）。

**遗留（边界）**：声明在静态成员**之后**的嵌套类仍不抬（与 g++ 的合法边界一致），
但 dcc 这时不报错而按表达式形 `sizeof (e)` 静默收下（g++ 拒绝），差异只在非法
程序上；「静态 const 无折叠值即硬诊断」的安全网本轮**未加**，理由是
`static const int x;` + 类外定义的合法写法也走同一读数点，误报风险高于收益，
留作下一轮单独评估。上一轮登记的「类模板内 `sizeof (嵌套类)` 静态常量非确定
值」至此闭合。

### 第 18 轮（续 5）：数组元素 cv 进入 CxxType

**背景**：第 18 轮开篇把「数组元素的顶层 cv」落在 parser 的 `InitDeclarator::full_ty`
（[dcl.array]/1），但语义层 `CxxType::Array(Box<CxxType>, Option<usize>)` 只带元素
类型与边界 —— `convert_type_inner` 的 `MangleType::Qualified { to, .. } => …` 臂把
这一位**如实丢掉**。于是 `const int (*)[3]` 与 `int (*)[3]`、`const char *const[4]`
与 `const char *[4]` 在类型身份上是同一个值；引用到数组时只能靠
`convert_type` 的 Reference 臂把元素 cv 借并进 `to_cv` 的临时过桥补救
（D534 那一站），指针到数组没有这条桥，`denoted_object_cv` / 赋值只读检查
都读不到 const。

**类型模型（S1）**：`Array` 改成具名变体

```rust
Array { cv: CvBits, to: Box<CxxType>, len: Option<usize> }
```

`cv` = **本层元素**的顶层 cv（[dcl.array]/1: `const T a[4]` 的元素是 `const T`,
`int *const a[4]` 的元素是 `int *const`）；数组类型自身没有顶层 cv，多维数组的
每一层各带自己那一层元素的 cv（`const int a[2][3]` 只有内层 `cv = CONST`）。
新增构造器 `CxxType::array(to, len)`（cv NONE）与 `CxxType::array_cv(cv, to, len)`，
与既有 `ptr_cv` / `lref_cv` 同形。`cv` 只进**类型身份**，布局 (size/align) 不看它。

**过桥**：`convert_type_inner` 的 `MangleType::Array` / `ArrayDyn` 臂把**本层**元素的
`Qualified{cv}`（或直接别名体的 cv，`alias_referent_cv`）搬进 `cv`，不再丢弃；
内层数组由递归的 Array 臂各自承载。Reference / RvalueReference 臂改为读
`Array.cv`（`Sema::array_element_cv` 一直剥到最内层），旧的
`mangle_array_element_cv` 删除（无死代码）。反向桥
`mangle_of_cxx_type` / `cxx_type_to_mangle` 只在 cv 非 NONE 时把元素重新包成
`MangleType::Qualified`，cv NONE 的键与编码逐字不变。

**消费点（S2）**：
* `denoted_object_cv`：指针/引用的所指是数组时并上 `Array.cv` —— `const int (*p)[3]`
  的 `to_cv` 是 NONE，但 `*p` / `p[i][j]` 的元素是 const。
* `ref_bind_cv_error`：目标数组引用的 cv = `to_cv ∪ array_element_cv`（过桥仍在，
  S3 保留）；数组引用绑定不再依赖调用方是否走过桥。
* `decayed_array_ptr_ty`：退化那一层的 cv 取**本层** `Array.cv`；数组类型里
  没有任何 cv 层时才回落到 `object_top_cv(src)`（旧形状的符号旗标）。这一条是
  本轮实测出来的必要区分：`const int grid[2][3]` 的元素 cv 在内层，外层 cv 是
  NONE，若再把符号上的声明 cv 并进外层指针，就会把 const 抬到 `int (*)[3]` 上，
  让 `const int (*p)[3] = grid;` 假拒。
* `decay_argument_type` / `auto_deduce_ptr_ty`：数组退化出的指针带上元素 cv。
* `CxxType::is_volatile`：读本层 `cv`（再递归内层数组）—— `volatile int a[2][3]`
  的 volatile 载入/存储此前只有符号旗标，类型层读不到。
* `rank_param_arg` 的数组退化臂 (`op_arg_rank`)：比较元素类型时同时要求
  目标 `to_cv` 覆盖源元素 cv（[conv.qual]/4，只许加不许剥）。
* 身份判据：`extern_entity_ty_matches`（[basic.link]/4）与
  `global_var_redeclaration` 的不完整数组补齐都比 `cv`；`type_sig` 的数组臂
  在 `A<n>_` 之后写 cv 码（`const int[4]` = `A4_Ki`），与 Pointer 臂同一份
  `CvBits::sig_suffix` 真源。
* 布局：`abi_layout` 的 size/align、`lower_type` 的 `Type::Array` 都只看元素与
  边界，刻意不读 `cv`。

**parser 的一处同源缺口**（本轮实测暴露）：两条「括号声明符」探针不经过
`InitDeclarator::full_ty`，把说明符 cv 丢了 —— 局部变量 `const int (*p)[3]`
（`try_parse_paren_fnptr_declarator`）与形参 `const int (*p)[3]`
（`parse_param_list` 的函数指针括号臂）都组装成 `Pointer(Array(Int, 3))`。
修法是在套 `[N]` 之前把说明符 cv 落进基础类型（[dcl.array]/1 同一口径），
形参那一支只在 `[` 后缀确实存在时使用限定后的基类型，函数指针的返回类型
口径不变。

**验证**：三枚新夹具走 `cpp_gcc_cross_check` 双编译器逐值对照：
`cc1_array_element_cv_pointer`（`const T (*p)[N]` 初始化/传参/`const T (&)[N]`
绑定 + sizeof 矩阵）、`cc1_array_const_pointer_elements`（`const char *const a[]`
退化到 `const char *const *`）、`cc1_array_const_2d`（`const char a[2][3]` 的
逐层元素 cv、按行绑定、sizeof）。负向面在 `src/cpp/sema.rs` 单测
`cc1_array_element_cv_blocks_write_through_pointer_to_array`：`p[0][0] = 9`
必须报 `read-only`（g++ 同句 `assignment of read-only location`）。正向上还
手工核对了 `sizeof`/绑定矩阵（数组对象、所指行、元素、引用绑定与重载选择），
dcc 与 g++ 逐值一致。

**门禁**：`cargo test --release --lib` 3908 passed（2 ignored）/
`--test integration` 1767 passed（6 ignored）/ `scripts/check_fixtures.sh` 全绿
（scanned=151、fixtures=1258）。`c/c-lang.cc` 与 `c/c-convert.cc` 重跑仍绿
（`c_c-lang` rc=0/112s、`c_c-convert` rc=0/366s，日志
`/root/gcc-15.3.0/build-dcc-cc1/log`）。

**残留（边界）**：
* 「给数组元素**加** cv」的指针转换仍未建模：`int (*)[3]` 交进
  `const int (*)[3]` 在 g++ 是 [conv.qual] 的合法加限定，dcc 的
  `pointer_conversion_ok` 对所指数组按身份逐字比，仍判不可行。夹具刻意从
  const 源出发，不依赖这一格；补它要让指针转换认识数组层的 cv 加法，留作
  单独一轮。
* S3（移除引用到数组的 `to_cv` 过桥）按计划**未做**。
* 通用的「对象顶层 cv」表示仍未引入：非数组对象的顶层 cv 继续由符号
  `is_const` / `is_volatile` 两枚旗标承载（`CxxType` 只在指针/引用/数组三层
  上携带 cv）。

### 第 18 轮（续 6）：显式模板实参 + 推导尾参的调用

**症状**：两只 C 前端 TU 的首错同属一族 —— 带显式模板实参的函数模板调用被
native 判成「候选全灭」：

* `c/c-typeck.cc`：`no matching function for call to 'as_a(scalar_float_mode)'`。
  真源是 `gcc/tree.h` 的 `SCALAR_FLOAT_TYPE_MODE` / `gcc/real.h` 的
  `FLOAT_MODE_FORMAT`：`as_a <scalar_float_mode> (mode_to_inner (…))` 的实参类型
  是 `scalar_mode`（`machine_mode` 的封装类，带 `operator machine_mode ()`），
  而 `as_a<T>` 的形参是不含模板形参的 `machine_mode`。
* `c/gimple-parser.cc`：`no matching function for call to 'safe_dyn_cast(p_gswitch)'`。
  `safe_dyn_cast <gswitch *> (*gsi_last_bb (bb))` 的实参是类类型的 `operator*`
  调用（`gimple_stmt_iterator::operator *` 返回 `gimple *`），被推导的 `U` 只能
  从它的返回类型得到。

**根因**（两条，都落在「显式模板实参」这条候选选择路上）：

1. **可行性闸不认转换函数**。`params_accept_call_args` 的 `call_arg_compatible`
   只按类族名比较，于是 `machine_mode ← scalar_mode` 被当成「两枚互不相干的类」
   剪掉。按 [over.best.ics]/1，用户定义转换序列（[class.conv.fct]/1 的
   `operator machine_mode ()`）是合法的隐式转换序列，这一格本可行。该候选的
   模板形参已全部显式给出（无需推导），被剪后 `as_a` 的整个候选集落空。
2. **被推导尾参的类型推断不认类类型的 `operator*`**。`infer_expr_ty` 的 Deref 臂
   只处理 `Pointer`，类操作数一律交 `None` ⇒ `infer_call_arg_ty_deduce` 失败 ⇒
   native 保守地不实例化 ⇒ 调用点名字不被改写 ⇒ 报候选全灭。按 [over.deref]/1，
   `*p` 对类类型是一次成员 `operator*` 调用，结果类型是它的返回类型。

**修法**：

* `PlainClassInfo` 新增 `conv_targets`：`plain_class_info` 从类体成员的
  `OperatorFn { op: Operator::CastTo(t, _) }`（零形参那一形）收集转换目标。
  可行性闸新增 `class_arg_converts_to`：实参剥引用/顶层 cv 后取裸类名，查它的
  转换目标（按 `fold_arg` 折别名后与形参类型逐字比）—— 与推导/可行性两侧共用
  同一份类型身份。`call_arg_compatible` 否决但这一问为真时放行。指针 / 数组 /
  模板实参那几条轴仍走原判据：D279 的 `is_a <rtx_expr_list *> (rtx)`（实参是
  指针）与 D374 的 `dyn_cast <T> (opt_mode<…>)`（实参是模板特化，且 `opt_mode`
  没有转换函数）两格的正确剪除都不受影响。
* `infer_expr_ty` 的 Deref 臂在操作数不是指针时改走 `member_operator_ret`
  （`operator*`，arity 0），与下标那一臂同一份运算符查找，不新建表。算符码用
  `Operator::Mul` 而非 `Deref`：声明侧 `operator *` 一律解析成 `Mul`（一元/二元
  只由 `is_unary` 与形参个数区分），sema 的成员运算符调用（同一实体）也按 `Mul`
  的编码取名 —— 两侧必须同口径，否则 `class_ops` 里恒查不到这一枚。

**验证**：新夹具 `cc1_explicit_tpl_arg_call` 走 `cpp_gcc_cross_check`，覆盖三形：
`as_a <scalar_float_mode> (scalar_mode)` 的转换函数绑定、
`as_a <scalar_float_mode> (opt_mode<machine_mode>)` 的第二枚候选对照列（`U`
被推导，防退回错误候选）、`safe_dyn_cast <gswitch *> (*iterator)`。两编译器输出
逐字一致（`5 5` / `9` / `1`）。两只 TU 均越过本族首错，推进到各自的下一处
独立错误（如实转报，未修）：

* `c/c-typeck.cc`：rc=1（481 秒），
  `'eq_p_large' not found in qualified name (完整路径 wi::, 限定符解析为类别名 '<not a class>') (使用点: __dcc_tplfn_wi_eq_p_176_t_generic_wide_int_t_wide_int_ref_storage_n0_n1_int)`
  —— wide-int 的 `wi::eq_p` 实例体，与本族无关。
* `c/gimple-parser.cc`：rc=1（591 秒），
  `unsupported statement kind: OpaqueStmt(" ((((IS_ADHOC_LOC …` ——
  `gimple-parser.cc` 自身的 location 宏表达式，与本族无关。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1768 passed**
（6 ignored，0 failed）/ fixtures 全绿（scanned=151、fixtures=1259）；新增夹具
一枚。`c/c-lang.cc`、`c/c-convert.cc` 等既有绿未重测。

**残留（边界）**：`conv_targets` 只收类体**直接声明**的转换函数，不沿基类链
继承（GCC 语料未用到该形）；反方向的「形参类有转换构造函数」这一轴仍不在
可行性闸里（由 sema 的构造决议负责）；`operator*` 的推断只问成员运算符，未覆盖
自由函数 `operator*` 与非类类型的 `operator->` 链。

### 第 18 轮（续 7）：vec_safe_* 的指针引用模板推导

**症状**：三只 C 前端 TU 的首错同属一族的 `gcc/vec.h` 模板：

* `c/c-decl.cc`：`no matching function for call to 'vec_safe_push(r_p_t_vec_p_c_goto_bindings_va_gc, r_p_c_goto_bindings)': all template candidates were excluded`
  （`c-decl.cc:4137` 的 `vec_safe_push (label_vars->gotos, g)`）
* `c/c-parser.cc`：`no matching function for call to 'vec_safe_reserve(r_p_t_vec_c_token_va_gc, int)'`
* `c-family/c-common.cc`：`no matching function for call to 'vec_safe_reserve(r_p_t_vec_p_tree_node_va_gc, uint)'`

**最小复现**：两参数的 `vec<T, A>` 与不带缺省尾部形参的
`vec_safe_reserve (vec<T, A> *&v, unsigned)` 在 dcc 上**是绿的** —— 真实形状必须
同时具备三件事才能复现：`vec` 是「三形参 + 第三位 `L = typename A::default_layout`
依赖默认」的类模板（并有 `vec<T, A, vl_embed>` 偏特化）、调用实参的 template-id
省略第三位、函数模板形参是 `vec<T, A, vl_embed> *&v`。两条根因分别由
`vec_safe_push` 与 `vec_safe_reserve` 命中。

**根因 1（elaborated tag 让同一个 `T` 的两次绑定判成冲突）**：
`c-decl.cc:413` 的 `typedef struct c_goto_bindings *c_goto_bindings_p;` 让
`label_vars::gotos` 的元素类型在 AST 里是 `Pointer(Class("struct c_goto_bindings"))`
—— typedef 目标保留了 elaborated-type-specifier 的 tag。`vec_safe_push` 的 `T`
因此从两处推导：vector 元素位得 `Pointer(Class("struct c_goto_bindings"))`，
形参 `const T &obj` 对实参 `g`（声明类型是裸 `c_goto_bindings *`）得
`Pointer(Class("c_goto_bindings"))`。按 [dcl.type.elab]/[temp.type]/1 二者是
**同一个类型**（`type_key` 早已把 tag 剥掉，所以实例键/实例名一直是同一个），但
`fold_arg` 的 `Class` 臂只在**查表**时剥 tag、保底分支却 `ty.clone()` 把原拼写
带回去，于是 `deduced_for` 的逐字相等判成「推导冲突」，整个候选集落空。

**根因 2（bool 字面量的缺省实参不算「安全叶子」）**：`vec_safe_reserve (v, 1)`
只给两个实参，第三个 `bool exact = false` 靠 D111 的元数闸放行；该闸要求省略段
每一位 `has_leaf()`。`true`/`false` 在 dcc 表达式层是
`Cast(Bool, IntLit(0/1))`（D64 用 Cast 壳保住 bool 类型身份），而「安全叶子」
判定只认 `IntLit/FloatLit/StrLit/TypedStrLit` 四个变体，bool 字面量落进 `_ => None`
⇒ `raw` 有值、`leaf` 为空 ⇒ 元数闸硬拒。它其实与整数/浮点/字符串字面量同格：
原样追加到调用点只是多写一个 `false`，不引用任何名字。

**修法**：

* `fold_arg` 的 `Class` 臂记住 tag 是否被剥（`bare_tag`），保底分支在剥过 tag 时
  返回**裸名** `Class(n)` 而不是 `ty.clone()` —— tag 不参与类型身份，实参表里也
  不该留下两种拼写。`canonical_type_arg_name` 仍优先（命名空间唯一前缀的归一）。
* `parse_param_list` 的「安全叶子」判定新增一臂：`Cast(Bool, IntLit(_))` 是
  上下文无关的 bool 字面量，记进 `leaf`。D387 的 `raw` 路径与调用点补齐不变，
  两条路仍然是同一份 `ParamDefault`。

**验证**：新夹具 `cc1_vec_safe_deduce` 走 `cpp_gcc_cross_check`，用
`g_last_exact` / `g_last_nelems` 把缺省实参的**值**做成可观察输出（缺省调用必须
传 `false`，显式 `true` 才为真），并同时覆盖 typedef 目标带 `struct` 的
`vec_safe_push`。两编译器输出逐字一致：`gotos 2 11 22 exact=0` /
`reserve 1 exact=0 nelems=1` / `reserve2 1 exact=1 nelems=4` / `space 1`。
三只 TU 均越过本族首错，推进到各自的下一处独立错误（如实转报，未修）：

* `c/c-decl.cc`：rc=1（385 秒），
  `unsupported statement kind: OpaqueStmt(" ((((IS_ADHOC_LOC …` ——
  该文件自身的 location 宏表达式（与 `gimple-parser.cc` 同族），与本族无关。
* `c/c-parser.cc`：rc=1（376 秒），同一处 `OpaqueStmt(…IS_ADHOC_LOC…)`。
* `c-family/c-common.cc`：rc=1（501 秒），
  `no matching function for call to 'maybe_ne(__dcc_template_poly_int_n1_long, __dcc_template_poly_int_n1_long)': all template candidates were excluded`
  —— `poly-int.h` 的 `maybe_ne` 实例体，与本族无关。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1769 passed**
（6 ignored，0 failed）/ fixtures 全绿（scanned=151、fixtures=1260）；新增夹具一枚。
`c/c-lang.cc`、`c/c-convert.cc` 等既有绿未重测。

**残留（边界）**：`fold_arg` 只在 `Class` 入参位上剥 tag，其它携带书写名的节点
（如 `Template{name}` 头段、`TplMember` 段名）仍可能带 elaborated 前缀，身份比对
照旧依赖 `type_key` 的归一；`deduced_for` 仍是逐字比较（模型里两种拼写已在入口
归一，不再需要第二套判据）。bool 字面量之外，`= (T)0` 这类「带类型的标量字面量」
缺省实参仍不算安全叶子（保守假阴性，GCC 语料未用到）。`vec_safe_reserve` 的第三
形参在 `GATHER_STATISTICS` 打开时还会展开出三个 location 形参，那条分支未验证。

### 第 18 轮（续 8）：函数模板实例体按定义点落位（`wi::` 限定查找）

**症状**：三只 C 前端 TU 的首错逐字相同 ——

```
'eq_p_large' not found in qualified name (完整路径 wi::,
 限定符解析为类别名 '<not a class>')
(使用点: __dcc_tplfn_wi_eq_p_176_t_generic_wide_int_t_wide_int_ref_storage_n0_n1_int)
```

`c/c-typeck.cc` 481→488 秒、`c-family/c-lex.cc` 195→305 秒、
`c-family/c-pretty-print.cc` 166→243 秒，三只都停在这条上。

**最小复现**（`-std=gnu++14`，g++ 退出 0）：

```cpp
namespace wi {
  template <typename T1, typename T2> bool eq_p (const T1 &, const T2 &);  // 声明
  inline bool early (long a, long b) { return eq_p (a, b); }                // 使用点
}
namespace wi { bool eq_p_large (long a, long b); }        // 声明在「声明」与「定义」之间
template <typename T1, typename T2> bool wi::eq_p (const T1 &x, const T2 &y)
{ return eq_p_large (x, y); }                              // 类外定义
int main () { return wi::early (1, 2) ? 1 : 0; }
```

修前 dcc 报同一条 `'eq_p_large' not found in qualified name (完整路径 wi::)`。

**根因**（两层，缺一不可）：

1. **函数模板的落位锚点是「同名首次出现」**。`TemplateRegistry::anchors` 由
   `set_anchor` 的 `or_insert` 建表，同名模板的两行 AST（命名空间内的前置声明 +
   类外定义，后者在 AST 里是 `MemberFn { class: "wi" }`）只留下**声明**的锚点
   （实测 `wi::eq_p` = 439），定义那一行（488）从未参与落位。实例体里的非依赖名
   按**定义点**查找（[basic.lookup.unqual]、两阶段查找），而 `wi::eq_p_large`
   写在 `wide-int.h:2102` 这个重开的 `namespace wi` 块里 —— 旧落位把实例整体
   排在 459（使用点），早于 2102 的块，体内被改写成 `wi::eq_p_large` 的那句在
   sema 单遍登记里还不存在。
2. **声明与定义是同一枚实例条目，落位上界会沿调用链把它们一起拉回使用点**。
   `finalize_out` 的 D244 把 `cap` 沿依赖边下传给被调方（`cap[c] = cap[n]`），
   而 `caps` 里那一枚「消费者在它自己那一格就要能用」的上界（实测 459）压的是
   **同一枚**带体声明。即便把锚点换成选中候选的定义锚点（488），定义仍被这条
   上界按回 459 —— 只改锚点不够。

**修法**（把「声明」与「定义」拆成两条发射项，各自承担一半约束）：

* `TemplateDecl` 新增 `anchor: usize`（候选级锚点，`usize::MAX` = 未登记）；
  `register` / `register_with_prefix` 返回刚入表那条候选的下标，
  `collect_templates_from_decl` 用它登记 `reg.templates[i].anchor = anchor` ——
  与 `set_anchor` 的「同名首次出现」并行，互不改写。
* 新增 `TemplateRegistry::anchor_of_candidate(idx)`：选中的候选（`prefer-def`
  之后就是定义那一行）自己的锚点。`anchor_of` 保持原语义 —— `binop_tpl_site`
  的「模板必须在使用点之前**声明**」那一闸问的仍是声明点，不能改用定义锚点。
* `ensure_fn_instance` 在 `max(定义锚点, 使用点) > 使用点` 时发**两条**声明：
  一枚 `make_decl_only` 的**纯声明**放本次使用点（照旧走 `push_out`：记调用边、
  记 `caps`，于是所有调用链上界只压它），一枚**带体的定义**用新入口
  `push_out_detached` 放在 `max(定义锚点, 使用点)`（不记调用边、不记 `caps`，
  定义的落位不再受使用点上界影响）。两条同名同签名的声明在 sema 端由
  `find_fn_redeclaration` 合并 —— 与手写「原型 + 定义」同形（D288 那枚孪生体
  本来就走这条路）。`fn_slot` 指向纯声明（去重时的 `caps`/`pending` 都压它），
  队列项（走查实例体、改写体内调用）用定义那一条的槽位，于是体内请求的被调方
  仍排在定义之前。
* `make_decl_only` 覆盖 `FreeFn` / `MemberFn` / `Ctor` / `Dtor` / `OperatorFn`
  五个带体的变体（类外定义的函数模板是 `MemberFn`，只认 `FreeFn` 会漏体）。
* 无符号模型不动：`wi` 不特殊化、`eq_p_large` 不点名，判据只有「候选级锚点 +
  声明/定义分离」两条。

**验证**：最小复现与 g++ 逐值一致；三只 TU 都越过本族首错，推进到各自下一处
独立错误（如实转报，未修）：

* `c-family/c-lex.cc`：rc=1（305 秒），
  `unknown class type: named_items (使用点: timer)`；
* `c-family/c-pretty-print.cc`：rc=1（243 秒），
  `unsupported opaque declaration:  tree get_continuation_for_phi (gphi *, ao_ref *, bool, …`；
* `c/c-typeck.cc`：rc=1（488 秒），
  `unsupported statement kind: OpaqueStmt(" (tree t = builtin_typetail; t; t =
  ((t)->common.chain)) ++nargs; … auto_diagnostic_grou…`。

新夹具 `cc1_namespace_tpl_body_lookup` 走 `cpp_gcc_cross_check`，钉住
`wide-int.h` 的三段形状（块内声明 + 重开块里的 `eq_p_large`/`lts_p_large` +
类外定义）与两层调用（`early` 直接调、`not_less` 经 `ne_p` 再调），两编译器输出
逐字一致（`1 0 0` / `1 0 1`）。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1770 passed**
（6 ignored，0 failed）/ fixtures 全绿（scanned=151、fixtures=1261）；新增夹具一枚。

**残留（边界）**：

* 每条「定义晚于使用点」的函数模板实例现在多发一枚纯声明，编译时间略涨
  （c-lex 195→305 秒这一格同时含本轮之前的基线差异，未单列归因）；纯声明带的
  是同一份签名，形参里若有**按值**的实例类，仍由既有 `note_nested_entity_deps`
  把包围类提前（新增对定义槽位也调一次）。
* 另有一族**形状相近、根因不同**的失败未在本题范围：命名空间里的类模板作函数
  形参、且写在同命名空间的模板里时，形参侧保留书写名 `Template{name: "G"}`
  而实参侧是实例名 `wi::G`，`collect_bindings_at` 的 template-id 臂逐字比名字
  判不相等 ⇒ 推导失败（`'eq_p' not found in qualified name` 同一句诊断）。GCC
  语料未触发，未改。
* 定义槽位不参与 `caps` 的代价是：若「定义点」本身晚于某枚原生声明对实例的
  使用，仍会出现 `undeclared identifier`；当前语料未出现（调用点一律先看到纯
  声明）。


### 第 18 轮（续 9）：ctor 形参首类型是指针 typedef

**症状**：两只 TU 的首错逐字相同 —— `c-family/c-attribs.cc`、`c-family/c-warn.cc`：

```
error[E0500]: C++ native backend: native backend unsupported:
  unparsable class member declaration in class 'function_arg_info':
  (tree type, bool named)
    : type (type), mode (((((enum tree_code) ((type))->base.code) == VECTOR_TYPE)
      ? vector_type_mode (type) : (type)->type_common.mode)), named (named),
      pass_by_reference (false)
  {}
  function_arg_info(前端无法解析这条成员声明, 它不会被登记成字段, …)
```

类本体在 `gcc/calls.h:34-56`，四枚构造函数里第三枚
`function_arg_info (tree type, bool named)`。Opaque 原文从**形参表**起（不含类名），
是因为 `capture_start` 取的是 `self.lex.pos` —— 预读的类名 token 已被词法化，
起点落在它之后；失败成员就是这一枚 ctor。

**最小复现**（g++ rc=0；修前 dcc 报同一句，类名 `A`）：

```cpp
struct S { int m; };
typedef S type;                       // 与 libstdc++ `typedef T type;` 同形
struct A {
  S *p;
  int q;
  A (type *type) : p (type), q ((type)->m) {}   // 形参名 `type` 遮蔽同名 typedef
};
int main () { S s; s.m = 3; A a (&s); return a.q == 3 ? 0 : 1; }
```

**根因**（与「ctor 识别看参数类型」的假设相反，ctor 识别没参与）：

1. 类内分发的 `Ident` + `(` 臂（`parse_member_decl` → `parse_ctor`）对四枚 ctor
   一视同仁，不看形参；前两枚能过、第三枚不能过，差别不在识别而在
   **mem-init 的实参表达式**。
2. `parse_primary` 的「`(T)` 是 C 风格转换还是括号表达式」判据是
   `ensure_type_names`（扫全文收 `typedef … NAME;`）之下的 `is_known_type_name`。
   libstdc++ 的模板 typedef `typedef T type;` 把 `type` 收进全局全名集；而
   `parse_ctor` 里 `note_body_param_names (&params)` 在
   `parse_ctor_init_list` **之后**才调，mem-init 解析时形参 `type` 还没进
   `value_name_scopes` ⇒ `(type)` 被判成 cast 检测。旧判据只说「`)` 之后
   **不是** `;`/`,`/`)`/`}`/`:`/`]`」，`->` 不在其中 ⇒ 吞掉 `)` 后
   `parse_unary` 在 `->` 处报 `Unsupported("expression")`，`parse_ctor_init_list`
   冒泡 ⇒ 整条 ctor 降级 `Opaque` ⇒ sema D324 硬错。
3. 同一张**否定清单**还漏 `.` / `?` / `=` 等「只能跟在操作数后面」的 token；
   [expr.cast] 的判据是「`)` 之后是一枚 cast-expression」，清单永远列不全。

**修法**：把这条判据从**预测清单**改成**试解析**——`(type-id)` 之后直接
`parse_unary()`，成功才产 `CppExpr::Cast`；非致命失败不在此处上抛，落到既有的
`*self = snap` 整盘回滚，按括号表达式重解。`snap` 本来就是 cast 检测前的完整
快照，回滚路径与 D-fix 的 `(A<int>::p)` 同一条。ctor 识别、形参类型、类的形状
一概未动；`;`/`,`/`)`/`}`/`:`/`]` 六个旧出口在试解析下必然失败，行为不变。

**验证**：

* 最小复现两编译器 rc=0 且输出一致；`(type) 3` 这类**真转换**、`(v).m`、
  `(v) ? … : …` 一并交叉核对。
* 头前缀复现（`#include config.h/system.h/coretypes.h/tree.h/calls.h` + `main`，
  与 `c-attribs.cc` 同 flags）修前复现同一句，修后推进到
  `unknown class type: CUMULATIVE_ARGS`（该前缀缺 target 头，属独立错误）。
* `c-family/c-attribs.cc`：rc=1（370 秒），越过本族首错，下一处独立错误
  `member 'length' not found`。
* `c-family/c-warn.cc`：rc=1（324 秒），下一处独立错误
  `cannot convert 'binary_op_rich_location *' to 'unsigned long' in call argument
  (使用点: warn_tautological_bitwise_comparison)`。

新夹具 `cc1_ctor_param_typedef` 走 `cpp_gcc_cross_check`，钉住
`function_arg_info` 的四枚 ctor（含第三枚的 `(type)` / `((type))->` mem-init）、
成员函数体里成员名与全局 typedef 同名的 `((type)->…)`、`(v).m` / `(v)?:` 两类
后缀，以及 `(type) 3` 这种必须仍判成 cast 的正面形状；两编译器输出逐字一致。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1771 passed**
（6 ignored，0 failed）/ fixtures 全绿（scanned=151、fixtures=1262）；新增夹具一枚。

**残留**：

* 本轮没有把 ctor 形参登记提前到 mem-init 之前（[class.base.init] 里形参本就在
  作用域内）—— 修点选在 cast 判据这一侧，因为它同时覆盖成员函数体里「成员名
  遮蔽全局 typedef」的同一形（`value_name_scopes` 只收形参/局部，不收成员）。
  两张表各自的边界仍可能漏：`ensure_type_names` 的全文扫描会把任意
  `typedef … type;` 收成全名集，`is_known_type_name` 只按作用域栈遮蔽。
* 试解析失败的代价是每个「`(...)` 是括号表达式、`(` 内首 token 又长得像类型」
  的位置多一次 cast 尝试 + 一次整盘克隆回滚（既有路径，未新增分配）。

### 第 18 轮（续 10）：不完整嵌套类与类模板体外围名查找

**症状**：三只 TU 的首错分成两族，逐字如下 ——

```
c-family/c-lex.cc、c-family/c-pch.cc:
  unknown class type: named_items (使用点: timer)
c-family/c-format.cc:
  unknown class type: pool_allocator
    (使用点: __dcc_template_object_allocator_format_wanted_type)
```

**族一：`gcc/timevar.h` 的不完整嵌套类**（c-lex / c-pch）

真源 `class timer`：`:176` `class named_items;`（类体内的前向声明）、`:199`
`named_items *m_jit_client_items;`、`:201` `friend class named_items;`。
`named_items` 的完整定义只写在 `timevar.cc` 里，本 TU 永远看不到。

最小复现（g++ rc=0）：

```cpp
class timer
{
public:
  class named_items;
private:
  named_items *p;
  friend class named_items;
};
int main () { return sizeof (timer) == sizeof (void *) ? 0 : 1; }
```

修前 dcc 报 `unparsable class member declaration in class 'timer'`（`class`
拼写）；把前向声明改写成 `struct named_items;` 则报
`unknown class type: named_items (使用点: timer)` —— 同一缺口的两个症状。

**根因（三层，缺一不可）**：

1. 类内分发器的「内联聚合定义」判据 [`CppParser::at_inline_aggr_def`] 只认
   `struct`/`union` 的 `TokKind`；`class` 在 C++ 词法里是 `CppTok::Kw(CppKw::Class)`。
   于是 `class Tag;` 走成员变量的类型位置：`parse_mangle_type` 吃掉 `class Tag`
   后 `expect_ident` 撞 `;` ⇒ 整条降级 `Opaque` ⇒ sema D324 硬错。
2. **主因**：即使走到已有的 opaque 聚合支（`struct Tag;`），那条
   `Typedef{target: Class(Tag), name: Tag}`（与顶层 `struct X;` 同一编码）在类体这一支
   只按**别名**处理 —— `convert_type(Class(Tag))` 此刻查不到（该名字还没进类作用域），
   整条声明**静默消失**。后面任何裸名引用（`Tag *p;` / `friend`）就报
   `unknown class type: Tag`。真源 TU 正是停在这一格。
3. `parse_aggr_decl_impl` 的 opaque 支（无类体）返回时没有置
   `aggr_def_terminated_by_semi`：`parse_member_var` 随后把**下一条成员开头的标识符**
   当成它的声明符名，合成一枚按值字段（实测
   `invalid use of incomplete type 'named_items' (字段 'named_items' of timer …)`）。
   `struct Tag;` 紧跟 `Tag *p;` 就红在这一格。

**修法**（三条各归各位）：

* parser：类体分发器在 `!defines` 分支先判 `class/struct/union [attrs] Tag ;`
  这一形（`skip_aggr_head_prefix_at(1)` 之后 Ident + `;`），直接交既有的 opaque 支
  产出前向声明，并**只发这一条** —— 它已连同自己的 `;` 收尾，语法上没有声明符位
  （[dcl.type.elab]/1），绝不能让后一条成员的标识符被吃成它的声明符。
* sema：类成员 `CppDecl::Typedef` 的自指形（`target: Class(T)` 且 `T == name`）在
  **第 0 遍**（数据成员之前）登记成**不完整嵌套类**：`register_class` + `pop_scope`，
  与本函数顶层那条同名规则同一条路径；按**成员下标**记入 `hoisted`，第 3 遍不再走
  （否则同一条声明登记两次）。同作用域已有同名符号时跳过 —— 冗余前向声明合法
  （[dcl.type.elab]/1），重复符号会让 lookup 变歧义。
* 边界守住 [basic.types]：前向声明只建符号，`ClassInfo::is_complete` 保持 false ⇒
  指针 / 引用 / friend 合法，**按值**使用仍报 `invalid use of incomplete type`
  （与 g++ 同判）。

**族二：类模板实例体的外围名**（c-format）

真源 `gcc/alloc-pool.h`：`:477` `typedef base_pool_allocator <memory_block_pool>
pool_allocator;`，`:480` 起的 `object_allocator<T>` 有字段 `pool_allocator
m_allocator;`；`c-family/c-format.cc:1882` 的
`object_allocator <format_wanted_type> fwt_pool (…)` 把它实例化。

最小复现（g++ 输出 `8 16 / 3 5 1`，修前 dcc 报同一句 `unknown class type:
pool_allocator (使用点: __dcc_template_obj_int)`）：

```cpp
template <typename T> class obj;                     // 只需前置声明
template <typename U> struct holder { obj<int> *p; int n; };  // 指针：不要求完整
struct early_user { holder<char> *h; int q; };       // 早期使用点
typedef base_alloc<block> pool_allocator;            // 夹在中间
template <typename T> class obj
{ public: pool_allocator m; T *v; };                 // 定义点才看得见那个别名
```

**根因**：`inst_point` 的落位 = `max(模板定义锚点, 使用点)` 是正确的（M51 的下界
也在），但 D244 的落位**上界** `cap` 记的是**原始使用点**且沿依赖边下传：早期使用
链（`early_user` → `holder<char>` 实例 → 它的指针字段 `obj<int>`）把 `obj<int>`
的实例按到自己的模板定义点**之前**，早于 `pool_allocator` 那行 typedef。实例体里的
非依赖名按 [temp.res]/1 + [basic.lookup.unqual] 应在**定义点**解析，而 sema 是单遍
登记 —— 落到 typedef 之前就查不到。这正是「续 8」在**函数**模板上修过的同一条规则
（实例体按定义点落位），类模板这一侧只是缺了那条下界。

**修法**：`InstPoint` 新增 `def_floor`（= 该类实例所属模板的**定义锚点**，
`0` = 无约束），由 `inst_point` 落账（锚点未登记的 `usize::MAX` 哨兵折成 0）；
`finalize_out` 在应用 `caps` **之后**给 `CppDecl::Class` 实例加一条地板
`eff = max(eff, def_floor)`。**只对类实例**：函数实例已在续 8 拆成「声明留在使用点 +
定义取 `max(定义锚点, 使用点)`」，这里再压会把定义按回使用点、体里按定义点查找的
名字重新不可见。

**验证**：

* 两枚夹具修前红、修后与 g++ 逐值一致：
  `cc1_incomplete_nested_friend`（`class`/`struct` 两种前向声明 + 指针成员 +
  friend + `sizeof` 矩阵，两编译器都打印 `16 16 / 0 1 1 0`）；
  `cc1_tpl_body_enclosing_name`（上面的早期使用链，两编译器都打印
  `8 16 / 3 5 1`）。
* 头前缀探针：`timevar.h` 前缀（修前同句 `unknown class type: named_items
  (使用点: timer)`）推进到 `unknown class type: child_map_t (使用点: timevar_def)`；
  `alloc-pool.h` + `object_allocator<fwt>` 探针 rc=0。
* 三只 TU 都越过本族首错，推进到各自下一处独立错误（如实转报，未修）：
  `c-family/c-lex.cc` rc=1（411 秒）→ `member 'len' not found`；
  `c-family/c-pch.cc` rc=1（286 秒）→ `undeclared identifier:
  __dcc_tplfn_operatorml_330_n1_ushort_int (使用点: mode_to_bits)`；
  `c-family/c-format.cc` rc=1（117 秒）→ 同一句
  `undeclared identifier: __dcc_tplfn_operatorml_330_n1_ushort_int
  (使用点: mode_to_bits)`。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1773 passed**
（6 ignored，0 failed）/ fixtures 全绿（scanned=152、fixtures=1264）；新增夹具两枚。

**残留**：

* 三只 TU 的新首错（`member 'len' not found`、`__dcc_tplfn_operatorml_330_n1_ushort_int`
  未声明）都是独立缺陷，本轮未修。
* `timevar.h` 的 `timer` 在纯头前缀探针里还会撞 `unknown class type: child_map_t
  (使用点: timevar_def)`：成员 typedef（`typedef hash_map<…> child_map_t;`）被
  **嵌套类**的字段引用，而 D112 的提前登记只覆盖「本类自己的非静态数据成员」。真源
  TU 里未出现（c-lex / c-pch 先遇到别的错），未改。
* 类实例的落位地板只作用于顶层锚点轴；命名空间体内的下标轴（`eff_local`）没有同款
  地板 —— 使用点落在命名空间体内、又被上界拉前到定义点之前的形状尚未在语料中出现。
* 前向声明的登记以「当前类作用域里是否已有同名符号」判重；`friend class Tag;` 走
  parser 的哨兵成员（`__dcc_friend_class__…`），只记名字、不建类符号，故友元声明在
  前、前向声明在后的顺序没有语义差异。

### 第 18 轮（续 11）：成员 len/length 的查找缺口

**症状**：两只 TU 的首错各缺一枚成员，且都**不带使用点** ——

```
c-family/c-lex.cc:      member 'len' not found
c-family/c-attribs.cc:  member 'length' not found
```

**族一：基类链上那枚实例还只有壳（c-lex）**

真源 `gcc/wide-int.h:1289` 的 `wide_int_storage::from`：

```cpp
static wide_int from (const wide_int_ref &x, unsigned int precision, signop sgn)
{ … result.write_val (x.len), x.val, x.len, x.precision, precision, sgn … }
```

`wide_int_ref` = `generic_wide_int <wide_int_ref_storage <false> >`，`len` 落在
三层继承的最底层 `wi::storage_ref`。

用 `DCC_MEM_DEBUG`（本轮临时加在成员查找失败处）打出的现场：

```
[mem-debug] site=from class=__dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n1
            name=len obj_ty=__dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n1
[mem-debug]   complete=true bases=[__dcc_template_wide_int_ref_storage_n0_n1(false/0)]
```

即：派生实例完整，基类实例是一枚**壳**（`is_complete=false`、0 基类、0 成员）。
现场不是「类里没有 len」，而是「沿基类链的走查在那一格断了」。

落位证据（`DCC_TPL_DEBUG` + `DCC_DECL_ORDER`）：两枚实例的锚点都是 459
（= `wide_int_storage::from` 这条**类外**成员定义，`ns=[]`），但
`merge_instantiated` 的**让位**（D(opts-diagnostic) 的 1b：按 `class_deps`
让到下沉类实例之后）把它们抬到声明流末尾（`ORDER` 下标 13401/13402，而
`from` 的体在 476 附近）。于是 `from` 的体先建，两枚实例的完整定义还在后面，
sema 单遍走到 `x.len` 时基类只有第一遍登记的壳。

**根因**：成员查找沿基类链走（[class.member.lookup]/1），链上有一格没成体，
走查就断在那一格；旧实现把「还没建」报成「没有这个成员」。这与
`require_complete_type` 那段既有注释（`Incomplete *p; p->x;` 不能默默退化成
`member 'x' not found`）是同一条纪律，缺的只是**基类链**这一半 —— 旧判据只看
对象自身的类型，不看基类链。

**修法**（全部在 sema，诊断/拉前一侧）：

* 新增 `Sema::first_incomplete_base`：BFS（visited 防菱形）沿基类链交出第一枚
  不完整基类的 `ClassId`，与 `first_incomplete_class` 同口径（交 id 不交文本）。
* 新增 `Sema::member_missing_msg`：`member '{}' not found` 的**唯一**拼写处；
  四个成员访问臂（`.` / `->` / `this->` / `.*` + `->*`）统一经它出口。链断在
  不完整基类上时改报 `invalid use of incomplete type '<基类>'`。
* 报法一改就接上既有的拉前链 `build_decl_lazy`（`incomplete_type_name_from_err`
  → `class_decl_index`，`__dcc_template_*` 前缀在主循环也允许拉前）：先把那枚
  基类实例的完整定义建出来，再重放本条声明，`x.len` 于是查得到。

**族二：`<string>` 替身缺 `length ()`（c-attribs）**

真源 `c-family/c-attribs.cc:5407` / `:5896`：

```cpp
if (!spec.length ())
  return NULL_TREE;
return build_string (spec.length (), spec.c_str ());
```

dcc 的 `<string>` 替身（`src/cpp/stdlib/headers/string`）只有 `size ()`，缺
[string.accessors]/1 的 `length ()`（libstdc++ 里它就是 `return size ()`）。
最小复现（g++ rc=0）：

```cpp
#include <string>
int f (const char *p) { std::string s; s = p; return (int) s.length (); }
```

修前同一句 `member 'length' not found`。修法是替身补上这一枚（与 `size ()`
同一个 C 运行时真源 `dccpp_string_size`），与既有的 `assign` / `find` /
`rfind` / `substr` / `front` / `back` 一族同一姿态：**只补 GCC 语料真正用到的
成员**，不扩面。

**验证**：

* 夹具 `cc1_member_len_lookup`（两形同壳，g++ 与 dcc 都打印 `7 7 7 32 8`）：
  形一按真源摆出 `generic_wide_int<storage>` + `ref_storage<SE,HDP>` +
  `wi::storage_ref` 三层链，成员体写在**类外**（`wide_int_storage::from` 的位置）；
  形二用 unevaluated 的 `decltype (((std::string *) 0)->length ())` 钉住这枚
  成员 —— 本夹具由 host `gcc` 链接（不带 libstdc++），`decltype` 不产生任何
  `std::string` 运行期引用。
* 修前判据（只回退 `<string>` 那一枚成员，不重建 dcc）：夹具立刻报
  `member 'length' not found`；补回后 rc=0。`len` 那一半的真凭据是上面的
  `DCC_MEM_DEBUG` 现场与两只 TU 的推进（见下）。
* 两只 TU 都越过本族首错，推进到各自下一处独立错误（如实转报，未修）：
  `c-family/c-lex.cc` rc=1（339 秒）→ `undeclared identifier:
  __dcc_tplfn_wi_neg_p_174_t_generic_wide_int_t_wide_int_ref_storage_n0_n1
  (使用点: print_dec_buf_size)`；
  `c-family/c-attribs.cc` rc=1（481 秒）→ `undeclared identifier:
  __dcc_tplfn_operatorml_330_n1_ushort_int (使用点: mode_to_bits)`
  （与 c-pch / c-format 同一句，独立缺陷）。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1774 passed**
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1265`）；新增夹具一枚
（`cc1_member_len_lookup`）。

**残留**：

* 两族的新首错都是独立缺陷，本轮未修。
* 让位（1b）会把**类实例**抬到使用点之后：本轮只在诊断/拉前一侧兜住（sema
  按需建那枚基类），没有动 `merge_instantiated` 的让位规则 —— 让位本身有它的
  理由（下沉进命名空间体的类实例必须先成体）。另一条更靠上游的缺口仍在：
  「基类实例晚于派生实例被请求」时，D239 那条 `deps` 边落空
  （`instance_class_name` 此刻查不到 ⇒ `emit#27 派生 / emit#28 基类`），
  同锚点内只剩后序位置决定先后。
* `std::string` 替身里 `resize` / `operator[]` 同样缺席，但 c-attribs 的首错
  已推进到别处（`mode_to_bits` 的 `operatorml`），按「只修首错」的纪律未扩面。

### 第 18 轮（续 12）：算子模板实例的声明/定义落位

**症状**：五只 TU 的首错落在同一簇（都是 dcc 自己合成的函数/算符模板实例在使用点
不可见），字面分两族：

```
c-family/c-lex.cc:      undeclared identifier:
  __dcc_tplfn_wi_neg_p_174_t_generic_wide_int_t_wide_int_ref_storage_n0_n1
  (使用点: print_dec_buf_size)
c-family/c-attribs.cc:  undeclared identifier:
  __dcc_tplfn_operatorml_330_n1_ushort_int (使用点: mode_to_bits)
c-family/c-pch.cc:      同一句
c-family/c-format.cc:   同一句
c-family/c-common.cc:   no matching function for call to
  'maybe_ne(__dcc_template_poly_int_n1_long, __dcc_template_poly_int_n1_long)':
  all template candidates were excluded by substitution failure or unsatisfied
  constraints
```

（`operatorml` = `Operator::Mul` 的 `encode_name`，即 `operator*`；真源
`gcc/machmode.h:584` 的 `mode_to_bits` 是
`return mode_to_bytes (mode) * BITS_PER_UNIT;`，被调方是
`gcc/poly-int.h:1018` 的非成员运算符模板。`wi::neg_p` 是
`gcc/wide-int.h:2226` 的 `UNARY_PREDICATE` 宏展开，`maybe_ne` 是
`gcc/poly-int.h:1209`。）

**根因一（落位，c-pch / c-format / c-attribs / c-lex）**：实例本身建出来了，但
被 `merge_instantiated` 的**让位**（1b）整枚抬到使用点之后。

* `DCC_TPL_DEBUG` 打出的 `[INST]` 里它明明在锚点 555（= `mode_to_bits` 的顶层
  下标），终序 `[ORDER]` 里却落在第 13412 项（`mode_to_bits` 在第 613 项）。
  `DCC_SEMA_TRACE` 也印证：两条为它铸返回类型的类实例紧挨在
  `FreeFn(mode_to_bits)` 之前，只有这枚函数实例不在。
* 1b 的判据是 `pt.class_deps`（`finalize_out` 算出的**传递**类实例闭包）里有一枚
  沉进了某个命名空间节点 `j`；`*a <= j` 时把整枚抬到 `j + 1`。这里那枚是
  `wi::extended_tree<131072>` 一族 —— 它们的使用点在 TU 末尾重开的 `namespace wi`
  块里（锚点 13100），于是实例被抬到 13101，远在使用点 555 之后。
* 1b 的原意（D(opts-diagnostic)）是「依赖的类实例必须先成体」，对**定义**成立；
  但锚点同时也是这枚函数实例的**使用点**，[dcl.fct]/6 说那里只需要一枚声明。
  整枚抬过去就把声明也甩到了调用点之后 —— 与「续 8」在函数模板上修过的
  「声明留使用点 + 定义按定义点」同一条规则，只是这一次让位发生在
  `merge_instantiated` 而不是 `ensure_fn_instance`。

**根因二（推导，c-common）**：`TplEnv` 记的类型已经是**实例名**，推导认不出来。

* `index_class(&mut self.env, c, Some(reg))` 对实例类体的成员类型过
  `replace_template_type`（`poly_int<1,long>` → `Class("__dcc_template_poly_int_n1_long")`），
  所以实例类成员体里 `maybe_ne (a, b)` 的两个实参类型都是实例名。
* 函数模板的模式一侧（`td.decl` 的形参表）永远停在书写形
  `Template{poly_int,[N,C]}`。`collect_bindings_at` 的两条 `(Template, Template)`
  臂都要求两侧同为 template-id，`(Template, Class)` 落进「什么都不绑」的兜底 ⇒
  `N`/`Ca`/`Cb` 全推不出 ⇒ 候选全体剔除 ⇒ `no_match` 硬错（`c-common.cc:1107`
  的 `maybe_ne (TYPE_VECTOR_SUBPARTS (…), TYPE_VECTOR_SUBPARTS (…))`）。
* [temp.type]/1：实例名与它的 class-template-id 是**同一个类型**，只是写法被
  单态化改写。身份账 `instance_identity` 记着生成这个名字的
  `(主模板, 实参)`，是唯一可靠的反推真源。

**修法**（两处，各自只改一条判据）：

* `merge_instantiated` 1b：抬锚之前，若这一项是**带体**的函数
  （`FreeFn` / `MemberFn` / `Ctor` / `Dtor` / `OperatorFn`，新增判据
  `decl_has_function_body`），先复制一份 `make_decl_only` 的**纯声明孪生体**留在
  原锚点，再让带体的定义去 `j + 1`。类实例不动（它必须在使用点成体，续 10 的
  地板已管那一侧）。两条同名同签名的声明在 sema 由既有的
  `find_fn_redeclaration` 合并，与续 8 发出的那一对同形。
* `TemplateRegistry::unfold_instance_type`：把**身份账里对得上号**的实例类名
  （`declared_instance_name(主模板, 实参) == 名字` 逐字复现）还原成
  `Template{主模板, 实参}`，沿引用/指针/cv/数组/函数类型/包逐层同构；对不上号的
  名字原样保留（绝不按前缀猜属主或实参）。`deduce_args_with_prefix` 在折叠之前
  跑这一道，于是 `deduce_for_call` / `deduce_for_operator_call` /
  `deduce_for_member_call` / 显式前缀那几条路同源。

**最小复现**：

* 根因二（8 行，g++ 与 dcc 都退出 0）：

  ```cpp
  template <int N, typename C> struct poly_int { C coeffs[N]; };
  typedef poly_int<1, long> poly_int64;
  template <int N, typename C>
  bool maybe_ne (const poly_int<N, C> &a, const poly_int<N, C> &b)
  { return a.coeffs[0] != b.coeffs[0]; }
  template <typename T> struct holder {
    T a, b;
    bool diff () { return maybe_ne (a, b); }
  };
  int main () { holder<poly_int64> h; h.a.coeffs[0] = 1; h.b.coeffs[0] = 2;
                return h.diff () ? 0 : 1; }
  ```

  修前 `no matching function for call to 'maybe_ne(r___dcc_template_poly_int_n1_long,
  …)'`；修后 rc=0。
* 根因一（头前缀探针，`config.h` + `system.h` + `coretypes.h` + `target.h` +
  `c-common.h` + 一个 `main`，与 `c-pch.cc` 同 flags）修前逐字复现
  `undeclared identifier: __dcc_tplfn_operatorml_330_n1_ushort_int
  (使用点: mode_to_bits)`，修后越过它（该探针的下一处是
  `unknown class type: scoped_attribute_specs`，属独立错误）。

**验证**：五只 TU 都越过本族首错，推进到各自下一处独立错误（如实转报，未修）：

* `c-family/c-lex.cc` rc=1（344 秒）→
  `unknown class type: child_map_t (使用点: timevar_def)`（续 10 已登记的残留）；
* `c-family/c-attribs.cc` rc=1（422 秒）→
  `conversion from 'char' to non-scalar type 'string' in assignment
  (使用点: build_attr_access_from_parms)`；
* `c-family/c-pch.cc` rc=1（348 秒）→
  `unknown class type: scoped_attribute_specs
  (使用点: __dcc_template_array_slice_q_c_p_c_scoped_attribute_specs)`；
* `c-family/c-format.cc` rc=1（125 秒）→
  `unsupported statement kind: OpaqueStmt(" += __builtin_offsetof
  (allocation_object, u.data);\n\n  m_elt_size")`；
* `c-family/c-common.cc` rc=1（1894 秒）→
  `invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'`
  （无使用点；根因二修好后才走到 sema，属类实例完整性/落位一族，独立缺陷）。

新夹具 `cc1_operator_tpl_instance` 走 `cpp_gcc_cross_check`，三形同文件：
`poly_int` 上的 `operator*` / `operator-`（由**非模板** inline `bits_of` /
`minus_one` 调用）、`neg_p` 形的自由函数模板（由 `print_dec_buf_size` 调用）、
以及实例类成员体里的 `maybe_ne`（`holder<poly_int64>::diff`）。两编译器输出逐字
一致（`24 8 4 24 1`，退出码 0）；其中第三形修前红
（`no matching function for call to 'maybe_ne(...)'`）。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1775 passed**
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1266`）；新增夹具一枚
（`cc1_operator_tpl_instance`）。

**残留**：

* 让位（1b）本身仍是「传递闭包里有下沉类实例就抬」：本轮只保证**声明**不被抬
  过使用点，带体的**定义**照旧抬到命名空间节点之后。闭包来自 `deps` 图，
  `class_closure` 会把「经由函数实例间接依赖」的类也算进来（本轮的
  `wi::extended_tree<131072>` 即此），对「函数体此刻是否真的需要它完整」是
  过近似 —— 收窄它需要区分直接/传递依赖，本轮未动。
* `c-family/c-common.cc` 的新首错（`invalid use of incomplete type
  '__dcc_template_poly_int_n1_ulong'`，无使用点）是类实例完整性一族：某条使用
  到的类实例泊在更后面。它与根因二相邻但不同源，按「只修首错」的纪律未修。
* `unfold_instance_type` 只认**已产出**实例的身份账；尚未实例化过的类模板不会
  被还原（那时它本来也不是一个类型）。链上实例（`{属主实例}::短名`）能通过
  往返校验，还原出的是成员模板的 template-id，与书写形 `Box<…>` 仍不匹配，
  行为与修前一致。


### 第 18 轮（续 13）：嵌套类成员 typedef 与实例完整性

**症状**：三只 TU 的首错，逐字如下 ——

```
c-family/c-lex.cc:    unknown class type: child_map_t (使用点: timevar_def)
c-family/c-pch.cc:    unknown class type: scoped_attribute_specs
                      (使用点: __dcc_template_array_slice_q_c_p_c_scoped_attribute_specs)
c-family/c-common.cc: invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'
```

**族一：嵌套类字段引用的外围成员 typedef**（c-lex）

真源 `gcc/timevar.h` 的 `class timer`：`:123` `struct timevar_def;`（类内前向声明）、
`:132` `typedef hash_map<timevar_def *, timevar_time_def> child_map_t;`、`:135` 的
`struct timevar_def` 有字段 `child_map_t *children;`、`:184`
`timevar_def m_timevars[TIMEVAR_LAST];`（按值 ⇒ 第 0 遍必须先把它建成体）。

最小复现（g++ rc=0）：

```cpp
template <typename K, typename V> struct hash_map { struct entry { K k; V v; }; int n; };
class timer {
 public:
  class named_items;
 private:
  typedef hash_map<int, long> child_map_t;
  struct timevar_def { int elapsed; child_map_t *children; };
  timevar_def m_timevars[3];
  named_items *p;
};
```

修前 dcc 报 `unknown class type: child_map_t (使用点: timevar_def)`；把成员 typedef
改成「被本类自己的字段引用」就绿，说明缺口只在**收集面**。

**根因（两条，缺一不可）**：

1. 第 0 遍为定布局先构建「被本类非静态数据成员按值引用」的嵌套类，而 D112 的成员
   typedef 前置登记（0c）排在它**之后**，且候选集只看本类自己的非静态数据成员与
   成员函数签名 —— 嵌套类字段里出现的别名谁都不抬。
2. 类内前向声明 `struct Tag;` 经 `register_class` + `pop_scope` 登记，留下一枚带
   `owner_symbol` 的类作用域；而 `find_forward_class_symbol` 把「已有类作用域」当成
   「已经完整定义过」而拒绝复用 ⇒ 后面的真正定义 (`struct Tag { … };`) 登记成**第二
   枚** ClassId，按值字段仍绑在只有符号、没有类体的那一枚上
   （`invalid use of incomplete type 'inner'`）。真实 `timevar.h` 同时具备这两形。

**修法**：

* 把 D112 的实现抽成 `Sema::hoist_member_typedefs`（唯一一座），收集面加上「第 0 遍
  要构建的那几枚嵌套类」的非静态数据成员与成员函数签名；在**第 0 遍之前**预跑一次、
  0c 再跑一次。两轮共用 `hoisted_tds`，幂等；预跑漏掉的（别名目标 = 第 0 遍才登记的
  嵌套类 / 嵌套枚举，如 `struct C { enum E { one = 1 }; typedef E t; t f; };`）由 0c
  补上。计数判据改成「**真的**登记成 `TypeAlias`」（`Sema::member_alias_registered`）：
  `build_class_member` 的 `Typedef` 臂目标解析失败时**仍返回 Ok**，只看返回值会把一次
  没登记的尝试记成已登记。
* 新增 `Sema::register_nested_forward_class`：类内前向声明只建 Class 符号 + pad
  `class_infos`，**不建类作用域**（与 `register_forward_class` 同姿态，但登记在当前
  类作用域）。`is_complete` 保持 false ⇒ 指针/引用/友元合法、按值使用仍要求完整；
  真正的定义随后经 `register_class` 复用同一 ClassId。

**族二：模板实参里的 elaborated tag**（c-pch）

真源 `gcc/target.h:169` `array_slice<const struct scoped_attribute_specs *const>
attribute_table;` —— `scoped_attribute_specs` 的定义在 `attribs.h`，而
`c-family/c-pch.cc` 只经 `target.h` 用它的**指针**，本 TU 里从没声明过它。

最小复现（g++ rc=0，`scoped_attribute_specs` 从不声明）：

```cpp
template <typename T> class array_slice { using iterator = T *; iterator m_base; unsigned m_size; };
struct target { array_slice<const struct scoped_attribute_specs *const> attribute_table; };
```

修前逐字复现 c-pch 首错。**根因**：`fold_args` / `type_key` 为了类型身份把 `struct `
前缀剥掉（两处一致，见 D(opts-diagnostic)），实例体里的成员类型只剩裸名
`Class("scoped_attribute_specs")`；本 TU 从未声明过它，sema 构建实例体时只能报
`unknown class type`。**修法**：`instantiate_class_ref` 把实例交给 sema 之前，用
`redecorate_elaborated_args` 把**书写形态**里那层 tag 恢复到实例体的类型上
（身份换算仍剥 tag，实例名/实体不变）。sema 的 `Class` 臂原本就有
[dcl.type.elab]/2「首次引入 tag ⇒ 登记不完整类」那条路，认得的正是这个拼写；
按值使用仍要求完整（[basic.types]）。

**族三：函数实例定义被钳回使用点**（c-common）

真源 `gcc/poly-int.h`：`struct poly_int` 定义在 `:377`，`maybe_ne<N, Ca, Cb>` 在
`:1209`，体里读 `a.coeffs[…]`（要求实例完整）。

现场（`DCC_DECL_ORDER` + `DCC_INCOMPLETE_DEBUG`）：

```
[INST]  Fn(__dcc_tplfn_maybe_ne_344_n1_ulong_ulong)  anchor=459
        Class(__dcc_template_poly_int_n1_ulong)      anchor=514
[ORDER] 522 Fn(...)  …  603 Class(...)
[dcc-incomplete] '__dcc_template_poly_int_n1_ulong'
        <- global :: fn(__dcc_tplfn_maybe_ne_344_n1_ulong_ulong) :: block() …
```

**根因**：`fn_inst_point` 的两条旧规则（都写在 D(anchor-cand) 的声明/定义拆分
**之前**）：

1. 旧 D(sp)：调用点落在某枚已产出实例里时把定义锚点钳回调用者那一格；
2. 旧 D204：结算轮（成员体 drain）里新产出的函数实例整枚退回使用点。

`poly_int` 的模板定义锚点（514）比使用点（459）更晚，被钳回/退回后函数体在 459
构建，而类实例最早只能落在模板定义点 514 ⇒ 体内 `a.coeffs[…]` 报
`invalid use of incomplete type`。同一族还有一处判据错位：`def_after_use` 把
`(top, 体内下标)` 当元组比较，定义端更晚时 `fn_inst_point` 会清空命名空间链，
`None < Some(k)` 于是把「更晚」判成 false。

**修法（两条，门禁全绿，但 c-common 的首错仍在 —— 见「残留」）**：

* 删掉这两条退回规则：使用点只需要**声明**（[dcl.fct]/6），由
  `ensure_fn_instance` 的 `make_decl_only` 孪生体留在那里；定义按
  `max(模板定义锚点, 使用点)` 落位（[temp.res]/1 + [temp.point]/1）。
  `def_after_use` 改成先比顶层锚点、相等时才比体内下标。
* 1b 让位判据收窄：**类实例**只用**布局闭包**（基类子句 + 按值非静态数据成员，
  `class_layout_dep_names`），不再用传递实例化闭包 —— 后者把「成员函数签名 / 体内
  调用」也当依赖，会把 `poly_int<1,ulong>` 这类只有签名依赖的实例整枚抬到末尾重开的
  `namespace wi` 之后。实测 `raise-anchor` 从 17 条降到 9 条：
  `poly_int<1,{long,ushort,ulong}>`、`poly_int<1,generic_wide_int<wide_int_ref_storage>>`、
  `wi::int_traits<generic_wide_int<…>>` 不再让位；真正按值含 `extended_tree<N>` 的
  `generic_wide_int<…>` / `poly_int<1,generic_wide_int<…>>` 仍照旧让位。

**验证**：

* 两枚夹具（`cc1_nested_typedef_in_nested_class`、`cc1_instance_completeness`）走
  `cpp_gcc_cross_check`：前者两编译器都打印 `104 16 / 7 1 4`；后者三形（elaborated
  实参的 `array_slice` 字段、具名对象 `box<struct never_defined>`、调用点在实例体里
  而函数模板定义更晚）都打印 `24 0 1 / 16 0 1 / 5`。
* 头前缀探针：`config.h`+`system.h`+`coretypes.h`+`timevar.h` 修前停在
  `unknown class type: child_map_t`，修后 rc=0。

**门禁**：lib **3908 passed**（2 ignored，0 failed）/ integration **1777 passed**
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1268`）；新增夹具两枚。

**残留**：

* `c-family/c-lex.cc`（rc 1，836 秒）与 `c-family/c-pch.cc`（rc 1，725 秒）都越过各自
  本轮首错，停在**同一句**新的独立错误：`invalid use of incomplete type
  '__dcc_template_hash_map_p_c_tree_node_int___dcc_template_simple_hashmap_traits___dcc_template_default_hash_traits_p_c_tree_node_int'`。
  最小复现（g++ rc=0，dcc 报同一句）：

  ```cpp
  template <typename K, typename V> struct map_t { explicit map_t (int n = 0) {} };
  typedef map_t<const void *, int> m_t;
  extern m_t *g_map;
  inline m_t *make (int c = 13) { if (!g_map) g_map = new m_t (c); return g_map; }
  ```

  **根因**：`CppExpr::New(ty_str, args)` 的**类型拼写只是一个 `String`**，收集器那一臂
  写的是 `New(_, args)`（只看实参），于是 `new <别名>` 从不请求实例；本 TU 里
  `decl_to_instance_map_t` 又只在此处按值使用（`gcc/debug.h:268`/`:274`），
  `[INST]` 里根本没有这枚类实例 ⇒ sema 只能按 D195 登记前向壳，`new` 要求完整
  ([expr.new]/4) 便硬拒。修法方向：`New` 的类型拼写先经注册表的别名表折成
  `MangleType`，再按 `Need::Complete` 走 `collect_template_refs_from_type`
  （`PlacementNew` 已有同形一臂）。本轮按「只修首错」未动。
  （已修，见「第 18 轮（续 14）」）
* `c-family/c-common.cc`（rc 1，2538 秒）**仍停在**同一句
  `invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'`（`DCC_INCOMPLETE_DEBUG`
  的现场不变：`global :: fn(__dcc_tplfn_maybe_ne_344_n1_ulong_ulong) :: block() …`）。
  也就是说「函数实例定义落位」不是这枚错误的**唯一**来源：修前 `[INST]`/`[ORDER]`
  的 459/522 对 514/603 只能证明它是一条必要条件；删掉两条退回规则后同一句仍在，
  说明类实例 `poly_int<1,ulong>` 在 sema 里仍被解析成一枚不完整符号（或它落位仍在
  函数体之后）。下一轮应先用 `DCC_DECL_ORDER` 的 `[INST]`/`[ORDER]` 对齐修后的
  两枚实例位置，再决定是「类实例复用/登记」还是「defer 链上的第二处落位」。
* 1b 的布局闭包只覆盖「按值」那条轴；`AnonAggr` 已下钻，但成员类型写成
  `T::type` 这类依赖别名时叫不出实例名，按闭包会漏边（语料里未见）。

### 第 18 轮（续 14）：new 表达式的类型拼写与实例请求

**症状**（续 13 登记的残留首错，两只 TU 同一句）：

```
c-family/c-lex.cc: invalid use of incomplete type
  '__dcc_template_hash_map_p_c_tree_node_int___dcc_template_simple_hashmap_traits___dcc_template_default_hash_traits_p_c_tree_node_int'
c-family/c-pch.cc: 同一句
```

**最小复现**（g++ rc=0；dcc 修前报 `invalid use of incomplete type
'__dcc_template_map_t_p_c_void_int'`）：

```cpp
template <typename K, typename V> struct map_t { explicit map_t (int n = 0) {} };
typedef map_t<const void *, int> m_t;
extern m_t *g_map;
inline m_t *make (int c = 13) { if (!g_map) g_map = new m_t (c); return g_map; }
```

**根因**：`CppExpr::New(ty, args)` 的**类型拼写只是一枚 `String`**，而引用收集器
（`collect_template_refs_from_expr`）那一臂写成 `New(_, args)` —— 只下钻实参，
把类型操作数整枚丢掉。于是 `new <别名>` 从不发出实例化请求：
`gcc/debug.h:264` 的 `typedef hash_map<const_tree, int> decl_to_instance_map_t;`
在本 TU 里只以 `:268`/`:274` 的 `new decl_to_instance_map_t (count)` 按值使用，
`[INST]` 里没有 `hash_map<…>` 这枚类实例，sema 按 D195 只登记一枚前向壳，
使用点按 [expr.new]/4（`new` 要求类型完整）硬拒。

对照：同一节点的 `PlacementNew { ty, args }` 臂早已把类型写成
`collect_template_refs_from_type(&MangleType::Class(ty), …, Need::Complete)`；
普通 `New` 缺的正是同一问。

**修法**：`New` 臂先用 [`mangle_type_from_text`]（`new` 拼写 → 结构化
`MangleType` 的唯一编码器，`rewrite_new_ty_spelling` 与 sema 的
`type_name_to_cxx_type` 共用它）把类型拼写折成类型树，再按 `Need::Complete`
走 `collect_template_refs_from_type`：

* 别名（裸名 / 别名链）由 `MangleType::Class` 臂既有的两张别名表穿透到目标，
  请求落在 `pair_box<const void *, int>` 这样的**目标特化**上，别名本身不产生实体；
* 书写形态就是 template-id 时直接得到 `Template{…}`，与声明位同形（D170）；
* `*` / cv / 内建词都由同一座编码器处理，收集器里不另写第二份名字解析；
* `[INST]` 与落位依赖边因此自动存在（`push_ref` 一处产出），不再需要特判
  `hash_map` / `child_map_t`。

**验证**：

* 7 行复现：g++ rc=0；dcc 修后 rc=0，`DCC_TPL_DEBUG` 出现
  `[tpl] refs item#src template map_t n=0` 与
  `emit#0 … kind=class __dcc_template_map_t_p_c_void_int`。
* 新夹具 `cc1_new_alias_instance`（`sizeof (new <别名>)` 三形：命名空间级别名、
  别名链、类型操作数直接写 template-id；两个编译器都打印 `8 8 8`）。
  夹具用 `sizeof` 是因为 `new` 表达式不评值（不产生 `operator new` 调用，
  `cpp_gcc_cross_check` 用主机 gcc 链接），而 [expr.new]/4 的完整性要求照样成立
  —— 正是本轮的判定点。修前二进制上报
  `invalid use of incomplete type '__dcc_template_pair_box_p_c_void_int'`。
* 小探针（成员别名 `new child_map_t (…)` + 按值嵌套类数组）：修前
  `invalid use of incomplete type 'timevar_def' (字段 'm_defs' of timer …)`,
  修后 rc=0 —— 别名表本来就收类内 typedef（D(opts-diagnostic)），本臂补上后
  成员别名同样穿透。
* `c-family/c-pch.cc` **转绿**（rc 0，489 秒，81 600 B 目标文件）。
* `c-family/c-lex.cc` rc 1（396 秒），越过本轮首错，停在新的独立错误：
  `invalid conversion from 'overflow_type *' to 'overflow_type *' in call argument
  (使用点: __dcc_tplfn_wi_mul_219_t_generic_wide_int_t_widest_int_storage_n131072_t_generic_wide_int_t_widest_int_storage_n131072)`。
  源与目标类型名逐字相同 ⇒ 是别名/cv 身份换算问题，与 `new` 这一族无关。

**门禁**：lib 3908 passed（2 ignored，0 failed）/ integration 1778 passed
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1269`）；
新增夹具一枚。

**残留**：

* `CppExpr::NewArr { ty, count, .. }` 同样只有一枚 `String` 类型拼写、同样只下钻
  `count`；`new T[n]` 也要求 `T` 完整（[expr.new]/4），本轮按「只修首错」未动。
* `sizeof (new <类成员别名> (…))` 在 sema 侧仍报 `unknown type name: child_map_t`
  （修前修后同句，`new` 本体在成员体里是好的）—— 是 `sizeof` 操作数走的
  `type_name_to_cxx_type` 缺类作用域别名，另一族。

### 第 18 轮（续 15）：同一别名的两枚拼写被误判转换

**症状**（续 14 登记的残留首错，`c-family/c-lex.cc`）：

```
error[E0500]: C++ native backend: native backend unsupported: invalid conversion
from 'overflow_type *' to 'overflow_type *' in call argument
(使用点: __dcc_tplfn_wi_mul_219_t_generic_wide_int_t_widest_int_storage_n131072_t_generic_wide_int_t_widest_int_storage_n131072)
```

源与目标逐字相同。`DCC_CONV_TRACE` 打出两枚 `CxxType` 的**内部身份**才看清：

```
src-ty=Pointer { to: Enum(ClassId(61)) }   scope=ScopeId(0)  name="overflow_type"  ← 全局
dst-ty=Pointer { to: Enum(ClassId(43)) }   scope=ScopeId(5)  name="overflow_type"  ← namespace wi
```

不是别名拼写、也不是 cv 层：是**两枚真正不同的枚举实体**（`c-family/c-common.h:1485`
的全局 `enum overflow_type` 与 `gcc/wide-int.h:377` 的 `wi::overflow_type`）被同一
拼写在不同作用域里各解析中一枚。

**最小复现**（g++ rc=0；dcc 修前报同一句；不需要 GCC 头）：

```cpp
enum overflow_type { OT_NONE };
namespace wi {
  enum overflow_type { OVF_NONE = 0 };
  template <typename T1, typename T2> T1 mul (const T1 &, const T2 &, overflow_type *);
  void take (overflow_type *);
}
/* 命名空间限定的类外定义：形参表的 overflow_type 按 wi 查（[basic.lookup.unqual]/8） */
template <typename T1, typename T2>
T1 wi::mul (const T1 &x, const T2 &y, overflow_type *overflow) { take (overflow); return x; }
int f () { wi::overflow_type o; return wi::mul (1, 2, &o); }
```

**根因**（两处，缺一不可）：

1. **实例签名按使用点解析**。`wi::mul` 的定义是**命名空间限定的类外定义**
   （`wide-int.h:3069` 写作 `wi::mul (…)`，处在全局作用域），parser 把形参类型的
   拼写记成裸名 `Class("overflow_type")`。`prefer-def` 选中这条有体定义后，
   `rename_tpl_fn_inst` 把它改名成 `__dcc_tplfn_wi_mul_…` 并当成**顶层 FreeFn**
   落位；sema 构符号时按**落位作用域**（全局）解析裸名 ⇒ 绑到 `::overflow_type`。
   体内 `mul_internal (…, overflow)` 的形参在 `namespace wi` 的声明点解析
   （`Enum(43)`）⇒ 两枚实体相遇，报「源与目标逐字相同」的转换拒绝。
   `signop` 之所以没出问题：全局没有同名实体，既有「唯一裸名」回退碰巧答对。
2. **局部声明的属主丢失**。`c-lex.cc:1014` 的 `wi::overflow_type wioverflow;`
   在 AST 里同样只剩 `Class("overflow_type")`（D612 的末段口径），属主只在
   `qual_path`；而 `LocalVar` 臂的属主还原只认**类作用域**（成员 typedef /
   嵌套类），限定符是**命名空间**时不动 ⇒ 非限定查找先撞上全局同名枚。

**修法**：

* `src/cpp/native.rs`：函数模板实例在落位前对**签名**（返回类型 / 尾置返回 / 形参表）
  做一次「按模板声明命名空间补全」——新增 `qualify_type_at_scope` /
  `qualify_leaf_at_scope`，与 D616 给实例体折相对限定符同一坐标、同一份
  `declared_scope_path`。判据只用注册表已有的两张账：`type_name_prefixes`
  （命名空间作用域类/别名）与 `const_scope_prefixes`（枚名），**这一级精确命中**
  才补成 `wi::overflow_type`；含限定符/模板实参/空格、或形参名（依赖名）一律原样，
  拼不出也原样交回既有查找 —— 不按裸名猜一层。
* `src/cpp/sema.rs`：`build_stmt` 的 `LocalVar` 臂属主还原加第三格判据
  `namespace_declares_type`（`find_namespace_scope` + `lookup_qualified` 确有一枚
  Class/Enum/TypeAlias 才放行），与既有「成员 typedef」「嵌套类」两格用 `||` 串联，
  仍走 `qualify_base_class_name` 这条侧信道，**不改** `MangleType` 的拼写（D612
  的形状件逐字通过）。

**验证**：

* 最小复现：g++ rc=0；dcc 修前 rc=1（上面那句），修后 rc=0。同名**类**那一半
  （`wi::widget w; w.wi_w`）修前报 `member 'wi_w' not found`，修后 rc=0。
* 用真实 `wide-int.h` 的探针（`#include "config.h"/"system.h"/"coretypes.h"/
  "wide-int.h"` + 全局 `enum overflow_type` + `wi::umul (wval, ten, &wioverflow)`）
  修前复现同一句，修后 rc=0。
* 新夹具 `cc1_same_type_alias_arg`（同名枚 + 同名类 + 命名空间限定类外模板定义 +
  限定局部声明），两个编译器都打印 `42 1 7 1000`。
* `c-family/c-lex.cc` **转绿**：rc 0（605 秒，344 600 B 目标文件）—— 本站
  C 前端第 18 个 TU。

**门禁**：lib 3908 passed（2 ignored，0 failed）/ integration 1779 passed
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1270`）；
新增夹具一枚。

**残留**：

* 同一条规则在**非模板**的命名空间限定定义上也成立（`void wi::f (overflow_type *);`
  的符号类型仍按全局解析）—— 那枚符号只做声明用，本轮按「只修首错」未动；
  实例体（`CppDecl::FreeFn` 那一格）之外的 `MemberFn` 符号同步补齐属另一族。
* 局部声明的限定符是**类作用域别名**（D1091 的 `canvas::size_t`）仍走原两格判据，
  α/β/γ 三处缺口与续 15 无关，维持原状。
* `CppExpr::NewArr` 的类型拼写仍然丢失（续 14 残留，未动）。

### 第 18 轮（续 16）：上下文关键字 final 与抽象函数指针形参

**症状**（失败族 E，三只 TU、两种形状，都是同一条顶层容错降级）：

```
c-family/c-cppbuiltin.cc:       unsupported opaque declaration:  void final (rtx_insn *, FILE *, int);
c-family/c-gimplify.cc:         unsupported opaque declaration:  tree get_continuation_for_phi (gphi *, ao_ref *, bool, …
c-family/c-pretty-print.cc:     同一句
```

**最小复现**（两只都 g++ rc=0；dcc 修前 rc=1，报上面同句）：

```cpp
/* (1) 名字位的上下文关键字: 真源 gcc/output.h:70 */
extern void final (int);
struct S { void final (); };            /* 成员位同形 */
void *final (int);                      /* 带一层 `*` 的同形 */

/* (2) 函数指针形参 + 默认实参: 真源 gcc/tree-ssa-alias.h:157 */
extern void f1 (int (*p)(int) = nullptr);
struct S2 { void m (int (*p)(int) = nullptr); };
```

形状 2 的逐项二分（g++ 全收；dcc 修前只有最后一项失败）：

| 形参拼写 | 修前 dcc |
| --- | --- |
| 匿名 `unsigned int &` | rc 0 |
| 匿名函数指针 `void *(*)(ao_ref *, bool, void *, translate_flags *)` | rc 0 |
| 枚举默认实参 `translate_flags = TR_VALUEIZE_AND_DISAMBIGUATE` | rc 0 |
| **函数指针形参 + 默认实参** `int (*p)(int) = nullptr` | **rc 1** ⇒ Opaque |

**根因**（两处，各对应一只夹具）：

1. **D1193 —— 名字位只认 `TokKind::Ident`**。`final`/`override` 在词法器里是
   `CppTok::Kw(CppKw::Final/Override)`；[lex.key]/1 把它们定为「有特别含义的
   **标识符**」，[class.virtual]/2 只允许它们出现在 virt-specifier 位（成员函数
   `params` 之后）。dcc 的 `at_name_ident`/`expect_ident` 早已按这个口径放行，
   但四处**前瞻/分发**各自手抄了 `TokKind::Ident`：顶层「函数 vs 变量」前瞻、
   类内类型关键字起手分支、`parse_member_decl_qualified`、类内 Ident 起手分支的
   第二 token。`void final (int);` 因此被判成「既不像函数也不落变量」⇒ 顶层容错
   降级 `CppDecl::Opaque` ⇒ sema 硬报 `unsupported opaque declaration`。
2. **D1194 —— 默认实参只挂在普通声明符分支尾**。`parse_param_list` 有三条形参
   声明符分支：普通（`int x`）、函数指针（`int (*p)(int)`）、括号声明符
   （`int (&a)[N]`）。后两条 push 完形参就 `continue`，而 `= expr` 的消费点
   （D111 安全叶子 / D387 完整表达式）只在第一条的尾部 —— `=` 留在流里，下一轮
   循环把它当类型起手，`parse_mangle_type` 失败，整条声明降级 Opaque。

**修法**：

* `src/cpp/parser.rs`：把「名字位置」那张表收成**按 token** 的唯一真源
  `tok_is_name_ident(Option<&CppTok>)`（`at_name_ident` 改为它的委托，
  集合仍是 `Ident` + `module`/`import`/`export`/`final`/`override`），四处前瞻
  /分发改读同一座；类内 Ident 起手分支补一条 `Kw(Final|Override)` 臂，交
  `parse_member_decl_qualified`（先 `parse_mangle_type` 吞类型，再据后续 token
  判形），不新增第二份判据。
* 默认实参的整段消费逻辑抽成 `parse_param_default(&params)`（语义逐字不变：
  D111 的叶子判定 + D387 的 `raw` + 解析失败时 depth-skip 回退），**三条**声明符
  分支都在 push 后调用同一个入口。函数指针 / 括号分支因此第一次拥有默认实参。
  `D665` 的形状件随之更新：那枚「解析失败就回滚」的探针臂缩进由 20 空格降到
  16 空格（数量仍是 2，另一枚在模板形参默认值处）。

**验证**：

* 两只最小复现：g++ rc=0；dcc 修前 rc=1（上面两句），修后 rc=0。同族探针
  `void final ();`（空形参表）、`extern void final (…);`、`void final (int x) {}`、
  `struct S { void final (); }`、`int (*p)(int) = nullptr`（顶层/成员/具名/匿名）、
  `void (*p)() = nullptr` 全部转 rc=0；virt-specifier 位 `void f () final` /
  `void f () override` 修前修后同为 rc=0（关键字身份未变）。
* 新夹具 `cc1_contextual_final`（自由函数 `final` 重载 + `void *final (int)` +
  `int kind () final` 控制形）两编译器都打印 `42 7`。
* 新夹具 `cc1_unnamed_fnptr_param`（真源声明 + 匿名/具名函数指针形参的
  「声明 + 定义」+ 默认实参真的生效）两编译器都打印 `4 8 10`。
* 三只 TU（全部越过失败族 E，停在各自新的独立错误）：
  * `c-family/c-cppbuiltin.cc` rc 1（356 秒）→
    `invalid conversion from '__dcc_template_opt_mode_scalar_float_mode *' to
    'machine_mode *' in call argument (使用点: c_cpp_builtins)`；
  * `c-family/c-gimplify.cc` rc 1（282 秒）→
    `invalid conversion from 'gimple *' to 'gimple *' in call argument
    (使用点: gimple_assign_lhs)`；
  * `c-family/c-pretty-print.cc` rc 1（265 秒）→ 与上一句**逐字相同**。

**门禁**：lib 3908 passed（2 ignored，0 failed）/ integration 1781 passed
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1272`）；
新增夹具两枚。

**残留**：

* 后两只 TU 的新首错是续 15 那一族的另一实例：源与目标逐字相同
  （`gimple *` → `gimple *`）却判成不同实体 —— 与 `final` / 默认实参无关，
  按「只修首错」未动。
* `c-cppbuiltin.cc` 的新首错（`opt_mode<scalar_float_mode> *` →
  `machine_mode *`）是模板实例签名与别名/枚举身份的另一族，同样未动。
* 括号声明符分支的默认实参（`int (&a)[N] = …`）本轮只由同一入口顺带覆盖，
  语料里未出现该形，因此没有独立夹具。

### 第 18 轮（续 17）：同拼写两实体的另两形

**症状**（续 16 登记的三只 TU 新首错，两族，都是「源与目标逐字相同 / 只差
被指 cv」的转换拒绝）：

```
c-family/c-cppbuiltin.cc:    invalid conversion from '__dcc_template_opt_mode_scalar_float_mode *'
                             to 'machine_mode *' in call argument (使用点: c_cpp_builtins)
c-family/c-gimplify.cc:      invalid conversion from 'gimple *' to 'gimple *' in call argument
                             (使用点: gimple_assign_lhs)
c-family/c-pretty-print.cc:  同一句
```

`DCC_CONV_TRACE` 打出的内部身份先把「两枚同名实体」这一假说排除：`gimple`
那一族两侧都是**同一枚类**（`Class(847)`），真正差的是**被指 cv**
（`rawsrc = Pointer { const, Class(847) }`、`rawdst = Pointer { 非 const,
Class(847) }`）。`opt_mode<scalar_float_mode> *` 与 `machine_mode *` 也不是
用户定义转换或别名层，而是**重载集里选错了候选**。

**最小复现**（两形都 g++ rc=0；dcc 修前 rc=1，报上面同句）：

```cpp
/* (1) gcc/machmode.h:1115/1124 的 mode_iterator::start 重载对 */
enum machine_mode { E_VOIDmode, M0 };
enum scalar_float_mode { S0 };
enum mode_class { MODE_FLOAT };
template <typename T> struct opt_mode { };
template <typename T> void start (opt_mode<T> *);
void start (machine_mode *);
void g () { opt_mode<scalar_float_mode> it; start (&it); }

/* (2) gcc/gimple.h:98/104 的 GIMPLE_CHECK2 重载对（只差所指 cv） */
struct gimple { int x; };
struct gassign : public gimple { };
template <typename T> struct is_a_helper { static T cast (const gimple *); };
template <typename T, typename U> T as_a (U *p) { return is_a_helper<T>::cast (p); }
template <typename T> T GIMPLE_CHECK2 (gimple *gs) { return as_a<T> (gs); }
template <typename T> T GIMPLE_CHECK2 (const gimple *gs) { return as_a<T> (gs); }
inline int lhs (const gimple *gs) {
  const gassign *ass = GIMPLE_CHECK2<const gassign *> (gs);
  return ass == 0;
}
```

形状 (1) 的调用点写成真实的**限定名** `mode_iterator::start (&it, MODE_FLOAT)`
（`c-cppbuiltin.cc:1386` 的 `FOR_EACH_MODE_IN_CLASS`）同样复现，故与裸名 /
限定名无关。

**根因**（两处，都在「候选可行性」这一面）：

1. **`native.rs` 的逐参判据只比顶层类型**。`plain_overload_not_worse` 的
   `arg_binds_directly` 对实参与形参都只剥到 `Pointer` 就按 `class_like()`
   比较 —— 两侧都是指针 ⇒ 双双 false ⇒ 答「普通重载不劣」。D374 的闸据此把
   **推导已成功**的模板候选放下（`DCC_TPL_DEBUG` 打出
   `b-plain-wins name=start args=[p_t_opt_mode_scalar_float_mode]`），模板实例
   根本不物化；sema 只剩 `start (machine_mode *)`，到绑定那一问才报转换拒绝。
   指针的**所指**才是「是不是同一枚类」的关键。
2. **`template.rs` 的显式模板实参可行性闸忽略被指 cv**。`call_arg_compatible`
   只比类族名：`GIMPLE_CHECK2<const gassign *> (gs)`（`gs : const gimple *`）
   把两枚只差 `const` 的同名模板都判可行，`find_map` 按登记顺序选中**非 const**
   那支（`gimple.h:98` 在前）；实例形参是 `gimple *`，调用点随后在
   `coerce_to` 硬拒 —— 源与目标逐字相同，只有 cv 不同。

**修法**：

* `src/cpp/native.rs`：`arg_binds_directly` 的末步抽成
  [`Self::mangle_binds_directly`]，对 `Pointer/Pointer` **逐层**下到所指再判
  （指针那一层顺带按 `CvBits::covers` 判「加 cv 可以、剥 cv 不行」）；非指针
  形状保持旧的「类族名不同 ⇒ 普通重载明确更差」口径，判不出仍答「不劣」。
* `src/cpp/template.rs`：`call_arg_compatible` 在 `type_key` 相等之后补一条
  指针被指 cv 的可行性判据（`pcv.covers(acv)`），只否决确定不可行的「剥 cv」
  一形；类族名比较与既有 D279/D374/D621 各支不动。

**验证**：

* 两形最小复现：g++ rc=0；dcc 修前 rc=1（上面两句），修后 rc=0。
* 真实头文件探针（`config.h`/`system.h`/`coretypes.h`/`function.h`/
  `basic-block.h`/`tree.h`/`gimple.h` + `gimple_assign_lhs (g)`）修前 115 秒
  报同一句，修后 rc=0。
* 新夹具 `cc1_same_spelling_entities`（一文件两形：限定名的
  `mode_iterator::start` 调用 + `GIMPLE_CHECK2<const gassign *>` 调用）两个
  编译器都打印 `7 35`。把 native 那半单独回退后，夹具在 `main` 处逐字复现
  `invalid conversion from '__dcc_template_opt_mode_scalar_float_mode *' to
  'machine_mode *'` —— 两个形状都被钉住。

**门禁**：lib 3908 passed（2 ignored，0 failed）/ integration 1782 passed
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1273`）；
新增夹具一枚。

**三只 TU 全部越过本族、停在各自新的独立错误**：

* `c-family/c-cppbuiltin.cc` rc 1（541 秒）→
  `global object 'gt_ggc_r_gt_c_family_c_cppbuiltin_h' has a static initializer
  that is not representable at link time (dynamic initialization is not
  emitted); refusing to silently zero-initialize it`；
* `c-family/c-gimplify.cc` rc 1（289 秒）→
  `undeclared tpl static access: test`；
* `c-family/c-pretty-print.cc` rc 1（269 秒）→
  `conversion from '__dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n0'
  to non-scalar type '__dcc_template_generic_wide_int_wide_int_storage' in
  initialization (使用点: pp_c_integer_constant)`。

**残留**：

* 三只 TU 的新首错各属别的族（静态初始化的链接期落位 / 模板静态成员 `test`
  的属主登记 / `wide_int` 存储类型的转换构造），本轮按「只修首错」未动。
* 形状 (1) 的判据只下沉**一层**指针；更深指针层与数组退化的「普通重载是否
  更差」仍按旧口径（保守，不误剪）。
* `arg_binds_directly` 与 `call_arg_compatible` 现在各自持有一条指针 cv 判据
  （前者供 D374 的闸、后者供 [over.match.viable]）；两者语义不同（「普通
  重载更差」vs「没有隐式转换」），故未合并。

### 第 18 轮（续 18）：IS_ADHOC_LOC 展开后的 if 语句

**登记的症状**：`build-dcc-cc1/log/c_c-decl.log`（11-24 23:29）、
`c_c-parser.log`（23:35）与 `c_gimple-parser.log`（16:18）把
`gcc/c/c-tree.h:201-207` 的

```cpp
if (EXPR_HAS_LOCATION (value))
  return EXPR_LOCATION (value);
else
  return make_location (get_start (), get_start (), get_finish ());
```

记为整条 `OpaqueStmt(" ((((IS_ADHOC_LOC …")`。条件由 `line-map.h:599-611` 的
`IS_ADHOC_LOC`、`input.h:193-195` 的 `LOCATION_LOCUS`、`tree.h:1325-1328` 的
`EXPR_LOCATION` / `EXPR_HAS_LOCATION` 三层宏展开而成，形如
`((IS_ADHOC_LOC (X)) ? get_location_from_adhoc_loc (line_table, X) : (X)) != 0`。

**本轮实测：HEAD 上不复现。** 四项独立取证：

* `c/c-decl.cc`、`c/c-parser.cc`、`c/gimple-parser.cc`、`c/c-typeck.cc` 四只 TU
  在 HEAD（`53f266a3`，二进制与源码同源、`cargo build --release` 判定 fresh）
  复跑，`DCC_PARSE_DEBUG=1` 下 `[stmt-recover]` 计数为 **0**；四份日志里
  `IS_ADHOC_LOC` / `OpaqueStmt` 字样也为 0 —— 该语句解析干净，没有任何语句级
  降级。
* 把 `c-decl.cc` 的预处理产物（146,727 行）截到 `struct c_expr` 之后
  （120,693 行）单独编译，同样零恢复。
* 把日志里的展开文本**原样**抄成手写源（保留 `tree_code_type_tmpl <0>::
  tree_code_type[(int) (…)]` 这一拼写）逐字通过，g++ / dcc 同值。
* 回放 `30ccd0bb`（11-24 15:01，即 23:29 日志所在时点的 HEAD）重建后复跑
  `c-decl.cc` 与 headers-only 探针，同样没有该恢复 —— 它的首错还是
  `501b6e32` 之前的 `vec_safe_push` 族。

⇒ 该 if 的解析缺口在更早的批次里已闭合；23:29 的日志出自更早的二进制（工作树
在多次提交之间复用 `target/release/dcc` 时就会这样）。**本轮不改 `src/`**，只补
一枚回归夹具把这个形状钉住。

另记（引用「首错」时必须带构建来源）：native 发射函数体的顺序按 `HashMap`
迭代，随机种子逐进程变化，同一 TU 的「首错」在两次运行间可以不同 —— 本轮
`c-decl` 与 `c-parser` 同为 `… operatorcvb`，而 23:29 的记录是 OpaqueStmt。

**新夹具**：`tests/fixtures/cpp/cc1_adhoc_loc_if.cpp` 按三层宏原样拼出该条件
（`IS_ADHOC_LOC` 真/假两支、`CAN_HAVE_LOCATION_P` 假支、`set_error`），集成
测试 `cpp_cc1_adhoc_loc_if` 走 `cpp_gcc_cross_check`；两编译器输出
`42 / 2147483690 / 2147483756 / 2147483764 / 1 0`。

**同轮发现（残留，未改）**：`TREE_CODE_CLASS` 在 gnu++14 下写作
`tree_code_type_tmpl <0>::tree_code_type[(int) (CODE)]` —— **类模板的静态
constexpr 数组成员**。dcc 把这种取下标整体当成一枚**未初始化的局部临时量**
（`-S` 实证：`lea -48(%r13)` 之后再按下标寻址，产物里既无符号也无 `.data` 表），
运行期读到 0；非模板类的同形（`struct S { static constexpr enum E v[] = …; }`）
则正确发 `lea S_v(%rip)`。夹具若改用这一拼写，`EXPR_HAS_LOCATION` 恒 false、
与 g++ 不同值（实测 g++ `7` / dcc `88`），故夹具改用 c++20 的
`constexpr inline enum tree_code_class tree_code_type[]`（同一张表、同一语义；
`tree-core.h:2395-2397` 在 `__cpp_inline_variables >= 201606L` 下正是这一支）。
最小复现：

```cpp
enum E { A = 1, B = 2, C = 3 };
template <int N> struct T { static constexpr enum E v[] = { A, B, C }; };
template <int N> constexpr enum E T<N>::v[];
int gi = 1;
int idx_const () { return (int) T<0>::v[1]; }      /* g++ 2 / dcc 错值 */
int idx_var (int i) { return (int) T<0>::v[i]; }
const enum E *addr () { return T<0>::v; }
int main () { return idx_const () + idx_var (gi) + (int) addr ()[2]; }
```

（g++ rc 7 / dcc rc 88。）这一环属 native 的静态数据发射；若在真 TU 里生效，
`EXPR_P` 一类宏会全盘读错 —— 是下一位接手的头号目标（只影响运行期语义，
不影响本轮的「编过」）。

**四只 TU 的新首错**（HEAD，四只并行复跑）：

* `c/c-decl.cc` rc 1（558 秒）→
  `cannot convert '__dcc_template_std_unique_ptr_deferred_diagnostic' to 'int'
  in built-in operator operand (使用点: operatorcvb)`；
* `c/c-parser.cc` rc 1（582 秒）→ 与上一句**逐字相同**；
* `c/c-typeck.cc` rc 1（750 秒）→ `invalid initialization of reference of type
  'const __dcc_template_poly_int_n1___dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n1 &'
  from expression of type
  '__dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n0'`；
* `c/gimple-parser.cc` rc 1（793 秒）→ `no match for 'operator|=' (operand types
  are '__dcc_template_generic_wide_int_wide_int_storage' and
  '__dcc_template_generic_wide_int_wide_int_storage')`。

**门禁**：lib 3908 passed（2 ignored，0 failed）/ integration 1783 passed
（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1274`）；
新增夹具一枚、集成测试一枚。

**残留**：

* 类模板静态 constexpr 数组成员的发射缺口（上面那枚最小复现），未在本轮改动。
* 本轮无法把 23:29 的日志反推到产出它的那枚提交（只能确定 `30ccd0bb` 与 HEAD
  都干净）；若要钉死闭合点，需逐枚重建回放，成本约 2.5 分钟/枚 + 2~8 分钟复测。

### 第 18 轮（续 19）：类模板静态 constexpr 数组的发射

**症状**（续 18 登记的头号残留，静默错值）：类模板的静态 constexpr 数组成员在
运行期被读时，dcc 把它当作一枚**未初始化的栈临时量**：

```cpp
template <int N> struct T { static constexpr int v[2] = { 3, 4 }; };
int gi = 1;
static int addr () { return 5; }
int main () { return T<0>::v[1] + T<0>::v[gi] + addr (); }
```

g++（gnu++17）交 `13`（4 + 4 + 5，与题面写的 `7` 不同：那是最小枚举形的值）；
dcc 修前交 `165`，且每次运行不同。`-S` 实证：修前产物里 `T<0>::v` 是
`lea -48(%r13)`（无名栈槽，既无符号也无 `.data`），修后是
`lea __dcc_template_T_n0_v(%rip)`；`nm` 修前无该符号，修后
`0000000000000004 V __dcc_template_T_n0_v`（弱定义，.data，2×4 字节）。
续 18 的最小枚举形（`enum E { A=1,B=2,C=3 }; … T<0>::v[1] + T<0>::v[gi] +
(int) addr()[2]`，gnu++14，带 `template <int N> constexpr enum E T<N>::v[];`）修前
g++ `7` / dcc `88`，修后两侧均 `7`。

**根因**（读侧已有、写侧缺一半，D369）：

1. 读侧是**对的**且早已落地：`CppExpr::TplStaticAccess` 对「static 且
   const / Method / 数组类型」的成员发 `HirExprKind::Global(符号)`
   （`build_expr`，本轮未改）；`symbol_link_name_with_plan` 的 `Field + is_static`
   臂按 `<类链接名>_<成员名>` 算名字。
2. 写侧从来不给**类内初值**这一形建实体。`build_class_member` 的静态成员分支
   只把标量初值折进 `static_const_values`（`const_fold_at_read_seam` 在使用点
   折成字面量，故标量不需要存储）；数组折不成单个字面量，存储是语义必需
   （[class.static.data]/1：静态数据成员是**有链接的对象**），但没有任何一条
   路径为它登记 `HirTopLevelDecl::Variable` + `global_var_inits`。
   于是 lower_ir 的全局表里查不到这个名字，codegen 落进 D368 那条
   「替引用者凭空分配一枚本地栈槽」的旧兜底 —— 不响、读栈垃圾。
3. 类外定义那条路（`constexpr int S::v[2] = {3,4};` / `static const int v[2];`
   + `const int S::v[2] = …;`）本来是好的（`static_data_member_def_linkage_name`
   → 命名空间变量），所以续 18 在 `-S` 里看到非模板类发 `lea S_v(%rip)`；
   但「类内初值 + 类外无初值复声明」这一形（`constexpr int S::v[2];`，GCC
   `tree-core.h:2398` 的 C++14 写法）只建出一枚全零 `.bss`，读 0 —— 同一缺口的
   非模板半边。本轮一并闭合：`struct S { static constexpr int v[2] = {3,4}; }`
   修前 `T<0>::v[1]+T<0>::v[gi]` = 0/栈垃圾，修后与 g++ 同值。

**修法**（只补写侧，不新增第二份求值/命名真源）：

* `Sema::register_static_array_member_definition`：静态数据成员带初值、类型是
  「元素为标量的数组」时，在**类作用域的外层**（命名空间/翻译单元，类外定义
  也在那里）登记一枚 `CxxSymbolKind::Variable`：
  * 名字取类外定义的同一拼写 `<类名>::<成员名>`，因此后续出现的类外复声明
    经 `global_var_redeclaration` 认成同一条实体（[basic.def]/2），不会造出
    第二枚同链接名符号；
  * 链接名由既有 `compute_linkage_name` → `static_data_member_def_linkage_name`
    → `static_data_member_symbol` 给出，与使用侧同一个函数；
  * `linkage = Vague`、`is_extern_decl = false`，`global_var_inits` 记类内初值，
    并 push `HirTopLevelDecl::Variable`。
* 判据 `static_array_member_needs_storage`：`Array` 且元素是
  Bool/Integer/Float/Enum/Wchar/Char16/Char32（与 `cpp_static_initializer` 的
  标量臂同一条集）。元素是类/指针/嵌套数组的形态**不改**：它们的静态初值折叠
  是另一条更宽的链，本轮不把「折不出」变成既有绿的硬错。
* 主模板定义体**不发射**（`template_def_params` 非空且不是实例类名时跳过）：
  其初值还含未代入的形参，真正的定义随每个实例类各带一份代入后的初值。
  不特判任何具体表名（`tree_code_type` 只是其中一个使用者）。
* `lower_ir::StaticObjectDef` 新增 `is_vague_linkage`，`native` 把它投到
  `ast::VarDecl::is_weak`（`symbols.rs` 注释早就写明「模糊链接（inline 变量 /
  模板静态数据成员）→ V/W」，此前变量侧写死 `is_weak: false`）。多 TU 实测：
  两个 TU 各含同一 `tree_code_type_tmpl<0>`，产物各是一枚 `V`，链接并跑与 g++
  同值（发强符号会 `multiple definition`）。
* 不登记 volatile 位：这类成员只能是 `constexpr`（[class.static.data]/5 +
  [dcl.constexpr]/1），也避开 D534 的「volatile 登记点只许七处」钉子。

**验证**：

* 最小复现（gnu++17）`-O0` / `-O2` 各跑 3 次，均 `13`，各次一致；gnu++14 枚举形
  各跑 3 次均 `7`（= g++）。
* 对照列：`static const int v[2]; + const int S::v[2] = {3,4};` → `8`（不变）；
  `static constexpr int v[2] = {3,4};`（仅类内初值）→ `4`（修前 `165`）；
  `static constexpr … + constexpr int S::v[2];`（类内初值 + 类外复声明）→ `8`
  （修前 `0`）。
* 新夹具 `cc1_static_constexpr_array_tpl.cpp` 按 GCC `tree-core.h:2393-2408` 的
  原样拼写（`tree_code_type_tmpl <0>::tree_code_type[(int) (CODE)]` 宏、
  类内初值 + 类外模板定义、非模板对照类、变量下标、取首地址后指针下标）。
  基线二进制上运行交 `12582912 12582912 12582912 / 0 0 0 / 29836 32765`（垃圾），
  修后与 g++ 逐字节相同 `0 2 2 / 11 22 22 / 1 3`；dcc 默认标准与 `-std=gnu++14`
  两配置都一致。
* 门禁：lib 3908 passed（2 ignored，0 failed）/ fixtures 全绿（`scanned=151`、
  `fixtures=1275`）；integration 1770 passed / 6 ignored / **14 failed**。
  这 14 条全部在 `tests/integration/c_lang.rs`（host gcc 诊断逐字对照族），
  **在未改动的基线上逐条复现**（stash 三份 `src/cpp/*.rs` 重建后跑整套：
  1769 passed / 15 failed，其中多出的一枚正是本轮新夹具 —— 它在基线上必然
  报垃圾值）。另两条 `d980_…` / `strict_aliasing_overflow_flags` 在整套并行
  下偶发、单跑通过，与本轮改动无关。

**残留（边界）**：

* 元素为**类 / 指针 / 嵌套数组**的类内静态 constexpr 数组仍按旧路（模板实例
  里仍是未初始化栈槽）。它们要的是 `cpp_static_initializer` 更宽的折叠面，
  与「必须有存储」是两件事，留待下一站。
* 实例类的静态**非数组**、非 const 数据成员仍不可路由
  （`static_field_entity_is_routable` 原样保留，D369 的另一半）。
* 实体落在 `.data` 而不是 `.rodata`：`ast::VarDecl` 的 `section`/`quals` 那两位
  本轮未接（值正确性不受影响）。
* 成员函数体里对**本类**静态数组成员的**裸名**读取（`v[i]` 而非
  `T<0>::v[i]`）仍报硬错 `field 'v' not in layout of class`（响而非静默），
  属 `static_field_entity_is_routable` 的实例类半边。

### 第 18 轮（续 20）：wide-int/poly_int 的转换与复合赋值算子

**登记的四只 TU 首错**（全部落在 `gcc/wide-int.h` / `poly-int.h` / `tree.h` 的
模板形状上，`build-dcc-cc1/log/`）：

* `c/c-typeck.cc`：`invalid initialization of reference of type
  'const __dcc_template_poly_int_n1___dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n1 &'
  from expression of type '…generic_wide_int___dcc_template_wide_int_ref_storage_n0_n0'`；
* `c/gimple-parser.cc`：`no match for 'operator|=' (operand types are
  '__dcc_template_generic_wide_int_wide_int_storage' and …)`；
* `c-family/c-pretty-print.cc`：`conversion from '…generic_wide_int_…_ref_storage_n0_n0'
  to non-scalar type '…generic_wide_int_wide_int_storage' in initialization`（使用点
  `pp_c_integer_constant`）；
* `c-family/c-ada-spec.cc`：同 pretty-print 那一句（`wide_int wi = wi::to_wide (i);`）。

四根因各配一枚最小复现（修前 dcc 拒、g++ 过；修后两侧逐值相同）。

**根因 1：同名重载的返回类型按实参个数唯一确定**（`tree.h:6400-6409` 的
`tree_to_wide_ref to_wide (const_tree)` / `wide_int to_wide (const_tree, unsigned)`）。
native 的 `infer_call_arg_ty` 先读 `infer_expr_ty` 的单值返回表（末条声明胜出 ⇒
`wide_int`），1 元调用于是被判成**同类拷贝初始化**（`why=copy_axis`），目标类的转换
构造模板从不物化 —— sema 只剩 `conversion from … to non-scalar type …`。修法：
`RefSink::fn_rets` 改记 `(形参个数, 返回类型)` 对；`infer_call_arg_ty` 在「同名多枚」
时用实参个数唯一筛一枚（[dcl.fct]/6，不是猜）。只收**类类型**返回：标量/指针若也在
这里补类型，会把 [temp.deduct] 的实参可行性与构造需求整片下游改成新信息。

**根因 2：多枚同元数重载的调用实参转换需求被整条掐掉**
（`wide-int-print.h:34-35` 的 `print_hex (const wide_int_ref &, char *)` 与
`(…, FILE *)`）。`request_call_arg_ctor_conversions` 的「唯一签名」判据只看**整条**
签名：两枚同元数就 `return`，首参那枚 `wide_int → const wide_int_ref &` 的转换构造
模板永不物化。修法：判据降到**形参位** —— 该位在所有同元数候选里逐字全等时，那一枚
转换无论选中哪条重载都要物化（[over.match.best]）；比较按剥引用后的书写形，折开别名
才相等的两枚走保守面（宁可少问一次，不替没被选中的候选造体）。

**根因 3：目标类的同元数构造按注入序选**
（`wide-int.h:1395` 的 `fixed_wide_int_storage<N>` 构造模板对每个 `T` 一枚特化）。
`rank_candidate_params` 只答**全表最差**那一格：`ref r (to_offset_ref (…), 0u)` 里
`int → unsigned` 是 `Inexact`，于是「首参精确」与「首参要一次用户转换」的两枚同在最差
档，阶梯全部落空后按「同元数取第一枚」回退 —— 候选顺序由注入序（HashMap 驱动）决定，
实测选中了 `extended_tree<131072>` 那枚，lower_ir 的引用绑定报
`reference binding a class … ('…wi_extended_tree_n128') object to …
('…wi_extended_tree_n131072') …, which is not a base class of it`（该转换在 C++ 里
**合法但更差**：目标类自己的转换构造能接住）。修法：`resolve_ctor_symbol` 的宽容回退
改按 [over.match.best]/2 的**逐位等级**取支配者（一位都不差于对手、且至少一位更好），
无唯一支配者（含并列、变参不可比）时仍按原有顺序退。

**根因 4：复合赋值的成员运算符模板**
（`wide-int.h:807-825` 的 `ASSIGNMENT_OPERATOR` 宏）。赋值家族被
`binop_tpl_op_code` 排除在「改写成自由函数调用」之外（写入语义不能换路），而
`CppDecl::Template` 在 sema 不建符号 ⇒ 类候选表里没有
`generic_wide_int<…>::operator|=`；同时实例 AST 里该成员带 `class: Some(实例名)`，
而 `decl_from` 只收 `class: None`（成员运算符不是自由函数）⇒ `{实例}::operator|=`
从未登记。修法：`a op= b` 在 native 按需登记 D426 的成员物化需求
（`binop_member_assign_op_demand`；`class_op_templates` 做 O(1) 预筛），实例类的运算符
模板按需登记（`register_instance_operator_template`；克隆上清空 `class`，宿主由登记键
给出）。**不** eager 登记：每枚实例都登记会让 `register_with_prefix` 的指纹 `retain`
把注册表变成 O(n²) 扫描（实测 gimple-parser 从 793 s 涨到 53 min 仍未结束）。

**修法落点**：`src/cpp/native.rs`（`fn_rets` 元数化、`infer_call_arg_ty` 元数筛选、
调用实参逐位判据、`ensure_ctor_for_init`/`register_ctor_request` 剥引用目标、复合赋值
成员运算符需求的按需登记、`as_member_fn_shape` 的 `OperatorFn` 臂）、
`src/cpp/template.rs`（`register_instance_operator_template` + `registered_instance_ops`）、
`src/cpp/sema.rs`（`resolve_ctor_symbol` 的逐位支配者）。`lower_ir.rs` **未改**。

**四只 TU 逐个复跑**（同一枚 `target/release/dcc`，串行）：

* `c-family/c-ada-spec.cc`：**rc=0**（211 s）——转绿；
* `c-family/c-pretty-print.cc`：**rc=0**（380 s）——转绿（`pp_c_integer_constant` 的
  引用绑定与后续 `extended_tree` 引用绑定两道都过）；
* `c/c-typeck.cc`：rc=1（863 s）→ 下一句独立首错
  `cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument
  (使用点: convert_for_assignment)`（与 wide-int 族无关）；
* `c/gimple-parser.cc`：**rc=124**（5400 s 超时，日志里零 error）——`operator|=`
  首错已消失，但该 TU 现在要走完整条链，90 分钟仍未出 `.o`；此前「793 s 首错」是
  早退读数，两者不可比。**性能残留**：需下一站按阶段定位热点（进程 RSS 稳定在
  ~534 MB、单核 99%，不是内存或死锁，是纯 CPU 长跑）。

**新夹具**（各一枚，`cpp_gcc_cross_check` 双编译器逐值对照）：

* `tests/fixtures/cpp/cc1_wideint_conv.cpp` —— 四根因各钉一形（同名重载返回类型 /
  两枚同元数重载首参一致 / 目标类同元数构造的逐位支配 / `poly_int` 与
  `ref_storage` 的引用绑定）；两编译器都打印 `42 5 2 42 2 5 / 42 5`，集成测试
  `cpp_cc1_wideint_conv`。
* `tests/fixtures/cpp/cc1_wideint_operators.cpp` —— 类模板与普通类的成员运算符模板
  （`operator|=` / `operator+=` / `operator-=`，注入的特化体必须真的执行）；两编译器都
  打印 `82 18`，集成测试 `cpp_cc1_wideint_operators`。

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1786 passed**（6 ignored，0 failed）/ fixtures 全绿（`scanned=151`、`fixtures=1277`）。
`D549` 的形状件（构造五条阶梯共用筛后表、可行性只问一次）原样通过 —— 新增的逐位
支配者读的仍是筛后的 `ctors`。

### 第 18 轮（续 21）：上下文布尔转换

**症状**：`c/c-decl.cc` 与 `c/c-parser.cc` 的首错同为
`cannot convert '__dcc_template_std_unique_ptr_deferred_diagnostic' to 'int'
in built-in operator operand (使用点: operatorcvb)`。使用点 `operatorcvb` 不是
`unique_ptr` 自己的 `operator bool`，而是 `gcc/c-family/name-hint.h:96` 的
`name_hint::operator bool` —— 它的体是
`return (m_suggestion != NULL || m_deferred != NULL);`，`m_deferred` 是
`std::unique_ptr<deferred_diagnostic>`。

**根因**：`m_deferred != NULL` 的另一侧是**空指针常量**（C++ 下 `NULL` 展开成
`0`，dcc 记为 `int`）。sema 的 `CppExpr::BinOp` 在「恰好一侧是类、另一侧是标量」
时把类操作数一律往**另一侧的类型**转换（`src/cpp/sema.rs` 的
`lhs_is_obj != rhs_is_obj` 臂，`udc_convert (obj, &tgt=int, …)`），于是试图找
`unique_ptr → int` 的转换函数。`unique_ptr` 只有 `explicit operator bool`
（替身头 `stdlib/headers/memory:111`）与**隐式** `operator T*()`（同文件
`:102`，D1110）—— 前者在相等比较这种**非语境**位置不进隐式转换候选，后者
不是 `int`，于是硬拒。g++ 相对这一形走的是 libstdc++ 的
`operator!= (const unique_ptr&, nullptr_t)`（[unique.ptr.special]，体即 `!__x`
的语境真值），所以两侧都能编过。

注意三处**已经正确**的旁证：`if (m_deferred)` / `!p` / `p ? a : b` 的语境布尔
转换（`coerce_condition_operand`）本就把 `explicit operator bool` 放行；`p == 0`
配「只有 `explicit operator bool`」的类 g++ 同样拒（相等比较不是 [expr.context]）；
`m_deferred != nullptr` 也一直能过（`NullPtr` 目标不触发 UDC）。缺的只是
**空指针常量这一格**。

**修法**：上面那条分支里，当 `op` 是 `==` / `!=`、另一侧是
`is_null_pointer_const`（[conv.ptr]/1 的唯一真源）、且目标不是
`CxxType::NullPtr` 时，把目标改记为 `bool`。类侧只要有一枚**隐式**转型函数
就能经 [conv.user]/1 的后半段叠指针→bool（替身头的 `operator T*()` 正走这一
路）；只有 `explicit operator bool` 的类仍与 g++ 同侧拒。语义上 `c op 0`
的真值与「隐式转换后的值是否为零」逐值相同（整型 / 浮点 / 指针 / 成员指针
一并成立），所以不改变其它类的既有读数。不特判 `unique_ptr`，也不新造
「相等比较是语境转换」的规则。改动只在 `src/cpp/sema.rs`。

**验证**：最小形
`struct U { void *p; explicit operator bool () const; operator void *() const; };
U u; u != 0;` 修前 dcc 报 `cannot convert 'U' to 'int' …`（g++ rc 0），修后
rc 0；只有 `explicit operator bool` 的 `struct P; P p; p != 0;` 修后仍 rc 1
（g++ 亦 rc 1，[over.built] 无可行候选）。name-hint 的成员形
（`m_suggestion != NULL || m_deferred != NULL`）修后 rc 0，运行期与 g++ 逐值
相同。

**两只 TU**（串行，同一枚 `target/release/dcc`）：

* `c/c-decl.cc`：rc=1，越过本错后下一句独立首错
  `cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument
  (使用点: implicit_decl_permerror)`（与 wide-int 族无关；`c/c-typeck.cc` 在
  续 20 停在同族的另一使用点）。
* `c/c-parser.cc`：rc=1，下一句独立首错
  `cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument
  (使用点: c_parser_struct_or_union_specifier)`。

两处都从「unique_ptr 布尔转换」推进到同一个独立族（`gcc_rich_location *` →
`unsigned long` 的实参转换），本轮的 `operatorcvb` 首错消失。

**新夹具**：`tests/fixtures/cpp/cc1_contextual_bool.cpp` —— 两半同钉：
（1）只有 `explicit operator bool` 的 `P` 走 `!p` / 三元（语境转换）；
（2）`std::unique_ptr<D>` 替身的 `g != NULL` / `g == NULL` / 成员形
`holder::has() { return m != NULL; }`（隐式 `operator T*()` → 空指针比较）。
两编译器都打印 `1 0 1 0 1 0`，集成测试 `cpp_cc1_contextual_bool`。

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1787 passed**（6 ignored，0 failed，较上轮 +1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1278`）。

### 第 18 轮（续 22）：指针不能转整型的重载可行性

**症状**：四只 TU 同一句首错
`cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument`
（使用点 `implicit_decl_permerror`（c-decl）/
`c_parser_struct_or_union_specifier`（c-parser）/
`convert_for_assignment`（c-typeck）；c-warn 在
`warn_tautological_bitwise_comparison`，源类型是两级派生的
`binary_op_rich_location *`）。

**真源**：`gcc/diagnostic-core.h:141-143` 的两枚 `error_at`
（`warning_at` / `permerror_opt` / `pedwarn` 同形），`location_t` 就是
`unsigned long`；`gcc/c-family/c-type-mismatch.h:112` 的
`binary_op_rich_location : gcc_rich_location : rich_location`。同文件
`:71-77` 的 `diagnostic_option_id` 是一枚**带 `(int)` 构造的类**，调用点交的
实参是枚举常量 ⇒ 第二形参位一次用户定义转换。

**根因**：`rank_candidate_params` 只答**整条签名最差**那一档。两枚同元数候选
的首参分别是 `location_t`（指针 → 整型，被记成 `Inexact`）与
`rich_location *`（上转型 `PtrUpcast`），但第二位同为
`Enum → diagnostic_option_id` 的 `User`，于是**两枚的整条等级都是 `User`**；
`pick_best_candidate` 的档位阶梯（Exact / Qualify / PtrUpcast /
PtrUpcastQualify）全部落空，`Inexact` 那一圈也够不到，最后按声明序取第一枚
—— 正是 `location_t` 那枚，选定之后 `coerce_to` 硬拒。

「指针族实参交进整型族形参」在 C++ 里根本没有隐式标准转换（[conv.ptr]/1 +
[over.match.viable]/1；那是 `reinterpret_cast` 的活），本不该留在候选表里。
`template.rs` 的 `scalar_param_rejects_pointer_arg`（D621）早给模板推导线立了
同一条，**sema 的候选筛这一座没有**。

**修法**：`src/cpp/sema.rs` 的 `candidate_cv_viable` 补上这条可行性轴：形参
不是引用、且是 `is_integral_dest_ty`（整型 / 浮点 / `wchar_t` / `char16_t` /
`char32_t` / 枚举，**不含 `bool`**）而实参是 `is_pointer_like_ty`（指针 /
数组 / 函数 / 成员指针）⇒ 这一枚候选不可行。两侧各问既有真源，不新写子集
判定；`bool` 目的留给 [conv.bool]（指针 → bool 合法），引用形参留给绑定那一条
轴（`T *&` 收 `T *` 合法）。清掉整型那一枚后指针重载成为**唯一**可行候选，
与声明序无关；若**所有**候选都是这一形，筛仍「原样交回整张表」，调用点发它
自己那句转换诊断 —— 不新增拒绝面。

**验证**：最小形（`diagnostic_option_id` 同形的类 + 枚举实参 + 两级派生指针）

```cpp
typedef unsigned long location_t;
struct rich { int x; };
struct oid { oid (int); };
enum opt { OPT_W };
bool at (location_t, oid, const char *, ...);
bool at (rich *, oid, const char *, ...);
struct gcc_rich : rich {};
void f (gcc_rich *r) { at (r, OPT_W, "x", 1); }
```

修前 dcc 报上面那句（g++ rc 0），修后两编译器都收。反面对照旧：只有
`location_t` 一枚时 dcc 仍拒（g++ 亦拒）；`void f (long); f (p);` 仍拒；只有
`bool` 形参时 `f (p)` 仍走 [conv.bool] 收。

**四只 TU**（串行、同一枚 `target/release/dcc`）：

* `c/c-decl.cc`：rc=1（约 585 s）→ 下一句独立首错
  `member 'insert' not found`；
* `c/c-parser.cc`：rc=1（约 630 s）→
  `unsupported opaque declaration: gt_pch_p_8c_parser (__attribute__ ((__unused__))`；
* `c/c-typeck.cc`：rc=1（约 805 s）→
  `invalid initialization of reference of type 'const __dcc_template_poly_int_n1___dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n1 &' from expression of type '__dcc_template_generic_wide_int_wide_int_storage'`
  （wide-int 族另一形：源类型是 `wide_int_storage` 而不是续 20 登记的
  `ref_storage<0,0>`）；
* `c-family/c-warn.cc`：rc=1（约 490 s）→
  `address of complex expression`。

四只 TU 的「指针 → 整型」首错全部消失。

**新夹具**：`tests/fixtures/cpp/cc1_pointer_integer_overload.cpp` —— 定长（整型
那枚**声明在前**，与 `diagnostic-core.h` 同序）/ 变参（`…` 逐字同形）/ 两级
派生末梢 / 指针 → `bool` 反面对，四形同钉；两编译器都打印 `2 2 2 1`，集成测试
`cpp_cc1_pointer_integer_overload`。

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1788 passed**（6 ignored，0 failed，较上轮 +1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1279`）。

### 第 18 轮（续 23）：替身 insert 与 char 赋值

**症状**（续 22 登记的两只 TU 首错）：

```
c/c-decl.cc:            member 'insert' not found
c-family/c-attribs.cc:  conversion from 'char' to non-scalar type 'string'
                        in assignment (使用点: build_attr_access_from_parms)
```

两处都不在 `hash_set` / `hash_map` / `vec` 替身上，而是 `<string>` 替身
（`src/cpp/stdlib/headers/string`）缺成员 —— 与「续 11」的 `length ()` 同一族。

**族一：`std::string::insert`（c-decl）**

真源 `c/c-decl.cc:6395` 的 `get_parm_array_spec`（`std::string spec`）：

```cpp
spec.insert (0, "[");
```

即 [string.modifiers]/2 的 `basic_string& insert(size_type pos, const CharT* s)`。
替身原先完全没有 `insert`，native 后端在成员查找处报 `member 'insert' not found`
（该错不带使用点），整份 c-decl.o 丢失。C 运行时没有原地插入，替身按
「`dccpp_string_new` 新缓冲 + 前缀 + 插入串 + 后缀」拼好后整体换掉 `p_`，
与 ctor / `assign` 复用同一组 `dccpp_string_*` 真源；只加**一枚**语料用到的
`(size_t, const char*)` 重载，不扩面。

**族二：`std::string::operator=(char)`（c-attribs）**

真源 `c-family/c-attribs.cc:5831` 的 `build_attr_access_from_parms`：

```cpp
spec = '+';
```

即 [string.op=]/2 的 `basic_string& operator=(charT c)`。替身原先只有
`operator=(const char*)` 与 `operator=(const string&)` 两枚：`char` 既不能转
指针，也没有 `string(char)` 构造，sema 于是把它当成「char → 非标量 string 的
拷贝赋值」而硬拒。补一枚 `operator=(char)`（`clear` + `push_back`），同样
复用既有 C 运行时时源。

**验证**（两枚最小复现，g++ rc=0；修前 dcc 各报上面那句）：

```cpp
std::string spec = "2]"; spec.insert (0, "[");   // 运行值 3
std::string spec;        spec = '+';              // 运行值 1
```

修后 dcc 两枚 rc=0，链接 `dccpp_runtime.c` 运行后与 g++ 逐值相同（`3` / `1`）。

**两只 TU**（串行、同一枚 `target/release/dcc`）：

* `c/c-decl.cc`：rc=1（约 600 s）→ 下一句独立首错
  `cannot convert 'c_declspec_word' to 'const c_declspec_word[6]' in
  initialization (使用点: grokdeclarator)`；
* `c-family/c-attribs.cc`：rc=1（570 s）→ 下一句独立首错
  `member 'resize' not found`（即续 11 残留登记的 `resize` / `operator[]`
  缺席，独立缺陷，本轮按「只修首错」纪律未动）。

**新夹具**：`tests/fixtures/cpp/cc1_stdlib_shim_gaps.cpp` —— 两形同钉，都用
unevaluated 的 `decltype`（本夹具由 host `gcc` 链接，不带 libstdc++ 也不带
dccpp 运行时，`decltype` 不产生任何 `std::string` 运行期引用；另备
`__gxx_personality_v0` 空桩，与续 11 夹具同款）。取链式 `size ()` 的
`sizeof`（两编译器都是 `size_t` = 8）而非直接取 `insert` 返回的 `string&`，
因为两侧 `std::string` 布局不同（libstdc++ 32 字节 / 替身 8 字节）。
两编译器都打印 `8 8`，集成测试 `cpp_cc1_stdlib_shim_gaps`。旧 header 回退
验证：`insert` 一形报 `member 'insert' not found`；单独去掉 `operator=(char)`
一形报 `conversion from 'char' to non-scalar type 'string' in assignment`。

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1789 passed**（6 ignored，0 failed，较上轮 +1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1280`）。

### 第 18 轮（续 24）：string::resize 与数组初值

**症状**（续 23 登记的两只 TU 下一句首错）：

```
c-family/c-attribs.cc:  member 'resize' not found
c/c-decl.cc:            cannot convert 'c_declspec_word' to
                        'const c_declspec_word[6]' in initialization
                        (使用点: grokdeclarator)
```

两处互不相关：前者仍是 `<string>` 替身的缺口（与续 11 的 `length`、续 23 的
`insert` 同一族），后者是 dcc 自己的聚合初值判据把**整枚花括号表**当成了
一枚标量源。

**族一：`std::string::resize` 与 `operator[]`（c-attribs）**

真源 `c-family/c-attribs.cc:5833/5838/5867/5870`（`build_attr_access_from_parms`）：

```cpp
size_t specend = spec.length ();
int len = snprintf (NULL, 0, "%c%u%s", ...);
spec.resize (specend + len + 1);
sprintf (&spec[specend], "%c%u%s", ...);
spec.resize (specend + len);
```

即 [string.capacity]/4 的 `resize(size_type)` / `resize(size_type, charT)` 与
[string.access]/1 的 `charT& operator[](size_type)`。第一位 `resize` 先把长度
扩到 `specend+len+1`（新格填空字符），`sprintf` 经 `operator[]` 交出的**可写**
首地址直接写进缓冲区，第二位 `resize` 再把长度截短一码（丢掉 `sprintf` 补的
`'\0'`）—— 所以替身里增长分支填 `c`、缩短分支只改长度并补 `'\0'` 就与标准同义，
第二位 resize 落在缩短分支，不会覆盖刚写进去的文本。

修法：C 运行时新增两枚真源
`dccpp_string_resize(s, n, c)` 与 `dccpp_string_data_mut(s)`（后者交回
`s->data` 的**非 const** 指针，SSO / 堆两种模式都指向真实缓冲区）；替身头补
两枚 `resize` 与一枚非 const `operator[](size_t) -> char&`，只补语料用到的形，
不扩面。

**族二：局部 `const enum` 数组的聚合初值（c-decl）**

真源 `c/c-decl.cc:7651`（`grokdeclarator`）：

```cpp
const enum c_declspec_word ignored_quals_list[] =
  { cdw_const, cdw_volatile, cdw_restrict, cdw_address_space,
    cdw_atomic, cdw_number_of_elements };
```

最小复现（g++ rc=0）只需七行：

```cpp
enum E { A, B, C };
int f (int x) { const E a[] = { A, B, C }; return (int) a[x]; }
```

**根因**：`build_expr` 把 `CppExpr::InitList` 定成**首元素**的类型（该臂注释
自己写着「简化」），于是声明圈拿到的初值是一枚 `E`，随后照既有口径把它交给
`coerce_to` → `scalar_conversion_rejection`。`int` 元素数组不触发：源是整型，
判据各臂都不认领，落到 `udc_convert` 原样交回；枚举源则撞进
`[conv.prom]/3` 那一支 —— 目的既不是同一枚举、也不是算术目的，于是硬拒成
`cannot convert 'E' to 'const E[3]' in initialization`。数组目的的逐元素交付
本来就归 `deliver_data_list_*` / `emit_agg_place`（那两处已按元素交付、也已在
前面的 `deliver_data_list_init` 里跑过），整枚列表不需要「转换到数组类型」
这一问。

**修法**（`src/cpp/sema.rs` 的 `scalar_conversion_rejection`）：数组目的
与既有 `...` / `void` 豁免同一格 —— `[conv]` 里根本没有「转换到数组类型」
这一档，本判据对它交 `None`。语义上这是让路而非放宽：非枚举元素的数组初值
修前走的也是这条「无判据」的路，读数不变；显式边界 / 非 const 两形同时被
钉进夹具。

**验证**：

* 最小复现 9 形（无界 / 显式边界、const / 非 const、`x` 变量下标）修前全部
  报上面那句，修后全部 rc=0 并运行正确；`int` 元素对照形修前修后都绿。
* `resize` / `operator[]` 的运行期语义用一枚实测（`"ab"` → resize(5) →
  resize(2) → resize(4,'x') → `sprintf(&s[5], "yz")` + 两次 resize）对照
  libstdc++：两编译器逐字相同 `5 2 4 a b x x` / `abxxqy`。
* 夹具：`cc1_stdlib_shim_gaps` 扩到四形（`decltype` 取 `resize` 两枚的可调用性
  与 `&s[0]` 的指针类型，打印 `8 8 4 4 8`）；新增
  `cc1_array_init_from_enum`（打印 `4 0 24 36`，含无界数组的 `sizeof` 定界）。
  集成测试只新增 `cpp_cc1_array_init_from_enum`，shim 夹具复用既有
  `cpp_cc1_stdlib_shim_gaps`。

**两只 TU**（串行、同一枚 `target/release/dcc`）：

* `c-family/c-attribs.cc`：rc=1（约 700 s）→ 下一句独立首错
  `address of complex expression`（不带使用点）；
* `c/c-decl.cc`：rc=1（约 740 s）→ 下一句独立首错
  `undeclared identifier: __unused__ (使用点: gt_ggc_mx)`。

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1790 passed**（6 ignored，0 failed，较上轮 +1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1281`）。

### 第 18 轮（续 25）：GTY 尾随属性与左值取址

**症状**（续 24 登记的三只 TU 首错，四只 TU 本轮复测）：

```
c/c-decl.cc:            undeclared identifier: __unused__ (使用点: gt_ggc_mx)
c/c-parser.cc:          unsupported opaque declaration:
                        gt_pch_p_8c_parser (__attribute__ ((__unused__))
c-family/c-attribs.cc:  address of complex expression
c-family/c-warn.cc:     address of complex expression
```

前两条同源：GCC 生成的 `gt-c-c-decl.h` / `gt-c-c-parser.h` 把
`ATTRIBUTE_UNUSED`（展开为 `__attribute__ ((__unused__))`）放在**声明符内侧**的
三个位置 ——

```cpp
void gt_ggc_mx (struct c_token& x_r ATTRIBUTE_UNUSED);      // 形参声明符之后
void gt_pch_p_8c_parser (ATTRIBUTE_UNUSED void *this_obj, …); // 形参说明符之前
struct c_token * ATTRIBUTE_UNUSED x = &x_r;                  // `*` 与声明符名之间
```

后两条同源：`gcc/tree.h:6816` 的 `int_bit_position`

```cpp
return ((wi::to_offset (DECL_FIELD_OFFSET (field)) << LOG2_BITS_PER_UNIT)
        + wi::to_offset (DECL_FIELD_BIT_OFFSET (field))).to_shwi ();
```

**根因族一：声明符位置的属性没有被消费点覆盖**

* `finish_type_layers` 的 ptr-operator 圈只认 cv / `*` / `__restrict`。`*` 之后
  的属性词被当成声明符名（`expect_ident` 取到 `__attribute__`），随后
  `((__unused__))` 成了它的实参表 ⇒ sema 报 `undeclared identifier: __unused__`
  （c-decl），类内分发器同时在「函数 vs 变量」前瞻里按 `j += 1` 跨属性（多 token
  段），`__attribute__` 被误判成函数名 ⇒ `unparsable class member declaration`。
* `parse_param_list` 在 `parse_mangle_type` 之前没有属性消费点 ⇒ 整个函数声明
  降级 Opaque（c-parser）。
* `parse_declarator_ptr_layers`（逗号之后的声明符）与函数指针声明符的两条尾部
  （命名空间 / 局部）没有 `skip_gnu_suffixes` ⇒ `void (*p)(void)
  __attribute__((…));` 整条降级 Opaque。

**修法**：属性一律交回既有唯一消费点 —— `skip_leading_attributes`
（[dcl.decl] ptr-operator / parameter-declaration 的 attribute-specifier-seq）
与 `skip_gnu_suffixes`（声明符尾缀）。落点：`finish_type_layers`、
`parse_declarator_ptr_layers` 的循环头各一处；`parse_param_list` 的形参循环头；
`parse_global_fnptr_decl` 与 `try_parse_paren_fnptr_declarator` 的 init 之前；
类内 `parse_member_decl` 的「函数 vs 变量」前瞻把 `j += 1` 换成
`attribute_specifier_seq_end_at` 的配平终点。属性语义仍是 no-op，未新增第二份
属性解析器。

**根因族二：同名**非模板**运算符按名字整体压掉运算符模板**

`binop_tpl_site` 的旧门控是 `plain_fns.contains (sym_name)`：只要 TU 里出现过
**任意**一枚非模板 `operator+` / `operator<<`（本仓 `<string>` 替身的
`operator+ (const string&, const char*)`、`system.h` 带进来的标准库同名重载），
**所有** `+` / `<<` 的模板改写就被关掉。`wi::generic_wide_int` 的
`operator+` / `operator<<` 因而退回 sema 的内建二元运算并按**类类型**记账
（`lower_binary_op` 的 result 兜底取左操作数类型），`.to_shwi ()` 的隐式 `this`
（`AddressOf(BinaryOp{Class})`）在降级层报 `address of complex expression`。
同一个 TU 里的 `int_bit_position` 因此三只 TU 同时红。

三处配套缺口（缺一即复发）：

1. **候选按实参筛**：`plain_fns` 命中时不再一律交回，而是复用既有
   `plain_overload_not_worse`（D374/D1192 的普通重载优先真源）逐实参判可行；
2. **运算符形参表登记**：`CppDecl::OperatorFn { class: None, .. }` 的 seed 只记
   名字、不记 `fn_params`，于是上一条永远「判不出」⇒ 一并登记签名；
3. **实例返回类型进当前 env**：内层 `<<` 已改写成实例调用，外层 `+` 的
   `infer_call_arg_ty` 需要知道那枚实例的返回类型。首次请求发生在**另一枚函数**
   的 env 里，去重击中 (`seen_fn`) 时旧代码直接 return，当前 env 拿不到 ret ⇒
   外层 infer-fail。去重分支补一次 `env.fn_ret.insert(实例名, ret)`；再在推导前
   用 `resolve_member_aliases` 把实例签名里的依赖成员别名
   （`typename wi::binary_traits<T1,T1>::operator_result`）折到具体类 ——
   与 D212 的 `resolve_type_chain` 同一真源，不另写判据。

**验证**（最小复现，g++ 均 rc=0；修前 dcc 各报上面的原句）：

* 三种属性位置各一枚；`void (*p)(void) __attribute__((__unused__));`、
  `int * __attribute__((__unused__)) m;` 同绿；
* 同名非模板 `operator+`/`operator<<` + 另一枚类型的模板 `+`/`<<`
  （返回类型写成依赖成员别名）⇒ 修前 `address of complex expression`，修后模板
  被选中且逐值正确；`string + const char*` 一类普通重载仍走 sema。

**四只 TU**（串行、同一枚 `target/release/dcc`）：

* `c/c-decl.cc`：rc=1（约 12 min）→ 越过 `__unused__`，下一句独立首错
  `unknown class type: __dcc_template_struct vec_c_token_va_gc`（elaborated tag
  拼写进了实例名，独立缺陷）；
* `c/c-parser.cc`：**rc=0**（约 29 min，3 024 264 B 目标文件）—— 转绿；
* `c-family/c-attribs.cc`：**rc=0**（约 9.5 min，1 162 032 B）—— 转绿；
* `c-family/c-warn.cc`：**rc=0**（约 13 min，1 361 744 B）—— 转绿。

**新夹具**：`cc1_gty_unused_attr.cpp`（三种属性位置 + 函数指针/成员尾随属性，
逐值 `t.x == 3 && p.tok.x == 7 && *h.p == 42`）与
`cc1_address_of_lvalue_expr.cpp`（同名非模板运算符 + 依赖成员别名的模板
运算符，`((a << 3) + b).get () == 42`、普通重载 `(p + q).v == 10`），都走
`cpp_gcc_cross_check` 双编译器逐值对照。

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1792 passed**（6 ignored，0 failed，较上轮 +2 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1283`）。cc1 前端 35 只 TU 已转绿 **23** 只。

### 第 18 轮（续 26）：实例名里的 elaborated template-id

**症状**（续 25 登记的 `c/c-decl.cc` 首错）：

```
unknown class type: __dcc_template_struct vec_c_token_va_gc
```

实例名里带着**含空格**的 `struct vec`，说明合成实例名是从带 tag 的书写形态铸出来的。
真源是 GCC 生成的 `build/gcc/gt-c-c-decl.h:2311`（`c-decl.cc` 末尾
`#include "gt-c-c-decl.h"`）把 class-template-id 写成 **elaborated type specifier**：

```cpp
struct vec<c_token,va_gc> * x ATTRIBUTE_UNUSED = (struct vec<c_token,va_gc> *)x_p;
```

**最小复现**（g++ rc=0；dcc 修前逐字报上面的首错）：

```cpp
struct token { int t; };
struct va_gc { };
template <typename T, typename A> struct vec { T *p; int n; };
struct wrapper { struct vec<struct token, struct va_gc> *v; };
```

**根因**：`parse_mangle_type_depth` 对 `class-key ident` 那一支为 legacy C 输出把
关键字与 tag 一起存进 `full_name`（`Class("struct vec")`），而后面 template-id 那一支
直接 `let tpl_name = full_name.clone()` —— tag 于是成了**模板名**的一部分，进入
注册表查找、实参推导与实例名铸造三条下游：

* `canonical_name("struct vec")` 查不到登记名 `vec` ⇒ `instantiate_class` 返回 None
  （`reg.find` 也落空 ⇒ 连「模板实参推导失败」的硬错都不报，静默跳过）；
* `instantiated_class_name` / `type_key` 把 `::` 摊平却不剥 tag ⇒ 实例名
  `__dcc_template_struct vec_token_va_gc`（C 标识符非法）；
* 成员声明里的 `Template{name:"struct vec"}` 被 `replace_template_type` 换成这枚
  从未登记过的类名 ⇒ sema 报 `unknown class type`。

按 [dcl.type.elab]/1 + [temp.type]/1，`struct vec<T,A>` 与 `vec<T,A>` 是同一个
class-template-id，tag 只是语法修饰（与续 7 的 `fold_arg` 剥 `Class` 实参 tag、
续 13 的 `redecorate_elaborated_args` 同一口径）。

**修法**（单点、无第二套判据）：`parse_mangle_type_depth` 铸 `tpl_name` 时复用唯一
真源 `sema::elaborated_tag_name` 剥掉 `struct`/`class`/`union`/`enum` 前缀。语法层
仍如实记录 `Class("struct X")`（C 输出与 sema 的 [dcl.type.elab]/2 首引登记需要它），
只有 **class-template-id 的模板名**在入口归一到裸名 —— 身份换算侧
（`fold_arg`/`type_key`）逐字不变。

**验证**：新夹具 `cc1_elaborated_tpl_id.cpp` 走 `cpp_gcc_cross_check`，覆盖四种书写点
（成员声明类型、局部变量类型、C 风格 cast、`class` 键同形）与 `sizeof (struct vec<…>)`，
并用「elaborated 形 ↔ 裸形」的指针互赋钉住同一实例身份；两编译器输出逐字一致
（`3 4 9 16`，rc=0）。

**TU 复测**（串行、同一枚 `target/release/dcc`）：`c/c-decl.cc` rc=1（约 14 min）——
越过本族首错，下一句独立错误（如实转报，未修）：

```
too many arguments to function 'gt_pch_nx' (3 of 1 parameters supplied)
[candidate parameters: (bool)] (使用点: __dcc_tplfn_gt_pch_nx_535_c_token_va_gc)
```

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1793 passed**（6 ignored，0 failed，较上轮 +1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1284`）。cc1 前端 35 只 TU 仍为 **23** 只绿（`c-decl.cc`
推进到新错误，未转绿）。

**残留**：下一句是 `gt_pch_nx (x)`（`build/gcc/gt-c-c-decl.h:1302`，`x` 的类型为
`vec<c_token,va_gc> * const`）。按 `gcc/vec.h:1466-1500`，候选集应有
`gt_pch_nx (vec<T, A, vl_embed> *)` 一族函数模板，而 dcc 报出的候选表只剩
`[candidate parameters: (bool)]`（`gcc/ggc.h` 的普通内联重载）—— 说明这些函数模板在
收集/推导阶段整批落空, 与本轮无关, 下一轮单独定位。

### 第 18 轮（续 27）：gt_pch_nx 的模板重载可见性

**症状**（续 26 登记的 `c/c-decl.cc` 首错，逐字）：

```
too many arguments to function 'gt_pch_nx' (3 of 1 parameters supplied)
[candidate parameters: (bool)] (使用点: __dcc_tplfn_gt_pch_nx_535_c_token_va_gc)
```

**最小复现**（8 行，g++ rc=0）：

```cpp
inline void h (bool) { }
template<typename T> void f (T *v)
{
  extern void h (T *, int, int);
  h (v, 1, 2);
}
void drive () { int x = 0; f (&x); }
```

修前 dcc 逐字报同一句（`(使用点: __dcc_tplfn_f_0_int)`）；**非模板**同形也红
（`void driver (int *v) { extern void h (int *, int); h (v, 1); }`），所以这不是模板
一族的问题。按 `vec.h` 真形（主模板 + 第三位默认 `typename A::default_layout` +
`vl_embed` 偏特化 + 3 参模板体里的 `extern` 声明）的 22 行版同样逐字复现
（`__dcc_tplfn_gt_pch_nx_0_c_token_va_gc`）。

**根因**：块作用域 `extern` 函数声明的名字**从未进入任何作用域**。

* `parse_stmt` 的 `at_block_extern_function()` 分支（`src/cpp/parser.rs`）把整条声明
  按括号配平吞成 `ExternDecl(OpaqueStmt(""))`（注释写着「dcc 不建模它，但必须整条吃
  干净」）；sema 的 `CppStmt::ExternDecl` 臂对非 `LocalVar` 负载同样只发一条 `Null`。
* 这一吞在 `extern void gt_ggc_mx (T &);` 那类「目标重载在别处另有声明」的用法上
  无害（`vec.h` 的 `gt_ggc_mx` / `gt_clear_cache` 一族），但
  `gcc/vec.h:1466-1500` 的
  `gt_pch_nx (vec<T, A, vl_embed> *, gt_pointer_operator, void *)` 体里那条
  ```cpp
    extern void gt_pch_nx (T *, gt_pointer_operator, void *);
  ```
  是该重载的**唯一**来源：`build/gcc/gt-c-c-decl.h` 把非模板的
  `void gt_pch_nx (struct c_token* x, …)` **定义**排在
  `gt_pch_p_18vec_c_token_va_gc_`（使用点，`gt-c-c-decl.h:2306`）**之后**（2318 行）。
* 于是实例体（`T = c_token`）里那次调用
  `gt_pch_nx (&((*v)[i]), op, cookie)` 的候选集只剩 `gcc/ggc.h:358` 的
  `inline void gt_pch_nx (bool)`，按 1 形参拒 3 实参。`vec.h` 的函数模板本身**在**
  候选集里（早已登记）—— 只是 `vec<T, A, vl_embed> *` 对 `c_token *` 推导失败，
  这一支本来就只该落到那条 `extern` 声明上（续 26 的候选表只剩 bool，正是因为它
  是唯一的**普通**函数，模板候选被推导剔除后不进诊断）。

按 [basic.scope.pdecl]/7 + [basic.link]/6：块作用域的函数声明声明的是**最内层命名
空间作用域**的同一函数，名字必须可见、链接性由那条命名空间声明决定。

**修法**（parser 建节点 + sema 按命名空间登记，各一处）：

* `parse_stmt` 的块作用域 `extern` 函数分支先试解析签名（新
  `parse_block_extern_fn_decl`：`parse_mangle_type` + 可选 `::` 限定名 +
  `parse_param_list` + 尾缀 `skip_specifiers` / `skip_gnu_suffixes` + `;`），成功则
  产出 `ExternDecl(Decl(FreeFn { body: is_decl }))`；失败（函数指针变量
  `extern void (*p)(void);`、缺分号等）**回退**到修前的整条吞食 —— 词法状态用既有的
  `clone_state_for_init` / `restore_state_for_init` 快照回卷，旧行为逐字不变。
* sema 的 `CppStmt::ExternDecl` 臂新增一格：负载是 `CppDecl::FreeFn` 时，把
  `current_scope` 切到**最近的命名空间/全局作用域**（与同一臂里变量形态的
  `saved_scope = self.global_scope` 先例同一口径），复用顶层同一条 `build_decl`
  登记纯声明（`find_fn_redeclaration` 把后面的同签名定义并进同一符号），然后发一条
  `Null` 语句。名字因此对后续调用可见，链接名也与命名空间里的定义是同一枚符号。

没有新增第二套「函数声明登记」逻辑；也**不**把声明拉平进 `stmt_hoisted_decls` ——
那会把依赖模板形参的 `T *` 排到 TU 前端，`T` 不在作用域里。

**验证**：新夹具 `cc1_gt_pch_tpl_overload` 走 `cpp_gcc_cross_check`，按 `vec.h` 的真形
复刻（主模板 + 默认第三位 `typename A::default_layout` + `vl_embed` 偏特化 + 3 参模板
体里的 `extern` 声明），并让 `gt_pch_nx (c_token *, …)` 的定义排在使用点**之后**
（与 `gt-c-c-decl.h` 同序），同时保留 1 参 `gt_pch_nx (bool)` 与之共存。两编译器逐值
一致：`3 110 120 130`，rc=0。修前该夹具在 `-fsyntax-only` 阶段即报上面那句；
w1..w7 / x1..x9 的十六枚最小件里，除「不带 `extern` 的块作用域函数声明」
（`void h (int *, int);`，仍是 `OpaqueStmt`，见残留）外全部转绿。

**TU 复测**（串行、同一枚 `target/release/dcc`）：`c/c-decl.cc` rc=1（约 12 min）——
越过本族首错，下一句独立错误（如实转报，未修）：

```
'm_entries' is a private member of '__dcc_template_hash_table_c_struct_hasher_n0_xcallocator'
```

**门禁**（`LC_ALL=C`）：lib **3908 passed**（2 ignored，0 failed）/ integration
**1794 passed**（6 ignored，0 failed，较上轮 +1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1285`）。cc1 前端 35 只 TU 仍为 **23** 只绿（`c-decl.cc`
推进到新错误，未转绿）。

**残留**：不带 `extern` 的块作用域函数声明（`void h (int *, int);` 直接写在体内）仍
降级 `OpaqueStmt` —— 本轮只接管 `extern` 形（GCC 语料里 `vec.h` / `hash-table.h` 一族
只用后者）；`CppStmt::Decl(CppDecl::FreeFn)` 在**普通语句位置**仍不建模（只有
`ExternDecl` 包裹的那一枚会登记）。属性 `alias` / `weak` 在块作用域声明上不读取
（旧行为同样忽略）。

### 第 18 轮（续 28）：实例类的访问控制上下文

**症状**（续 27 登记的 `c/c-decl.cc` 首错，逐字）：

```
'm_entries' is a private member of '__dcc_template_hash_table_c_struct_hasher_n0_xcallocator'
```

**最小复现**（g++ rc=0；dcc 修前逐字报同一句）：

```cpp
template <typename D> class HT {
  int m;
  template <typename E> friend void gt_ggc_mx (HT<E> *);
public:
  HT () : m (7) {}
};
template <typename E> void gt_ggc_mx (HT<E> *h) { int x = h->m; (void)x; }
int main () { HT<int> h; gt_ggc_mx (&h); return 0; }
```

**根因**：`template <…> friend …` 的**模板头被整条吞掉**（`parse_member_decl` 的
D327 臂只 `bump` 头再按普通成员解析），产物是一条裸 `FreeFn`，与「非模板 friend」逐字
同形。sema 于是按**具体函数**登记它（符号 297，形参还是从依赖的 `HT<E>` 误铸出来的
实例 `__dcc_template_HT_E`），而使用点是另一枚特化符号 299
(`__dcc_tplfn_gt_ggc_mx_1_int`)。`friend_grantors_of(299)` 查不到任何类 ⇒ 访问检查
按「无类上下文」直接拒。临时探针（`DCC_FRIEND_DEBUG`，已撤）的读数：

```
[friend-reg] class=__dcc_template_HT_int name=gt_ggc_mx sym=297 params=["__dcc_template_HT_E *"]
[access-deny-none] owner=__dcc_template_HT_int fn=(299, "__dcc_tplfn_gt_ggc_mx_1_int", [])
                   owner_friends=[(297, gt_ggc_mx, HT<E> *)]
```

按 [temp.friend]/1，`template <…> friend` 授予的是该函数模板**全部特化**的访问权；
类模板的类体逐实例展开，所以「`hash_table` 的友元」对它的**每个实例**都成立。用符号
id 记账注定对不上，必须按**模板名**记账。

**修法**（parser 一处、sema 两处，不新增第二套模板头解析）：

* parser：D327 的 `MemberTemplateEntity::Friend` 臂不再吞头，改为置
  `tpl_entity_via_member_arms` 后交 `parse_template_decl(false)` —— 复用既有唯一头部
  机器（形参表 / requires / 全特化前瞻），实体仍由 `parse_member_decl` 的 friend 臂读；
  随后 `mark_friend_tpl` 把 `Template { FreeFn }` 的实体改写成
  `MemberFn { is_friend: true }`。`Template { MemberFn { is_friend: true } }` 是
  「友元函数模板」的**唯一形状**（普通成员函数模板是 `Template { FreeFn }`，二者不再
  混淆）；`friend class/struct X;` 的哨兵 MemberFn 也被裹进 Template，sema 同一臂拆壳。
* sema `ClassInfo`：新增 `friend_fn_templates: Vec<String>`。`build_class_member`
  入口把两种外壳（裸 `MemberFn{is_friend}` / `Template{MemberFn{is_friend}}`）拆开：
  哨兵名照旧进 `friend_classes`，普通名字进 `friend_fn_templates`。这条臂在**参数转换
  之前**返回，顺带消掉旧路径误铸 `HT<E>` 实例与「`unknown class type: T`」的假拒。
* sema `current_fn_is_friend_of`：新增「当前函数是 owner 体内某个友元函数模板的特化」。
  特化名由 `tplfn_c_name` 铸成 `__dcc_tplfn_<flat 模板名>_<候选下标>_<实参…>`，按注册表
  `candidates_named(模板名)` 的**候选下标**做前缀匹配 —— 用下标限定匹配边界，模板名
  互为前缀（`f` 与 `f_2`）时不会误认。

实例与 primary 的「同一上下文」**无需**再补：sema 建实例类时 `current_class` 就是实例
类，字段 owner 也是实例类，`ctx == owner` 已成立（夹具的成员函数 / 成员模板两形钉住）。

**验证**：新夹具 `cc1_instance_access_control` 走 `cpp_gcc_cross_check`，覆盖两个不同
实例各带同一份好友声明、实例成员函数、成员模板、`friend struct` 读 private；两编译器
逐值相同：`2 1 11 107 1 2 3 3`，rc=0。反向用 `native_hir_of_src` 单测
（`cc1_instance_access_control_covers_friend_templates_only`）钉住「同名但**不是友元**
的另一枚函数模板读同一实例 private 仍须被拒」，防止退化实现按名字整体放行。

**TU 复测**（串行、同一枚 `target/release/dcc`）：`c/c-decl.cc` **rc=0**（约 27 min，
`obj/c_c-decl.o` 1.28 MB、ELF relocatable，日志 0 条 `^error`）—— 本站**转绿**，cc1 前端
**24/35**（较上轮 +1）。没有下一句首错：该 TU 已经编过。

**门禁**（`LC_ALL=C`）：lib **3909 passed**（2 ignored，0 failed，+1 为新单测）/
integration **1795 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1286`）。另：D578 形状闸的 `is_pure_virtual: false,` 计数
7 → 8 —— 新增的「模板头 + friend」函数实体出口同样是常量 false，不是第二份读数。

**残留**：(a) 类体内**带定义**的 `template <…> friend …` 体不落（与其余 Template 成员
同一旧行为）；(b) 按名记账对「同名的另一枚**非**友元模板」略宽（GCC 语料里同名的
`gt_pch_nx` 各重载本来都在 friend 列表内），形参模式逐项比对留给下一站；(c)
`template <…> friend struct X;` 的类名仍按裸名登记（X 的全部特化共享同一条目）。



### 第 18 轮（续 29）：语句级三处解析缺口

**症状**（三条 TU 首错，逐字）：

```
c-family/c-pragma.cc: unsupported statement kind: OpaqueStmt(" { bad, push, pop } action = bad;\n\n  token")
c-family/c-format.cc: unsupported statement kind: OpaqueStmt(" += __builtin_offsetof (allocation_object, u.data);\n\n  m_elt_size")
c-family/c-omp.cc:    nested declaration statement not yet supported
```

OpaqueStmt 的文本**少了头一个 token**：`parse_body` 的 `capture_start` 取
`self.lex.pos`，而 `peek` 早已词法化 —— 所以两处文本分别是
`enum { bad, push, pop } action = bad;`（c-pragma.cc:729）与
`size += offsetof (allocation_object, u.data);`（alloc-pool.h:271）的尾巴，
定位时别被缺头误导。

**根因 ①（c-pragma.cc）**：内联匿名枚举的解析本身是 D43 已覆盖的形；真正撞的是
**两条不同块作用域的匿名枚举共用枚举量名**。同 TU 另一函数先写
`enum { set, push, pop } action;`，D43 把它提升到 TU 作用域并把枚举量记进
`int_consts`；本条 `enum { bad, push, pop } action = bad;` 的 `push`/`pop`
撞上，守卫按「名字已被占用」整条拒绝（`DCC_PARSE_DEBUG` 打出
`inline definition with a fresh name`），语句降级 OpaqueStmt。按
[basic.scope.block]/2 两条枚举本不相干；而拉平后只有一枚全局 `push`，即便放行
也会用错枚举类型（实测：`cannot convert '__anon_enum_2' to '__anon_enum_3'`）。

**修法 ①**（parser + sema 各一处）：与**任何已登记枚举量/整型常量**同名的块作用域
枚举定义不再拉平，改为在体内**就地**保留 —— parser 把
`CppStmt::Decl(CppDecl::Enum)` 压进 `stmt_prelude`（有序地排在本条声明之前），
类型名照旧 `register_type_name` 供尾随声明符使用；sema 新增语句臂，把该枚举登记在
**当前块**的作用域（枚举类型与枚举量随块弹出，与 D260 块作用域 typedef 同一姿势），
语句本身无运行期产物。模板体（`template_depth > 0`）维持旧守卫的干净拒绝
（定义依赖形参，由实例化路径按实参重造）。

**根因 ②（c-format.cc）**：D34 的 `__builtin_offsetof` 只吃**一个裸 Ident** 作
member-designator，而 [cmacro]/4 的 member-designator 是
`identifier ( . identifier | [ constant-expression ] )*` 序列 ——
`offsetof (allocation_object, u.data)` 在第一个 `.` 处报 `Unexpected(")")`，
整条复合赋值语句降级 OpaqueStmt。

**修法 ②**（parser + lower_ir）：新增 `parse_offsetof_member_designator` 读 `.`
链（`u.data`，带下标的 `a[0]` 仍交回原路径报错，不接一半）；偏移真源
`IrLowerer::offset_of_class_member` 由单段查表改成**逐段累加**（每段仍问
`field_offset_in_class`，段的类型问 `member_cxx_type` 作为下一段宿主），常量折叠
（sema `fold_offsetof`）、运行期 lowering、链接期初值折叠与 C 文本回退四处共用这
一个入口。顺带补上本条语句暴露的独立一格：类型操作数是**类模板实例的嵌套类**时，
符号表里只有 D301 的扁平名（`__dcc_template_P_int_allocation_object`），成员体内
的裸短名按名查不到 —— `convert_type` 在 `unknown class type` 硬错之前补问一次
`nested_type_in_class(current_class, name)`（D301 改名真源，[temp.local]/1 规定
两个拼写是同一实体）。

**根因 ③（c-omp.cc）**：`handle_omp_array_sections` 等四个函数开头写
`using namespace omp_addr_tokenizer;`。parser 已把它解析成
`CppDecl::Using { is_namespace: true }` 并包成 `CppStmt::Decl`，但 sema 只有顶层
decl 通道处理 `Using`，语句位置落进 catch-all，报
`nested declaration statement not yet supported`。

**修法 ③**（sema 一处）：[namespace.udir]/1 允许块作用域的 using-directive，且它
改变**本块**的查找。语句臂对 `CppDecl::Using` / `UsingEnum` 复用顶层 `build_decl`
—— using-directive 挂到当前（块）作用域、随块弹出，语句无产物。

**验证**：三枚夹具各钉一形，均走 `cpp_gcc_cross_check`（两编译器 stdout +退出码
逐字相同）：`cc1_stmt_enum_decl`（两条同名枚举量的匿名枚举，`0 1 2 0 1 2`）、
`cc1_stmt_compound_assign_offsetof`（`size += __builtin_offsetof (…, u.data)`，
含**类模板实例的嵌套类**宿主，`8 0 8 8`）、`cc1_stmt_nested_decl`（函数体内
`using namespace` 后裸用该命名空间的类型与枚举量，`4`）。原单测
`stmt_local_inline_def_guard_rejects_repeated_enumerator_name` 按新口径改写为
`stmt_local_inline_enum_with_repeated_enumerator_name_is_kept_in_place`：钉住
「只有第一条被提升、第二条就地保留且保住自己的初值、两枚不得同名登记」。

**TU 复测**（串行、同一枚 `target/release/dcc`）：

* `c-family/c-pragma.cc` **rc=0**（1202 s，`obj/c-family_c-pragma.o` 213 KB，
  日志 0 条 `^error`）—— 本站转绿；
* `c-family/c-omp.cc` **rc=0**（272 s）—— 本站转绿；cc1 前端 **26/35**；
* `c-family/c-format.cc` **rc=1**（378 s），越过本站三处后停在**独立**的链接期
  初值缺口，逐字：
  `global object 'print_char_table' has a static initializer that is not representable at link time (dynamic initialization is not emitted); refusing to silently zero-initialize it`。

**门禁**（`LC_ALL=C`）：lib **3909 passed**（2 ignored，0 failed；改写的单测同一枚）/
integration **1798 passed**（6 ignored，0 failed，+3 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1289`，+3）。

**残留**：(a) member-designator 的 `[constant-expression]` 下标形仍未接
（解析期如实报错，不静默）；(b) 模板体内与已提升枚举量同名的局部枚举仍按旧守卫
拒绝（依赖形参，留给实例化路径重造）；(c) 就地保留的枚举只在**所在块**可见，
parser 的 `int_consts` 仍按 TU 级记账 —— 同一名字在后续块里写**不同值**时会让该
名字在常量表里被判歧义（折不出，不猜值）。

### 第 18 轮（续 30）：链接期静态初值的地址常量

**症状**（两只 TU 的首错同族，逐字）：

```
c-family/c-cppbuiltin.cc:
  global object 'gt_ggc_r_gt_c_family_c_cppbuiltin_h' has a static initializer
  that is not representable at link time (dynamic initialization is not
  emitted); refusing to silently zero-initialize it
c-family/c-format.cc:
  global object 'print_char_table' has a static initializer that is not
  representable at link time (dynamic initialization is not emitted);
  refusing to silently zero-initialize it
```

两只都是**常量**初始化（全零或地址重定位即可落盘），拒绝它们的是写端不认识的
取址形状，不是真的动态初始化。

**最小复现**（g++ rc=0；修前 dcc 逐字报上面的首错）：

```cpp
// 形一（c-cppbuiltin.cc / gt-c-family-c-cppbuiltin.h:26）
struct lazy_hex_fp_value_struct { const char *hex_str; int mode; const char *fp_suffix; };
static lazy_hex_fp_value_struct lazy_hex_fp_values[25];
const ggc_root_tab t[] = {
  { &lazy_hex_fp_values[0].hex_str, 25, sizeof (lazy_hex_fp_values[0]),
    (gt_pointer_walker) &gt_ggc_m_S, (gt_pointer_walker) &gt_pch_n_S },
  { 0, 0, 0, 0, 0 }
};
// 形二（c-format.cc / tree.h 的 T_I）
enum integer_type_kind { itk_char, itk_schar, itk_int };
int integer_types[3];
format_type_detail t89_i = { STD_C89, 0, &integer_types[itk_int] };
```

形一去掉取址那一项、形二把 `&integer_types[itk_int]` 换成
`&integer_types[2]` 后都能编过 —— 定位到两个具体缺口。

**根因族一：取址链不接受「数组元素 → 成员」**

`static_addr_from_member` 的链分解 (`root_chain`) 只认裸 `Ident` /
`QualifiedAccess` 与 `Member`（`a.b.c`），中间夹一层 `Index` 便整条返回
`None`。GTY root 表的 `&lazy_hex_fp_values[0].hex_str` 正是「具名全局数组 →
常量下标 → 成员」，三段的地址都由链接期常量构成（数组基址 + 0 + 字段偏移），
后端 `const_eval::eval_full` 的 `AddrOf(Member)` / `AddrOf(Index)` 臂本来就能
递归求同一条链 —— 缺的只是 native 侧把链造出来。

**根因族二：`&arr[常量表达式]` 的下标只认字面量**

取址臂的下标匹配是 `(Ident, IntLit)`。`gcc/tree.h:4704` 的
`integer_type_node` 是宏 `integer_types[itk_int]`，`format_type_detail::type`
的初值于是 `&integer_types[itk_int]`。语法层的 `fold_static_init_operands`
只递归 `Call`/`BinOp`/`UnaryOp`/`Ternary`/`InitList`/`Cast` 的子节点，
**不进入取址根节点**（`AddrOf` 是「链接期地址」节点），所以 `arr + itk_int`
会被折成 `arr + 2`，而 `&arr[itk_int]` 的下标仍是 `Ident` —— 同一个常量在
两个语境能力不一致是本族的老形状。

**修法**（`src/cpp/native.rs` 一处，不新增第二套判据）：

* 链分解改用 `AddrChainStep`（`Index(i128)` / `Field(String)`），
  `root_chain` 递归接受 `Member` 与 `BinOp(Index, …)`；`static_addr_from_member`
  按步骤逐层造 `ast::Member` / `ast::Index` 节点，类型全部取自布局层
  （`element_or_pointee` 取元素、`member_cxx_type` 取字段），偏移不自算。
* 取址臂的下标与 `arr + k` 同一份常量折叠 `const_init_int`（枚举量/`static
  const` 成员/`sizeof` 等），折不出则仍返回 `None`，绝不猜下标。
* 仍然保留「根必须是具名全局对象」的闸门：`&p->f`、`&(*p).f` 不接。

**验证**：新夹具 `cc1_link_time_static_init.cpp` 同时复刻两张表 —— GTY root 表
（`&arr[0].hex_str` / `&arr[0].fp_suffix`、`1 * (CNT)`、`sizeof (arr[0])`、
函数地址转型、`LAST_GGC_ROOT_TAB` 全零尾项、`&count` / `&array`）与
`print_char_table`（每行 `format_type_detail` 里的 `&integer_types[itk_int]`、
`NOLENGTHS` 部分初始化补零），运行期真正解引用两张表并用指针相等钉住字段
偏移。两编译器逐值相同：`1 1 1 25 hx sfx 42 7 24`，rc=0。修前两个最小件分别
逐字报上面两条首错。

**TU 复测**（串行、同一枚 `target/release/dcc`）：

* `c-family/c-cppbuiltin.cc` **rc=0**（576 s，`obj/c-family_c-cppbuiltin.o`
  239 240 B，ELF relocatable，日志 0 条 `^error`）—— 本站转绿；
* `c-family/c-format.cc` **rc=0**（347 s，`obj/c-family_c-format.o`
  1 143 848 B，日志 0 条 `^error`）—— 本站转绿；cc1 前端 **28/35**。

两只都没有下一句首错。

**门禁**（`LC_ALL=C`）：lib **3909 passed**（2 ignored，0 failed）/
integration **1799 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1290`，+1）。

**残留**：(a) 取址链的根仍必须是具名全局对象（`&p->f` / `&(*p).f` 需读指针
值，仍如实拒绝）；(b) 下标必须能经 `const_init_int` 折成整数（运行期下标仍是
动态初始化，拒绝）；(c) 函数地址只剥 cast、不校验函数类型兼容性（沿用既有
`function_addr_initializer` 行为）。

### 第 18 轮（续 31）：C 数组的 range-for

**症状**（`gcc/attribs.cc` 的首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported:
  range-based for over a C array: begin/end lowering not implemented (task #24)
```

首触点是 `attribs.cc:186` 的 `for (auto scoped_array : attribute_tables)`
（`static array_slice<const scoped_attribute_specs *const> attribute_tables[2];`），
同一 TU 里 `:330` / `:2710` 两处同形。`:310` 的
`for (auto x : ignored_attributes_table)` 迭代的是 `vec` 类（已有路径），
不在此列。

**根因**：`build_range_for` 只实现了 `[stmt.for]/1.2` 的**花括号列表**那一支
（隐藏数组对象 + `&__arr[0]` / `&__arr[N]`），真正「具名数组 / 数组引用」那一支
在检测到 `Array` 后**整臂拒绝**。拒绝的理由写在原注释里且是对的：`auto &&
__range = a` 推出来的 `__range` 是 `T (&)[N]`，而引用在 ABI 层降级成
`T (*)[N]`，于是 `__range + k` 的指针算术按 **sizeof (T[N])** 缩放 ——
`int a[3]; auto &&r = a; int *t = r + 1;` 实测得到 `a + 12`（g++ 是 `a + 4`），
边界比较因此永远不等，循环不终止。「守零静默错值」要求宁拒勿错。

**最小复现**（g++ rc=0；修前三形同报首错）：

```cpp
int main () { int a[3] = {1,2,3}; int s = 0; for (int x : a) s += x;
              return s == 6 ? 0 : 1; }
int main () { int a[3] = {1,2,3}; for (int &x : a) x *= 2;
              return a[0] == 2 && a[2] == 6 ? 0 : 1; }
struct S { int v; }; S tbl[2] = {{1},{2}};
int main () { int s = 0; for (auto e : tbl) s += e.v; return s == 3 ? 0 : 1; }
```

指针**不是**数组（边界无从得知），
`int sum (const int *a, int n) { for (int x : a) … }` 必须两侧同拒：g++
报 `'begin' was not declared in this scope`，dcc 落到普通 `begin(__range)`
非限定查找，报 `undeclared identifier: begin`。

**修法**（`src/cpp/sema.rs` 三处，不新增判据）：

* `build_range_for` 的数组臂改为发 `&__range[0]` / `&__range[N]` 两枚
  `AddrOf(Index)`。步长由降级层既有的下标臂取**元素**类型
  （`lower_object_lvalue_addr` 的 `Index` 臂，与 `lower_index` 同一真源），
  一维 / 多维同解：二维时元素是 `int[3]`，`auto &row` 按 12 字节步进正是行宽。
  花括号列表那一支不动，类范围（`begin()`/`end()` 成员优先、否则自由函数）不动。
* `build_addr_of_inner` 的 `&a[i] → a + i` 折叠对**数组引用**基数让路：
  引用基数的加法类型仍是 `LValueRef(Array)`，`l_inner` 会取到
  `sizeof (T[N])`；保留 `AddressOf(Index)` 后步长与 cv 都走既有那一座。
  数组**对象**（`&ca[0]` 这类）照旧折叠，D538 的四座使用点计数不变。
* `own_denoted_cv`：数组引用的元素 cv 有两种拼写 —— 显式写的
  `const int (&)[N]` 记在引用的 `to_cv` 上，`auto &&` 推出来的同型记在 `Array.cv`
  上（D535）。只读 `to_cv` 时后者整条丢掉 const，`&__range[0]` 会交成
  `int *`，`for (int &x : ca)`（`ca` 是 const 数组）被静默接受。现在以类型里
  **承载 cv 的那一层**为准，与 `decayed_array_ptr_ty` 同一条规则；修后该形与
  g++ 同侧报 `binding reference of type 'int &' to 'const int' discards
  qualifiers`。

**验证**：新夹具 `tests/fixtures/cpp/cc1_range_for_c_array.cpp` 复刻
`attribs.cc` 的「类元素的 C 数组 + 类范围」两层循环，并覆盖一维按值 / 引用、
二维 `auto &row`（行改写落回本体）、结构体数组按值 / const 引用、成员数组
`b.v`、函数局部 `static` 数组、const 数组按值。两编译器逐值相同
（`6 246 42114 17 56`，rc=0）。`native_hir_of_src` 单测
`cc1_range_for_over_c_array_lowers_to_element_pointers` 钉正反两面
（五形必过；指针 range-for 与 const 数组绑非 const 引用必拒）。

**TU 复测**（串行、同一枚 `target/release/dcc`）：

* `gcc/attribs.cc` **rc=1**（505 s），越过了 task #24，下一句独立首错逐字：

  ```
  error[E0500]: C++ native backend: native backend unsupported:
    undeclared identifier: begin (使用点: handle_ignored_attributes_option)
  ```

  即 `attribs.cc:237` 的 `for (auto opt : v)`：`v` 是 `vec<char *> *`，
  `gcc/vec.h:455` 提供自由函数模板 `T* begin (vec<T,A,L> *v)`，靠
  **指针实参的 ADL**（[basic.lookup.argdep]/2：指向类的指针把该类算作关联类）
  才找得到；dcc 的非限定查找还没有这一格。留作下一站，未在本轮修。

**门禁**（`LC_ALL=C`）：lib **3910 passed**（2 ignored，0 failed，+1 为新单测）/
integration **1800 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1291`，+1）。

**残留**：(a) 直接对数组引用做指针算术（`auto &&r = a; int *t = r + 1;`）
仍按 `sizeof (T[N])` 缩放 —— 本轮只在 range-for 的边界构造里绕开（改取元素
地址），没有动 `expr.add` 的类型记账；(b) 数组边界必须已知
（`Array { len: None }`，如 `extern int a[]`，仍落到 `begin()` 查找并如实拒绝，
g++ 同侧）；(c) 元素类型必须完整（不完整元素类型在后续 `*__begin` 处报错，
不在这里猜）。

### 第 18 轮（续 32）：指针实参的 ADL

**症状**（`gcc/attribs.cc` 的首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported:
  undeclared identifier: begin (使用点: handle_ignored_attributes_option)
```

触点是 `attribs.cc:237` 的 `for (auto opt : v)`，`v` 是 `vec<char *> *`。
（顺带核对：这棵 GCC 15.3.0 树的 `vec` / `begin` / `end` / `vec_safe_length`
都是**全局**命名空间的模板，`namespace gcc` 包的是另外几个头；但语义仍是
[basic.lookup.argdep]/2 —— 指针实参把所指的类模板特化记为关联类，dcc 的非限定
查找缺这一格。）

**最小复现**（g++ rc=0；修前 dcc 逐字报上面的首错，或指针直调时报
`no matching function for call to 'begin(...)'`）：

```cpp
namespace ns {
  template <typename T> struct vec { T *p; };
  template <typename T> T *begin (vec<T> *v) { return v->p; }
  template <typename T> T *end (vec<T> *v) { return v->p + 2; }
}
int main () {
  ns::vec<int> r; int a[2] = {1,2}; r.p = a;
  ns::vec<int> *v = &r; int s = 0;
  for (int x : v) s += x;          // 指针实参 → ADL
  return s == 3 ? 0 : 1;
}
```

同一个坑还有三面：`begin (v)` 直调（native 的模板调用改写同样只查词法链）、
`vec<T> &` 引用实参、以及**嵌套命名空间**（内层 + 全部外层都要参与）。

**根因（四处，各自独立）**：

① **sema 的 ADL 命名空间在指针处断链**。`adl_namespaces_for_type` 只处理顶层
`CxxType::Class`，指针/引用/数组落到 `adl::collect_adl_namespaces_for_type`，
而那一层的 `extract_class_namespace` 只拿到 `ClassId` 没有符号表、恒返回空。
指针实参因此一个关联命名空间都收不到。

② **脱糖出来的 begin/end 没有调用点**。range-for 的 `begin`/`end` 是
[stmt.rangefor]/1 的**隐式调用**，源码里不存在 —— 它由 sema 的 `build_range_for`
合成，永远不经过 native 的 `fn_call_site`，函数模板实例因此从未单态化，语义层
只能报 `undeclared identifier: begin`。这一条与 ADL 无关地独立存在：即便全局
模板（GCC 这棵树的 `vec.h` 正是全局）也需要先把它物化出来。

③ **native 的非限定模板调用只查词法链**。`fn_call_site` 在 `Ident` 形下只按
`fn_lookup_ns` 由内向外拼限定名，词法链之外（ADL 的那一段）完全不问。

④ **模式侧与实参侧的名字身份不一致**。形参模式的类模板拼写是**短名**
（`vec<T>`，写在命名空间体内），实参侧由 `instance_identity` 还原出的主模板名是
**登记名**（`ns::vec`）；`Template`-`Template` 比较逐字比名字，于是推导整批按
替换失败剔除。另有一面方向相反的坑：ADL 的裸名不能按
`canonical_name` 的「短名唯一前缀」归一 —— 全 TU 只有 `other::begin` 时，
非关联命名空间的模板会被误收。

**修法**（三处，模式/身份/实例化各一条真源）：

* `sema::adl_namespaces_for_type` 自己递归指针 / 引用 / 数组（关联类在所指那一层），
  类模板实例再经 `templates.instance_identity` 回到主模板名取命名空间前缀 ——
  与 native 的 `adl_namespaces_of_class` 同一判据。
* `native.rs` 新增 `materialize_range_free_fn`：range 既不是数组、也没有同名成员时，
  按**与源级调用同一条**推导 + `ensure_fn_instance` 把 `begin`/`end` 的实例物化；
  `fn_call_site` 的词法链之外补 ADL（实参类型 → `adl_namespaces_of_ty`，指针 /
  引用 / 类模板特化 / 模板实参都递归）。sema 的 `build_range_for` 用
  `range_free_callee_name` 取同一枚实例的 C 名（符号必须已存在才用，否则退回
  普通非限定查找、如实报错）。两份拼法共用
  `template::fn_instance_c_name`（native 的 `tplfn_c_name` 改为委托）。
* `template.rs`：`free_call_instance` 是「非限定调用 → 关联命名空间 → 函数模板
  实例」的唯一解析口，候选名按**登记名逐字**匹配（`deduce_for_call_exact`，
  不走短名归一）；`qualify_pattern_templates` 把形参模式里的短名类模板按模板
  声明所在命名空间补全（只认精确登记名，一路不命中就原样保留），native 的
  range-for 探针另把实参类型里相对书写的类模板同样补全。于是
  `vec<T>` ↔ `ns::vec<int>`、`outer::adlns::begin` 的归属都只有一处判据。

**验证**：新夹具 `tests/fixtures/cpp/cc1_adl_pointer_arg.cpp` 复刻 GCC 那一形并扩展
到：指针实参的 range-for（隐式 begin/end）、指针 / 引用实参的显式非限定调用、
嵌套命名空间（`outer::adlns`）、函数模板与非模板 inline 函数两形、类内自由函数
里的同一条 range-for。两编译器逐值相同（`10 10 4 10 1 10`）。单测
`cpp_cc1_adl_pointer_arg` 另带**非 ADL 对照**：关联命名空间里没有 `begin`、而
签名可行的同名模板躺在非关联命名空间 `other` 里时，dcc 与 g++ 都必须拒绝
（这一条同时钉住「按登记名精确匹配」，否则裸名归一会把 `other::begin` 收进来）。

**TU 复测**（串行、同一枚 `target/release/dcc`）：

* `gcc/attribs.cc` **rc=1**（约 10 分钟，无 `attribs.o`），越过了本站的
  `undeclared identifier: begin`，下一句独立首错逐字：

  ```
  error[E0500]: C++ native backend: native backend unsupported: unsupported type: Auto
  ```

  该诊断不带使用点，与 range-for 的类（`vec<attribute_spec *>` 成员 begin /
  全局 begin 模板 / `auto opt`）在最小复现里均已逐形验证可编；按「下一个独立缺口」
  留待下一站定位。

**门禁**（`LC_ALL=C`）：lib **3910 passed**（2 ignored，0 failed；D426 的
`prefer_definition` 调用点数守卫按新增的第五条合法入口更新）/ integration
**1801 passed**（6 ignored，0 failed，+1 为新夹具与负例）/ fixtures 全绿
（`scanned=151`、`fixtures=1292`，+1）。

**残留**：(a) 源级非限定调用仍先走 `canonical_name` 的短名唯一前缀归一
（既有 D268 口径），ADL 只在词法链未命中时补充 —— 因此「全 TU 仅一枚
`other::begin`」的源级直调仍可能被归一误收（range-for 脱糖点已改走精确匹配）；
(b) 关联命名空间只覆盖类（含类模板特化与模板实参），未覆盖基类链、枚举、联合与
函数/成员指针类型的关联实体；(c) `range_free_callee_name` 依赖 native 先物化：
native 因依赖名 / 普通重载更优等守卫跳过时，语义层退回普通查找并如实报错，
绝不拼一个不存在的实例符号；(d) 实例落位沿用既有锚点 + `point.ns` 链规则，
本轮不另立一套定序。

### 第 18 轮（续 33）：range-for 脱糖残留的 auto —— 实为 auto 闭包作模板实参

**症状**（`gcc/attribs.cc` 的首错，逐字，触发点约 16:55 复测）：

```
error[E0500]: C++ native backend: native backend unsupported: unsupported type: Auto
```

诊断**不带使用点**：`Sema::convert_type_inner` 的兜底臂
（`other => Err(format!("unsupported type: {other:?}"))`）是少数不经 `with_site`
的出口，所以「没有使用点」不是「发生在全局作用域」，而是这条臂本身不点名字。

**定位**：`DCC_SEMA_TRACE=1` 复测整枚 TU（`-fsyntax-only`，约 8 分钟），第二遍
逐条打印的末行即触发声明，逐字：

```
[sema-trace] FreeFn(__dcc_tplfn_remove_attributes_matching_672_auto)
```

实例名末尾的 `_auto` 把答案写死了：`remove_attributes_matching<auto>` —— 实参类型
是 `auto`，不是闭包类。

**三个候选逐一排除**（都用 g++ 接受的最小复现、同一枚 `target/release/dcc`）：

1. **range-for 脱糖的 `auto &&__range`**（续 31 的假设）：不成立。
   `build_range_for` 给 `__range`/`__begin`/`__end` 用的是 `DecltypeAuto`（不是
   `Auto`），走 `CppStmt::LocalVar` 的 `DecltypeAuto` 臂立即推导；`for (auto x : a)`
   / `for (auto &x : a)` / 类元素 C 数组两层循环 / 指针实参 ADL 四形修前即 rc=0。
2. **`for (auto x : …)` 的元素类型**：同上，`*__begin` 有类型，推导落地。
3. **其它 `auto` 用法**：命中。`grep -n auto attribs.cc` 里除 range-for 外还有
   三处 lambda 初始化（`:254` `auto valid_p = [](…) {…}`、`:1608`/`:1621`
   `auto predicate = [..](…) -> bool {…}`）与 `:2488` 的 `auto &ref = …`。最小复现：

```cpp
// g++ rc=0；修前 dcc 逐字报 `unsupported type: Auto`
template <typename T> int call (T pred) { return pred (1); }
int main () {
  auto pred = [](int x) -> int { return x + 1; };   // 闭包类型停在 Auto
  return call (pred) == 2 ? 0 : 1;
}
```

`for (auto x : a)`（t3/t4 式）全部 rc=0，只有「lambda + auto + 函数模板」这一形
报出与本 TU 完全相同的首错。

**根因**：native 的 `infer_expr_ty` 没有 `CppExpr::Lambda` 臂 ⇒
`deduce_local_auto` 推不出 ⇒ 局部量类型停在 `Auto`；`pred` 作模板实参时按
`Auto` 推导成功 ⇒ 物化 `remove_attributes_matching<auto>` ⇒ 实例形参落进 sema 的
`convert_type_inner` 兜底臂。真源 `attribs.cc:1606-1613`：

```cpp
auto predicate = [value](const_tree, const attribute_spec *as) -> bool { … };
return remove_attributes_matching (attrs, predicate);   // 函数模板 (attribs.cc:1572)
```

闭包类**由 sema 在 lowering 调用者的函数体时才合成**（`build_lambda_closure`），
而函数实例按「被依赖者先出」（`emit_order` 的后序 DFS）排在调用者**之前** ——
所以只把类型名换成 `__lambda_N` 不够：实例体里的 `predicate (…)` 那时查不到
`operator()`。这是本节真正的难点，不是单纯补一条推导。

**修法**（两侧各一半，闭包类本体仍只有 sema 一座真源）：

* `native.rs`：`deduce_local_auto` 只对**裸 `MangleType::Auto` + 初值是 Lambda**
  这一形推导为 `Class(<parser 闭包名>)`（`parser.rs` 的 `__lambda_N`，每处源码
  唯一），并把闭包签名（形参表 / 尾置返回类型 / `mutable`）记进注册表
  `TemplateRegistry::lambda_closures`；`ensure_fn_instance` 把真正落进模板实参表的
  闭包名记进 `lambda_escaping`（`collect_lambda_class_names` 递归指针/引用/cv/
  数组/函数/模板实参/包）。不在模板实参位上出现的 lambda **一个都不碰**。
* `template.rs`：新增 `LambdaClosureSig` + `lambda_closures` / `lambda_escaping`
  两张表（随 `reg` 搬进 sema，不需要新参数）。
* `sema.rs`：新增 `predeclare_escaping_lambda_closures`，排在第二遍之前（与 D492
  的 `predeclare_instance_member_decls` 同一位置、同一姿态：**只登记声明**）——
  对每枚 `lambda_escaping` 里的名字铸 `__dcc_lambda_N`、登记前向类 + 类作用域，
  并在尾置返回类型可折时登记 `operator()` 的**声明**（签名与
  `build_lambda_closure` 第 6 步同一口径）。`build_lambda_closure` 若在
  `lambda_predecl` 里命中就**复用**同一 ClassId/作用域/`operator()` 符号
  （体经 `on_existing` 补，与类外成员定义「声明→定义」同形），否则走旧路现铸。
  `convert_type` 的 `Class` 臂先查 `lambda_predecl`，把 `__lambda_N` 直接换成
  ClassId（这枚名字不对应任何声明，不能走符号查找）。
* 发号按闭包名排序（`HashSet` 遍历序每进程不同，否则同一源码会铸出不同的类名）。

**验证**：新夹具 `tests/fixtures/cpp/cc1_lambda_as_tparam.cpp` 覆盖按值 / 无 /
按引用捕获 × 「直接作函数模板实参」与「经 range-for 类范围间接调用」，两编译器
逐值相同（`21303`，引用捕获的累加写回调用者对象）。`cc1_range_for_c_array.cpp`
按本节要求补 `for (auto x : a)` / `for (auto &x : a)` 两形（一维按值、按引用），
输出形状不变（`6 246 42114 17 56`，g++ 复跑一致）。单测
`cc1_lambda_as_template_argument_gets_closure_type` 钉正反两面：三形闭包必过；
**返回类型要推导**的闭包必拒（`no matching function for call to object`）——
预登记期答不出 `operator()` 签名，宁可如实拒绝也不猜一个 `void` 返回。

**TU 复测**（串行、同一枚 `target/release/dcc`）：`gcc/attribs.cc` **rc=1**
（约 545 s），越过了本站的 `unsupported type: Auto`，下一句独立首错逐字：

```
error[E0500]: C++ native backend: native backend unsupported: unsupported opaque declaration:  char attr_access::mode_names[][11];
```

即 `attribs.cc` 里 `attr_access::mode_names` 的**类外定义**（二维 char 数组、边界
在类内声明上）走了 Opaque 降级。留作下一站，未在本轮修。

**门禁**（`LC_ALL=C`）：lib **3911 passed**（2 ignored，0 failed，+1 为新单测）/
integration **1802 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1293`，+1）。

**残留**：(a) 闭包**直接**作模板实参（`call (0, []{…})`，不落局部量）仍推不出类型
（`undeclared identifier: call`）—— 本次只接了 `auto x = <lambda>` 这一形，与首错
同形；(b) 返回类型要推导的闭包作模板实参如实拒绝（见上）；(c) `lambda_escaping`
以 parser 闭包名为键，模板体内 lambda 的多实例化共享同一个名字 ⇒ 第二枚实例会撞
`redefinition of 'operatorcl'`（**响亮拒绝**，不是静默错值；这类程序在修前同样
编不过）；(d) `lambda_predecl` 的 `operator()` 只登记声明，若调用点需要它的
`const`/引用限定以外的属性（`noexcept` / 尾置属性）仍按 sema 既有口径走 lambda
合成路径，不受影响。

### 第 18 轮（续 34）：类外静态数组成员的省略边界

**症状**（`gcc/attribs.cc` 的新首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported: unsupported opaque declaration:  char attr_access::mode_names[][11];
```

真源两处：`gcc/attribs.h:376` 的类内 `static constexpr char mode_names[4][11] = { "none", … };`
（初值在声明上），`gcc/attribs.cc:2620` 的类外定义 `constexpr char attr_access::mode_names[][11];`
（只补存储，[class.static.data]/2 允许省略最外层边界）。

**定位**：`DCC_PARSE_TRACE=1` 打出 `C++ feature not yet supported: declaration form`，
即整条走到 `parse_decl` 末尾的兜底。最小复现（g++ 全收）：

```cpp
struct A { static const char names[2][3]; };
const char A::names[][3] = { "ab", "cd" };
```

实测**写出全边界也照样 Opaque**（`const char A::names[2][3] = …;` 逐字同一条错），
所以这不是「不完整数组」那一侧的问题，而是**类外定义的分类器根本不认数组后缀**：
`qualified_chain_ends_with` 里 G(spellcheck) 只跳**一组** `[...]`（为
`tree_code_type_tmpl<N>::tree_code_type[];` 补的），第二组 `[3]` / `[11]` 落在
终结符检查上 ⇒ `looks_like_out_of_class_var_def` 判否 ⇒ 两条入口（函数/变量）
都不接 ⇒ 顶层容错吞成 `CppDecl::Opaque` ⇒ sema 硬报。

**三段修法**（各补一处真源，不新增第二份判据）：

1. `parser.rs` `qualified_chain_ends_with`：把「跳一组数组后缀」改成
   `while` 循环（[dcl.array]/1 的维度链本就没有个数上限）。于是类外定义走
   `parse_free_fn` → `out_of_class_member_from_parts` 的变量臂，名字仍是
   `Cls::member`（与 D362 同一个拼写），数组维度与初值交回 `finish_global_var`
   的既有后缀解析器。
2. `sema.rs` `adopt_static_member_decl_ty`：定义的最外层边界**确实省略**时
   （`Array { len: None }`），类型（边界 + 元素类型）从类内声明取回。不接这一步
   的话定义自身是不完整数组：`require_complete_type` 硬拒，或登记一枚 0 边界的
   实体。查找与 `static_data_member_def_linkage_name` 抽出同一个
   `static_data_member_field`（「`::` 左边是类 + 成员是 static Field」只此一处），
   两条消费点的判据因此不会漂移。写出边界的定义保持原判据（冲突声明不在这一格
   悄悄抹平）。
3. `sema.rs` `static_array_member_needs_storage`：允许**嵌套数组 + 标量叶**
   （每层边界都要有）。D369 原本只认「元素为标量」的一维数组，于是
   `mode_names[4][11]` 的类内初值不登记存储 —— 类外定义只补一枚零初始化实体，
   读侧拿到全零（静默错值）。判据仍是一条递归谓词，类 / 指针元素照旧走旧路。

**验证**（同一枚 `target/release/dcc`，g++ `-std=gnu++14` 对照）：

* 最小复现 `A::names[][3] = {"ab","cd"}`、显式 `[2][3]`、以及类内初值 + 类外
  `[]` 三形逐值相同。取整行指针 / 变量下标 / `sizeof` 的完整形
  （`mode_names[4][11]` 四行 + 变量下标 + 行指针 + `sizeof` = 44/6）两侧逐字节一致。
* `nm` 实证：`A::names` 是一枚真实对象（`V`，与 D369 的模糊链接同一取舍）；
  真 TU 里 `readelf -sW obj/attribs.o` 给出
  `attr_access_mode_names  44 OBJECT WEAK DEFAULT 3`，`.data` 里那 44 字节逐字是
  `none\0…read_only\0write_only\0read_write\0`（类内初值真的落到数据段，
  不是零初始化）。
* 新夹具 `cc1_out_of_class_array_def.cpp`（GCC 原形 + 类外自带初值 + 写全边界
  三形）× 两编译器逐值相同；单测 `cpp_cc1_out_of_class_array_def` 经
  `cpp_gcc_cross_check` 三轮自洽。

**TU 复测**（串行、同一枚二进制）：`gcc/attribs.cc` **rc=0**（720 s），
产出 `obj/attribs.o`（384 360 B；text 212 079 / data 6 600 / bss 56），
**本 TU 转绿**，无下一枚独立错误。cc1 前端 29/35。

**门禁**（`LC_ALL=C`）：lib **3911 passed**（2 ignored，0 failed）/ integration
**1803 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1294`，+1）。

**残留**：(a) 写出**冲突边界**的定义（类内 `[2][3]`、类外 `[3][3]`）当前不报
`conflicting declaration` —— 修前那一条是 Opaque 硬错，本轮之后编得过（读侧仍按
类内类型；属「接受面」族，与 D345/D354 同批）；(b) 类外定义路径仍不携带
`const`/`constexpr`/`inline` 说明符（`out_of_class_member_from_parts` 的变量臂传
`GlobalVarQuals::default()`，先于本轮即如此），实体类型/链接性由类内声明一侧说话，
attribs 这一形不受影响；(c) `adopt_static_member_decl_ty` 只接管最外层省略那一形，
更深的省略（`char a[][3][]` 这类非法拼写）不在这一格。

### 第 18 轮（续 35）：实例完整性的最后三格

**症状**（任务书给的三格，逐字如下；但第 2 格在 HEAD 上已被「续 14」闭合）：

```
c-family/c-spellcheck.cc: class 'best_macro_match' does not have any field named
  '__dcc_template_best_match_goal_t_candidate_t' (使用点: best_macro_match)
c-family/c-opts.cc: invalid use of incomplete type
  '__dcc_template_hash_map_p_c_tree_node_int_…'
c-family/c-common.cc: invalid use of incomplete type
  '__dcc_template_poly_int_n1_ulong'
```

**族一：mem-initializer-id 的实参是基类自己的成员 typedef**（c-spellcheck）

真源 `gcc/c-family/c-spellcheck.cc:82`：`best_macro_match` 的类外构造写成
`: best_match <goal_t, candidate_t> (goal, best_distance_so_far)`，而 `goal_t` /
`candidate_t` 是基类 `best_match<tree, cpp_hashnode *>` 自己的成员 typedef
（继承进派生类作用域）。最小复现（g++ rc=0）：

```cpp
template <typename G, typename C> struct best_match {
  typedef G goal_t; typedef C candidate_t;
  C best; unsigned len;
  best_match (G g, unsigned d) : best(0), len(d) {}
  void consider (C c) { best = c; }
};
struct node;
class best_macro_match : public best_match<int, node *> {
 public: best_macro_match (int goal, unsigned d, int r);
};
best_macro_match::best_macro_match (int goal, unsigned d, int r)
: best_match <goal_t, candidate_t> (goal, d) {}
```

**根因**：`replace_template_types_in_decl` 的 `Ctor` 臂把带实参表的 mem-init id
按**书写形态**摊平（`reg.instance_class_name` / `declared_instance_name`），实参
停在 `Class("goal_t")` / `Class("candidate_t")` 上 ⇒ 铸出一枚从不存在的特化名。
派生类书写点没有那条继承作用域，sema 既不认字段也不认基类 ⇒「没有这个字段」。

**修法**：`TemplateRegistry::unique_template_base_args`（新，[class.base.init]/2）
交出「类 `class` 的直基里书写名为 `base` 的**唯一**模板基类」的实参表（同名两枚
⇒ 有歧义，不猜）；`Ctor` 臂在摊平前先用**基类实例的类体 typedef**（
`reg.instance_typedef`，与 `T::member` 同一条查表）把每个实参折回目标，折后实参
与基类实参逐字相同才认成那枚直基，否则原样交回旧路径由 sema 如实报错。判据按
[temp.type]/1：实例身份由**代入后**的实参表决定。

**族二：hash_map 实例的前向壳**（c-opts）——HEAD 已闭合，本轮只做实证

任务书登记的那句 `invalid use of incomplete type
'__dcc_template_hash_map_p_c_tree_node_int_…'` 来自「`new <别名>` 从不请求实例」，
已由「续 14」（`CppExpr::New` 的类型拼写按 `Need::Complete` 走收集器，HEAD 提交
`6c0275b9`）修好。本轮用同一枚二进制复跑 `c-family/c-opts.cc`：该句**不再出现**，
首错推进到 `unable to deduce return type of 'operatorcl': return statements deduce
different types (Bool vs Integer { bits: 32, signed: true, kind: Int })`（与实例
完整性无关，属返回类型推导族）。7 行 `new` 别名复现与「按值字段里的别名特化」
探针都 rc=0；新夹具的第二形把这条形状钉住（见下）。

**族三：def_floor 在 D242 抬升之后生效，依赖者没有跟着重抬**（c-common）

现场（`DCC_TPL_DEBUG` + `DCC_INCOMPLETE_DEBUG`）：

```
[tpl] raise#708 eff 15084->15161 by child#158 fn maybe_ne_345_n1_ulong_ulong
[tpl] cap-relax dep#158 … <= cap of dependent#148 class vector_builder… (459)
[tpl] cap-relax dep#29 class poly_int_n1_ulong <= dependent#170 (459)
[tpl] def-floor #29 class poly_int_n1_ulong eff 459->514 (模板定义锚点)
[tpl] emit#110 slot=29 anchor=514 top=572 cap=459 kind=class poly_int_n1_ulong
[dcc-incomplete] 'poly_int_n1_ulong' <- global :: fn(maybe_ne_345_n1_ulong_ulong) :: block…
```

**根因**：`finalize_out` 的顺序是「D242 依赖抬升 → D244 cap → 类实例 def_floor」。
cap 链把函数实例 `maybe_ne<1,ulong>` 与类实例 `poly_int<1,ulong>` 一起按到 459；
随后地板只把**类自己**装回模板定义点 514，依赖它的函数实例仍停在 459 ——
函数体在 459 就地构建，`poly_int<1,ulong>` 的实例定义要到 514 才出现 ⇒
`a.coeffs[…]` 报 `invalid use of incomplete type`。最小探针（config.h + tree.h +
`maybe_ne (poly_uint64, poly_uint64)`）修前逐字复现，修后与 g++ 同值。

**修法**（`native.rs::finalize_out`，地板之后补一轮松弛到不动点）：

* **纯声明不抬**：`make_decl_only` 孪生体的落位就是使用点，抬过它立刻变成
  `undeclared identifier: __dcc_tplfn_…`（续 12 那一族，实测探针）。
* **类实例只按布局闭包抬**（`layout_deps_of`，基类 + 按值成员）：
  [temp.inst]/8 的成员体晚检查不要求体里用到的实例先于类定义；用全依赖边会把
  一族 `poly_int` 连锁抬到 3000+（实测 `poly_int<1,long>` 527→3021，连带
  `operator*` 实例 555→3021，调用点反而看不见声明）。
* **带体的函数定义保留全依赖边**：它的体在声明流里就地构建，体里用到的类必须先
  完整。`eff` 只增不减，轮数以项数为界，通常两轮即停。

**验证**：

* 三枚探针（基类 typedef 的 mem-init、`new <别名>`、`maybe_ne`/`poly_int`）修后
  与 g++ rc 均为 0；新夹具 `cc1_instance_completeness_2.cpp` 走
  `cpp_gcc_cross_check`，两编译器都打印 `16 3 1 7` / `32 0 16`。
* 三只 TU 串行复跑（同一枚二进制）：
  * `c-family/c-spellcheck.cc` **rc=0**（225 s）—— **本 TU 转绿**；
  * `c-family/c-common.cc` rc=1（28 分 3 秒），越过
    `poly_int_n1_ulong` 首错，停在下一句独立错误
    `unknown class type: input_nelts (使用点: __dcc_template_poly_int_n1_long)`；
  * `c-family/c-opts.cc` rc=1（7 分 25 秒），首错为
    `unable to deduce return type of 'operatorcl': return statements deduce
    different types (Bool vs Integer { bits: 32, signed: true, kind: Int })`。

**门禁**（`LC_ALL=C`）：lib **3911 passed**（2 ignored，0 failed）/ integration
**1804 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1295`，+1）。

**残留**：

* 后地板松弛只补在顶层锚点轴；命名空间体内的下标轴（`eff_local`）仍没有同款
  二次松弛（语料里这两族的冲突都在顶层，未实测体内那一形）。
* D244 的 cap 仍沿**全依赖边**下传；本轮只保证「地板之后的依赖者重抬」，没有
  收窄 cap 本身的传递面。真正的判定需要区分「声明所需」与「体所需」的依赖边，
  留作下一轮。
* c-common 的 `input_nelts`、c-opts 的 `operator()` 返回类型推导都是独立族，
  本轮按「只修首错」未动。

### 第 18 轮（续 36）：lambda 返回类型的不同分支归并 —— 实为 `&&` / `||` 的结果类型

**症状**（`c-family/c-opts.cc` 的首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported: unable to deduce return type of 'operatorcl': return statements deduce different types (Bool vs Integer { bits: 32, signed: true, kind: Int })
```

**真源** `gcc/c-family/c-opts.cc:1029`（GCC 15.3 原形）：

```cpp
auto deprecated_in = [&](enum cxx_dialect d)
{
  if (OPTION_SET_P (warn_deprecated)) return !!warn_deprecated;
  return (warn_deprecated && cxx_dialect >= d);
};
```

两枚 return 在标准 C++ 里都推出 `bool`：`!x`（[expr.unary.op]/9）与 `x && y`
（[expr.log.and]/1）的结果都是 `bool`。

**任务书的假设与实测相反**：任务书写「`return true;` + `return 1;` 应按通常算术
转换归并为 `int`」。g++ 15.3 实测两形**都是硬错**，逐字：

```
error: inconsistent types 'bool' and 'int' deduced for lambda return type
```

`auto f () { if (true) return true; return 1; }` 同样
`error: inconsistent deduction for auto return type: 'bool' and then 'int'`。
[dcl.spec.auto]/9 只要求多枚 return 推出**同一个**类型，**没有**算术归并；照任务书
做归并会让 dcc 接受 g++ 拒绝的程序（且与本站的 g++ 对照门禁背道而驰）。因此本轮
不新增归并，而是修类型记账的真源。

**根因**：`sema.rs` 的二元运算结果类型把 `LogicalAnd` / `LogicalOr` 与比较运算符
放进同一条 `relational_result_type()`（`int`，C 语义），可是：

* 降级层 `lower_logical_and` / `lower_logical_or` 交出的**一直**是 `Type::Bool`
  （`lower_ir.rs`，短路分支写的就是 `bool` 结果槽）；
* native 的类型推导 `infer_expr_ty` / `binop_ty` 也把 `Eq..Ge` 与 `LAnd/LOr`
  记成 `Bool`（`native.rs`）。

只有 sema 的 HIR 类型是 `int`，三处口径互相矛盾。`deduce_ret_from_body` 逐枚
return 比较 HIR 类型，于是 `!!x`（`Bool`）与 `x && y`（`Integer{32,signed}`）被判成
不同分支而硬拒 —— 触发点不是「真有两种类型」，而是 `&&` 记错了类型。

**修法**（一处）：`sema.rs` 的 `result_ty` 把 `LogicalAnd | LogicalOr` 拆成独立臂，
值为 `CxxType::Bool`（[expr.log.and]/1、[expr.log.or]/1）。比较运算符那一格维持
既有口径（`int`，C 语义；C++ 应为 `bool`，属另一族，本轮不动）。降级层本就产出
`Bool`，所以该改动只影响类型记账（隐式转换插入、重载可行性、auto 返回类型推导），
不改变发射。

**验证**（同一枚 `target/release/dcc`，g++ 15.3 `-std=gnu++14` 对照）：

* 最小复现（GCC 原形 lambda）：修后 dcc rc=0，与 g++ 同值 `11`。
* 反面一（`bool` vs `int`）：`auto p = [] { if (1) return true; return 1; };` 两侧
  都拒；dcc 逐字 `different types (Bool vs Integer { … })`，g++ 逐字
  `inconsistent types 'bool' and 'int'`。
* 反面二（类 vs `int`）：dcc 逐字
  `different types (Class(ClassId(6)) vs Integer { … })`，g++
  `inconsistent types 'S' and 'int'`。不存在任何归并，mismatched class type 仍硬错。
* 新夹具 `tests/fixtures/cpp/cc1_lambda_return_deduce.cpp` 按 GCC 原形覆盖
  lambda / 类 `operator()` / auto 函数三形 × `&&` / `||` 两运算符（含短路取值与
  `bool` 参与算术），两编译器逐值 `11010101`、rc 0；单测
  `cc1_lambda_return_deduce_keeps_single_type`（`native_hir_of_src`）钉住正面与
  两条反面。

**TU 复测**（串行、同一枚二进制）：`c-family/c-opts.cc` **rc=0**（734 s），产出
`obj/c-family_c-opts.o`（160 856 B，`nm` 20 个 `T` 符号），**本 TU 转绿**，无下一枚
独立错误。cc1 前端 31/35。

**门禁**（`LC_ALL=C`）：lib **3912 passed**（2 ignored，0 failed，+1 为新单测）/
integration **1805 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1296`，+1）。

**残留**：

* 比较运算符（`==`/`!=`/`<`/`<=`/`>`/`>=`）的结果类型仍记 `int`（C 语义），C++
  应为 `bool`。同一枚 lambda 若写成 `return (a < b); return true;` 仍会撞本族；
  `sizeof (a < b)` 也仍给 4 而不是 1。降级层/输出侧的对照需要另立一轮，本轮未动。
* `deduce_ret_from_body` 仍按 `CxxType` 全等比较（[dcl.spec.auto]/9 的实义），
  未引入任何算术/指针归并 —— 与 g++ 15.3 的拒绝面逐形一致。

### 第 18 轮（续 37）：模板实例体内的成员函数调用被当成类型

**症状**（`c-family/c-common.cc` 的首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported: unknown class type: input_nelts (使用点: __dcc_template_poly_int_n1_long)
```

**真源**（GCC 15.3 原形）：

* `gcc/vec-perm-indices.h:77` `poly_uint64 input_nelts () const { … }` —— 本类的
  **成员函数**（`typedef poly_int64 element_type;` 是同类里的私有成员别名）；
* `gcc/vec-perm-indices.h:122`（`vec_perm_indices::clamp` 的类外定义体内）：

  ```cpp
  element_type limit = input_nelts (), elem_within_input;
  ```

* `gcc/vec-perm-indices.h:145` 的同一族：`return clamp (m_encoding.elt (i));`。
* `poly_int` 的 catch-all 构造模板 `gcc/poly-int.h:386`
  `template<typename ...Cs> poly_int (const Cs &...);`。

**根因一（主因，native 的「callee 是不是类型」判据缺一类真源）**：
[basic.lookup.unqual]/7-8 规定成员函数体里的非限定名先在本类（含基类链）作用域里
查找；[expr.type.conv]/1 又要求函数式记法的 callee **必须是一枚类型名**。native 的
`callee_written_type` 用 [`callee_names_a_fn`] 判「这个名字在调用位是不是函数」，
而它只读三张**全局**表（实例符号前缀 / `plain_fns` / `only_fn_templates_named`），
**不看当前类作用域的成员表**。于是 `input_nelts ()` 被读成 `input_nelts` 的临时量
构造，`ctor_request_of` 据此按 `Class("input_nelts")` 向 `element_type`
（折开是 `poly_int<1,long>`）发一条构造需求。`DCC_TPL_DEBUG` 现场：

```
[tpl] ctorapply host=__dcc_template_poly_int_n1_long args=[Class("input_nelts")] cands=3
[tpl] ctorinst __dcc_template_poly_int_n1_long::ctor args=[VariadicPack([Class("input_nelts")])] idx=689
[tpl] ctorbind host=__dcc_template_poly_int_n1_long where=out
```

catch-all 构造模板被代出 `const input_nelts&` 形参并注入实例类体；sema 在那一枚
实例类作用域里解析该形参类型名时硬错（`input_nelts` 在那里既不是类也不是外层名）。

**修法一**（`native.rs` 的 `callee_names_a_fn`，一处）：非限定名（不含 `::`）先沿
**当前类作用域链**问成员名 —— 成员函数（`class_mfns`，含成员函数模板）与成员
**数据**（`class_fields`）任一命中即判「是函数」，不再落进类型那一支。链走既有真源
[`class_scope_chain`]（本类 + 基类，实例感知），不新增表；类里声明的嵌套**类名**
不在 `class_fields` 里，仍按类型那一支放行（`struct S { struct T {}; T (x); }` 不误伤）。
限定书写不属于非限定查找，维持原判据。D466 的形状件同时补一条断言：
`callee_names_a_fn` 必须读到 `class_scope_chain(`。

**根因二（修完主因后同一 TU 的下一句，仍属同一行真源）**：`element_type` 的**裸成员
别名拼写**没有进需求表的规范形。`request_ctor_demand` 是 D465 立的唯一规范化入口，
它经 [`Self::fold_class_alias`] → [`TplEnv::fold_typedef`] 折别名，而后者只认 TU 级
与**限定**成员别名（D1102），裸成员别名（当前类链上那一档）原样留着 —— 同一枚类因此
有了「`element_type`」与「`poly_int<1,long>`」两个身份：`return clamp (…)` 的实参类型
按成员函数的返回类型拼写取到 `Class("element_type")`，宿主却被折成实例名，拷贝轴
（[over.match.copy]/1）比不中，就再造一枚 `const element_type&` 构造特化，注入实例
类体后同一条硬错换成 `unknown class type: element_type (使用点:
__dcc_template_poly_int_n1_long)`（实测：只上「修法一」时，真头探针与 c-common 都停
在这一句）。

**修法二**（`fold_class_alias`，一处）：`fold_typedef` 之后，若结果仍是 `Class(n)`，
按**成员别名的唯一真源** [`Self::member_alias_status`]（沿当前类作用域链）判一次；
`Resolved` 则交 [`Self::resolve_member_aliases`] 继续折（预算 6，与其它入口同）。折
不动原样交回，行为与修前逐字一致；不新增第二张别名表。

**验证**（同一枚 `target/release/dcc`，g++ 15.3 `-std=gnu++14` 对照）：

* 新夹具 `tests/fixtures/cpp/cc1_member_call_in_tpl_body.cpp` 按真源摆出同名同形的
  结构（`poly_int` + catch-all 构造模板 + 私有成员别名 `element_type` + 类外成员定义
  `clamp` / `nth`），两编译器都打印 `5`、rc 0。
* 修前判据（`git stash` 只回退 `native.rs`）：夹具逐字报
  `unknown class type: input_nelts (使用点: __dcc_template_poly_int_n1_long)`，与 c-common
  首错同一句；恢复后 rc=0。
* 头前缀探针（`config.h` / `system.h` / `coretypes.h` / `vec-perm-indices.h`，无任何
  使用点）：修前 215 s 后同一句 `unknown class type: input_nelts`；只上修法一时换成
  `unknown class type: element_type`（同一枚实例）；两条修法齐备后越过并推进到
  `base class 'parent' not found for using declaration`（`gcc/int-vector-builder.h:39`
  的 `using parent::new_vector;`，独立缺陷，未修）。
* 夹具的运行期取值只走标量字段：`poly_int` 的拷贝/返回值语义另有一族缺陷（实测
  `pi b = a;` 交回垃圾值），属独立站，本轮不碰也不借它当判据。

**TU 复测**（串行、同一枚二进制）：`c-family/c-common.cc` **rc=1**（约 29 分钟，
≈1750 s；脚本外部计时未捕获，按二进制与日志 mtime 差计），越过本族首错，下一枚
**独立**错误逐字：

```
error[E0500]: C++ native backend: native backend unsupported: unknown class type: nelts_of (使用点: __dcc_template_poly_int_n1_ulong)
```

真源是 `gcc/vector-builder.h:271` `Derived::nelts_of (vec)` —— **依赖限定名**作 callee
（`Derived` 是类模板形参，`nelts_of` 是本类文档约定、由 CRTP 派生类提供的静态成员
函数，`vector_builder` 自身不声明它），属另一族（依赖名判定），本轮未修。cc1 前端
仍是 31/35。

**门禁**（`LC_ALL=C`）：lib **3912 passed**（2 ignored，0 failed）/ integration
**1806 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1297`，+1）。

**残留**：

* `Derived::nelts_of (…)` 一族：依赖限定名在调用位仍按类型那一支兜底。下一个修点应
  在 `callee_written_type` 的 `QualifiedAccess` 臂：头段是**模板形参**（依赖名）时
  不能假定末段是类型（[temp.dep.expr] / [temp.res]），交回普通调用。
* 夹具只钉住主因（非限定成员调用）；修法二（裸成员别名进需求表规范形）由真头探针与
  c-common 的推进钉住，未单独立夹具 —— 能把它单独照出来的最小形依赖 `poly_int` 的
  拷贝语义，而那正是上面那族独立缺陷，夹具不借它。
* `vec_perm_indices` 的 `using parent::new_vector;`（`int-vector-builder.h:39`）暴露
  sema 的 using 声明不解成员别名作基类名，独立缺陷，未修。

### 第 18 轮（续 38）：依赖限定名作 callee 被当成类型构造

**症状**（`c-family/c-common.cc` 的首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported: unknown class type: nelts_of (使用点: __dcc_template_poly_int_n1_ulong)
```

**真源**（GCC 15.3 原形）：

* `gcc/vector-builder.h:347`（`build` / `new_vector` 一族）：

  ```cpp
  poly_uint64 nelts = Derived::nelts_of (vec1);
  ```

  `Derived` 是类模板 `vector_builder<T, Shape, Derived>`（`:111`）的**模板形参**；
  `nelts_of` 本类**没有声明**（`:98` 只是文档注释里的约定），由 CRTP 派生类以
  静态成员函数提供（`tree-vector-builder.h:53` / `rtx-vector-builder.h:54`）。
* 同族 `:271` / `:300` 的 `gcc_assert (known_eq (…, Derived::nelts_of (vec)))`：
  实参位上的同一写法；`:270` 的 `Derived::shape_nelts (shape)` 不复发，因为
  `shape_nelts` **确实**在 `:90` 以静态成员声明过 —— 这一对照把根因钉在「末段
  是不是属主类的成员」这一问上，而不是「限定书写」本身。

**根因**（`native.rs` 的 `callee_written_type`）：`Ident | QualifiedAccess` 合用的
那一臂对任何限定 callee 一律交回 `Class(末段)`，唯一的否定判据 [`callee_names_a_fn`]
只读全局表（续 37 起的类作用域链也只看**当前**走查类）。`Derived::nelts_of` 在两次
走查里都漏网：

* 定义点（源模板体）头段还是形参 `Derived`，[temp.dep.type]/2 说它是依赖名；
* 代入后的实例体里 callee 已写成 `D2::nelts_of`（具体派生类），此时末段是该类的
  静态成员函数，但判据不查**属主类**的成员表。

于是 `ctor_request_of` 的 `Call` 臂按 [expr.type.conv]/1 把这枚调用读成类型书写：
外层那一问（`poly_uint64` 初始化）带上 `Some(Class("nelts_of"))` 作实参类型，
`register_ctor_request` 向 `poly_int<1,unsigned long>` 发一条构造需求，catch-all
构造模板 `poly_int (const Cs &...)`（`gcc/poly-int.h:386`）被代出
`const nelts_of&` 形参并注入实例类体；sema 在实例类作用域里解析该形参类型名时
硬错（现场 `DCC_TPL_DEBUG`）:

```
[tpl] ctorapply host=__dcc_template_poly_int_n1_ulong args=[Class("nelts_of")]
[tpl] ctorinst __dcc_template_poly_int_n1_ulong::ctor args=[VariadicPack([Class("nelts_of")])]
[tpl] ctorbind host=__dcc_template_poly_int_n1_ulong where=out
```

**修法**（`native.rs`，一处判据 + 一处形状件）：

* 新增 [`Self::qualified_names_value_member`]（限定 callee 的**唯一**新判据，两问合一）：
  1. **依赖支**：首段是本走查语境的模板形参（[`Self::ctx_dep_params`]，与
     [`Self::type_is_dependent`] 的形参那一条同源）⇒ 整个限定名是依赖名
     （[temp.dep.type]/2 / [temp.dep.expr]/5），定义点不判类型，留待实例化；
  2. **成员支**：属主段是已登记的具体类时，沿 [`Self::class_and_bases`]（实例感知的
     基类链）问 `class_mfns` / `class_fields` —— 命中即成员调用
     （[basic.lookup.qual]/1）。类里声明的嵌套**类名**不在这两张表里，仍按类型那一支
     放行（`struct S { struct T {}; T (x); }` 不误伤）。
* `callee_written_type` 把 `Ident | QualifiedAccess` 拆成两臂（形状不同：前者的限定
  书写是平粘的 `head::tail`，后者是 `path` + 末段），显式实参表那一臂（`TemplateIdent`）
  同样先问这条判据，四处口径一致。非类属主（命名空间名、未登记模板名）提前收口，
  不为每枚 `ns::T (x)` 走基类链。
* 形状件 `d466_…` 的计数随之从 2 改为 3（三支各问一次），并新增断言：这条判据必须被
  三支都读到。

**验证**（同一枚 `target/release/dcc`，g++ 15.3 `-std=gnu++14` 对照）：

* 新夹具 `tests/fixtures/cpp/cc1_dependent_qualified_call.cpp` 按真源摆出同形
  （`poly_int` + catch-all 构造模板 + 不声明 `nelts_of` 的 CRTP `builder` + 派生类的
  静态 `nelts_of`，初始化式 `poly_uint64 nelts = Derived::nelts_of (vec);`），
  两编译器都打印 `42`、rc 0。
* 修前判据（同一形状的最小探针，只回退 `native.rs` 的这两处）：逐字报
  `unknown class type: nelts_of (使用点: __dcc_template_P_long)`，与 c-common 首错同一句；
  只上「依赖支」而缺「成员支」时同一探针仍报同一句（代入后的头段已是具体类），
  两条齐备后 rc=0 —— 与续 37 一样，夹具钉住的是**整族**判据而不只是定义点那一支。

**TU 复测**（串行、同一枚二进制）：`c-family/c-common.cc` **rc=1**（脚本计时
**2021 s**，约 34 分钟），越过本族首错，下一枚**独立**错误逐字：

```
error[E0500]: C++ native backend: native backend unsupported: cannot use member function 'vector_builder::new_vector' without an object: the qualified-id names a non-static member of the template instantiation
```

真源是 `gcc/tree-vector-builder.h:82`（同族 `rtx-vector-builder.h:86`）的
`parent::new_vector (…)`：成员函数体内用**限定名**调用基类的**非静态**成员函数是
[class.mfct.non-static]/2 允许的 `this->Base::f (…)` 简写，而 sema 的 D270 判据
（「限定名指着非静态成员」= 无对象使用）把它硬拒。属独立缺陷（与续 37 残留的
`using parent::new_vector` 族相邻），本轮未修；cc1 前端仍是 31/35。

**门禁**（`LC_ALL=C`）：lib **3912 passed**（2 ignored，0 failed）/ integration
**1807 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1298`，+1）。形状件 `d466_…` 的计数按新形状改为 3。

**残留**：

* `parent::new_vector (…)` 一族（`tree-vector-builder.h:82` /
  `rtx-vector-builder.h:86`）：sema 把「成员函数体内以基类限定名调用非静态成员」
  当成 D270 的无对象使用。下一修点在 sema 的限定成员调用支：当前函数属于该基类的
  派生类时，`Base::f (…)` 要按 `this->Base::f (…)` 解析（[class.mfct.non-static]/2），
  而不是报错。
* `using parent::new_vector;`（`int-vector-builder.h:39`）仍暴露 sema 的 using 声明
  不解成员别名作基类名（续 37 已登记），独立缺陷，未修。
* 本轮的依赖/成员判据只覆盖 `class_mfns` / `class_fields`：末段是**成员函数模板**
  （`D::f<int>`）或**嵌套类名**时仍按原口径处理，未在本轮扩面。

### 第 18 轮（续 39）：成员函数内基类限定的非静态成员调用

**症状**（`c-family/c-common.cc` 的首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported: cannot use member function 'vector_builder::new_vector' without an object: the qualified-id names a non-static member of the template instantiation
```

**真源**（GCC 15.3 原形）：

* `gcc/tree-vector-builder.h:79-84`（同族 `gcc/rtx-vector-builder.h:82-88`）：

  ```cpp
  inline void
  tree_vector_builder::new_vector (tree type, unsigned int npatterns,
                                   unsigned int nelts_per_pattern)
  {
    m_type = type;
    parent::new_vector (TYPE_VECTOR_SUBPARTS (type), npatterns,
                        nelts_per_pattern);
  }
  ```

  `parent` 是 `tree_vector_builder` 的 typedef（`:32`
  `typedef vector_builder<tree, tree, tree_vector_builder> parent;`），而
  `new_vector` 在基类 `gcc/vector-builder.h:143` 是 **protected 非静态**成员函数。

**根因一（主因，`sema.rs` 的 `TplStaticAccess` 臂）**：[class.mfct.non-static]/2
规定成员函数体内以**本类/基类限定名**称呼非静态成员函数时，它是
`this->parent::new_vector (...)` 的简写（隐式 this）；只有「不在成员函数体内」
或「所指类与当前类无继承关系」时，[expr.prim.id.qual]/2 才判无对象使用。该臂的
`ClassScopeMember::NonStatic` 分支对任何非静态成员一律发 D270 硬错，不看
`current_class`，于是合法的隐式 this 调用被当成错误。

**根因二（类模板派生类写法才暴露）**：`parser.rs` 处理
`using Alias = Tpl<...>;` 时，往 `typedef_alias` 表里记的是目标类型的
`format!("{:?}", target)` 调试串（`:9246`）。使用点 `Alias::member` 据此查不到
模板名，`TplStaticAccess` 臂只能落回非限定查找，成员函数被当成「不是值」。
typedef 声明式那一支（`:13150`）本已记结构化的（模板名, 实参表），两处口径
不一致。

**修法**（两处，各一处判据）：

* `sema.rs` 的 `TplStaticAccess` `NonStatic` 分支：`current_class` 存在、且所指
  实例类经 [`Self::is_base_of`] 是当前类的基类（含自身）时，按隐式 this 放行 ——
  发 `HirExprKind::Global(sym)`（与 `QualifiedAccess` 臂对 `Method` 的出口逐字
  一致），由 `Call` 臂既有的隐式 this 分支补齐 this（含基类子对象指针调整），
  并先走本类访问检查 `check_member_access`（protected 基类成员合法、private 仍拒）；
  其余情形维持 D270 硬错。所指类与当前类无继承关系时 g++ 同样拒绝（实测
  `struct A{void f();}; struct B{void g(){ A::f(); }}`）。
* `parser.rs` 的 `using` 别名登记：目标为 `MangleType::Template` 时记
  `(name, args)`，非模板目标保持原有调试串 —— 与 typedef 声明式那一支同口径。

**验证**（同一枚 `target/release/dcc`，g++ 15.3 `-std=gnu++14` 对照）：

* 任务书的最小形（`template <typename T> struct D : B<T> { using parent = B<T>;
  int g () { return parent::f () + 1; } };`，g++ rc 0）：修前 dcc 报
  `tpl static access 'Template { name: "B", args: [Class("T")] }::f' is not a value`
  （根因二）；修后 rc=0，可执行程序返回 0。
* 真源同形（具体派生类 + typedef 基类别名 + 类外成员定义，基类成员 protected）：
  修前逐字报与 c-common 同一条 D270 错误（根因一）；修后 rc=0、运行返回 0。
* 负对照：`B<int>::f ()` 与 `typedef B<int> parent; … parent::f ()` 写在**自由
  函数**里仍 rc=1，理由仍是 `without an object`；g++ 同样拒绝。
* 新夹具 `tests/fixtures/cpp/cc1_base_qualified_member_call.cpp` 按真源摆出两层
  （protected 基类成员 + 具体派生类的 typedef 别名 + 类外定义；类模板派生类 +
  using 基类别名），两编译器都打印 `5 2 3 42`。单测
  `cpp_cc1_base_qualified_member_call` 同时钉住负对照的拒绝侧。

**TU 复测**（串行、同一枚二进制）：`c-family/c-common.cc` **rc=1**（脚本计时
**2456 s**，约 41 分钟；较续 38 的 2021 s 长，越过本族后继续推进），下一枚
**独立**错误逐字：

```
error[E0500]: C++ native backend: native backend unsupported: base class 'parent' not found for using declaration
```

真源是 `gcc/int-vector-builder.h:39` 的 `using parent::new_vector;`
（`c-common.cc:55` 的 `#include "vec-perm-indices.h"` 经它引入）：sema 的 using
声明不解「成员别名指向的基类」（续 37 已登记），独立缺陷，未修。cc1 前端仍是
31/35。

**门禁**（`LC_ALL=C`）：lib **3912 passed**（2 ignored，0 failed）/ integration
**1808 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1299`，+1）。

**残留**：

* 限定调用 `Base::virt ()` 在成员体内仍走隐式 this 的 `HirCallee::Virtual`
  分支（`Global`/`MethodRef` 的既有出口），未区分「限定调用抑制虚派发」
  ([expr.call]/1)。真源这一族调用都不是虚函数，本轮不扩面；治本要 `Call` 臂按
  callee 的书写形选 `Direct`。
* `using parent::new_vector;`（`int-vector-builder.h:39`）是 c-common 下一枚独立
  首错，与续 37 残留同一族，未修。
* 非模板类别名的 `using Alias = Cls;` 仍走调试串那一支（本轮只收窄到模板实例
  目标），其限定成员调用未单独立夹具。

### 第 18 轮（续 40）：using 基类别名与 tpl 静态访问

两处**独立**缺陷同轮闭合：`c-family/c-common.cc` 的 using 声明基类别名、
`c-family/c-gimplify.cc` 的成员函数模板显式特化惰性拉前。

**一、`base class 'parent' not found for using declaration`**

* **症状**（`c-family/c-common.cc` 首错，逐字）：

  ```
  error[E0500]: C++ native backend: native backend unsupported: base class 'parent' not found for using declaration
  ```

* **真源**（GCC 15.3.0 `gcc/int-vector-builder.h:31-39`）：

  ```cpp
  template<typename T>
  class int_vector_builder : public vector_builder<T, poly_uint64,
                                                  int_vector_builder<T> >
  {
    typedef vector_builder<T, poly_uint64, int_vector_builder> parent;
    ...
    using parent::new_vector;
  ```

  [namespace.udecl]/3 + [dcl.typedef]/1：using 声明的嵌套名限定符可以是派生类
  里的**成员 typedef/别名**，只要它展开到的类型是直接基类。

* **根因**（`sema.rs` 的 `CppDecl::Using` 臂）：判定「这条 using 指向哪个基类」
  只把 `info.bases` 里每枚基类符号的**名字**与 `base_name` 逐字比较。`parent`
  是类作用域里的 `TypeAlias`，其符号名永远不是实例类名
  `__dcc_template_vector_builder_…`，于是整条 using 声明被硬拒。

* **修法**：比对前先用既有两座真源把 `base_name` 在**当前类作用域**里的别名链
  展开 —— `lookup_in_class(current_cls, base_name)` 找符号、
  [`Self::class_of_symbol`] 展开 `TypeAlias`/`Alias`/`Dependent` 到 `ClassId`
  （含实例类），再取该类符号名与每枚直接基类比对（名字相等即可，避免同名的
  两枚 Class 符号把身份判开）。别名展开没有第二份实现；名字比对仍是原有的那
  一条，非别名的 using 声明行为逐字不变。

**二、`undeclared tpl static access: test`**

* **症状**（`c-family/c-gimplify.cc` 首错，逐字）：

  ```
  error[E0500]: C++ native backend: native backend unsupported: undeclared tpl static access: test
  ```

* **真源**（GCC 15.3.0）：

  * `gcc/cgraph.h:2153-2158`：

    ```cpp
    template <> template <>
    inline bool
    is_a_helper <cgraph_node *>::test (symtab_node *p)
    { return p && p->type == SYMTAB_FUNCTION; }
    ```

  * `gcc/gimple.h:968` 起已有 40+ 处**同形**的 `is_a_helper<X *>::test`；
  * `gcc/cgraph.h:1344` 的 `cgraph_node::get` 成员体在**更早位置**就调用了
    `dyn_cast <cgraph_node *>`，dcc 在 sema 构建这枚实例体时，实例类
    `is_a_helper<cgraph_node *>` 的作用域里还没有 `test`（成员模板在 sema 不
    建符号，台账 #44；显式特化的登记在源码更后面）。

* **根因**（`sema.rs` 的 lazy 拉前链，D1150）：`undeclared tpl static access: M`
  的补全目标是 `fn_decl_index[M]` 里的一枚 `MemberFn`。旧代码写的是
  `v.iter().find(|i| *i != decl_idx)`，再拿 `filter(!processed.contains)` 去掉
  已处理者 —— 一旦表头那枚同名 MemberFn **已处理**（gimple.h 那 40+ 处正是如
  此），`find` 仍返回它、`filter` 再把结果清零，调试行打 `no target`，真正的
  `cgraph.h` 特化永远够不着。同一形态在 `undeclared identifier: NAME` 那一支
  （枚举/函数重载拉前）也逐字存在。

* **修法**：两处 `find` 的判据都改为 `i != decl_idx && !processed.contains(&i)`
  —— 取**第一枚未处理**的同名 decl。已处理者跳到下一枚，`filter` 只作为不变式
  保留；不扩展拉前面（仍不拉用户源码顺序里的真实错误）。

**验证**（同一枚 `target/release/dcc`，g++ 15.3 C++20 对照）：

* 新夹具 `tests/fixtures/cpp/cc1_using_base_alias.cpp` 按真源摆出三形
  （具体派生类 + typedef 基类别名、类模板派生类 + typedef 基类别名、
  C++11 `using parent = …;`），两编译器都打印 `11 26 35 7`。
* 新夹具 `tests/fixtures/cpp/cc1_tpl_static_test.cpp` 按 `gimple.h → cgraph.h`
  的真实顺序摆形：使用点之前的一批同名特化已处理、`Early::get` 的成员体提前
  实例化 `dyn_cast<Base *>`、目标特化写在**使用点之后**。修前逐字复现
  `undeclared tpl static access: test`（最小探针 `r18_many5.cpp` 同）；修后两
  编译器都打印 `1 1 2 3`。
* 单测 `cpp_cc1_using_base_alias` / `cpp_cc1_tpl_static_test` 均走
  `cpp_gcc_cross_check` 双编译器逐值对照。

**TU 复测**（串行、同一枚二进制）：

* `c-family/c-gimplify.cc` **rc=0**（脚本计时约 1000 s，约 17 分钟），产出
  `obj/c-family_c-gimplify.o`（250 504 B）—— 本 TU **转绿**。
* `c-family/c-common.cc` **rc=1**（2440 s，约 41 分钟，与续 39 的 2456 s 同档），
  越过 using 基类别名这一族，下一枚**独立**错误逐字：

  ```
  error[E0500]: C++ native backend: native backend unsupported: cannot convert 'machine_mode' to 'long *' in call argument (使用点: unsafe_conversion_p)
  ```

  属独立缺陷（`machine_mode` 实参进入 `long *` 形参的转换判定），本轮不修。
  cc1 前端 32/35 转绿（c-gimplify 加入，c-common 仍红）。

**门禁**（`LC_ALL=C`）：lib **3912 passed**（2 ignored，0 failed）/ integration
**1810 passed**（6 ignored，0 failed，+2 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1301`，+2）。

**残留**：

* `c-family/c-common.cc` 下一首错 `machine_mode → long *` 的实参转换（同一 TU
  的独立缺陷，未修）。
* lazy 拉前一格只看**成员名**，不看错误里的属主类：同名 MemberFn 极多时（本轮
  真源 40+）仍按表序逐枚拉前，单次错误最多消耗 64 层深度预算里的两格/枚；
  真源这一族未触顶，故不扩面。要治本需把属主类编码进错误串并据此预筛。

### 第 18 轮（续 41）：unsafe_conversion_p 的实参类型

**症状**（`c-family/c-common.cc` 首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported: cannot convert 'machine_mode' to 'long *' in call argument (使用点: unsafe_conversion_p)
```

**真源**（GCC 15.3.0）：

* `gcc/c-family/c-common.cc:1557`（`unsafe_conversion_p` 体内）：
  `if (!real_isinteger (TREE_REAL_CST_PTR (expr), TYPE_MODE (expr_type)))`
  —— 第二实参是 `machine_mode`（枚举）。
* `gcc/real.h:542-543` 是两枚**同元数**重载：

  ```cpp
  extern bool real_isinteger (const REAL_VALUE_TYPE *, format_helper);
  extern bool real_isinteger (const REAL_VALUE_TYPE *, HOST_WIDE_INT *);
  ```

  第一枚的第二形参 `format_helper`（`real.h:216-235`）带
  `template<typename T> format_helper (const T &);`，`machine_mode` 由它接住
  （一次**用户定义**转换，`User` 档）；第二枚的 `HOST_WIDE_INT *` 就是
  `long *` —— [conv.ptr]/1 与 [over.match.viable]/1 里整型族交进指针**没有**
  隐式转换（空指针常量字面量 `0` 是唯一例外）。

**根因**（`sema.rs` 的 `candidate_cv_viable`，`D1181` 那一站）：候选筛只立了
**指针族实参 → 整型族形参**这一条轴（`D478` 的镜像半边），反方向
「整型 / 枚举实参 → **指针**形参」没有。排序（`rank_param_arg`）把这一形记成
`Inexact`（「接不住」与「要转换」同档），而 `format_helper` 那一枚是合法的
`User` —— 档位顺序 `Inexact < User`，于是**不可行**的 `long *` 那一枚反而赢，
选定之后 `coerce_to` 硬错上面那句。

**修法**（`D1195`）：`candidate_cv_viable` 补上同一条轴的**反向** —— 形参不是
引用且是 `CxxType::Pointer`、实参（去引用）是 `is_int_like_ty`（整型 / `bool` /
枚举 / `wchar_t` / `char16_t` / `char32_t`；浮点不在，见该谓词原注释），且
**不是**空指针常量 ⇒ 这一枚候选不可行。空指针常量那一问交回
`is_null_pointer_const` 唯一真源（`f (0)` / `(int)0` 仍合法），引用形参留给
绑定那条轴（`T *&` 收 `T *` 是合法绑定）。判据不自写，理由与 `D1181` 同一句
（可行性先于排序）；全部候选都被筛掉时仍「原样交回整张表」，由调用点发它自己
那句转换诊断 —— 不新增拒绝面。

**验证**（同一枚 `target/release/dcc`，g++ 15.3 C++20 对照）：

* 缩减 TU（`config.h`/`system.h`/`tree.h`/`real.h` + 逐字抄
  `c-common.cc` 的 `int_safely_convertible_to_real_p` 与 `unsafe_conversion_p`
  两只函数）：修前逐字复现上面那句（`-fsyntax-only`，约 2 m 53 s）；修后
  **rc=0**（约 3 m 15 s）。
* 新夹具 `tests/fixtures/cpp/cc1_overload_pointer_param.cpp` 按真源摆形：
  `format_helper` 的模板构造 + `real.h:542-543` 的两枚重载 + 唯一签名的
  `exact_real_truncate`（`c-common.cc:1509` 的调用点，排在重载对之前），另钉
  「空指针常量 `0` 仍走 `long *` 那一枚」与 `long` / `bool` 形参两枚反面对；
  两编译器都打印 `1 1 0 8`。单测 `cpp_cc1_overload_pointer_param` 走
  `cpp_gcc_cross_check` 双编译器逐值对照。

**TU 复测**（串行、同一枚二进制）：

* `c-family/c-common.cc` **rc=1**（2495 s，约 42 分钟，与续 40 的 2440 s 同档），
  越过 `machine_mode → long *` 这一族，下一枚**独立**错误逐字：

  ```
  error[E0500]: C++ native backend: native backend unsupported: 'step' is a private member of '__dcc_template_int_vector_builder___dcc_template_poly_int_n1_long'
  ```

  属独立缺陷（成员访问控制），本轮不修。cc1 前端仍 32/35 转绿（c-common 仍红）。

**门禁**（`LC_ALL=C`）：lib **3912 passed**（2 ignored，0 failed）/ integration
**1811 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1302`，+1）。

**残留**：

* `c-family/c-common.cc` 下一首错 `'step' is a private member of …`（成员访问
  控制那一族，未修）。
* native 的 `request_call_arg_ctor_conversions` 仍是「同元数各候选在该位写得
  **全等**才登记转换构造需求」的保守判据：重载对在第二位不同时那一形不登记
  ⇒ 若一枚 TU 里这枚类的**唯一**用法就是这种重载调用，模板构造实例永不物化，
  sema 只能报 `conversion from 'E' to non-scalar type 'F'`（本轮最小探针
  `t3`/`t5`，都是两枚同元数重载）。本 TU 不咬这一格：
  `int_safely_convertible_to_real_p`（`c-common.cc:1499`，源码在
  `unsafe_conversion_p` 之前）先调**唯一签名**的 `exact_real_truncate`，实例
  已就位。要治本需让需求侧也认得「其余同元数候选在该位不可行 ⇒ 这一位唯一」。

### 第 18 轮（续 42）：CRTP 基类对派生类成员的访问

**症状**（`c-family/c-common.cc` 的首错，逐字）：

```
error[E0500]: C++ native backend: native backend unsupported: 'step' is a private member of '__dcc_template_int_vector_builder___dcc_template_poly_int_n1_long'
```

**真源**（GCC 15.3.0）：

* `gcc/vector-builder.h:251-254`（基类模板 `vector_builder<T, Shape, Derived>`
  的 `elt` 成员体，CRTP）：

  ```cpp
  T prev = (*this)[final_i - m_npatterns];
  return derived ()->apply_step (final, count - 2,
                                 derived ()->step (prev, final));
  ```

* `gcc/int-vector-builder.h:29-51`（派生类模板）：

  ```cpp
  template<typename T>
  class int_vector_builder : public vector_builder<T, poly_uint64,
                                                  int_vector_builder<T> >
  {
    typedef vector_builder<T, poly_uint64, int_vector_builder> parent;
    friend class vector_builder<T, poly_uint64, int_vector_builder>;
  private:
    T step (T, T) const;
    T apply_step (T, unsigned int, T) const;
  ```

**判定：是 (b)，不是 (a)/(c)**。`step` 在派生类里**确实**是 private
（`:41` 起的 private 段），`int_vector_builder` 体内也**确实**有
`friend class vector_builder<T, poly_uint64, int_vector_builder>;`（`:33`）；
访问上下文正是基类特化 `vector_builder<poly_uint64…>` 的成员体 —— 按
[class.friend]/1 它的全体成员函数都有访问权。缺的是「这条 friend 声明指的就是
那个基类特化」这一步：dcc 把 friend 的模板实参丢了。

**根因**（两处，一条链）：

* `parser.rs:18901-18947` 的 `parse_friend_decl` 对 `friend class X<…>;` 只读
  `X`，`<…>` 整段**跳过**（原注释「跳过模板实参 (不存储, friend 声明不影响
  lower)」），于是 `ClassInfo::friend_classes` 里记的是**模板名**
  `vector_builder`。
* `sema.rs` 的 `current_fn_is_friend_of` 拿这条名字与**当前上下文类的符号名**
  逐字比较，而类模板实例的符号名是合成名
  `__dcc_template_vector_builder___dcc_template_poly_int_n1_long` —— 与
  `vector_builder` 永不相等，友谊没有穿过实例这一层，`step` 落到硬错。

**修法**（`sema.rs` 一处新增判据，不跳过检查）：新增
[`Self::class_friend_matches`]，`friend_classes` 的匹配改走它，两条口径：

* **逐字相等** —— 普通类友元 `friend class X;` 的原判据逐字保留（名字可先于
  X 的定义出现，故比对只能发生在访问检查时点）；
* **模板身份** —— 上下文类是 X 的**实例**时同样算命中。实例名反推主模板只认
  `TemplateRegistry::instance_identity`（实例名 → (主模板注册名, 实参)）这一份
  既有账，**不按文本前缀猜**（`vec` 与 `vec_traits` 互为前缀，前缀匹配会串味）。

拒绝面不变：只有属主类的 `friend_classes` 里真有点名这枚模板的声明才放行，
`private` / `protected` 的其余判定（同类、嵌套、派生 protected、友元函数、
using 路径）一条未动。

**验证**（同一枚 `target/release/dcc`，g++ 15.3 `-std=gnu++14` 对照）：

* 任务书最小形（`template<typename D> struct B { static int f () { return D::step
  + 1; } };` + `D<D<T>>` 的公开 `static constexpr step`）：修前修后都 rc=0
  （判 (a) 的反面：公开成员从未被误判 private），运行返回 0。
* 真源同形最小探针（基类 `elt` 经 `derived()->step` 读派生类 private，
  派生类带 `friend class vector_builder<T, poly_uint64, int_vector_builder>;`）：
  修前逐字复现 c-common 那条错误（`… 'step' is a private member of
  '__dcc_template_int_vector_builder_int'`），修后 rc=0、可执行程序返回 0。
* 负对照：同一形**去掉** friend 声明，dcc 仍 rc=1（同一条 private 错误），
  g++ 同样拒绝（`is private within this context`）。
* 新夹具 `tests/fixtures/cpp/cc1_crtp_access.cpp` 按真源摆出三形（类模板派生类
  + 带实参表的 friend；具体派生类 + 具体特化的 friend
  `vector_builder<int, int, tree_builder>`，即 `tree-vector-builder.h:31`
  那一形；无友元的公开 `static constexpr` CRTP 读），两编译器都打印
  `45 43 42`。单测 `cpp_cc1_crtp_access` 另钉无友元时的拒绝侧。

**TU 复测**（串行、同一枚二进制）：`c-family/c-common.cc` **rc=1**（脚本计时
**2961 s**，约 49 分钟），越过成员访问控制这一族，下一枚**独立**错误逐字：

```
error[E0500]: C++ native backend: native backend unsupported: global object 'c_default_pointer_mode' has a static initializer that is not representable at link time (dynamic initialization is not emitted); refusing to silently zero-initialize it
```

属独立缺陷（全局对象的静态初始化不可链接期表示，native 拒绝静默零初始化），
本轮不修。cc1 前端仍 32/35 转绿（c-common 仍红）。

**门禁**（`LC_ALL=C`）：lib **3912 passed**（2 ignored，0 failed）/ integration
**1812 passed**（6 ignored，0 failed，+1 为新夹具）/ fixtures 全绿
（`scanned=151`、`fixtures=1303`，+1）。

**残留**：

* friend 声明的**实参表**仍是 parser 丢掉的：本轮只能把友元判到「该模板的某个
  实例」，同一模板的**别的**特化也会拿到访问权（放宽方向；GCC 真源里这一族被
  命名的模板在参与访问的一侧只有一枚实例，不咬这一格）。要收窄需把实参表一并
  带进 `friend_classes` 并在实例化时代入（`T` / 注入类名两处代换）再逐位比对。
* `c-family/c-common.cc` 下一首错 `c_default_pointer_mode` 的静态初始化
  （同一 TU 的独立缺陷，未修）。

### 第 18 轮（续 43）：全局初值里的逗号式常量

* 症状：`c-family/c-common.cc` 报
  `global object 'c_default_pointer_mode' has a static initializer that is not
  representable at link time ...`。
* 真源：`c-family/c-common.cc:64` 的
  `machine_mode c_default_pointer_mode = VOIDmode;`，而生成的
  `build/gcc/insn-modes.h:12` 把每个模式名写成
  `#define VOIDmode ((void) 0, E_VOIDmode)`（让 `-Wenum-conversion` 看得见拼写；
  `#define VOIDmode E_VOIDmode` 只在 `USE_ENUM_MODES` 下，cc1 不定义它），
  于是初值是一棵 `Comma` 树。枚举量自己可折（`enum E { A, B = 7 }; E g = B;`
  的探针 rc=0），整条逗号式却折不出 ⇒ 全局标量初值被判「不可链接期表示」。
* 修复：parser 的 `fold_int_const_expr` 与 native 的 `const_init_int` /
  `cpp_static_initializer` 各补 `Comma` 臂 —— 取右操作数，左侧逐项经
  `comma_discarded_is_const` 判定（`(void) 0` 剥壳后折内层；其余必须真能折成
  整型常量），折不出就如实返回 None：宁可报「不可链接期表示」，绝不跳过运行期
  副作用。两层共用同一条判据，避免同一形状在不同语境一个能折、一个报错。
* 验证：四形最小探针修前红、修后 rc=0；新增夹具
  `tests/fixtures/cpp/cc1_enum_global_init.cpp`（枚举标识符、逗号式、`void`
  转型壳、宏别名四形 + 动态初始化反面对），g++ 与 dcc 同打印
  `1 1 1 1 0 2 10 3`。
* TU 复测：`c-family/c-common.cc` rc=1（2307 s），`c_default_pointer_mode`
  已越过，下一枚独立错误逐字
  `invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'`
  （实例完整性族，续 35 未闭合的同一格）。
* 门禁（`LC_ALL=C`）：lib 3912 passed / integration 1813 passed / fixtures 全绿
  （`scanned=151`）。
* 残留：`poly_int<1,unsigned long>` 实例在 `c-common.cc` 仍可能在要求完整时
  尚未落位；`c-typeck` 的 wide-int 引用绑定与 `gimple-parser` 的性能悬崖仍红。
