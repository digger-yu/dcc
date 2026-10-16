// 缺陷 (D55): C++20 上下文关键字 `module` / `import` 用在**表达式操作数**位置时
// 整条语句降级 OpaqueStmt —— 兑现 D19 当年显式留给表达式级的半边。
//
// 按 [module.keywords] / basic.key.word，`module`/`import` **只在模块语法位置**
// 是关键字，其余位置都是合法标识符；GCC 默认 (非 `-fmodules-ts`) 就把它们当普通
// 名字编译。libcpp `files.cc` 正是这么用的，且它就是本站的驱动形状:
//     files.cc:839  is_known_idempotent_file (cpp_reader *pfile, _cpp_file *file, bool import)
//     files.cc:848    if (import)
//     files.cc:879  has_unique_contents (cpp_reader *pfile, _cpp_file *file, bool import, ...)
//     files.cc:885      if (check_file_against_entries (pfile, file, import))
//     files.cc:890          if (! import)
//     files.cc:911      if ((import || f->once_only)
// D19 只放开了**声明级** (`at_name_ident` / `expect_ident`)，其夹具注释当时写明
// 「表达式级消歧 blast radius 大且 libcpp 不需要，留作已知遗留」—— 该判断被本站
// 实测推翻: `files.cc` 有 4 处表达式引用，且它是 `files` 这个 TU 的**唯一先导
// 阻塞** (修完本站，`files.cc` 从首错 OpaqueStmt(" (import)") 变成完整编过)。
//
// 修法: `parse_primary` 顶部新增 `contextual_kw_as_ident()` 分支，把
// Kw(Module|Import) 在操作数位置按标识符回收; 结果仍过 `apply_block_rename`，
// 与 D44 语句表达式的块内改名保持一致。
//
// 本站**刻意不收**的两半 (理由各自独立，不许顺手放开):
//   * 局部**声明** `bool import = false;` 仍报 `undeclared identifier: bool`
//     —— 声明起始判定同样只认 Ident。它不是 `files` 的需要 (libcpp 里那个形状在
//     `lex.cc`，而 `lex.cc` 卡在更早的 incomplete type)，故不进本夹具。
//   * `export` 按 [lex.key] 是**保留**关键字而不是上下文关键字，g++ 实测拒绝它
//     作名字 (`int fs (int export)` → "expected ‘,’ or ‘...’ before ‘export’")。
//     两侧都拒绝的写法是错误程序而不是缺陷，不能放进与 g++ 交叉的 SAME 夹具 ——
//     由 parser 单测钉住「表达式里用 `export` 仍必须报错」，同时钉住真正的模块
//     语法 `import foo;` 仍走导入声明路径 (不被本分支抢走)。
//
// 期望值全部由 g++ (-std=c++17) 侧的真值算出，每个观察点都刻意让「误解析形状」
// 与「正确形状」给出不同数字 (例如 `!import` 若被吞掉，if_f 会和 if_t 同值)。
#include <cstdio>

// --- 1. files.cc:848 的形状: 上下文关键字形参作 if 条件 ---
static int note_if(bool import) {
  int r = 0;
  if (import)
    r += 1;
  if (!import) // files.cc:890 的 `! import`
    r += 2;
  return r;
}

// --- 2. files.cc:911 的形状: `import || x` ---
static int note_or(bool import, bool x) { return (import || x) ? 4 : 5; }

// --- 3. files.cc:885 的形状: 上下文关键字直接作实参 ---
static int pass_through(bool v) { return v ? 100 : 200; }
static int note_arg(bool import) { return pass_through(import); }

// --- 4. 上下文关键字作文件作用域变量, 在表达式里读写 (module 半边) ---
static int module = 7;
static bool import = true;

// --- 5. 语句首 token 就是 `import` 的赋值 (经引用形参写入) ---
static void set_false(bool &import) { import = false; }

// --- 6. 成员名 `import`: 声明级 (D19) 早已可用, 留作正交护栏 ---
struct box {
  int import;
};

int main() {
  printf("if_t %d\n", note_if(true));  // 1  (只进第一个分支)
  printf("if_f %d\n", note_if(false)); // 2  (只进 `!import` 分支)

  printf("or_tt %d\n", note_or(true, false));  // 4
  printf("or_ft %d\n", note_or(false, true));  // 4  (若 || 被当成 && 则变 5)
  printf("or_ff %d\n", note_or(false, false)); // 5

  printf("arg_t %d\n", note_arg(true));  // 100
  printf("arg_f %d\n", note_arg(false)); // 200

  printf("mod_read %d\n", module + 1); // 8
  module = module * 2;
  printf("mod_write %d\n", module); // 14

  printf("imp_global %d\n", import ? 1 : 0); // 1 (文件作用域 `import`)

  box b;
  b.import = 3;
  b.import = b.import + 4;
  printf("mem %d\n", b.import); // 7 (成员名侧的声明级护栏)

  bool flag = true;
  set_false(flag);
  printf("ref_assign %d\n", flag ? 1 : 0); // 0 (赋值真的写进了调用方)

  int sel = import ? 11 : 12; // 三元操作数位置
  printf("ternary %d\n", sel); // 11

  return 0;
}
